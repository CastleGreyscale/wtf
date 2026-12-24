import { useEffect, useRef, useState } from 'react';
import { ArrowDownToLine, Pause, Play, X } from 'lucide-react';
import * as api from '../api.js';
import { bytesText } from '../format.js';

const ICON = { size: 13, strokeWidth: 1.9, 'aria-hidden': true };
const ACTIVE = new Set(['queued', 'scanning', 'copying']);

/**
 * The transfer queue as the UI keeps it: every job, updated from the `pull`
 * event, plus `onDone(job)` when one finishes (to refresh the badges and
 * the folder it landed in).
 */
export function usePulls({ onDone }) {
  const [jobs, setJobs] = useState([]);
  const done = useRef(onDone);
  done.current = onDone;
  // Last status seen per job, outside state: an updater must stay pure
  // (StrictMode runs it twice), and onDone must fire once.
  const seen = useRef(new Map());
  useEffect(() => {
    let off = null;
    let live = true;
    api.onPull((job) => {
      const was = seen.current.get(job.id);
      seen.current.set(job.id, job.status);
      if (job.status === 'done' && was !== 'done') done.current?.(job);
      setJobs((list) => {
        const at = list.findIndex((j) => j.id === job.id);
        if (at < 0) return [...list, job];
        const next = list.slice();
        next[at] = job;
        return next;
      });
    }).then((u) => {
      if (live) off = u;
      else u();
    });
    // Jobs from before this page loaded (a reload during a pull).
    api.pullJobs().then((list) => setJobs((cur) => (cur.length ? cur : list)), () => {});
    return () => {
      live = false;
      off?.();
    };
  }, []);
  const clear = () => {
    api.pullControl('clear');
    setJobs((list) => list.filter((j) => ACTIVE.has(j.status) || j.status === 'paused'));
  };
  return { jobs, clear };
}

const rateText = (r) => (r > 0 ? `${bytesText(r)}/s` : '');
const files = (n) => `${n} ${n === 1 ? 'file' : 'files'}`;

function statusLine(j) {
  switch (j.status) {
    case 'queued': return 'Waiting';
    case 'scanning': return 'Checking what to copy…';
    case 'copying':
      return `${j.filesDone} of ${files(j.files)} · ${bytesText(j.bytesDone)} of ${bytesText(j.bytes)} · ${rateText(j.rate)}`;
    case 'paused': return `Paused · ${bytesText(j.bytesDone)} of ${bytesText(j.bytes)}`;
    case 'done':
      return `Done · ${files(j.files)}, ${bytesText(j.bytes)}${j.filesSkipped ? ` (${j.filesSkipped} already there)` : ''}`;
    case 'cancelled': return 'Cancelled · files already copied stay; pulling again resumes';
    case 'failed': return j.error || 'Failed';
    default: return j.status;
  }
}

/** The footer button: how much is moving, and the panel it opens. */
export default function Transfers({ jobs, onClear, onOpenDest }) {
  const [open, setOpen] = useState(false);
  const ref = useRef(null);
  const active = jobs.filter((j) => ACTIVE.has(j.status));
  const failed = jobs.filter((j) => j.status === 'failed').length;
  const bytes = active.reduce((n, j) => n + j.bytes, 0);
  const doneBytes = active.reduce((n, j) => n + j.bytesDone, 0);
  const pct = bytes ? Math.floor((doneBytes / bytes) * 100) : 0;

  useEffect(() => {
    if (!open) return undefined;
    const close = (e) => {
      if (!ref.current?.contains(e.target)) setOpen(false);
    };
    window.addEventListener('mousedown', close, true);
    return () => window.removeEventListener('mousedown', close, true);
  }, [open]);

  if (!jobs.length) return null;
  const done = jobs.filter((j) => j.status === 'done').length;
  let label = done ? `${done} pulled` : 'Transfers';
  if (active.length) label = `Pulling ${active.length}${bytes ? ` · ${pct}%` : ''}`;
  else if (failed) label = `${failed} failed`;

  return (
    <div className="wtf-transfers" ref={ref}>
      <button
        type="button"
        className={`wtf-transfers-btn${active.length ? ' busy' : ''}${failed ? ' failed' : ''}`}
        onClick={() => setOpen((o) => !o)}
        title="Transfers"
        aria-expanded={open}
      >
        <ArrowDownToLine {...ICON} />
        <span>{label}</span>
      </button>
      {open && (
        <div className="wtf-transfers-panel" role="dialog" aria-label="Transfers">
          <div className="wtf-transfers-head">
            <span>Transfers</span>
            <button type="button" className="wtf-btn" onClick={onClear}>Clear finished</button>
          </div>
          {jobs.slice().reverse().map((j) => {
            const frac = j.bytes ? j.bytesDone / j.bytes : j.status === 'done' ? 1 : 0;
            return (
              <div key={j.id} className={`wtf-job ${j.status}`}>
                <div className="wtf-job-top">
                  <span className="wtf-job-name" title={j.source}>{j.name}</span>
                  {(ACTIVE.has(j.status) && j.status !== 'queued') && (
                    <button type="button" className="wtf-icon-btn" title="Pause" onClick={() => api.pullControl('pause', j.id)}>
                      <Pause {...ICON} />
                    </button>
                  )}
                  {(j.status === 'paused' || j.status === 'failed') && (
                    <button type="button" className="wtf-icon-btn" title={j.status === 'failed' ? 'Try again' : 'Resume'} onClick={() => api.pullControl('resume', j.id)}>
                      <Play {...ICON} />
                    </button>
                  )}
                  {!['done', 'failed', 'cancelled'].includes(j.status) && (
                    <button type="button" className="wtf-icon-btn" title="Cancel" onClick={() => api.pullControl('cancel', j.id)}>
                      <X {...ICON} />
                    </button>
                  )}
                </div>
                <button type="button" className="wtf-job-dest mono" title="Open this folder" onClick={() => onOpenDest(j.dest)}>
                  → {j.dest}
                </button>
                <div className="wtf-job-bar"><div style={{ width: `${Math.round(frac * 100)}%` }} /></div>
                <div className="wtf-job-status">{statusLine(j)}</div>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
