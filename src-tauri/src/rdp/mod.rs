//! Direct RDP compatibility sessions: TLS key trust, NLA, bitmap graphics and input.
pub mod auth;
mod input;
mod limits;
#[cfg(all(windows, feature = "rdp-freerdp"))]
mod native;
mod presentation;
pub mod trust;
mod wire;

use crate::{
    frames::FrameChannel,
    rfb::{framebuffer::Framebuffer, Error, ServerInfo},
};
use ironrdp_connector::connection_activation::ConnectionActivationState;
use ironrdp_connector::{BitmapConfig, ClientConnector, Config, Credentials, DesktopSize};
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_pdu::input::{fast_path::FastPathInputEvent, mouse::PointerFlags, MousePdu};
use ironrdp_session::{image::DecodedImage, ActiveStageBuilder, ActiveStageOutput};
use std::{
    collections::BTreeSet,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};
use tauri::{Emitter, Manager};
use tokio::{
    net::TcpStream,
    sync::{mpsc, Notify},
    time::{timeout, Duration},
};

enum Command {
    Key(u32, bool, Option<String>),
    Pointer(u16, u16, u8),
    Text(String),
    Refresh,
    Release,
}
struct Inner {
    tx: mpsc::Sender<Command>,
    fb: Mutex<Framebuffer>,
    active: AtomicBool,
    audio: AudioControl,
    closed: AtomicBool,
    user_closed: AtomicBool,
    stop: Notify,
}
#[derive(Clone)]
pub struct SessionHandle(Arc<Inner>);

struct AudioControl {
    supported: bool,
    muted: AtomicBool,
    foreground: AtomicBool,
    status: AtomicU32,
}
#[derive(serde::Serialize)]
pub struct AudioState {
    supported: bool,
    muted: bool,
    status: u32,
}
impl AudioControl {
    fn new(supported: bool) -> Self {
        Self {
            supported,
            muted: AtomicBool::new(false),
            foreground: AtomicBool::new(false),
            status: AtomicU32::new(0),
        }
    }
    fn effective_mute(&self) -> bool {
        self.muted.load(Ordering::SeqCst) || !self.foreground.load(Ordering::SeqCst)
    }
}

impl SessionHandle {
    pub fn audio_state(&self) -> AudioState {
        AudioState {
            supported: self.0.audio.supported,
            muted: self.0.audio.muted.load(Ordering::SeqCst),
            status: self.0.audio.status.load(Ordering::SeqCst),
        }
    }
    pub fn set_audio_muted(&self, muted: bool) -> Result<AudioState, String> {
        if self.0.closed.load(Ordering::SeqCst) {
            return Err("RDP session is closed".into());
        }
        if !self.0.audio.supported {
            return Err("Audio playback requires the Windows FreeRDP backend".into());
        }
        self.0.audio.muted.store(muted, Ordering::SeqCst);
        Ok(self.audio_state())
    }
    pub fn set_audio_foreground(&self, foreground: bool) {
        self.0.audio.foreground.store(foreground, Ordering::SeqCst);
    }
    fn send(&self, command: Command) -> Result<(), Error> {
        if self.0.closed.load(Ordering::SeqCst) {
            return Err("RDP session is closed".into());
        }
        if self.0.tx.try_send(command).is_err() {
            // Never silently lose key-up or button-up events under backpressure.
            self.0.closed.store(true, Ordering::SeqCst);
            self.0.stop.notify_one();
            return Err("RDP input queue exhausted; session closed to avoid stuck input".into());
        }
        Ok(())
    }
    pub async fn send_key(&self, key: u32, down: bool, code: Option<&str>) -> Result<(), Error> {
        if code.is_some_and(|s| s.len() > 32) {
            return Err("Invalid physical key".into());
        }
        self.send(Command::Key(key, down, code.map(str::to_owned)))
    }
    pub async fn send_pointer(&self, x: u16, y: u16, buttons: u8) -> Result<(), Error> {
        self.send(Command::Pointer(x, y, buttons))
    }
    pub async fn type_text(&self, text: &str) -> Result<(), Error> {
        if text.len() > 16 * 1024 {
            return Err("RDP typed text exceeds 16 KiB".into());
        }
        self.send(Command::Text(
            text.replace("\r\n", "\n").replace('\r', "\n"),
        ))
    }
    pub async fn request_update(&self) -> Result<(), Error> {
        self.send(Command::Refresh)
    }
    pub fn screenshot_png(&self) -> Result<Vec<u8>, Error> {
        self.0.fb.lock().unwrap().to_png()
    }
    pub fn dims(&self) -> (u16, u16) {
        let f = self.0.fb.lock().unwrap();
        (f.width, f.height)
    }
    pub fn is_active(&self) -> bool {
        self.0.active.load(Ordering::SeqCst)
    }
    pub fn set_active(&self, value: bool) {
        self.0.active.store(value, Ordering::SeqCst);
    }
    pub async fn release_input(&self) {
        let _ = self.send(Command::Release);
    }
    pub async fn shutdown(&self) {
        self.0.user_closed.store(true, Ordering::SeqCst);
        self.0.closed.store(true, Ordering::SeqCst);
        self.0.stop.notify_one();
    }
}

