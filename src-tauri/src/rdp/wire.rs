//! Bounded, cancellation-safe framing around IronRDP's protocol state machines.
use crate::rfb::Error;
use ironrdp_connector::credssp::CredsspSequence;
use ironrdp_connector::sspi::generator::GeneratorState;
use ironrdp_connector::{
    ClientConnector, ClientConnectorState, ConnectionResult, Sequence, ServerName,
};
use ironrdp_core::WriteBuf;
use ironrdp_pdu::{Action, PduHint};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::{timeout, Duration};

const MAX_PDU: usize = 1024 * 1024;

pub struct Wire<S> {
    pub stream: S,
    buffer: Vec<u8>,
}
impl<S> Wire<S> {
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            buffer: Vec::new(),
        }
    }
    pub fn into_stream(self) -> Result<S, Error> {
        if !self.buffer.is_empty() {
            return Err("Unexpected bytes before RDP TLS upgrade".into());
        }
        Ok(self.stream)
    }
}
impl<S: AsyncRead + AsyncWrite + Unpin> Wire<S> {
    async fn more(&mut self) -> Result<(), Error> {
        if self.buffer.len() >= MAX_PDU {
            return Err("RDP PDU exceeds 1 MiB".into());
        }
        let mut chunk = [0u8; 8192];
        let remaining = (MAX_PDU - self.buffer.len()).min(chunk.len());
        let n = self.stream.read(&mut chunk[..remaining]).await?;
        if n == 0 {
            return Err("RDP connection closed".into());
        }
        self.buffer.extend_from_slice(&chunk[..n]);
        Ok(())
    }
    fn take(&mut self, length: usize) -> Result<Option<Vec<u8>>, Error> {
        if length == 0 || length > MAX_PDU {
            return Err("Invalid RDP PDU size".into());
        }
        if self.buffer.len() < length {
            return Ok(None);
        }
        Ok(Some(self.buffer.drain(..length).collect()))
    }
    pub async fn hint(&mut self, hint: &dyn PduHint) -> Result<Vec<u8>, Error> {
        loop {
            if let Some((matches, length)) = hint.find_size(&self.buffer)? {
                if !matches {
                    return Err("Unexpected RDP handshake message".into());
                }
                if let Some(frame) = self.take(length)? {
                    return Ok(frame);
                }
            }
            self.more().await?;
        }
    }
    pub async fn pdu(&mut self) -> Result<(Action, Vec<u8>), Error> {
        loop {
            if let Some(info) = ironrdp_pdu::find_size(&self.buffer)? {
                if let Some(frame) = self.take(info.length)? {
                    return Ok((info.action, frame));
                }
            }
            self.more().await?;
        }
    }
    pub async fn write(&mut self, data: &[u8]) -> Result<(), Error> {
        if data.len() > MAX_PDU {
            return Err("RDP outbound PDU exceeds limit".into());
        }
        timeout(Duration::from_secs(5), self.stream.write_all(data))
            .await
            .map_err(|_| "RDP write timed out")??;
        Ok(())
    }
    pub async fn step(&mut self, seq: &mut dyn Sequence) -> Result<(), Error> {
        let mut out = WriteBuf::new();
        let written = if let Some(hint) = seq.next_pdu_hint() {
            let input = self.hint(hint).await?;
            seq.step(&input, &mut out)?
        } else {
            seq.step_no_input(&mut out)?
        };
        if written.size().is_some() {
            self.write(out.filled()).await?;
        }
        Ok(())
    }
    pub async fn authenticate(
        &mut self,
        mut connector: ClientConnector,
        host: String,
        public_key: Vec<u8>,
    ) -> Result<ConnectionResult, Error> {
        let protocol = match connector.state {
            ClientConnectorState::Credssp { selected_protocol } => selected_protocol,
            _ => return Err("RDP server did not negotiate required NLA".into()),
        };
        let (mut seq, mut request) = CredsspSequence::init(
            connector.config.credentials.clone(),
            connector.config.domain.as_deref(),
            protocol,
            ServerName::new(host),
            public_key,
            None,
        )?;
        loop {
            let state = {
                let mut generator = seq.process_ts_request(request);
                match generator.start() {
                    GeneratorState::Completed(result)=>result.map_err(|_|"RDP NLA authentication failed")?,
                    GeneratorState::Suspended(_)=>return Err("This RDP mode supports direct NTLM authentication, not Kerberos/KDC discovery".into()),
                }
            };
            let mut out = WriteBuf::new();
            if seq.handle_process_result(state, &mut out)?.size().is_some() {
                self.write(out.filled()).await?;
            }
            let Some(hint) = seq.next_pdu_hint() else {
                break;
            };
            let pdu = self.hint(hint).await?;
            if let Some(next) = seq.decode_server_message(&pdu)? {
                request = next;
            } else {
                break;
            }
        }
        connector.mark_credssp_as_done();
        for _ in 0..512 {
            self.step(&mut connector).await?;
            if let ClientConnectorState::Connected { result } = connector.state {
                return Ok(result);
            }
        }
        Err("RDP connection exceeded handshake step limit".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn rejects_oversized_lengths_before_allocation() {
        let (s, _) = tokio::io::duplex(64);
        let mut wire = Wire::new(s);
        assert!(wire.take(MAX_PDU + 1).is_err());
        assert!(wire.take(0).is_err());
        assert_eq!(wire.buffer.capacity(), 0);
    }
    #[tokio::test]
    async fn reads_fragmented_tpkt() {
        let (a, mut b) = tokio::io::duplex(64);
        let mut wire = Wire::new(a);
        b.write_all(&[3, 0, 0, 7, 2, 0xf0, 0x80]).await.unwrap();
        let (_, packet) = wire.pdu().await.unwrap();
        assert_eq!(packet.len(), 7);
    }
}
