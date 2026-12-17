//! Loopback WebSocket channel for framebuffer traffic.
//!
//! Pixel data is server-push and high-volume; shipping it as base64 inside
//! JSON Tauri events was v0 scaffolding. This channel binds 127.0.0.1 on a
//! random port with a one-time token in the URL path; the webview connects
//! once at startup and receives every draw operation as a binary frame.
//!
//! All canvas-mutating operations (rects, copyrects, cursor, resize) must go
//! through this one channel: they are order-sensitive, and splitting them
//! across transports would let a copyrect overtake the rect it depends on.
//!
//! Frame layout, little-endian (matches JS DataView defaults):
//!
//! ```text
//! u8  op          0=rect 1=copyrect 2=cursor 3=resize 4=default cursor 5=atomic rects
//! u32 session     session id
//! ... per-op payload:
//!   rect:     u16 x,y,w,h            + w*h*4 RGBA bytes
//!   copyrect: u16 x,y,w,h,srcX,srcY
//!   cursor:   u16 hotX,hotY,w,h      + w*h*4 RGBA bytes
//!   resize:   u16 w,h
//!   atomic:   u16 desktopW,desktopH,count + count * (u16 x,y,w,h + RGBA)
//! ```

use futures_util::{SinkExt, StreamExt};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};

const QUEUE_BYTES: usize = 64 * 1024 * 1024;
struct Packet {
    bytes: Vec<u8>,
    _budget: OwnedSemaphorePermit,
}
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::Message;

const OP_RECT: u8 = 0;
const OP_COPYRECT: u8 = 1;
const OP_CURSOR: u8 = 2;
const OP_RESIZE: u8 = 3;
const OP_DEFAULT_CURSOR: u8 = 4;
const OP_ATOMIC_RECTS: u8 = 5;

#[derive(Clone)]
pub struct FrameChannel {
    endpoint: String,
    /// Sender for the currently connected webview, if any. A new connection
    /// replaces the old one (happens on dev-server hot reload).
    slot: Arc<Mutex<Option<mpsc::Sender<Packet>>>>,
    budget: Arc<Semaphore>,
}

impl FrameChannel {
    pub async fn start() -> Result<Self, crate::rfb::Error> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let token = format!("{:032x}", rand::random::<u128>());
        let endpoint = format!("ws://127.0.0.1:{port}/{token}");
        let slot: Arc<Mutex<Option<mpsc::Sender<Packet>>>> = Arc::new(Mutex::new(None));
        let budget = Arc::new(Semaphore::new(QUEUE_BYTES));

