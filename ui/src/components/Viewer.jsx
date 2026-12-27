import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { TriangleAlert, Volume2, VolumeX, X } from 'lucide-react';
import * as api from '../api.js';
import Transcript, { useTranscript } from './Transcript.jsx';
import ItemIcon from './ItemIcon.jsx';
import { thousands } from '../format.js';
import { playable } from '../scrub.js';

// The large inspection view (Space): one item over the whole body of the
// window, fitted, with zoom to every pixel. Fitted it shows the "large"
// picture (about 2.5K); zoomed past what that holds it asks for the full
// frame. A video or sequence opens as a playback session: its frames fill
// a RAM cache from the playhead (see wtf-core `play`), so stepping is
// instant once they're in, and K / J / L play it. The bar's Input picker
// says what the item's pixels are (a camera log, ACEScg...), which puts
// even a video or a JPEG through the colour view; `onColour` hears of a
// change, so the grid's pictures are made again too.
//
// Sound (a video's, or an audio file's, whose picture is its waveform)
// plays at 1x forward only, natively from the core (`audio_*`); then the
// pictures follow the sound's clock rather than the wall's.

const LARGE_PX = 2560;
const MAX_SCALE = 32;
const MARGIN = 24; // px of well kept around a fitted picture
const WHEEL_RATE = 0.0015;
/** Frames fetched ahead in the direction of travel, paused and playing. */
const AHEAD = 2;
const AHEAD_PLAYING = 3;
/** Decoded frames kept here, on top of the core's RAM cache. */
const KEEP = 16;
const MAX_SPEED = 8;
/** How often the core hears where the head is while playing. */
const STEER_MS = 250;
/** An audio file's timeline counts hundredths of a second. */
const AUDIO_FPS = 100;
/** How often the sound's clock is read while it plays. */
const CLOCK_MS = 50;
/** How long the pictures wait for the sound to start before going without it. */
const SOUND_WAIT_MS = 600;
const VOLUME_KEY = 'wtf.volume';

/** { volume, muted } as last set, kept between runs. */
function savedVolume() {
  try {
    const v = JSON.parse(localStorage.getItem(VOLUME_KEY));
    if (v && typeof v.volume === 'number') return { volume: Math.min(1, Math.max(0, v.volume)), muted: !!v.muted };
  } catch { /* none saved */ }
  return { volume: 0.8, muted: false };
}

const message = (e) => (typeof e === 'string' ? e : e?.message ?? String(e));
const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));

/** A sequence's frame its thumbnail shows (its middle one), from the thumb's name. */
function thumbFrame(item) {
  const s = item.seq;
  const name = item.thumb?.split(/[\\/]/).pop() ?? '';
  const n = name.startsWith(s.prefix) ? parseInt(name.slice(s.prefix.length), 10) : NaN;
  return Number.isFinite(n) ? n : s.first;
}


/**
 * What can be stepped: { first, last, gaps, start, fps, step }, or null for
 * a still. A sequence knows its range from the listing; a video once its
 * session is open (from its metadata), counting from 0 and starting 10% in
 * as its thumbnail does; an audio file from its metadata's duration, in
 * hundredths of a second, an arrow stepping a second. `at` (where a search
 * matched: a sequence's frame number, seconds into a video) starts it there.
 */
function timeline(item, session, meta, at = null) {
  if (item.media === 'audio') {
    const d = meta?.video?.duration;
    if (!item.thumb || !d) return null;
    return { first: 0, last: Math.max(0, Math.ceil(d * AUDIO_FPS) - 1), gaps: [], start: 0, fps: AUDIO_FPS, step: AUDIO_FPS };
  }
  if (!playable(item)) return null;
  if (item.seq) {
    const s = item.seq;
    const start = at != null ? Math.round(at) : thumbFrame(item);
    return { first: s.first, last: s.last, gaps: s.gapList ?? [], start, fps: session?.fps ?? 24 };
  }
  if (!session) return null;
  const { first, last, fps } = session;
  const start = at != null ? first + Math.round(at * fps) : first + Math.floor((last - first) / 10);
  return { first, last, gaps: [], start, fps };
}

const inGap = (gaps, f) => gaps.some(([a, b]) => f >= a && f <= b);

/**
 * The viewFrame arguments for `item` at frame `pos` (null: its default).
 * A video frame's time is a quarter frame before its start: ffmpeg keeps
 * the first frame at or after it, which is then exactly `pos`.
 */
