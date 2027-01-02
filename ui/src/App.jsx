import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import * as api from './api.js';
import { copyText } from './format.js';
import { current, useListing, useView } from './useListing.js';
import {
  EMPTY, all, inOrder, range, remapSel, single, these, toggle,
} from './selection.js';
import Header, { LOOK_KEY } from './components/Header.jsx';
import Sidebar from './components/Sidebar.jsx';
import Tabs from './components/Tabs.jsx';
import Grid from './components/Grid.jsx';
import ListView from './components/ListView.jsx';
import Detail from './components/Detail.jsx';
import FilterBar from './components/FilterBar.jsx';
import Footer from './components/Footer.jsx';
import ContextMenu from './components/ContextMenu.jsx';
import SearchNote from './components/SearchNote.jsx';
import {
  BY_MATCH, BY_NAME, NO_FILTER, SORTS, counts, isOn, needsStats, sortBy, useStats,
} from './filter.js';
import { matcher } from './marks.js';
import Toasts, { useToasts } from './components/Toasts.jsx';
import Transfers, { usePulls, useTasks } from './components/Transfers.jsx';
import PullDialog from './components/PullDialog.jsx';
import TaskDialog from './components/TaskDialog.jsx';
import AiStatus, { useAi } from './components/AiStatus.jsx';
import Viewer from './components/Viewer.jsx';

const isTyping = (el) => el && (el.tagName === 'INPUT' || el.tagName === 'SELECT' || el.tagName === 'TEXTAREA' || el.isContentEditable);
const READ_ONLY = 'A server share: WTF only reads here';
const RESULTS_RO = "Search results: right-click → Show in folder to change it there";
/** Two places in the history are the same: folders by path, searches by what they ask. */
const same = (a, b) => (typeof a === 'string' || typeof b === 'string' ? a === b : JSON.stringify(a) === JSON.stringify(b));
const NO_HISTORY = Object.freeze({ back: [], forward: [] });
/** The history once `from` has been left for `to`, by `how` ('replace' leaves no trace). */
const stepped = (h, how, from, to) => {
  if (!from || same(to, from)) return h;
  if (how === 'push') return { back: [...h.back, from], forward: [] };
  if (how === 'back') return { back: h.back.slice(0, -1), forward: [...h.forward, from] };
  if (how === 'forward') return { back: [...h.back, from], forward: h.forward.slice(0, -1) };
  return h;
};
/** A tab's name and folder before it's listed. */
const tabOf = (source) => (typeof source === 'string'
  ? { source, dir: source, name: source.split(/[\\/]/).filter(Boolean).pop() ?? source }
  : { source, dir: null, name: source?.search?.q ?? 'Search' });
const SORT_KEY = 'wtf.sort';
const savedSort = () => {
  try {
    const s = JSON.parse(localStorage.getItem(SORT_KEY));
    if (SORTS.some(([by]) => by === s?.by)) return { by: s.by, desc: !!s.desc };
  } catch { /* not ours */ }
  return BY_NAME;
};
/** What find similar and indexing look at: pictures, videos, sequences. */
const forSearch = (item) => item.kind === 'seq' || item.media === 'video' || item.media === 'image';
/** What transcribing takes: videos and sound files. */
const forSound = (item) => item.kind === 'file' && (item.media === 'video' || item.media === 'audio');
const NO_AI = "The AI backend isn't set up: see the footer's AI button";
// How long an operation's "select what it made" waits for the listing that
// shows it, before giving up (a folder whose watch is slow, say).
const SELECT_WAIT_MS = 4000;

