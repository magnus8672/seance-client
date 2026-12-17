import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, UnlistenFn } from "@tauri-apps/api/event";

interface BridgeInfo {
  endpoint: string;
  mode: ConsentMode;
  allow: string[];
}

type ConsentMode = "ask" | "allowlist" | "autonomous";

/// What the backend shares with agents. The backend owns it and pushes every
/// change as `agent-share-changed`; the panel only renders it.
export interface ShareState {
  shared: number[];
  /// Live acknowledgements for unattended actions: tab -> expiry (epoch ms).
  acks: { tab: number; expires: number }[];
  ack_minutes: number;
}

interface ConsentRequest {
  id: number;
  tool: string;
  agent: string;
  tab?: number | null;
  detail?: string | null;
}

interface Activity {
  phase: "requested" | "completed" | "denied" | "error" | "note";
  tool?: string;
  agent?: string;
  error?: string;
  note?: string;
  detail?: string | null;
  tab?: number | null;
  background?: boolean;
  ts: number;
}

interface SessionRef {
  id: number;
  host: string;
  name: string;
}

interface AgentPanelProps {
  sessions: SessionRef[];
  activeId: number | null;
  share: ShareState;
}

// keep the feed bounded — this is a live view, not the audit log
const MAX_ACTIVITY = 200;
const AGENT_TOOLS = [
  ["screenshot", "Screenshot"],
  ["type_text", "Type text"],
  ["key_combo", "Key combo"],
  ["move_pointer", "Move pointer"],
  ["click", "Click"],
  ["scroll", "Scroll"],
  ["get_clipboard", "Get clipboard"],
  ["set_clipboard", "Set clipboard"],
  ["list_targets", "List targets"],
  ["list_saved_hosts", "List saved hosts"],
  ["open_saved_host", "Open saved hosts"],
] as const;

const ACK_DURATIONS = [
  [15, "15 minutes"],
  [60, "1 hour"],
  [240, "4 hours"],
  [480, "8 hours"],
  [1440, "24 hours"],
] as const;

