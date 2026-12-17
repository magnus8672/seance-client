# Seance Client Codebase Guide

## Maintenance Contract

Update this guide whenever a client file, type, dependency, transport, or
security boundary changes. The standalone client repository is cut from this
directory by the main repository's cut script, so documents inside the client
directory must read correctly in both places: paths are relative to the client
directory, and nothing here refers to files outside it.

## Session Flow

`App.tsx` selects the protocol and requested desktop size, then calls the Rust
`connect` or `connect_stored` command. `AppState` owns live session handles and
enforces active-tab input. `session::SessionHandle` dispatches to VNC or RDP.
Each `OpenTab` also records the address and protocol the operator connected to.
Agent Bridge resolves a call's `target` against the tabs the operator shared
(or the active tab when none is shared) using only those operator-controlled
identifiers, then applies consent, per-tab background acknowledgement, and
audit. A session the server drops is released by a backend `rfb-disconnected`
listener, which ends its share and acknowledgement; tab ids allocated to
connections still being set up are tracked so a session that drops mid-setup is
never added. The webview renders share state pushed as `agent-share-changed`
and never owns it.

Both protocols maintain a backend framebuffer. The webview receives binary
rectangles; MCP screenshots encode the backend copy to PNG. The renderer is
not the screenshot authority and never receives passwords from the keyring.

## Experimental Smartcard Sign-In

Implemented 2026-09-20 for the Windows `rdp-freerdp` build only. Offline tests
pass; hardware-backed domain sign-in is not yet qualified. Ordinary password
mode remains the default. This combines initial NLA smartcard authentication
and session smartcard redirection, not FIDO2 or a custom credential provider.

Flow: `App.tsx` authentication selection and fresh consent -> Rust `auth::validate`
-> `native.rs` calls `sr_enable_smartcard` before connect -> existing SPKI trust
callback -> FreeRDP certificate discovery/native Windows chooser and PIN prompt
-> Windows SSPI/Kerberos -> one RDPDR smartcard device for the live session.
Hardware keys are not exported. Classic CredSSP delegates the PIN to the verified
host over encryption; the permission is broader than selecting one certificate.

New files and responsibilities:

| File | Types, functions and interactions |
| --- | --- |
| `src-tauri/src/rdp/auth.rs` | `AuthMode` is the serialized Password/Smartcard enum. `validate` rejects unsupported backends, missing consent, password arguments, IP/short-name targets, and smartcard consent attached to password mode. Used by `rdp::connect` before network work. |
| `native/rdp/smartcard.h` | Internal function declarations connecting the smartcard callbacks to the session's trust, cancellation and owner-window state. No new class or public credential transport. |
| `native/rdp/smartcard.c` | `sr_smartcard_configure` installs native SSPI and callbacks, requests Kerberos only, enables hardware smartcard logon/redirection, and disables emulation. `choose_certificate` uses a temporary public-certificate store and native chooser; the SHA-1 certificate locator is not a host-trust hash. `request_pin` uses a nonsaving native Windows dialog, checks trust/cancellation, and zeroes its temporary PIN buffer. |
| `native/rdp/smartcard-tests.c` | White-box credential-dialog substitute tests refusal before trust, unsupported reasons/missing identity, cancel, cancellation during the dialog, successful secret handoff and invalid certificate lists. Also calls the real patched request dispatcher to prove an oversized output request is rejected before stream growth. No UI, network or card operations. |
| `native/rdp/smartcard-limits.patch` | Fourth checked patch to pinned FreeRDP. Bounds ingress/outstanding smartcard requests, active contexts, reader-state arrays and selected remote-requested buffers. It does not bound every driver allocation or call duration. Reassess all patches on dependency upgrade. |
| `RDP_SMARTCARD_LAB.md` | Isolated AD/AD CS/PIV setup, mstsc baseline, Seance workflow, security caveats and pending acceptance matrix. No runtime code or special key-model dependency. |

Changed interactions:

- `bridge.h` adds `sr_enable_smartcard`; `SrSession` in `bridge.c` tracks opt-in,
  connection start, owner HWND, atomic verified-host and abort state. Channel
  loading validates zero devices in password mode or exactly one smartcard device
  in smartcard mode. Drives, printers and serial/parallel remain disabled.
- `native.rs` supplies the Seance window as native-dialog owner and publishes
  a smartcard posture label only after successful connection. The label is not
  telemetry proving the negotiated Kerberos package; verify that in the lab.
- `lib.rs` exposes backend capability detection, validates mode/consent, prevents
  saved-password connection of smartcard profiles and deletes an old saved
  password when changing a profile to smartcard. `settings::SavedHost` defaults
  old records to password mode and persists only mode, not consent or PIN.
- `App.tsx` hides password/save controls for smartcard mode, obtains fresh consent,
  and routes saved-host/reconnect through the form. `styles.css` keeps the consent
  checkbox readable and wrapping. `tests/rdp-ui.cjs` verifies these IPC/form rules.
- `CMakeLists.txt` compiles the smartcard device plugin and native SSPI, but not
  smartcard emulation/inspection. Windows `credui`, `cryptui` and `crypt32` supply
  dialogs/public-certificate operations. `WITH_KRB5=OFF` disables the portable
  Kerberos implementation, not native Windows SSPI. The build script now builds
  three native test executables. `zeroize` is an unconditional Rust dependency
  so credential cleanup also covers saving profiles in default builds.

Security: fresh permission authorizes remote smartcard use, not per-reader or
per-application isolation. Background tabs retain access until disconnected.
PINs never enter renderer/MCP/persisted settings; native/SSPI transient copies
remain. Dialog/driver cancellation is cooperative, not a hard time bound.
Targeted caps are 32 queued and 32 outstanding operations, 16 contexts,
128 reader states, and 64 KiB for selected remote-requested buffers. Runtime
fuzzing, blocked-driver teardown, real multi-card behavior and fail-closed
Kerberos negotiation remain qualification gates. See `SECURITY.md`.

Validation: three native CTest suites, Rust default 38 passed/two ignored and
FreeRDP 41 passed/three ignored, frontend build and mocked-browser regression
pass. The tests prove policy and selected local failure paths, not smartcard
interoperability. All live rows in `RDP_SMARTCARD_LAB.md` remain pending.

## Native RDP Audio Playback

Implemented 2026-09-20 for the opt-in Windows FreeRDP build. The operator confirms
audible tower playback after the RDPDR handshake correction. Lip sync, mute/tab
switching and device-change behavior still need operator qualification.
This is output only: no microphone, recording, MCP audio tool or new listener.