/** What to paste into an app: a sequence's `####` path, else the path. */
const pathOf = (item) => item.seq?.patterns[0]?.full ?? item.path;
const plural = (n, one, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;
/** What Nuke's Read takes: a sequence, a picture or a video. */
const forNuke = (item) => item.kind === 'seq' || item.media === 'image' || item.media === 'video';
/**
 * What the tasks take: a video or an image sequence, a picture for those
 * that take stills, and a folder (what's in it, all the way down).
 */
const forTask = (item) => item.kind === 'seq' || item.kind === 'dir' || item.media === 'video' || item.media === 'image';
/**
 * Does task `p` take `item`? A recipe (a `[[task]]` from config.toml) by
 * its types: extensions, or video / image / audio / sequence / *.
 */
const takes = (p, item) => {
  if (p.fuk) return forFuk(p.fuk.task, item);
  if (p.subtitles) return item.kind === 'dir' || (item.kind === 'file' && (item.media === 'video' || item.media === 'audio'));
  if (!p.recipe) return forTask(item);
  if (item.kind === 'dir') return true;
  const seq = item.kind === 'seq';
  return p.recipe.types.some((t) =>
    t === '*' ? true
      : t === 'sequence' ? seq
        : ['video', 'image', 'audio'].includes(t) ? !seq && item.media === t
          : (item.ext ?? '').toLowerCase() === t);
};
const NO_TASK = 'Tasks take videos, image sequences, pictures and folders';
/** What FUK's SDR → HDR refuses: pictures already float. */
const NOT_SDR = ['exr', 'hdr', 'dpx'];
/** FUK's tasks: Upres takes movies; SDR → HDR movies and 8-bit stills (and folders). */
const forFuk = (task, item) => item.kind === 'dir' || (item.kind === 'file' && (item.media === 'video'
  || (task === 'hdr' && item.media === 'image' && !NOT_SDR.includes((item.ext ?? '').toLowerCase()))));
const FUK_TAKES = { hdr: 'SDR → HDR takes movies, 8-bit stills and folders', upres: 'Upres takes movies and folders' };
const LAST_TASK = 'wtf.task.last';
/** Named as a frame could be (seq.rs `parse_frame`): not a movie, a sound or a version. */
const numbered = (item) => item.kind === 'file' && !['video', 'audio'].includes(item.media)
  && /\d\.[a-z0-9]+$/i.test(item.name) && !/(^|[^a-z])v\d+\.[^.]+$/i.test(item.name);
/** `dir` is `root` or somewhere under it. */
const within = (dir, root) => !!dir && !!root && dir.startsWith(root)
  && (dir.length === root.length || /[\\/]/.test(dir[root.length]) || /[\\/]$/.test(root));
/** `path` as it reads from inside `root`. */
const under = (path, root) => (within(path, root) ? path.slice(root.length).replace(/^[\\/]+/, '') || '.' : path);
const NO_PROJECT = 'No project yet: browse into one, or right-click a folder → Set as project';

/** The current project, kept across restarts. */
function useProject() {
  const [project, setProject] = useState(() => {
    try {
      return JSON.parse(localStorage.getItem('wtf.project')) ?? null;
    } catch {
      return null;
    }
  });
  useEffect(() => {
    if (project) localStorage.setItem('wtf.project', JSON.stringify(project));
    else localStorage.removeItem('wtf.project');
  }, [project]);
  return [project, setProject];
}

export default function App() {
  const { toasts, toast } = useToasts();
  const [sel, setSel] = useState(EMPTY);
  const pendingSelect = useRef(null); // { names, at, rename }: see runOp
  const itemsRef = useRef(null);

  // A refresh moved every item to a new slot: the selection follows, or,
  // right after an operation, what it made becomes the selection.
  const onRemap = useCallback((remap) => {
    const want = pendingSelect.current;
    if (want && Date.now() - want.at < SELECT_WAIT_MS) {
      const list = itemsRef.current.current;
      const found = [];
      list.forEach((it, slot) => want.names.has(it.name) && found.push(slot));
      if (found.length) {
        pendingSelect.current = null;
        setSel(these(found));
        setReveal(found[0]);
        setRenaming(want.rename ? found[0] : null);
        return;
      }
    }
    setSel((s) => remapSel(s, remap));
    setRenaming((r) => (r == null ? null : remap(r)));
  }, []);

  const {
    items, version, status, cwd, open, refresh: relist, snapshot, restore, hold, thumbs, previews, metas, forced, force,
  } = useListing({ onError: toast, onRemap });
  itemsRef.current = items;
  const [places, setPlaces] = useState([]);
  const [showHidden, setShowHidden] = useState(false);
  const [view, setView] = useState('grid');
  const [scrollTo, setScrollTo] = useState(null); // a position in `slots`
  const [reveal, setReveal] = useState(null); // a slot to scroll to once it's in `slots`
  const [history, setHistory] = useState(NO_HISTORY);
  const [renaming, setRenaming] = useState(null); // a slot
  const [menu, setMenu] = useState(null); // { x, y, slot | null, undo, clip }
  const [clip, setClip] = useState(null); // what's cut, shown faded: { dir, names }
  const [viewing, setViewing] = useState(false); // the large view (Space)
  // A drag in progress: where it started, what it carries, and whether it
  // has moved far enough to be a drag rather than a click.
  const drag = useRef(null);
  const [dragView, setDragView] = useState(null); // { x, y, label, over }
  const columns = useRef(1);
  const pathRef = useRef(null);
  const contentRef = useRef(null);
  const ranked = !!cwd?.results;
  // What to light in the lines a search found; pictures have none.
  const asked = ranked && cwd.source?.search?.look !== 'seen' ? cwd.source?.search?.q : null;
  const searched = useMemo(() => matcher(asked), [asked]);
  // The filter is the open folder's: another starts without. The order
  // stays, but for search results, which start best first.
  const [filtering, setFiltering] = useState(false); // the bar is open
  const [filter, setFilter] = useState(NO_FILTER);
  const [folderSort, setFolderSort] = useState(savedSort);
  const [resultSort, setResultSort] = useState(BY_MATCH);
  const sort = ranked ? resultSort : folderSort;
  const setSort = ranked ? setResultSort : setFolderSort;
  useEffect(() => localStorage.setItem(SORT_KEY, JSON.stringify(folderSort)), [folderSort]);
  const filterRef = useRef(null);
  const [tabs, setTabs] = useState([{ id: 0, source: null, dir: null, name: '' }]);
  const [tab, setTab] = useState(0); // the active one's id
  const nextTab = useRef(1);
  const kept = useRef(new Map()); // the other tabs, by id: see stash
  const scrollBack = useRef(0);
  const going = useRef(null); // { path, how, from } while `go` opens it
  const statting = needsStats(filter, sort);
  const place = cwd ? JSON.stringify(cwd.source) : null;
  const stats = useStats({ items, req: cwd?.req, ready: status.state === 'done', needed: statting, place });
  // Near-copies among results show as one; which are open, or 'all'.
  const [unstacked, setUnstacked] = useState(null);
  useEffect(() => setUnstacked(null), [place]);
  const { all: every, slots, stacks, passing } = useView(items, version, {
    showHidden, ranked, filter, sort, stats, hits: cwd?.results?.hits, unstacked,
  });
  const onStack = useCallback((id) => {
    setUnstacked((s) => {
      const open = new Set(s instanceof Set ? s : []);
      if (!open.delete(id)) open.add(id);
      return open;
    });
  }, []);
  const has = useMemo(() => (filtering ? counts(every.map((i) => items.current[i])) : null), [filtering, every, items]);
  const closeFilter = () => {
    setFilter(NO_FILTER);
    setFiltering(false);
    contentRef.current?.focus();
  };
  const openFilter = () => {
    setFiltering(true);
    // Once the bar is there.
    setTimeout(() => {
      filterRef.current?.focus();
      filterRef.current?.select();
    });
  };
  // Never act on what isn't shown: what's filtered out isn't selected.
  useEffect(() => {
    setSel((s) => {
      if (!s.picked.size && s.focus == null) return s;
      const shown = new Set(slots);
      if ([...s.picked].every((i) => shown.has(i)) && (s.focus == null || shown.has(s.focus))) return s;
      const left = slots.filter((i) => s.picked.has(i));
      return left.length ? these(left) : EMPTY;
    });
  }, [slots]);
  const selected = sel.focus;
  const readOnly = !!cwd?.storage?.remote || ranked;
  const searchRef = useRef(null);

  // ── Project and pulls ───────────────────────────────────────────────
  // Browsing inside a project makes it current; it stays so while browsing
  // elsewhere (the server), until another is found or set by hand.
  const [project, setProject] = useProject();
  const [inProject, setInProject] = useState(() => new Set()); // sources already pulled
  const [pullDialog, setPullDialog] = useState(null); // { items, base }
  const projectRef = useRef(project);
  projectRef.current = project;
  const inCurrent = within(cwd?.dir, project?.root);

  useEffect(() => {
    const dir = cwd?.dir;
    if (!dir || cwd.storage?.remote || within(dir, projectRef.current?.root)) return undefined;
    let live = true;
    api.projectFor(dir).then((p) => {
      if (live && p) setProject((cur) => (cur?.root === p.root ? cur : p));
    }, () => {});
    return () => { live = false; };
  }, [cwd, setProject]);

  useEffect(() => {
    setInProject(new Set());
    if (!project) return undefined;
    let live = true;
    api.pulled(project.root).then((list) => live && setInProject(new Set(list)), () => {});
    return () => { live = false; };
  }, [project]);

  const { jobs, clear: clearPulls } = usePulls({
    onDone: (job) => {
      if (job.project && job.project === projectRef.current?.root) {
        setInProject((s) => new Set(s).add(job.source));
      }
    },
  });

  // ── Tasks ───────────────────────────────────────────────────────────
  const [presets, setPresets] = useState([]);
  const [taskDialog, setTaskDialog] = useState(null); // { items, preset }
  useEffect(() => {
    api.taskPresets().then(setPresets, () => {});
  }, []);
  const { jobs: taskJobs, clear: clearTasks } = useTasks();
  const ai = useAi();
  // Indexing or transcribing now (not waiting for FUK): it's using the models.
  const aiTask = taskJobs.find((j) => j.unit === 'items' && j.status === 'running' && !j.waiting);
  const held = taskJobs.filter((j) => j.status === 'running').map((j) => `${j.id}${j.waiting ?? ''}`).join();
  // A task starting, waiting or ending changes what's on the GPU.
  useEffect(() => {
    ai.check();
  }, [held, ai.check]);
  const forAnyTask = (item) => presets.some((p) => takes(p, item));

  useEffect(() => hold(renaming != null), [renaming, hold]);

  useEffect(() => {
    if (reveal == null) return;
    const at = slots.indexOf(reveal);
    if (at >= 0) setScrollTo(at);
    setReveal(null);
  }, [reveal, slots]);

  const go = useCallback(async (path, how = 'push') => {
    const from = cwd?.source;
    const mine = { path, how, from };
    going.current = mine;
    setSel(EMPTY);
    setRenaming(null);
    setViewing(false);
    setScrollTo(null);
    pendingSelect.current = null;
    if (!from || !same(path, from)) {
      setFilter(NO_FILTER);
      setResultSort(BY_MATCH);
    }
    try {
      const opened = await open(path);
      // Gone elsewhere meanwhile, or to another tab: this one's history and
      // toasts aren't for what's on screen now.
      if (going.current !== mine) return false;
      going.current = null;
      if (opened.results) ai.check();
      if (opened.results?.missing) {
        toast(`${plural(opened.results.missing, 'item')} found are gone since they were indexed`, 5000);
      }
      setHistory((h) => stepped(h, how, from, opened.source));
      contentRef.current?.focus();
      return true;
    } catch (e) {
      if (going.current !== mine) return false;
      going.current = null;
      toast(String(e));
      return false;
    }
  }, [cwd, open, toast, ai.check]);

  useEffect(() => {
    api.places().then(setPlaces);
    api.startDir().then((d) => go(d, 'replace'));
    // Once, at startup.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    document.title = cwd ? `${cwd.name} — WTF` : 'WTF';
  }, [cwd]);

  const back = () => history.back.length && go(history.back.at(-1), 'back');
  const forward = () => history.forward.length && go(history.forward.at(-1), 'forward');
  const up = () => cwd?.parent && go(cwd.parent);
  const refresh = () => cwd && relist();

  // ── Tabs ────────────────────────────────────────────────────────────
  // Only the active tab is listed, watched and thumbnailed. The others are
  // what was on screen when they were left (`kept`, by id), shown again at
  // once and refreshed behind. The clipboard, the undo stack, hidden files,
  // grid or list, and the folder sort are the window's, not a tab's.
  const shownTabs = tabs.map((t) => (t.id === tab && cwd
    ? { ...t, source: cwd.source, dir: cwd.dir, name: cwd.name } : t));

  /** Put the active tab away. */
  const stash = () => {
    const g = going.current; // left before it got there: it goes there next time
    kept.current.set(tab, {
      snap: g ? null : snapshot(),
      history: g ? stepped(history, g.how, g.from, g.path) : history,
      sel,
      filter,
      filtering,
      resultSort,
      stats: stats.known.current,
      scroll: g ? 0 : contentRef.current?.querySelector('.wtf-content')?.scrollTop ?? 0,
    });
    const now = g ? tabOf(g.path) : shownTabs.find((t) => t.id === tab);
    setTabs((ts) => ts.map((t) => (t.id === tab ? { ...now, id: tab } : t)));
  };

  /** Bring `t` on screen; what's there has been stashed, or is closing. */
  const show = (t) => {
    const k = kept.current.get(t.id);
    kept.current.delete(t.id);
    going.current = null;
    pendingSelect.current = null;
    setTab(t.id);
    setRenaming(null);
    setViewing(false);
    setMenu(null);
    setScrollTo(null);
    setReveal(null);
    setSel(k?.snap ? k.sel : EMPTY);
    setHistory(k?.history ?? NO_HISTORY);
    setFilter(k?.filter ?? NO_FILTER);
    setFiltering(k?.filtering ?? false);
    setResultSort(k?.resultSort ?? BY_MATCH);
    if (k?.stats) stats.known.current = k.stats;
    scrollBack.current = k?.scroll ?? 0;
    restore(k?.snap ?? null);
    if (!k?.snap) go(t.source, 'replace');
    contentRef.current?.focus();
  };
  // Before the paint, once the tab's items give the view its height.
  useLayoutEffect(() => {
    const el = contentRef.current?.querySelector('.wtf-content');
    if (el) el.scrollTop = scrollBack.current;
  }, [tab]);

  const pickTab = (id) => {
    const t = tabs.find((x) => x.id === id);
    if (!t || id === tab) return;
    stash();
    show(t);
  };
  const stepTab = (by) => pickTab(tabs[(tabs.findIndex((t) => t.id === tab) + by + tabs.length) % tabs.length].id);
  /** `source` in a tab after this one (and after those already opened from it, `behind`). */
  const openTab = (source, { behind = false } = {}) => {
    const t = { ...tabOf(source), id: nextTab.current++, from: behind ? tab : null };
    if (!behind) stash();
    setTabs((ts) => {
      let i = ts.findIndex((x) => x.id === tab) + 1;
      while (behind && ts[i]?.from === tab) i += 1;
      return [...ts.slice(0, i), t, ...ts.slice(i)];
    });
    if (!behind) show(t);
  };
  /** Another on the open folder; from search results, on the folder searched, or the first place. */
  const newTab = () => {
    const dir = cwd?.dir ?? cwd?.parent ?? places[0]?.path;
    if (dir) openTab(dir);
  };
  const closeTab = (id) => {
    if (tabs.length < 2) return;
    const i = tabs.findIndex((t) => t.id === id);
    setTabs((ts) => ts.filter((t) => t.id !== id));
    kept.current.delete(id);
    if (id === tab) show(tabs[i + 1] ?? tabs[i - 1]);
  };

  const activate = useCallback((slot) => {
    const item = items.current[slot];
    if (!item) return;
    if (item.kind === 'dir') go(item.path);
    // A result opens large, where it matched.
    else if (ranked && item.thumb) {
      setSel(single(slot));
      setViewing(true);
    }
    // A configured default for the type, else the desktop's (see open_item).
    else api.openItem(item).then((msg) => msg && toast(msg), (e) => toast(String(e), 7000));
  }, [items, go, toast, ranked]);

  // ── Search ──────────────────────────────────────────────────────────
  const search = (q, within, look = 'all') => go({ search: { q, within, look } });
  /** The search on show, with its weak matches too: a place of its own, so Back undoes it. */
  const showClosest = () => go({ search: { ...cwd.source.search, closest: true } });
  const showExcluded = () => go({ search: { ...cwd.source.search, excluded: true } });
  /** The search on show, in pictures and what's said, and so from now on. */
  const searchBoth = () => {
    localStorage.setItem(LOOK_KEY, 'all');
    go({ search: { ...cwd.source.search, look: 'all' } });
  };
  const showUnindexed = (dir) => go({ search: { within: dir, unindexed: true } });
  const findSimilar = (item) => go({ search: { like: item, within: null } });
  /** A result in its own folder, selected there. */
  const showInFolder = async (item) => {
    const dir = item.seq?.dir ?? item.path.replace(/[\\/][^\\/]*$/, '');
    if (!await go(dir)) return;
    pendingSelect.current = { names: new Set([item.name]), at: Date.now() };
    relist();
  };
  const transcribeItems = async (picked) => {
    try {
      await api.aiTranscribe(picked);
      const what = picked.length === 1 ? picked[0].name : plural(picked.length, 'item');
      toast(`Transcribing ${what}: see the footer's tasks`, 3000);
    } catch (e) {
      toast(String(e), 7000);
    }
  };
  const indexItems = async (picked) => {
    try {
      await api.aiIndex(picked);
      const what = picked.length === 1 ? picked[0].name : plural(picked.length, 'item');
      toast(`Indexing ${what} for search: see the footer's tasks`, 3000);
    } catch (e) {
      toast(String(e), 7000);
    }
  };

  /** Show `picked`'s numbered files as a sequence, or as files. */
  const regroup = async (picked, together) => {
    try {
      const names = await api.groupSet(picked, together);
      pendingSelect.current = { names: new Set(names), at: Date.now() };
      relist();
      toast(together ? `${names.join(', ')}: a sequence from now on` : `${plural(names.length, 'file')} from now on`, 3000);
    } catch (e) {
      toast(String(e), 7000);
    }
  };

  const copy = useCallback((text, label = text) => {
    copyText(text).then(() => {
      setClip(null); // what was cut isn't on the clipboard any more
      toast(`Copied ${label}`, 2000);
    }, () => toast("Couldn't copy to the clipboard"));
  }, [toast]);

  const onPath = async (text, revert) => {
    try {
      await go(await api.resolvePath(text));
    } catch (e) {
      toast(String(e));
      revert();
    }
  };

  // ── Operations ────────────────────────────────────────────────────────
  // Each refreshes the folder straight away (the watch would too, a moment
  // later) and selects what it made once that listing is in.

  const pickedItems = () => inOrder(sel, slots).map((s) => items.current[s]).filter(Boolean);

  const runOp = async (promise, { hint = '', rename = false } = {}) => {
    try {
      const out = await promise;
      if (out.message) toast(out.message + hint, 4000);
      if (out.dir && out.dir === cwd?.dir && out.select.length) {
        pendingSelect.current = { names: new Set(out.select), at: Date.now(), rename };
      }
      relist();
      return true;
    } catch (e) {
      toast(String(e), 7000);
      return false;
    } finally {
      contentRef.current?.focus();
    }
  };

  const refuseReadOnly = () => {
    if (readOnly) toast(ranked ? RESULTS_RO : READ_ONLY);
    return readOnly;
  };

  const startRename = (slot = selected) => {
    if (slot == null || refuseReadOnly()) return;
    setSel(single(slot));
    setRenaming(slot);
  };

  const commitRename = (slot, name) => {
    setRenaming(null);
    const item = items.current[slot];
    if (!item || name.trim() === item.name) {
      contentRef.current?.focus();
      return;
    }
    runOp(api.rename(item, name));
  };

  const trash = () => {
    const picked = pickedItems();
    if (!picked.length || refuseReadOnly()) return;
    runOp(api.trashItems(picked), { hint: ' · Ctrl+Z to undo' });
  };

  /** A folder made here, its name open to be typed. */
  const newFolder = () => {
    if (!cwd || refuseReadOnly()) return;
    // A filter would hide it from being named.
    if (isOn(filter)) setFilter(NO_FILTER);
    runOp(api.newFolder(cwd.dir), { rename: true });
  };

  // Cut and copied files go on the system's clipboard, so they paste into
  // other apps, and theirs here. Copying only reads: a share's too.
  const toClipboard = async (cutting) => {
    const picked = pickedItems();
    if (!picked.length || (cutting && refuseReadOnly())) return;
    const [what, it] = picked.length === 1 ? [picked[0].name, 'it'] : [plural(picked.length, 'item'), 'them'];
    try {
      await api.clipSet(picked, cutting);
      setClip(cutting ? { dir: cwd.dir, names: new Set(picked.map((i) => i.name)) } : null);
      toast(cutting ? `Cut ${what}: Ctrl+V moves ${it} to another folder` : `Copied ${what}: Ctrl+V pastes ${it}`, 3000);
    } catch (e) {
      toast(String(e), 7000);
    }
  };
  const cut = () => toClipboard(true);
  const copyItems = () => toClipboard(false);

  const paste = async (dest = cwd?.dir) => {
    if (dest === cwd?.dir && refuseReadOnly()) return;
    if (dest && await runOp(api.paste(dest))) setClip(null);
  };

  // Another app may have copied something since: what's cut here isn't then.
  useEffect(() => {
    if (!clip) return undefined;
    const check = () => api.clipPeek().then((c) => (c?.ours && c.cut) || setClip(null), () => {});
    window.addEventListener('focus', check);
    return () => window.removeEventListener('focus', check);
  }, [clip]);

  const undo = () => runOp(api.undo());

  const pullItems = async (picked, into = null) => {
    if (!picked.length) return;
    if (!project) {
      toast(NO_PROJECT, 6000);
      return;
    }
    if (inCurrent) {
      toast(`Already in ${project.name}`);
      return;
    }
    try {
      await api.pull(picked, project.root, into);
      const what = picked.length === 1 ? picked[0].name : plural(picked.length, 'item');
      toast(`Pulling ${what} into ${project.name}`, 3000);
    } catch (e) {
      toast(String(e), 7000);
    }
  };

  const pickProject = async (dir) => {
    try {
      const p = await api.projectAt(dir);
      setProject(p);
      toast(`${p.name} is the project: pulls go there`, 3000);
    } catch (e) {
      toast(String(e), 7000);
    }
  };

  const copyPaths = () => {
    const picked = pickedItems();
    if (!picked.length) return;
    copy(picked.map(pathOf).join('\n'), picked.length === 1 ? pathOf(picked[0]) : plural(picked.length, 'path'));
  };

  /** The Tasks submenu: the built-in ones, then yours; one taking nothing picked is greyed. */
  const taskEntries = () => {
    const entry = (p) => ({
      label: p.label,
      onClick: () => openTasks(p.id),
      ...(p.fuk?.off ? { disabled: true, title: p.fuk.off }
        : pickedItems().some((i) => takes(p, i)) ? {}
          : { disabled: true, title: p.recipe ? `Takes ${p.recipe.types.join(', ')}` : p.fuk ? FUK_TAKES[p.fuk.task] : NO_TASK }),
    });
    const mine = presets.filter((p) => p.recipe);
    const fuk = presets.filter((p) => p.fuk);
    const picked = pickedItems();
    const indexOff = ai.status?.state === 'none' ? NO_AI
      : picked.some((i) => forSearch(i) || i.kind === 'dir') ? null : 'Indexing takes pictures, videos, sequences and folders';
    const index = {
      label: 'Index for search',
      onClick: () => indexItems(picked.filter((i) => forSearch(i) || i.kind === 'dir')),
      ...(indexOff ? { disabled: true, title: indexOff } : {}),
    };
    const soundOff = ai.status?.state === 'none' ? NO_AI
      : picked.some((i) => forSound(i) || i.kind === 'dir') ? null : 'Transcribing takes videos, sound files and folders';
    const transcribe = {
      label: 'Transcribe',
      onClick: () => transcribeItems(picked.filter((i) => forSound(i) || i.kind === 'dir')),
      ...(soundOff ? { disabled: true, title: soundOff } : {}),
    };
    return [
      ...presets.filter((p) => !p.recipe && !p.fuk).map(entry),
      ...(fuk.length ? ['-', ...fuk.map(entry)] : []),
      ...(mine.length ? ['-', ...mine.map(entry)] : []),
      '-',
      index,
      transcribe,
    ];
  };

  /** The task dialog for the selection, on `preset` (else the last one run). */
  const openTasks = async (asked) => {
    // Fresh from the menu; from Ctrl+T, config.toml's [[task]]s read again.
    const list = asked ? presets : await api.taskPresets().then((l) => { setPresets(l); return l; }, () => presets);
    const preset = asked ?? localStorage.getItem(LAST_TASK);
    const named = list.find((p) => p.id === asked);
    if (named?.fuk?.off) {
      toast(named.fuk.off, 5000);
      return;
    }
    // FUK's when it's off: not to be opened on.
    const usable = (p) => !p.fuk?.off;
    const picked = pickedItems().filter((i) => (named ? takes(named, i) : list.some((p) => usable(p) && takes(p, i))));
    if (!picked.length || !list.length) {
      if (pickedItems().length) {
        toast(named?.recipe ? `${named.label} takes ${named.recipe.types.join(', ')}` : named?.fuk ? FUK_TAKES[named.fuk.task] : NO_TASK);
      }
      return;
    }
    // Only pictures: a task that takes them (Frames), not one that'd refuse them all.
    const stills = picked.every((i) => i.kind === 'file' && i.media === 'image');
    const fits = (p) => p && usable(p) && picked.some((i) => takes(p, i)) && (asked || p.recipe || !stills || p.stills);
    const chosen = list.find((p) => p.id === preset);
    const id = fits(chosen) ? chosen.id : (list.find(fits) ?? list[0]).id;
    setTaskDialog({ items: picked, preset: id });
  };

  const runTask = async (items, spec) => {
    setTaskDialog(null);
    localStorage.setItem(LAST_TASK, spec.preset);
    try {
      const [queued, errors, skipped = 0] = await api.taskRun(items, spec);
      const label = presets.find((p) => p.id === spec.preset)?.label ?? 'task';
      const fresh = skipped ? `${plural(skipped, 'item')} already up to date` : '';
      if (queued) toast(`${label}: ${plural(queued, 'job')} queued${fresh ? `, ${fresh}` : ''}`, 3000);
      else if (skipped && !errors.length) toast(`${label}: ${fresh}, nothing to do`, 3000);
      if (errors.length) toast(errors.length === 1 ? errors[0] : `${plural(errors.length, 'item')} couldn't run: ${errors[0]}`, 7000);
    } catch (e) {
      toast(String(e), 7000);
    }
  };

  // Nuke takes no drops from a Wayland app: its Read nodes go on the
  // clipboard instead, for Ctrl+V in the Node Graph.
  const copyForNuke = async () => {
    const picked = pickedItems();
    if (!picked.some(forNuke)) return;
    try {
      const r = await api.nukeReads(picked);
      const left = r.skipped ? ` (${r.skipped} left out)` : '';
      copy(r.text, `${plural(r.count, 'Read node')} for Nuke${left}: Ctrl+V in its Node Graph`);
    } catch (e) {
      toast(String(e), 7000);
    }
  };

  // ── Selection and menus ─────────────────────────────────────────────

  const openTabRef = useRef(null);
  openTabRef.current = openTab;
  const onPick = useCallback((slot, e) => {
    if (e.button === 2) {
      // Right-click on something already selected keeps the selection.
      setSel((s) => (s.picked.has(slot) ? s : single(slot)));
      return;
    }
    if (e.button === 1 && items.current[slot]?.kind === 'dir') {
      e.preventDefault(); // no autoscroll
      openTabRef.current(items.current[slot].path, { behind: true });
    }
    if (e.button !== 0) return;
    if (e.shiftKey) {
      e.preventDefault(); // no text selection
      setSel((s) => range(s, slot, slots, e.ctrlKey || e.metaKey));
    } else if (e.ctrlKey || e.metaKey) setSel((s) => toggle(s, slot));
    else {
      // A press on one of several selected items may start dragging them
      // all; only a release without a drag narrows to the one.
      const keep = sel.picked.has(slot) && sel.picked.size > 1;
      if (!keep) setSel(single(slot));
      drag.current = { x: e.clientX, y: e.clientY, slot, narrow: keep, active: false };
    }
  }, [slots, sel, items]);

  // Dragging items onto a folder (in the view or the sidebar) moves them
  // there. Pointer events rather than HTML drag and drop: the webview's
  // own file drop handling stays out of it. Past the window's edge the
  // drag becomes the system's, carrying the items' files to whatever app
  // is under it (a server share's too: dragging out only ever copies).
  const dragItems = useRef([]);
  dragItems.current = pickedItems();
  useEffect(() => {
    const target = (x, y) => document.elementFromPoint(x, y)?.closest('[data-drop]')?.dataset.drop ?? null;
    const onMove = (e) => {
      const d = drag.current;
      if (!d) return;
      if (!d.active) {
        if (Math.hypot(e.clientX - d.x, e.clientY - d.y) < 6) return;
        if (!(e.buttons & 1)) {
          drag.current = null;
          return;
        }
        d.active = true;
        d.items = dragItems.current;
        d.paths = new Set(d.items.map((i) => i.path));
      }
      if (e.clientX < 0 || e.clientY < 0 || e.clientX >= window.innerWidth || e.clientY >= window.innerHeight) {
        drag.current = null;
        setDragView(null);
        api.dragOut(d.items).catch((err) => toast(`Couldn't drag out: ${err}`, 7000));
        return;
      }
      let over = readOnly ? null : target(e.clientX, e.clientY);
      // Not onto one of the items being dragged, nor where they already are.
      if (over != null && (d.paths.has(over) || over === cwd?.dir)) over = null;
      d.over = over;
      const n = d.items.length;
      setDragView({
        x: e.clientX, y: e.clientY, over, label: n === 1 ? d.items[0].name : plural(n, 'item'),
      });
    };
    const onUp = () => {
      const d = drag.current;
      drag.current = null;
      if (!d) return;
      if (d.active) {
        setDragView(null);
        if (d.over) runOp(api.moveItems(d.items, d.over), { hint: ' · Ctrl+Z to undo' });
      } else if (d.narrow) setSel(single(d.slot));
    };
    const onKey = (e) => {
      if (e.key === 'Escape' && drag.current?.active) {
        drag.current = null;
        setDragView(null);
      }
    };
    window.addEventListener('mousemove', onMove);
    window.addEventListener('mouseup', onUp);
    window.addEventListener('keydown', onKey, true);
    return () => {
      window.removeEventListener('mousemove', onMove);
      window.removeEventListener('mouseup', onUp);
      window.removeEventListener('keydown', onKey, true);
    };
  });

  const openMenu = async (slot, e) => {
    e.preventDefault();
    e.stopPropagation();
    const at = { x: e.clientX, y: e.clientY };
    if (slot == null) setSel(EMPTY);
    // Apps only for a single item: one launch per pick.
    const item = slot == null ? null : items.current[slot];
    const one = item && (!sel.picked.has(slot) || sel.picked.size <= 1);
    // Where the item would land, for the pull entry's note and "Pull to…".
    const canPull = item && project && !within(cwd?.dir, project.root);
    const [label, held, apps, landing] = await Promise.all([
      api.undoLabel().catch(() => null),
      api.clipPeek().catch(() => null),
      one ? api.openWithList(item).catch(() => []) : [],
      canPull ? api.pullPreview([item], project.root).then((l) => l[0], () => null) : null,
      // config.toml's [[task]]s as they are now.
      api.taskPresets().then(setPresets, () => {}),
    ]);
    setMenu({ ...at, slot, undo: label, clip: held, apps, landing });
  };
  const closeMenu = useCallback(() => setMenu(null), []);

  const menuEntries = () => {
    const undoEntry = {
      label: menu.undo ?? 'Undo', keys: 'Ctrl+Z', disabled: !menu.undo, onClick: undo,
    };
    const ro = readOnly ? { disabled: true, title: ranked ? RESULTS_RO : READ_ONLY } : {};
    if (menu.slot == null) {
      const here = { kind: 'dir', name: cwd?.name, path: cwd?.dir };
      const aiOff = ai.status?.state === 'none' ? { disabled: true, title: NO_AI } : {};
      return [
        { label: 'New folder', keys: 'Ctrl+Shift+N', onClick: newFolder, ...ro },
        { label: menu.clip ? `Paste ${plural(menu.clip.count, 'item')}` : 'Paste', keys: 'Ctrl+V', disabled: !menu.clip, onClick: () => paste(), ...ro },
        undoEntry,
        '-',
        { label: 'Select all', keys: 'Ctrl+A', onClick: () => setSel((s) => all(slots, s)) },
        { label: 'Refresh', keys: 'F5', onClick: refresh },
        { label: 'New tab', keys: 'Ctrl+N', onClick: newTab },
        { label: 'Filter…', keys: 'Ctrl+Shift+F', onClick: openFilter },
        {
          label: 'Sort by',
          submenu: [...(ranked ? [['match', 'Best match']] : []), ...SORTS].map(([by, label]) => ({
            label,
            keys: sort.by !== by ? undefined : by === 'match' ? '✓' : sort.desc ? '↓' : '↑',
            onClick: () => setSort(by === 'match' ? BY_MATCH : sortBy(sort, by)),
          })),
        },
        ...(cwd?.dir ? [
          { label: 'Copy folder path', onClick: () => copy(cwd.dir) },
          '-',
          // The open folder, all the way down (on a share too: it's only read).
          { label: 'Index this folder for search', onClick: () => indexItems([here]), ...aiOff },
          { label: "Show what isn't indexed here", onClick: () => showUnindexed(cwd.dir), ...aiOff },
          { label: 'Transcribe this folder', onClick: () => transcribeItems([here]), ...aiOff },
        ] : []),
        ...(!readOnly && project?.root !== cwd.dir
          ? ['-', { label: 'Set this folder as project', onClick: () => pickProject(cwd.dir) }]
          : []),
      ];
    }
    const item = items.current[menu.slot];
    if (!item) return []; // gone since the menu opened
    const many = sel.picked.size > 1;
    const n = sel.picked.size;
    const launch = (app) => () => api.openWith(item, app.id).then(toast, (e) => toast(String(e), 7000));
    const configured = menu.apps.filter((a) => a.configured);
    const desktop = menu.apps.filter((a) => !a.configured);
    // A sequence opens only through an app; a folder or file also by itself.
    const canOpen = !many && (item?.kind !== 'seq' || menu.apps.some((a) => a.default));
    let pullOff = null;
    if (!project) pullOff = NO_PROJECT;
    else if (inCurrent) pullOff = `Already in ${project.name}`;
    const off = pullOff ? { disabled: true, title: pullOff } : {};
    const [base, dest] = menu.landing ?? [];
    const pullEntries = [
      {
        label: project ? `Pull ${many ? `${n} items ` : ''}to ${project.name}` : 'Pull to project',
        note: !many && dest ? under(dest, project.root) : undefined,
        keys: 'Ctrl+P',
        onClick: () => pullItems(pickedItems()),
        ...off,
      },
      {
        label: 'Pull to…',
        onClick: () => setPullDialog({ items: pickedItems(), base: base ?? project.root }),
        ...off,
      },
      ...(item?.kind === 'dir' && !many && !readOnly && project?.root !== item.path
        ? [{ label: 'Set as project', onClick: () => pickProject(item.path) }]
        : []),
    ];
    return [
      { label: 'Open', keys: 'Enter', disabled: !canOpen, onClick: () => activate(menu.slot) },
      ...(!many && item?.kind === 'dir'
        ? [{ label: 'Open in new tab', keys: 'Middle click', onClick: () => openTab(item.path) }]
        : []),
      ...(!many && item?.thumb
        ? [{ label: 'View large', keys: 'Space', onClick: () => { setSel(single(menu.slot)); setViewing(true); } }]
        : []),
      ...(ranked && !many ? [{ label: 'Show in folder', onClick: () => showInFolder(item) }] : []),
      ...configured.map((a) => ({ label: `Open in ${a.name}`, keys: a.default ? 'default' : undefined, onClick: launch(a) })),
      ...(desktop.length
        ? [{ label: 'Open with', submenu: desktop.map((a) => ({ label: a.name, onClick: launch(a) })) }]
        : []),
      '-',
      { label: 'Rename…', keys: 'F2', disabled: many, onClick: () => startRename(menu.slot), ...ro },
      // Only how WTF shows them, so on a share too.
      ...(pickedItems().every((i) => i.seq)
        ? [{ label: 'Separate into files', title: "They aren't frames: show each on its own", onClick: () => regroup(pickedItems(), false) }]
        : pickedItems().every(numbered)
          ? [{ label: 'Group as sequence', title: 'With all that are numbered like it', onClick: () => regroup(pickedItems(), true) }]
          : []),
      { label: many ? `Cut ${n} items` : 'Cut', keys: 'Ctrl+X', onClick: cut, ...ro },
      { label: many ? `Copy ${n} items` : 'Copy', keys: 'Ctrl+C', onClick: copyItems },
      ...(item?.kind === 'dir' && !many
        ? [{ label: 'Paste into folder', disabled: !menu.clip, onClick: () => paste(item.path), ...ro }]
        : []),
      { label: many ? `Copy ${n} paths` : 'Copy path', keys: 'Ctrl+Shift+C', onClick: copyPaths },
      {
        label: 'Copy for Nuke',
        onClick: copyForNuke,
        ...(pickedItems().some(forNuke) ? {} : { disabled: true, title: "Nuke's Read takes sequences, pictures and videos" }),
      },
      {
        label: 'Tasks',
        keys: 'Ctrl+T',
        ...(pickedItems().some((i) => forAnyTask(i) || forSearch(i) || forSound(i))
          ? { submenu: taskEntries() }
          : { disabled: true, title: NO_TASK }),
      },
      {
        label: 'Find similar',
        onClick: () => findSimilar(item),
        ...(many || !forSearch(item) ? { disabled: true, title: 'Finds what looks like one picture, video or sequence' }
          : ai.status?.state === 'none' ? { disabled: true, title: NO_AI } : {}),
      },
      '-',
      ...pullEntries,
      '-',
      { label: many ? `Move ${n} items to the trash` : 'Move to the trash', keys: 'Delete', onClick: trash, ...ro },
      '-',
      undoEntry,
    ];
  };

  // Window-wide shortcuts. The editing ones leave a text field alone.
  useEffect(() => {
    const onKey = (e) => {
      const ctrl = e.ctrlKey || e.metaKey;
      const typing = isTyping(e.target);
      const key = e.key.length === 1 ? e.key.toLowerCase() : e.key;
      let done = true;
      if (e.altKey && key === 'ArrowLeft') back();
      else if (e.altKey && key === 'ArrowRight') forward();
      else if (e.altKey && key === 'ArrowUp') up();
      else if (key === 'Backspace' && !typing) up();
      else if (ctrl && key === 'l') {
        pathRef.current?.focus();
        pathRef.current?.select();
      } else if (ctrl && e.shiftKey && key === 'f') openFilter();
      else if (ctrl && key === 'f') {
        searchRef.current?.focus();
        searchRef.current?.select();
      } else if (ctrl && key === 'h') setShowHidden((s) => !s);
      else if (ctrl && e.shiftKey && key === 'n') newFolder();
      else if (ctrl && key === 'n') newTab();
      else if (ctrl && key === 'w') closeTab(tab);
      // By code: GTK names Shift+Tab's key otherwise.
      else if (ctrl && e.code === 'Tab') stepTab(e.shiftKey ? -1 : 1);
      else if (ctrl && key === 'PageDown') stepTab(1);
      else if (ctrl && key === 'PageUp') stepTab(-1);
      else if (ctrl && key === '1') setView('grid');
      else if (ctrl && key === '2') setView('list');
      else if (key === 'F5' || (ctrl && key === 'r')) refresh();
      else if (typing) done = false;
      else if (key === 'Escape') setSel(EMPTY);
      else if (key === ' ' && !e.altKey && !ctrl && selected != null) setViewing(true);
      else if (key === 'F2') startRename();
      else if (key === 'Delete') trash();
      else if (ctrl && e.shiftKey && key === 'c') copyPaths();
      // Selected text (the details') copies as text.
      else if (ctrl && key === 'c' && String(window.getSelection())) done = false;
      else if (ctrl && key === 'c') copyItems();
      else if (ctrl && key === 'x') cut();
      else if (ctrl && key === 'v') paste();
      else if (ctrl && key === 'z') undo();
      else if (ctrl && key === 'p') pullItems(pickedItems());
      else if (ctrl && key === 't') openTasks();
      else if (ctrl && key === 'a') setSel((s) => all(slots, s));
      else done = false;
      if (done) e.preventDefault();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  // Arrow keys move the selection through the view (Shift extends it);
  // Enter opens the focused item.
  const onContentKey = (e) => {
    if (e.altKey || e.ctrlKey || e.metaKey || !slots.length) return;
    const step = view === 'grid' ? columns.current : 1;
    const pos = selected == null ? -1 : slots.indexOf(selected);
    const page = view === 'grid' ? step * 3 : 20;
    const moves = {
      ArrowRight: view === 'grid' ? 1 : 0, ArrowLeft: view === 'grid' ? -1 : 0,
      ArrowDown: step, ArrowUp: -step, PageDown: page, PageUp: -page,
    };
    let target = null;
    if (e.key in moves && moves[e.key] !== 0) target = pos < 0 ? 0 : pos + moves[e.key];
    else if (e.key === 'Home') target = 0;
    else if (e.key === 'End') target = slots.length - 1;
    else if (e.key === 'Enter' && selected != null) {
      e.preventDefault();
      activate(selected);
      return;
    }
    if (target == null) return;
    e.preventDefault();
    target = Math.min(slots.length - 1, Math.max(0, target));
    const slot = slots[target];
    setSel((s) => (e.shiftKey ? range(s, slot, slots) : single(slot)));
    setScrollTo(target);
  };

  const selectedItem = selected == null ? null : items.current[selected] ?? null;
  const cutSlots = clip && cwd && clip.dir === cwd.dir
    ? new Set(slots.filter((s) => clip.names.has(items.current[s]?.name)))
    : null;
  const shared = {
    items: items.current,
    slots,
    sel,
    onPick,
    onMenu: openMenu,
    onActivate: activate,
    scrollTo,
    cut: cutSlots,
    renaming,
    dropOver: dragView?.over,
    pulled: inProject.size ? inProject : null,
    hits: cwd?.results?.hits ?? null,
    stacks,
    onStack,
    re: searched,
    onRename: commitRename,
    onRenameCancel: () => {
      setRenaming(null);
      contentRef.current?.focus();
    },
  };
  const preview = current(previews.current, selected, selectedItem);
  const meta = selected == null ? null : metas.current.get(selected);
  const thumb = current(thumbs.current, selected, selectedItem);

  // The large view follows the selection: Up and Down move it, and it
  // closes when there's nothing selected to show.
  const at = selected == null ? -1 : slots.indexOf(selected);
  const showViewer = viewing && at >= 0 && !!selectedItem;
  const neighbours = showViewer ? [items.current[slots[at - 1]], items.current[slots[at + 1]]] : [];
  const stepItem = useCallback((by) => {
    const i = slots.indexOf(selected);
    const next = slots[i + by];
    if (i < 0 || next == null) return;
    setSel(single(next));
    setScrollTo(i + by);
  }, [slots, selected]);
  const closeViewer = useCallback(() => {
    setViewing(false);
    contentRef.current?.focus();
  }, []);
  useEffect(() => {
    if (viewing && !showViewer) setViewing(false);
  }, [viewing, showViewer]);
  // Closed: the playback cache's RAM goes back (stepping between items
  // keeps it, so going back to one is instant).
  const wasShowing = useRef(false);
  useEffect(() => {
    if (wasShowing.current && !showViewer) api.playClose(true).catch(() => {});
    wasShowing.current = showViewer;
  }, [showViewer]);

  // Inspect the selection: header facts plus the large preview, ahead of the
  // grid's thumbnails. Debounced so arrowing through a folder only asks for
  // where it stops; skipped when both are already here.
  const inspectKey = selectedItem && selectedItem.kind !== 'dir'
    ? `${cwd?.req}|${selected}|${selectedItem.path}|${selectedItem.thumb}|${forced.current.has(selected)}`
    : null;
  useEffect(() => {
    if (!inspectKey || cwd?.req == null) return undefined;
    const item = selectedItem;
    const slot = selected;
    // Stale ones were carried over a refresh: shown, but asked for again.
    const m = metas.current.get(slot);
    const haveMeta = m?.path === item.path && !m.stale;
    const p = current(previews.current, slot, item);
    const havePreview = !item.thumb || (p && !p.stale && (p.state !== 'skipped' || !forced.current.has(slot)));
    if (haveMeta && havePreview) return undefined;
    const t = setTimeout(() => {
      const job = item.thumb ? { slot, source: item.thumb, force: forced.current.has(slot) } : null;
      api.inspect(cwd.req, slot, item.path, job).catch((e) => console.warn('inspect', e));
    }, 80);
    return () => clearTimeout(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [inspectKey]);

  return (
    <div className="wtf-app">
      <Header
        ref={pathRef}
        cwd={cwd}
        canBack={history.back.length > 0}
        canForward={history.forward.length > 0}
        onBack={back}
        onForward={forward}
        onUp={up}
        onPath={onPath}
        onRefresh={refresh}
        showHidden={showHidden}
        onToggleHidden={() => setShowHidden((s) => !s)}
        view={view}
        onView={setView}
        filtering={filtering}
        onFilter={() => (filtering ? closeFilter() : openFilter())}
        project={project}
        onProject={() => project && go(project.root)}
        onSearch={search}
        searchRef={searchRef}
        onNewFolder={newFolder}
        noNewFolder={!cwd || ranked ? 'Open a folder to make one in it' : readOnly ? READ_ONLY : null}
      />
      <div className="wtf-body">
        <Sidebar places={places} cwd={cwd} onNavigate={go} onNewTab={(path) => openTab(path, { behind: true })} dropOver={dragView?.over} />
        <div className="wtf-center">
        <Tabs tabs={shownTabs} active={tab} onPick={pickTab} onClose={closeTab} onNew={newTab} dropOver={dragView?.over} />
        {filtering && (
          <FilterBar
            filter={filter}
            onFilter={setFilter}
            sort={sort}
            onSort={setSort}
            ranked={ranked}
            has={has}
            shown={passing}
            total={every.length}
            reading={stats.reading}
            onClose={closeFilter}
            textRef={filterRef}
          />
        )}
        <main
          className="wtf-main"
          ref={contentRef}
          tabIndex={0}
          onKeyDown={onContentKey}
          onMouseDown={(e) => {
            // A click on empty space clears the selection, as in a file manager.
            if (!e.target.closest('.wtf-cell, .wtf-list-row, .wtf-list-head') && !e.ctrlKey && !e.shiftKey) setSel(EMPTY);
          }}
          onContextMenu={(e) => openMenu(null, e)}
        >
          {view === 'grid'
            ? (
              <Grid
                {...shared}
                onColumns={(n) => { columns.current = n; }}
                req={cwd?.req}
                thumbs={thumbs.current}
                forced={forced.current}
                onForce={force}
              />
            )
            : <ListView {...shared} sort={sort} onSort={(by) => setSort(sortBy(sort, by))} statOf={statting ? stats.statOf : null} />}
          {ranked && status?.state === 'done' && (
            <SearchNote
              cwd={cwd}
              count={every.length}
              stacked={[...stacks.values()].reduce((sum, s) => sum + (s.more ?? 0), 0)}
              unstacked={unstacked === 'all'}
              onUnstack={() => setUnstacked((s) => (s === 'all' ? null : 'all'))}
              onClosest={showClosest}
              onExcluded={showExcluded}
              onBoth={searchBoth}
              onIndex={() => indexItems(every.map((i) => items.current[i]))}
            />
          )}
          {isOn(filter) && !slots.length && every.length > 0 && !stats.reading && (
            <div className="wtf-search-none">
              <strong>Nothing here matches the filter</strong>
              <button type="button" className="wtf-btn" onClick={() => setFilter(NO_FILTER)}>Clear the filter</button>
            </div>
          )}
        </main>
        </div>
        <Detail
          item={selectedItem}
          count={sel.picked.size}
          cwd={cwd}
          hit={cwd?.results?.hits.get(selected) ?? null}
          re={searched}
          status={status}
          meta={meta}
          preview={preview}
          thumb={thumb}
          onCopy={copy}
          onForce={() => force(selected)}
          onView={() => setViewing(true)}
        />
        {showViewer && (
          <Viewer
            key={selectedItem.path}
            item={selectedItem}
            meta={meta?.path === selectedItem.path ? meta : null}
            placeholder={[preview, thumb].find((p) => p?.state === 'ok')?.url ?? null}
            neighbours={neighbours}
            at={cwd?.results?.hits.get(selected)?.t ?? null}
            found={cwd?.results?.hits.get(selected)?.line?.start ?? null}
            re={searched}
            transcripts={!ai.status || ai.status.state === 'none' ? false : ai.status.state === 'ready' ? 'auto' : 'ask'}
            onAiStarted={ai.check}
            onStep={stepItem}
            onClose={closeViewer}
            onColour={refresh}
          />
        )}
      </div>
      <Footer status={status} count={items.current.length} storage={cwd?.storage}>
        <AiStatus ai={ai} working={aiTask?.task} onError={(e) => toast(e, 9000)} onSay={(m) => toast(m, 5000)} />
        <Transfers
          jobs={jobs}
          tasks={taskJobs}
          onClear={() => {
            clearPulls();
            clearTasks();
          }}
          onOpenDest={go}
          onReveal={showInFolder}
          onCopy={copy}
        />
      </Footer>
      {dragView && (
        <div className="wtf-drag" style={{ left: dragView.x + 14, top: dragView.y + 10 }}>
          {dragView.over ? `Move ${dragView.label} to ${dragView.over.split(/[\\/]/).pop() || dragView.over}` : dragView.label}
        </div>
      )}
      {taskDialog && (
        <TaskDialog
          items={taskDialog.items}
          presets={presets}
          initial={taskDialog.preset}
          project={project}
          readOnly={readOnly}
          onRun={(spec) => runTask(taskDialog.items, spec)}
          onCancel={() => setTaskDialog(null)}
        />
      )}
      {pullDialog && project && (
        <PullDialog
          count={pullDialog.items.length}
          name={pullDialog.items[0]?.name}
          project={project}
          base={pullDialog.base}
          onPull={(dir) => {
            setPullDialog(null);
            pullItems(pullDialog.items, dir);
            contentRef.current?.focus();
          }}
          onCancel={() => {
            setPullDialog(null);
            contentRef.current?.focus();
          }}
        />
      )}
      {menu && <ContextMenu x={menu.x} y={menu.y} entries={menuEntries()} onClose={closeMenu} />}
      <Toasts toasts={toasts} />
    </div>
  );
}