export default function AgentPanel({ sessions, activeId, share }: AgentPanelProps) {
  const [open, setOpen] = useState(false);
  const [info, setInfo] = useState<BridgeInfo | null>(null);
  const [mode, setMode] = useState<ConsentMode>("ask");
  const [allowList, setAllowList] = useState<string[]>([]);
  const [activity, setActivity] = useState<Activity[]>([]);
  const [pending, setPending] = useState<ConsentRequest[]>([]);
  const [copied, setCopied] = useState("");
  const [shareError, setShareError] = useState("");
  const [now, setNow] = useState(() => Date.now());

  useEffect(() => {
    invoke<BridgeInfo>("agent_bridge_info")
      .then((i) => {
        setInfo(i);
        setMode(i.mode); // reflect the persisted policy, not a hardcoded default
        setAllowList(i.allow);
      })
      .catch(() => {});
    // acknowledgement expiry is enforced in the backend; this only refreshes
    // the countdown shown here
    const tick = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(tick);
  }, []);

  const shared = share.shared;
  const ackUntil = useCallback(
    (tab: number) => share.acks.find((a) => a.tab === tab)?.expires ?? 0,
    [share.acks],
  );

  const toggleShare = useCallback((id: number, on: boolean) => {
    invoke("set_shared", { id, shared: on })
      .then(() => setShareError(""))
      .catch((e) => setShareError(String(e)));
  }, []);

  // Agents drive the shared tabs (or the active tab if none is shared). An
  // action is "background" on a shared tab the operator isn't viewing. With
  // several shared, switching your view backgrounds any of them, so all of
  // them can be accepted up front.
  const bgTabs = shared.filter((id) => id !== activeId);
  const ackTabs = mode === "ask" ? [] : shared.length > 1 ? shared : bgTabs;
  const needsAck = ackTabs.filter((id) => ackUntil(id) <= now);
  const acceptedTabs = ackTabs.filter((id) => ackUntil(id) > now);

  const acceptBackground = useCallback((tab: number) => {
    invoke<number>("agent_accept_background", { tab }).catch((e) => setShareError(String(e)));
  }, []);

  const changeAckMinutes = useCallback((minutes: number) => {
    invoke("agent_set_ack_minutes", { minutes }).catch(() => {});
  }, []);

  useEffect(() => {
    const subs: Promise<UnlistenFn>[] = [
      listen<Activity>("agent-activity", (e) => {
        setActivity((a) => [e.payload, ...a].slice(0, MAX_ACTIVITY));
      }),
      listen<ConsentRequest>("agent-consent-request", (e) => {
        setPending((p) => [...p, e.payload]);
      }),
      // a prompt the backend gave up on (timed out = denied) leaves the queue
      listen<{ id: number }>("agent-consent-closed", (e) => {
        setPending((p) => p.filter((r) => r.id !== e.payload.id));
      }),
    ];
    return () => subs.forEach((s) => s.then((f) => f()));
  }, []);

  const respond = useCallback((id: number, approved: boolean) => {
    invoke("agent_consent_respond", { id, approved }).catch(() => {});
    setPending((p) => p.filter((r) => r.id !== id));
  }, []);

  const changeMode = useCallback((m: ConsentMode) => {
    setMode(m);
    invoke("agent_set_consent", { mode: m, allow: allowList }).catch(() => {});
  }, [allowList]);

  const markCopied = useCallback((label: string) => {
    setCopied(label);
    window.setTimeout(() => setCopied(""), 1500);
  }, []);

  const copyViaRust = useCallback(
    (label: string, command: string) => {
      invoke(command)
        .then(() => markCopied(label))
        .catch(() => {});
    },
    [markCopied],
  );

  const toggleAllow = useCallback(
    (tool: string) => {
      setAllowList((cur) => {
        const next = cur.includes(tool) ? cur.filter((t) => t !== tool) : [...cur, tool];
        invoke("agent_set_consent", { mode, allow: next }).catch(() => {});
        return next;
      });
    },
    [mode],
  );

  const tabName = useCallback(
    (id?: number | null) => {
      if (id == null) return "the active session";
      const s = sessions.find((x) => x.id === id);
      return s ? s.name || s.host : `tab ${id}`;
    },
    [sessions],
  );

  const until = (ms: number) =>
    new Date(ms).toLocaleString([], { weekday: "short", hour: "2-digit", minute: "2-digit" });

  // a live count of in-flight consent prompts drives the toolbar badge
  const badge = pending.length;
  const attention = badge > 0 || needsAck.length > 0;
  const ask = pending[0];

  return (
    <>
      <button
        className={`btn ${attention ? "btn-alert" : ""}`}
        onClick={() => setOpen((o) => !o)}
        title="Agent Bridge — let an AI assistant observe and drive your sessions"
      >
        Agent Bridge{badge ? ` (${badge})` : needsAck.length ? " (!)" : ""}
      </button>

      {open && (
        <div className="agent-panel">
          <div className="agent-section">
            <h4>Connect an assistant</h4>
            <p className="agent-hint">
              A local, token-gated MCP endpoint. Point any MCP client at it; every
              tool call is gated by the consent policy below and recorded to the
              audit log.
            </p>
            <div className="agent-field">
              <span className="agent-label">Endpoint</span>
              <code>{info?.endpoint ?? "…"}</code>
              <button
                className="btn btn-tiny"
                onClick={() => copyViaRust("endpoint", "agent_copy_endpoint")}
                disabled={!info}
              >
                {copied === "endpoint" ? "Copied" : "Copy"}
              </button>
            </div>
            <div className="agent-field">
              <span className="agent-label">Token</span>
              <code>{info ? "•".repeat(16) : "…"}</code>
              <button
                className="btn btn-tiny"
                onClick={() => copyViaRust("token", "agent_copy_bridge_token")}
                disabled={!info}
              >
                {copied === "token" ? "Copied" : "Copy"}
              </button>
              <button
                className="btn btn-tiny"
                title="Mint a new token — connected agents must re-register"
                onClick={() =>
                  invoke("agent_rotate_token").then(() => markCopied("rotated"))
                }
              >
                {copied === "rotated" ? "Rotated" : "Rotate"}
              </button>
            </div>
            <p className="agent-hint">
              The endpoint and token are stable across restarts (token lives in
              the OS credential store) — register your agent once. Rotate to
              revoke all existing registrations.
            </p>
            <div className="agent-field">
              <span className="agent-label">Claude Code</span>
              <button
                className="btn btn-tiny"
                onClick={() => copyViaRust("cmd", "agent_copy_add_command")}
                disabled={!info}
              >
                {copied === "cmd" ? "Copied command" : "Copy add command"}
              </button>
            </div>
          </div>

          <div className="agent-section">
            <h4>Shared with agents</h4>
            <p className="agent-hint">
              Tabs agents may drive. With none checked, agents follow the tab
              you're viewing. With several, each call must name its target, so
              several agents can each work on their own host.
            </p>
            {sessions.length === 0 ? (
              <p className="agent-hint">No open sessions.</p>
            ) : (
              <div className="allow-tools">
                {sessions.map((s) => (
                  <label key={s.id} className="allow-tool">
                    <input
                      type="checkbox"
                      checked={shared.includes(s.id)}
                      onChange={(e) => toggleShare(s.id, e.target.checked)}
                    />
                    {s.name || s.host}
                    <span className="share-tab-id">#{s.id}</span>
                  </label>
                ))}
              </div>
            )}
            {shareError && <p className="agent-warn">{shareError}</p>}
            {bgTabs.length > 0 && (
              <p className="agent-hint">
                Shared tabs you're not viewing are driven in the background.
                Per-call prompts still show what agents are doing.
              </p>
            )}
          </div>

          <div className="agent-section">
            <h4>Consent policy</h4>
            <div className="agent-modes">
              {(["ask", "allowlist", "autonomous"] as ConsentMode[]).map((m) => (
                <label key={m} className={mode === m ? "active" : ""}>
                  <input
                    type="radio"
                    name="consent"
                    checked={mode === m}
                    onChange={() => changeMode(m)}
                  />
                  {m === "ask"
                    ? "Ask every call"
                    : m === "allowlist"
                    ? "Allow-list"
                    : "Autonomous"}
                </label>
              ))}
            </div>
            {mode === "autonomous" && (
              <p className="agent-warn">
                Tool calls on shared tabs run without asking. Watch the activity
                feed. Opening saved hosts still asks.
              </p>
            )}
            {mode === "allowlist" && (
              <div className="allow-tools">
                {AGENT_TOOLS.map(([tool, label]) => (
                  <label key={tool} className="allow-tool">
                    <input
                      type="checkbox"
                      checked={allowList.includes(tool)}
                      onChange={() => toggleAllow(tool)}
                    />
                    {label}
                  </label>
                ))}
              </div>
            )}
            {mode !== "ask" && (
              <div className="agent-field">
                <span className="agent-label">Unattended for</span>
                <select
                  className="agent-select"
                  value={share.ack_minutes}
                  onChange={(e) => changeAckMinutes(Number(e.target.value))}
                  title="How long accepting unattended actions on a background tab lasts"
                >
                  {ACK_DURATIONS.map(([m, label]) => (
                    <option key={m} value={m}>
                      {label}
                    </option>
                  ))}
                  {!ACK_DURATIONS.some(([m]) => m === share.ack_minutes) && (
                    <option value={share.ack_minutes}>{share.ack_minutes} minutes</option>
                  )}
                </select>
              </div>
            )}
            {needsAck.map((id) => (
              <div key={id} className="agent-bg-warn">
                <p>
                  <strong>Unattended actions on {tabName(id)}.</strong> Once you
                  accept, auto-approved calls run there without prompts whenever
                  you aren't viewing it, for the duration above. Unsharing the tab
                  or a dropped connection ends it early. You are responsible for
                  what agents do there.
                </p>
                <button
                  className="btn btn-tiny btn-danger"
                  onClick={() => acceptBackground(id)}
                >
                  I accept — log it
                </button>
              </div>
            ))}
            {acceptedTabs.map((id) => (
              <p key={id} className="agent-hint">
                Unattended actions accepted on {tabName(id)} until{" "}
                {until(ackUntil(id))}.
              </p>
            ))}
          </div>

          <div className="agent-section agent-feed">
            <h4>Activity</h4>
            {activity.length === 0 ? (
              <p className="agent-hint">No calls yet.</p>
            ) : (
              <ul>
                {activity.map((a, i) =>
                  a.phase === "note" ? (
                    <li key={i} className="act act-note">
                      {a.note}
                    </li>
                  ) : (
                    <li key={i} className={`act act-${a.phase}`}>
                      <span className="act-tool">{a.tool}</span>
                      {a.tab != null && <span className="act-target">{tabName(a.tab)}</span>}
                      {a.agent && <span className="act-target">{a.agent}</span>}
                      {a.background && <span className="act-bg">bg</span>}
                      <span className="act-phase">{a.phase}</span>
                      {a.error && <span className="act-error">{a.error}</span>}
                    </li>
                  ),
                )}
              </ul>
            )}
          </div>
        </div>
      )}

      {ask && (
        <div className="modal-backdrop">
          <div className="modal consent-modal" onClick={(e) => e.stopPropagation()}>
            <h3>Allow agent action?</h3>
            <p className="modal-hint">
              <strong>{ask.agent}</strong>{" "}
              {ask.detail ? (
                <>wants to {ask.detail}.</>
              ) : (
                <>
                  wants to call <code>{ask.tool}</code>
                  {ask.tab != null && (
                    <>
                      {" "}on <strong>{tabName(ask.tab)}</strong>
                      {ask.tab !== activeId ? ", a tab you're not viewing" : ""}
                    </>
                  )}
                  .
                </>
              )}
            </p>
            <div className="modal-actions">
              <button className="btn btn-danger" onClick={() => respond(ask.id, false)}>
                Deny
              </button>
              <button className="btn btn-primary" onClick={() => respond(ask.id, true)}>
                Allow
              </button>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