fn check_size(width: u16, height: u16) -> Result<(), Error> {
    if width < 200
        || height < 200
        || width > 4096
        || height > 2400
        || u64::from(width) * u64::from(height) > 10_000_000
    {
        return Err("RDP desktop must be 200..4096 by 200..2400, at most 10 million pixels".into());
    }
    Ok(())
}

fn config(width: u16, height: u16, username: String, password: String) -> Config {
    let (domain, username) = match username.split_once('\\') {
        Some((d, u)) => (Some(d.to_owned()), u.to_owned()),
        None => (None, username),
    };
    Config {
        desktop_size: DesktopSize { width, height },
        desktop_scale_factor: 0,
        enable_tls: false,
        enable_credssp: true,
        credentials: Credentials::UsernamePassword { username, password },
        domain,
        client_build: 0,
        client_name: "Seance".into(),
        keyboard_type: ironrdp_pdu::gcc::KeyboardType::IbmEnhanced,
        keyboard_subtype: 0,
        keyboard_functional_keys_count: 12,
        keyboard_layout: 0,
        ime_file_name: String::new(),
        bitmap: Some(BitmapConfig {
            lossy_compression: false,
            color_depth: 32,
            codecs: Default::default(),
        }),
        dig_product_id: String::new(),
        client_dir: String::new(),
        alternate_shell: String::new(),
        work_dir: String::new(),
        platform: ironrdp_pdu::rdp::capability_sets::MajorPlatformType::UNSPECIFIED,
        hardware_id: None,
        request_data: None,
        autologon: false,
        enable_audio_playback: false,
        performance_flags: Default::default(),
        license_cache: None,
        timezone_info: Default::default(),
        compression_type: None,
        enable_server_pointer: true,
        pointer_software_rendering: true,
        multitransport_flags: None,
    }
}

async fn negotiate(
    host: &str,
    port: u16,
    configuration: Config,
) -> Result<(ClientConnector, tokio_native_tls::TlsStream<TcpStream>), Error> {
    timeout(Duration::from_secs(15), async {
        let stream = TcpStream::connect((host, port)).await?;
        stream.set_nodelay(true)?;
        let mut connector = ClientConnector::new(configuration, stream.local_addr()?);
        let mut wire = wire::Wire::new(stream);
        for _ in 0..16 {
            if connector.should_perform_security_upgrade() {
                break;
            }
            wire.step(&mut connector).await?;
        }
        if !connector.should_perform_security_upgrade() {
            return Err::<_, Error>("RDP negotiation did not reach TLS".into());
        }
        // Provisional TLS: caller MUST verify the endpoint key before CredSSP.
        let tls = native_tls::TlsConnector::builder()
            .min_protocol_version(Some(native_tls::Protocol::Tlsv12))
            .danger_accept_invalid_certs(true)
            .danger_accept_invalid_hostnames(true)
            .build()?;
        let tls = tokio_native_tls::TlsConnector::from(tls)
            .connect(host, wire.into_stream()?)
            .await?;
        Ok((connector, tls))
    })
    .await
    .map_err(|_| "RDP TCP/TLS negotiation timed out")?
}

