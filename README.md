# Seance

A modern, cross-platform VNC and RDP client for people who are tired of typing
30-character passwords into lab machines by hand.

## Why

Every free VNC client is some combination of ugly, abandoned, or
single-platform. Seance is a Tauri app (Rust core, webview UI) that runs on
Windows and macOS, with an in-house RFB protocol implementation rather than a
libvncclient wrapper. Owning the protocol and input path is the point.

## The Headline Feature

**Paste as keystrokes** (`Ctrl+Shift+V`): takes your local clipboard and types
it on the remote as synthesized keystrokes (RFB `KeyEvent`s on VNC, keyboard
input on RDP). Because it never touches clipboard sync, it works anywhere
keystrokes work: login screens, lock screens, password fields, consoles, and
hosts with no helper agent running.

There is also a **Type text...** box for sending arbitrary text without touching
the clipboard, plus one-click Ctrl+Alt+Del.

## Agent Bridge

Seance exposes a local MCP server so an AI assistant can observe and operate the
user's authenticated remote session under human supervision. The assistant does
not connect to the remote host directly; it calls tools on the Seance client,
which already holds the user's live session. Consent prompts, live activity,
and append-only audit logging are core architecture, not optional settings.
The standing security principles are documented in [SECURITY.md](SECURITY.md).

The bridge is agentless and works against ordinary VNC servers and RDP hosts
with no host install. Tools are built on client primitives: `screenshot`,
`type_text`, `key_combo`, `move_pointer`, `click`, `scroll`, `get_clipboard`,
and `set_clipboard` (the clipboard tools are VNC only). The MCP endpoint binds
to `127.0.0.1`, uses a bearer token stored in the OS credential store, and gates
every tool call through ask / allow-list / autonomous consent policy.

Agents can work across several sessions at once without reaching past what you
share. You choose which tabs agents may drive; every tool takes an optional
`target` (a saved host name, `host[:port]`, or a tab id), and `list_targets`
shows what is shared. With more than one tab shared, a call that doesn't name
its target is refused rather than guessed. Each MCP connection gets its own
session id, so consent prompts, the activity feed, and the audit log say which
agent acted on which host. An agent can also ask to open one of your saved hosts
with `list_saved_hosts` / `open_saved_host`: you see the exact host before
approving, it opens in a background tab with credentials that never reach the
agent, and the new tab is shared with agents. Blanket autonomous consent never
covers opening hosts; only an explicit allow-list entry does.

## RDP

RDP compatibility mode uses [IronRDP](https://github.com/Devolutions/IronRDP).
Select RDP, enter the host and account password, and choose a desktop resolution
(default 3840x2160). TLS and NLA are mandatory. First contact requires explicit
SHA-256 public-key trust; certificate renewal with the same key is accepted,
while changed keys block connection. Use `scripts/rdp-host-key.ps1` on the host
to compare public keys. This mode does not use CA, certificate-expiry, or
revocation validation.

RDP shares session tabs, aspect-preserving display, paste-as-keystrokes, and
the supervised Agent Bridge. RDP clipboard synchronization, drives and RD
Gateway are not enabled. Windows live interoperability is being qualified;
macOS RDP is not yet tested. The implementation and limits are explained in
[CODEBASE_GUIDE.md](CODEBASE_GUIDE.md).

An opt-in Windows FreeRDP/OpenH264 build (Cargo feature `rdp-freerdp`) adds EGFX
video decoding, remote cursor shapes, playback-only audio with a per-session
mute control, and experimental smartcard/PIV sign-in with fresh redirection
consent and no PIN persistence. It is a software-decoded evaluation path, not
yet qualified; the default IronRDP build has no audio or smartcard support.
Build details: [native/rdp/README.md](native/rdp/README.md); smartcard lab
guide: [RDP_SMARTCARD_LAB.md](RDP_SMARTCARD_LAB.md).

## Current Status

Field-tested against Windows, macOS Screen Sharing, and Linux/TigerVNC hosts on
LAN and VPN. Works today:

- RFB 3.8 handshake
- Security types: None, legacy VNC auth, and Apple DH auth for macOS Screen
  Sharing with a normal macOS username and password
- Encodings: Raw, ZRLE, CopyRect, DesktopSize, and Cursor pseudo-encoding
- Full keyboard, mouse, and wheel forwarding via X11 keysym mapping
- Paste-as-keystrokes, type-text box, and Ctrl+Alt+Del
- Remote-to-local clipboard sync on standard VNC servers
- Standard ClientCutText remote clipboard writes where the server supports it
- Fit-to-window scaling with letterbox-correct pointer mapping
- Binary framebuffer transport over a token-gated loopback WebSocket
- RDP compatibility mode with mandatory TLS/NLA and explicit host-key trust
- Multi-session tabs; hidden VNC tabs pause framebuffer requests, while hidden
  RDP tabs keep decoding but do not publish pixels unless shared with agents
- Agent Bridge multi-target sessions: operator-shared tabs, per-call `target`,
  per-agent attribution, and operator-approved `open_saved_host`
- Saved hosts with metadata in `settings.json` and passwords in the OS
  credential store
- Reconnect prompt for dropped sessions
- Connect quips and an aubergine dark theme

Security hardening already landed:

- Server-controlled framebuffer, rect, cursor, clipboard, and ZRLE allocation
  sizes are bounded
- MCP HTTP requests require header-only bearer auth, reject browser `Origin`
  requests, and enforce header/body/time/rate limits
- Autonomous consent is not restored across app launches
- Auto-approved Agent Bridge actions on a background tab require a live,
  per-tab operator acknowledgement (15 minutes by default, configurable up to
  24 hours) that ends early when the tab is unshared or its connection drops
- Sessions a server drops are released in the backend immediately, ending their
  share and acknowledgement
- Sensitive Agent Bridge text arguments are redacted in a hash-chained audit log
- Sessions surface an honest security posture badge for raw VNC compatibility
  mode
- Strict renderer CSP is enabled
- Saved host passwords are consumed backend-side in normal reconnect flows
- The MCP token and setup command are copied from Rust instead of being returned
  to renderer JavaScript
- Renderer-originated input commands are scoped to the active visible tab

Still open:

- Audit log retention/export/at-rest protection policy
- Native manual-password entry flow consideration
- Unix socket / named pipe MCP transport consideration
- Configurable MCP port
- stdio transport shim for stdio-only MCP clients
- Agent Bridge input polish: drag, batched sequences, focus helper, clipboard
  freshness signal
- Tight/JPEG encoding, TLS/VeNCrypt, multi-monitor, and ExtendedDesktopSize
- Verified green CI matrix for Windows and macOS

## Development

```sh
npm install
npm run tauri dev
```

Requires Rust, Node, and the platform build toolchain. On Windows, use the MSVC
Rust toolchain.

Local checks:

```sh
npm run build
cd src-tauri
cargo test
```

Browser UI regressions (`node tests/rdp-ui.cjs`, `node tests/agent-ui.cjs`) run
against the built frontend with mocked IPC and need Playwright and Microsoft
Edge. Release procedure, limits and evidence are maintained in
[CODEBASE_GUIDE.md](CODEBASE_GUIDE.md). [PROVENANCE.md](PROVENANCE.md) records
which revision of the Seance client this repository was cut from.

Builds are done and tested locally for now. A GitHub Actions workflow
(`.github/workflows/build.yml`) is committed, but it is not yet treated as the
source of truth until the matrix is verified green.

## Licensing

Seance is free and open source under [Apache-2.0](LICENSE).
