mod agent;
mod frames;
mod rdp;
mod rfb;
mod session;
mod settings;

use serde_json::json;
use session::{Protocol, SessionHandle};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Mutex;
use tauri::{Emitter, Listener, Manager, State};
use tauri_plugin_clipboard_manager::ClipboardExt;

/// All live sessions, keyed by tab id, plus which tab is focused (`active`) and
/// which ones the operator shared with the Agent Bridge (`shared`).
#[derive(Default)]
struct AppState(Mutex<AppInner>);

/// One open tab: its session plus the address the operator (or an approved
/// `open_saved_host`) connected to. The Agent Bridge matches targets against
/// this address, never against anything the remote server reports.
struct OpenTab {
    handle: SessionHandle,
    host: String,
    port: u16,
    protocol: Protocol,
}

#[derive(Default)]
struct AppInner {
    sessions: HashMap<u32, OpenTab>,
    next_id: u32,
    /// Tab ids allocated to connections still being set up. A session that
    /// drops before it is added is removed from here, so `open_session` can
    /// refuse to add a dead tab.
    connecting: HashSet<u32>,
    /// The tab the operator is currently viewing.
    active: Option<u32>,
    /// Tabs the Agent Bridge may act on, chosen by the operator (or approved
    /// by the operator through `open_saved_host`). Empty = follow the active tab.
    shared: BTreeSet<u32>,
}

impl AppState {
    fn get(&self, id: u32) -> Result<SessionHandle, String> {
        self.0
            .lock()
            .unwrap()
            .sessions
            .get(&id)
            .map(|t| t.handle.clone())
            .ok_or_else(|| format!("session {id} not found"))
    }

    fn get_active(&self, id: u32) -> Result<SessionHandle, String> {
        let inner = self.0.lock().unwrap();
        if inner.active != Some(id) {
            return Err(format!("session {id} is not the active tab"));
        }
        inner
            .sessions
            .get(&id)
            .map(|t| t.handle.clone())
            .ok_or_else(|| format!("session {id} not found"))
    }

    fn agent_tabs_locked(inner: &AppInner) -> Vec<agent::TabInfo> {
        let mut tabs: Vec<agent::TabInfo> = inner
            .sessions
            .iter()
            .map(|(id, t)| agent::TabInfo {
                id: *id,
                host: t.host.clone(),
                port: t.port,
                protocol: t.protocol,
                active: inner.active == Some(*id),
                shared: inner.shared.contains(id),
            })
            .collect();
        tabs.sort_by_key(|t| t.id);
        tabs
    }

    /// Every open tab as the Agent Bridge sees it: addresses, no handles.
    fn agent_tabs(&self) -> Vec<agent::TabInfo> {
        Self::agent_tabs_locked(&self.0.lock().unwrap())
    }

    /// The tab an Agent Bridge call acts on. `background` is true when that
    /// tab is not the one being viewed: the operator isn't watching it live.
    fn agent_target(
        &self,
        target: Option<&str>,
        saved: &[settings::SavedHost],
    ) -> Result<agent::Target, String> {
        let inner = self.0.lock().unwrap();
        let id = agent::resolve_target(&Self::agent_tabs_locked(&inner), saved, target)?;
        let t = inner
            .sessions
            .get(&id)
            .ok_or_else(|| format!("session {id} not found"))?;
        Ok(agent::Target {
            tab: id,
            session: t.handle.clone(),
            label: agent::tab_label(&t.host, t.port, t.protocol, saved),
            background: inner.active != Some(id),
        })
    }

    /// The open tab already connected to this endpoint, if any (oldest wins).
    fn find_tab(&self, host: &str, port: u16, protocol: Protocol) -> Option<u32> {
        self.0
            .lock()
            .unwrap()
            .sessions
            .iter()
            .filter(|(_, t)| {
                t.protocol == protocol && t.port == port && t.host.eq_ignore_ascii_case(host)
            })
            .map(|(id, _)| *id)
            .min()
    }