Flow: encrypted RDP static `rdpsnd` channel -> FreeRDP's audio parser/playback
thread -> `SrAudioDevice` -> fixed WinMM output buffers -> Windows default output.
Stereo PCM at 8..48 kHz is supported (validated 8/16/24/32-bit samples). The
initial LAN baseline deliberately avoids compressed-audio codec dependencies.
At 48 kHz/16-bit this is 1.536 Mbit/s of PCM, excluding protocol overhead; it is not a
WAN bandwidth optimization. There is no audio/video clock synchronization yet.

New files and types:

| File | Types and interaction |
| --- | --- |
| `native/rdp/audio.h` | Internal opaque `SrAudio` ownership/control API and FreeRDP device entry point. `sr_audio_for_context` resolves the owning session in `bridge.c`. |
| `native/rdp/audio.c` | `SrAudio` owns the output handle, validated format, atomic mute/status and 16 `AudioSlot` buffers. `SrAudioDevice` implements FreeRDP's `rdpsndDevicePlugin`; format negotiation, open, play, volume, close and free callbacks use WinMM. No capture API is used. |
| `native/rdp/audio-tests.c` | Deterministic WinMM substitute tests format validation, slot/duration caps, alignment, queued-buffer reclamation, mute/remote-volume precedence, unavailable devices and write failures without audible output. |
| `native/rdp/audio-limits.patch` | Checked patch to the pinned FreeRDP static audio reassembler: at most 128 KiB per message and 32 queued messages; reject missing/nested first fragments, invalid lengths and premature final fragments before growth. Async parser failures set the channel error instead of silently abandoning the audio thread. |
| `native/rdp/rdpdr-limits.patch` | Bounds the required device-control parser to 64 KiB per message and 32 queued messages, validating fragment sizes before growth. CMake applies it to pinned FreeRDP. The patch itself grants no device access; explicit smartcard mode is described above. |
| `src/RdpAudio.tsx` | `RdpAudio` reads backend `AudioState`, exposes a per-session Mute audio checkbox and output/error status, preserves backend mute across tab changes and keeps control keystrokes local. No PCM reaches the webview. |

Changed integration files:

- `bridge.c` owns `SrAudio` until FreeRDP's channels have stopped. Its add-in
  provider resolves our compiled playback implementation. It seeds static
  `rdpsnd` configuration before the helper to avoid fake/dynamic audio fallback,
  and enables the required `rdpdr` control handshake with zero devices in password mode. Repeated
  manager reloads retain exactly three static channels (`drdynvc`, `rdpsnd`,
  `rdpdr`) and one dynamic plugin (`rdpgfx`). Runtime checks reject configured
  unexpected devices and drive/printer/serial/parallel forwarding flags;
  smartcard mode permits exactly its one smartcard device.
- `bridge.h` adds atomic-only `sr_set_audio_muted` and `sr_get_audio_status`.
  Status 0 means awaiting audio, 1 output open, 2 output unavailable. Rebuild the
  DLL and Rust binary together. Status is not proof of audible playback.
- `rdp/mod.rs` adds per-session `AudioControl`/serializable `AudioState`.
  `lib.rs` authorizes both audio commands against the active tab, and separately
  sets audio foreground state; pinned background Agent Bridge streaming never
  grants audio playback. The native cancellation monitor transfers desired mute
  and status through atomic C accessors every 100 ms, even if video decode stalls.
- Playback starts muted until the newly connected tab is foreground. User mute
  defaults off and lasts for that session only. Muting/backgrounding applies on
  the next audio packet; otherwise at most 250 ms of queued PCM drains after the
  monitor updates it. These are queue/scheduling bounds, not hard real-time
  guarantees. Unmuting never replays discarded packets.
- `CMakeLists.txt` enables `rdpsnd` and `rdpdr`, disables unrelated concrete
  device backends and the stock WinMM plugin, links the
  Windows `winmm` system library and builds `seance-rdp-audio-tests` in addition
  to existing targets. `build-rdp-native.ps1` now also builds the smartcard test.
  No Cargo/npm dependency or private-key/trust behavior changes.
- `App.tsx` mounts the session-keyed control; `styles.css` provides its compact
  wrapping-toolbar presentation. `tests/rdp-ui.cjs` tests mute IPC and keyboard
  isolation alongside the existing graphics/cursor checks.
- `native/rdp/tests.c` exercises the real RDPDR identity/capability handshake,
  general-only capabilities despite a host drive offer, no device announcements,
  bounded control-message reassembly, static audio registration, PCM negotiation,
  fragmented training, silent muted wave delivery and both wave ACKs before
  running the existing twelve-frame GFX/cache regression. It also checks malformed
  audio reassembly. The silent wave may open the default output device; absence
  of that device is tolerated while protocol acknowledgements continue.

Resource/lifecycle limits: 16 x 8192-byte playback buffers, at most 250 ms queued,
and no allocation in `Play`. Full queues drop incoming PCM while FreeRDP continues
acknowledging it. Format lists are capped at 512 after bounded parsing; selected
PCM layouts are validated before FreeRDP's DSP fallback. Device open/write failure
marks output unavailable without deliberately closing video/input. Reconnect
retries the device; automatic device migration is not implemented. The driver
must release prepared headers before their memory is freed. If reset/close fails,
the fixed output allocation is deliberately retained to avoid a use-after-free;
repeated driver failures can therefore leak memory until process exit. Driver
calls and FreeRDP audio-thread shutdown are not forcibly time-bounded. Native
process isolation, audio queue/latency telemetry and device-failure soak tests
remain release gates. No raw audio is persisted or passed to Agent Bridge.

Validation: both native CTest suites pass, including audio/GFX coexistence and
malformed audio fragments. FreeRDP Rust tests: 39 passed/three ignored; default
Rust tests: 36 passed/two ignored. Frontend build and Playwright checks pass,
including mute keyboard isolation and responsive toolbar layout. Optimized
Windows release build passes; audible playback is operator-confirmed after the
RDPDR handshake correction. Broader audio lifecycle qualification remains open.

### Audio Silence Follow-Up

Audio silence investigation (2026-09-20): the operator reported no sound and
the local tooltip said awaiting remote audio, despite the host showing Remote
Audio. Removed the adapter's hardcoded 48 kHz negotiation filter. A 44.1 kHz-only
PCM host fixture returned no compatible client format before the change; it now
negotiates and acknowledges waves, alongside the original 48 kHz case. The real
tower's offered format is not yet captured, so this is a reproduced compatibility
defect, not the cause of the later zero-format/zero-packet observation. Restoring
the required RDPDR control handshake and explicit static audio backend resolved
the live silence: the operator subsequently confirmed audible playback.

