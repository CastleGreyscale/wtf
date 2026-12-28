// Filtering and sorting the open folder (or a search's results): which items
// show, and in what order. Names, types and frames come with the listing;
// dates and sizes don't (it never stats, to be quick on a share), so they're
// read only while a filter or the sort needs them (useStats).
import { useEffect, useRef, useState } from 'react';
import * as api from './api.js';
import { compareItems, typeText } from './format.js';

export const NO_FILTER = Object.freeze({ text: '', types: [], ext: '', missing: false, date: '', size: '' });
export const BY_NAME = Object.freeze({ by: 'name', desc: false });
/** A search's results as they came: best first. */
export const BY_MATCH = Object.freeze({ by: 'match', desc: false });

export const TYPES = [
  ['dir', 'Folders'], ['seq', 'Sequences'], ['image', 'Images'], ['video', 'Video'], ['audio', 'Audio'],
  ['scene', 'Scenes'], ['other', 'Other'],
];
const DAY = 86400e3;
const midnight = (now) => new Date(now).setHours(0, 0, 0, 0);
/** Changed since: value, label, the earliest time it takes. */
export const DATES = [
  ['today', 'Today', midnight],
  ['week', 'Last 7 days', (now) => midnight(now) - 6 * DAY],
  ['month', 'Last 30 days', (now) => midnight(now) - 29 * DAY],
  ['year', 'Last 12 months', (now) => midnight(now) - 364 * DAY],
];
const MB = 1024 ** 2;
/** Value, label, from (inclusive), to (not). */
export const SIZES = [
  ['s', 'Under 1 MB', 0, MB],
  ['m', '1 to 100 MB', MB, 100 * MB],
  ['l', '100 MB to 1 GB', 100 * MB, 1024 * MB],
  ['xl', 'Over 1 GB', 1024 * MB, Infinity],
];
export const SORTS = [['name', 'Name'], ['type', 'Type'], ['date', 'Date modified'], ['size', 'Size']];
/** Picking a sort: newest and biggest first, names from A; picked again, the other way. */
export const sortBy = (cur, by) => (cur.by === by ? { by, desc: !cur.desc } : { by, desc: by === 'date' || by === 'size' });

export const typeOf = (item) => (item.kind === 'file' ? item.media : item.kind);
const extOf = (item) => (item.kind === 'dir' ? '' : (item.ext ?? '').toLowerCase());
export const isOn = (f) => !!(f.text.trim() || f.types.length || f.ext || f.missing || f.date || f.size);
export const needsStats = (f, sort) => !!(f.date || f.size) || sort.by === 'date' || sort.by === 'size';

/** Does `item` pass `f`? `stat` ({ size, ms }) once read; an item isn't shown on a guess. */
export function passes(item, f, stat, now = Date.now()) {
  const name = item.name.toLowerCase();
  if (!f.text.toLowerCase().split(/\s+/).every((w) => name.includes(w))) return false;
  if (f.types.length && !f.types.includes(typeOf(item))) return false;
  if (f.ext && extOf(item) !== f.ext) return false;
  if (f.missing && !item.seq?.missing) return false;
  if (f.date) {
    const since = DATES.find(([v]) => v === f.date)[2](now);
    if (!(stat?.ms >= since)) return false;
  }
  if (f.size) {
    const [, , from, to] = SIZES.find(([v]) => v === f.size);
    if (stat?.size == null || stat.size < from || stat.size >= to) return false;
  }
  return true;
}

/** Compare for `sort`: folders first whichever way, what isn't known last, ties by name. */
export function comparer(sort, statOf) {
  const way = sort.desc ? -1 : 1;
  const value = {
    type: (i) => typeText(i),
    date: (i) => statOf(i)?.ms ?? null,
    size: (i) => statOf(i)?.size ?? null,
  }[sort.by];
  return (a, b) => {
    const dirs = (b.kind === 'dir') - (a.kind === 'dir');
    if (dirs) return dirs;
    if (!value) return way * compareItems(a, b);
    const x = value(a);
    const y = value(b);
    if (x == null || y == null) return (x == null) - (y == null) || compareItems(a, b);
    return (x < y ? -way : x > y ? way : 0) || compareItems(a, b);
  };
}

/** What there is to filter by among `list`: how many of each type and extension, and with frames missing. */
export function counts(list) {
  const types = new Map();
  const exts = new Map();
  let missing = 0;
  for (const i of list) {
    types.set(typeOf(i), (types.get(typeOf(i)) ?? 0) + 1);
    const e = extOf(i);
    if (e) exts.set(e, (exts.get(e) ?? 0) + 1);
    if (i.seq?.missing) missing += 1;
  }
  return { types, exts: [...exts].sort((a, b) => a[0].localeCompare(b[0])), missing };
}

/** The file whose date and size stand for `item`: a sequence's last frame. */
export function statPath(item) {
  const s = item.seq;
  if (!s) return item.path;
  const sep = s.dir.includes('\\') ? '\\' : '/';
  return `${s.dir.replace(/[\\/]$/, '')}${sep}${s.prefix}${String(s.last).padStart(s.padding, '0')}.${item.ext}`;
}

const CHUNK = 500;

/**
 * Dates and sizes of the listed items, read while `needed` and again when
 * the listing is (`req`); the last ones known stand meanwhile. A sequence's
 * size is its last frame's times its frames. `ready`: the listing is in.
 * `known` is the ref to what's been read, for a tab to keep and put back.
 */
export function useStats({ items, req, ready, needed, place }) {
  const known = useRef({ place: null, map: new Map() });
  const [tick, setTick] = useState(0);
  const [reading, setReading] = useState(false);
  if (known.current.place !== place) known.current = { place, map: new Map() };
  useEffect(() => {
    if (!needed || !ready) return undefined;
    let live = true;
    const { map } = known.current;
    const list = items.current.slice();
    (async () => {
      setReading(true);
      for (let i = 0; live && i < list.length; i += CHUNK) {
        const part = list.slice(i, i + CHUNK);
        const got = await api.fileStats(part.map(statPath)).catch(() => []);
        if (!live) return;
        part.forEach((item, n) => {
          const s = got[n];
          if (!s) map.delete(item.path);
          else map.set(item.path, { size: item.kind === 'dir' ? null : s[0] * (item.seq?.count ?? 1), ms: s[1] });
        });
        setTick((t) => t + 1);
      }
      if (live) setReading(false);
    })();
    return () => {
      live = false;
      setReading(false);
    };
  }, [items, req, ready, needed, place]);
  return { statOf: (item) => known.current.map.get(item.path), tick, reading, known };
}
