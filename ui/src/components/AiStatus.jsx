import { useCallback, useEffect, useRef, useState } from 'react';
import { Sparkles } from 'lucide-react';
import * as api from '../api.js';

const POLL_MS = 15000;

/**
 * The AI backend (search and transcripts): { state: 'none' | 'off' |
 * 'starting' | 'ready', reason, version, gpu, models, loaded }, checked now
 * and then; `start()`, which resolves once it answers; and `unload()`,
 * which takes its models off the GPU.
 */
export function useAi() {
  const [status, setStatus] = useState(null);
  const live = useRef(true);
  const check = useCallback(() => {
    api.aiStatus().then((s) => live.current && setStatus((old) => (old?.state === 'starting' && s.state === 'off' ? old : s)), () => {});
  }, []);
  useEffect(() => {
    live.current = true;
    check();
    const t = setInterval(check, POLL_MS);
    return () => {
      live.current = false;
      clearInterval(t);
    };
  }, [check]);
  const start = useCallback(async () => {
    setStatus((s) => ({ ...s, state: 'starting' }));
    try {
      const s = await api.aiStart();
      setStatus(s);
      return s;
    } catch (e) {
      setStatus({ state: 'off', reason: String(e), models: [], loaded: [] });
      throw e;
    }
  }, []);
  const unload = useCallback(async () => {
    const s = await api.aiUnload();
    setStatus(s);
    return s;
  }, []);
  // `check`: look again now (a search may just have started it).
  return { status, start, unload, check };
}

/** What it says when hovered. */
function details(s) {
  if (s.state === 'off') return `${s.reason}${s.reason?.includes('starts when') ? '\nClick to start it now.' : ''}`;
  if (s.state === 'starting') return 'Starting the AI backend…';
  const have = s.models.filter((m) => m.present);
  const missing = s.models.filter((m) => !m.present);
  const loaded = s.models.filter((m) => s.loaded.includes(m.key));
  return [
    `AI backend ${s.version}${s.gpu ? ` on ${s.gpu}` : ' (no GPU found)'}`,
    `Models: ${have.length} of ${s.models.length} downloaded`,
    ...(missing.length ? [`Missing: ${missing.map((m) => m.purpose.toLowerCase()).join(', ')} (wtf-ai models get)`] : []),
    ...(loaded.length
      ? [`On the GPU: ${loaded.map((m) => m.purpose.toLowerCase()).join(', ')}`, 'Click to free the GPU; they load again when needed.']
      : ['Nothing on the GPU: models load when needed.']),
  ].join('\n');
}

/**
 * The footer's AI chip: off (click to start), starting, ready; with models
 * on the GPU, a click frees it. `working`: the name of a task using them.
 */
export default function AiStatus({ ai, working, onError, onSay }) {
  const s = ai.status;
  const [freeing, setFreeing] = useState(false);
  if (!s || s.state === 'none') return null;
  const loaded = s.state === 'ready' && s.loaded.length > 0;
  const free = async () => {
    setFreeing(true);
    try {
      const now = await ai.unload();
      if (working) onSay(`${working} is running and loads the AI models again as it goes: cancel it to keep the GPU free`);
      else if (now.loaded?.length) onSay('The AI is still working: the GPU is freed when it’s done');
      else onSay('The AI models are off the GPU');
    } catch (e) {
      onError(String(e));
    } finally {
      setFreeing(false);
    }
  };
  const click = () => {
    if (s.state === 'off') ai.start().catch((e) => onError(String(e)));
    else if (loaded) free();
    else if (s.state === 'ready') onSay('No AI models on the GPU: they load when needed');
  };
  const wait = s.state === 'starting' || freeing;
  return (
    <button
      type="button"
      className={`wtf-ai ${s.state}${loaded ? ' loaded' : ''}`}
      title={details(s)}
      onClick={click}
      disabled={wait}
      aria-label={`AI backend: ${s.state}${loaded ? ', on the GPU' : ''}`}
    >
      {wait ? <span className="wtf-spinner" aria-hidden="true" /> : <Sparkles size={12} strokeWidth={1.8} aria-hidden="true" />}
      {freeing ? 'Freeing GPU…' : loaded ? 'AI · on GPU' : s.state === 'ready' ? 'AI' : s.state === 'starting' ? 'AI starting…' : 'AI off'}
    </button>
  );
}
