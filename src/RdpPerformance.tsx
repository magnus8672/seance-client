import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";

interface BackendSample {
  id: number; periodMs: number; networkBytes: number; localBytes: number;
  publications: number; decodeMs: number; prepareMs: number; enqueueMs: number;
  backend?: string; codec?: number;
}
export interface PaintSample { id: number; periodMs: number; updates: number; paintMs: number; maxQueueMs: number }
interface NativeSample { id: number; periodMs: number; decodeMs: number; graphicsStatus?: number; codec?: number }
interface NativeHealth {
  id: number; pollAgeMs: number;
  counters: { polls: number; inputSent: number; inputFailed: number; surfaceCommands: number;
    framesCompleted: number; snapshots: number; gfxStage: number; lastError: number; graphicsStatus: number; codec: number;
    gfxAcksSent: number; gfxAckFrame: number; gfxAckDecoded: number; gfxCapsVersion: number;
    audio?: { formats: number; compatible: number; packets: number; receivedBytes: number;
      writtenBytes: number; completedBuffers: number; mutedDrops: number; queueDrops: number;
      invalidDrops: number; error: number; bits: number; muted: number; volume: number; status: number; sampleRate: number } };
}

function codecName(codec: number | undefined, status: number | undefined) {
  if (status !== undefined && !(status & 16)) return status & 4 ? "GFX open; no surface command yet" : "no GFX surface command observed";
  if (codec === 0) return status !== undefined ? "GFX uncompressed" : "unclassified (legacy or uncompressed GFX)";
  return ({ 3: "RemoteFX", 8: "ClearCodec", 9: "Progressive", 10: "Planar", 11: "AVC420", 12: "Alpha", 13: "Progressive v2", 14: "AVC444", 15: "AVC444v2" } as Record<number, string>)[codec ?? -1] ?? `unknown (${codec ?? "none"})`;
}

