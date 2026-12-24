import { useCallback, useEffect, useRef, useState } from 'react';
import * as api from './api.js';
import { copyText } from './format.js';
import { current, useListing, useView } from './useListing.js';
import Header from './components/Header.jsx';
import Sidebar from './components/Sidebar.jsx';
import Grid from './components/Grid.jsx';
import ListView from './components/ListView.jsx';
import Detail from './components/Detail.jsx';
import Footer from './components/Footer.jsx';
import Toasts, { useToasts } from './components/Toasts.jsx';

const isTyping = (el) => el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.isContentEditable);

export default function App() {
  const { toasts, toast } = useToasts();
  // The selection follows its item when a refresh moves it to a new slot.
  const onRemap = useCallback((remap) => setSelected((s) => (s == null ? null : remap(s))), []);
  const {
    items, version, status, cwd, open, refresh: relist, thumbs, previews, metas, forced, force,
  } = useListing({ onError: toast, onRemap });
  const [places, setPlaces] = useState([]);
  const [showHidden, setShowHidden] = useState(false);
  const [view, setView] = useState('grid');
  const [selected, setSelected] = useState(null); // a slot, see useListing
  const [scrollTo, setScrollTo] = useState(null); // a position in `slots`
  const [history, setHistory] = useState({ back: [], forward: [] });
  const columns = useRef(1);
  const pathRef = useRef(null);
  const contentRef = useRef(null);
  const slots = useView(items, version, showHidden);

  const go = useCallback(async (path, how = 'push') => {
    const from = cwd?.dir;
    setSelected(null);
    setScrollTo(null);
    try {
      const opened = await open(path);
      if (from && opened.dir !== from) {
        setHistory((h) => {
          if (how === 'push') return { back: [...h.back, from], forward: [] };
          if (how === 'back') return { back: h.back.slice(0, -1), forward: [...h.forward, from] };
          if (how === 'forward') return { back: [...h.back, from], forward: h.forward.slice(0, -1) };
          return h;
        });
      }
      contentRef.current?.focus();
    } catch (e) {
      toast(String(e));
    }
  }, [cwd, open, toast]);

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

  const activate = useCallback((slot) => {
    const item = items.current[slot];
    if (!item) return;
    if (item.kind === 'dir') go(item.path);
    else if (item.kind === 'file') api.openDefault(item.path).catch((e) => toast(String(e)));
    else toast('Opening sequences arrives with Open With (milestone 3)');
  }, [items, go, toast]);

  const copy = useCallback((text) => {
    copyText(text).then(() => toast(`Copied ${text}`, 2000), () => toast("Couldn't copy to the clipboard"));
  }, [toast]);

  const onPath = async (text, revert) => {
    try {
      await go(await api.resolvePath(text));
    } catch (e) {
      toast(String(e));
      revert();
    }
  };

  // Window-wide shortcuts (the same set as the GTK version).
  useEffect(() => {
    const onKey = (e) => {
      const ctrl = e.ctrlKey || e.metaKey;
      const typing = isTyping(e.target);
      let done = true;
      if (e.altKey && e.key === 'ArrowLeft') back();
      else if (e.altKey && e.key === 'ArrowRight') forward();
      else if (e.altKey && e.key === 'ArrowUp') up();
      else if (e.key === 'Backspace' && !typing) up();
      else if (ctrl && e.key.toLowerCase() === 'l') {
        pathRef.current?.focus();
        pathRef.current?.select();
      } else if (ctrl && e.key.toLowerCase() === 'h') setShowHidden((s) => !s);
      else if (ctrl && e.key === '1') setView('grid');
      else if (ctrl && e.key === '2') setView('list');
      else if (e.key === 'F5' || (ctrl && e.key.toLowerCase() === 'r')) refresh();
      else if (e.key === 'Escape' && !typing) setSelected(null);
      else done = false;
      if (done) e.preventDefault();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  // Arrow keys move the selection through the view; Enter opens it.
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
    setSelected(slots[target]);
    setScrollTo(target);
  };

  const selectedItem = selected == null ? null : items.current[selected] ?? null;
  const shared = { items: items.current, slots, selected, onSelect: setSelected, onActivate: activate, scrollTo };
  const preview = current(previews.current, selected, selectedItem);
  const meta = selected == null ? null : metas.current.get(selected);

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
      />
      <div className="wtf-body">
        <Sidebar places={places} cwd={cwd} onNavigate={go} />
        <main
          className="wtf-main"
          ref={contentRef}
          tabIndex={0}
          onKeyDown={onContentKey}
          onMouseDown={(e) => {
            // A click on empty space clears the selection, as in a file manager.
            if (!e.target.closest('.wtf-cell, .wtf-list-row, .wtf-list-head')) setSelected(null);
          }}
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
            : <ListView {...shared} />}
        </main>
        <Detail
          item={selectedItem}
          cwd={cwd}
          status={status}
          meta={meta}
          preview={preview}
          thumb={current(thumbs.current, selected, selectedItem)}
          onCopy={copy}
          onForce={() => force(selected)}
        />
      </div>
      <Footer status={status} count={items.current.length} storage={cwd?.storage} />
      <Toasts toasts={toasts} />
    </div>
  );
}
