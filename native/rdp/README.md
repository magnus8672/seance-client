# Embedded RDP Backend (Windows, Opt-In)

This adapter embeds FreeRDP 3.31.1 at commit
`63b948ca5cb94307fd5444ee6e73927a41ccdab4`. It uses OpenH264 software decoding,
not Media Foundation or a proven GPU decode path. The existing IronRDP backend
remains the default build. FreeRDP is selected with Cargo feature `rdp-freerdp`.

From the client directory, run `./scripts/build-rdp-native.ps1`. It restores
the pinned vcpkg manifest, builds Release native libraries and runs CTest.
Then build the frontend and the client:

```powershell
npm run build
cd src-tauri
cargo test --lib --features rdp-freerdp
cargo build --release --features 'tauri/custom-protocol,rdp-freerdp' --bin seance
```

The current script requires VS 2026 C++ Build Tools with bundled CMake/vcpkg,
Git, and network access for the first dependency restore. It targets x64 and
the dynamic MSVC runtime. Outputs are ignored under `src-tauri/target/rdp-native`.
The Cargo build copies `seance-rdp.dll` and `rdp-licenses` alongside the EXE and
test binary. This is a local evaluation build, not a qualified installer.
Do not distribute only the EXE or omit the DLL/licenses. Installer packaging,
signing, dependency scanning, and codec-distribution review remain release gates.

## Dependencies And Notices

- FreeRDP and WinPR: Apache-2.0, source pinned above. `allocation-limits.patch`
  imposes DVC/ZGFX caps; `audio-limits.patch` caps static audio reassembly and its
  work queue; `rdpdr-limits.patch` bounds the required device-control handshake
  to 64 KiB per message and 32 queued messages. `smartcard-limits.patch` adds
  targeted smartcard queue/context/reader/allocation limits. CMake applies all four
  idempotently and fails on patch drift.
- OpenH264 2.6.0: BSD-2-Clause, built from source by vcpkg. This is not Cisco's
  separately distributed binary package. Do not assume that source licensing
  alone settles every codec patent/distribution question for a commercial release.
- OpenSSL 3.6.4: Apache-2.0.
- zlib 1.3.2: zlib license.

`bin/rdp-licenses` is generated from the pinned FreeRDP LICENSE and the exact
vcpkg package copyright files. Preserve these notices in any distribution and
review the upstream source notices when changing dependencies.

## Data And Ownership

`bridge.h` defines the C ABI; `bridge.c` owns `SrSession` and an embedded
`SrContext`. Rust `rdp/native.rs` owns its lifetime and handles trust, cancellation,
supervised input, framebuffer snapshots, and bounded local publication. The
native certificate callback returns to the existing SPKI trust code before NLA.
No credentials are supplied through a command line or temporary file.

`PreConnect` subscribes to channel events. `LoadChannels` registers and validates
the graphics add-ins on the actual connection's channel manager. FreeRDP replaces
the manager after `PreConnect`, so loading add-ins there silently loses them.
The native regression test exercises the real manager-reload path, including a
second reload without duplicate channels or unintended redirections.

EGFX `UpdateSurfaces` is wrapped so multiple surface paints produce one completed
snapshot. Rust retains only the latest pending complete snapshot and compares it
with the last successfully queued snapshot using 128-pixel tiles. Skipping a
decoded frame therefore does not discard accumulated changes. A refresh epoch
forces full repaint after a local delivery reconnect. Legacy bitmap updates do
not gain source-video frame boundaries merely by using this adapter.

The maintained class/file map, limits, evidence and open gates live in
`CODEBASE_GUIDE.md` in the client directory.

## Playback Only

Static `rdpsnd` uses the compiled Seance `audio.c` device implementation and the
Windows WinMM system library, not FreeRDP's stock playback-buffer implementation.
Stereo PCM at 8..48 kHz feeds 16 fixed 8192-byte buffers with a 250 ms queue cap.
Do not force a 48 kHz-only negotiation filter: the wire regression also covers
a host offering only 44.1 kHz. The persistent stats panel reports compatible
formats, selected PCM format, received/written bytes, drops, effective mute and
WinMM errors; output-open status alone does not prove audible sound.
Incoming static audio messages are capped at 128 KiB and 32 queued messages.
The foreground session plays unless muted; background/pinned tabs stay muted.
Mute is transferred every 100 ms and applied at the next audio packet, otherwise
the existing bounded PCM queue drains. No microphone, audio recording, drive,
printer, serial/parallel or clipboard forwarding is enabled. Smartcards require
the separate experimental mode and fresh consent described below.
The `rdpdr` control channel is required for Windows audio initialization; its
device list is empty in password mode and unrelated device plugins are compiled out. Static audio
configuration is supplied before FreeRDP's helper to prevent its fake/dynamic
audio fallback. Runtime checks reject unexpected device configurations. Audio
does not grant permission to access smartcards or other local devices.

`audio-tests.c` uses a silent fake device to exercise bounds and failures.
`tests.c` first exercises the control handshake, general-only capabilities even
when drives are offered, no device announcements and control-message bounds.
It then negotiates the real FreeRDP audio channel, feeds fragmented
training and a muted silent wave, checks acknowledgements, then runs GFX tests.
Audible playback, A/V synchronization, output-device changes and long-session
load remain live qualification items. Driver calls/shutdown are not hard-deadlined;
failed driver release retains fixed buffer storage rather than freeing in-use memory.

## Experimental Smartcards

`smartcard.c` configures native Windows SSPI from System32, hardware certificate
discovery, native certificate selection/PIN entry and a Kerberos-only package
list. It uses Windows `credui`, `cryptui` and `crypt32`. Smartcard emulation is
compiled out. `sr_enable_smartcard` must be called before connecting; Rust permits
it only with a DNS FQDN, no password argument and fresh explicit consent.
The native chooser/PIN callback refuses unverified or canceled sessions.
Classic CredSSP delegates the PIN over encryption to the trusted remote host;
no hardware private key is exported. Selection is not per-reader authorization.

The smartcard plugin is compiled in but registered only for approved smartcard
sessions. They expose exactly one smartcard device through RDPDR; password
sessions still expose none. `smartcard-limits.patch` caps ingress/outstanding
operations at 32 each, contexts at 16, reader-state arrays at 128 and selected
remote-requested allocations at 64 KiB. These are targeted limits, not driver
isolation or a whole-process budget. Native dialogs and drivers are not forcibly
deadlined. A canceled session cannot continue after its prompt returns.

CTest now has three suites: policy/frames/channel integration, audio playback,
and smartcard prompt/bounds tests. `smartcard-tests.c` replaces the credential
dialog with a deterministic stub and tests oversized output rejection through
the real patched dispatcher. It performs no card operations. Real initial
authentication, redirection, Kerberos negotiation and driver teardown are still
unqualified. Follow `RDP_SMARTCARD_LAB.md` before claiming support.
