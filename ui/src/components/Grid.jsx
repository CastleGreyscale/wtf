import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useVirtualizer } from '@tanstack/react-virtual';
import { CircleCheck, TriangleAlert } from 'lucide-react';
import ItemIcon from './ItemIcon.jsx';
import Marked from './Marked.jsx';
import RenameField from './RenameField.jsx';
import { excerpt } from '../marks.js';
import * as api from '../api.js';
import { current } from '../useListing.js';
import { thousands, typeText } from '../format.js';
import { SAMPLES, useScrub } from '../scrub.js';

// Cell box (CSS .wtf-cell): a 176x99 well, 16:9 since most of what we browse
// is plates, plus two text lines. Only visible rows are in the DOM, so a
// 100k-item folder costs what a screenful does.
export const CELL_W = 192;
const CELL_H = 164;
const PAD = 12;
// Scrolling settles before thumbnails are asked for: a fling across 50k
// items shouldn't queue every row it passed.
const WANT_MS = 60;

function useWidth(ref) {
  const [w, setW] = useState(0);
  useLayoutEffect(() => {
    const el = ref.current;
    const ro = new ResizeObserver(([e]) => setW(e.contentRect.width));
    ro.observe(el);
    return () => ro.disconnect();
  }, [ref]);
  return w;
}

export function gridColumns(width) {
  return Math.max(1, Math.floor((width - 2 * PAD) / CELL_W));
}

/** Where in an item a search matched: a sequence's frame, a video's time. */
export function hitText(item, hit) {
  if (hit?.t == null) return '';
  if (item.seq) return `f${Math.round(hit.t)}`;
  const t = Math.round(hit.t);
  return `${Math.floor(t / 60)}:${String(t % 60).padStart(2, '0')}`;
}

function Sub({ item, hit, re }) {
  const s = item.seq;
  if (hit) {
    // Results span folders: which one it's in, and where it matched.
    const parts = item.path.split(/[\\/]/);
    const folder = parts.at(-2) ?? '';
    const at = hitText(item, hit);
    // Found in what's said: the line, its speaker in the tooltip.
    const line = hit.line;
    const said = line ? `\n${line.speaker ? `${line.speaker}: ` : ''}“${line.text}”` : '';
    return (
      <div className="wtf-cell-sub" title={`${item.path}${at ? `\nMatched at ${at}` : ''}${said}`}>
        {at && <span className="mono">{at} · </span>}
        {line ? <span className="said">“<Marked text={excerpt(line.text, re)} re={re} />”</span> : <span className="where">{folder}</span>}
      </div>
    );
  }
  if (!s) return <div className="wtf-cell-sub">&nbsp;</div>;
  return (
    <div className="wtf-cell-sub mono" title={s.missing ? `missing: ${s.gaps}` : undefined}>
      {s.range} · {thousands(s.count)}f
      {s.missing > 0 && <span className="warn"> · −{thousands(s.missing)}</span>}
    </div>
  );
}

/** Where the cursor is across a scrubbed picture: a thin line along its foot. */
export function ScrubLine({ at }) {
  if (at == null) return null;
  return (
    <div className="wtf-hover-line" aria-hidden="true">
      <span style={{ width: `${((at + 0.5) / SAMPLES) * 100}%` }} />
    </div>
  );
}