pub async fn connect(
    app: tauri::AppHandle,
    frames: FrameChannel,
    id: u32,
    host: String,
    port: u16,
    username: Option<String>,
    password: Option<String>,
    width: u16,
    height: u16,
    auth_mode: auth::AuthMode,
    smartcard_consent: bool,
) -> Result<(SessionHandle, ServerInfo), Error> {
    check_size(width, height)?;
    auth::validate(
        auth_mode,
        &host,
        password.as_deref(),
        smartcard_consent,
        cfg!(all(windows, feature = "rdp-freerdp")),
    )?;
    if host.is_empty()
        || host.len() > 253
        || host.chars().any(|c| c.is_whitespace() || c.is_control())
        || port == 0
    {
        return Err("Invalid RDP endpoint".into());
    }
    let username = username
        .filter(|u| !u.trim().is_empty())
        .or_else(|| (auth_mode == auth::AuthMode::Smartcard).then(String::new))
        .ok_or("RDP requires a username")?;
    let password = password
        .or_else(|| (auth_mode == auth::AuthMode::Smartcard).then(String::new))
        .ok_or("RDP requires an account password, not a Windows Hello PIN")?;
    if username.len() > 256 || password.len() > 4096 {
        return Err("RDP credentials exceed size limits".into());
    }
    #[cfg(all(windows, feature = "rdp-freerdp"))]
    {
        return native::connect(
            app, frames, id, host, port, username, password, width, height, auth_mode,
        )
        .await;
    }
    #[allow(unreachable_code)]
    let (mut connector, tls) =
        negotiate(&host, port, config(width, height, username, password)).await?;
    let cert = tls
        .get_ref()
        .peer_certificate()?
        .ok_or("RDP host did not provide a TLS certificate")?
        .to_der()?;
    let (fingerprint, public_key) = trust::certificate_keys(&cert)?;
    trust::verify(
        &app,
        &app.state::<trust::TrustPrompts>(),
        &host,
        port,
        &fingerprint,
    )
    .await?;
    connector.mark_security_upgrade_as_done();
    let mut wire = wire::Wire::new(tls);
    let result=timeout(Duration::from_secs(25),wire.authenticate(connector,host.clone(),public_key)).await
        .map_err(|_|"RDP authentication/activation timed out")?
        .map_err(|_|"RDP authentication or activation failed. Check the account password, remote-login permission, and NLA/NTLM policy.")?;
    let size = result.desktop_size;
    check_size(size.width, size.height)?;
    let (tx, rx) = mpsc::channel(256);
    let handle = SessionHandle(Arc::new(Inner {
        tx,
        fb: Mutex::new(Framebuffer::new(size.width, size.height)),
        active: AtomicBool::new(true),
        audio: AudioControl::new(false),
        closed: AtomicBool::new(false),
        user_closed: AtomicBool::new(false),
        stop: Notify::new(),
    }));
    let worker = handle.clone();
    tauri::async_runtime::spawn(async move {
        let outcome = tokio::select! {
            result=run(&app,&worker,&frames,id,wire,result,rx)=>result,
            _=worker.0.stop.notified()=>Ok(()),
        };
        worker.0.closed.store(true, Ordering::SeqCst);
        let user_closed = worker.0.user_closed.load(Ordering::SeqCst);
        if !user_closed {
            let _=app.emit("rfb-disconnected",serde_json::json!({"id":id,"reason":if outcome.is_ok(){"RDP session ended"}else{"RDP session failed or violated a protocol limit"}}));
        }
    });
    Ok((
        handle,
        ServerInfo {
            width: size.width,
            height: size.height,
            name: host,
            security: "rdp-nla-tofu".into(),
            encrypted: true,
        },
    ))
}

