import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { TriangleAlert, X } from 'lucide-react';
import * as api from '../api.js';
import ItemIcon from './ItemIcon.jsx';
import { thousands } from '../format.js';

// The large inspection view (Space): one item over the whole body of the
// window, fitted, with zoom to every pixel and, for a sequence or a video,
// frame stepping and a scrub bar. Fitted it shows the "large" picture
// (about 2.5K); zoomed past what that holds it asks for the full frame.

const LARGE_PX = 2560;
const MAX_SCALE = 32;
const MARGIN = 24; // px of well kept around a fitted picture
const WHEEL_RATE = 0.0015;
/** Frames fetched ahead in the direction of travel. */
const AHEAD = 2;

const message = (e) => (typeof e === 'string' ? e : e?.message ?? String(e));
const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));

/** A sequence's frame its thumbnail shows (its middle one), from the thumb's name. */
function thumbFrame(item) {
  const s = item.seq;
  const name = item.thumb?.split(/[\\/]/).pop() ?? '';
  const n = name.startsWith(s.prefix) ? parseInt(name.slice(s.prefix.length), 10) : NaN;
  return Number.isFinite(n) ? n : s.first;
}

/** A video's timing, when its metadata says enough to step through it. */
function clipOf(meta) {
  const v = meta?.video;
  if (!v?.duration) return null;
  const fps = v.fps || 24;
  const frames = v.frames || Math.max(1, Math.round(v.duration * fps));
  return { fps, frames };
}

/**
 * What can be stepped: { first, last, gaps, start } in frames, or null for
 * a still. A video counts from 0 and starts 10% in, as its thumbnail does.
 */
function timeline(item, meta) {
  if (!item?.thumb) return null;
  if (item.seq) {
    const s = item.seq;
    return { first: s.first, last: s.last, gaps: s.gapList ?? [], start: thumbFrame(item) };
  }
  if (item.media !== 'video') return null;
  const c = clipOf(meta);
  return c ? { first: 0, last: c.frames - 1, gaps: [], start: Math.round(c.frames * 0.1), fps: c.fps } : null;
}

const inGap = (gaps, f) => gaps.some(([a, b]) => f >= a && f <= b);

/** The viewFrame arguments for `item` at frame `pos` (null: its default). */
function request(item, tl, pos, size, ahead = false) {
  if (item.seq) return { frame: pos ?? tl?.start ?? item.seq.first, size, ahead };
  // Half a frame in: a seek to a frame's very start can land on the one before.
  if (tl?.fps && pos != null) return { at: (pos + 0.5) / tl.fps, size, ahead };
  return { size, ahead };
}

function timecode(frame, fps) {
  const t = frame / fps;
  const m = Math.floor(t / 60);
  const s = t - m * 60;
  return `${String(m).padStart(2, '0')}:${s.toFixed(2).padStart(5, '0')}`;
}

function Scrub({ tl, pos, onPos }) {
  const track = useRef(null);
  const span = tl.last - tl.first + 1;
  const at = (e) => {
    const r = track.current.getBoundingClientRect();
    return clamp(tl.first + Math.floor(((e.clientX - r.left) / r.width) * span), tl.first, tl.last);
  };
  const pct = (f) => `${((f - tl.first) / span) * 100}%`;
  return (
    <div
      className="wtf-scrub"
      ref={track}
      onPointerDown={(e) => {
        if (e.button !== 0) return;
        e.currentTarget.setPointerCapture(e.pointerId);
        onPos(at(e));
      }}
      onPointerMove={(e) => {
        if (e.currentTarget.hasPointerCapture(e.pointerId)) onPos(at(e));
      }}
    >
      <div className="wtf-scrub-track">
        {tl.gaps.map(([a, b]) => (
          <span key={a} className="wtf-scrub-gap" style={{ left: pct(a), width: `max(2px, ${((b - a + 1) / span) * 100}%)` }} />
        ))}
        <span className="wtf-scrub-head" style={{ left: `calc(${pct(pos)} + ${50 / span}%)` }} />
      </div>
    </div>
  );
}

/**
 * `item` large. `meta` is its metadata once inspected (dimensions, a
 * video's length); `placeholder` a smaller picture of it to show until the
 * large one lands; `neighbours` the items before and after, fetched ahead.
 * Up and Down (and Left and Right on a still) call `onStep(-1 | 1)`.
 * Keyed by the item's path: each item opens at its default frame, fitted.
 */