/** On a result with near-copies behind it: how many, and a click to show or fold them. */
export function StackBadge({ stack, onStack }) {
  if (!stack?.more) return null;
  return (
    <button
      type="button"
      className="wtf-stack"
      title={stack.open ? 'Fold these near-copies into one' : `${stack.more} more that look the same: show them`}
      onMouseDown={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
      onClick={(e) => {
        e.stopPropagation();
        onStack(stack.id);
      }}
    >
      {stack.open ? '−' : '+'}{thousands(stack.more)} alike
    </button>
  );
}

function Thumb({ item, thumb, onForce, pulled, stack, onStack }) {
  const tag = item.kind === 'seq' ? 'SEQ' : item.kind === 'file' ? typeText(item) : '';
  const poster = thumb?.state === 'ok' ? thumb.url : null;
  const scrub = useScrub(item, 'grid', poster);
  return (
    <div className="wtf-thumb" {...scrub.handlers}>
      {poster
        ? <img className="wtf-thumb-img" src={scrub.url ?? poster} alt="" draggable={false} decoding="async" />
        : <ItemIcon item={item} size={34} className="wtf-thumb-icon" />}
      <ScrubLine at={scrub.at} />
      {tag && <span className="wtf-badge">{tag}</span>}
      <StackBadge stack={stack} onStack={onStack} />
      {pulled && (
        <span className="wtf-pulled" title="Already pulled into the project">
          <CircleCheck size={14} strokeWidth={2.2} aria-hidden="true" />
        </span>
      )}
      {thumb?.state === 'failed' && (
        <span className="wtf-thumb-flag" title={`No preview: ${thumb.reason}`}>
          <TriangleAlert size={12} strokeWidth={2} aria-hidden="true" />
        </span>
      )}
      {thumb?.state === 'skipped' && (
        <button type="button" className="wtf-thumb-btn" title={thumb.reason} onClick={onForce}>Preview</button>
      )}
    </div>
  );
}

/** A cell's or row's state classes: picked, the focus within several, cut, in an open stack. */
export function rowClass(slot, sel, cut, item, dropOver, stack) {
  let c = '';
  if (stack && stack.open !== false) c += ' alike';
  if (dropOver != null && item?.path === dropOver) c += ' drop';
  if (sel.picked.has(slot)) c += ' selected';
  if (slot === sel.focus && sel.picked.size > 1) c += ' focus';
  if (cut?.has(slot)) c += ' cut';
  return c;
}

export default function Grid({
  items, slots, sel, onPick, onMenu, onActivate, onColumns, scrollTo, req, thumbs, forced, onForce,
  cut, renaming, onRename, onRenameCancel, dropOver, pulled, hits, re, stacks, onStack,
}) {
  const scroller = useRef(null);
  const width = useWidth(scroller);
  const cols = gridColumns(width);
  const rows = Math.ceil(slots.length / cols);
  useEffect(() => onColumns(cols), [cols, onColumns]);

  const v = useVirtualizer({
    count: rows,
    getScrollElement: () => scroller.current,
    estimateSize: () => CELL_H,
    overscan: 4,
    paddingStart: PAD,
    paddingEnd: PAD,
  });

  useEffect(() => {
    if (scrollTo != null) v.scrollToIndex(Math.floor(scrollTo / cols), { align: 'auto' });
  }, [scrollTo, cols, v]);

  // Ask for the thumbnails of the rows on screen, then the overscan rows
  // either side as prefetch. Each call replaces the last, so the queue
  // always matches where the view is now.
  const rendered = v.getVirtualItems();
  const first = rendered[0]?.index ?? 0;
  const last = rendered.at(-1)?.index ?? -1;
  const visFirst = v.range?.startIndex ?? first;
  const visLast = v.range?.endIndex ?? last;
  const forcedCount = forced.size;
  useEffect(() => {
    if (req == null) return undefined;
    const t = setTimeout(() => {
      const visible = [];
      const prefetch = [];
      for (let r = first; r <= last; r++) {
        for (const slot of slots.slice(r * cols, r * cols + cols)) {
          const item = items[slot];
          if (!item?.thumb) continue;
          // Stale: carried over a refresh, the file may have been rewritten.
          const have = current(thumbs, slot, item);
          if (have && !have.stale) continue;
          const job = { slot, source: item.thumb, force: forced.has(slot) };
          (r >= visFirst && r <= visLast ? visible : prefetch).push(job);
        }
      }
      api.wantThumbs(req, visible, prefetch).catch((e) => console.warn('want_thumbs', e));
    }, WANT_MS);
    return () => clearTimeout(t);
    // items/thumbs/forced are refs' contents: `slots` and the counters
    // change whenever they matter.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [req, slots, cols, first, last, visFirst, visLast, forcedCount]);

  return (
    <div className="wtf-content wtf-grid" ref={scroller}>
      <div style={{ height: v.getTotalSize(), position: 'relative' }}>
        {v.getVirtualItems().map((row) => (
          <div
            key={row.key}
            className="wtf-grid-row"
            // Columns share the width, as GTK's grid spreads them, instead
            // of packing left and leaving a gap on the right.
            style={{ transform: `translateY(${row.start}px)`, padding: `0 ${PAD}px`, gridTemplateColumns: `repeat(${cols}, 1fr)` }}
          >
            {slots.slice(row.index * cols, row.index * cols + cols).map((slot) => {
              const item = items[slot];
              return (
                <div
                  key={slot}
                  className={`wtf-cell${item.kind === 'dir' ? ' dir' : ''}${rowClass(slot, sel, cut, item, dropOver, stacks?.get(slot))}`}
                  data-drop={item.kind === 'dir' ? item.path : undefined}
                  onMouseDown={(e) => onPick(slot, e)}
                  onContextMenu={(e) => onMenu(slot, e)}
                  onDoubleClick={() => onActivate(slot)}
                >
                  <Thumb
                    item={item}
                    thumb={current(thumbs, slot, item)}
                    onForce={() => onForce(slot)}
                    pulled={pulled?.has(api.sourceOf(item))}
                    stack={stacks?.get(slot)}
                    onStack={onStack}
                  />
                  {renaming === slot
                    ? <RenameField item={item} className="wtf-cell-rename" onCommit={(n) => onRename(slot, n)} onCancel={onRenameCancel} />
                    : <div className="wtf-cell-name" title={item.name}>{item.name}</div>}
                  <Sub item={item} hit={hits?.get(slot)} re={re} />
                </div>
              );
            })}
          </div>
        ))}
      </div>
    </div>
  );
}
