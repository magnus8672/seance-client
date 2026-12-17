//! Persistent app settings: saved hosts and Agent Bridge preferences, as a
//! JSON file in the platform config dir. Secrets never live here — saved
//! host passwords go in the OS credential store (see `hosts_*` commands),
//! keyed by `host:port` for VNC and `rdp:host:port` for RDP. This file only
//! records that a secret exists.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tauri::{AppHandle, Manager};

#[derive(Serialize, Deserialize, Clone)]
pub struct SavedHost {
    #[serde(default)]
    pub protocol: crate::session::Protocol,
    #[serde(default)]
    pub rdp_auth: crate::rdp::auth::AuthMode,
    #[serde(default)]
    pub width: Option<u16>,
    #[serde(default)]
    pub height: Option<u16>,
    pub name: String,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub username: Option<String>,
    /// A password for this host exists in the OS credential store.
    #[serde(default)]
    pub has_password: bool,
    /// Optional user-named folder the host is filed under ("Lab A", "Home",
    /// …). `None` renders at the drawer's top level.
    #[serde(default)]
    pub group: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Settings {
    #[serde(default)]
    pub hosts: Vec<SavedHost>,
    /// Agent Bridge consent policy: "ask" | "allowlist" | "autonomous".
    #[serde(default)]
    pub consent_mode: Option<String>,
    #[serde(default)]
    pub allow_list: Vec<String>,
    /// How long the operator's acknowledgement for unattended agent actions on
    /// a shared background tab lasts, in minutes. `None` = the default (15).
    #[serde(default)]
    pub background_ack_minutes: Option<u32>,
}

fn path(app: &AppHandle) -> PathBuf {
    app.path()
        .app_config_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("settings.json")
}

pub fn load(app: &AppHandle) -> Settings {
    std::fs::read(path(app))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save(app: &AppHandle, s: &Settings) {
    let p = path(app);
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(s) {
        let _ = std::fs::write(p, bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_saved_hosts_migrate_without_changing_credentials() {
        let s: Settings = serde_json::from_str(
            r#"{"hosts":[{"name":"Lab","host":"lab","port":5900,"has_password":true}]}"#,
        )
        .unwrap();
        assert_eq!(s.hosts[0].protocol, crate::session::Protocol::Vnc);
        assert!(s.hosts[0].has_password);
        assert_eq!(s.hosts[0].width, None);
        assert_eq!(s.hosts[0].rdp_auth, crate::rdp::auth::AuthMode::Password);
    }
    #[test]
    fn rdp_profile_round_trips() {
        let host: SavedHost=serde_json::from_str(r#"{"name":"Tower","host":"tower","port":3389,"protocol":"rdp","width":3840,"height":2160}"#).unwrap();
        let host: SavedHost = serde_json::from_slice(&serde_json::to_vec(&host).unwrap()).unwrap();
        assert_eq!(host.protocol, crate::session::Protocol::Rdp);
        assert_eq!((host.width, host.height), (Some(3840), Some(2160)));
    }
    #[test]
    fn smartcard_profile_stores_mode_but_not_session_permission() {
        let host: SavedHost = serde_json::from_str(r#"{"name":"Card host","host":"desktop.lab.example","port":3389,"protocol":"rdp","rdp_auth":"smartcard"}"#).unwrap();
        let value = serde_json::to_value(host).unwrap();
        assert_eq!(value["rdp_auth"], "smartcard");
        assert!(value.get("smartcard_consent").is_none());
        assert!(value.get("password").is_none());
    }
}
