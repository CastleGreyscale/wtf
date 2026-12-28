import { useEffect, useRef } from 'react';
import { useVirtualizer } from '@tanstack/react-virtual';
import { CircleCheck } from 'lucide-react';
import ItemIcon from './ItemIcon.jsx';
import RenameField from './RenameField.jsx';
import { rowClass, StackBadge } from './Grid.jsx';
import { bytesText, dateText, thousands, typeText } from '../format.js';
import { sourceOf } from '../api.js';

const ROW_H = 24;

export default function ListView({
  items, slots, sel, onPick, onMenu, onActivate, scrollTo, cut, renaming, onRename, onRenameCancel, dropOver, pulled,
  sort, onSort, statOf, stacks, onStack,
}) {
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

  const stats = statOf ? ' stats' : '';
  const head = (by, label, cls = '') => (
    <button type="button" className={cls} title={`Sort by ${label.toLowerCase()}`} onClick={() => onSort(by)}>
      {label}{sort.by === by ? (sort.desc ? ' ↓' : ' ↑') : ''}
    </button>
  );
  return (
    <div className="wtf-content wtf-list" ref={scroller}>
      <div className={`wtf-list-head wtf-list-cols${stats}`}>
        {head('name', 'Name')}
        <span>Frames</span>
        <span className="num">Count</span>
        <span className="num">Missing</span>
        {head('type', 'Type')}
        {statOf && head('date', 'Modified')}
        {statOf && head('size', 'Size', 'num')}
      </div>
      <div style={{ height: v.getTotalSize(), position: 'relative' }}>
        {v.getVirtualItems().map((row) => {
          const slot = slots[row.index];
          const item = items[slot];
          const s = item.seq;
          const st = statOf?.(item);
          return (
            <div
              key={slot}
              className={`wtf-list-row wtf-list-cols${stats}${item.kind === 'dir' ? ' dir' : ''}${rowClass(slot, sel, cut, item, dropOver, stacks?.get(slot))}`}
              data-drop={item.kind === 'dir' ? item.path : undefined}
              style={{ transform: `translateY(${row.start}px)` }}
              onMouseDown={(e) => onPick(slot, e)}
              onContextMenu={(e) => onMenu(slot, e)}
              onDoubleClick={() => onActivate(slot)}
            >
              <span className="wtf-list-name">
                <ItemIcon item={item} size={15} className="wtf-row-icon" />
                {renaming === slot
                  ? <RenameField item={item} onCommit={(n) => onRename(slot, n)} onCancel={onRenameCancel} />
                  : <span title={item.name}>{item.name}</span>}
                <StackBadge stack={stacks?.get(slot)} onStack={onStack} />
                {pulled?.has(sourceOf(item)) && (
                  <CircleCheck size={13} strokeWidth={2.2} className="wtf-pulled-row" aria-label="Already pulled into the project" />
                )}
              </span>
              <span className="mono">{s?.range ?? ''}</span>
              <span className="mono num">{s ? thousands(s.count) : ''}</span>
              <span className="mono num warn">{s?.missing ? thousands(s.missing) : ''}</span>
              <span>{typeText(item)}</span>
              {statOf && <span className="mono">{st ? dateText(st.ms) : ''}</span>}
              {statOf && <span className="mono num" title={s ? 'All its frames, about' : undefined}>{st?.size != null ? bytesText(st.size) : ''}</span>}
            </div>
          );
        })}
      </div>
    </div>
  );
}
