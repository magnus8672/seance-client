//! Opt-in FreeRDP worker. Only cancellation and atomic diagnostics cross threads.
use super::*;
use std::{
    ffi::{c_char, c_void, CString},
    panic::{catch_unwind, AssertUnwindSafe},
};
use tokio::sync::{oneshot, watch};
use zeroize::Zeroize;

#[repr(C)]
struct Callbacks {
    user: *mut c_void,
    verify: extern "C" fn(*mut c_void, *const u8, usize) -> i32,
    frame: extern "C" fn(*mut c_void, *const u8, u32, u32, u32, u32) -> i32,
    cursor: extern "C" fn(*mut c_void, u32, *const u8, u32, u32, u32, u32) -> i32,
}
#[repr(C)]
#[derive(Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct AudioDiagnostics {
    formats: u32,
    compatible: u32,
    packets: u32,
    received_bytes: u32,
    written_bytes: u32,
    completed_buffers: u32,
    muted_drops: u32,
    queue_drops: u32,
    invalid_drops: u32,
    error: u32,
    bits: u32,
    muted: u32,
    volume: u32,
    status: u32,
    sample_rate: u32,
}
#[repr(C)]
#[derive(Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct NativeDiagnostics {
    polls: u32,
    input_sent: u32,
    input_failed: u32,
    surface_commands: u32,
    frames_completed: u32,
    snapshots: u32,
    gfx_stage: u32,
    last_error: u32,
    graphics_status: u32,
    codec: u32,
    gfx_acks_sent: u32,
    gfx_ack_frame: u32,
    gfx_ack_decoded: u32,
    gfx_caps_version: u32,
    audio: AudioDiagnostics,
}
#[link(name = "seance-rdp")]
unsafe extern "C" {
    fn sr_new(
        host: *const c_char,
        port: u16,
        username: *const c_char,
        domain: *const c_char,
        password: *const c_char,
        width: u32,
        height: u32,
        callbacks: Callbacks,
    ) -> *mut c_void;
    fn sr_connect(session: *mut c_void) -> i32;
    fn sr_enable_smartcard(session: *mut c_void, owner: usize) -> i32;
    fn sr_poll(session: *mut c_void, wait_ms: u32) -> i32;
    fn sr_set_audio_muted(session: *mut c_void, muted: i32);
    fn sr_get_audio_status(session: *mut c_void) -> u32;
    fn sr_input(session: *mut c_void, kind: u32, flags: u16, code: u16, x: u16, y: u16) -> i32;
    fn sr_dimensions(session: *mut c_void, width: *mut u32, height: *mut u32);
    fn sr_take_decode_ms(session: *mut c_void) -> f64;
    fn sr_graphics_status(session: *mut c_void) -> u32;
    fn sr_last_codec(session: *mut c_void) -> u32;
    fn sr_diagnostics(session: *mut c_void, diagnostics: *mut NativeDiagnostics);
    fn sr_error(session: *mut c_void) -> u32;
    fn sr_abort(session: *mut c_void);
    fn sr_free(session: *mut c_void);
}
struct NativeSession(*mut c_void, Arc<Mutex<usize>>);
impl Drop for NativeSession {
    fn drop(&mut self) {
        *self.1.lock().unwrap() = 0;
        unsafe { sr_free(self.0) };
    }
}
struct Frame {
    width: u16,
    height: u16,
    pixels: Vec<u8>,
    codec: u32,
}
impl Frame {
    fn damage(&self, previous: Option<&Frame>) -> Vec<presentation::Rect> {
        let Some(previous) = previous.filter(|p| (p.width, p.height) == (self.width, self.height))
        else {
            return vec![(0, 0, self.width, self.height)];
        };
        let mut tiles = presentation::DirtyTiles::new(self.width, self.height);
        let stride = usize::from(self.width) * 4;
        for y in (0..self.height).step_by(128) {
            for x in (0..self.width).step_by(128) {
                let w = 128.min(self.width - x);
                let h = 128.min(self.height - y);
                let changed = (y..y + h).any(|row| {
                    let start = usize::from(row) * stride + usize::from(x) * 4;
                    let end = start + usize::from(w) * 4;
                    self.pixels[start..end] != previous.pixels[start..end]
                });
                if changed {
                    tiles.mark(x, y, x + w - 1, y + h - 1);
                }
            }
        }
        tiles.take(false)
    }
}
struct CallbackState {
    app: tauri::AppHandle,
    runtime: tokio::runtime::Handle,
    handle: SessionHandle,
    host: String,
    port: u16,
    error: Mutex<Option<String>>,
    frames: watch::Sender<Option<Arc<Frame>>>,
    cursors: watch::Sender<Arc<Cursor>>,
}