`SrAudioDiagnostics` in `bridge.h` adds fifteen fixed-width audio fields to
`SrDiagnostics`; Rust `AudioDiagnostics` in `rdp/native.rs` matches the ABI.
`audio.c` maintains atomic format/packet/byte/write/reclaimed-buffer/drop counts,
desired mute, remote volume, selected rate/bit depth, status and last open/write
WinMM error. `sr_audio_diagnostics` samples without waiting on the driver lock.
The existing 1 Hz health event carries them to the persistent `RdpPerformance`
panel. Counts are cumulative modulo 2^32, not rates; reclaimed buffers can include
reset buffers and do not prove audible sound. No PCM or waveform leaves native
code. `audio-tests.c` checks counters/rate bounds; `tests.c` covers both wire
sample rates; the browser test verifies the displayed audio evidence. No new
files or dependencies. Rebuild DLL and EXE together for the expanded ABI.

## Native RDP Cursor Delivery

Implemented 2026-09-20 in the opt-in Windows FreeRDP backend. The operator
confirmed remote window resizing and pointer-to-double-arrow transitions.
Text/busy/hidden live behavior remains unqualified. No new cursor files or
dependencies were introduced.

- `native/rdp/bridge.h`: `SrCallbacks.cursor` adds a borrowed-pixel callback
  carrying default, hidden or RGBA-shape state plus dimensions and hotspot.
  The C ABI changed; rebuild the DLL and Rust executable together.
- `native/rdp/bridge.c`: `SrPointer` extends FreeRDP's `rdpPointer` with an owned
  decoded RGBA buffer. `pointer_new` validates shape/mask bounds and uses
  FreeRDP's existing color/monochrome converter; `pointer_free` releases the
  decoded buffer. `pointer_set`, `pointer_hidden` and `pointer_default` publish
  selected cached shapes or system states. `post_connect` registers this
  prototype, leaving protocol parsing/cache selection with FreeRDP.
- `src-tauri/src/rdp/native.rs`: `Cursor` owns the default/hidden/image state.
  The panic-contained `cursor` callback validates before borrowing native pixels
  and copies them into a latest-only watch slot. `CursorDelivery` publishes that
  state on the existing 16 ms tick independently of video. It retains the latest
  shape while inactive and replays it on activation or refresh-epoch change,
  including loopback-WebSocket reconnect. Cursor traffic uses existing
  `FrameChannel` cursor/default opcodes and byte/queue budgets, not Tauri events
  or a new transport. No watch borrow is held across an async send.
- `native/rdp/tests.c`: `pointer_shapes` exercises real FreeRDP pointer-cache
  callbacks, bottom-up BGRA conversion, alpha, hotspots, monochrome data,
  cached selection/replacement, hidden/default states, 96-pixel shapes and
  oversized rejection. Existing graphics/cache regressions remain in place.
- Rust tests cover FFI rejection before dereference and actual local WebSocket
  shape/default/hide packets, latest-only replacement, inactive suppression and
  refresh replay without video. `tests/rdp-ui.cjs` checks image-cursor/hotspot and
  hide/default application while desktop pixels remain unchanged.

Limits: advertise 96x96 large-pointer support and 32 cache entries, not 384x384.
FreeRDP internally reserves one extra compatibility slot. Each decoded shape is
at most 36 KiB; native encoded masks and Rust's retained/in-flight cursor are
separate bounded copies. The normal arrow remains the fallback. CSS cursors use
host bitmap dimensions in CSS pixels, not desktop zoom scaling. Inverting XOR
cursors use FreeRDP's bitmap approximation rather than true inversion over the
desktop. Busy animation is limited to shape updates actually sent by the host.
Host pointer-position requests do not warp the local OS cursor (`GrabMouse` is
disabled). Cursor state is not baked into MCP framebuffer screenshots.
Authentication, consent, video cache limits and audio policy are unchanged.
Validation: native CTest, 38 Rust feature tests (three opt-in probes ignored),
frontend/browser checks and optimized Release build pass. The subsequent live
resize/pointer result is recorded above; it does not qualify every cursor shape.

## File Map

