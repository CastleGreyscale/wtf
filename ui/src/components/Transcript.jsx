import { useEffect, useRef, useState } from 'react';
import * as api from '../api.js';
import Marked from './Marked.jsx';

/** mm:ss, or h:mm:ss past an hour. */
export function stamp(t) {
  const s = Math.max(0, Math.floor(t));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const ss = String(s % 60).padStart(2, '0');
  return h ? `${h}:${String(m).padStart(2, '0')}:${ss}` : `${m}:${ss}`;
}

/** The line being said at `now` (seconds): the last to start by then. */
export function lineAt(lines, now) {
  if (now == null) return -1;
  let lo = 0;
  let hi = lines.length - 1;
  let at = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (lines[mid].start <= now + 0.05) {
      at = mid;
      lo = mid + 1;
    } else hi = mid - 1;
  }
  return at;
}

/** A speaker's name, renamed in place: Enter keeps it, Esc doesn't, empty goes back to "Speaker N". */
function SpeakerName({ speaker, onRename }) {
  const [editing, setEditing] = useState(false);
  const [text, setText] = useState(speaker.name);
  useEffect(() => setText(speaker.name), [speaker.name]);
  if (!editing) {
    return (
      <button type="button" className="wtf-tx-who" title="Rename this speaker" onClick={(e) => { e.stopPropagation(); setEditing(true); }}>
        {speaker.name}
      </button>
    );
  }
  const done = (keep) => {
    setEditing(false);
    if (keep && text.trim() !== speaker.name) onRename(speaker.label, text.trim());
    else setText(speaker.name);
  };
  return (
    <input
      className="wtf-tx-rename"
      value={text}
      autoFocus
      spellCheck={false}
      aria-label="Speaker's name"
      onClick={(e) => e.stopPropagation()}
      onChange={(e) => setText(e.target.value)}
      onBlur={() => done(true)}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === 'Enter') done(true);
        else if (e.key === 'Escape') done(false);
      }}
    />
  );
}

/**
 * The large view's transcript: its lines with who said them and when. The
 * one being said follows playback; clicking a line goes there. Opened from
 * a search, the line it found (`found`, its start) stays marked, and the
 * words searched for (`re`) are lit throughout.
 */
export default function Transcript({ transcript, now, onSeek, onRename, found = null, re = null }) {
  const list = useRef(null);
  const at = lineAt(transcript.lines, now);
  const names = new Map(transcript.speakers.map((s) => [s.label, s]));
  useEffect(() => {
    if (at < 0) return;
    list.current?.querySelector(`[data-line="${at}"]`)?.scrollIntoView({ block: 'nearest' });
  }, [at]);
  const hit = found == null ? -1 : transcript.lines.findIndex((ln) => Math.abs(ln.start - found) < 0.005);
  // Last, so it wins over the line playing on the way in.
  useEffect(() => {
    if (hit >= 0) list.current?.querySelector(`[data-line="${hit}"]`)?.scrollIntoView({ block: 'center' });
  }, [hit]);
  return (
    <aside className="wtf-tx" aria-label="Transcript">
      <div className="wtf-tx-head">
        <span>Transcript</span>
        <span className="dim mono">{transcript.language}</span>
        {transcript.diarized && <span className="dim">{transcript.speakers.length === 1 ? '1 speaker' : `${transcript.speakers.length} speakers`}</span>}
      </div>
      <div className="wtf-tx-lines" ref={list}>
        {transcript.lines.map((ln, i) => {
          const who = ln.speaker != null ? names.get(ln.speaker) : null;
          // The speaker once per turn.
          const turn = who && (i === 0 || transcript.lines[i - 1].speaker !== ln.speaker);
          return (
            <div
              key={i}
              data-line={i}
              className={`wtf-tx-line${i === at ? ' now' : ''}${i === hit ? ' hit' : ''}${turn ? ' turn' : ''}`}
              onClick={() => onSeek(ln.start)}
              role="button"
              tabIndex={-1}
              title={`Go to ${stamp(ln.start)}`}
            >
              <div className="wtf-tx-meta">
                <span className="mono dim">{stamp(ln.start)}</span>
                {turn && <SpeakerName speaker={who} onRename={onRename} />}
              </div>
              <div className="wtf-tx-text"><Marked text={ln.text} re={re} /></div>
            </div>
          );
        })}
      </div>
    </aside>
  );
}

/**
 * An item's transcript (null without one). `mode`: 'auto' fetches it when
 * the large view opens the item (the backend is running); 'ask' waits for
 * `ask()`, as looking starts the backend (then `onStarted`); false never
 * looks.
 */
export function useTranscript(item, mode, onStarted) {
  const [tx, setTx] = useState(null);
  const [asked, setAsked] = useState(null); // the path asked about
  const [looked, setLooked] = useState(null); // { path, error }: an answer came
  const sound = (item.media === 'video' || item.media === 'audio') && !item.seq;
  const go = !!mode && sound && (mode === 'auto' || asked === item.path);
  useEffect(() => {
    setTx(null);
    setLooked(null);
    if (!go) return undefined;
    let live = true;
    api.aiTranscript(item).then(
      (t) => {
        // Looking started the backend: the footer can say so now.
        if (mode === 'ask') onStarted?.();
        if (live) {
          setTx(t);
          setLooked({ path: item.path, error: null });
        }
      },
      (e) => live && setLooked({ path: item.path, error: String(e) }),
    );
    return () => { live = false; };
    // Once per item.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [item.path, go]);
  const answer = looked?.path === item.path ? looked : null;
  // What the bar offers before there's a transcript: to look, or why not.
  const offer = !sound || !mode || tx ? null
    : asked !== item.path && mode === 'ask' ? { label: 'Transcript', title: 'Look for its transcript (T): starts the AI backend' }
      : answer?.error ? { label: 'No transcript', title: answer.error, off: true }
        : answer && asked === item.path ? { label: 'No transcript', title: "Not transcribed yet: Tasks → Transcribe", off: true }
          : asked === item.path ? { label: 'Transcript…', title: 'Starting the AI backend…', off: true }
            : null;
  const ask = () => setAsked(item.path);
  const rename = (label, name) => api.aiSpeaker(item, label, name).then(
    () => api.aiTranscript(item).then(setTx),
    () => {},
  );
  return { tx, rename, offer, ask };
}
