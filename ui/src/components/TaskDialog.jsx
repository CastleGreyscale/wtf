import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import * as api from '../api.js';

const SHOWN_ROWS = 6;
const memoryKey = (id) => `wtf.task.${id}`;

/** How this task last ran (colour and place), remembered per task. */
function remembered(preset) {
  try {
    return JSON.parse(localStorage.getItem(memoryKey(preset.id))) ?? {};
  } catch {
    return {};
  }
}

/**
 * Run a task on the selection: which task, its colour, where its files go,
 * and what they'll be called (from `task_preview`, with what can't run and
 * why) before anything starts.
 */
export default function TaskDialog({ items, presets, initial, project, readOnly, onRun, onCancel }) {
  const form = useRef(null);
  const [presetId, setPresetId] = useState(initial ?? presets[0]?.id);
  const preset = presets.find((p) => p.id === presetId) ?? presets[0];
  const [opts, setOpts] = useState(() => settingsFor(preset));
  const [preview, setPreview] = useState(null);

  // Off a server share by default: nothing is ever written there.
  function settingsFor(p) {
    const m = remembered(p);
    let place = m.place ?? (readOnly ? (project ? 'project' : 'folder') : 'beside');
    if (place === 'project' && !project) place = readOnly ? 'folder' : 'beside';
    return { shown: m.shown ?? p.shown, place, sub: m.sub ?? p.folder, dir: m.dir ?? '' };
  }

  const pick = (id) => {
    setPresetId(id);
    setOpts(settingsFor(presets.find((p) => p.id === id)));
  };

  const spec = {
    preset: preset.id,
    shown: opts.shown,
    place: opts.place,
    folder: opts.place === 'beside' ? opts.sub : opts.place === 'folder' ? opts.dir : null,
    project: project?.root ?? null,
  };
  const specKey = JSON.stringify(spec);

  useEffect(() => {
    let live = true;
    const t = setTimeout(() => {
      api.taskPreview(items, JSON.parse(specKey)).then(
        (list) => live && setPreview(list),
        (e) => live && setPreview([{ name: '', output: null, error: String(e) }]),
      );
    }, 150);
    return () => {
      live = false;
      clearTimeout(t);
    };
  }, [items, specKey]);

  useLayoutEffect(() => {
    form.current?.querySelector('input[type=radio]:checked')?.focus();
  }, []);

  const ok = preview?.filter((p) => p.output) ?? [];
  const bad = preview?.filter((p) => p.error) ?? [];
  const submit = (e) => {
    e.preventDefault();
    if (!ok.length) return;
    localStorage.setItem(memoryKey(preset.id), JSON.stringify(opts));
    onRun(spec);
  };
  const set = (k) => (e) => setOpts((o) => ({ ...o, [k]: e.target.value }));
  const what = items.length === 1 ? items[0].name : `${items.length} items`;

  return (
    <div className="wtf-modal-back" onMouseDown={(e) => e.target === e.currentTarget && onCancel()}>
      <form
        ref={form}
        className="wtf-modal wtf-task"
        role="dialog"
        aria-label="Run a task"
        onSubmit={submit}
        onKeyDown={(e) => {
          e.stopPropagation();
          if (e.key === 'Escape') onCancel();
        }}
      >
        <div className="wtf-modal-title">Run a task on {what}</div>

        <fieldset className="wtf-task-group">
          <legend className="wtf-modal-label">Task</legend>
          {presets.map((p) => (
            <label key={p.id} className={`wtf-task-choice${p.id === preset.id ? ' on' : ''}`}>
              <input type="radio" name="preset" checked={p.id === preset.id} onChange={() => pick(p.id)} />
              <span>
                <span className="wtf-task-choice-label">{p.label}</span>
                <span className="wtf-task-choice-note">{p.note} · .{p.ext}</span>
              </span>
            </label>
          ))}
        </fieldset>

        <fieldset className="wtf-task-group">
          <legend className="wtf-modal-label">Colour</legend>
          <div className="wtf-task-row">
            <label className={`wtf-task-pill${opts.shown ? ' on' : ''}`}>
              <input type="radio" name="shown" checked={opts.shown} onChange={() => setOpts((o) => ({ ...o, shown: true }))} />
              As shown
            </label>
            <label className={`wtf-task-pill${!opts.shown ? ' on' : ''}`}>
              <input type="radio" name="shown" checked={!opts.shown} onChange={() => setOpts((o) => ({ ...o, shown: false }))} />
              As stored
            </label>
          </div>
          <div className="wtf-modal-note">
            {opts.shown
              ? 'Through the view, as the large view shows it: EXR, and anything with its input colour set.'
              : 'The pixels as they are, no view applied.'}
          </div>
        </fieldset>

        <fieldset className="wtf-task-group">
          <legend className="wtf-modal-label">Output</legend>
          <label className={`wtf-task-place${opts.place === 'beside' ? ' on' : ''}`}>
            <input type="radio" name="place" checked={opts.place === 'beside'} onChange={() => setOpts((o) => ({ ...o, place: 'beside' }))} />
            <span>Beside each source, in</span>
            <input
              className="wtf-modal-input mono"
              value={opts.sub}
              onChange={set('sub')}
              onFocus={() => setOpts((o) => ({ ...o, place: 'beside' }))}
              spellCheck={false}
              autoComplete="off"
              aria-label="Subfolder"
            />
          </label>
          <label className={`wtf-task-place${opts.place === 'project' ? ' on' : ''}${project ? '' : ' off'}`}>
            <input type="radio" name="place" disabled={!project} checked={opts.place === 'project'} onChange={() => setOpts((o) => ({ ...o, place: 'project' }))} />
            <span>{project ? `In ${project.name}, where a pull would put it` : 'In the project (none yet)'}</span>
          </label>
          <label className={`wtf-task-place${opts.place === 'folder' ? ' on' : ''}`}>
            <input type="radio" name="place" checked={opts.place === 'folder'} onChange={() => setOpts((o) => ({ ...o, place: 'folder' }))} />
            <span>In</span>
            <input
              className="wtf-modal-input mono"
              value={opts.dir}
              placeholder="/a/folder"
              onChange={set('dir')}
              onFocus={() => setOpts((o) => ({ ...o, place: 'folder' }))}
              spellCheck={false}
              autoComplete="off"
              aria-label="Folder"
            />
          </label>
        </fieldset>

        <div className="wtf-task-preview" aria-live="polite">
          {preview == null && <div className="wtf-modal-note">Working out names…</div>}
          {ok.slice(0, SHOWN_ROWS).map((p) => (
            <div key={p.output} className="wtf-task-out mono" title={p.output}>{p.output}</div>
          ))}
          {ok.length > SHOWN_ROWS && <div className="wtf-modal-note">and {ok.length - SHOWN_ROWS} more</div>}
          {bad.slice(0, SHOWN_ROWS).map((p, i) => (
            <div key={`e${i}`} className="wtf-task-err">{p.error}</div>
          ))}
          {bad.length > SHOWN_ROWS && <div className="wtf-modal-note">and {bad.length - SHOWN_ROWS} more that can&apos;t run</div>}
        </div>

        <div className="wtf-modal-buttons">
          <button type="button" className="wtf-btn" onClick={onCancel}>Cancel</button>
          <button type="submit" className="wtf-btn primary" disabled={!ok.length}>
            {ok.length > 1 ? `Run on ${ok.length}` : 'Run'}
          </button>
        </div>
      </form>
    </div>
  );
}