enum Cursor {
    Default,
    Hidden,
    Image {
        width: u16,
        height: u16,
        hot_x: u16,
        hot_y: u16,
        pixels: Vec<u8>,
    },
}
fn cursor_length(kind: u32, width: u32, height: u32, x: u32, y: u32) -> Option<usize> {
    match kind {
        0 | 1 if width == 0 && height == 0 && x == 0 && y == 0 => Some(0),
        2 if width > 0 && height > 0 && width <= 96 && height <= 96 && x < width && y < height => {
            Some(width as usize * height as usize * 4)
        }
        _ => None,
    }
}
impl Cursor {
    async fn send(&self, frames: &FrameChannel, id: u32) {
        match self {
            Self::Default => frames.send_default_cursor(id).await,
            Self::Hidden => frames.send_cursor(id, 0, 0, 0, 0, &[]).await,
            Self::Image {
                width,
                height,
                hot_x,
                hot_y,
                pixels,
            } => {
                frames
                    .send_cursor(id, *hot_x, *hot_y, *width, *height, pixels)
                    .await
            }
        }
    }
}
struct CursorDelivery {
    receiver: watch::Receiver<Arc<Cursor>>,
    refresh_seen: u64,
    was_active: bool,
}
impl CursorDelivery {
    fn new(receiver: watch::Receiver<Arc<Cursor>>) -> Self {
        Self {
            receiver,
            refresh_seen: u64::MAX,
            was_active: false,
        }
    }
    async fn tick(&mut self, active: bool, epoch: u64, frames: &FrameChannel, id: u32) {
        if active
            && (!self.was_active
                || epoch != self.refresh_seen
                || self.receiver.has_changed().unwrap_or(false))
        {
            let shape = self.receiver.borrow_and_update().clone();
            shape.send(frames, id).await;
            self.refresh_seen = epoch;
        }
        self.was_active = active;
    }
}
extern "C" fn cursor(
    user: *mut c_void,
    kind: u32,
    rgba: *const u8,
    width: u32,
    height: u32,
    hot_x: u32,
    hot_y: u32,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(length) = cursor_length(kind, width, height, hot_x, hot_y) else {
            return 0;
        };
        if user.is_null() || (length > 0 && rgba.is_null()) {
            return 0;
        }
        let state = unsafe { &*(user as *const CallbackState) };
        if state.handle.0.closed.load(Ordering::SeqCst) {
            return 0;
        }
        let shape = match kind {
            0 => Cursor::Default,
            1 => Cursor::Hidden,
            _ => Cursor::Image {
                width: width as u16,
                height: height as u16,
                hot_x: hot_x as u16,
                hot_y: hot_y as u16,
                pixels: unsafe { std::slice::from_raw_parts(rgba, length) }.to_vec(),
            },
        };
        state.cursors.send_replace(Arc::new(shape));
        1
    }))
    .unwrap_or(0)
}

