// Hover-scrub (M6): moving the mouse across a video's or sequence's
// picture shows the frame at that point. Each clip has SAMPLES evenly
// spaced frames (`view::sample` on the Rust side), made at the size of the
// picture they stand in for and kept in the disk cache, so a clip scrubbed
// once is instant from then on. Nothing is made until a hover: the sample
// under the cursor first, then the rest of the clip's, nearest first.
import { useEffect, useRef, useState } from 'react';
import * as api from './api.js';

export const SAMPLES = 20;

/** A video or a sequence with a picture: what plays, and what scrubs. */
export const playable = (item) => !!item?.thumb && (!!item.seq || item.media === 'video');

// The samples asked for so far, by clip and size: k -> { url, frame } once
// made, { error } when it has no picture. The poster's URL is in the key:
// it changes when the file does (the cache key holds its mtime).
const strips = new Map();
const STRIPS_KEPT = 300;

function stripOf(item, size, poster) {
  const s = item.seq;
  const key = [size, item.path, poster ?? '', s ? `${s.first}-${s.last}-${s.count}` : ''].join('\n');
  let strip = strips.get(key);
  if (strip) {
    strips.delete(key);
  } else {
    strip = { made: new Map(), pending: new Map() };
    if (strips.size >= STRIPS_KEPT) strips.delete(strips.keys().next().value);
  }
  strips.set(key, strip);
  return strip;
}

function ask(item, size, strip, k, ahead) {
  const was = strip.pending.get(k);
  // One for the cursor beats one queued ahead: ask again, in front.
  if (was && (was.ahead === false || ahead)) return was.promise;
  const promise = api.scrubFrame(item, { sample: k, samples: SAMPLES, size, ahead })
    .then((r) => { strip.made.set(k, r); return r; })
    .catch((e) => {
      const why = String(e?.message ?? e);
      // Superseded: another clip took the queue; ask again next hover.
      if (why !== 'superseded') strip.made.set(k, { error: why });
      return null;
    })
    .finally(() => { if (strip.pending.get(k)?.promise === promise) strip.pending.delete(k); });
  strip.pending.set(k, { ahead, promise });
  return promise;
}

/**
 * Scrub `item`'s picture by hovering it, at `size` ('grid' or 'preview').
 * `poster` is the picture's URL when there is one; no scrub until there is
 * (a file too big for the share's size limit has none either). Returns the
 * mouse handlers for the picture's box, the sample under the cursor (`at`,
 * 0..SAMPLES-1, or null), and the picture to show over the poster (`url`,
 * the nearest sample made so far, or null).
 */
export function useScrub(item, size, poster) {
  const on = !!poster && playable(item);
  const [at, setAt] = useState(null);
  const [shown, setShown] = useState(null);
  const live = useRef({ at: null, warmed: false });

  // A different item, or one that changed on disk: start over.
  useEffect(() => {
    live.current = { at: null, warmed: false };
    setAt(null);
    setShown(null);
  }, [item, poster]);

  useEffect(() => {
    if (at == null || !on) return;
    const strip = stripOf(item, size, poster);
    const show = (r) => { if (r?.url && live.current.at === at) setShown(r.url); };
    const have = strip.made.get(at);
    if (have) show(have);
    else ask(item, size, strip, at, false).then(show);
    if (!live.current.warmed) {
      live.current.warmed = true;
      const rest = [...Array(SAMPLES).keys()]
        .filter((k) => k !== at && !strip.made.has(k))
        .sort((a, b) => Math.abs(a - at) - Math.abs(b - at));
      for (const k of rest) ask(item, size, strip, k, true);
    }
  }, [at, on, item, size, poster]);

  if (!on) return { handlers: {}, at: null, url: null };
  const handlers = {
    onMouseMove(e) {
      const r = e.currentTarget.getBoundingClientRect();
      if (r.width <= 0) return;
      const k = Math.min(SAMPLES - 1, Math.max(0, Math.floor(((e.clientX - r.left) / r.width) * SAMPLES)));
      if (k !== live.current.at) {
        live.current.at = k;
        setAt(k);
      }
    },
    onMouseLeave() {
      live.current = { at: null, warmed: false };
      setAt(null);
      setShown(null);
    },
  };
  return { handlers, at, url: at == null ? null : shown };
}