function request(item, tl, pos, size, ahead = false) {
  if (item.seq) return { frame: pos ?? tl?.start ?? thumbFrame(item), size, ahead };
  if (tl?.fps && pos != null) return { at: Math.max(0, (pos - 0.25) / tl.fps), size, ahead };
  return { size, ahead };
}

function timecode(frame, fps) {
  const t = frame / fps;
  const m = Math.floor(t / 60);
  const s = t - m * 60;
  return `${String(m).padStart(2, '0')}:${s.toFixed(2).padStart(5, '0')}`;
}

/** An image URL, decoded before it's used: no blank flash when it's swapped in. */
async function decoded(url) {
  const img = new Image();
  img.src = url;
  await img.decode().catch(() => {});
  return url;
}

function Scrub({ tl, pos, cached, onPos }) {
  const track = useRef(null);
  const span = tl.last - tl.first + 1;
  const at = (e) => {
    const r = track.current.getBoundingClientRect();
    return clamp(tl.first + Math.floor(((e.clientX - r.left) / r.width) * span), tl.first, tl.last);
  };
  const pct = (f) => `${((f - tl.first) / span) * 100}%`;
  const width = (a, b) => `max(2px, ${((b - a + 1) / span) * 100}%)`;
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
        {cached.map(([a, b]) => (
          <span key={`c${a}`} className="wtf-scrub-cached" style={{ left: pct(a), width: width(a, b) }} />
        ))}
        {tl.gaps.map(([a, b]) => (
          <span key={a} className="wtf-scrub-gap" style={{ left: pct(a), width: width(a, b) }} />
        ))}
        <span className="wtf-scrub-head" style={{ left: `calc(${pct(pos)} + ${50 / span}%)` }} />
      </div>
    </div>
  );
}

/** The picker's spaces in their groups: [[group, [space...]]...]. */
function grouped(spaces) {
  const groups = new Map();
  for (const s of spaces) groups.set(s.group, [...(groups.get(s.group) ?? []), s]);
  return [...groups];
}

/**
 * `item` large. `meta` is its metadata once inspected (dimensions, the
 * colour space set for it);
 * `placeholder` a smaller picture of it to show until the large one lands;
 * `neighbours` the items before and after, fetched ahead. Up and Down (and
 * Left and Right on a still) call `onStep(-1 | 1)`.
 * Keyed by the item's path: each item opens at its default frame, fitted.
 */