extern "C" fn verify(user: *mut c_void, der: *const u8, length: usize) -> i32 {
    // No panic may unwind into the C library. Fail closed on parsing, storage,
    // operator rejection, or callback failure; this runs before CredSSP.
    catch_unwind(AssertUnwindSafe(|| {
        if user.is_null() || der.is_null() || length == 0 || length > 65536 {
            return 0;
        }
        let state = unsafe { &*(user as *const CallbackState) };
        if state.handle.0.closed.load(Ordering::SeqCst) {
            return 0;
        }
        let result = (|| -> Result<(), Error> {
            let (fingerprint, _) =
                trust::certificate_keys(unsafe { std::slice::from_raw_parts(der, length) })?;
            state.runtime.block_on(trust::verify(
                &state.app,
                &state.app.state::<trust::TrustPrompts>(),
                &state.host,
                state.port,
                &fingerprint,
            ))
        })();
        match result {
            Ok(()) => 1,
            Err(e) => {
                *state.error.lock().unwrap() = Some(e.to_string());
                0
            }
        }
    }))
    .unwrap_or(0)
}

extern "C" fn frame(
    user: *mut c_void,
    rgba: *const u8,
    width: u32,
    height: u32,
    stride: u32,
    codec: u32,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if user.is_null()
            || rgba.is_null()
            || width > 4096
            || height > 2400
            || width < 200
            || height < 200
            || stride < width * 4
            || stride > 4096 * 4 + 256
        {
            return 0;
        }
        let state = unsafe { &*(user as *const CallbackState) };
        if state.handle.0.closed.load(Ordering::SeqCst) {
            return 0;
        }
        let source = unsafe { std::slice::from_raw_parts(rgba, stride as usize * height as usize) };
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
        for row in source.chunks_exact(stride as usize) {
            pixels.extend_from_slice(&row[..width as usize * 4]);
        }
        {
            let mut fb = state.handle.0.fb.lock().unwrap();
            if (fb.width, fb.height) != (width as u16, height as u16) {
                fb.resize(width as u16, height as u16);
            }
            fb.blit(0, 0, width as u16, height as u16, &pixels);
        }
        // Only complete, self-contained snapshots are replaceable. A slow
        // webview cannot stall the protocol worker or build an unbounded queue.
        state.frames.send_replace(Some(Arc::new(Frame {
            width: width as u16,
            height: height as u16,
            pixels,
            codec,
        })));
        1
    }))
    .unwrap_or(0)
}