fn mouse(x: u16, y: u16, flags: PointerFlags, wheel: i16) -> FastPathInputEvent {
    FastPathInputEvent::MouseEvent(MousePdu {
        flags,
        x_position: x,
        y_position: y,
        number_of_wheel_rotation_units: wheel,
    })
}

async fn run(
    app: &tauri::AppHandle,
    handle: &SessionHandle,
    frames: &FrameChannel,
    id: u32,
    mut wire: wire::Wire<tokio_native_tls::TlsStream<TcpStream>>,
    result: ironrdp_connector::ConnectionResult,
    mut rx: mpsc::Receiver<Command>,
) -> Result<(), Error> {
    let size = result.desktop_size;
    let mut image = DecodedImage::new(PixelFormat::RgbA32, size.width, size.height);
    let activation = result.activation_factory;
    let io_channel = result.io_channel_id;
    let mut limits = limits::GraphicsLimits::default();
    let mut stage = ActiveStageBuilder {
        static_channels: result.static_channels,
        user_channel_id: result.user_channel_id,
        io_channel_id: result.io_channel_id,
        message_channel_id: result.message_channel_id,
        share_id: result.share_id,
        compression_type: result.compression_type,
        enable_server_pointer: result.enable_server_pointer,
        pointer_software_rendering: result.pointer_software_rendering,
    }
    .build();
    let mut keys = BTreeSet::new();
    let mut buttons = 0u8;
    let mut position = (0, 0);
    let mut dirty = presentation::DirtyTiles::new(size.width, size.height);
    let mut refresh = true;
    let mut cursor_hidden = false;
    let mut tick = tokio::time::interval(Duration::from_millis(33));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut sample_start = Instant::now();
    let (mut network_bytes, mut local_bytes, mut publications) = (0u64, 0u64, 0u64);
    let (mut decode_ms, mut prepare_ms, mut enqueue_ms) = (0.0, 0.0, 0.0);
    loop {
        let outputs = tokio::select! {
            packet=wire.pdu()=>{
                let (action,data)=packet?;
                network_bytes += data.len() as u64;
                let start = Instant::now();
                limits.check(action,&data,image.width(),image.height(),io_channel)?;
                let outputs = stage.process(&mut image,action,&data)?;
                decode_ms += start.elapsed().as_secs_f64() * 1000.0;
                outputs
            },
            command=rx.recv()=>{
                let Some(command)=command else {return Ok(());};
                let mut events=Vec::new();
                match command {
                    Command::Refresh=>{refresh=true;continue;},
                    Command::Key(key,down,code)=>{
                        if let Some(scan)=code.as_deref().and_then(input::scan_code).or_else(||input::keysym_scan(key)) {
                            if down {keys.insert(scan);}else{keys.remove(&scan);}
                            events.push(input::scan_event(scan,down));
                        }else{events=input::unicode_events(key,down);}
                    },
                    Command::Pointer(x,y,new)=>{
                        position=(x.min(image.width()-1),y.min(image.height()-1));
                        events.push(mouse(position.0,position.1,PointerFlags::MOVE,0));
                        for (bit,flag) in [(1,PointerFlags::LEFT_BUTTON),(2,PointerFlags::MIDDLE_BUTTON_OR_WHEEL),(4,PointerFlags::RIGHT_BUTTON)] {
                            if (buttons^new)&bit!=0 {events.push(mouse(position.0,position.1,flag|if new&bit!=0{PointerFlags::DOWN}else{PointerFlags::empty()},0));}
                        }
                        if new&8!=0 {events.push(mouse(position.0,position.1,PointerFlags::VERTICAL_WHEEL,120));}
                        if new&16!=0 {events.push(mouse(position.0,position.1,PointerFlags::VERTICAL_WHEEL,-120));}
                        buttons=new&7;
                    },
                    Command::Release|Command::Text(_)=>{
                        for scan in std::mem::take(&mut keys){events.push(input::scan_event(scan,false));}
                        for (bit,flag) in [(1,PointerFlags::LEFT_BUTTON),(2,PointerFlags::MIDDLE_BUTTON_OR_WHEEL),(4,PointerFlags::RIGHT_BUTTON)] {
                            if buttons&bit!=0 {events.push(mouse(position.0,position.1,flag,0));}
                        }
                        buttons=0;
                        if let Command::Text(text)=command {
                            for c in text.chars(){
                                if c=='\n'||c=='\t' {let scan=if c=='\n'{0x1c}else{0x0f};events.extend([input::scan_event(scan,true),input::scan_event(scan,false)]);}
                                else {events.extend(input::unicode_events(c as u32,true));events.extend(input::unicode_events(c as u32,false));}
                            }
                        }
                    },
                }
                let mut outputs=Vec::new();
                for chunk in events.chunks(32) {outputs.extend(stage.process_fastpath_input(&mut image,chunk)?);}
                outputs
            },
            _=tick.tick()=>{
                let start = Instant::now();
                let rects = dirty.take(refresh);
                refresh = false;
                if !rects.is_empty() {
                    // Preserve sparse damage and update the authoritative MCP snapshot
                    // without allocating an intermediate packed copy of each rectangle.
                    let stride=usize::from(image.width())*4;
                    {
                        let mut fb = handle.0.fb.lock().unwrap();
                        for &(x,y,w,h) in &rects {
                            for row in y..y+h {
                                let offset=usize::from(row)*stride+usize::from(x)*4;
                                fb.blit(x,row,w,1,&image.data()[offset..offset+usize::from(w)*4]);
                            }
                        }
                    }
                    prepare_ms += start.elapsed().as_secs_f64()*1000.0;
                    if handle.is_active() {
                        let start = Instant::now();
                        let bytes=frames.send_atomic_rects(id,image.width(),image.height(),&rects,image.data()).await;
                        enqueue_ms += start.elapsed().as_secs_f64()*1000.0;
                        if bytes > 0 { publications+=1; local_bytes+=bytes as u64; }
                        else { refresh=true; }
                        if cursor_hidden { frames.send_cursor(id,0,0,0,0,&[]).await; }
                        else { frames.send_default_cursor(id).await; }
                    }
                }
                let period_ms=sample_start.elapsed().as_secs_f64()*1000.0;
                if period_ms >= 1000.0 {
                    let _=app.emit("rdp-performance",serde_json::json!({
                        "id":id,"periodMs":period_ms,"networkBytes":network_bytes,
                        "localBytes":local_bytes,"publications":publications,
                        "decodeMs":decode_ms,"prepareMs":prepare_ms,"enqueueMs":enqueue_ms
                    }));
                    sample_start=Instant::now();
                    (network_bytes,local_bytes,publications)=(0,0,0);
                    (decode_ms,prepare_ms,enqueue_ms)=(0.0,0.0,0.0);
                }
                continue;
            },
        };
        for output in outputs {
            match output {
                ActiveStageOutput::ResponseFrame(data) => wire.write(&data).await?,
                ActiveStageOutput::GraphicsUpdate(rect) => {
                    if rect.left > rect.right
                        || rect.top > rect.bottom
                        || rect.right >= image.width()
                        || rect.bottom >= image.height()
                    {
                        return Err("Invalid RDP graphics region".into());
                    }
                    dirty.mark(rect.left, rect.top, rect.right, rect.bottom);
                }
                ActiveStageOutput::Terminate(_) => return Ok(()),
                ActiveStageOutput::PointerDefault => {
                    cursor_hidden = false;
                    frames.send_default_cursor(id).await;
                }
                ActiveStageOutput::PointerHidden => {
                    cursor_hidden = true;
                    frames.send_cursor(id, 0, 0, 0, 0, &[]).await;
                }
                ActiveStageOutput::DeactivateAll => {
                    limits = limits::GraphicsLimits::default();
                    timeout(Duration::from_secs(15), async {
                        let mut seq = activation.create();
                        for _ in 0..512 {
                            wire.step(&mut seq).await?;
                            if let ConnectionActivationState::Finalized {
                                desktop_size,
                                share_id,
                                enable_server_pointer,
                                pointer_software_rendering,
                            } = seq.connection_activation_state()
                            {
                                check_size(desktop_size.width, desktop_size.height)?;
                                image = DecodedImage::new(
                                    PixelFormat::RgbA32,
                                    desktop_size.width,
                                    desktop_size.height,
                                );
                                stage.set_fastpath_processor(
                                    ironrdp_session::fast_path::ProcessorBuilder {
                                        io_channel_id: seq.io_channel_id(),
                                        user_channel_id: seq.user_channel_id(),
                                        share_id,
                                        enable_server_pointer,
                                        pointer_software_rendering,
                                        bulk_decompressor: None,
                                    }
                                    .build(),
                                );
                                stage.set_share_id(share_id);
                                stage.set_enable_server_pointer(enable_server_pointer);
                                handle
                                    .0
                                    .fb
                                    .lock()
                                    .unwrap()
                                    .resize(desktop_size.width, desktop_size.height);
                                frames
                                    .send_resize(id, desktop_size.width, desktop_size.height)
                                    .await;
                                return Ok::<_, Error>(());
                            }
                        }
                        Err("RDP reactivation exceeded step limit".into())
                    })
                    .await
                    .map_err(|_| "RDP reactivation timed out")??;
                    dirty = presentation::DirtyTiles::new(image.width(), image.height());
                    refresh = true;
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn audio_mute_is_per_session_and_foreground_only() {
        let (tx, _rx) = mpsc::channel(1);
        let h = SessionHandle(Arc::new(Inner {
            tx,
            fb: Mutex::new(Framebuffer::new(200, 200)),
            active: AtomicBool::new(true),
            audio: AudioControl::new(true),
            closed: AtomicBool::new(false),
            user_closed: AtomicBool::new(false),
            stop: Notify::new(),
        }));
        // Streaming (including a session shared with agents) alone cannot enable sound.
        assert!(h.is_active() && h.0.audio.effective_mute());
        h.set_audio_foreground(true);
        assert!(!h.0.audio.effective_mute());
        assert!(h.set_audio_muted(true).unwrap().muted);
        h.set_audio_foreground(false);
        h.set_audio_foreground(true);
        assert!(h.0.audio.effective_mute());
        h.set_audio_muted(false).unwrap();
        assert!(!h.0.audio.effective_mute());
        h.set_audio_foreground(false);
        assert!(h.0.audio.effective_mute());
        let other = AudioControl::new(false);
        assert!(!other.supported && !other.muted.load(Ordering::SeqCst));
        h.0.closed.store(true, Ordering::SeqCst);
        assert!(h.set_audio_muted(false).is_err());
    }
    #[tokio::test]
    #[ignore = "Requires SEANCE_RDP_PROBE_HOST; negotiates TLS only, never logs in or saves trust"]
    async fn live_tls_probe_without_credentials() {
        let host = std::env::var("SEANCE_RDP_PROBE_HOST").expect("set SEANCE_RDP_PROBE_HOST");
        let (connector, tls) = negotiate(
            &host,
            3389,
            config(3840, 2160, String::new(), String::new()),
        )
        .await
        .unwrap();
        assert!(connector.should_perform_security_upgrade());
        let cert = tls
            .get_ref()
            .peer_certificate()
            .unwrap()
            .unwrap()
            .to_der()
            .unwrap();
        let (fingerprint, key) = trust::certificate_keys(&cert).unwrap();
        assert!(!key.is_empty());
        println!("TLS-only probe succeeded. Observed SPKI SHA-256: {fingerprint}. Not independently verified or persisted.");
    }
    #[test]
    fn dimensions_and_nla_only_config() {
        assert!(check_size(3840, 2400).is_ok());
        assert!(check_size(3840, 2160).is_ok());
        assert!(check_size(65535, 65535).is_err());
        assert!(check_size(0, 0).is_err());
        let c = config(1920, 1080, "HOST\\user".into(), "test".into());
        assert!(!c.enable_tls);
        assert!(c.enable_credssp);
        assert!(!c.enable_audio_playback);
        assert_eq!(c.domain.as_deref(), Some("HOST"));
    }
}
