import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, UnlistenFn } from "@tauri-apps/api/event";
import { randomQuip } from "./quips";
import { eventToKeysym } from "./keysym";
import AgentPanel, { ShareState } from "./AgentPanel";
import { decodeAtomicUpdate } from "./frameUpdate";
import RdpPerformance, { PaintSample } from "./RdpPerformance";
import RdpAudio from "./RdpAudio";

type Protocol = "vnc" | "rdp";
type RdpAuth = "password" | "smartcard";
interface ConnectionOptions { protocol: Protocol; width?: number; height?: number; rdp_auth?: RdpAuth }
interface TrustRequest { id: string; host: string; port: number; fingerprint: string }

interface ServerInfo {
  width: number;
  height: number;
  name: string;
  security: string; // "none" | "vnc-auth" | "apple-dh"
  encrypted: boolean;
}

// Honest security posture for a session. Raw VNC security depends on the
// server and network, and Seance should not imply guarantees it cannot provide.
function SecurityBadge({ session }: { session: Session }) {
  const auth =
    session.security === "rdp-smartcard-tofu" ? "RDP smartcard / trusted key" :
    session.security === "rdp-nla-tofu" ? "RDP NLA / trusted key" : session.security === "vnc-auth"
      ? "legacy VNC"
      : session.security === "apple-dh"
      ? "Apple auth"
      : "no-auth";
  const level =
    session.security === "none" ? "bad" : session.encrypted ? "ok" : "warn";
  const enc = session.encrypted ? "encrypted" : "unencrypted";
  const title =
    `${auth === "no-auth" ? "No authentication" : auth}, ${enc} transport. ` +
    (session.protocol === "rdp" ? "TLS host key explicitly trusted on first use. No CA or certificate-expiry validation." : "Security depends on your VNC server and network configuration.");
  return (
    <span className={`posture posture-${level}`} title={title}>
      {auth === "no-auth" ? "⚠ no-auth" : auth} · {enc}
    </span>
  );
}

// A live session shown as a tab.
interface Session extends ConnectionOptions {
  id: number;
  host: string;
  port: number;
  username: string | null;
  name: string;
  width: number;
  height: number;
  security: string;
  encrypted: boolean;
}

/// What we need to offer one-click reconnect after a session drops.
interface DroppedSession extends ConnectionOptions {
  host: string;
  port: number;
  username: string | null;
  name: string;
  reason: string;
}

// Binary draw ops from the loopback WebSocket. Layout (little-endian):
// u8 op, u32 session, then per-op payload — see src-tauri/src/frames.rs.
const OP_RECT = 0;
const OP_COPYRECT = 1;
const OP_CURSOR = 2;
const OP_RESIZE = 3;
const OP_DEFAULT_CURSOR = 4;
const OP_ATOMIC_RECTS = 5;

function applyOp(
  canvas: HTMLCanvasElement,
  ctx: CanvasRenderingContext2D,
  buf: ArrayBuffer,
  sessionId: number,
  onResize: (id: number, w: number, h: number) => void,
) {
  const dv = new DataView(buf);
  switch (dv.getUint8(0)) {
    case OP_ATOMIC_RECTS: {
      const rects = decodeAtomicUpdate(buf, canvas.width, canvas.height);
      for (const rect of rects) {
        ctx.putImageData(new ImageData(rect.pixels, rect.w, rect.h), rect.x, rect.y);
      }
      break;
    }
    case OP_DEFAULT_CURSOR:
      canvas.style.cursor = "default";
      break;
    case OP_RECT: {
      const x = dv.getUint16(5, true);
      const y = dv.getUint16(7, true);
      const w = dv.getUint16(9, true);
      const h = dv.getUint16(11, true);
      ctx.putImageData(new ImageData(new Uint8ClampedArray(buf, 13), w, h), x, y);
      break;
    }
    case OP_COPYRECT: {
      const x = dv.getUint16(5, true);
      const y = dv.getUint16(7, true);
      const w = dv.getUint16(9, true);
      const h = dv.getUint16(11, true);
      const srcX = dv.getUint16(13, true);
      const srcY = dv.getUint16(15, true);
      ctx.drawImage(canvas, srcX, srcY, w, h, x, y, w, h);
      break;
    }
    case OP_CURSOR: {
      const hotX = dv.getUint16(5, true);
      const hotY = dv.getUint16(7, true);
      const w = dv.getUint16(9, true);
      const h = dv.getUint16(11, true);
      if (w === 0 || h === 0) {
        canvas.style.cursor = "none";
        break;
      }
      const tmp = document.createElement("canvas");
      tmp.width = w;
      tmp.height = h;
      tmp
        .getContext("2d")!
        .putImageData(new ImageData(new Uint8ClampedArray(buf, 13), w, h), 0, 0);
      canvas.style.cursor = `url(${tmp.toDataURL()}) ${hotX} ${hotY}, default`;
      break;
    }
    case OP_RESIZE: {
      const w = dv.getUint16(5, true);
      const h = dv.getUint16(7, true);
      canvas.width = w;
      canvas.height = h;
      onResize(sessionId, w, h);
      invoke("request_update", { sessionId, incremental: false }).catch(() => {});
      break;
    }
  }
}

