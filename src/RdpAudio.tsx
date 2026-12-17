import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

interface AudioState { supported: boolean; muted: boolean; status: number }

export default function RdpAudio({ sessionId }: { sessionId: number }) {
  const [state, setState] = useState<AudioState | null>(null);
  const [error, setError] = useState("");
  const [pending, setPending] = useState(false);
  const generation = useRef(0);
  const changing = useRef(false);
  const revision = useRef(0);
  useEffect(() => {
    const current = ++generation.current;
    let disposed = false;
    let timer: ReturnType<typeof setTimeout>;
    setState(null); setError(""); setPending(false); changing.current = false;
    const refresh = async () => {
      try {
        if (!changing.current) {
          const version = revision.current;
          const next = await invoke<AudioState>("rdp_audio_state", { sessionId });
          if (!disposed && !changing.current && revision.current === version) { setState(next); setError(""); }
        }
      } catch { if (!disposed) setError("Audio status unavailable"); }
      if (!disposed) timer = setTimeout(refresh, 1000);
    };
    void refresh();
    return () => { disposed = true; clearTimeout(timer); if (generation.current === current) generation.current++; };
  }, [sessionId]);
  const change = async (muted: boolean) => {
    const current = generation.current;
    revision.current++;
    changing.current = true; setPending(true);
    try {
      const next = await invoke<AudioState>("rdp_set_audio_muted", { sessionId, muted });
      if (generation.current === current) { setState(next); setError(""); }
    } catch { if (generation.current === current) setError("Could not change audio mute"); }
    finally { if (generation.current === current) { changing.current = false; setPending(false); } }
  };
  if (state && !state.supported) return null;
  const status = error || (state?.status === 2 ? "Audio output unavailable" : state?.status === 0 ? "Awaiting remote audio" : "Remote audio playback");
  return <label className="rdp-audio" title={status}
    onKeyDown={e => e.stopPropagation()} onKeyUp={e => e.stopPropagation()}
    onFocus={() => { invoke("release_input", { sessionId }).catch(() => {}); }}>
    <input type="checkbox" checked={state?.muted ?? false} disabled={!state || pending}
      onChange={e => { void change(e.target.checked); }} />
    Mute audio
    {(error || state?.status === 2) && <span role="status">{status}</span>}
  </label>;
}