pub async fn connect(
    app: tauri::AppHandle,
    frames: FrameChannel,
    id: u32,
    host: String,
    port: u16,
    username: String,
    password: String,
    width: u16,
    height: u16,
    auth_mode: auth::AuthMode,
) -> Result<(SessionHandle, ServerInfo), Error> {
    let owner = app
        .get_webview_window("main")
        .and_then(|w| w.hwnd().ok())
        .map(|h| h.0 as usize)
        .unwrap_or(0);
    let (domain, username) = username
        .split_once('\\')
        .map(|(d, u)| (d.to_owned(), u.to_owned()))
        .unwrap_or((String::new(), username));
    let endpoint = CString::new(host.as_str()).map_err(|_| "Invalid RDP hostname")?;
    let account = CString::new(username).map_err(|_| "Invalid RDP username")?;
    let domain = CString::new(domain).map_err(|_| "Invalid RDP domain")?;
    let password = CString::new(password).map_err(|_| "Invalid RDP password")?;
    let (tx, mut rx) = mpsc::channel(256);
    let handle = SessionHandle(Arc::new(Inner {
        tx,
        fb: Mutex::new(Framebuffer::new(width, height)),
        active: AtomicBool::new(true),
        audio: AudioControl::new(true),
        closed: AtomicBool::new(false),
        user_closed: AtomicBool::new(false),
        stop: Notify::new(),
    }));
    let (frame_tx, frame_rx) = watch::channel(None);
    let (cursor_tx, cursor_rx) = watch::channel(Arc::new(Cursor::Default));
    let (ready_tx, ready_rx) = oneshot::channel();
    let refresh = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let worker_refresh = refresh.clone();
    let worker = handle.clone();
    let worker_app = app.clone();
    let publisher_app = app.clone();
    let runtime = tokio::runtime::Handle::current();
    let abort = Arc::new(Mutex::new(0usize));
    let monitor = abort.clone();
    let monitor_handle = handle.clone();
    let monitor_app = app.clone();
    tokio::spawn(async move {
        let mut sampled = Instant::now();
        let mut last_poll = 0;
        let mut poll_changed = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            {
                let pointer = monitor.lock().unwrap();
                if *pointer != 0 {
                    let muted = monitor_handle.0.closed.load(Ordering::SeqCst)
                        || monitor_handle.0.audio.effective_mute();
                    unsafe {
                        sr_set_audio_muted(*pointer as *mut c_void, i32::from(muted));
                    }
                    monitor_handle.0.audio.status.store(
                        unsafe { sr_get_audio_status(*pointer as *mut c_void) },
                        Ordering::SeqCst,
                    );
                }
            }
            if monitor_handle.0.closed.load(Ordering::SeqCst) {
                // The mutex excludes context destruction. Only cancellation and
                // the atomic-only diagnostics/audio accessors may cross threads.
                let pointer = monitor.lock().unwrap();
                if *pointer != 0 {
                    unsafe {
                        sr_abort(*pointer as *mut c_void);
                    }
                }
                break;
            }
            if sampled.elapsed() >= Duration::from_secs(1) {
                let sample = {
                    let pointer = monitor.lock().unwrap();
                    if *pointer == 0 {
                        None
                    } else {
                        let mut diagnostics = NativeDiagnostics::default();
                        unsafe { sr_diagnostics(*pointer as *mut c_void, &mut diagnostics) };
                        Some(diagnostics)
                    }
                };
                if let Some(diagnostics) = sample {
                    if diagnostics.polls != last_poll {
                        last_poll = diagnostics.polls;
                        poll_changed = Instant::now();
                    }
                    let _ = monitor_app.emit(
                        "rdp-native-health",
                        serde_json::json!({
                            "id": id, "pollAgeMs": poll_changed.elapsed().as_millis() as u64,
                            "counters": diagnostics,
                        }),
                    );
                }
                sampled = Instant::now();
            }
        }
    });
    let state = CallbackState {
        app,
        runtime,
        handle: handle.clone(),
        host: host.clone(),
        port,
        error: Mutex::new(None),
        frames: frame_tx,
        cursors: cursor_tx,
    };
    tokio::task::spawn_blocking(move || {
        let mut ready = Some(ready_tx);
        let outcome = (|| -> Result<(), Error> {
            let mut state = Box::new(state);
            let mut secret = password.into_bytes_with_nul();
            let raw = unsafe {
                sr_new(
                    endpoint.as_ptr(),
                    port,
                    account.as_ptr(),
                    domain.as_ptr(),
                    secret.as_ptr().cast(),
                    u32::from(width),
                    u32::from(height),
                    Callbacks {
                        user: (&mut *state as *mut CallbackState).cast(),
                        verify,
                        frame,
                        cursor,
                    },
                )
            };
            secret.zeroize();
            if raw.is_null() {
                return Err("Native RDP initialization failed".into());
            }
            let native = NativeSession(raw, abort.clone());
            if auth_mode == auth::AuthMode::Smartcard
                && unsafe { sr_enable_smartcard(raw, owner) } != 1
            {
                return Err("Native smartcard initialization failed".into());
            }
            *abort.lock().unwrap() = raw as usize;
            if worker.0.closed.load(Ordering::SeqCst) {
                return Ok(());
            }
            if unsafe { sr_connect(native.0) } != 1 {
                if let Some(error) = state.error.lock().unwrap().take() {
                    return Err(error.into());
                }
                return Err(format!(
                    "Native RDP connection failed (0x{:08X}); check credentials, card availability, domain DNS/KDC access and NLA policy",
                    unsafe { sr_error(native.0) }
                )
                .into());
            }
            let (mut w, mut h) = (0, 0);
            unsafe {
                sr_dimensions(native.0, &mut w, &mut h);
            }
            if w > 4096 || h > 2400 {
                return Err("Native RDP desktop exceeds limits".into());
            }
            check_size(w as u16, h as u16)?;
            if ready
                .take()
                .unwrap()
                .send(Ok((w as u16, h as u16)))
                .is_err()
            {
                return Ok(());
            }
            let mut input = InputState::default();
            let mut sampled = Instant::now();
            while !worker.0.closed.load(Ordering::SeqCst) {
                for _ in 0..32 {
                    let Ok(command) = rx.try_recv() else {
                        break;
                    };
                    if matches!(command, Command::Refresh) {
                        worker_refresh.fetch_add(1, Ordering::SeqCst);
                        state.frames.send_modify(|_| {});
                    } else {
                        input.process(&native, command, worker.dims())?;
                    }
                }
                match unsafe { sr_poll(native.0, 4) } {
                    1 => {}
                    0 => break,
                    _ => return Err(format!(
                        "Native RDP graphics or transport failed (0x{:08X}); reconnect to restore the display",
                        unsafe { sr_error(native.0) }
                    ).into()),
                }
                if sampled.elapsed().as_secs_f64() >= 1.0 {
                    let period_ms = sampled.elapsed().as_secs_f64() * 1000.0;
                    let decode_ms = unsafe { sr_take_decode_ms(native.0) };
                    let graphics_status = unsafe { sr_graphics_status(native.0) };
                    let codec = unsafe { sr_last_codec(native.0) };
                    let _ = worker_app.emit(
                        "rdp-native-decode",
                        serde_json::json!({"id":id,"periodMs":period_ms,"decodeMs":decode_ms,
                            "graphicsStatus":graphics_status,"codec":codec}),
                    );
                    sampled = Instant::now();
                }
            }
            input.process(&native, Command::Release, worker.dims()).ok();
            Ok(())
        })();
        if let Some(ready) = ready {
            let _ = ready
                .send(Err(outcome.err().map(|e| e.to_string()).unwrap_or_else(
                    || "Native RDP ended during connection".into(),
                )));
        } else if !worker.0.user_closed.load(Ordering::SeqCst) {
            let reason = outcome
                .err()
                .map(|e| e.to_string())
                .unwrap_or_else(|| "Native RDP session ended".into());
            let _ = worker_app.emit(
                "rfb-disconnected",
                serde_json::json!({"id":id,"reason":reason}),
            );
        }
        worker.0.closed.store(true, Ordering::SeqCst);
        worker.0.stop.notify_one();
    });
    let size = match timeout(Duration::from_secs(100), ready_rx).await {
        Ok(Ok(Ok(size))) => size,
        other => {
            handle.0.closed.store(true, Ordering::SeqCst);
            return Err(match other {
                Ok(Ok(Err(e))) => e,
                _ => "Native RDP connection timed out or stopped".into(),
            }
            .into());
        }
    };
    let publisher = handle.clone();
    tauri::async_runtime::spawn(publish(
        publisher,
        publisher_app,
        frames,
        id,
        frame_rx,
        cursor_rx,
        size,
        refresh,
    ));
    Ok((
        handle,
        ServerInfo {
            width: size.0,
            height: size.1,
            name: host,
            security: if auth_mode == auth::AuthMode::Smartcard {
                "rdp-smartcard-tofu"
            } else {
                "rdp-nla-tofu"
            }
            .into(),
            encrypted: true,
        },
    ))
}

