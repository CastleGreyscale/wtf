import { useEffect, useRef, useState } from 'react';
import { ArrowDownToLine, Film, Pause, Play, RotateCcw, X } from 'lucide-react';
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

const TASK_ACTIVE = new Set(['queued', 'running']);
const FINISHED = new Set(['done', 'failed', 'cancelled']);

/**
 * The task queue as the UI keeps it, updated from the `task` event, as
 * `usePulls` does for pulls; `onDone(job)` once per finished job.
 */
export function useTasks({ onDone } = {}) {
  const [jobs, setJobs] = useState([]);
  const done = useRef(onDone);
  done.current = onDone;
  const seen = useRef(new Map());
  useEffect(() => {
    let off = null;
    let live = true;
    api.onTask((job) => {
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
    api.taskJobs().then((list) => setJobs((cur) => (cur.length ? cur : list)), () => {});
    return () => {
      live = false;
      off?.();
    };
  }, []);
  const clear = () => {
    api.taskControl('clear');
    setJobs((list) => list.filter((j) => !FINISHED.has(j.status)));
  };
  return { jobs, clear };
}

function taskLine(j) {
  switch (j.status) {
    case 'queued': return `${j.task} · waiting`;
    case 'running':
      if (j.waiting) return `${j.task} · ${j.waiting}`;
      if (j.unit === 'percent') return `${j.task} · ${j.framesDone}%`;
      if (j.unit === 'items') return j.frames ? `${j.task} · ${j.framesDone} of ${j.frames} items` : `${j.task} · finding what to look at…`;
      return j.frames ? `${j.task} · frame ${j.framesDone} of ${j.frames}` : `${j.task} · ${j.framesDone} frames`;
    case 'done': return `${j.task} · done`;
    case 'cancelled': return `${j.task} · cancelled`;
    case 'failed': return j.error || 'Failed';
    default: return j.status;
  }
}

/** What a job over many items couldn't do: by reason, the commonest first. */
function Failures({ list, onReveal, onCopy }) {
  const by = new Map();
  for (const f of list) by.set(f.why, [...(by.get(f.why) ?? []), f]);
  const groups = [...by].sort((a, b) => b[1].length - a[1].length);
  const text = groups.map(([why, fs]) => `${why}\n${fs.map((f) => `  ${f.path}`).join('\n')}`).join('\n\n');
  return (
    <div className="wtf-job-failures">
      {groups.map(([why, fs]) => (
        <details key={why} open={groups.length === 1 && fs.length <= 10}>
          <summary>{fs.length} × {why}</summary>
          {fs.map((f) => (
            <button key={f.path} type="button" className="wtf-job-dest mono" title={`${f.path}\nClick to show it in its folder`} onClick={() => onReveal(f)}>
              {f.name}
            </button>
          ))}
        </details>
      ))}
      <button type="button" className="wtf-btn" onClick={() => onCopy(text, `the list of ${files(list.length)}`)}>Copy list</button>
    </div>
  );
}

function TaskRow({ j, onOpenDest, onReveal, onCopy }) {
  const frac = j.status === 'done' ? 1 : j.frames ? j.framesDone / j.frames : 0;
  const file = j.output.split(/[\\/]/).pop();
  return (
    <div className={`wtf-job task ${j.status === 'running' ? 'copying' : j.status}`}>
      <div className="wtf-job-top">
        <Film {...ICON} className="wtf-job-kind" />
        <span className="wtf-job-name" title={j.source}>{j.name}</span>
        {FINISHED.has(j.status) && j.status !== 'done' && (
          <button type="button" className="wtf-icon-btn" title={j.failures?.length ? 'Try the failed ones again' : 'Try again'} onClick={() => api.taskControl('retry', j.id)}>
            <RotateCcw {...ICON} />
          </button>
        )}
        {TASK_ACTIVE.has(j.status) && (
          <button type="button" className="wtf-icon-btn" title="Cancel" onClick={() => api.taskControl('cancel', j.id)}>
            <X {...ICON} />
          </button>
        )}
      </div>
      {j.output && (
        <button type="button" className="wtf-job-dest mono" title={`Open ${j.dest}`} onClick={() => onOpenDest(j.dest)}>
          → {file}
        </button>
      )}
      <div className="wtf-job-bar"><div style={{ width: `${Math.round(frac * 100)}%` }} /></div>
      <div className="wtf-job-status">{taskLine(j)}</div>
      {j.failures?.length > 0 && <Failures list={j.failures} onReveal={onReveal} onCopy={onCopy} />}
    </div>
  );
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
    case 'cancelled': return j.kind === 'copy' ? 'Cancelled · files already copied stay' : 'Cancelled · files already copied stay; pulling again resumes';
    case 'failed': return j.error || 'Failed';
    default: return j.status;
  }
}

/** The footer button: what's moving or running, and the panel it opens. */
export default function Transfers({ jobs, tasks = [], onClear, onOpenDest, onReveal, onCopy }) {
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

  if (!jobs.length && !tasks.length) return null;
  const running = tasks.filter((j) => TASK_ACTIVE.has(j.status));
  const failedTasks = tasks.filter((j) => j.status === 'failed').length;
  const frames = running.reduce((n, j) => n + j.frames, 0);
  const framesDone = running.reduce((n, j) => n + j.framesDone, 0);
  const taskPct = frames ? Math.floor((framesDone / frames) * 100) : 0;
  const parts = [];
  if (active.length) {
    const copies = active.filter((j) => j.kind === 'copy').length;
    const doing = copies === active.length ? 'Copying' : copies ? 'Transferring' : 'Pulling';
    parts.push(`${doing} ${active.length}${bytes ? ` · ${pct}%` : ''}`);
  }
  if (running.length) parts.push(`${running.length === 1 ? '1 task' : `${running.length} tasks`}${frames ? ` · ${taskPct}%` : ''}`);
  if (!parts.length && failed + failedTasks) parts.push(`${failed + failedTasks} failed`);
  if (!parts.length) {
    const done = jobs.filter((j) => j.status === 'done');
    const copied = done.filter((j) => j.kind === 'copy').length;
    const pulled = done.length - copied;
    const made = tasks.filter((j) => j.status === 'done').length;
    if (pulled) parts.push(`${pulled} pulled`);
    if (copied) parts.push(`${copied} copied`);
    if (made) parts.push(`${made} made`);
  }
  const label = parts.join(' · ') || 'Transfers';
  const busy = active.length || running.length;
  const anyFailed = failed || failedTasks;

  return (
    <div className="wtf-transfers" ref={ref}>
      <button
        type="button"
        className={`wtf-transfers-btn${busy ? ' busy' : ''}${anyFailed ? ' failed' : ''}`}
        onClick={() => setOpen((o) => !o)}
        title="Transfers and tasks"
        aria-expanded={open}
      >
        {active.length || !running.length ? <ArrowDownToLine {...ICON} /> : <Film {...ICON} />}
        <span>{label}</span>
      </button>
      {open && (
        <div className="wtf-transfers-panel" role="dialog" aria-label="Transfers and tasks">
          <div className="wtf-transfers-head">
            <span>{tasks.length && jobs.length ? 'Transfers and tasks' : tasks.length ? 'Tasks' : 'Transfers'}</span>
            <button type="button" className="wtf-btn" onClick={onClear}>Clear finished</button>
          </div>
          {tasks.slice().reverse().map((j) => <TaskRow key={`t${j.id}`} j={j} onOpenDest={onOpenDest} onReveal={onReveal} onCopy={onCopy} />)}
          {jobs.slice().reverse().map((j) => {
            const frac = j.bytes ? j.bytesDone / j.bytes : j.status === 'done' ? 1 : 0;
            return (
              <div key={`p${j.id}`} className={`wtf-job ${j.status}`}>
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