| File | Types and responsibilities |
| --- | --- |
| `native/rdp/vcpkg.json` | Pinned vcpkg baseline restoring OpenSSL, OpenH264 and zlib for the opt-in native RDP backend. |
| `native/rdp/CMakeLists.txt` | Pins FreeRDP 3.31.1, enables graphics, static playback and RDPDR with opt-in smartcards, applies allocation/audio/RDPDR/smartcard patches, builds the native DLL and three tests, and generates third-party notices. Uses Release OpenH264 with the dynamic MSVC runtime. Audio and smartcard maps are above. |
| `native/rdp/bridge.h` | Small C ABI: opaque `SrSession`, certificate/frame/cursor `SrCallbacks`, lifecycle, input, dimensions and timing functions. `SrDiagnostics` carries fourteen graphics/worker values plus fifteen fields in nested `SrAudioDiagnostics`, all fixed-width and atomically sampled. Includes GFX ACK/capability evidence and audio format/receive/write/drop/device evidence. Rebuild Rust and the DLL together when this layout changes. No C++ ABI crosses into Rust. |
| `native/rdp/bridge.c` | `SrContext` embeds FreeRDP's context. `SrSession` owns FreeRDP, original GFX callbacks and surface/cache accounting. `pre_connect` subscribes to events; `load_channels` registers graphics add-ins on the live channel manager. `sr_poll` handles activation focus synchronization and services pending work/timers even on idle wakeups. `observed_channel_write` forwards unchanged outgoing channel data and counts successful GFX ACK transport submissions, without retaining payloads. Static LAN classification matches disabled network autodetection. Trust callbacks run before NLA; GFX composition emits only after all mapped surfaces update. Unrelated redirections remain disabled. |
| `native/rdp/tests.c` | White-box native regression executable: actual polling with idle transport/focus callbacks for activation/reactivation and suspension, real channel-manager reload, real GDI composition of three frames across two surfaces, active/suspended input dispatch, diagnostics during a deliberately blocked decode callback, NLA/trust/redirection settings, malformed certificates, surface/cache limits, and ZGFX allocation rejection. `wire_graphics_frames` opens the real DVC/GFX plugins, feeds literal ZGFX framed fill commands and checks twelve ordered ACKs through the real output queue in both asynchronous and synchronous modes. No credentials or network required. |
| `native/rdp/allocation-limits.patch` | Minimal, checked patch to pinned FreeRDP: 48 MiB DVC accumulation and 64 MiB decompressed ZGFX caps before allocation/growth. Reassess on every dependency upgrade. |
| `native/rdp/README.md` | Reproducible local build procedure, dependency versions/licenses, source modifications, ownership and remaining distribution gates. |
| `scripts/build-rdp-native.ps1` | Restores native dependencies into ignored Cargo build output and builds the pinned FreeRDP adapter with Visual Studio. |
| `src/App.tsx` | React session tabs, `ConnectionOptions`, protocol/resolution controls, saved hosts, key-trust dialogs, posture badges, canvas rendering, physical-key forwarding, and reconnect. RDP defaults to 3840x2160, fitted with aspect-preserving letterboxing. |
| `src/frameUpdate.ts` | `PixelRect` and `decodeAtomicUpdate` validate all rectangles in one bounded RDP publication before any canvas changes. Pixel views borrow the received buffer without another payload copy. |
| `src/RdpPerformance.tsx` | `RdpPerformance` shows a clickable publication-rate button and persistent, live, nonmodal statistics panel. Close button, trigger toggle, or Escape dismisses it; changing session resets it. Panel keyboard events and dismissal Escape remain local. `BackendSample` receives local Rust counters; `PaintSample` receives renderer timings. `NativeHealth` receives independent worker/input/graphics counters, progress age and current graphics stage, even if the protocol worker stalls. These are operational measurements, not source-video FPS or end-to-end latency. |
| `src/styles.css` | Existing client theme plus scrollable connection form, bounded trust dialog, performance readout/persistent statistics panel, and wrapping session toolbar. The stats panel constrains its width/height to the viewport, wraps long lines and scrolls its content while leaving Close accessible. |
| `src/AgentPanel.tsx` | Consent prompts (with the resolved host for `open_saved_host`), activity, per-tab share toggles, per-tab background acknowledgement and its duration. Always mounted, including on the connect screen, so prompts never time out unseen. |
| `src/keysym.ts` | Existing browser-to-X11 key mapping. Physical `KeyboardEvent.code` is also supplied for RDP. |
| `src-tauri/src/lib.rs` | Tauri command entry points, `AppState`/`AppInner` lifecycle and authorization, protocol dispatch, credential-store access, RDP trust responses/reset, and input release. |
| `src-tauri/src/session.rs` | `Protocol` defaults old records to VNC and isolates RDP credential names. `SessionHandle` is a closed enum delegating to a protocol implementation. It is not a runtime plugin mechanism. Unsupported RDP clipboard tools return explicit errors. |
| `src-tauri/src/settings.rs` | `SavedHost` stores protocol and optional resolution alongside existing metadata. Serde defaults migrate old VNC records without moving their keyring entries. Settings contain no passwords or RDP trust keys. |
| `src-tauri/src/rdp/mod.rs` | RDP `SessionHandle` wraps an `Arc<Inner>` with bounded command sender, snapshot framebuffer, active/closed flags, and cancellation notification. `connect` drives negotiation, trust, NLA, and activation. `run` owns IronRDP's `ActiveStage` and `DecodedImage`, input state, reactivation, and dirty-region publication. |
| `src-tauri/src/rdp/native.rs` | Opt-in Windows backend. `NativeSession` frees the C session after cancellation/atomic diagnostic reads are excluded by a mutex. `NativeDiagnostics` matches the C counters; the independent cancellation monitor emits `rdp-native-health` once per second. `CallbackState` bridges existing SPKI trust and framebuffer snapshots with panic containment. Immutable `Frame` snapshots use latest-only replacement; `Frame::damage` diffs against the last queued image. `InputState` tracks and releases keys/buttons. A refresh epoch forces full repaint even during concurrent decode. |
| `src-tauri/build.rs` | When `rdp-freerdp` is enabled, requires the separately built native library, links its import library, and copies DLL plus notices next to executables/tests. Default builds remain native-dependency-free. |
| `src-tauri/src/rdp/presentation.rs` | `DirtyTiles` marks 128x128 tiles and returns nonoverlapping horizontal runs (`Rect` tuples). Distant changes stay separate instead of copying all pixels between them. Full refresh and reactivation clear previous damage. |
| `src-tauri/src/rdp/wire.rs` | `Wire<S>` owns a stream and cancellation-safe receive buffer. Lengths are checked before accumulating a PDU. It drives IronRDP `Sequence` and `CredsspSequence`; it does not implement cryptography. NTLM is supported; requests for KDC/network discovery are refused. |
| `src-tauri/src/rdp/trust.rs` | `TrustPrompts` permits one expiring pending operator decision with a random request ID. `certificate_keys` parses the leaf certificate, hashes DER SubjectPublicKeyInfo, and extracts the raw key for CredSSP binding. Endpoint-scoped trust lives in the OS credential store. |
| `src-tauri/src/rdp/input.rs` | Maps browser physical keys and MCP X11 keysyms to RDP Set-1 scan codes. Unicode text uses UTF-16 input events, including surrogate pairs; Enter/Tab use scan codes. |
| `src-tauri/src/rdp/limits.rs` | `GraphicsLimits` preflights fast/slow-path bitmaps and cursors, bounds fragmented updates, and rejects unnegotiated bulk compression/codecs before decoding. |
| `src-tauri/src/rfb/mod.rs` | Existing VNC transport and authentication. Its framebuffer module is crate-visible so RDP can reuse the same PNG snapshot implementation. |
| `src-tauri/src/rfb/framebuffer.rs` | `Framebuffer` stores RGBA, applies rectangles/copies, resizes, and encodes snapshots. Geometry is checked by protocol callers before allocation. |
| `src-tauri/src/frames.rs` | `FrameChannel` multiplexes session draw operations over token-gated loopback WebSocket. `Packet` retains a semaphore byte permit until send completes. Queue overflow closes the ordered stream; UI reconnect requests a full repaint. Opcode 4 restores the default local cursor. `atomic_rects` validates and packs RDP publications into one opcode-5 message; VNC retains ordered rectangle/copy operations. |
| `src-tauri/src/agent/mod.rs` | Local authenticated MCP server and audit/consent policy. Mints an `Mcp-Session-Id` per `initialize` for per-agent labels; plans each call before consent (target tab, or resolved saved host); session tools, `list_targets`, `list_saved_hosts`, `open_saved_host`. Autonomous mode never covers `open_saved_host`. No bypass for RDP. |
| `src-tauri/src/agent/target.rs` | Target and saved-host resolution: shared/active addressability, protocol-aware saved-name matching, ambiguity refusal, and never matching server-reported names. |
| `src-tauri/Cargo.toml` and `Cargo.lock` | IronRDP connector/session/core/PDU/graphics, native-tls, tokio-native-tls, and x509-cert dependencies. Optional `rdp-freerdp` enables the Windows adapter. `zeroize` is unconditional for credential cleanup in both builds. Locked versions are part of the tested build. |
| `tests/rdp-ui.cjs` | Playwright test against built frontend with mocked Tauri IPC and a real local WebSocket fixture. Checks protocol defaults, trust, full 4K delivery, keys/layout, delayed fragmented update atomicity, rejection without partial painting, reconnect repaint, legacy rectangle/copy ordering, diagnostic counters, and persistent statistics-panel interaction. Verifies local-only keyboard dismissal/copy, live updates, blur/outside-click persistence, and 360/640/1150/3840-pixel viewport bounds. It does not prove RDP interoperability. |
| `tests/agent-ui.cjs` | Playwright test against the built frontend with mocked Tauri IPC. Checks the Agent Bridge panel is mounted on the connect screen, scope prompts show the resolved host, timed-out prompts leave the queue, agent-opened tabs never take focus from an open tab, share toggles and the agent tab marker follow backend events, per-tab acceptance, and the duration setting. Backend enforcement is covered by the Rust tests. |
| `scripts/rdp-host-key.ps1` | Read-only PowerShell 7 helper run on the Windows host to print SHA-256 SPKI fingerprints from its Remote Desktop certificate store. Never exports private keys. |

