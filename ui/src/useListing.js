import { useCallback, useMemo, useReducer, useRef, useState } from 'react';
import * as api from './api.js';
import { compareItems } from './format.js';

// A big folder arrives in ~50 batches. Re-sorting on every one would sort
// 100k items 50 times, so while a listing streams the view refreshes at most
// this often; the final sort happens on `done`.
const RESORT_MS = 120;
// Thumbnails can land dozens a second; repaint for them at most this often.
// A separate tick from the listing's, so they never trigger a re-sort.
const THUMB_MS = 60;

/**
 * The open folder. `items` are in slot order, the core's arrival order, so a
 * batch's `start` is always items.length and an update replaces a slot in
 * place. Slots are the identity the selection uses: a sequence's name and
 * first-frame path can change while it streams in, its slot can't.
 *
 * Per slot, as they arrive: `thumbs` (grid) and `previews` (detail panel),
 * each { state: 'ok' | 'failed' | 'skipped', url, source, reason }, and
 * `metas`. An entry whose `source` differs from the item's current `thumb`
 * is stale (the sequence grew) and counts as missing.
 */
export function useListing({ onError }) {
  const items = useRef([]);
  const thumbs = useRef(new Map());
  const previews = useRef(new Map());
  const metas = useRef(new Map());
  // Slots whose "Preview" button was pressed: big files on a share.
  const forced = useRef(new Set());
  const [version, bump] = useReducer((x) => x + 1, 0);
  const [thumbTick, tick] = useReducer((x) => x + 1, 0);
  const [status, setStatus] = useState({ state: 'idle' });
  const [cwd, setCwd] = useState(null);
  const token = useRef(0);
  const timer = useRef(null);
  const thumbTimer = useRef(null);

  const repaint = useCallback(() => {
    thumbTimer.current ??= setTimeout(() => {
      thumbTimer.current = null;
      tick();
    }, THUMB_MS);
  }, []);

  const open = useCallback(async (path) => {
    const mine = ++token.current;
    clearTimeout(timer.current);
    timer.current = null;
    items.current = [];
    thumbs.current = new Map();
    previews.current = new Map();
    metas.current = new Map();
    forced.current = new Set();
    bump();
    setStatus({ state: 'listing' });
    const flush = () => {
      clearTimeout(timer.current);
      timer.current = null;
      bump();
    };
    const onEvent = (ev) => {
      if (mine !== token.current) return; // a folder we've already left
      switch (ev.type) {
        case 'batch': {
          const list = items.current;
          if (ev.start !== list.length) console.warn('batch out of order', ev.start, list.length);
          list.push(...ev.added);
          for (const [slot, item] of ev.updated) list[slot] = item;
          timer.current ??= setTimeout(flush, RESORT_MS);
          break;
        }
        case 'done':
          flush();
          setStatus({ state: 'done', stats: ev.stats, elapsedMs: ev.elapsedMs, errors: ev.errors });
          break;
        case 'failed':
          flush();
          setStatus({ state: 'failed', error: ev.error });
          onError(`${ev.dir}: ${ev.error}`);
          break;
        case 'meta':
          metas.current.set(ev.slot, ev.meta);
          repaint();
          break;
        case 'thumb':
        case 'thumbFailed':
        case 'thumbSkipped': {
          const map = ev.size === 'preview' ? previews.current : thumbs.current;
          const state = { thumb: 'ok', thumbFailed: 'failed', thumbSkipped: 'skipped' }[ev.type];
          map.set(ev.slot, {
            state, source: ev.source, reason: ev.reason, url: state === 'ok' ? api.imageUrl(ev.file) : null,
          });
          repaint();
          break;
        }
        default:
      }
    };
    try {
      const opened = await api.openDir(path, onEvent);
      if (mine === token.current) setCwd(opened);
      return opened;
    } catch (e) {
      if (mine === token.current) setStatus({ state: 'failed', error: String(e) });
      throw e;
    }
  }, [onError, repaint]);

  /** Make a skipped (big, on a share) item's thumbnails anyway. */
  const force = useCallback((slot) => {
    forced.current.add(slot);
    if (thumbs.current.get(slot)?.state === 'skipped') thumbs.current.delete(slot);
    if (previews.current.get(slot)?.state === 'skipped') previews.current.delete(slot);
    tick();
  }, []);

  return { items, version, status, cwd, open, thumbs, previews, metas, forced, thumbTick, force };
}

/** The entry in a thumbs/previews map if it's for the item's current source. */
export function current(map, slot, item) {
  const t = map.get(slot);
  return t && item?.thumb && t.source === item.thumb ? t : null;
}

/** Slots to show, in browser order: hidden files filtered, folders first. */
export function useView(items, version, showHidden) {
  return useMemo(() => {
    const list = items.current;
    const slots = [];
    for (let i = 0; i < list.length; i++) if (showHidden || !list[i].hidden) slots.push(i);
    slots.sort((a, b) => compareItems(list[a], list[b]));
    return slots;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [items, version, showHidden]);
}
