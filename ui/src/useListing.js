import { useCallback, useMemo, useReducer, useRef, useState } from 'react';
import * as api from './api.js';
import { compareItems } from './format.js';

// A big folder arrives in ~50 batches. Re-sorting on every one would sort
// 100k items 50 times, so while a listing streams the view refreshes at most
// this often; the final sort happens on `done`.
const RESORT_MS = 120;

/**
 * The open folder. `items` are in slot order, the core's arrival order, so a
 * batch's `start` is always items.length and an update replaces a slot in
 * place. Slots are the identity the selection uses: a sequence's name and
 * first-frame path can change while it streams in, its slot can't.
 */
export function useListing({ onError }) {
  const items = useRef([]);
  const [version, bump] = useReducer((x) => x + 1, 0);
  const [status, setStatus] = useState({ state: 'idle' });
  const [cwd, setCwd] = useState(null);
  const token = useRef(0);
  const timer = useRef(null);

  const open = useCallback(async (path) => {
    const mine = ++token.current;
    clearTimeout(timer.current);
    timer.current = null;
    items.current = [];
    bump();
    setStatus({ state: 'listing' });
    const flush = () => {
      clearTimeout(timer.current);
      timer.current = null;
      bump();
    };
    const onEvent = (ev) => {
      if (mine !== token.current) return; // a folder we've already left
      if (ev.type === 'batch') {
        const list = items.current;
        if (ev.start !== list.length) console.warn('batch out of order', ev.start, list.length);
        list.push(...ev.added);
        for (const [slot, item] of ev.updated) list[slot] = item;
        timer.current ??= setTimeout(flush, RESORT_MS);
      } else if (ev.type === 'done') {
        flush();
        setStatus({ state: 'done', stats: ev.stats, elapsedMs: ev.elapsedMs, errors: ev.errors });
      } else if (ev.type === 'failed') {
        flush();
        setStatus({ state: 'failed', error: ev.error });
        onError(`${ev.dir}: ${ev.error}`);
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
  }, [onError]);

  return { items, version, status, cwd, open };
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
