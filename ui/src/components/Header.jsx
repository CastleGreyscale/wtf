import { forwardRef, useEffect, useState } from 'react';
import {
  ArrowUp, Briefcase, ChevronLeft, ChevronRight, Eye, FolderOpen, LayoutGrid, List, RefreshCw,
} from 'lucide-react';

const ICON = { size: 15, strokeWidth: 1.8, 'aria-hidden': true };

/** Back / forward / up, the path field, the project, then refresh, hidden and view mode. */
const Header = forwardRef(function Header(
  {
    cwd, canBack, canForward, onBack, onForward, onUp, onPath, onRefresh, showHidden, onToggleHidden, view, onView,
    project, onProject,
  },
  pathRef,
) {
  const [text, setText] = useState('');
  // The field shows the open folder; a typed path that fails snaps back.
  useEffect(() => setText(cwd?.dir ?? ''), [cwd]);

  return (
    <header className="wtf-header">
      <div className="wtf-btn-group">
        <button type="button" className="wtf-icon-btn" title="Back (Alt+Left)" disabled={!canBack} onClick={onBack}>
          <ChevronLeft {...ICON} />
        </button>
        <button type="button" className="wtf-icon-btn" title="Forward (Alt+Right)" disabled={!canForward} onClick={onForward}>
          <ChevronRight {...ICON} />
        </button>
        <button type="button" className="wtf-icon-btn" title="Up (Alt+Up)" disabled={!cwd?.parent} onClick={onUp}>
          <ArrowUp {...ICON} />
        </button>
      </div>

      <form
        className="wtf-path"
        onSubmit={(e) => {
          e.preventDefault();
          onPath(text, () => setText(cwd?.dir ?? ''));
        }}
      >
        <FolderOpen {...ICON} className="wtf-path-icon" />
        <input
          ref={pathRef}
          value={text}
          spellCheck={false}
          autoComplete="off"
          aria-label="Path"
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Escape') {
              setText(cwd?.dir ?? '');
              e.currentTarget.blur();
            }
          }}
        />
        {cwd?.storage?.remote && (
          <span className="wtf-chip" title="A server share: WTF only reads here">{cwd.storage.label}</span>
        )}
      </form>

      <button
        type="button"
        className={`wtf-project${project ? '' : ' none'}`}
        disabled={!project}
        title={project
          ? `Project: ${project.root}\nPulls go here. Click to open it.`
          : 'No project: browse into one, or right-click a folder → Set as project'}
        onClick={onProject}
      >
        <Briefcase {...ICON} size={13} />
        <span>{project ? project.name : 'No project'}</span>
      </button>

      <button type="button" className="wtf-icon-btn" title="Refresh (F5)" onClick={onRefresh}>
        <RefreshCw {...ICON} />
      </button>
      <button
        type="button"
        className={`wtf-icon-btn${showHidden ? ' active' : ''}`}
        title="Show hidden files (Ctrl+H)"
        aria-pressed={showHidden}
        onClick={onToggleHidden}
      >
        <Eye {...ICON} />
      </button>
      <div className="wtf-btn-group" role="group" aria-label="View">
        <button
          type="button"
          className={`wtf-icon-btn${view === 'grid' ? ' active' : ''}`}
          title="Grid (Ctrl+1)"
          aria-pressed={view === 'grid'}
          onClick={() => onView('grid')}
        >
          <LayoutGrid {...ICON} />
        </button>
        <button
          type="button"
          className={`wtf-icon-btn${view === 'list' ? ' active' : ''}`}
          title="List (Ctrl+2)"
          aria-pressed={view === 'list'}
          onClick={() => onView('list')}
        >
          <List {...ICON} />
        </button>
      </div>
    </header>
  );
});

export default Header;
