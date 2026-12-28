import { useEffect, useRef } from 'react';
import { Folder, Plus, Search, X } from 'lucide-react';

/**
 * The open tabs, above the view; not there with only one. A middle click
 * closes one. Files dragged onto a folder's tab move there (`data-drop`, as
 * on the sidebar's places).
 */
export default function Tabs({ tabs, active, onPick, onClose, onNew, dropOver }) {
  const strip = useRef(null);
  useEffect(() => {
    strip.current?.querySelector('.active')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }, [active, tabs.length]);
  if (tabs.length < 2) return null;
  return (
    <div className="wtf-tabs" onContextMenu={(e) => e.preventDefault()}>
      <div className="wtf-tabs-strip" role="tablist" aria-label="Open folders" ref={strip}>
        {tabs.map((t) => {
          const Icon = t.dir ? Folder : Search;
          return (
            <div
              key={t.id}
              className={`wtf-tab${t.id === active ? ' active' : ''}${t.dir && dropOver === t.dir ? ' drop' : ''}`}
              title={t.dir ?? t.name}
              data-drop={t.dir ?? undefined}
              onMouseDown={(e) => {
                if (e.button !== 1) return;
                e.preventDefault(); // no autoscroll
                onClose(t.id);
              }}
            >
              <button type="button" role="tab" aria-selected={t.id === active} className="wtf-tab-name" onClick={() => onPick(t.id)}>
                <Icon size={13} strokeWidth={1.8} aria-hidden="true" />
                <span>{t.name}</span>
              </button>
              <button type="button" className="wtf-tab-x" title="Close tab (Ctrl+W)" aria-label={`Close ${t.name}`} onClick={() => onClose(t.id)}>
                <X size={12} strokeWidth={2} aria-hidden="true" />
              </button>
            </div>
          );
        })}
      </div>
      <button type="button" className="wtf-tab-new" title="New tab (Ctrl+N)" aria-label="New tab" onClick={onNew}>
        <Plus size={14} strokeWidth={1.8} aria-hidden="true" />
      </button>
    </div>
  );
}
