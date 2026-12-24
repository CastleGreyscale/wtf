import { useEffect, useLayoutEffect, useRef, useState } from 'react';

/**
 * A right-click menu at (x, y). `entries` are { label, keys, onClick,
 * disabled, title } or '-' for a separator. Any click elsewhere, Esc, a
 * scroll or a resize closes it; choosing an entry closes it first.
 */
export default function ContextMenu({ x, y, entries, onClose }) {
  const ref = useRef(null);
  const [pos, setPos] = useState({ left: x, top: y });
  const [active, setActive] = useState(-1);

  // Keep it on screen: open up or left of the pointer near an edge.
  useLayoutEffect(() => {
    const r = ref.current.getBoundingClientRect();
    setPos({
      left: x + r.width > window.innerWidth - 4 ? Math.max(4, x - r.width) : x,
      top: y + r.height > window.innerHeight - 4 ? Math.max(4, y - r.height) : y,
    });
    ref.current.focus();
  }, [x, y]);

  useEffect(() => {
    const close = (e) => {
      if (e.type === 'mousedown' && ref.current?.contains(e.target)) return;
      onClose();
    };
    window.addEventListener('mousedown', close, true);
    window.addEventListener('resize', close);
    window.addEventListener('blur', close);
    // Capture: the grid's own scroller doesn't bubble scroll events.
    window.addEventListener('scroll', close, true);
    return () => {
      window.removeEventListener('mousedown', close, true);
      window.removeEventListener('resize', close);
      window.removeEventListener('blur', close);
      window.removeEventListener('scroll', close, true);
    };
  }, [onClose]);

  const usable = entries.map((e, i) => (e !== '-' && !e.disabled ? i : -1)).filter((i) => i >= 0);
  const choose = (e) => {
    onClose();
    e.onClick();
  };

  const onKeyDown = (ev) => {
    ev.stopPropagation();
    const at = usable.indexOf(active);
    if (ev.key === 'Escape') onClose();
    else if (ev.key === 'ArrowDown') setActive(usable[(at + 1) % usable.length]);
    else if (ev.key === 'ArrowUp') setActive(usable[(at - 1 + usable.length) % usable.length]);
    else if (ev.key === 'Enter' && active >= 0) choose(entries[active]);
    else return;
    ev.preventDefault();
  };

  return (
    <div
      className="wtf-menu"
      role="menu"
      ref={ref}
      tabIndex={-1}
      style={pos}
      onKeyDown={onKeyDown}
      onContextMenu={(e) => e.preventDefault()}
    >
      {entries.map((e, i) => (e === '-'
        // eslint-disable-next-line react/no-array-index-key
        ? <div key={`sep${i}`} className="wtf-menu-sep" role="separator" />
        : (
          <button
            key={e.label}
            type="button"
            role="menuitem"
            className={`wtf-menu-item${i === active ? ' active' : ''}`}
            disabled={e.disabled}
            title={e.title}
            onMouseEnter={() => setActive(e.disabled ? -1 : i)}
            onClick={() => choose(e)}
          >
            <span>{e.label}</span>
            {e.keys && <span className="wtf-menu-keys">{e.keys}</span>}
          </button>
        )))}
    </div>
  );
}