    /// The operator-facing name of an open tab (saved name, else host:port).
    fn tab_label(&self, id: u32, saved: &[settings::SavedHost]) -> String {
        let inner = self.0.lock().unwrap();
        inner
            .sessions
            .get(&id)
            .map(|t| agent::tab_label(&t.host, t.port, t.protocol, saved))
            .unwrap_or_else(|| format!("tab {id}"))
    }

    fn is_shared(&self, id: u32) -> bool {
        self.0.lock().unwrap().shared.contains(&id)
    }

    fn shared_ids(&self) -> Vec<u32> {
        self.0.lock().unwrap().shared.iter().copied().collect()
    }

    /// Share or unshare one tab. Returns whether the set actually changed.
    fn set_shared(&self, id: u32, shared: bool) -> Result<bool, String> {
        let mut inner = self.0.lock().unwrap();
        if shared && !inner.sessions.contains_key(&id) {
            return Err(format!("session {id} not found"));
        }
        Ok(if shared {
            inner.shared.insert(id)
        } else {
            inner.shared.remove(&id)
        })
    }

    /// Take a tab out of the state entirely. Returns the tab and whether it was
    /// shared. The webview picks the next tab to view and calls `set_active`;
    /// guessing here could leave the backend believing the operator views a
    /// different tab than the one on screen.
    fn remove_tab(&self, id: u32) -> Option<(OpenTab, bool)> {
        let mut inner = self.0.lock().unwrap();
        let tab = inner.sessions.remove(&id)?;
        let was_shared = inner.shared.remove(&id);
        if inner.active == Some(id) {
            inner.active = None;
        }
        Some((tab, was_shared))
    }

    /// Focused and shared tabs publish frames. Other VNC tabs pause requests;
    /// other RDP tabs still decode but suppress UI publication. Return newly
    /// visible handles so the caller can request a full repaint.
    fn resync_streaming(&self) -> Vec<SessionHandle> {
        let inner = self.0.lock().unwrap();
        let mut kick = Vec::new();
        for (id, t) in inner.sessions.iter() {
            let h = &t.handle;
            let want = Some(*id) == inner.active || inner.shared.contains(id);
            let was = h.is_active();
            h.set_active(want);
            if let SessionHandle::Rdp(rdp) = h {
                rdp.set_audio_foreground(Some(*id) == inner.active);
            }
            if want && !was {
                kick.push(h.clone());
            }
        }
        kick
    }
}

/// Repaint any tabs that just started streaming.
async fn kick_streaming(state: &AppState) {
    for h in state.resync_streaming() {
        let _ = h.request_update(false).await;
    }
}

// --- session lifecycle ------------------------------------------------------

/// Who opened a session. The operator's new tab takes focus. A tab opened by
/// an approved `open_saved_host` is shared with agents and leaves the
/// operator's view alone; the webview focuses it only if nothing else is open.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Opener {
    Operator,
    Agent,
}

