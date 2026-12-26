import { useCallback, useEffect, useRef, useState } from 'react';
import { Sparkles } from 'lucide-react';
import * as api from '../api.js';

const POLL_MS = 15000;

/**
 * The AI backend (search and transcripts): { state: 'none' | 'off' |
 * 'starting' | 'ready', reason, version, gpu, models }, checked now and
 * then, and `start()`, which resolves once it answers.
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
      setStatus({ state: 'off', reason: String(e), models: [] });
      throw e;
    }
  }, []);
  // `check`: look again now (a search may just have started it).
  return { status, start, check };
}

/** What it says when hovered. */
function details(s) {
  if (s.state === 'off') return `${s.reason}${s.reason?.includes('starts when') ? '\nClick to start it now.' : ''}`;
  if (s.state === 'starting') return 'Starting the AI backend…';
  const have = s.models.filter((m) => m.present);
  const missing = s.models.filter((m) => !m.present);
  return [
    `AI backend ${s.version}${s.gpu ? ` on ${s.gpu}` : ' (no GPU found)'}`,
    `Models: ${have.length} of ${s.models.length} downloaded`,
    ...(missing.length ? [`Missing: ${missing.map((m) => m.purpose.toLowerCase()).join(', ')} (wtf-ai models get)`] : []),
  ].join('\n');
}

/** The footer's AI chip: off (click to start), starting, ready. */
export default function AiStatus({ ai, onError }) {
  const s = ai.status;
  if (!s || s.state === 'none') return null;
  const click = () => {
    if (s.state === 'off') ai.start().catch((e) => onError(String(e)));
  };
  return (
    <button
      type="button"
      className={`wtf-ai ${s.state}`}
      title={details(s)}
      onClick={click}
      disabled={s.state === 'starting'}
      aria-label={`AI backend: ${s.state}`}
    >
      {s.state === 'starting' ? <span className="wtf-spinner" aria-hidden="true" /> : <Sparkles size={12} strokeWidth={1.8} aria-hidden="true" />}
      {s.state === 'ready' ? 'AI' : s.state === 'starting' ? 'AI starting…' : 'AI off'}
    </button>
  );
}
