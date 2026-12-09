import { useEffect, useRef } from 'react';
import { useVirtualizer } from '@tanstack/react-virtual';
import ItemIcon from './ItemIcon.jsx';
import { thousands, typeText } from '../format.js';

const ROW_H = 24;

export default function ListView({ items, slots, selected, onSelect, onActivate, scrollTo }) {
  const scroller = useRef(null);
  const v = useVirtualizer({
    count: slots.length,
    getScrollElement: () => scroller.current,
    estimateSize: () => ROW_H,
    overscan: 12,
  });

  useEffect(() => {
    if (scrollTo != null) v.scrollToIndex(scrollTo, { align: 'auto' });
  }, [scrollTo, v]);

  return (
    <div className="wtf-content wtf-list" ref={scroller}>
      <div className="wtf-list-head wtf-list-cols">
        <span>Name</span>
        <span>Frames</span>
        <span className="num">Count</span>
        <span className="num">Missing</span>
        <span>Type</span>
      </div>
      <div style={{ height: v.getTotalSize(), position: 'relative' }}>
        {v.getVirtualItems().map((row) => {
          const slot = slots[row.index];
          const item = items[slot];
          const s = item.seq;
          return (
            <div
              key={slot}
              className={`wtf-list-row wtf-list-cols${item.kind === 'dir' ? ' dir' : ''}${slot === selected ? ' selected' : ''}`}
              style={{ transform: `translateY(${row.start}px)` }}
              onMouseDown={() => onSelect(slot)}
              onDoubleClick={() => onActivate(slot)}
            >
              <span className="wtf-list-name">
                <ItemIcon item={item} size={15} className="wtf-row-icon" />
                <span title={item.name}>{item.name}</span>
              </span>
              <span className="mono">{s?.range ?? ''}</span>
              <span className="mono num">{s ? thousands(s.count) : ''}</span>
              <span className="mono num warn">{s?.missing ? thousands(s.missing) : ''}</span>
              <span>{typeText(item)}</span>
            </div>
          );
        })}
      </div>
    </div>
  );
}