#[allow(clippy::too_many_arguments)]
async fn open_session(
    app: tauri::AppHandle,
    state: &AppState,
    channel: &frames::FrameChannel,
    host: String,
    port: u16,
    username: Option<String>,
    password: Option<String>,
    protocol: Protocol,
    width: Option<u16>,
    height: Option<u16>,
    rdp_auth: rdp::auth::AuthMode,
    smartcard_consent: bool,
    opener: Opener,
) -> Result<serde_json::Value, String> {
    if protocol != Protocol::Rdp && (rdp_auth != rdp::auth::AuthMode::Password || smartcard_consent)
    {
        return Err("Smartcard authentication is only supported for RDP".into());
    }
    let id = {
        let mut inner = state.0.lock().unwrap();
        inner.next_id += 1;
        let id = inner.next_id;
        inner.connecting.insert(id);
        id
    };
    let frames = channel.clone();
    let connected = match protocol {
        Protocol::Vnc => rfb::connect(app, frames, id, host.clone(), port, username, password)
            .await
            .map(|(h, i)| (SessionHandle::Vnc(h), i)),
        Protocol::Rdp => rdp::connect(
            app,
            frames,
            id,
            host.clone(),
            port,
            username,
            password,
            width.unwrap_or(3840),
            height.unwrap_or(2160),
            rdp_auth,
            smartcard_consent,
        )
        .await
        .map(|(h, i)| (SessionHandle::Rdp(h), i)),
    };
    let (handle, info) = match connected {
        Ok(ok) => ok,
        Err(e) => {
            state.0.lock().unwrap().connecting.remove(&id);
            return Err(e.to_string());
        }
    };
    let added = {
        let mut inner = state.0.lock().unwrap();
        // gone from `connecting` = the server dropped it during setup
        let alive = inner.connecting.remove(&id);
        if alive {
            inner.sessions.insert(
                id,
                OpenTab {
                    handle: handle.clone(),
                    host,
                    port,
                    protocol,
                },
            );
            match opener {
                Opener::Operator => inner.active = Some(id),
                Opener::Agent => {
                    inner.shared.insert(id);
                }
            }
        }
        alive
    };
    if !added {
        handle.shutdown().await;
        return Err("the connection closed while it was being set up".into());
    }
    // the new tab (and any shared tab) streams; everything else pauses
    kick_streaming(state).await;
    Ok(json!({ "id": id, "info": info }))
}

/// The stored password for a saved host, read from the OS credential store
/// in the backend so it never reaches renderer JavaScript or an agent. RDP
/// only reuses a secret saved for the same account with password auth.
fn stored_password(
    app: &tauri::AppHandle,
    host: &str,
    port: u16,
    username: &Option<String>,
    protocol: Protocol,
) -> Result<Option<String>, String> {
    if protocol == Protocol::Rdp {
        let saved = settings::load(app);
        let record = saved
            .hosts
            .iter()
            .find(|h| h.protocol == protocol && h.host == host && h.port == port);
        if !record.is_some_and(|h| {
            h.has_password && &h.username == username && h.rdp_auth == rdp::auth::AuthMode::Password
        }) {
            return Err(
                "No saved RDP credentials for this account; enter the password again".into(),
            );
        }
    }
    Ok(host_secret_entry(host, port, protocol).and_then(|e| e.get_password().ok()))
}

/// Open a saved host with its stored credentials on behalf of an approved
/// `open_saved_host` call. The new tab is shared with agents and does not
/// take the operator's focus.
pub(crate) async fn open_saved_for_agent(
    app: &tauri::AppHandle,
    saved: &settings::SavedHost,
) -> Result<(u32, serde_json::Value), String> {
    if saved.protocol == Protocol::Rdp && saved.rdp_auth != rdp::auth::AuthMode::Password {
        return Err("smartcard hosts need the operator to connect them".into());
    }
    let password = stored_password(
        app,
        &saved.host,
        saved.port,
        &saved.username,
        saved.protocol,
    )?;
    let state = app.state::<AppState>();
    let channel = app.state::<frames::FrameChannel>();
    let opened = open_session(
        app.clone(),
        &state,
        &channel,
        saved.host.clone(),
        saved.port,
        saved.username.clone(),
        password,
        saved.protocol,
        saved.width,
        saved.height,
        rdp::auth::AuthMode::Password,
        false,
        Opener::Agent,
    )
    .await?;
    let id = opened["id"].as_u64().ok_or("connect returned no tab id")? as u32;
    // the webview adds the tab; it never steals the operator's focus
    let _ = app.emit(
        "agent-session-opened",
        json!({
            "id": id, "info": opened["info"], "host": saved.host, "port": saved.port,
            "username": saved.username, "protocol": saved.protocol,
            "rdp_auth": saved.rdp_auth,
        }),
    );
    emit_share_state(app);
    Ok((id, opened["info"].clone()))
}

