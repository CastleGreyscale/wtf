import { ArrowDownNarrowWide, ArrowUpNarrowWide, X } from 'lucide-react';
import { thousands } from '../format.js';
import { DATES, SIZES, SORTS, TYPES, isOn, sortBy } from '../filter.js';

const ICON = { size: 14, strokeWidth: 1.8, 'aria-hidden': true };

function Pick({ label, value, any, options, onChange }) {
  return (
    <select className={value ? 'on' : ''} aria-label={label} title={label} value={value} onChange={(e) => onChange(e.target.value)}>
      <option value="">{any}</option>
      {options.map(([v, text]) => <option key={v} value={v}>{text}</option>)}
    </select>
  );
}

/** Above the view: what's shown of the open folder, and its order. */
export default function FilterBar({ filter, onFilter, sort, onSort, ranked, has, shown, total, reading, onClose, textRef }) {
  const set = (part) => onFilter({ ...filter, ...part });
  const flip = (t) => set({ types: filter.types.includes(t) ? filter.types.filter((x) => x !== t) : [...filter.types, t] });
  const on = isOn(filter);
  // Only types that are here, and any still picked (a refresh may have taken the last).
  const types = TYPES.filter(([t]) => has.types.has(t) || filter.types.includes(t));
  const exts = has.exts.map(([e, n]) => [e, `${e.toUpperCase()} (${thousands(n)})`]);
  if (filter.ext && !has.exts.some(([e]) => e === filter.ext)) exts.push([filter.ext, `${filter.ext.toUpperCase()} (0)`]);
  return (
    <div
      className="wtf-filter"
      role="search"
      aria-label="Filter"
      onKeyDown={(e) => {
        if (e.key === 'Escape') onClose();
        // The view's keys aren't the bar's: Delete in a menu here mustn't
        // trash the selection. The window's Ctrl and Alt ones still work.
        if (!e.ctrlKey && !e.metaKey && !e.altKey && e.key !== 'F5') e.stopPropagation();
      }}
    >
      <input
        ref={textRef}
        value={filter.text}
        placeholder="Filter by name"
        aria-label="Filter by name"
        spellCheck={false}
        autoComplete="off"
        onChange={(e) => set({ text: e.target.value })}
        onKeyDown={(e) => {
          // Esc empties it first; again, it closes the bar.
          if (e.key !== 'Escape' || !filter.text) return;
          e.stopPropagation();
          set({ text: '' });
        }}
      />
      {types.length > 1 && types.map(([t, label]) => (
        <button
          key={t}
          type="button"
          className={`wtf-search-scope${filter.types.includes(t) ? ' on' : ''}`}
          aria-pressed={filter.types.includes(t)}
          onClick={() => flip(t)}
        >
          {label} {thousands(has.types.get(t) ?? 0)}
        </button>
      ))}
      {(has.missing > 0 || filter.missing) && (
        <button
          type="button"
          className={`wtf-search-scope${filter.missing ? ' on' : ''}`}
          title="Sequences with frames missing"
          aria-pressed={filter.missing}
          onClick={() => set({ missing: !filter.missing })}
        >
          Missing frames {thousands(has.missing)}
        </button>
      )}
      {(exts.length > 1 || filter.ext) && <Pick label="Extension" any="Any extension" value={filter.ext} options={exts} onChange={(ext) => set({ ext })} />}
      <Pick label="Date modified" any="Any date" value={filter.date} options={DATES} onChange={(date) => set({ date })} />
      <Pick label="Size (a sequence: all its frames, about)" any="Any size" value={filter.size} options={SIZES} onChange={(size) => set({ size })} />
      <span className="wtf-filter-end">
        {(on || reading) && (
          <span className="wtf-filter-count">{reading ? 'Reading dates and sizes… ' : ''}{on && `${thousands(shown)} of ${thousands(total)}`}</span>
        )}
        <select
          aria-label="Sort by"
          title="Sort by"
          value={sort.by}
          onChange={(e) => onSort(sortBy({}, e.target.value))}
        >
          {ranked && <option value="match">Best match</option>}
          {SORTS.map(([v, text]) => <option key={v} value={v}>{text}</option>)}
        </select>
        <button
          type="button"
          className="wtf-icon-btn"
          title={sort.desc ? 'Descending: click for ascending' : 'Ascending: click for descending'}
          disabled={sort.by === 'match'}
          onClick={() => onSort(sortBy(sort, sort.by))}
        >
          {sort.desc ? <ArrowDownNarrowWide {...ICON} /> : <ArrowUpNarrowWide {...ICON} />}
        </button>
        <button type="button" className="wtf-icon-btn" title="Clear the filter and close (Esc)" onClick={onClose}><X {...ICON} /></button>
      </span>
    </div>
  );
}
