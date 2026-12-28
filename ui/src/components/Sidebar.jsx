import { Folder, HardDrive, House } from 'lucide-react';

const ICONS = { home: House, drive: HardDrive, bookmark: Folder };

/** Places: Home, drives / the filesystem root, and GTK (Thunar) bookmarks. */
export default function Sidebar({ places, cwd, onNavigate, onNewTab, dropOver }) {
  return (
    <nav className="wtf-sidebar" aria-label="Places">
      {places.map((p) => {
        const Icon = ICONS[p.kind] || Folder;
        return (
          <button
            type="button"
            key={p.path}
            className={`wtf-place${cwd?.dir === p.path ? ' active' : ''}${dropOver === p.path ? ' drop' : ''}`}
            title={p.path}
            data-drop={p.path}
            onClick={() => onNavigate(p.path)}
            onMouseDown={(e) => {
              if (e.button !== 1) return;
              e.preventDefault(); // no autoscroll
              onNewTab(p.path);
            }}
          >
            <Icon size={15} strokeWidth={1.7} aria-hidden="true" />
            <span>{p.label}</span>
          </button>
        );
      })}
    </nav>
  );
}
