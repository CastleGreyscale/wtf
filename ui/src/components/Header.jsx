import { forwardRef, useEffect, useState } from 'react';
import {
  ArrowUp, Briefcase, ChevronLeft, ChevronRight, Eye, FolderOpen, FolderPlus, LayoutGrid, List, ListFilter, RefreshCw, Search,
} from 'lucide-react';

const ICON = { size: 15, strokeWidth: 1.8, 'aria-hidden': true };

const folderName = (dir) => dir?.split(/[\\/]/).filter(Boolean).pop() ?? dir;

/**
 * Search by words: everywhere indexed, or only in the open folder and
 * below ("Here"). Showing results, it holds their words and scope.
 */
/** What a search by words looks in, as the pill cycles: label, tooltip. */
const LOOKS = {
  all: ['Seen+said', 'Pictures and what\'s said: click for pictures only'],
  seen: ['Seen', 'Only what\'s in pictures: click for only what\'s said'],
  said: ['Said', 'Only what\'s said in transcripts: click for both'],
};
const NEXT_LOOK = { all: 'seen', seen: 'said', said: 'all' };
export const LOOK_KEY = 'wtf.search.look';

function SearchField({ cwd, onSearch, searchRef }) {
  const results = cwd?.results;
  const [q, setQ] = useState('');
  const [here, setHere] = useState(false);
  const [look, setLook] = useState(() => (LOOKS[localStorage.getItem(LOOK_KEY)] ? localStorage.getItem(LOOK_KEY) : 'all'));
  useEffect(() => {
    if (results) {
      setQ(cwd.source?.search?.q ?? '');
      setHere(!!results.within);
      const l = cwd.source?.search?.look;
      if (LOOKS[l]) setLook(l);
    }
  }, [cwd, results]);
  const dir = results ? results.within : cwd?.dir;
  const cycleLook = () => {
    const next = NEXT_LOOK[look];
    setLook(next);
    localStorage.setItem(LOOK_KEY, next);
  };
  return (
    <form
      className="wtf-search"
      onSubmit={(e) => {
        e.preventDefault();
        if (q.trim()) onSearch(q.trim(), here && dir ? dir : null, look);
      }}
    >
      <Search {...ICON} className="wtf-path-icon" />
      <input
        ref={searchRef}
        value={q}
        spellCheck={false}
        autoComplete="off"
        placeholder={look === 'said' ? "Search what's said" : look === 'seen' ? 'Search pictures' : "Search pictures and what's said"}
        aria-label="Search"
        title={`Search what's in pictures (Tasks → Index for search) and what's said in transcripts (Tasks → Transcribe), by words or meaning (Ctrl+F)\nIn quotes, words are one phrase: "fire truck"`}
        onChange={(e) => setQ(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Escape') e.currentTarget.blur();
        }}
      />
      <button
        type="button"
        className={`wtf-search-scope wtf-search-look${look !== 'all' ? ' on' : ''}`}
        title={LOOKS[look][1]}
        onClick={cycleLook}
      >
        {LOOKS[look][0]}
      </button>
      {dir && (
        <button
          type="button"
          className={`wtf-search-scope${here ? ' on' : ''}`}
          title={here ? `Only in ${dir}: click to search everywhere` : `Everything indexed: click to search only in ${dir}`}
          aria-pressed={here}
          onClick={() => setHere((h) => !h)}
        >
          {here ? `In ${folderName(dir)}` : 'All'}
        </button>
      )}
    </form>
  );
}

/** Back / forward / up, the path field, search, the project, then new folder, refresh, hidden and view mode. */
const Header = forwardRef(function Header(
  {
    cwd, canBack, canForward, onBack, onForward, onUp, onPath, onRefresh, showHidden, onToggleHidden, view, onView,
    project, onProject, onSearch, searchRef, filtering, onFilter, onNewFolder, noNewFolder,
  },
  pathRef,
) {
  const [text, setText] = useState('');
  // The field shows the open folder (results: what was searched for); a
  // typed path that fails snaps back.
  const shown = cwd?.results ? cwd.name : cwd?.dir ?? '';
  useEffect(() => setText(shown), [shown]);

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
          onPath(text, () => setText(shown));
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
              setText(shown);
              e.currentTarget.blur();
            }
          }}
        />
        {cwd?.results && <span className="wtf-chip" title="Search results: what the index found, best first">Results</span>}
        {!cwd?.results && cwd?.storage?.remote && (
          <span className="wtf-chip" title="A server share: WTF only reads here">{cwd.storage.label}</span>
        )}
      </form>

      <SearchField cwd={cwd} onSearch={onSearch} searchRef={searchRef} />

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

      <button
        type="button"
        className="wtf-icon-btn"
        title={noNewFolder ?? 'New folder (Ctrl+Shift+N)'}
        aria-label="New folder"
        disabled={!!noNewFolder}
        onClick={onNewFolder}
      >
        <FolderPlus {...ICON} />
      </button>
      <button type="button" className="wtf-icon-btn" title="Refresh (F5)" onClick={onRefresh}>
        <RefreshCw {...ICON} />
      </button>
      <button
        type="button"
        className={`wtf-icon-btn${filtering ? ' active' : ''}`}
        title="Filter and sort (Ctrl+Shift+F)"
        aria-pressed={filtering}
        onClick={onFilter}
      >
        <ListFilter {...ICON} />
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