## RDP Security And Limits

The numerical wire/time limits below describe the default IronRDP backend.
Shared trust, authorization and local delivery policy apply to both backends;
the opt-in FreeRDP differences are documented at the end of this guide.

- Direct TCP with TLS 1.2 minimum and mandatory NLA/CredSSP. No plaintext RDP,
  TLS-only graphical-logon fallback, RD Gateway, or Kerberos/KDC discovery.
- TLS is provisional until the host public key is explicitly trusted. No NLA
  credential messages are sent before that check. This mode uses TOFU, not CA,
  hostname-certificate, expiry, or revocation validation. Endpoint names scope
  trust records; the same server accessed by hostname and IP has separate trust.
- First use requires a fingerprint check through an independently trusted
  channel. Renewal with the same SPKI is accepted. Changed keys fail closed;
  the operator must verify the change and deliberately reset the old record.
  Ordinary RDP cannot supply signed identity-rotation continuity.
- Trust records use keyring service `seance-rdp-host-keys`. Passwords use
  `seance-hosts`, with RDP-specific names; legacy VNC names are unchanged.
  Saved RDP credentials are checked against the saved account name.
- No drive, printer, smartcard, microphone, audio, file, or clipboard virtual
  channels. Clipboard-to-keystrokes and MCP `type_text` work independently of
  clipboard synchronization. MCP get/set clipboard explicitly report unsupported.
- Desktop maximum is 4096x2400 and 10 million pixels. Updates are coalesced on
  a 33 ms publication tick; this is not an accelerated-video or 4K60 claim.
  Hidden RDP sessions keep decoding for protocol correctness and snapshots,
  unlike paused hidden VNC sessions. Only active/pinned sessions publish pixels.
- Input queue: 256 commands; typed text: 16 KiB per call. Queue exhaustion
  closes the session instead of silently losing key/button releases. Focus
  loss/tab switch releases tracked RDP input; disconnect cancels the worker.
- Wire PDU: 1 MiB; fragmented graphics: 48 MiB; cursor: 384x384 and 32 slots;
  framebuffer dimensions checked on initial activation and reactivation.
- TCP/TLS: 15 seconds; trust prompt: 60 seconds; NLA/activation: 25 seconds;
  reactivation: 15 seconds; individual writes: 5 seconds. Connection/reactivation
  state-machine steps are capped. Parsing remains in-process; dependency fuzzing
  and process isolation remain enterprise-hardening work.
- Local frame delivery: 64 MiB queued/in-flight packet bytes and 256 entries;
  VNC rectangles are split into at most 4 MiB strips plus headers. RDP uses one
  atomic message per publication, capped at 40 MiB and 640 rectangles, including
  desktop dimensions. All rectangles are validated before painting in one
  JavaScript task. A malformed batch closes the local channel and triggers a
  full repaint after reconnect. Producers
  wait asynchronously for capacity, with a 2-second enqueue deadline; individual
  WebSocket sends also time out after 2 seconds. Browser pending paint
  data is independently capped at 64 MiB. These are application bounds, not a
  bound on OS socket buffers, browser internals, or total process memory.

## Validation

Run `npm run build` from the client directory, and `cargo test --lib` from
`src-tauri/`.
Build an embedded-front-end executable with
`cargo build --features tauri/custom-protocol --bin seance` after the frontend
build. The debug binary is `src-tauri/target/debug/seance.exe` on Windows.
Add `--release` for the optimized `src-tauri/target/release/seance.exe` binary.

`node tests/rdp-ui.cjs` and `node tests/agent-ui.cjs` require Playwright available through Node resolution
(or `NODE_PATH`) and Microsoft Edge installed. Screenshots go to the ignored
`src-tauri/target/ui-check/` directory. Never confuse mocked UI checks with a
real Windows NLA session. Live acceptance must cover trust rejection/mismatch,
actual desktop delivery, input, agent consent, reconnect, and two-protocol use.

The opt-in Rust test `live_tls_probe_without_credentials` reads the explicitly
supplied `SEANCE_RDP_PROBE_HOST` environment variable. It only negotiates RDP/TLS,
prints the observed public-key fingerprint, and closes. It never authenticates,
saves trust, or independently verifies identity. Run with
`cargo test --lib live_tls_probe_without_credentials -- --ignored --nocapture`.
On 2026-09-19 this probe succeeded against the user-selected Windows tower.

The operator reported a working desktop connection with poor video performance:
Release was somewhat better than debug, but YouTube exposed visible strip-like
redraw. The presentation follow-up removes local strip-wise publication and
uses sparse dirty tiles. The delayed-fragment browser fixture verifies that
neither rectangle appears until the complete message arrives. A Rust fixture
verifies that a full 3840x2160 publication is one message. Two distant corner
changes in the tile fixture copy less than 1% of a full 4K desktop, not a claim
about real video compression or live frame rate.

