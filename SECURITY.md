# Seance Security Stance

This document is the security north star for Seance. It is not a checklist to
complete once; it is the standard future features are measured against.

Seance is a remote administration tool. That means security is not an add-on or
a post-launch cleanup phase. The product only works if it is visibly,
deliberately on the operator's side: local-first, consent-driven, observable,
auditable, and honest about the limits of raw VNC compatibility mode.

## Core Position

Seance turns the user's authenticated remote session into a supervised control
surface. The assistant, script, or external client never becomes the authority.
The human operator's live Seance session is the authority boundary.

Security decisions should preserve these properties:

- **Consent**: actions are allowed because the operator approved them, not
  because an integration found a shortcut.
- **Visibility**: the operator can see what is happening while it happens.
- **Auditability**: important actions leave a durable, reviewable trail.
- **Containment**: capabilities are scoped to the intended session, tool, and
  time window.
- **Honesty**: raw VNC compatibility mode is labeled honestly rather than
  dressed up as something stronger.

If a feature weakens one of these properties, it needs an explicit design review
before implementation.

## Compatibility Mode

Seance works with ordinary VNC servers. Its job is universal reach: Windows,
macOS Screen Sharing, TigerVNC, RealVNC, and other existing servers.

Security stance:

- Treat raw VNC as best-effort remote access whose security depends on the
  server, network, and chosen VNC security type.
- Show the user an honest posture badge rather than implying encryption or
  enterprise-grade authentication where it does not exist.
- Preserve compatibility, but do not add fake assurances around legacy
  protocols.
- Prefer safer defaults where the protocol permits it, such as authenticated
  security types over `None` when credentials are supplied.

Compatibility mode may be useful and responsible, but it is not the place to
promise guarantees the underlying protocol cannot keep.

## RDP Compatibility

Direct RDP requires TLS 1.2 or newer and NLA. Host-key TOFU is checked before
CredSSP sends credentials. Seance hashes DER SubjectPublicKeyInfo and stores
explicitly accepted keys in the OS credential store under the endpoint name
and port. Certificate renewal with the same public key is accepted. Key changes
block authentication until the operator independently verifies and explicitly
resets trust. There is no silent downgrade or global certificate-ignore option.

This is public-key trust, not organizational PKI validation: CA chain, certificate
hostname, expiry, and revocation are not checked. First contact can still be
intercepted unless the operator compares fingerprints through a trusted channel.
Clipboard,
drive, printer, microphone, and file redirection are not enabled. Smartcard
redirection is opt-in only in the experimental Windows native mode below. Agent
consent, shared-tab scoping, and audit rules are unchanged. Detailed resource
bounds and remaining qualification work are in `CODEBASE_GUIDE.md`.
RDP local pixel publications are capped at 40 MiB and 640 rectangles within the
existing 64 MiB delivery budgets. The renderer validates the complete batch
before modifying the canvas. Performance samples contain counts/timings only,
not pixels, credentials, or input contents, and are not persisted.

The opt-in Windows `rdp-freerdp` backend uses the same SPKI trust decision before
NLA via FreeRDP's external certificate callback. Gateway/redirect certificate
handoffs are rejected; unrelated device channels are disabled. It adds native
C/OpenH264 parsing in the client process, with documented DVC/ZGFX/surface/cache
caps, not a whole-process resource guarantee. This evaluation path is not yet
enterprise-qualified or a replacement for dependency fuzzing/process isolation.
See `native/rdp/README.md` for pinned source, patches and release gates.

The Windows FreeRDP build adds output-only `rdpsnd` audio over the existing
encrypted RDP connection, not a new port or unencrypted audio path. Only the
foreground tab can play; per-session mute is backend-owned and sharing a
background tab with agents does not enable sound. Mute transfer is polled at 100 ms and the
playback queue is capped at 250 ms, so tab changes are not an instantaneous
silence guarantee. Static audio reassembly is capped at 128 KiB and 32 queued
messages; local output has 16 fixed buffers. Audio never reaches renderer PCM,
Agent Bridge, recording files or content logs. The default IronRDP build still
has no audio. Device failure isolation, driver shutdown and hostile-audio testing
remain qualification work, not an enterprise-readiness claim.
The local statistics panel receives atomic audio counts, negotiated format,
mute/volume and numeric device errors, never PCM samples or waveform data.
Counters are diagnostic only and grant no session or Agent Bridge authority.
Windows audio also requires the `rdpdr` control handshake. The client configures
zero devices for password sessions and compiles out drive, printer and
serial/parallel backends. Only explicitly approved smartcard sessions add one
smartcard device. Its reassembly is limited to 64 KiB per message and 32
queued messages with fragment-length checks; these are not whole-process bounds.