export default function RdpPerformance({ sessionId }: { sessionId: number }) {
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLElement>(null);
  const escapeConsumed = useRef(false);
  const panelId = `rdp-performance-${sessionId}`;
  const [backend, setBackend] = useState<BackendSample | null>(null);
  const [paint, setPaint] = useState<PaintSample | null>(null);
  const [nativeDecode, setNativeDecode] = useState<NativeSample | null>(null);
  const [lastBusy, setLastBusy] = useState<BackendSample | null>(null);
  const [health, setHealth] = useState<NativeHealth | null>(null);
  useEffect(() => {
    let disposed = false;
    setOpen(false);
    setBackend(null); setPaint(null); setNativeDecode(null); setLastBusy(null); setHealth(null);
    const sub = listen<BackendSample>("rdp-performance", ({ payload }) => {
      if (!disposed && payload.id === sessionId) {
        setBackend(payload);
        if (payload.publications > 0) setLastBusy(payload);
      }
    });
    const decodeSub = listen<NativeSample>("rdp-native-decode", ({ payload }) => {
      if (!disposed && payload.id === sessionId) setNativeDecode(payload);
    });
    const healthSub = listen<NativeHealth>("rdp-native-health", ({ payload }) => {
      if (!disposed && payload.id === sessionId) setHealth(payload);
    });
    const onPaint = (event: Event) => {
      const sample = (event as CustomEvent<PaintSample>).detail;
      if (sample.id === sessionId) setPaint(sample);
    };
    window.addEventListener("seance-paint-stats", onPaint);
    return () => { disposed = true; sub.then(fn => fn()); decodeSub.then(fn => fn()); healthSub.then(fn => fn()); window.removeEventListener("seance-paint-stats", onPaint); };
  }, [sessionId]);
  useEffect(() => {
    if (open) {
      panel.current?.focus({ preventScroll: true });
      // Focus moves into local controls, so held remote keys must not get stuck
      // when their eventual key-up is correctly kept local.
      invoke("release_input", { sessionId }).catch(() => {});
    }
    // Capture Escape before the session's window-level keyboard forwarding.
    // Keep its key-up local even after the panel has closed on key-down.
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      if (event.type === "keydown" && (open || escapeConsumed.current)) {
        escapeConsumed.current = true;
        event.preventDefault(); event.stopImmediatePropagation();
        setOpen(false);
        trigger.current?.focus({ preventScroll: true });
      } else if (event.type === "keyup" && escapeConsumed.current) {
        escapeConsumed.current = false;
        event.preventDefault(); event.stopImmediatePropagation();
      }
    };
    window.addEventListener("keydown", escape, true);
    window.addEventListener("keyup", escape, true);
    return () => {
      window.removeEventListener("keydown", escape, true);
      window.removeEventListener("keyup", escape, true);
    };
  }, [open, sessionId]);
  const graphicsStatus = health?.counters.graphicsStatus ?? nativeDecode?.graphicsStatus;
  const lastCodec = health?.counters.codec ?? nativeDecode?.codec ?? backend?.codec;
  const rate = (n: number) => backend ? n * 1000 / backend.periodMs : 0;
  const details = backend ? [
    backend.backend ? `${backend.backend}; codec ${codecName(lastCodec, graphicsStatus)}` : "RDP bitmap path (not source video FPS)",
    ...(backend.backend && graphicsStatus !== undefined ? [
      `Graphics setup: addins ${graphicsStatus & 1 ? "registered" : "missing"}; DVC ${graphicsStatus & 2 ? "opened" : "not opened"}`,
      `GFX: ${graphicsStatus & 4 ? "opened" : "not opened"}; capabilities ${graphicsStatus & 8 ? "confirmed" : "not confirmed"}`,
      `H.264 command observed: ${graphicsStatus & 32 ? "yes" : "no"}`,
      `Activation focus synchronized: ${graphicsStatus & 64 ? "yes" : "not yet"}`,
    ] : []),
    ...(health ? [
      `Worker: ${health.counters.polls} polls; ${(health.pollAgeMs / 1000).toFixed(1)} s since observed progress`,
      `Input submissions: ${health.counters.inputSent} accepted by FreeRDP; ${health.counters.inputFailed} failed`,
      `GFX totals: ${health.counters.surfaceCommands} commands; ${health.counters.framesCompleted} completed frames; ${health.counters.snapshots} snapshots`,
      `GFX ACKs submitted: ${health.counters.gfxAcksSent}; last frame ${health.counters.gfxAckFrame}; decoded total ${health.counters.gfxAckDecoded}`,
      `GFX capability version: 0x${health.counters.gfxCapsVersion.toString(16)}; network profile: LAN (no autodetect)`,
      `Graphics stage: ${["idle", "decode", "compose", "snapshot", "end frame"][health.counters.gfxStage] ?? "unknown"}; last error: 0x${health.counters.lastError.toString(16).padStart(8, "0")}`,
      ...(health.counters.audio ? [
        `Audio: ${["awaiting samples", "output open", "output unavailable"][health.counters.audio.status] ?? "unknown"}; formats ${health.counters.audio.compatible}/${health.counters.audio.formats} compatible; PCM ${health.counters.audio.bits}-bit / ${health.counters.audio.sampleRate} Hz`,
        `Audio received: ${health.counters.audio.packets} packets / ${(health.counters.audio.receivedBytes / 1e6).toFixed(2)} MB; written to Windows: ${(health.counters.audio.writtenBytes / 1e6).toFixed(2)} MB`,
        `Audio buffers reclaimed: ${health.counters.audio.completedBuffers}; dropped: ${health.counters.audio.mutedDrops} muted / ${health.counters.audio.queueDrops} full / ${health.counters.audio.invalidDrops} size or format`,
        `Audio effective mute: ${health.counters.audio.muted ? "yes" : "no"}; remote volume: 0x${health.counters.audio.volume.toString(16).padStart(8, "0")}; WinMM error: ${health.counters.audio.error}`,
      ] : []),
    ] : []),
    `Published: ${rate(backend.publications).toFixed(1)} updates/s`,
    ...(backend.backend ? [] : [`RDP payload: ${(rate(backend.networkBytes) / 1e6).toFixed(1)} MB/s`]),
    `Local pixels: ${(rate(backend.localBytes) / 1e6).toFixed(1)} MB/s`,
    ...(backend.backend ? (nativeDecode ? [`Protocol poll (excludes async GFX): ${(nativeDecode.decodeMs * 1000 / nativeDecode.periodMs).toFixed(1)} ms/s`] : []) : [
      `Validate + decode: ${rate(backend.decodeMs).toFixed(1)} ms/s`,
      `Snapshot preparation: ${rate(backend.prepareMs).toFixed(1)} ms/s`]),
    `Pack + enqueue wait: ${rate(backend.enqueueMs).toFixed(1)} ms/s`,
    ...(paint ? [`Canvas paint: ${(paint.paintMs * 1000 / paint.periodMs).toFixed(1)} ms/s`,
      `Max browser queue wait: ${paint.maxQueueMs.toFixed(1)} ms`] : []),
    ...(lastBusy && backend.publications === 0 ? [
      `Last non-idle publication sample: ${(lastBusy.publications * 1000 / lastBusy.periodMs).toFixed(1)} updates/s; ${(lastBusy.localBytes * 1000 / lastBusy.periodMs / 1e6).toFixed(1)} MB/s`,
      `Last non-idle pack + enqueue: ${(lastBusy.enqueueMs * 1000 / lastBusy.periodMs).toFixed(1)} ms/s`,
    ] : []),
  ].join("\n") : "Waiting for RDP performance sample";
  return <div className="rdp-performance-control"
    onKeyDown={event => event.stopPropagation()} onKeyUp={event => event.stopPropagation()}>
    <button ref={trigger} type="button" className="posture rdp-performance"
      aria-label="RDP performance statistics" aria-expanded={open} aria-controls={panelId}
      aria-haspopup="dialog" onClick={() => setOpen(value => !value)}>
      {backend ? `${rate(backend.publications).toFixed(0)} updates/s` : "RDP metrics"}
    </button>
    {open && <section ref={panel} id={panelId} className="rdp-performance-panel"
      role="dialog" aria-label="RDP performance statistics" tabIndex={-1}>
      <header className="rdp-performance-heading">
        <h2>RDP Performance</h2>
        <button type="button" className="rdp-performance-close" aria-label="Close performance statistics"
          title="Close performance statistics" onClick={() => {
            setOpen(false); trigger.current?.focus({ preventScroll: true });
          }}>&times;</button>
      </header>
      <div className="rdp-performance-details">{details}</div>
    </section>}
  </div>;
}