The operator's subsequent Release retest still shows horizontal discontinuities
during video at a displayed 30 updates/s. Mark rapid-motion acceptance as failed,
not fixed by the atomic local transport test. The screenshot is consistent with
mixed source-frame regions; it does not identify the exact wire messages or
measure decode/queue costs.

### Performance Diagnostics

Hover the session's `updates/s` readout for one-second samples. Rust emits only
counts and timings via `rdp-performance`: received decrypted RDP payload bytes,
published local bytes, publication count, validation/decode time, snapshot-copy
time, and packing/enqueue time including queue waits. No pixels, host names,
credentials, or typed input are included; the samples are not persisted.
`App.tsx` measures synchronous canvas-call time and maximum receive-to-paint
queue delay and sends a renderer-local event to `RdpPerformance`. Paint time
does not include deferred GPU work or physical screen scanout. Rates normalize
by actual sample duration; network numbers exclude TCP/TLS overhead.

Use Release builds and identical resolution/workload for comparison. Record
idle, scrolling, window dragging, and 30 seconds of video at 1080p and 4K. High
decode time points at the legacy software path; high local bytes/pack/paint time
points at pixel delivery; high queue wait points at a falling-behind renderer.
These counters do not yet measure input latency or server encoding time.

Atomic publication is not a source-frame fence: the server can deliver legacy
bitmap regions from different moments, and the 33 ms timer samples the current
decoded image. This fix prevents *additional local* partial presentation, not
all possible tearing or upstream progressive redraw. Sustained 4K video remains
unqualified, and the publication ceiling remains approximately 30 Hz.

Source inspection confirms that the pinned connector advertises legacy surface
frame markers. In session 0.11, `FrameMarkerProcessor::process` treats Begin as
a no-op and generates an acknowledgement on End; `ActiveStageOutput` does not
expose those boundaries to our presenter. `GraphicsLimits` validates surface
commands but does not retain markers, and `run` publishes `DecodedImage` on a
timer. This is an application-level frame-completion gap, not proof that the
tower uses marker-bearing updates. A future frame-aware path must preserve
boundaries even when multiple source frames share one network PDU. Merely
checking the final open/closed marker state per PDU can lose completed frames
or starve presentation. Do not replace explicit frame completion with a guessed
quiet-period delay: continuous video may never become idle.

### Accelerated Graphics Follow-Up