        let accept_slot = slot.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let expected = format!("/{token}");
                let check = move |req: &Request, resp: Response| {
                    if req.uri().path() == expected {
                        Ok(resp)
                    } else {
                        let mut deny = ErrorResponse::new(None);
                        *deny.status_mut() =
                            tokio_tungstenite::tungstenite::http::StatusCode::FORBIDDEN;
                        Err(deny)
                    }
                };
                let ws = match tokio_tungstenite::accept_hdr_async(stream, check).await {
                    Ok(ws) => ws,
                    Err(_) => continue,
                };
                let (tx, mut rx) = mpsc::channel::<Packet>(256);
                *accept_slot.lock().unwrap() = Some(tx);
                let (mut sink, mut source) = ws.split();
                tauri::async_runtime::spawn(async move {
                    loop {
                        tokio::select! {
                            frame = rx.recv() => match frame {
                                Some(f) => {
                                    let Packet { bytes, _budget } = f;
                                    if !matches!(tokio::time::timeout(std::time::Duration::from_secs(2), sink.send(Message::Binary(bytes))).await, Ok(Ok(()))) {
                                        break;
                                    }
                                }
                                // sender replaced by a newer connection
                                None => break,
                            },
                            msg = source.next() => match msg {
                                // nothing meaningful arrives from the webview;
                                // tungstenite answers pings internally
                                Some(Ok(_)) => {}
                                _ => break,
                            },
                        }
                    }
                });
            }
        });

        Ok(Self {
            endpoint,
            slot,
            budget,
        })
    }

    pub fn endpoint(&self) -> String {
        self.endpoint.clone()
    }

    async fn send(&self, frame: Vec<u8>) -> bool {
        let Some(tx) = self.slot.lock().unwrap().clone() else {
            return false;
        };
        let result = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            let count = u32::try_from(frame.len()).ok()?;
            if count as usize > QUEUE_BYTES {
                return None;
            }
            let permit = self.budget.clone().acquire_many_owned(count).await.ok()?;
            tx.send(Packet {
                bytes: frame,
                _budget: permit,
            })
            .await
            .ok()
        })
        .await;
        if matches!(result, Ok(Some(()))) {
            return true;
        }
        let mut slot = self.slot.lock().unwrap();
        if slot
            .as_ref()
            .is_some_and(|current| current.same_channel(&tx))
        {
            *slot = None;
        }
        false
    }

    fn header(op: u8, session: u32, extra: usize) -> Vec<u8> {
        let mut v = Vec::with_capacity(5 + extra);
        v.push(op);
        v.extend_from_slice(&session.to_le_bytes());
        v
    }

    pub async fn send_rect(&self, session: u32, x: u16, y: u16, w: u16, h: u16, rgba: &[u8]) {
        let stride = usize::from(w) * 4;
        if stride == 0 || rgba.len() != stride * usize::from(h) {
            return;
        }
        // Large VNC desktops must not require one packet larger than the queue.
        let rows = (4 * 1024 * 1024 / stride).max(1);
        for start in (0..usize::from(h)).step_by(rows) {
            let height = rows.min(usize::from(h) - start);
            let data = &rgba[start * stride..(start + height) * stride];
            let mut f = Self::header(OP_RECT, session, 8 + data.len());
            for v in [x, y + start as u16, w, height as u16] {
                f.extend_from_slice(&v.to_le_bytes());
            }
            f.extend_from_slice(data);
            if !self.send(f).await {
                break;
            }
        }
    }

    /// One WebSocket message is delivered whole to JS, even if TCP fragments it.
    /// RDP batches are capped independently of the shared channel byte budget.
    pub async fn send_atomic_rects(
        &self,
        session: u32,
        width: u16,
        height: u16,
        rects: &[(u16, u16, u16, u16)],
        rgba: &[u8],
    ) -> usize {
        let Some(packet) = atomic_rects(session, width, height, rects, rgba) else {
            return 0;
        };
        let bytes = packet.len();
        if self.send(packet).await {
            bytes
        } else {
            0
        }
    }

    pub async fn send_copyrect(
        &self,
        session: u32,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        src_x: u16,
        src_y: u16,
    ) {
        let mut f = Self::header(OP_COPYRECT, session, 12);
        for v in [x, y, w, h, src_x, src_y] {
            f.extend_from_slice(&v.to_le_bytes());
        }
        self.send(f).await;
    }

    pub async fn send_cursor(
        &self,
        session: u32,
        hot_x: u16,
        hot_y: u16,
        w: u16,
        h: u16,
        rgba: &[u8],
    ) {
        let mut f = Self::header(OP_CURSOR, session, 8 + rgba.len());
        for v in [hot_x, hot_y, w, h] {
            f.extend_from_slice(&v.to_le_bytes());
        }
        f.extend_from_slice(rgba);
        self.send(f).await;
    }

    pub async fn send_resize(&self, session: u32, w: u16, h: u16) {
        let mut f = Self::header(OP_RESIZE, session, 4);
        for v in [w, h] {
            f.extend_from_slice(&v.to_le_bytes());
        }
        self.send(f).await;
    }

    pub async fn send_default_cursor(&self, session: u32) {
        self.send(Self::header(OP_DEFAULT_CURSOR, session, 0)).await;
    }
}