async fn publish(
    handle: SessionHandle,
    app: tauri::AppHandle,
    frames: FrameChannel,
    id: u32,
    mut rx: watch::Receiver<Option<Arc<Frame>>>,
    cursors: watch::Receiver<Arc<Cursor>>,
    mut size: (u16, u16),
    refresh: Arc<std::sync::atomic::AtomicU64>,
) {
    let mut tick = tokio::time::interval(Duration::from_millis(16));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut sample = Instant::now();
    let (mut count, mut bytes, mut enqueue_ms) = (0u64, 0u64, 0.0);
    let mut codec = 0;
    let mut previous: Option<Arc<Frame>> = None;
    let mut refresh_seen = 0;
    let mut cursor_delivery = CursorDelivery::new(cursors);
    loop {
        tokio::select! { _=handle.0.stop.notified()=>break, _=tick.tick()=>{} }
        if handle.0.closed.load(Ordering::SeqCst) {
            break;
        }
        let active = handle.is_active();
        let epoch = refresh.load(Ordering::SeqCst);
        cursor_delivery.tick(active, epoch, &frames, id).await;
        if active && rx.has_changed().unwrap_or(false) {
            let latest = rx.borrow_and_update().clone();
            if let Some(frame) = latest {
                if size != (frame.width, frame.height) {
                    size = (frame.width, frame.height);
                    frames.send_resize(id, size.0, size.1).await;
                }
                let start = Instant::now();
                // Diff against the last ENQUEUED snapshot. An explicit refresh
                // epoch forces a full frame even if decode raced with reconnect.
                let epoch = refresh.load(Ordering::SeqCst);
                let rects = frame.damage(if epoch != refresh_seen {
                    None
                } else {
                    previous.as_deref()
                });
                let n = if rects.is_empty() {
                    0
                } else {
                    frames
                        .send_atomic_rects(id, size.0, size.1, &rects, &frame.pixels)
                        .await
                };
                enqueue_ms += start.elapsed().as_secs_f64() * 1000.0;
                if n > 0 {
                    count += 1;
                    bytes += n as u64;
                    refresh_seen = epoch;
                }
                codec = frame.codec;
                previous = if n > 0 || rects.is_empty() {
                    Some(frame)
                } else {
                    None
                };
            }
        }
        if sample.elapsed().as_secs_f64() >= 1.0 {
            let _=app.emit("rdp-performance",serde_json::json!({"id":id,"periodMs":sample.elapsed().as_secs_f64()*1000.0,
                "networkBytes":0,"localBytes":bytes,"publications":count,"decodeMs":0,"prepareMs":0,"enqueueMs":enqueue_ms,
                "backend":"FreeRDP / OpenH264","codec":codec}));
            sample = Instant::now();
            (count, bytes, enqueue_ms) = (0, 0, 0.0);
        }
    }
}