/// Open a new session in its own tab. Returns `{ id, info }`.
#[tauri::command]
async fn connect(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    channel: State<'_, frames::FrameChannel>,
    host: String,
    port: u16,
    username: Option<String>,
    password: Option<String>,
    protocol: Option<Protocol>,
    width: Option<u16>,
    height: Option<u16>,
    rdp_auth: Option<rdp::auth::AuthMode>,
    smartcard_consent: Option<bool>,
) -> Result<serde_json::Value, String> {
    open_session(
        app,
        state.inner(),
        channel.inner(),
        host,
        port,
        username,
        password,
        protocol.unwrap_or_default(),
        width,
        height,
        rdp_auth.unwrap_or_default(),
        smartcard_consent.unwrap_or(false),
        Opener::Operator,
    )
    .await
}

/// Open a session using a password held in the OS credential store, without
/// returning that secret to renderer JavaScript.
#[tauri::command]
async fn connect_stored(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    channel: State<'_, frames::FrameChannel>,
    host: String,
    port: u16,
    username: Option<String>,
    protocol: Option<Protocol>,
    width: Option<u16>,
    height: Option<u16>,
) -> Result<serde_json::Value, String> {
    let protocol = protocol.unwrap_or_default();
    let password = stored_password(&app, &host, port, &username, protocol)?;
    open_session(
        app,
        state.inner(),
        channel.inner(),
        host,
        port,
        username,
        password,
        protocol,
        width,
        height,
        rdp::auth::AuthMode::Password,
        false,
        Opener::Operator,
    )
    .await
}

/// Close one tab's session. Safe to call for a tab the backend already
/// released because its server dropped it.
#[tauri::command]
async fn disconnect(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    id: u32,
) -> Result<(), String> {
    if let Some((tab, was_shared)) = state.remove_tab(id) {
        let bridge = app.state::<agent::AgentBridge>();
        bridge.clear_background(id);
        if was_shared {
            let name = tab_name(&app, &tab);
            bridge.audit_note(&format!(
                "operator closed {name} (tab {id}), so it is no longer shared with agents"
            ));
            emit_share_state(&app);
        }
        tab.handle.shutdown().await;
    }
    // shared tabs keep streaming; the next focused tab resumes via set_active
    kick_streaming(&state).await;
    Ok(())
}

/// The server dropped a session (a lab VM powering off, say). Release it in
/// the backend too, so its share and background acknowledgement end with it
/// and a reconnect starts unshared. The webview only forgets the tab on its
/// side; it does not have to be on screen for this to happen.
fn forget_dropped_session(app: &tauri::AppHandle, id: u32) {
    let state = app.state::<AppState>();
    let removed = state.remove_tab(id);
    let Some((tab, was_shared)) = removed else {
        // dropped before `open_session` added it: make it refuse the tab
        state.0.lock().unwrap().connecting.remove(&id);
        return;
    };
    let bridge = app.state::<agent::AgentBridge>();
    bridge.clear_background(id);
    if was_shared {
        let name = tab_name(app, &tab);
        bridge.audit_note(&format!(
            "{name} (tab {id}) disconnected, so it is no longer shared with agents"
        ));
        emit_share_state(app);
    }
    tauri::async_runtime::spawn(async move { tab.handle.shutdown().await });
}

fn tab_name(app: &tauri::AppHandle, tab: &OpenTab) -> String {
    agent::tab_label(
        &tab.host,
        tab.port,
        tab.protocol,
        &settings::load(app).hosts,
    )
}

/// Push the share set and background acknowledgements to the webview, which
/// renders them but never owns them.
pub(crate) fn emit_share_state(app: &tauri::AppHandle) {
    let _ = app.emit("agent-share-changed", share_state(app));
}

fn share_state(app: &tauri::AppHandle) -> serde_json::Value {
    let shared = app.state::<AppState>().shared_ids();
    let bridge = app.state::<agent::AgentBridge>();
    let acks: Vec<_> = bridge
        .background_acks()
        .into_iter()
        .map(|(tab, expires)| json!({ "tab": tab, "expires": expires }))
        .collect();
    json!({ "shared": shared, "acks": acks, "ack_minutes": bridge.ack_minutes() })
}

