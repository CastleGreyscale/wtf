import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useVirtualizer } from '@tanstack/react-virtual';
import ItemIcon from './ItemIcon.jsx';
import { thousands, typeText } from '../format.js';

// Cell box (CSS .wtf-cell): a 176x99 well, 16:9 since most of what we browse
// is plates, plus two text lines. Only visible rows are in the DOM, so a
// 100k-item folder costs what a screenful does.
export const CELL_W = 192;
const CELL_H = 164;
const PAD = 12;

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

function Sub({ item }) {
  const s = item.seq;
  if (!s) return <div className="wtf-cell-sub">&nbsp;</div>;
  return (
    <div className="wtf-cell-sub mono" title={s.missing ? `missing: ${s.gaps}` : undefined}>
      {s.range} · {thousands(s.count)}f
      {s.missing > 0 && <span className="warn"> · −{thousands(s.missing)}</span>}
    </div>
  );
}

export default function Grid({ items, slots, selected, onSelect, onActivate, onColumns, scrollTo }) {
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
              const tag = item.kind === 'seq' ? 'SEQ' : item.kind === 'file' ? typeText(item) : '';
              return (
                <div
                  key={slot}
                  className={`wtf-cell${item.kind === 'dir' ? ' dir' : ''}${slot === selected ? ' selected' : ''}`}
                  onMouseDown={() => onSelect(slot)}
                  onDoubleClick={() => onActivate(slot)}
                >
                  <div className="wtf-thumb">
                    <ItemIcon item={item} size={34} className="wtf-thumb-icon" />
                    {tag && <span className="wtf-badge">{tag}</span>}
                  </div>
                  <div className="wtf-cell-name" title={item.name}>{item.name}</div>
                  <Sub item={item} />
                </div>
              );
            })}
          </div>
        ))}
      </div>
    </div>
  );
}