#[derive(Default)]
struct InputState {
    keys: BTreeSet<u16>,
    buttons: u8,
    x: u16,
    y: u16,
}
impl InputState {
    fn send(
        native: &NativeSession,
        kind: u32,
        flags: u16,
        code: u16,
        x: u16,
        y: u16,
    ) -> Result<(), Error> {
        if unsafe { sr_input(native.0, kind, flags, code, x, y) } == 0 {
            Err("Native RDP input failed".into())
        } else {
            Ok(())
        }
    }
    fn key(native: &NativeSession, scan: u16, down: bool) -> Result<(), Error> {
        Self::send(
            native,
            0,
            if down { 0x4000 } else { 0x8000 } | if scan & 0x100 != 0 { 0x0100 } else { 0 },
            scan & 0xff,
            0,
            0,
        )
    }
    fn unicode(native: &NativeSession, key: u32, down: bool) -> Result<(), Error> {
        for event in input::unicode_events(key, down) {
            if let FastPathInputEvent::UnicodeKeyboardEvent(_, unit) = event {
                Self::send(native, 1, if down { 0 } else { 0x8000 }, unit, 0, 0)?;
            }
        }
        Ok(())
    }
    fn process(
        &mut self,
        native: &NativeSession,
        command: Command,
        size: (u16, u16),
    ) -> Result<(), Error> {
        match command {
            Command::Key(key, down, code) => {
                if let Some(scan) = code
                    .as_deref()
                    .and_then(input::scan_code)
                    .or_else(|| input::keysym_scan(key))
                {
                    if down {
                        self.keys.insert(scan);
                    } else {
                        self.keys.remove(&scan);
                    }
                    Self::key(native, scan, down)?;
                } else {
                    Self::unicode(native, key, down)?;
                }
            }
            Command::Pointer(x, y, new) => {
                self.x = x.min(size.0 - 1);
                self.y = y.min(size.1 - 1);
                Self::send(native, 2, 0x0800, 0, self.x, self.y)?;
                for (bit, flag) in [(1, 0x1000), (2, 0x4000), (4, 0x2000)] {
                    if (self.buttons ^ new) & bit != 0 {
                        Self::send(
                            native,
                            2,
                            flag | if new & bit != 0 { 0x8000 } else { 0 },
                            0,
                            self.x,
                            self.y,
                        )?;
                    }
                }
                if new & 8 != 0 {
                    Self::send(native, 2, 0x0200 | 120, 0, self.x, self.y)?;
                }
                if new & 16 != 0 {
                    Self::send(native, 2, 0x0200 | 0x0100 | 0x88, 0, self.x, self.y)?;
                }
                self.buttons = new & 7;
            }
            Command::Text(_) | Command::Release => {
                for scan in std::mem::take(&mut self.keys) {
                    Self::key(native, scan, false)?;
                }
                for (bit, flag) in [(1, 0x1000), (2, 0x4000), (4, 0x2000)] {
                    if self.buttons & bit != 0 {
                        Self::send(native, 2, flag, 0, self.x, self.y)?;
                    }
                }
                self.buttons = 0;
                if let Command::Text(text) = command {
                    for ch in text.chars() {
                        if ch == '\n' || ch == '\t' {
                            let scan = if ch == '\n' { 0x1c } else { 0x0f };
                            Self::key(native, scan, true)?;
                            Self::key(native, scan, false)?;
                        } else {
                            Self::unicode(native, ch as u32, true)?;
                            Self::unicode(native, ch as u32, false)?;
                        }
                    }
                }
            }
            Command::Refresh => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_damage_is_relative_to_last_delivered_frame() {
        let baseline = Frame {
            width: 3840,
            height: 2160,
            pixels: vec![0; 3840 * 2160 * 4],
            codec: 11,
        };
        let mut latest = Frame {
            pixels: baseline.pixels.clone(),
            ..baseline
        };
        latest.pixels[0] = 1;
        let end = latest.pixels.len() - 1;
        latest.pixels[end] = 1;
        let rects = latest.damage(Some(&baseline));
        assert_eq!(rects.len(), 2);
        assert!(
            rects
                .iter()
                .map(|r| usize::from(r.2) * usize::from(r.3))
                .sum::<usize>()
                < 3840 * 2160 / 100
        );
        assert!(latest.damage(Some(&latest)).is_empty());
        assert_eq!(latest.damage(None), vec![(0, 0, 3840, 2160)]);
    }

    #[test]
    fn native_callbacks_reject_invalid_arguments_before_dereference() {
        let null = std::ptr::null();
        assert_eq!(verify(std::ptr::null_mut(), null, 0), 0);
        let dangling = std::ptr::dangling_mut::<c_void>();
        assert_eq!(verify(dangling, std::ptr::dangling(), 65537), 0);
        assert_eq!(frame(dangling, null, 4096, 2400, 16384, 0), 0);
        assert_eq!(
            frame(dangling, std::ptr::dangling(), 4097, 2400, 16388, 0),
            0
        );
        assert_eq!(frame(dangling, std::ptr::dangling(), 3840, 2160, 1, 0), 0);
        assert_eq!(cursor(dangling, 2, null, 32, 32, 0, 0), 0);
        assert_eq!(cursor(dangling, 2, std::ptr::dangling(), 97, 32, 0, 0), 0);
        assert_eq!(cursor(dangling, 2, std::ptr::dangling(), 32, 32, 32, 0), 0);
        assert_eq!(cursor(dangling, 3, null, 0, 0, 0, 0), 0);
        assert_eq!(cursor_length(0, 0, 0, 0, 0), Some(0));
        assert_eq!(cursor_length(1, 0, 0, 0, 0), Some(0));
        assert_eq!(cursor_length(2, 96, 96, 95, 95), Some(36864));
        assert_eq!(cursor_length(1, 32, 32, 0, 0), None);
    }

    #[tokio::test]
    async fn cursor_delivery_is_independent_latest_only_and_replayed() {
        use futures_util::StreamExt;
        let frames = FrameChannel::start().await.unwrap();
        let (mut socket, _) = tokio_tungstenite::connect_async(frames.endpoint())
            .await
            .unwrap();
        timeout(Duration::from_secs(2), async {
            loop {
                Cursor::Default.send(&frames, 17).await;
                if timeout(Duration::from_millis(50), socket.next())
                    .await
                    .is_ok()
                {
                    break;
                }
            }
        })
        .await
        .unwrap();
        let (sender, receiver) = watch::channel(Arc::new(Cursor::Default));
        let mut delivery = CursorDelivery::new(receiver);
        let pixels = vec![255, 0, 0, 255, 0, 0, 0, 0];
        sender.send_replace(Arc::new(Cursor::Hidden));
        sender.send_replace(Arc::new(Cursor::Image {
            width: 2,
            height: 1,
            hot_x: 1,
            hot_y: 0,
            pixels: pixels.clone(),
        }));
        delivery.tick(true, 0, &frames, 17).await;
        let packet = timeout(Duration::from_secs(1), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .into_data();
        assert_eq!(&packet[..13], &[2, 17, 0, 0, 0, 1, 0, 0, 0, 2, 0, 1, 0]);
        assert_eq!(&packet[13..], pixels);
        delivery.tick(true, 0, &frames, 17).await;
        assert!(timeout(Duration::from_millis(20), socket.next())
            .await
            .is_err());
        // A refresh epoch replays the retained cursor with no new source update.
        delivery.tick(true, 1, &frames, 17).await;
        assert_eq!(
            timeout(Duration::from_secs(1), socket.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .into_data(),
            packet
        );
        sender.send_replace(Arc::new(Cursor::Hidden));
        delivery.tick(false, 1, &frames, 17).await;
        assert!(timeout(Duration::from_millis(20), socket.next())
            .await
            .is_err());
        delivery.tick(true, 1, &frames, 17).await;
        let hidden = timeout(Duration::from_secs(1), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .into_data();
        assert_eq!(&hidden[..], &[2, 17, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        sender.send_replace(Arc::new(Cursor::Default));
        delivery.tick(true, 1, &frames, 17).await;
        assert_eq!(
            &timeout(Duration::from_secs(1), socket.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .into_data()[..],
            &[4, 17, 0, 0, 0]
        );
    }

    #[test]
    #[ignore = "requires SEANCE_RDP_PROBE_HOST; rejects host before authentication"]
    fn native_live_tls_probe_without_credentials() {
        extern "C" fn reject(user: *mut c_void, der: *const u8, length: usize) -> i32 {
            if der.is_null() || length == 0 || length > 65536 {
                return 0;
            }
            if let Ok((fingerprint, _)) =
                trust::certificate_keys(unsafe { std::slice::from_raw_parts(der, length) })
            {
                println!("Observed unverified host SPKI: {fingerprint}");
                unsafe {
                    *(user as *mut usize) += 1;
                }
            }
            0
        }
        extern "C" fn no_frame(
            _: *mut c_void,
            _: *const u8,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
        ) -> i32 {
            0
        }
        extern "C" fn no_cursor(
            _: *mut c_void,
            _: u32,
            _: *const u8,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
        ) -> i32 {
            0
        }
        let host = CString::new(
            std::env::var("SEANCE_RDP_PROBE_HOST").expect("explicit probe host required"),
        )
        .unwrap();
        let empty = CString::new("").unwrap();
        let mut observed = 0usize;
        let raw = unsafe {
            sr_new(
                host.as_ptr(),
                3389,
                empty.as_ptr(),
                empty.as_ptr(),
                empty.as_ptr(),
                1920,
                1080,
                Callbacks {
                    user: (&mut observed as *mut usize).cast(),
                    verify: reject,
                    frame: no_frame,
                    cursor: no_cursor,
                },
            )
        };
        assert!(!raw.is_null());
        let native = NativeSession(raw, Arc::new(Mutex::new(0)));
        assert_eq!(unsafe { sr_connect(native.0) }, 0);
        assert_eq!(
            observed, 1,
            "must reach external trust callback and reject before NLA"
        );
    }
}
