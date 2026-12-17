//! Shared session dispatch. Authorization stays in AppState and AgentBridge.
use crate::{rdp, rfb};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Vnc,
    Rdp,
}

impl Protocol {
    pub fn credential_key(self, host: &str, port: u16) -> String {
        match self {
            Self::Vnc => format!("{host}:{port}"), // Preserve existing keyring entries.
            Self::Rdp => format!("rdp:{host}:{port}"),
        }
    }
}

#[derive(Clone)]
pub enum SessionHandle {
    Vnc(rfb::SessionHandle),
    Rdp(rdp::SessionHandle),
}

impl SessionHandle {
    pub async fn send_pointer(&self, x: u16, y: u16, buttons: u8) -> Result<(), rfb::Error> {
        match self {
            Self::Vnc(h) => h.send_pointer(x, y, buttons).await,
            Self::Rdp(h) => h.send_pointer(x, y, buttons).await,
        }
    }
    pub async fn send_key(&self, key: u32, down: bool) -> Result<(), rfb::Error> {
        self.send_physical_key(key, down, None).await
    }
    pub async fn send_physical_key(
        &self,
        key: u32,
        down: bool,
        code: Option<&str>,
    ) -> Result<(), rfb::Error> {
        match self {
            Self::Vnc(h) => h.send_key(key, down).await,
            Self::Rdp(h) => h.send_key(key, down, code).await,
        }
    }
    pub async fn type_text(&self, text: &str) -> Result<(), rfb::Error> {
        match self {
            Self::Vnc(h) => h.type_text(text).await,
            Self::Rdp(h) => h.type_text(text).await,
        }
    }
    pub async fn request_update(&self, incremental: bool) -> Result<(), rfb::Error> {
        match self {
            Self::Vnc(h) => h.request_update(incremental).await,
            Self::Rdp(h) => h.request_update().await,
        }
    }
    pub fn screenshot_png(&self) -> Result<Vec<u8>, rfb::Error> {
        match self {
            Self::Vnc(h) => h.screenshot_png(),
            Self::Rdp(h) => h.screenshot_png(),
        }
    }
    pub fn dims(&self) -> (u16, u16) {
        match self {
            Self::Vnc(h) => h.dims(),
            Self::Rdp(h) => h.dims(),
        }
    }
    pub fn set_active(&self, active: bool) {
        match self {
            Self::Vnc(h) => h.set_active(active),
            Self::Rdp(h) => h.set_active(active),
        }
    }
    pub fn is_active(&self) -> bool {
        match self {
            Self::Vnc(h) => h.is_active(),
            Self::Rdp(h) => h.is_active(),
        }
    }
    pub fn remote_clipboard(&self) -> Result<String, rfb::Error> {
        match self {
            Self::Vnc(h) => Ok(h.remote_clipboard()),
            Self::Rdp(_) => {
                Err("RDP clipboard synchronization is not enabled; use paste as keystrokes".into())
            }
        }
    }
    pub async fn set_remote_clipboard(&self, text: &str) -> Result<(), rfb::Error> {
        match self {
            Self::Vnc(h) => h.set_remote_clipboard(text).await,
            Self::Rdp(_) => {
                Err("RDP clipboard synchronization is not enabled; use type_text".into())
            }
        }
    }
    pub async fn release_input(&self) {
        if let Self::Rdp(h) = self {
            h.release_input().await;
        }
    }
    pub async fn shutdown(&self) {
        match self {
            Self::Vnc(h) => h.shutdown().await,
            Self::Rdp(h) => h.shutdown().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credential_namespaces_preserve_vnc_and_isolate_rdp() {
        assert_eq!(Protocol::Vnc.credential_key("host", 5900), "host:5900");
        assert_ne!(
            Protocol::Vnc.credential_key("host", 3389),
            Protocol::Rdp.credential_key("host", 3389)
        );
        assert!(serde_json::from_str::<Protocol>("\"snc\"").is_err());
    }
}