The locked connector 0.10/session 0.11 path is not wired to an EGFX graphics DVC
or H.264 decoder. This change does not advertise additional codecs or weaken
graphics preflight. Upstream's [EGFX integration history](https://github.com/Devolutions/IronRDP/issues/1464)
and [AVC capability mismatch report](https://github.com/Devolutions/IronRDP/issues/1563)
show why codec negotiation, composition, and decoder support must be qualified
together; those issues are closed, not evidence that our pinned build contains
their fixes.

Next gates: evaluate a pinned, compatible IronRDP EGFX stack against an embedded
FreeRDP alternative; retain backend TOFU-before-CredSSP and supervised input;
bound dynamic-channel reassembly, surfaces/cache, decoded dimensions and work;
advertise only implemented codecs; honor frame boundaries and bounded frame
acknowledgements; then measure H.264 decode and native/GPU presentation rather
than assuming that decoding to a full RGBA WebSocket stream solves 4K bandwidth.
Hardware decode is a separate milestone from H.264 support. No unrelated device
redirections should be enabled with the graphics channel.

RDP changes the Windows session/display environment. Qualify AMD capture/AMF
performance separately, from the physical console.

### Embedded FreeRDP Evaluation (2026-09-19)

Post-fix operator report (2026-09-20): "much better" and "video playback is much
smoother" after the cache-slot correction. This supplies positive live evidence
of improved display delivery, not measured codec/FPS/latency or mstsc parity.
No post-fix codec sample was provided; do not infer H.264 from smoother playback.
At that retest audio was still disabled. Playback is now implemented as described
above; audible qualification and longer-session video/input testing remain open.
Resize cursor transitions have since been confirmed by the operator.

Cache-slot correction (2026-09-20): the preceding live sample still stalls with
127 Progressive commands, seven completed frames and seven ACK submissions
(frame 7 / decoded total 7), capability version 0xa0701. The network-profile
correction did not resolve it. Input remains effective on the host.

Found a concrete protocol mismatch: `GfxSmallCache` advertises 4096 cache slots,
but Seance's `bounded_cache` and `bounded_evict` accepted only 256. The real
GFX 10.7 wire fixture now deliberately inserts a valid slot-300 cache operation
into frame eight after seven successful frames. Before correction it fails
with ERROR_INVALID_DATA and no eighth ACK. After correction, twelve frames,
cache copies/replacements at slots 300 and 4095, eviction, pixel checks and ACKs
pass in both channel modes. The old asynchronous DVC receive loop can discard
an errored PDU while continuing to poll, explaining how this defect can produce
an apparently connected stale session. This is a reproduced defect, not proof
that the tower used that exact cache operation; the authenticated retest remains
necessary. These are still synthetic commands, not Progressive/H.264 qualification.

`SR_GFX_CACHE_SLOTS` now defines the 4096-entry accounting table in `SrSession`.
The aggregate cache pixel cap stays 64 MiB; only accounting metadata grows by
30 KiB. `gfx_result` records bounded create/delete/reset/cache/evict failures.
`sr_poll` fails on a recorded graphics error, `sr_input` rejects subsequent
input, and `sr_error` exposes the graphics error before the core transport error.
The Rust native worker turns a failed poll into an explicit disconnect reason.
Tests also send invalid slot 4096 and verify prompt poll failure, error 13 and
rejected input, without increasing any byte budget or logging remote contents.
This guards the adapter's observed callbacks; it is not blanket interception of
every error in the upstream asynchronous DVC parser.

The cross-shaped mouse pointer was `.framebuffer`'s CSS fallback, visible because
the native backend does not yet publish remote cursor shapes. The fallback is
now the ordinary local arrow, including before any cursor PDU arrives. Existing
explicit remote cursor/hide messages still override it. `tests/rdp-ui.cjs` checks
the initial computed cursor. This cosmetic fix does not repair graphics delivery.
No new files or dependencies. Changed parts: native adapter/fixture, Rust worker
error propagation, stylesheet, browser fixture and maintained documentation.
Native CTest, all 37 Rust feature tests (three probes ignored), frontend build,
browser regressions and optimized Release build pass. Reopened the Release
window for the authenticated retest; the positive operator report is recorded above.

Desktop-freeze follow-up (2026-09-20): the operator now confirms clicks reach
the tower while Seance's display stays stale. Native mstsc shows the resulting
window ordering. The current sample reaches the desktop with focus synchronized,
1,882 polls, 865 accepted inputs, 107 Progressive commands, seven completed
frames and four snapshots; graphics is idle and H.264 remains unobserved.

New wire-level regressions use the real DVC manager, GFX parser, GDI compositor,
EndFrame processing and channel output queue. Twelve frames and matching ACKs
pass in both channel modes. Their synthetic fill commands and mocked transport
do not qualify compressed Progressive/H.264 decoding or prove host receipt.

Corrected a negotiation mismatch: network autodetection was disabled while
`ConnectionType` retained FreeRDP's AUTODETECT default. It now advertises a
static LAN profile without enabling another channel or changing host policy.
This classification is a compatibility baseline, not measured bandwidth or WAN
adaptation. The mismatch is confirmed; its role in the live freeze is not.
An [upstream historical report](https://github.com/FreeRDP/FreeRDP/issues/10864)
describes similar freezes linked to Windows network detection, but subsequent
Windows updates reportedly resolved those cases; it is not proof of this cause.

`observed_channel_write` wraps the original `SendChannelData` and counts only
successful transport submissions of complete outgoing GFX ACK PDUs on drdynvc.
It handles 1/2/4-byte dynamic channel IDs, checks exact length/type, and assumes
rdpgfx remains the sole enabled dynamic plugin. No incoming parser, additional
traffic, raw logs or persisted payloads are introduced. The expanded C/Rust ABI
and panel expose ACK count, last frame ID, decoded total and confirmed capability
version. Submitted does not mean received by the host. These individually atomic
fields may straddle a concurrent update. Next live gate: inspect ACK progress
alongside completed frames while dragging a window; do not resume video-parity
claims until continuous display updates are established.
Validation: native CTest passes both twelve-frame channel modes plus ACK
observation checks for all three channel-ID widths, short/wrong-channel packets
and failed transport writes. All 37 Rust feature tests pass (three opt-in probes
ignored), frontend build and browser regressions pass, and the optimized Release
build succeeds. The 360-pixel panel fixture remains scrollable with Close visible.
These checks do not establish live recovery or video performance.

Activation-loop follow-up (2026-09-20): the live Welcome-screen sample shows
3,204 polls with recent progress, 908 input submissions accepted by FreeRDP,
nine surface commands, five completed frames, four snapshots, an idle graphics
stage and no callback error. Progressive commands were observed, not H.264.
This points away from a decoder blocked mid-callback, but does not prove that
the host received input or frame acknowledgements.

The adapter omitted FreeRDP's activation focus request and skipped event
servicing on timeout-only wakeups. `sr_poll` now consumes `freerdp_focus_required`
only while active and input is not suspended, and sends the two focus-in
synchronizations used by upstream Windows/SDL clients. Toggle flags are neutral
(zero), consistent with synthesized input, not a new local lock-key-state sync
feature. It also runs `freerdp_check_event_handles` after an idle wait so pending
work and FreeRDP timers are serviced. Bit 64 of the cumulative status records
successful activation synchronization and appears in the persistent panel.
Synchronization failure ends the session; TLS/NLA/trust and redirection policy
are unchanged. The new native regression failed against the previous loop and
passes with the fix. It covers idle work, one pair per activation request,
reactivation, suspension/deferred synchronization and pre-activation suppression.
Native CTest, 37 Rust feature tests, frontend/browser tests and the credential-free
tower TLS rejection probe pass. A live retest is still required: these are
confirmed integration fixes, not proof that the Welcome-screen stall is solved.

Statistics usability update (2026-09-20): click the updates/s button to open a
persistent, selectable-text statistics panel. Live samples continue while open;
mouse movement, remote-desktop clicks and window blur do not dismiss it. Close,
Escape or clicking the trigger again dismisses it. The nonmodal panel does not
block remote interaction elsewhere. Panel keyboard events do not reach the
session's window-level forwarding; both halves of a dismissal Escape are
consumed even when focus was on the remote canvas. Tests pass these behaviors
and verify that opening the panel releases held remote input before its later
key-up events are kept local. Tests also cover live updates
and responsive bounds; generated `target/ui-check/rdp-stats-*.png` images are
synthetic browser fixtures, not live tower performance evidence. No new source
files, dependencies, protocol changes or freeze-resolution claim in this update.

Latest live evidence after the registration fix: DVC and GFX open, capabilities
confirm, and ClearCodec commands arrive, but the display becomes stale after
initial publications. The operator thinks a tab moved in response to input
while the image was frozen; this is not yet certain. Native Windows RDP remains
responsive. H.264 has not been observed, and the freeze is not fixed/qualified.

Independent health diagnostics now separate worker polls, input API successes
and failures, surface commands received, EndFrame callbacks completed, and
snapshot callbacks completed. The monitor reads only interlocked C fields while
the native-lifetime mutex excludes destruction; it does not read GDI buffers or
settings across threads. Nested graphics stages restore their caller's stage,
so a stuck decode/compose/snapshot/end-frame operation remains identifiable.
Progress age is sampled at one-second intervals, not an exact latency measure.
Counters are cumulative per session (32-bit wrapping), individually atomic but
not a transactional snapshot. Completed EndFrame callbacks do not prove that
frame acknowledgements reached the host. Input API success does not prove a
remote application consumed the input. No input contents/pixels are recorded or
persisted. Pre-activation/suspended input now fails rather than inheriting
FreeRDP's silent-success skip, and worker errors retain their reason on close.

Native tests exercise real two-surface GDI composition over three successive
frames and read diagnostics while a decoder callback is deliberately blocked.
Rust feature tests, frontend build and browser health/stale-progress/session
isolation tests pass. These offline checks do not reproduce the tower freeze;
the next authenticated retest must capture the expanded tooltip while stalled.

Earlier channel root-cause finding: the live diagnostic screenshot reports add-ins
registered, but DVC/GFX unopened, capabilities unconfirmed and no H.264 commands.
Registration previously ran in `PreConnect`. FreeRDP's subsequent
`utils_reload_channels` destroys that manager and invokes `LoadChannels` on a
new manager; our callback was unset, so the connection lost its graphics
transport. `pre_connect` now only subscribes to events. `load_channels`, assigned
to `instance->LoadChannels`, registers and validates the add-ins each time the
manager is rebuilt. No extra redirections or security fallbacks are enabled.
The regression test calls the pinned library's real reload function: it failed
before the fix with zero static channels and passes afterward with exactly one
static transport and one dynamic graphics add-in, including a repeated reload.
Native CTest, all 37 Rust feature tests and the credential-free tower TLS probe
pass. Authenticated GFX/H.264 negotiation and motion quality still need a live
retest; fixing initialization does not by itself establish performance parity.

Diagnostic follow-up: the operator saw up to 58 publications/s, but the supplied
tooltip screenshot was idle and showed codec 0. The old `legacy/awaiting graphics`
label was ambiguous: FreeRDP also assigns codec 0 to GFX uncompressed commands.
It cannot establish that GFX failed to open or that H.264 was never used earlier.
Do not interpret publication rate as completed source-video frames per second.
`SrSession` now records atomic cumulative stage bits (addins registered, DVC
opened, GFX opened, capabilities confirmed, surface commands observed, H.264
observed). `sr_graphics_status` and `sr_last_codec` carry that evidence through
`native.rs`'s one-second sample to `RdpPerformance`. The last codec can change
between compressed and uncompressed commands; the H.264-observed bit persists.
These counters describe received commands/stages, not successful video quality.

Native setup now checks the graphics add-in, dynamic-channel enablement and
the single expected static transport channel. CTest exercises the real add-in
registration and codec-0/H.264 transitions. Static interfaces are only available
after channel opening, so tests must not require them immediately after loading.
The frontend retains the last non-idle publication/byte/packing sample for hover
inspection and tests idle transitions. The native processing timer is relabeled
`Protocol poll (excludes async GFX)` because FreeRDP's dynamic-channel worker
can perform graphics work outside that timer. It is not total decode CPU time.
These changes improve diagnosis, not measured performance. Native CTest, 37
feature-enabled Rust tests (three ignored), frontend build and browser regression
pass. After the operator closed the previous app, the instrumented Release
DLL/executable was deployed locally and launched with a responsive window.
That diagnostic deployment produced the missing-channel evidence above.

**Operator acceptance failed:** the first authenticated evaluation has lower
frame rate and more tearing than the previous backend, even when dragging a
window. The passing automated checks below do not establish live usability.
The missing-channel cause above is fixed; the next retest must establish the
actual negotiated codec and timing breakdown.
The adapter copies every native snapshot into both an immutable image and the
MCP framebuffer; that work occurs before latest-frame replacement/tile diffing.
Legacy SurfaceFrameMarker handling in upstream GDI acknowledges End without
fencing our EndPaint publications. Neither risk is yet confirmed as the observed
regression's root cause. Avoid presenting this backend as a performance upgrade.

The operator reports perfectly smooth video in Windows' built-in RDP client
against the same tower. That makes client-side parity an acceptance requirement,
not a limitation to defer. The opt-in `rdp-freerdp` Windows build embeds
FreeRDP 3.31.1 plus OpenH264 2.6.0. AVC420/AVC444/v2 support is enabled; the actual
observed codec appears in the performance tooltip. This is software decoding.
The experimental upstream Media Foundation implementation failed to compile and
was excluded, not locally repaired or advertised as GPU acceleration.

Flow: FreeRDP TLS certificate -> Rust's existing SPKI trust decision -> NLA ->
GFX decode -> all-surface composition -> immutable Rust snapshot -> latest-only
watch slot -> changed tiles relative to the last queued snapshot -> atomic local
message -> canvas. Backend screenshots update independently of the webview. A
16 ms publisher tick is a scheduling limit, not a source-video FPS guarantee.
Legacy bitmap fallback still lacks a source-frame guarantee. No external mstsc
window or subprocess receives credentials. No server settings are changed.

Native-specific bounds: desktop 4096x2400; eight graphics surfaces with 128 MiB
aggregate aligned RGBA storage; 4096 small-cache slots with 64 MiB aggregate pixel
storage; 48 MiB DVC fragments; 64 MiB decompressed ZGFX. FreeRDP and OpenH264
internal allocations and decoder reference pictures are not covered by those
pixel budgets, nor are these process-wide memory/CPU limits. Parsing remains
in-process native code. Fuzzing, isolation, simultaneous-session load and full
malicious-host qualification remain open. Only drdynvc/rdpgfx, rdpsnd playback
and rdpdr client channels are enabled. Smartcard devices require the explicit
mode/consent described above. Other device/microphone/clipboard
redirects, gateways, reconnect and alternate
security fallbacks are disabled. NTLM is explicitly selected with `none,ntlm`.

Native TCP timeout is 15 seconds, trust prompt remains 60 seconds, and the Rust
connection deadline is 100 seconds. A cancellation monitor invokes FreeRDP's
abort API while a mutex excludes context destruction. There is no claim that
this forcibly interrupts arbitrary decoder code. Secrets are copied into the
library in memory, the temporary Rust buffer is zeroized, and the settings
password is cleared after connect. This does not promise erasure of every
allocator, SSPI or library copy. Cursor-shape delivery is now implemented as
described above; resize transitions have live confirmation. Native audio playback
is implemented with the limits above; clipboard sync and drives remain unsupported.

Native diagnostics report observed codec, channel stages and protocol-poll time
(excluding asynchronous GFX), plus tile-diff/packing/enqueue time. Network-byte counters are unavailable
and hidden, not displayed as measured zeros. Hardware decode, GPU presentation,
input latency and real 4K60 remain unqualified until measured. The browser test's
59 updates/s is a synthetic metrics fixture, not a live performance result.

Build instructions and notices: `native/rdp/README.md`. The local Release pair
is `src-tauri/target/release/seance.exe` plus `seance-rdp.dll`, with generated
`rdp-licenses/`. Installer inclusion/signing and codec distribution review are
pending; the default build still uses IronRDP. Native CTest, Rust feature tests,
frontend build and browser regression are the local gates. The opt-in
`native_live_tls_probe_without_credentials` reached `10.7.11.70`, observed the
certificate and deliberately rejected it before NLA, without saving trust or
sending credentials. Successful authenticated FreeRDP desktop/video/input and
performance parity still require the operator's live test.

Validation of this increment: native CTest passed; Rust with `rdp-freerdp` passed
37 tests (three live probes ignored by default); default Rust passed 35 (two
ignored); the credential-free native TLS probe passed separately; frontend
build and browser fixture passed. Release DLL/executable built, its dependency
inspection showed Windows/MSVC runtime DLLs only, and the generated license
folder is present. Clippy completed with eight style/API-size warnings, including
the native adapter's wide connect signature. The evaluation Release application
was launched and reported a responsive Seance window. This is startup evidence,
not an authenticated session or FPS measurement.
