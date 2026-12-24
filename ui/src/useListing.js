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

/** What identifies an item across two listings of a folder: slots don't. */
const itemKey = (item) => `${item.kind}\u0000${item.name}`;

/**
 * The open folder. `items` are in slot order, the core's arrival order, so a
 * batch's `start` is always items.length and an update replaces a slot in
 * place. Slots are the identity the selection uses: a sequence's name and
 * first-frame path can change while it streams in, its slot can't.
 *
 * Per slot, as they arrive: `thumbs` (grid) and `previews` (detail panel),
 * each { state: 'ok' | 'failed' | 'skipped', url, source, reason, stale },
 * and `metas` ({ ...meta, stale }). An entry whose `source` differs from the
 * item's current `thumb` is for another file (the sequence grew) and counts
 * as missing. A `stale` one is carried over from before a refresh: shown
 * until its replacement arrives, but asked for again, because the file may
 * have been rewritten under the same name.
 *
 * `refresh()` lists the open folder again in place: the old items stay on
 * screen until the new listing is complete, then everything moves to the new
 * slots in one go, and `onRemap(slotMap)` lets the caller move its own
 * slot-keyed state (the selection). A `changed` event from the core (the
 * folder changed on disk) does the same by itself.
 */
export function useListing({ onError, onRemap }) {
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
  // The folder on screen, whether a listing of it is still running, and
  // whether another is owed (it changed meanwhile).
  const dir = useRef(null);
  const busy = useRef(false);
  const owed = useRef(false);
  // While held (a rename is being typed), changes wait: a refresh would
  // move the slot out from under the text field.
  const held = useRef(false);
  const callbacks = useRef({});
  callbacks.current = { onError, onRemap };

  const repaint = useCallback(() => {
    thumbTimer.current ??= setTimeout(() => {
      thumbTimer.current = null;
      tick();
    }, THUMB_MS);
  }, []);

  /**
   * List `path`. With `keep`, the current items stay up until the new
   * listing is done (a refresh); otherwise the view clears at once.
   */
  const list = useCallback(async (path, { keep = false } = {}) => {
    const mine = ++token.current;
    clearTimeout(timer.current);
    timer.current = null;
    busy.current = true;
    owed.current = false;
    // Where batches go: the live list, or a staging list for a refresh.
    let target = [];
    // done/failed came; on a small folder that can be before openDir returns.
    let finished = false;
    let pendingCwd = null;
    const maps = { thumbs: new Map(), previews: new Map(), metas: new Map(), forced: new Set() };
    const install = () => {
      items.current = target;
      thumbs.current = maps.thumbs;
      previews.current = maps.previews;
      metas.current = maps.metas;
      forced.current = maps.forced;
    };
    if (!keep) {
      install();
      bump();
      setStatus({ state: 'listing' });
    }
    const flush = () => {
      clearTimeout(timer.current);
      timer.current = null;
      bump();
    };
    // The refresh is complete: carry slot-keyed state over by item, then
    // show it all at once.
    const swap = () => {
      const old = items.current;
      const slotOf = new Map(target.map((it, slot) => [itemKey(it), slot]));
      const remap = (slot) => (old[slot] ? slotOf.get(itemKey(old[slot])) ?? null : null);
      const carry = (from, to) => {
        for (const [slot, v] of from) {
          const n = remap(slot);
          if (n != null && !to.has(n)) to.set(n, { ...v, stale: true });
        }
      };
      carry(thumbs.current, maps.thumbs);
      carry(previews.current, maps.previews);
      carry(metas.current, maps.metas);
      for (const slot of forced.current) {
        const n = remap(slot);
        if (n != null) maps.forced.add(n);
      }
      install();
      // The new request's thumbnails and inspection go out under the new
      // req, so it only reaches the UI now that the slots match it.
      if (pendingCwd) setCwd(pendingCwd);
      callbacks.current.onRemap?.(remap);
    };
    const onEvent = (ev) => {
      if (mine !== token.current) return; // a folder we've already left
      switch (ev.type) {
        case 'batch': {
          if (ev.start !== target.length) console.warn('batch out of order', ev.start, target.length);
          target.push(...ev.added);
          for (const [slot, item] of ev.updated) target[slot] = item;
          if (!keep) timer.current ??= setTimeout(flush, RESORT_MS);
          break;
        }
        case 'done':
          finished = true;
          busy.current = false;
          if (keep) swap();
          flush();
          setStatus({ state: 'done', stats: ev.stats, elapsedMs: ev.elapsedMs, errors: ev.errors });
          if (owed.current && !held.current) relistRef.current();
          break;
        case 'failed':
          // A folder that's gone (deleted, unmounted) clears, refresh or not.
          finished = true;
          busy.current = false;
          if (keep) {
            install();
            if (pendingCwd) setCwd(pendingCwd);
          }
          flush();
          setStatus({ state: 'failed', error: ev.error });
          callbacks.current.onError(`${ev.dir}: ${ev.error}`);
          break;
        case 'changed':
          // One listing at a time, and one more after it if changes came in
          // meanwhile: a render writing frames mustn't keep restarting it.
          if (busy.current || held.current) owed.current = true;
          else relistRef.current();
          break;
        case 'meta':
          maps.metas.set(ev.slot, ev.meta);
          repaint();
          break;
        case 'thumb':
        case 'thumbFailed':
        case 'thumbSkipped': {
          const map = ev.size === 'preview' ? maps.previews : maps.thumbs;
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
      if (mine === token.current) {
        dir.current = opened.dir;
        // A refresh's new req goes live at the swap, with its slots.
        if (keep && !finished) pendingCwd = opened;
        else setCwd(opened);
      }
      return opened;
    } catch (e) {
      if (mine === token.current) {
        busy.current = false;
        setStatus({ state: 'failed', error: String(e) });
      }
      throw e;
    }
  }, [repaint]);

  const open = useCallback((path) => list(path), [list]);

  /** List the open folder again, keeping the view until the new one's ready. */
  const refresh = useCallback(() => {
    if (dir.current == null) return Promise.resolve(null);
    return list(dir.current, { keep: true }).catch((e) => callbacks.current.onError(String(e)));
  }, [list]);
  const relistRef = useRef(refresh);
  relistRef.current = refresh;

  /** Hold off automatic refreshes (true), or let the owed one run (false). */
  const hold = useCallback((on) => {
    held.current = on;
    if (!on && owed.current && !busy.current) relistRef.current();
  }, []);

  /** Make a skipped (big, on a share) item's thumbnails anyway. */
  const force = useCallback((slot) => {
    forced.current.add(slot);
    if (thumbs.current.get(slot)?.state === 'skipped') thumbs.current.delete(slot);
    if (previews.current.get(slot)?.state === 'skipped') previews.current.delete(slot);
    tick();
  }, []);

  return { items, version, status, cwd, open, refresh, hold, thumbs, previews, metas, forced, thumbTick, force };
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