### Experimental Smartcard Authentication

Windows FreeRDP smartcard mode combines initial NLA authentication with session
smartcard redirection. Backend validation requires native support, a DNS FQDN,
fresh explicit consent and no password argument. Saved profiles store only
the authentication mode, never consent or a PIN; switching a saved profile to
smartcard removes its stored password. Reconnect returns to the consent form.
Ordinary password sessions retain zero redirected devices.

Host SPKI verification precedes the native certificate chooser/PIN callback.
The PIN stays out of webview IPC, MCP, settings and application content logs.
Temporary dialog storage is zeroed and no save option is offered. FreeRDP and
Windows still hold transient authentication material; this is not a proof that
every third-party copy is immediately erased. Classic CredSSP delegates the
PIN to the verified remote host over encryption. Hardware private keys are not
exported. Smartcard emulation/private-key-file authentication is disabled.

The adapter explicitly loads Windows SSPI from System32 and requests only the
Kerberos authentication package. No password/NTLM fallback is intended; actual
negotiation and failures must be verified in the lab, not inferred from settings.
The Windows account certificate/CA validation is distinct from Seance's RDP
transport-key TOFU, which still does not validate organizational PKI.

Permission covers local smartcard redirection, not just one selected reader or
remote application. A compromised trusted host can issue card operations.
Background tabs retain access until disconnected. Native smartcard request
queues/outstanding operations are capped at 32 each, contexts at 16, reader-state
arrays at 128 and selected remote-requested buffers at 64 KiB. These are targeted
caps, not complete native-memory, CPU, driver, or card-operation isolation.
Native dialogs/driver calls cannot be forcibly deadlined; canceled sessions
cannot proceed after dialogs return, but users may need to dismiss the dialog.
Dependency fuzzing, teardown under blocked driver calls and live authentication
qualification remain open. See `RDP_SMARTCARD_LAB.md`. No custom
credential provider, FIDO2 or Windows Hello flow is introduced.

## Agent Bridge Rules

The Agent Bridge is a supervised administration interface. It must never become
covert automation.

Required properties:

- The MCP endpoint binds locally by default and must not be network-exposed by
  accident.
- Bearer tokens stay out of renderer state whenever possible.
- Tool calls are scoped to the active session, or to sessions the operator
  explicitly shares. With several shared, the agent must name its target; the
  bridge never guesses, and never matches a name the remote server supplies.
- An agent may open a new session only to an operator-saved host, only after
  the operator approves the resolved host (or allow-lists the tool), and never
  under blanket autonomous consent. Stored credentials go from the OS
  credential store to the handshake without reaching the agent or the renderer.
  Hosts that need fresh operator input (smartcard sign-in, RDP without a saved
  password) are refused.
- Ask-every-call is the default consent mode.
- Allow-list and autonomous modes are explicit operator choices, scoped to the
  current session posture.
- Autonomous permission must not silently persist across app restarts.
- Background actions require backend-enforced acknowledgement when the operator
  is not watching the target tab. It is per tab, time-limited (15 minutes by
  default, at most 24 hours), held in memory only, and cleared when the tab is
  unshared or its session drops.
- Each MCP session is labelled separately, and audit lines record which agent
  acted and whether policy or the operator approved the call.
- Every tool call emits live activity and an audit entry.
- Sensitive free-text arguments are redacted before they hit the audit log.
- Audit entries are hash-chained so tampering is detectable.

When adding a new Agent Bridge tool, answer these questions before writing code:

- What is the smallest useful capability this tool needs?
- Is it read-only, input-like, state-changing, destructive, or secret-bearing?
- Should it ever be eligible for allow-list mode?
- What exact arguments and result fields are safe to audit?
- What must be redacted, summarized, or omitted?
- Does it act on one shared session (and so take a `target`), read bridge
  metadata, or widen what agents can reach?
- What should happen if the target is backgrounded?
- What user-visible activity should appear while it runs?
- What are the timeout, size, and rate limits?

If the answers are unclear, design the tool as ask-only and narrow.

## Renderer and Tauri Boundary