/// Switch the focused tab: pause the others (except shared tabs), resume this
/// one with a full frame.
#[tauri::command]
async fn set_active(state: State<'_, AppState>, id: u32) -> Result<(), String> {
    let previous = {
        let inner = state.0.lock().unwrap();
        inner
            .active
            .filter(|old| *old != id)
            .and_then(|old| inner.sessions.get(&old).map(|t| t.handle.clone()))
    };
    if let Some(previous) = previous {
        previous.release_input().await;
    }
    {
        let mut inner = state.0.lock().unwrap();
        if !inner.sessions.contains_key(&id) {
            return Err(format!("session {id} not found"));
        }
        inner.active = Some(id);
    }
    kick_streaming(&state).await;
    Ok(())
}

/// Share (or stop sharing) one tab with the Agent Bridge. A shared tab keeps
/// streaming even when the operator views another tab, so agents' screenshots
/// stay current. Both directions are audited; unsharing ends the tab's
/// background acknowledgement.
#[tauri::command]
async fn set_shared(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    id: u32,
    shared: bool,
) -> Result<(), String> {
    if state.set_shared(id, shared)? {
        let bridge = app.state::<agent::AgentBridge>();
        let name = state.tab_label(id, &settings::load(&app).hosts);
        if shared {
            bridge.audit_note(&format!("operator shared {name} (tab {id}) with agents"));
        } else {
            bridge.clear_background(id);
            bridge.audit_note(&format!(
                "operator stopped sharing {name} (tab {id}) with agents"
            ));
        }
        emit_share_state(&app);
    }
    kick_streaming(&state).await;
    Ok(())
}

// --- per-session input ------------------------------------------------------

#[tauri::command]
async fn release_input(state: State<'_, AppState>, session_id: u32) -> Result<(), String> {
    state.get_active(session_id)?.release_input().await;
    Ok(())
}

#[tauri::command]
fn rdp_trust_respond(
    prompts: State<'_, rdp::trust::TrustPrompts>,
    id: String,
    approved: bool,
) -> Result<(), String> {
    prompts.respond(&id, approved)
}

#[tauri::command]
fn rdp_audio_state(state: State<'_, AppState>, session_id: u32) -> Result<rdp::AudioState, String> {
    match state.get_active(session_id)? {
        SessionHandle::Rdp(h) => Ok(h.audio_state()),
        _ => Err("Not an RDP session".into()),
    }
}

#[tauri::command]
fn rdp_capabilities() -> serde_json::Value {
    serde_json::json!({ "smartcard": cfg!(all(windows, feature = "rdp-freerdp")) })
}

#[tauri::command]
fn rdp_set_audio_muted(
    state: State<'_, AppState>,
    session_id: u32,
    muted: bool,
) -> Result<rdp::AudioState, String> {
    match state.get_active(session_id)? {
        SessionHandle::Rdp(h) => h.set_audio_muted(muted),
        _ => Err("Not an RDP session".into()),
    }
}

#[tauri::command]
fn rdp_forget_trust(app: tauri::AppHandle, host: String, port: u16) -> Result<(), String> {
    rdp::trust::forget(&host, port).map_err(|e| e.to_string())?;
    app.state::<agent::AgentBridge>()
        .audit_note("operator reset an RDP host trust record");
    Ok(())
}