export default function Viewer({ item, meta, placeholder, neighbours, onStep, onClose }) {
  const stage = useRef(null);
  const [box, setBox] = useState({ w: 0, h: 0 });
  const [pos, setPos] = useState(null); // frame; null: the item's default
  const [zoom, setZoom] = useState(null); // null: fit; else { s, x, y }
  const [shown, setShown] = useState(null); // { path, pos, url, full }
  const [natural, setNatural] = useState(null); // [w, h] of the picture on screen
  const [error, setError] = useState(null); // { path, pos, text }
  const [loading, setLoading] = useState(false);
  const dir = useRef(1); // the way frames were last stepped
  const panning = useRef(null);

  const tl = timeline(item, meta);
  const frame = tl ? clamp(pos ?? tl.start, tl.first, tl.last) : null;
  const current = shown && shown.path === item.path ? shown : null;

  // Every pixel's worth: the metadata's size, else what the picture holds.
  const dims = meta?.dims ?? natural;
  const [W, H] = dims ?? [16, 9];
  const fitS = box.w && box.h ? Math.min((box.w - MARGIN * 2) / W, (box.h - MARGIN * 2) / H, 1) : 1;
  const fit = { s: Math.max(fitS, 0.01), x: (box.w - W * fitS) / 2, y: (box.h - H * fitS) / 2 };
  const t = zoom ?? fit;
  // Large holds this share of the pixels; zoomed past it, ask for them all.
  // A file no bigger than Large has nothing more to give (most video).
  // Without its size, a picture Large-sized may have been scaled down.
  const largeShare = meta?.dims ? Math.min(1, LARGE_PX / Math.max(W, H)) : 1;
  const maybeScaled = !meta?.dims && !!natural && Math.max(...natural) >= LARGE_PX;
  const wantFull = !!item.thumb && (largeShare < 1 || maybeScaled) && t.s > largeShare + 1e-3;

  useLayoutEffect(() => {
    const el = stage.current;
    // Measured before the first paint, so it opens fitted, not jumping.
    const r = el.getBoundingClientRect();
    setBox({ w: r.width, h: r.height });
    const ro = new ResizeObserver(([e]) => setBox({ w: e.contentRect.width, h: e.contentRect.height }));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // Fetch what's on screen. Each fetch replaces the one before (the core
  // drops it if it hasn't started); the old picture stays up meanwhile.
  const size = wantFull ? 'full' : 'large';
  // Not moved yet: the default frame, as fetched ahead from the item before.
  const want = item.thumb ? request(item, tl, pos == null ? null : frame, size) : null;
  const wantKey = want ? `${item.path}|${want.frame ?? want.at ?? ''}|${size}` : null;
  useEffect(() => {
    if (!want) return undefined;
    let live = true;
    const at = { path: item.path, pos: frame };
    setLoading(true);
    api.viewFrame(item, want).then(
      (url) => {
        // Decoded before it replaces what's shown: no blank flash.
        const img = new Image();
        img.src = url;
        return img.decode().catch(() => {}).then(() => {
          if (!live) return;
          setShown({ ...at, url, full: size === 'full' });
          setError(null);
          setLoading(false);
        });
      },
      (e) => {
        if (!live || message(e) === 'superseded') return;
        setError({ ...at, text: message(e) });
        setLoading(false);
      },
    );
    return () => { live = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [wantKey]);

  // Once a frame is up, the next ones the way frames are going, and the
  // items either side, so a step lands on something already made.
  useEffect(() => {
    if (!current || current.full) return;
    const later = [];
    if (tl) {
      for (let i = 1, f = frame; i <= AHEAD; i++) {
        f += dir.current;
        if (f < tl.first || f > tl.last) break;
        if (!inGap(tl.gaps, f)) later.push([item, request(item, tl, f, 'large', true)]);
      }
    }
    for (const n of neighbours) {
      if (n?.thumb) later.push([n, request(n, timeline(n, null), null, 'large', true)]);
    }
    for (const [it, args] of later) api.viewFrame(it, args).catch(() => {});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [current?.url]);

  const step = useCallback((by) => {
    if (!tl) {
      onStep(by > 0 ? 1 : -1);
      return;
    }
    dir.current = by > 0 ? 1 : -1;
    setPos(clamp(frame + by, tl.first, tl.last));
  }, [tl, frame, onStep]);

  const zoomTo = useCallback((s, cx = box.w / 2, cy = box.h / 2) => {
    const ns = clamp(s, fit.s, MAX_SCALE);
    if (ns <= fit.s + 1e-6) {
      setZoom(null);
      return;
    }
    // The point under (cx, cy) stays put.
    setZoom({ s: ns, x: cx - ((cx - t.x) * ns) / t.s, y: cy - ((cy - t.y) * ns) / t.s });
  }, [box, fit.s, t.s, t.x, t.y]);

  useEffect(() => {
    const onKey = (e) => {
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      const k = e.key;
      let done = true;
      if (k === ' ' || k === 'Escape') onClose();
      else if (k === 'ArrowUp') onStep(-1);
      else if (k === 'ArrowDown') onStep(1);
      else if (k === 'ArrowLeft') step(e.shiftKey ? -10 : -1);
      else if (k === 'ArrowRight') step(e.shiftKey ? 10 : 1);
      else if (k === 'Home' && tl) { dir.current = 1; setPos(tl.first); }
      else if (k === 'End' && tl) { dir.current = -1; setPos(tl.last); }
      else if (k === '1') zoomTo(1);
      else if (k === '0' || k === 'f') setZoom(null);
      else if (k === '+' || k === '=') zoomTo(t.s * 2);
      else if (k === '-') zoomTo(t.s / 2);
      else done = false;
      if (done) {
        e.preventDefault();
        e.stopPropagation();
      }
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [onClose, onStep, step, tl, zoomTo, t.s]);

  // Wheel zoom, around the pointer. Not React's onWheel: that's passive,
  // and the webview would scroll or zoom itself.
  const wheel = useRef(null);
  wheel.current = (e) => {
    e.preventDefault();
    const r = stage.current.getBoundingClientRect();
    zoomTo(t.s * Math.exp(-e.deltaY * WHEEL_RATE), e.clientX - r.left, e.clientY - r.top);
  };
  useEffect(() => {
    const el = stage.current;
    const on = (e) => wheel.current(e);
    el.addEventListener('wheel', on, { passive: false });
    return () => el.removeEventListener('wheel', on);
  }, []);

  const onLoad = (e) => {
    const n = [e.currentTarget.naturalWidth, e.currentTarget.naturalHeight];
    if (natural && n[0] === natural[0] && n[1] === natural[1]) return;
    // Without the metadata's size the picture is the measure: when the
    // full frame turns out bigger, keep what's on screen where it was.
    if (!meta?.dims && natural && zoom) setZoom({ ...zoom, s: (zoom.s * natural[0]) / n[0] });
    setNatural(n);
  };

  const url = current?.url ?? placeholder;
  const err = error && error.path === item.path && error.pos === frame ? error.text : null;
  const zoomText = `${zoom ? '' : 'Fit · '}${Math.round(t.s * 100)}%`;
  let frameText = null;
  if (tl && item.seq) frameText = `${frame} of ${tl.first}–${tl.last}`;
  else if (tl) frameText = `${thousands(frame)} of 0–${thousands(tl.last)} · ${timecode(frame, tl.fps)}`;

  return (
    <div className="wtf-viewer" role="dialog" aria-label={`${item.name}, large`}>
      <div
        className={`wtf-viewer-stage${zoom ? ' zoomed' : ''}`}
        ref={stage}
        onDoubleClick={(e) => {
          if (!url) return;
          const r = stage.current.getBoundingClientRect();
          if (zoom) setZoom(null);
          else zoomTo(1, e.clientX - r.left, e.clientY - r.top);
        }}
        onPointerDown={(e) => {
          if (e.button !== 0 || !zoom) return;
          e.currentTarget.setPointerCapture(e.pointerId);
          panning.current = { x: e.clientX - zoom.x, y: e.clientY - zoom.y };
        }}
        onPointerMove={(e) => {
          const p = panning.current;
          if (p && zoom) setZoom({ ...zoom, x: e.clientX - p.x, y: e.clientY - p.y });
        }}
        onPointerUp={() => { panning.current = null; }}
        onPointerCancel={() => { panning.current = null; }}
      >
        {url ? (
          <img
            className={`wtf-viewer-img${err ? ' stale' : ''}`}
            src={url}
            alt=""
            draggable={false}
            onLoad={onLoad}
            style={{
              width: W,
              height: H,
              transform: `translate(${t.x}px, ${t.y}px) scale(${t.s})`,
              // Past 2x, show pixels as pixels: that's what zooming in is for.
              imageRendering: t.s >= 2 ? 'pixelated' : 'auto',
            }}
          />
        ) : (
          <div className="wtf-viewer-empty">
            <ItemIcon item={item} size={72} />
            <span>{item.name}</span>
            {!item.thumb && item.kind !== 'dir' && <span className="dim">No preview for this type</span>}
          </div>
        )}
        {err && (
          <div className="wtf-viewer-note">
            <TriangleAlert size={16} strokeWidth={1.8} aria-hidden="true" />
            {err}
          </div>
        )}
        <button type="button" className="wtf-icon-btn wtf-viewer-close" title="Close (Space or Esc)" onClick={onClose}>
          <X size={16} strokeWidth={1.8} aria-hidden="true" />
        </button>
      </div>
      {tl && <Scrub tl={tl} pos={frame} onPos={(f) => { dir.current = f >= frame ? 1 : -1; setPos(f); }} />}
      <div className="wtf-viewer-bar">
        <span className="wtf-viewer-name" title={item.path}>{item.name}</span>
        {frameText && <span className="mono">{frameText}</span>}
        {dims && <span className="mono dim">{`${dims[0]} × ${dims[1]}`}</span>}
        {url && <span className="mono">{zoomText}</span>}
        {loading && <span className="wtf-spinner" aria-label={wantFull ? 'Loading full resolution' : 'Loading'} />}
        {!loading && current?.full && <span className="wtf-viewer-tag" title="Every pixel of the file">Full</span>}
        <span className="wtf-viewer-keys dim">
          {tl ? '← → frame · ' : ''}↑ ↓ item{url ? ' · 1 100% · 0 fit' : ''} · Space close
        </span>
      </div>
    </div>
  );
}
