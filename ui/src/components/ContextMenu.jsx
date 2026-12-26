import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ChevronRight } from 'lucide-react';

/**
 * Keep a panel of size `r` at (x, y) on screen, flipping near an edge: to
 * `altX`, and to end at `bottom` (a submenu: level with its item) or above y.
 */
function place(x, y, r, altX = x - r.width, bottom = y) {
  return {
    left: x + r.width > window.innerWidth - 4 ? Math.max(4, altX) : x,
    top: y + r.height > window.innerHeight - 4 ? Math.max(4, Math.min(bottom, window.innerHeight - 4) - r.height) : y,
  };
}

/**
 * One panel of entries: { label, note, keys, onClick, disabled, title } or
 * { label, submenu: [...] }, or '-' for a separator. A submenu opens to
 * the right on hover, ArrowRight or Enter, and ArrowLeft closes it.
 */
function Panel({ entries, at, onChoose, onBack, autoFocus }) {
  const ref = useRef(null);
  // Invisible until measured and placed. Opacity, not visibility: a hidden
  // element can't take focus, and the keyboard needs it to.
  const [pos, setPos] = useState({ left: at.x, top: at.y, opacity: 0 });
  const [active, setActive] = useState(autoFocus === 'first' ? -2 : -1);
  const [sub, setSub] = useState(null); // { index, at, focus }
  const buttons = useRef([]);

  useLayoutEffect(() => {
    const r = ref.current.getBoundingClientRect();
    setPos(place(at.x, at.y, r, at.altX, at.bottom));
    ref.current.focus();
  }, [at]);

  const usable = entries.map((e, i) => (e !== '-' && !e.disabled ? i : -1)).filter((i) => i >= 0);
  useEffect(() => {
    if (active === -2) setActive(usable[0] ?? -1);
  }, [active, usable]);

  const openSub = (i, focus) => {
    const r = buttons.current[i].getBoundingClientRect();
    setSub({ index: i, focus, at: { x: r.right - 2, y: r.top - 4, altX: r.left - 2 - 220, bottom: r.bottom + 4 } });
  };

  const choose = (i) => {
    const e = entries[i];
    if (e.submenu) openSub(i, 'first');
    else onChoose(e);
  };

  const onKeyDown = (ev) => {
    ev.stopPropagation();
    const at = usable.indexOf(active);
    const e = entries[active];
    if (ev.key === 'Escape') onBack();
    else if (ev.key === 'ArrowDown') setActive(usable[(at + 1) % usable.length]);
    else if (ev.key === 'ArrowUp') setActive(usable[(at - 1 + usable.length) % usable.length]);
    else if (ev.key === 'ArrowRight' && e?.submenu) openSub(active, 'first');
    else if (ev.key === 'ArrowLeft' && onBack.isSub) onBack();
    else if (ev.key === 'Enter' && active >= 0) choose(active);
    else return;
    ev.preventDefault();
  };

  const closeSub = () => {
    setSub(null);
    ref.current?.focus();
  };
  closeSub.isSub = true;

  return (
    <div
      className="wtf-menu"
      role="menu"
      ref={ref}
      tabIndex={-1}
      style={pos}
      onKeyDown={onKeyDown}
      onContextMenu={(ev) => ev.preventDefault()}
    >
      {entries.map((e, i) => (e === '-'
        // eslint-disable-next-line react/no-array-index-key
        ? <div key={`sep${i}`} className="wtf-menu-sep" role="separator" />
        : (
          <button
            key={e.label}
            ref={(el) => { buttons.current[i] = el; }}
            type="button"
            role="menuitem"
            aria-haspopup={e.submenu ? 'menu' : undefined}
            className={`wtf-menu-item${i === active || sub?.index === i ? ' active' : ''}`}
            disabled={e.disabled}
            title={e.title}
            onMouseEnter={() => {
              setActive(e.disabled ? -1 : i);
              if (e.submenu && !e.disabled) openSub(i);
              else if (sub) setSub(null);
            }}
            onClick={() => choose(i)}
          >
            <span className="wtf-menu-label">
              {e.label}
              {e.note && <span className="wtf-menu-note mono">{e.note}</span>}
            </span>
            {e.keys && <span className="wtf-menu-keys">{e.keys}</span>}
            {e.submenu && <ChevronRight size={13} strokeWidth={1.8} aria-hidden="true" className="wtf-menu-keys" />}
          </button>
        )))}
      {sub && (
        <Panel
          key={sub.index}
          entries={entries[sub.index].submenu}
          at={sub.at}
          autoFocus={sub.focus}
          onChoose={onChoose}
          onBack={closeSub}
        />
      )}
    </div>
  );
}

/**
 * A right-click menu at (x, y); see Panel for the entries. Any click
 * elsewhere, Esc, the wheel or a resize closes it; choosing an entry closes
 * it first.
 */
export default function ContextMenu({ x, y, entries, onClose }) {
  const root = useRef(null);
  // Stable: the app re-renders often (thumbnails arriving), and a new
  // position would re-place the panel and pull focus out of a submenu.
  const at = useMemo(() => ({ x, y }), [x, y]);
  useEffect(() => {
    const close = (e) => {
      if ((e.type === 'mousedown' || e.type === 'wheel') && root.current?.contains(e.target)) return;
      onClose();
    };
    window.addEventListener('mousedown', close, true);
    window.addEventListener('resize', close);
    window.addEventListener('blur', close);
    // The wheel, not any scroll: a right-click on a cell half out of view
    // selects it, and the grid scrolling it in mustn't close its menu.
    window.addEventListener('wheel', close, { capture: true, passive: true });
    return () => {
      window.removeEventListener('mousedown', close, true);
      window.removeEventListener('resize', close);
      window.removeEventListener('blur', close);
      window.removeEventListener('wheel', close, { capture: true, passive: true });
    };
  }, [onClose]);

  const choose = (e) => {
    onClose();
    e.onClick();
  };

  return (
    <div ref={root}>
      <Panel entries={entries} at={at} onChoose={choose} onBack={onClose} />
    </div>
  );
}
