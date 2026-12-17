//! Endpoint-scoped trust-on-first-use of the RDP TLS public key, before NLA.
use crate::rfb::Error;
use sha2::{Digest, Sha256};
use std::sync::Mutex;
use tauri::{Emitter, Manager};
use tokio::sync::oneshot;
use tokio::time::{timeout, Duration};
use x509_cert::der::{Decode, Encode};

#[derive(Default)]
pub struct TrustPrompts(Mutex<Option<(String, oneshot::Sender<bool>)>>);

impl TrustPrompts {
    pub fn respond(&self, id: &str, approved: bool) -> Result<(), String> {
        let mut pending = self.0.lock().unwrap();
        if pending.as_ref().map(|p| p.0.as_str()) != Some(id) {
            return Err("RDP trust request expired or does not exist".into());
        }
        if let Some((_, tx)) = pending.take() {
            let _ = tx.send(approved);
        }
        Ok(())
    }
}

pub fn endpoint_key(host: &str, port: u16) -> String {
    format!(
        "{}:{port}",
        host.trim().trim_end_matches('.').to_ascii_lowercase()
    )
}

fn entry(host: &str, port: u16) -> Result<keyring::Entry, Error> {
    Ok(keyring::Entry::new(
        "seance-rdp-host-keys",
        &endpoint_key(host, port),
    )?)
}

pub fn forget(host: &str, port: u16) -> Result<(), Error> {
    match entry(host, port)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

pub fn certificate_keys(der: &[u8]) -> Result<(String, Vec<u8>), Error> {
    if der.len() > 64 * 1024 {
        return Err("RDP certificate exceeds 64 KiB".into());
    }
    let cert = x509_cert::Certificate::from_der(der)?;
    let spki = cert.tbs_certificate.subject_public_key_info;
    let fingerprint = Sha256::digest(spki.to_der()?)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":");
    let key = spki
        .subject_public_key
        .as_bytes()
        .ok_or("Invalid TLS public key")?
        .to_vec();
    Ok((fingerprint, key))
}

pub async fn verify(
    app: &tauri::AppHandle,
    prompts: &TrustPrompts,
    host: &str,
    port: u16,
    fingerprint: &str,
) -> Result<(), Error> {
    let store = entry(host, port)?;
    match store.get_password() {
        Ok(old) if old == fingerprint => return Ok(()),
        Ok(_) => return Err("RDP host key changed. Connection blocked before authentication. Verify the new key on the host, then explicitly forget the previous RDP trust in the connection form.".into()),
        Err(keyring::Error::NoEntry) => {},
        Err(_) => return Err("Cannot read RDP host trust from the OS credential store".into()),
    }
    let id = format!("{:032x}", rand::random::<u128>());
    let (tx, rx) = oneshot::channel();
    {
        let mut pending = prompts.0.lock().unwrap();
        if pending.is_some() {
            return Err("Another RDP trust prompt is pending".into());
        }
        *pending = Some((id.clone(), tx));
    }
    let sent = app.emit(
        "rdp-trust-request",
        serde_json::json!({"id":id,"host":host,"port":port,"fingerprint":fingerprint}),
    );
    let accepted = if sent.is_ok() {
        matches!(timeout(Duration::from_secs(60), rx).await, Ok(Ok(true)))
    } else {
        false
    };
    {
        let mut pending = prompts.0.lock().unwrap();
        if pending.as_ref().map(|p| &p.0) == Some(&id) {
            *pending = None;
        }
    }
    let _ = app.emit("rdp-trust-dismissed", &id);
    if !accepted {
        app.state::<crate::agent::AgentBridge>()
            .audit_note("RDP first-use host trust rejected or expired");
        return Err("RDP host trust was rejected or timed out; no credentials were sent".into());
    }
    app.state::<crate::agent::AgentBridge>()
        .audit_note("operator approved an RDP first-use host public key");
    // A concurrent trust change must never be silently overwritten.
    match store.get_password() {
        Ok(old) if old == fingerprint => Ok(()),
        Ok(_) => Err("RDP trust changed during confirmation; reconnect".into()),
        Err(keyring::Error::NoEntry) => {
            store
                .set_password(fingerprint)
                .map_err(|_| "Cannot save RDP host trust")?;
            Ok(())
        }
        Err(_) => Err("Cannot read RDP host trust".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn endpoint_normalization_and_bad_certificate() {
        assert_eq!(endpoint_key(" Host. ", 3389), "host:3389");
        assert_ne!(endpoint_key("host", 3389), endpoint_key("host", 3390));
        assert!(certificate_keys(&[0; 12]).is_err());
        assert!(certificate_keys(&vec![0; 65537]).is_err());
    }
    #[test]
    fn only_matching_prompt_can_resolve() {
        let (tx, mut rx) = oneshot::channel();
        let p = TrustPrompts(Mutex::new(Some(("one".into(), tx))));
        assert!(p.respond("two", true).is_err());
        assert!(p.respond("one", false).is_ok());
        assert_eq!(rx.try_recv(), Ok(false));
        assert!(p.respond("one", true).is_err());
    }
}