The renderer is UI, not the trust root. A compromised renderer should not be
able to steal long-lived secrets or silently drive hidden machines.

Rules:

- Keep secrets in Rust, OS credential stores, or native APIs whenever practical.
- Do not return saved passwords, MCP bearer tokens, or setup commands containing
  tokens to renderer JavaScript.
- Prefer native Rust clipboard operations for sensitive copy/read flows.
- Keep Tauri command capabilities narrow and purpose-specific.
- Commands that inject input into a remote machine should only affect the active
  visible tab unless routed through the audited Agent Bridge path.
- Backend checks must enforce security decisions. UI state is helpful feedback,
  not an authorization boundary.
- Keep the content security policy strict. Avoid adding broad `unsafe-*`,
  external script, or broad network allowances.

Manual first-time password entry is currently still a renderer form field, with
the value cleared as soon as a connect attempt starts. A future native password
entry flow should be considered if first-time password exposure becomes a
priority.

## Secret Handling

Default posture:

- Store saved host passwords in the OS credential store.
- Never store passwords in `settings.json`, localStorage, or logs.
- Minimize secret lifetime in memory.
- Do not include secrets in errors, audit logs, events, or UI state snapshots.
- Use copy-to-clipboard flows carefully and audit sensitive token-copy actions.
- Rotate local bridge tokens when requested and make rotation visible to the
  operator.

When a feature needs a secret, prefer this order:

1. OS credential store or native secure storage.
2. Short-lived Rust memory.
3. Renderer memory only for direct user entry, cleared immediately.
4. Never: persistent renderer storage, logs, audit payloads, URLs, or command
   history.

## Audit and Logs

Audit exists for accountability, not voyeurism. Capture the fact and shape of an
action without recording sensitive contents unnecessarily.

Rules:

- Record timestamp, actor identity when known, tool/command, target session,
  decision, result class, and relevant non-sensitive metadata.
- Redact passwords, tokens, clipboard text, typed text, and file contents unless
  there is a specific reviewed need.
- Hash-chain audit entries.
- Keep audit writes backend-side.
- Treat log rotation, export, and at-rest protection as product policy, not
  incidental implementation details.

Open policy decisions:

- Audit retention duration.
- Local export format and integrity verification UX.
- Whether audit logs should be encrypted at rest beyond OS profile protection.

## Transport and Protocol Limits

Anything parsing a remote or local protocol must assume hostile input.

Rules:

- Bound all server-controlled allocations.
- Validate rectangle, cursor, framebuffer, clipboard, compressed payload, and
  length fields before allocation or decode.
- Apply request header, body, timeout, and rate limits to local servers.
- Read request bodies only after authentication where possible.
- Reject browser-originated MCP requests.
- Prefer local-only transports. Consider Unix sockets or named pipes where they
  materially reduce exposure and remain practical cross-platform.
- Do not treat loopback alone as authentication. Loopback plus an unguessable
  bearer token is the current minimum.

## Feature Design Checklist

Before merging a feature that can observe, control, authenticate, persist, or
transmit session data, verify:

- What is the trust boundary?
- What is the worst thing a compromised renderer could do through this feature?
- What is the worst thing a malicious VNC server could send?
- What is the worst thing a local process with access to the MCP endpoint could
  attempt?
- Does the backend enforce the decision, or only the UI?
- Are secrets kept out of renderer state, localStorage, settings, URLs, logs,
  audit entries, and events?
- Are size, time, rate, and lifetime limits explicit?
- Does the operator get useful live visibility?
- Does the audit trail capture accountability without capturing secrets?

If a feature cannot satisfy these questions yet, ship the narrower version.

## Defaults

Secure defaults beat configurable footguns.

- Default consent mode: ask.
- Default bridge bind: local-only.
- Default action scope: active visible session.
- Default persistence: no secrets outside OS credential storage.
- Default audit behavior: record metadata, redact sensitive contents.
- Default response to uncertainty: prompt, narrow scope, or refuse the action.

Configuration can expose advanced options later, but dangerous states should be
hard to reach by accident and obvious when active.

## Documentation Standard

Security-sensitive changes should update the relevant doc at the same time as
the code:

- `SECURITY.md` for principles or stance changes.
- `ROADMAP.md` for future security work.
- `README.md` for user-visible current behavior.

Avoid security theater. Prefer precise statements about what Seance does,
does not do, and plans to do next.