// e.buttons (L=1, R=2, M=4) -> RFB mask (L=1, M=2, R=4)
function toRfbButtons(buttons: number): number {
  return (buttons & 1 ? 1 : 0) | (buttons & 4 ? 2 : 0) | (buttons & 2 ? 4 : 0);
}

function pointerFromEvent(canvas: HTMLCanvasElement, clientX: number, clientY: number) {
  const rect = canvas.getBoundingClientRect();
  // object-fit: contain letterboxes the content; map through the real content rect
  const scale = Math.min(rect.width / canvas.width, rect.height / canvas.height);
  const offX = (rect.width - canvas.width * scale) / 2;
  const offY = (rect.height - canvas.height * scale) / 2;
  const x = Math.round((clientX - rect.left - offX) / scale);
  const y = Math.round((clientY - rect.top - offY) / scale);
  return {
    x: Math.max(0, Math.min(canvas.width - 1, x)),
    y: Math.max(0, Math.min(canvas.height - 1, y)),
  };
}

const RECENT_KEY = "seance.recentHosts"; // legacy — migrated into saved hosts

interface SavedHost extends ConnectionOptions {
  name: string;
  host: string;
  port: number;
  username: string | null;
  has_password: boolean;
  group: string | null;
}

export default function App() {
  const [sessions, setSessions] = useState<Session[]>([]);
  const [activeId, setActiveId] = useState<number | null>(null);
  const [adding, setAdding] = useState(false);
  const [connecting, setConnecting] = useState(false);

  const [host, setHost] = useState("");
  const [protocol, setProtocol] = useState<Protocol>("vnc");
  const [rdpAuth, setRdpAuth] = useState<RdpAuth>("password");
  const [smartcardConsent, setSmartcardConsent] = useState(false);
  const [smartcardSupported, setSmartcardSupported] = useState(false);
  const smartcardMode = protocol === "rdp" && rdpAuth === "smartcard";
  useEffect(() => { invoke<{smartcard: boolean}>("rdp_capabilities")
    .then(c => setSmartcardSupported(c?.smartcard === true)).catch(() => {}); }, []);
  const [desktopSize, setDesktopSize] = useState("3840x2160");
  const [trust, setTrust] = useState<TrustRequest | null>(null);
  const [resetTrust, setResetTrust] = useState(false);
  const [port, setPort] = useState("5900");
  useEffect(() => { setSmartcardConsent(false); }, [host, port, protocol, rdpAuth]);
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [remember, setRemember] = useState(false);
  const [group, setGroup] = useState("");
  const [error, setError] = useState("");
  const [quip, setQuip] = useState(randomQuip());
  const [pasteOpen, setPasteOpen] = useState(false);
  const [pasteText, setPasteText] = useState("");
  const [toast, setToast] = useState("");
  const [savedHosts, setSavedHosts] = useState<SavedHost[]>([]);
  const [savedOpen, setSavedOpen] = useState(
    () => localStorage.getItem("seance.savedOpen") !== "false",
  );
  const [groupsOpen, setGroupsOpen] = useState<Record<string, boolean>>(() =>
    JSON.parse(localStorage.getItem("seance.groupsOpen") ?? "{}"),
  );
  const [editing, setEditing] = useState<SavedHost | null>(null);
  const [editName, setEditName] = useState("");
  const [editGroup, setEditGroup] = useState("");
  const [dropped, setDropped] = useState<DroppedSession | null>(null);
  // tabs shared with the Agent Bridge, owned by the backend
  const [share, setShare] = useState<ShareState>({ shared: [], acks: [], ack_minutes: 15 });

  useEffect(() => {
    const pending = [
      listen<TrustRequest>("rdp-trust-request", e => setTrust(e.payload)),
      listen<string>("rdp-trust-dismissed", e => setTrust(t => t?.id === e.payload ? null : t)),
    ];
    return () => pending.forEach(p => p.then(unlisten => unlisten()));
  }, []);

  const answerTrust = async (approved: boolean) => {
    if (!trust) return;
    const id = trust.id;
    setTrust(null);
    await invoke("rdp_trust_respond", { id, approved }).catch(e => setError(String(e)));
  };

  const toggleSaved = useCallback(() => {
    setSavedOpen((o) => {
      localStorage.setItem("seance.savedOpen", String(!o));
      return !o;
    });
  }, []);

  const toggleGroup = useCallback((name: string) => {
    setGroupsOpen((m) => {
      const next = { ...m, [name]: !(m[name] ?? true) };
      localStorage.setItem("seance.groupsOpen", JSON.stringify(next));
      return next;
    });
  }, []);

  const groupNames = [
    ...new Set(savedHosts.map((s) => s.group).filter((g): g is string => !!g)),
  ].sort();

  // load saved hosts; fold any pre-connection-manager recents into them once
  useEffect(() => {
    (async () => {
      let hosts = await invoke<SavedHost[]>("hosts_list").catch(() => []);
      const legacy: string[] = JSON.parse(localStorage.getItem(RECENT_KEY) ?? "[]");
      for (const r of legacy) {
        const [h, p] = r.includes(":") ? r.split(":") : [r, "5900"];
        if (!hosts.some((x) => x.host === h && x.port === Number(p))) {
          hosts = await invoke<SavedHost[]>("hosts_save", {
            entry: {
              name: h,
              host: h,
              port: Number(p),
              username: null,
              has_password: false,
              protocol: "vnc",
              group: null,
            },
            password: null,
          }).catch(() => hosts);
        }
      }
      localStorage.removeItem(RECENT_KEY);
      setSavedHosts(hosts);
    })();
  }, []);

  const canvasRefs = useRef<Map<number, HTMLCanvasElement>>(new Map());
  const activeIdRef = useRef<number | null>(null);
  activeIdRef.current = activeId;
  const pasteOpenRef = useRef(pasteOpen);
  pasteOpenRef.current = pasteOpen;

  const activeSession = sessions.find((s) => s.id === activeId) ?? null;
  const showForm = connecting || adding || sessions.length === 0;

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    window.setTimeout(() => setToast(""), 2500);
  }, []);

  const onResize = useCallback((id: number, w: number, h: number) => {
    setSessions((ss) => ss.map((s) => (s.id === id ? { ...s, width: w, height: h } : s)));
  }, []);
  const onResizeRef = useRef(onResize);
  onResizeRef.current = onResize;

  // rotate quips while connecting
  useEffect(() => {
    if (!connecting) return;
    const t = setInterval(() => setQuip((q) => randomQuip(q)), 2200);
    return () => clearInterval(t);
  }, [connecting]);

  // binary framebuffer channel: route each op to its session's canvas, painted
  // once per animation frame
  useEffect(() => {
    let ws: WebSocket | null = null;
    let raf = 0;
    let queue: { data: ArrayBuffer; received: number }[] = [];
    const samples = new Map<number, PaintSample>();
    let sampleStart = performance.now();
    let queuedBytes = 0;
    let retry = 0;
    let disposed = false;

    const paint = () => {
      raf = 0;
      const ops = queue;
      queue = [];
      queuedBytes = 0;
      for (const { data: buf, received } of ops) {
        const id = new DataView(buf).getUint32(1, true);
        const canvas = canvasRefs.current.get(id);
        const ctx = canvas?.getContext("2d");
        if (canvas && ctx) {
          const start = performance.now();
          try { applyOp(canvas, ctx, buf, id, onResizeRef.current); }
          catch { queue = []; queuedBytes = 0; ws?.close(); break; }
          if (new DataView(buf).getUint8(0) === OP_ATOMIC_RECTS) {
            const sample = samples.get(id) ?? { id, periodMs: 0, updates: 0, paintMs: 0, maxQueueMs: 0 };
            sample.updates++;
            sample.paintMs += performance.now() - start;
            sample.maxQueueMs = Math.max(sample.maxQueueMs, start - received);
            samples.set(id, sample);
          }
        }
      }
    };

    const open = () => invoke<string>("frame_endpoint").then((url) => {
      if (disposed) return;
      ws = new WebSocket(url);
      ws.binaryType = "arraybuffer";
      ws.onopen = () => {
        const sessionId = activeIdRef.current;
        if (sessionId != null) {
          invoke("request_update", { sessionId, incremental: false }).catch(() => {});
        }
      };
      ws.onmessage = (e) => {
        const data = e.data as ArrayBuffer;
        if (data.byteLength < 5 || queuedBytes + data.byteLength > 64 * 1024 * 1024) {
          queue = []; queuedBytes = 0; ws?.close(); return;
        }
        queuedBytes += data.byteLength;
        queue.push({ data, received: performance.now() });
        if (!raf) raf = requestAnimationFrame(paint);
      };
      ws.onclose = () => {
        queue = []; queuedBytes = 0;
        if (!disposed) retry = window.setTimeout(open, 500);
      };
    }).catch(() => { if (!disposed) retry = window.setTimeout(open, 1000); });
    open();
    const metricsTimer = window.setInterval(() => {
      const now = performance.now();
      for (const sample of samples.values()) {
        sample.periodMs = now - sampleStart;
        window.dispatchEvent(new CustomEvent("seance-paint-stats", { detail: { ...sample } }));
        sample.updates = 0; sample.paintMs = 0; sample.maxQueueMs = 0;
        if (!canvasRefs.current.has(sample.id)) samples.delete(sample.id);
      }
      sampleStart = now;
    }, 1000);

    return () => {
      disposed = true;
      if (raf) cancelAnimationFrame(raf);
      clearTimeout(retry);
      clearInterval(metricsTimer);
      ws?.close();
    };
  }, []);

  // lifecycle events
  useEffect(() => {
    const subs: Promise<UnlistenFn>[] = [
      listen<{ id: number; reason: string }>("rfb-disconnected", (e) => {
        const { id, reason } = e.payload;
        invoke("disconnect", { id }).catch(() => {});
        canvasRefs.current.delete(id);
        setSessions((ss) => {
          const gone = ss.find((s) => s.id === id);
          if (gone) {
            setDropped({
              host: gone.host,
              port: gone.port,
              username: gone.username,
              name: gone.name,
              reason,
              protocol: gone.protocol, width: gone.width, height: gone.height,
              rdp_auth: gone.rdp_auth,
            });
          }
          const next = ss.filter((s) => s.id !== id);
          setActiveId((cur) => {
            if (cur !== id) return cur;
            const fallback = next[next.length - 1]?.id ?? null;
            if (fallback != null) invoke("set_active", { id: fallback }).catch(() => {});
            return fallback;
          });
          return next;
        });
      }),
      listen("rfb-cut-text", () => {
        showToast("Remote clipboard copied");
      }),
      listen<ShareState>("agent-share-changed", (e) => setShare(e.payload)),
      // an approved open_saved_host: add the tab without taking focus (the
      // promote effect below focuses it only if nothing else is open)
      listen<{
        id: number;
        info: ServerInfo;
        host: string;
        port: number;
        username: string | null;
        protocol: Protocol;
        rdp_auth?: RdpAuth;
      }>("agent-session-opened", (e) => {
        const o = e.payload;
        setSessions((ss) =>
          ss.some((s) => s.id === o.id)
            ? ss
            : [
                ...ss,
                {
                  protocol: o.protocol,
                  rdp_auth: o.rdp_auth,
                  id: o.id,
                  host: o.host,
                  port: o.port,
                  username: o.username,
                  name: o.info.name,
                  width: o.info.width,
                  height: o.info.height,
                  security: o.info.security,
                  encrypted: o.info.encrypted,
                },
              ],
        );
        showToast(`An agent opened ${o.info.name || o.host} in a background tab`);
      }),
    ];
    invoke<ShareState>("agent_share_state")
      .then((st) => st && setShare(st))
      .catch(() => {});
    return () => subs.forEach((s) => s.then((f) => f()));
  }, [showToast]);

  const doConnect = useCallback(
    async (
      h: string,
      p: string,
      user: string,
      pw: string,
      savePassword: boolean,
      grp?: string,
      options: ConnectionOptions = { protocol: "vnc" },
      cardConsent = false,
    ) => {
      setError("");
      setQuip(randomQuip());
      setConnecting(true);
      try {
        const res = await invoke<{ id: number; info: ServerInfo }>("connect", {
          ...options,
          rdpAuth: options.rdp_auth ?? "password",
          smartcardConsent: cardConsent,
          host: h,
          port: Number(p),
          username: user || null,
          password: options.rdp_auth === "smartcard" ? null : pw || null,
        });
        const s: Session = {
          ...options,
          id: res.id,
          host: h,
          port: Number(p),
          username: user || null,
          name: res.info.name,
          width: res.info.width,
          height: res.info.height,
          security: res.info.security,
          encrypted: res.info.encrypted,
        };
        setSessions((ss) => [...ss, s]);
        setActiveId(res.id);
        setAdding(false);
        setConnecting(false);
        setPassword("");
        setDropped(null);
        // a successful connect is worth remembering: upsert the saved host
        // (password only when asked — it goes to the OS credential store)
        invoke<SavedHost[]>("hosts_save", {
          entry: {
            ...options,
            name: res.info.name || h,
            host: h,
            port: Number(p),
            username: user || null,
            has_password: false,
            // empty means "leave as-is" — an existing entry keeps its folder
            group: grp?.trim() || null,
          },
          password: savePassword && pw ? pw : null,
        })
          .then(setSavedHosts)
          .catch(() => {});
      } catch (err) {
        setConnecting(false);
        setError(String(err));
        showToast(String(err)); // visible even when the lobby form isn't
      }
    },
    [showToast],
  );

  const connectSaved = useCallback(
    async (s: SavedHost) => {
      setHost(s.host);
      setProtocol(s.protocol);
      setRdpAuth(s.rdp_auth ?? "password");
      setSmartcardConsent(false);
      if (s.width && s.height) setDesktopSize(`${s.width}x${s.height}`);
      setPort(String(s.port));
      setUsername(s.username ?? "");
      if (s.protocol === "rdp" && s.rdp_auth === "smartcard") {
        setPassword(""); setAdding(true); setError("");
        return;
      }
      if (s.protocol === "rdp" && !s.has_password) {
        setPassword("");
        setAdding(true);
        setError("Enter the account password to connect to this RDP host.");
        return;
      }
      if (s.has_password) {
        setError("");
        setQuip(randomQuip());
        setConnecting(true);
        try {
          const res = await invoke<{ id: number; info: ServerInfo }>("connect_stored", {
            protocol: s.protocol, width: s.width, height: s.height,
            host: s.host,
            port: s.port,
            username: s.username,
          });
          const session: Session = {
            protocol: s.protocol,
            id: res.id,
            host: s.host,
            port: s.port,
            username: s.username,
            name: res.info.name,
            width: res.info.width,
            height: res.info.height,
            security: res.info.security,
            encrypted: res.info.encrypted,
          };
          setSessions((ss) => [...ss, session]);
          setActiveId(res.id);
          setAdding(false);
          setConnecting(false);
          setPassword("");
          setDropped(null);
        } catch (err) {
          setConnecting(false);
          setError(String(err));
          showToast(String(err));
        }
        return;
      }
      const pw = password;
      setPassword("");
      doConnect(s.host, String(s.port), s.username ?? "", pw, false, undefined, s);
    },
    [password, doConnect, showToast],
  );

  const deleteSaved = useCallback((s: SavedHost) => {
    invoke<SavedHost[]>("hosts_delete", { host: s.host, port: s.port, protocol: s.protocol })
      .then(setSavedHosts)
      .catch(() => {});
  }, []);

  const chipFor = (s: SavedHost) => (
    <button
      key={`${s.protocol}:${s.host}:${s.port}`}
      type="button"
      className="chip"
      title={`${s.host}:${s.port}${s.username ? ` as ${s.username}` : ""}${
        s.has_password ? " (password saved)" : ""
      }`}
      onClick={() => connectSaved(s)}
    >
      {s.protocol.toUpperCase()} · {s.name || s.host}
      {s.has_password && <span className="chip-key">🔑</span>}
      <span
        className="chip-edit"
        title="Rename or move to a group"
        onClick={(e) => {
          e.stopPropagation();
          openEdit(s);
        }}
      >
        ✎
      </span>
      <span
        className="chip-x"
        title="Forget this host"
        onClick={(e) => {
          e.stopPropagation();
          deleteSaved(s);
        }}
      >
        ×
      </span>
    </button>
  );

  const openEdit = useCallback((s: SavedHost) => {
    setEditing(s);
    setEditName(s.name);
    setEditGroup(s.group ?? "");
  }, []);

  const saveEdit = useCallback(() => {
    if (!editing) return;
    invoke<SavedHost[]>("hosts_update_meta", {
      host: editing.host,
      protocol: editing.protocol,
      port: editing.port,
      name: editName,
      group: editGroup,
    })
      .then(setSavedHosts)
      .catch(() => {});
    setEditing(null);
  }, [editing, editName, editGroup]);

  /// One-click reconnect to the session that just dropped, reusing the saved
  /// password when there is one.
  const reconnect = useCallback(async () => {
    if (!dropped) return;
    const d = dropped;
    setDropped(null);
    if (d.rdp_auth === "smartcard") {
      setHost(d.host); setPort(String(d.port)); setProtocol("rdp");
      setUsername(d.username ?? ""); setRdpAuth("smartcard");
      setSmartcardConsent(false); setPassword(""); setAdding(true);
      return;
    }
    setError("");
    setQuip(randomQuip());
    setConnecting(true);
    try {
      const res = await invoke<{ id: number; info: ServerInfo }>("connect_stored", {
        protocol: d.protocol, width: d.width, height: d.height,
        host: d.host,
        port: d.port,
        username: d.username,
      });
      const session: Session = {
        protocol: d.protocol,
        id: res.id,
        host: d.host,
        port: d.port,
        username: d.username,
        name: res.info.name,
        width: res.info.width,
        height: res.info.height,
        security: res.info.security,
        encrypted: res.info.encrypted,
      };
      setSessions((ss) => [...ss, session]);
      setActiveId(res.id);
      setAdding(false);
      setConnecting(false);
    } catch (err) {
      setConnecting(false);
      setError(String(err));
      showToast(String(err));
    }
  }, [dropped, showToast]);

  // once a session's canvas mounts, size it and request a full repaint
  useEffect(() => {
    for (const s of sessions) {
      const canvas = canvasRefs.current.get(s.id);
      if (canvas && (canvas.width !== s.width || canvas.height !== s.height)) {
        canvas.width = s.width;
        canvas.height = s.height;
      }
    }
    if (activeId != null) {
      invoke("request_update", { sessionId: activeId, incremental: false }).catch(() => {});
    }
  }, [sessions, activeId]);

  const selectTab = useCallback((id: number) => {
    setActiveId(id);
    setAdding(false); // clicking a tab also leaves the "new connection" form
    invoke("set_active", { id }).catch(() => {});
  }, []);

  const closeTab = useCallback(async (id: number) => {
    await invoke("disconnect", { id }).catch(() => {});
    canvasRefs.current.delete(id);
    setSessions((ss) => ss.filter((s) => s.id !== id));
    setActiveId((cur) => {
      if (cur !== id) return cur;
      return null; // set_active for the promoted tab is handled by the effect below
    });
  }, []);

  // when the active tab closes, promote the last remaining one
  useEffect(() => {
    if (activeId == null && sessions.length > 0) {
      const next = sessions[sessions.length - 1].id;
      setActiveId(next);
      invoke("set_active", { id: next }).catch(() => {});
    }
  }, [activeId, sessions]);

  const typeClipboard = useCallback(async () => {
    const id = activeIdRef.current;
    if (id == null) return;
    try {
      const count = await invoke<number>("type_clipboard", { sessionId: id });
      if (!count) {
        showToast("Clipboard is empty");
        return;
      }
      showToast(`Typed ${count} characters`);
    } catch {
      setPasteText("");
      setPasteOpen(true);
    }
  }, [showToast]);

  const sendCtrlAltDel = useCallback(async () => {
    const id = activeIdRef.current;
    if (id == null) return;
    const seq: [number, boolean][] = [
      [0xffe3, true],
      [0xffe9, true],
      [0xffff, true],
      [0xffff, false],
      [0xffe9, false],
      [0xffe3, false],
    ];
    for (const [keysym, down] of seq) {
      await invoke("send_key", { sessionId: id, keysym, down }).catch(() => {});
    }
  }, []);

  // keyboard forwarding to the active session
  useEffect(() => {
    if (activeId == null || showForm) return;
    const down = (e: KeyboardEvent) => {
      if (pasteOpenRef.current) return;
      if (e.ctrlKey && e.shiftKey && e.key.toLowerCase() === "v") {
        e.preventDefault();
        typeClipboard();
        return;
      }
      const ks = eventToKeysym(e);
      if (ks !== null) {
        e.preventDefault();
        invoke("send_key", { sessionId: activeId, keysym: ks, code: e.code, down: true }).catch(() => {});
      }
    };
    const up = (e: KeyboardEvent) => {
      if (pasteOpenRef.current) return;
      const ks = eventToKeysym(e);
      if (ks !== null) {
        e.preventDefault();
        invoke("send_key", { sessionId: activeId, keysym: ks, code: e.code, down: false }).catch(() => {});
      }
    };
    window.addEventListener("keydown", down);
    window.addEventListener("keyup", up);
    const release = () => { invoke("release_input", { sessionId: activeId }).catch(() => {}); };
    window.addEventListener("blur", release);
    return () => {
      window.removeEventListener("keydown", down);
      window.removeEventListener("keyup", up);
      window.removeEventListener("blur", release);
      release();
    };
  }, [activeId, showForm, typeClipboard]);

  const sendPointer = (e: React.MouseEvent<HTMLCanvasElement>, id: number) => {
    const { x, y } = pointerFromEvent(e.currentTarget, e.clientX, e.clientY);
    invoke("send_pointer", { sessionId: id, x, y, buttons: toRfbButtons(e.buttons) }).catch(
      () => {},
    );
  };

  const onWheel = (e: React.WheelEvent<HTMLCanvasElement>, id: number) => {
    const { x, y } = pointerFromEvent(e.currentTarget, e.clientX, e.clientY);
    const base = toRfbButtons(e.buttons);
    const wheelBit = e.deltaY < 0 ? 8 : 16;
    invoke("send_pointer", { sessionId: id, x, y, buttons: base | wheelBit }).catch(() => {});
    invoke("send_pointer", { sessionId: id, x, y, buttons: base }).catch(() => {});
  };

  const cancelAdd = () => {
    setAdding(false);
    setError("");
  };

  return (
    <div className="app">
      <header className="topbar">
        <span className="wordmark">Seance</span>
        <div className="tabs">
          {sessions.map((s) => (
            <div
              key={s.id}
              className={`tab ${s.id === activeId && !showForm ? "tab-active" : ""}`}
              onClick={() => selectTab(s.id)}
              title={`${s.host} — ${s.name}`}
            >
              <span className="tab-label">{s.name || s.host}</span>
              {share.shared.includes(s.id) && (
                <span className="tab-agent" title="Shared with agents">
                  agent
                </span>
              )}
              <button
                className="tab-close"
                onClick={(e) => {
                  e.stopPropagation();
                  closeTab(s.id);
                }}
                title="Close tab"
              >
                ×
              </button>
            </div>
          ))}
          {sessions.length > 0 && (
            <button
              className={`tab-add ${adding ? "tab-active" : ""}`}
              onClick={() => {
                setAdding(true);
                setError("");
              }}
              title="New connection"
            >
              +
            </button>
          )}
        </div>
        <div className="toolbar-right">
          {activeSession && !showForm && (
            <>
            {activeSession.protocol === "rdp" && <RdpPerformance sessionId={activeSession.id} />}
            {activeSession.protocol === "rdp" && <RdpAudio key={activeSession.id} sessionId={activeSession.id} />}
            <SecurityBadge session={activeSession} />
            <button className="btn" onClick={typeClipboard} title="Ctrl+Shift+V">
              Paste as keystrokes
            </button>
            <button
              className="btn"
              onClick={() => {
                setPasteText("");
                setPasteOpen(true);
              }}
              title="Type arbitrary text without touching the clipboard"
            >
              Type text...
            </button>
            <button className="btn" onClick={sendCtrlAltDel}>
              Ctrl+Alt+Del
            </button>
            </>
          )}
          {/* always mounted: it owns the consent prompts, which must show on
              the connect screen too or agent calls time out unseen */}
          <AgentPanel sessions={sessions} activeId={activeId} share={share} />
          {activeSession && !showForm && (
            <button className="btn btn-danger" onClick={() => closeTab(activeSession.id)}>
              Disconnect
            </button>
          )}
        </div>
      </header>

      <main className="viewport" onContextMenu={(e) => e.preventDefault()}>
        {sessions.map((s) => (
          <canvas
            key={s.id}
            ref={(el) => {
              if (el) canvasRefs.current.set(s.id, el);
              else canvasRefs.current.delete(s.id);
            }}
            className="framebuffer"
            style={{ display: s.id === activeId && !showForm ? "block" : "none" }}
            tabIndex={0}
            onMouseMove={(e) => sendPointer(e, s.id)}
            onMouseDown={(e) => sendPointer(e, s.id)}
            onMouseUp={(e) => sendPointer(e, s.id)}
            onWheel={(e) => onWheel(e, s.id)}
          />
        ))}
        {showForm && (
          <div className="lobby">
            <div className="connect-card">
              <h1 className="wordmark-large">Seance</h1>
              {connecting ? (
                <div className="connecting">
                  <div className="pulse" />
                  <p className="quip">{quip}</p>
                </div>
              ) : (
                <form
                  onSubmit={(e) => {
                    e.preventDefault();
                    if (host) {
                      const pw = password;
                      setPassword("");
                      const [width, height] = desktopSize.split("x").map(Number);
                      doConnect(host.trim(), port, username, smartcardMode ? "" : pw,
                        !smartcardMode && remember, group, { protocol, width, height,
                          rdp_auth: protocol === "rdp" ? rdpAuth : "password" }, smartcardMode && smartcardConsent);
                      setSmartcardConsent(false);
                    }
                  }}
                >
                  <label>
                    Protocol
                    <select aria-label="Protocol" value={protocol} onChange={e => {
                      const next = e.target.value as Protocol;
                      setProtocol(next);
                      setPort(next === "rdp" ? "3389" : "5900");
                    }}>
                      <option value="vnc">VNC / Apple Screen Sharing</option>
                      <option value="rdp">RDP (TLS + NLA)</option>
                    </select>
                  </label>
                  {protocol === "rdp" && <label>
                    Authentication
                    <select aria-label="Authentication" value={rdpAuth} onChange={e => {
                      setRdpAuth(e.target.value as RdpAuth); setPassword("");
                    }}>
                      <option value="password">Account password</option>
                      <option value="smartcard" disabled={!smartcardSupported}>Smartcard (experimental)</option>
                    </select>
                  </label>}
                  {protocol === "rdp" && <label>
                    Desktop resolution
                    <select aria-label="Desktop resolution" value={desktopSize} onChange={e => setDesktopSize(e.target.value)}>
                      <option value="1920x1080">1920 x 1080</option>
                      <option value="2560x1440">2560 x 1440</option>
                      <option value="3840x2160">3840 x 2160 (4K, 16:9)</option>
                      <option value="3840x2400">3840 x 2400 (16:10)</option>
                    </select>
                  </label>}
                  <label>
                    Host
                    <input
                      autoFocus
                      value={host}
                      onChange={(e) => setHost(e.target.value)}
                      placeholder="lab-vm-01 or 10.0.0.5"
                      spellCheck={false}
                    />
                  </label>
                  <div className="row">
                    <label className="grow">
                      Username
                      <input
                        value={username}
                        onChange={(e) => setUsername(e.target.value)}
                        placeholder={protocol === "rdp" ? "HOST\\username or user@domain" : "macOS hosts only"}
                        required={protocol === "rdp" && !smartcardMode}
                        spellCheck={false}
                        autoComplete="off"
                      />
                    </label>
                    <label className="port">
                      Port
                      <input
                        value={port}
                        type="number"
                        min={1}
                        max={65535}
                        required
                        onChange={(e) => setPort(e.target.value)}
                        inputMode="numeric"
                      />
                    </label>
                  </div>
                  {!smartcardMode && <label>
                    Password
                    <input
                      type="password"
                      value={password}
                      onChange={(e) => setPassword(e.target.value)}
                      placeholder={protocol === "rdp" ? "Account password, not Windows Hello PIN" : "optional"}
                      required={protocol === "rdp"}
                    />
                  </label>}
                  {smartcardMode && <label className="smartcard-consent">
                    <input type="checkbox" required checked={smartcardConsent}
                      onChange={e => setSmartcardConsent(e.target.checked)} />
                    <span>Allow {host || "this host"} to use local smartcards for this session.
                    RDP delegates the PIN over the encrypted connection. The PIN is not saved.</span>
                  </label>}
                  <label>
                    Group
                    <input
                      value={group}
                      onChange={(e) => setGroup(e.target.value)}
                      placeholder="optional — e.g. Lab A"
                      list="known-groups"
                      spellCheck={false}
                    />
                  </label>
                  <datalist id="known-groups">
                    {groupNames.map((g) => (
                      <option key={g} value={g} />
                    ))}
                  </datalist>
                  {!smartcardMode && <label className="remember">
                    <input
                      type="checkbox"
                      checked={remember}
                      onChange={(e) => setRemember(e.target.checked)}
                    />
                    Remember password (stored in the OS credential store)
                  </label>}
                  <button
                    className="btn btn-primary btn-wide"
                    type="submit"
                    disabled={!host}
                  >
                    Connect
                  </button>
                  {sessions.length > 0 && (
                    <button type="button" className="btn btn-wide" onClick={cancelAdd}>
                      Cancel
                    </button>
                  )}
                  {error && <p className="error">{error}</p>}
                  {protocol === "rdp" && <button type="button" className="btn btn-wide" disabled={!host} onClick={() => setResetTrust(true)}>Reset RDP host trust...</button>}
                  {savedHosts.length > 0 && (
                    <div className="saved">
                      <button type="button" className="saved-header" onClick={toggleSaved}>
                        <span className={`saved-chevron ${savedOpen ? "open" : ""}`}>▸</span>
                        Saved ({savedHosts.length})
                      </button>
                      {savedOpen && (
                        <>
                          {savedHosts.some((s) => !s.group) && (
                            <div className="saved-chips">
                              {savedHosts
                                .filter((s) => !s.group)
                                .map((s) => chipFor(s))}
                            </div>
                          )}
                          {groupNames.map((g) => (
                            <div key={g} className="saved-group">
                              <button
                                type="button"
                                className="saved-header saved-group-header"
                                onClick={() => toggleGroup(g)}
                              >
                                <span
                                  className={`saved-chevron ${
                                    (groupsOpen[g] ?? true) ? "open" : ""
                                  }`}
                                >
                                  ▸
                                </span>
                                {g} ({savedHosts.filter((s) => s.group === g).length})
                              </button>
                              {(groupsOpen[g] ?? true) && (
                                <div className="saved-chips">
                                  {savedHosts
                                    .filter((s) => s.group === g)
                                    .map((s) => chipFor(s))}
                                </div>
                              )}
                            </div>
                          ))}
                        </>
                      )}
                    </div>
                  )}
                </form>
              )}
            </div>
          </div>
        )}
      </main>

      {trust && <div className="modal-backdrop">
        <div className="modal trust-modal" role="dialog" aria-modal="true" aria-labelledby="rdp-trust-title">
          <h3 id="rdp-trust-title">Trust this RDP host key?</h3>
          <p>{trust.host}:{trust.port}</p>
          <p className="modal-hint">Compare this SHA-256 public-key fingerprint with the host through a trusted channel. First-use trust cannot identify an impostor by itself. Credentials have not been sent.</p>
          <code className="trust-fingerprint">{trust.fingerprint}</code>
          <p className="modal-hint">Trust is saved in the OS credential store. Certificate renewal with the same key is accepted; a changed key blocks connection. CA and certificate-expiry checks are not used in this mode.</p>
          <div className="modal-actions">
            <button autoFocus className="btn" onClick={() => answerTrust(false)}>Reject</button>
            <button className="btn btn-primary" onClick={() => answerTrust(true)}>Trust and connect</button>
          </div>
        </div>
      </div>}
      {resetTrust && <div className="modal-backdrop">
        <div className="modal" role="dialog" aria-modal="true" aria-labelledby="rdp-reset-title">
          <h3 id="rdp-reset-title">Reset RDP trust for {host}:{port}?</h3>
          <p className="modal-hint">Only reset after independently verifying a host key change. The next connection will require fingerprint confirmation. Saved passwords are not changed.</p>
          <div className="modal-actions">
            <button autoFocus className="btn" onClick={() => setResetTrust(false)}>Cancel</button>
            <button className="btn btn-danger" onClick={async () => {
              setResetTrust(false);
              try { await invoke("rdp_forget_trust", { host: host.trim(), port: Number(port) }); showToast("RDP host trust reset"); }
              catch (e) { setError(String(e)); }
            }}>Reset trust</button>
          </div>
        </div>
      </div>}
      {pasteOpen && (
        <div className="modal-backdrop" onClick={() => setPasteOpen(false)}>
          <div className="modal" onClick={(e) => e.stopPropagation()}>
            <h3>Type text on the remote</h3>
            <p className="modal-hint">
              Sent as individual keystrokes — works on login screens, password
              fields, anywhere.
            </p>
            <textarea
              autoFocus
              value={pasteText}
              onChange={(e) => setPasteText(e.target.value)}
              rows={4}
            />
            <div className="modal-actions">
              <button className="btn" onClick={() => setPasteOpen(false)}>
                Cancel
              </button>
              <button
                className="btn btn-primary"
                onClick={async () => {
                  setPasteOpen(false);
                  const id = activeIdRef.current;
                  if (pasteText && id != null) {
                    await invoke("type_text", { sessionId: id, text: pasteText }).catch(
                      (err) => setError(String(err)),
                    );
                    showToast(`Typed ${pasteText.length} characters`);
                  }
                }}
              >
                Type it
              </button>
            </div>
          </div>
        </div>
      )}
      {editing && (
        <div className="modal-backdrop" onClick={() => setEditing(null)}>
          <div className="modal" onClick={(e) => e.stopPropagation()}>
            <h3>
              Edit {editing.host}:{editing.port}
            </h3>
            <label>
              Name
              <input
                autoFocus
                value={editName}
                onChange={(e) => setEditName(e.target.value)}
                spellCheck={false}
              />
            </label>
            <label>
              Group
              <input
                value={editGroup}
                onChange={(e) => setEditGroup(e.target.value)}
                placeholder="none — top level"
                list="known-groups"
                spellCheck={false}
                onKeyDown={(e) => {
                  if (e.key === "Enter") saveEdit();
                }}
              />
            </label>
            <div className="modal-actions">
              <button className="btn" onClick={() => setEditing(null)}>
                Cancel
              </button>
              <button className="btn btn-primary" onClick={saveEdit}>
                Save
              </button>
            </div>
          </div>
        </div>
      )}
      {dropped && (
        <div className="toast toast-action">
          <span>
            {dropped.name || dropped.host} disconnected — {dropped.reason}
          </span>
          <button className="btn btn-tiny btn-primary" onClick={reconnect}>
            Reconnect
          </button>
          <button className="btn btn-tiny" onClick={() => setDropped(null)}>
            Dismiss
          </button>
        </div>
      )}
      {toast && <div className="toast">{toast}</div>}
    </div>
  );
}