#[tauri::command]
async fn send_pointer(
    state: State<'_, AppState>,
    session_id: u32,
    x: u16,
    y: u16,
    buttons: u8,
) -> Result<(), String> {
    state
        .get_active(session_id)?
        .send_pointer(x, y, buttons)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn send_key(
    state: State<'_, AppState>,
    session_id: u32,
    keysym: u32,
    down: bool,
    code: Option<String>,
) -> Result<(), String> {
    state
        .get_active(session_id)?
        .send_physical_key(keysym, down, code.as_deref())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn type_text(
    state: State<'_, AppState>,
    session_id: u32,
    text: String,
) -> Result<(), String> {
    state
        .get_active(session_id)?
        .type_text(&text)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn type_clipboard(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    session_id: u32,
) -> Result<usize, String> {
    let text = app.clipboard().read_text().map_err(|e| e.to_string())?;
    if text.is_empty() {
        return Ok(0);
    }
    let count = text.chars().count();
    state
        .get_active(session_id)?
        .type_text(&text)
        .await
        .map_err(|e| e.to_string())?;
    Ok(count)
}

fn copy_to_clipboard(app: &tauri::AppHandle, text: String) -> Result<(), String> {
    app.clipboard().write_text(text).map_err(|e| e.to_string())
}

#[tauri::command]
async fn request_update(
    state: State<'_, AppState>,
    session_id: u32,
    incremental: bool,
) -> Result<(), String> {
    state
        .get(session_id)?
        .request_update(incremental)
        .await
        .map_err(|e| e.to_string())
}

// --- frame channel + agent bridge ------------------------------------------

/// Where the webview should connect for binary framebuffer traffic.
#[tauri::command]
fn frame_endpoint(channel: State<'_, frames::FrameChannel>) -> String {
    channel.endpoint()
}

/// MCP endpoint plus the current consent policy so the panel opens showing
/// reality. The bearer token is never returned to renderer JavaScript.
#[tauri::command]
fn agent_bridge_info(bridge: State<'_, agent::AgentBridge>) -> serde_json::Value {
    let (mode, allow) = bridge.consent_strings();
    serde_json::json!({
        "endpoint": bridge.endpoint(),
        "mode": mode,
        "allow": allow,
    })
}

#[tauri::command]
fn agent_copy_endpoint(
    app: tauri::AppHandle,
    bridge: State<'_, agent::AgentBridge>,
) -> Result<(), String> {
    copy_to_clipboard(&app, bridge.endpoint())
}

#[tauri::command]
fn agent_copy_bridge_token(
    app: tauri::AppHandle,
    bridge: State<'_, agent::AgentBridge>,
) -> Result<(), String> {
    copy_to_clipboard(&app, bridge.token())?;
    bridge.audit_note("operator copied the MCP bearer token");
    Ok(())
}

#[tauri::command]
fn agent_copy_add_command(
    app: tauri::AppHandle,
    bridge: State<'_, agent::AgentBridge>,
) -> Result<(), String> {
    let cmd = format!(
        "claude mcp add --transport http seance {} --header \"Authorization: Bearer {}\"",
        bridge.endpoint(),
        bridge.token()
    );
    copy_to_clipboard(&app, cmd)?;
    bridge.audit_note("operator copied the MCP registration command");
    Ok(())
}

// --- saved hosts (connection manager) ---------------------------------------
//
// Metadata lives in settings.json; passwords live only in the OS credential
// store under service "seance-hosts", keyed by "host:port". The webview asks
// for a secret just-in-time when connecting and never stores it.

const HOSTS_KEYRING: &str = "seance-hosts";

fn host_secret_entry(host: &str, port: u16, protocol: Protocol) -> Option<keyring::Entry> {
    keyring::Entry::new(HOSTS_KEYRING, &protocol.credential_key(host, port)).ok()
}

#[tauri::command]
fn hosts_list(app: tauri::AppHandle) -> Vec<settings::SavedHost> {
    settings::load(&app).hosts
}

/// Upsert a saved host after a successful connect (matched by host+port).
/// User-owned metadata is preserved on existing entries: `name` sticks once
/// set (renames go through `hosts_update_meta`), `group` only changes when
/// the caller supplies one, and `username` is never blanked by a
/// passwordless reconnect. `password` semantics: `None` leaves any stored
/// secret untouched; `Some("")` deletes it; `Some(p)` stores it. Returns the
/// updated list.
#[tauri::command]
fn hosts_save(
    app: tauri::AppHandle,
    mut entry: settings::SavedHost,
    mut password: Option<String>,
) -> Vec<settings::SavedHost> {
    if entry.protocol != Protocol::Rdp {
        entry.rdp_auth = rdp::auth::AuthMode::Password;
    }
    if entry.rdp_auth == rdp::auth::AuthMode::Smartcard {
        if let Some(secret) = password.as_mut() {
            zeroize::Zeroize::zeroize(secret);
        }
        password = Some(String::new()); // Never persist a PIN or reuse a saved password.
    }
    let mut s = settings::load(&app);
    let existing = s
        .hosts
        .iter()
        .position(|h| h.host == entry.host && h.port == entry.port && h.protocol == entry.protocol);
    if let Some(i) = existing {
        let old = &s.hosts[i];
        entry.name = old.name.clone();
        entry.has_password = old.has_password;
        if entry.group.is_none() {
            entry.group = old.group.clone();
        }
        if entry.username.is_none() {
            entry.username = old.username.clone();
        }
        if entry.protocol == Protocol::Rdp && entry.username != old.username {
            if let Some(secret) = host_secret_entry(&entry.host, entry.port, entry.protocol) {
                let _ = secret.delete_credential();
            }
            entry.has_password = false;
        }
    }
    match password.as_deref() {
        Some("") => {
            if let Some(e) = host_secret_entry(&entry.host, entry.port, entry.protocol) {
                let _ = e.delete_credential();
            }
            entry.has_password = false;
        }
        Some(p) => {
            if let Some(e) = host_secret_entry(&entry.host, entry.port, entry.protocol) {
                entry.has_password = e.set_password(p).is_ok();
            }
        }
        None => {}
    }
    match existing {
        Some(i) => s.hosts[i] = entry,
        None => s.hosts.push(entry),
    }
    settings::save(&app, &s);
    s.hosts
}

/// Explicit metadata edit from the UI: rename and/or re-file a saved host.
/// An empty `group` un-files it; an empty `name` is ignored.
#[tauri::command]
fn hosts_update_meta(
    app: tauri::AppHandle,
    host: String,
    port: u16,
    name: String,
    group: Option<String>,
    protocol: Option<Protocol>,
) -> Vec<settings::SavedHost> {
    let mut s = settings::load(&app);
    if let Some(h) = s
        .hosts
        .iter_mut()
        .find(|h| h.host == host && h.port == port && h.protocol == protocol.unwrap_or_default())
    {
        if !name.trim().is_empty() {
            h.name = name.trim().to_string();
        }
        h.group = group
            .map(|g| g.trim().to_string())
            .filter(|g| !g.is_empty());
    }
    settings::save(&app, &s);
    s.hosts
}

#[tauri::command]
fn hosts_delete(
    app: tauri::AppHandle,
    host: String,
    port: u16,
    protocol: Option<Protocol>,
) -> Vec<settings::SavedHost> {
    let protocol = protocol.unwrap_or_default();
    let mut s = settings::load(&app);
    s.hosts
        .retain(|h| !(h.host == host && h.port == port && h.protocol == protocol));
    if let Some(e) = host_secret_entry(&host, port, protocol) {
        let _ = e.delete_credential();
    }
    settings::save(&app, &s);
    s.hosts
}

/// Mint and persist a new MCP bearer token; the old one stops working
/// immediately.
#[tauri::command]
fn agent_rotate_token(bridge: State<'_, agent::AgentBridge>) {
    bridge.rotate_token();
}

/// Set the consent policy: "ask" | "autonomous" | an allow-list of tool names.
/// Persisted, so the operator's chosen posture survives restarts.
#[tauri::command]
fn agent_set_consent(
    app: tauri::AppHandle,
    bridge: State<'_, agent::AgentBridge>,
    mode: String,
    allow: Option<Vec<String>>,
) {
    let allow_list = allow.unwrap_or_default();
    let consent = match mode.as_str() {
        "autonomous" => agent::ConsentMode::Autonomous,
        "allowlist" => {
            agent::ConsentMode::AllowList(allow_list.iter().cloned().collect::<HashSet<_>>())
        }
        _ => agent::ConsentMode::Ask,
    };
    bridge.set_consent(consent);
    let mut s = settings::load(&app);
    s.consent_mode = Some(mode);
    s.allow_list = allow_list;
    settings::save(&app, &s);
}

/// The operator's answer to a pending consent prompt.
#[tauri::command]
fn agent_consent_respond(bridge: State<'_, agent::AgentBridge>, id: u64, approved: bool) {
    bridge.resolve_consent(id, approved);
}

/// The operator accepts responsibility for auto-approved agent actions on one
/// shared tab while they aren't watching it. Arms a per-tab, time-limited,
/// backend-held acknowledgement (audited). Returns its expiry in epoch ms.
#[tauri::command]
fn agent_accept_background(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    bridge: State<'_, agent::AgentBridge>,
    tab: u32,
) -> Result<u64, String> {
    if !state.is_shared(tab) {
        return Err("only a tab shared with agents can be accepted for unattended actions".into());
    }
    let name = state.tab_label(tab, &settings::load(&app).hosts);
    let expires = bridge.accept_background(tab, &format!("{name} (tab {tab})"));
    emit_share_state(&app);
    Ok(expires)
}

/// Shared tabs, live background acknowledgements and their duration, so a
/// freshly mounted panel shows the backend's truth.
#[tauri::command]
fn agent_share_state(app: tauri::AppHandle) -> serde_json::Value {
    share_state(&app)
}

/// How long a background acknowledgement lasts. Persisted and audited.
/// Existing acknowledgements keep the expiry they were given.
#[tauri::command]
fn agent_set_ack_minutes(
    app: tauri::AppHandle,
    bridge: State<'_, agent::AgentBridge>,
    minutes: u32,
) -> u32 {
    let minutes = bridge.set_ack_minutes(minutes);
    let mut s = settings::load(&app);
    s.background_ack_minutes = Some(minutes);
    settings::save(&app, &s);
    emit_share_state(&app);
    minutes
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(AppState::default())
        .manage(rdp::trust::TrustPrompts::default())
        .setup(|app| {
            let channel = tauri::async_runtime::block_on(frames::FrameChannel::start())
                .map_err(|e| e as Box<dyn std::error::Error>)?;
            app.manage(channel);
            let bridge =
                tauri::async_runtime::block_on(agent::AgentBridge::start(app.handle().clone()))
                    .map_err(|e| e as Box<dyn std::error::Error>)?;
            // Restore the operator's persisted consent posture — but never
            // silently come back up in "autonomous". A blanket auto-approve is
            // too dangerous to inherit across launches unattended; it must be
            // re-armed deliberately each session. Allow-list and ask persist.
            let saved = settings::load(app.handle());
            if let Some(mode) = saved.consent_mode.as_deref() {
                bridge.set_consent(match mode {
                    "allowlist" => {
                        agent::ConsentMode::AllowList(saved.allow_list.iter().cloned().collect())
                    }
                    _ => agent::ConsentMode::Ask,
                });
            }
            if let Some(minutes) = saved.background_ack_minutes {
                bridge.set_ack_minutes_quiet(minutes);
            }
            app.manage(bridge);
            // a session the server dropped leaves the backend even if the
            // webview never acts on the event
            let handle = app.handle().clone();
            app.listen("rfb-disconnected", move |event| {
                let id = serde_json::from_str::<serde_json::Value>(event.payload())
                    .ok()
                    .and_then(|v| v["id"].as_u64());
                if let Some(id) = id.and_then(|id| u32::try_from(id).ok()) {
                    forget_dropped_session(&handle, id);
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            frame_endpoint,
            rdp_trust_respond,
            rdp_audio_state,
            rdp_capabilities,
            rdp_set_audio_muted,
            rdp_forget_trust,
            release_input,
            agent_bridge_info,
            agent_copy_endpoint,
            agent_copy_bridge_token,
            agent_copy_add_command,
            agent_rotate_token,
            hosts_list,
            hosts_save,
            hosts_update_meta,
            hosts_delete,
            agent_set_consent,
            agent_consent_respond,
            agent_accept_background,
            agent_share_state,
            agent_set_ack_minutes,
            connect,
            connect_stored,
            disconnect,
            set_active,
            set_shared,
            send_pointer,
            send_key,
            type_text,
            type_clipboard,
            request_update
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