fn atomic_rects(
    session: u32,
    width: u16,
    height: u16,
    rects: &[(u16, u16, u16, u16)],
    rgba: &[u8],
) -> Option<Vec<u8>> {
    if width == 0
        || height == 0
        || width > 4096
        || height > 2400
        || rgba.len() != usize::from(width) * usize::from(height) * 4
        || rects.is_empty()
        || rects.len() > 640
    {
        return None;
    }
    let mut bytes = 11;
    for &(x, y, w, h) in rects {
        if w == 0
            || h == 0
            || u32::from(x) + u32::from(w) > u32::from(width)
            || u32::from(y) + u32::from(h) > u32::from(height)
        {
            return None;
        }
        bytes += 8 + usize::from(w) * usize::from(h) * 4;
        if bytes > 40 * 1024 * 1024 {
            return None;
        }
    }
    let mut packet = FrameChannel::header(OP_ATOMIC_RECTS, session, bytes - 5);
    for v in [width, height, rects.len() as u16] {
        packet.extend_from_slice(&v.to_le_bytes());
    }
    for &(x, y, w, h) in rects {
        for v in [x, y, w, h] {
            packet.extend_from_slice(&v.to_le_bytes());
        }
        for row in y..y + h {
            let start = (usize::from(row) * usize::from(width) + usize::from(x)) * 4;
            packet.extend_from_slice(&rgba[start..start + usize::from(w) * 4]);
        }
    }
    Some(packet)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{timeout, Duration};

    #[test]
    fn atomic_rectangles_validate_all_geometry_and_payload_bounds() {
        let pixels: Vec<u8> = (0..64).collect();
        let bytes = atomic_rects(7, 4, 4, &[(1, 1, 2, 1), (0, 3, 4, 1)], &pixels).unwrap();
        assert_eq!(bytes[0], OP_ATOMIC_RECTS);
        assert_eq!(&bytes[5..11], &[4, 0, 4, 0, 2, 0]);
        assert_eq!(&bytes[19..27], &pixels[20..28]);
        assert_eq!(&bytes[35..], &pixels[48..64]);
        assert!(atomic_rects(1, 4, 4, &[(3, 0, 2, 1)], &pixels).is_none());
        assert!(atomic_rects(1, 4, 4, &[(0, 0, 4, 4); 641], &pixels).is_none());
        assert!(atomic_rects(1, 4, 4, &[(0, 0, 4, 4)], &pixels[..63]).is_none());
    }

    #[tokio::test]
    async fn full_4k_update_is_one_message_not_strips() {
        let (tx, mut rx) = mpsc::channel(16);
        let ch = FrameChannel {
            endpoint: String::new(),
            slot: Arc::new(Mutex::new(Some(tx))),
            budget: Arc::new(Semaphore::new(QUEUE_BYTES)),
        };
        let pixels = vec![19; 3840 * 2160 * 4];
        assert_eq!(
            ch.send_atomic_rects(7, 3840, 2160, &[(0, 0, 3840, 2160)], &pixels)
                .await,
            pixels.len() + 19
        );
        let packet = rx.recv().await.unwrap();
        assert_eq!(packet.bytes.len(), pixels.len() + 19);
        assert!(rx.try_recv().is_err());
        drop(packet);
        assert_eq!(ch.budget.available_permits(), QUEUE_BYTES);
    }

    #[tokio::test]
    async fn overflow_drops_sender_and_releases_budget() {
        let (tx, mut rx) = mpsc::channel(1);
        let ch = FrameChannel {
            endpoint: String::new(),
            slot: Arc::new(Mutex::new(Some(tx))),
            budget: Arc::new(Semaphore::new(16)),
        };
        ch.send(vec![1; 12]).await;
        assert_eq!(ch.budget.available_permits(), 4);
        ch.send(vec![2; 12]).await;
        assert!(ch.slot.lock().unwrap().is_none());
        drop(rx.recv().await.unwrap());
        assert_eq!(ch.budget.available_permits(), 16);
        assert!(rx.recv().await.is_none());
    }

    #[tokio::test]
    async fn large_rectangles_are_split_without_losing_coordinates() {
        let (tx, mut rx) = mpsc::channel(16);
        let ch = FrameChannel {
            endpoint: String::new(),
            slot: Arc::new(Mutex::new(Some(tx))),
            budget: Arc::new(Semaphore::new(QUEUE_BYTES)),
        };
        let pixels = vec![19; 1024 * 2050 * 4];
        ch.send_rect(7, 3, 4, 1024, 2050, &pixels).await;
        let mut rows = 0;
        while let Ok(packet) = rx.try_recv() {
            let bytes = &packet.bytes;
            assert_eq!(u16::from_le_bytes([bytes[5], bytes[6]]), 3);
            assert_eq!(u16::from_le_bytes([bytes[7], bytes[8]]), 4 + rows);
            let height = u16::from_le_bytes([bytes[11], bytes[12]]);
            assert_eq!(bytes.len(), 13 + usize::from(height) * 1024 * 4);
            assert!(bytes.len() <= 4 * 1024 * 1024 + 13);
            rows += height;
        }
        assert_eq!(rows, 2050);
        assert_eq!(ch.budget.available_permits(), QUEUE_BYTES);
    }

    #[tokio::test]
    async fn rejects_bad_token_and_delivers_framed_rects() {
        let ch = FrameChannel::start().await.unwrap();
        let endpoint = ch.endpoint();

        let (base, _) = endpoint.rsplit_once('/').unwrap();
        let bad = format!("{base}/{:032x}", 0u128);
        assert!(
            tokio_tungstenite::connect_async(&bad).await.is_err(),
            "handshake with a wrong token must be refused"
        );

        let (mut ws, _) = tokio_tungstenite::connect_async(&endpoint).await.unwrap();

        // the sender is registered just after the server-side handshake, which
        // races this client's return from connect_async — frames sent before
        // registration are dropped by design, so send until one arrives
        let frame = loop {
            ch.send_rect(0, 1, 2, 3, 4, &[9u8; 48]).await;
            match timeout(Duration::from_millis(100), ws.next()).await {
                Ok(Some(Ok(Message::Binary(b)))) => break b,
                Ok(other) => panic!("unexpected websocket message: {other:?}"),
                Err(_) => {} // not registered yet; retry
            }
        };

        assert_eq!(frame[0], OP_RECT);
        assert_eq!(&frame[1..5], &0u32.to_le_bytes());
        // x=1 y=2 w=3 h=4, little-endian u16s
        assert_eq!(&frame[5..13], &[1, 0, 2, 0, 3, 0, 4, 0]);
        assert_eq!(&frame[13..], &[9u8; 48][..]);
    }
}