export default function Viewer({ item, meta, placeholder, neighbours, onStep, onClose, onColour, at = null, found = null, re = null, transcripts = false, onAiStarted }) {
  const stage = useRef(null);
  const [box, setBox] = useState({ w: 0, h: 0 });
  const [pos, setPos] = useState(null); // frame; null: the item's default
  const [zoom, setZoom] = useState(null); // null: fit; else { s, x, y }
  const [shown, setShown] = useState(null); // { path, pos, url, full }
  const [natural, setNatural] = useState(null); // [w, h] of the picture on screen
  const [error, setError] = useState(null); // { path, pos, text }
  const [loading, setLoading] = useState(false);
  const [session, setSession] = useState(null); // { session, first, last, fps }
  const [playing, setPlaying] = useState(null); // { dir, speed }
  const [cached, setCached] = useState([]); // frames in RAM, [[a, b], ...]
  const [rate, setRate] = useState(null); // frames shown per second while playing
  const [spaces, setSpaces] = useState([]);
  const [colour, setColour] = useState(undefined); // set here; undefined: as the metadata says
  const [look, setLook] = useState(0); // bumped when it changes: every picture is made again
  const [vol, setVol] = useState(savedVolume);
  const dir = useRef(1); // the way frames were last stepped or played
  const panning = useRef(null);
  const frames = useRef(new Map()); // frame → Promise<{ url, release }>, oldest first

  const tl = timeline(item, session, meta, at);
  const { tx, rename, offer, ask } = useTranscript(item, transcripts, onAiStarted);
  const [txOpen, setTxOpen] = useState(true);
  const audioOnly = item.media === 'audio';
  const hasSound = audioOnly || !!meta?.video?.audio;
  const frame = tl ? clamp(pos ?? tl.start, tl.first, tl.last) : null;
  const frameRef = useRef(frame);
  frameRef.current = frame;
  const current = shown && shown.path === item.path ? shown : null;
  // The session for the pictures as they're shown now; the old one keeps
  // the timeline up while the next opens.
  const live = session && session.look === look ? session : null;

  // Every pixel's worth: the metadata's size, else what the picture holds.
  const dims = meta?.dims ?? natural;
  const [W, H] = dims ?? [16, 9];
  const fitS = box.w && box.h ? Math.min((box.w - MARGIN * 2) / W, (box.h - MARGIN * 2) / H, 1) : 1;
  const fit = { s: Math.max(fitS, 0.01), x: (box.w - W * fitS) / 2, y: (box.h - H * fitS) / 2 };
  const t = zoom ?? fit;
  // Large holds this share of the pixels; zoomed past it, ask for them all.
  // A file no bigger than Large has nothing more to give (most video).
  // Without its size, a picture Large-sized may have been scaled down.
  // Not while playing: the RAM frames are what plays.
  const largeShare = meta?.dims ? Math.min(1, LARGE_PX / Math.max(W, H)) : 1;
  const maybeScaled = !meta?.dims && !!natural && Math.max(...natural) >= LARGE_PX;
  const wantFull = !!item.thumb && !playing && !audioOnly && (largeShare < 1 || maybeScaled) && t.s > largeShare + 1e-3;

  useLayoutEffect(() => {
    const el = stage.current;
    // Measured before the first paint, so it opens fitted, not jumping.
    const r = el.getBoundingClientRect();
    setBox({ w: r.width, h: r.height });
    const ro = new ResizeObserver(([e]) => setBox({ w: e.contentRect.width, h: e.contentRect.height }));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  useEffect(() => {
    api.colourSpaces().then(setSpaces, () => {});
  }, []);

  useEffect(() => {
    api.audioVolume(vol.volume, vol.muted).catch(() => {});
    try { localStorage.setItem(VOLUME_KEY, JSON.stringify(vol)); } catch { /* not kept */ }
  }, [vol]);

  // A video or sequence: open its playback session, so its frames start
  // filling RAM from the default frame (or where the head is, when the
  // colour space changed: the frames in RAM are of the old look).
  useEffect(() => {
    if (!playable(item)) return undefined;
    let on = true;
    const s = item.seq;
    // After a change of look, carry on from where the head is.
    const here = look ? frameRef.current : null;
    const opts = s ? { first: s.first, last: s.last, head: here ?? thumbFrame(item) } : { head: here };
    api.playOpen(item, opts).then(
      (o) => on && setSession({ ...o, look }),
      (e) => on && setError({ path: item.path, pos: null, text: message(e) }),
    );
    const held = frames.current;
    return () => {
      on = false;
      api.playClose(false).catch(() => {});
      for (const p of held.values()) p.then((f) => f.release(), () => {});
      held.clear();
    };
    // Keyed by item: once, and again for each look.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [look]);

  /** Say what the pixels are (a space's name; '' for what the file says). */
  const choose = (name) => {
    const space = name || null;
    setColour(space);
    setPlaying(null);
    api.colourSet(item, space).then(
      () => {
        setLook((l) => l + 1);
        onColour?.();
      },
      (e) => setError({ path: item.path, pos: null, text: message(e) }),
    );
  };

  /** Frame `f` from RAM, decoded, kept for the next few asks. */
  const getFrame = useCallback((f, ahead = false) => {
    const held = frames.current;
    if (held.has(f)) {
      const p = held.get(f);
      held.delete(f); // most recent last
      held.set(f, p);
      return p;
    }
    const p = api.playFrame(session.session, f, ahead).then(async (fr) => ({ ...fr, url: await decoded(fr.url) }));
    // A guess that came too early, or a closed session: ask again later.
    p.catch((e) => { if (['not yet', 'closed'].includes(message(e)) && held.get(f) === p) held.delete(f); });
    held.set(f, p);
    for (const [k, old] of held) {
      if (held.size <= KEEP) break;
      if (k === frameRef.current) continue;
      held.delete(k);
      old.then((x) => x.release(), () => {});
    }
    return p;
  }, [session]);

  useEffect(() => {
    if (!session) return undefined;
    let live = true;
    const poll = () => api.playCached(session.session).then((r) => live && setCached(r), () => {});
    poll();
    const id = setInterval(poll, 400);
    return () => { live = false; clearInterval(id); };
  }, [session]);

  // Fetch what's on screen while paused. The old picture stays up meanwhile.
  const size = wantFull ? 'full' : 'large';
  let wantKey = null;
  if (item.thumb && !playing) {
    if (!playable(item)) wantKey = `still|${size}|${look}`;
    else if (live) wantKey = `${live.session}|${frame}|${size}`;
  }
  useEffect(() => {
    if (!wantKey) return undefined;
    if (current && current.pos === frame && current.full === (size === 'full') && current.look === look) return undefined;
    let on = true;
    const at = { path: item.path, pos: frame, look };
    setLoading(true);
    const got = size === 'large' && live
      ? getFrame(frame).then((f) => f.url)
      : api.viewFrame(item, request(item, tl, live ? frame : null, size)).then(decoded);
    got.then(
      (url) => {
        if (!on) return;
        setShown({ ...at, url, full: size === 'full' });
        setError(null);
        setLoading(false);
      },
      (e) => {
        if (!on || message(e) === 'superseded') return;
        setError({ ...at, text: message(e) });
        setLoading(false);
      },
    );
    return () => { on = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [wantKey]);

  // Paused on a frame: the next ones the way frames are going, and the
  // items either side, so a step lands on something already made.
  useEffect(() => {
    if (!current || current.full || playing) return;
    if (live && tl) {
      for (let i = 1, f = frame; i <= AHEAD; i++) {
        f += dir.current;
        if (f < tl.first || f > tl.last) break;
        if (!inGap(tl.gaps, f)) getFrame(f, true).catch(() => {});
      }
    }
    // A neighbour's default frame: a still's or a sequence's goes to the
    // disk cache, where its playback reads it from (a video plays from its
    // own reader, so there's nothing to fetch for it).
    for (const n of neighbours) {
      if (n?.thumb && !(n.media === 'video' && !n.seq)) {
        api.viewFrame(n, request(n, null, null, 'large', true)).catch(() => {});
      }
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [current?.url]);

  // Playing: show the frame the clock says, dropping frames when they
  // arrive late, looping at either end; the core hears where the head is.
  // With sound (1x forward), the clock is the sound's: the pictures wait
  // for it to start, and follow it while it advances (past its end, the
  // wall's clock carries on from where it got).
  useEffect(() => {
    if (!playing || !tl || (!live && !audioOnly)) return undefined;
    const { first, last, fps } = tl;
    const span = last - first + 1;
    const wrap = (f) => first + ((((f - first) % span) + span) % span);
    const t0 = performance.now();
    dir.current = playing.dir;
    if (live) api.playSteer(live.session, playing.dir, frameRef.current).catch(() => {});
    let raf = 0;
    let stopped = false;
    let busy = false;
    let at = frameRef.current;
    let count = 0;
    let since = t0;
    let steered = t0;
    // Where the clock runs from: frame `f` at time `t`. With sound, moved
    // to each new reading of it.
    let anchor = { f: frameRef.current, t: t0 };
    let sound = hasSound && playing.dir > 0 && playing.speed === 1;
    let heard = null; // the last reading: seconds into the file
    let waiting = sound; // for the sound's first samples
    let reading = false;
    let read = t0;
    let gen = 0;
    const startSound = (f, now) => {
      const mine = ++gen;
      anchor = { f, t: now };
      heard = null;
      waiting = true;
      // Both timelines count from the file's start: frame f is at f / fps.
      api.audioPlay(item, f / fps).catch((e) => {
        if (mine !== gen) return;
        console.warn('sound', e);
        sound = false;
        waiting = false;
        anchor = { f, t: performance.now() };
      });
    };
    if (sound) startSound(anchor.f, t0);
    const tick = (now) => {
      if (stopped) return;
      if (sound && !reading && now - read >= CLOCK_MS) {
        reading = true;
        read = now;
        const mine = gen;
        api.audioClock().then((s) => {
          if (stopped || mine !== gen || s == null) return;
          // Advancing: the sound is playing, so the pictures go by it.
          if (heard != null && s > heard + 1e-4) {
            anchor = { f: s * fps, t: performance.now() };
            waiting = false;
          }
          heard = s;
        }, () => {}).finally(() => { reading = false; });
      }
      if (waiting && now - anchor.t > SOUND_WAIT_MS) {
        waiting = false; // it's not coming: go on without it
        anchor = { f: anchor.f, t: now };
      }
      let raw = Math.floor(waiting
        ? anchor.f
        : anchor.f + playing.dir * ((now - anchor.t) / 1000) * fps * playing.speed);
      if (sound && raw > last) {
        // The end: round again, the sound from the start too.
        startSound(first, now);
        raw = first;
      }
      const target = wrap(raw);
      if (audioOnly) {
        if (target !== at) {
          at = target;
          setPos(target);
        }
      } else if (!busy && target !== at) {
        busy = true;
        for (let i = 1; i <= AHEAD_PLAYING; i++) getFrame(wrap(target + playing.dir * i), true).catch(() => {});
        getFrame(target).then(
          (f) => {
            if (stopped) return;
            setShown({ path: item.path, pos: target, url: f.url, full: false, look });
            setError(null);
            count += 1;
          },
          (e) => !stopped && setError({ path: item.path, pos: target, text: message(e) }),
        ).finally(() => {
          busy = false;
          at = target;
          if (!stopped) setPos(target);
        });
      }
      if (live && now - steered >= STEER_MS) {
        steered = now;
        api.playSteer(live.session, playing.dir, at).catch(() => {});
      }
      if (!audioOnly && now - since >= 1000) {
        setRate((count * 1000) / (now - since));
        count = 0;
        since = now;
      }
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => {
      stopped = true;
      cancelAnimationFrame(raf);
      setRate(null);
      if (sound) api.audioStop().catch(() => {});
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [playing, session, audioOnly && !!tl]);

  /** The head moves by hand: playback stops, and the core fills from there, the new way. */
  const moveTo = useCallback((f, way) => {
    setPlaying(null);
    // Said outright: a frame fetched ahead earlier loads without moving it.
    if (session) api.playSteer(session.session, way, f).catch(() => {});
    dir.current = way;
    setPos(f);
  }, [session]);

  const step = useCallback((by) => {
    if (!tl) {
      onStep(by > 0 ? 1 : -1);
      return;
    }
    moveTo(clamp(frame + by * (tl.step ?? 1), tl.first, tl.last), by > 0 ? 1 : -1);
  }, [tl, frame, onStep, moveTo]);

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
    const canPlay = (!!live || audioOnly) && !!tl;
    // L / J: play that way; again, faster. K: play or pause.
    const faster = (way) => setPlaying((p) => (p && p.dir === way
      ? { dir: way, speed: Math.min(p.speed * 2, MAX_SPEED) }
      : { dir: way, speed: 1 }));
    const onKey = (e) => {
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      const k = e.key.length === 1 ? e.key.toLowerCase() : e.key;
      let done = true;
      if (k === ' ' || k === 'Escape') onClose();
      else if (k === 'ArrowUp') onStep(-1);
      else if (k === 'ArrowDown') onStep(1);
      else if (k === 'ArrowLeft') step(e.shiftKey ? -10 : -1);
      else if (k === 'ArrowRight') step(e.shiftKey ? 10 : 1);
      else if (k === 'Home' && tl) moveTo(tl.first, 1);
      else if (k === 'End' && tl) moveTo(tl.last, -1);
      else if (k === 'k' && canPlay) setPlaying((p) => (p ? null : { dir: 1, speed: 1 }));
      else if (k === 'l' && canPlay) faster(1);
      else if (k === 'j' && canPlay) faster(-1);
      else if (k === 'm' && hasSound) setVol((v) => ({ ...v, muted: !v.muted }));
      else if (k === 't' && tx) setTxOpen((o) => !o);
      else if (k === 't' && offer && !offer.off) ask();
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
  }, [onClose, onStep, step, moveTo, tl, live, audioOnly, hasSound, zoomTo, t.s, tx, offer, ask]);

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
  const chosen = (colour === undefined ? meta?.colour : colour) ?? '';
  const err = error && error.path === item.path && (error.pos === frame || error.pos === null) ? error.text : null;
  const zoomText = `${zoom ? '' : 'Fit · '}${Math.round(t.s * 100)}%`;
  let frameText = null;
  if (tl && item.seq) frameText = `${frame} of ${tl.first}–${tl.last}`;
  else if (tl && audioOnly) frameText = `${timecode(frame, tl.fps)} of ${timecode(tl.last + 1, tl.fps)}`;
  else if (tl) frameText = `${thousands(frame)} of 0–${thousands(tl.last)} · ${timecode(frame, tl.fps)}`;
  let playText = null;
  if (playing) {
    playText = `${playing.dir > 0 ? '▶' : '◀'} ${playing.speed}×`;
    if (rate != null && !audioOnly) playText += ` · ${rate.toFixed(1)} of ${(tl.fps * playing.speed).toFixed(playing.speed === 1 && Number.isInteger(tl.fps) ? 0 : 1)} fps`;
  }
  const keys = [
    tl ? (audioOnly ? '← → 1 s' : '← → frame') : null,
    tl && (session || audioOnly) ? 'K play · J L back/fwd' : null,
    hasSound ? 'M mute' : null,
    '↑ ↓ item',
    url ? '1 100% · 0 fit' : null,
    'Space close',
  ].filter(Boolean).join(' · ');

  return (
    <div className="wtf-viewer" role="dialog" aria-label={`${item.name}, large`}>
      <div className="wtf-viewer-main">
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
        {audioOnly && tl && url && (
          <div
            className="wtf-viewer-playhead"
            style={{ left: t.x + ((frame - tl.first) / (tl.last - tl.first + 1)) * W * t.s, top: t.y, height: H * t.s }}
          />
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
      {tx && txOpen && (
        <Transcript
          found={found}
          re={re}
          transcript={tx}
          now={tl && frame != null ? (frame - tl.first) / tl.fps : null}
          onSeek={(s) => tl && moveTo(clamp(tl.first + Math.round(s * tl.fps), tl.first, tl.last), 1)}
          onRename={rename}
        />
      )}
      </div>
      {tl && <Scrub tl={tl} pos={frame} cached={cached} onPos={(f) => moveTo(f, f >= frame ? 1 : -1)} />}
      <div className="wtf-viewer-bar">
        <span className="wtf-viewer-name" title={item.path}>{item.name}</span>
        {frameText && <span className="mono">{frameText}</span>}
        {playText && <span className="mono wtf-viewer-play">{playText}</span>}
        {dims && !audioOnly && <span className="mono dim">{`${dims[0]} × ${dims[1]}`}</span>}
        {url && <span className="mono">{zoomText}</span>}
        {loading && <span className="wtf-spinner" aria-label={wantFull ? 'Loading full resolution' : 'Loading'} />}
        {!loading && current?.full && <span className="wtf-viewer-tag" title="Every pixel of the file">Full</span>}
        {hasSound && (
          <span className="wtf-viewer-volume">
            <button
              type="button"
              className="wtf-icon-btn"
              title={vol.muted ? 'Unmute (M)' : 'Mute (M)'}
              aria-pressed={vol.muted}
              onClick={() => setVol((v) => ({ ...v, muted: !v.muted }))}
            >
              {vol.muted || vol.volume === 0
                ? <VolumeX size={14} strokeWidth={1.8} aria-hidden="true" />
                : <Volume2 size={14} strokeWidth={1.8} aria-hidden="true" />}
            </button>
            <input
              type="range"
              min="0"
              max="1"
              step="0.01"
              value={vol.muted ? 0 : vol.volume}
              aria-label="Volume"
              title={`Volume ${Math.round(vol.volume * 100)}%`}
              onChange={(e) => setVol({ volume: Number(e.target.value), muted: false })}
              onPointerUp={(e) => e.currentTarget.blur()}
            />
          </span>
        )}
        {item.thumb && !audioOnly && spaces.length > 0 && (
          <label className="wtf-viewer-colour" title="What this item's pixels are, for showing it through the colour view">
            <span className="dim">Input</span>
            <select
              className={chosen ? 'set' : ''}
              value={chosen}
              onChange={(e) => {
                choose(e.target.value);
                e.currentTarget.blur(); // the viewer's keys are the arrows' again
              }}
            >
              <option value="">{`Auto · ${meta?.colourAuto ?? '…'}`}</option>
              {grouped(spaces).map(([group, list]) => (
                <optgroup key={group} label={group}>
                  {list.map((s) => <option key={s.name} value={s.name}>{s.label}</option>)}
                </optgroup>
              ))}
            </select>
          </label>
        )}
        {offer && (
          <button
            type="button"
            className="wtf-viewer-tag wtf-viewer-txbtn"
            title={offer.title}
            disabled={offer.off}
            onClick={(e) => { ask(); setTxOpen(true); e.currentTarget.blur(); }}
          >
            {offer.label}
          </button>
        )}
        {tx && (
          <button
            type="button"
            className={`wtf-viewer-tag wtf-viewer-txbtn${txOpen ? ' on' : ''}`}
            title={txOpen ? 'Hide the transcript (T)' : 'Show the transcript (T)'}
            aria-pressed={txOpen}
            onClick={(e) => { setTxOpen((o) => !o); e.currentTarget.blur(); }}
          >
            Transcript
          </button>
        )}
        <span className="wtf-viewer-keys dim">{keys}</span>
      </div>
    </div>
  );
}
