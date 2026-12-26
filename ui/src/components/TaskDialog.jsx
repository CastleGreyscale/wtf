import { Fragment, useEffect, useLayoutEffect, useRef, useState } from 'react';
import * as api from '../api.js';

const SHOWN_ROWS = 6;
const SIZES = [
  ['original', 'Original size'],
  ['half', 'Half'],
  ['quarter', 'Quarter'],
  ['width', 'To a width…'],
  ['hd', 'Fit HD (1920 × 1080)'],
  ['uhd', 'Fit UHD (3840 × 2160)'],
];
const memoryKey = (id) => `wtf.task.${id}`;
const BURN_KEY = 'wtf.task.burn';
/** What Transcribe can be told the speech is in ('' = Whisper finds out). */
const LANGUAGES = [
  ['', 'Language: detect'],
  ['en', 'English'],
  ['es', 'Spanish'],
  ['fr', 'French'],
  ['de', 'German'],
  ['it', 'Italian'],
  ['pt', 'Portuguese'],
  ['nl', 'Dutch'],
  ['ja', 'Japanese'],
  ['ko', 'Korean'],
  ['zh', 'Chinese'],
  ['ru', 'Russian'],
  ['ar', 'Arabic'],
  ['hi', 'Hindi'],
];
const SLOT_NAMES = ['Top left', 'Top centre', 'Top right', 'Bottom left', 'Bottom centre', 'Bottom right'];
const TOKENS = ['shot', 'version', 'name', 'file', 'frame', 'timecode', 'range', 'fps', 'res', 'colour', 'codec', 'date', 'project', 'user'];
const BURN_DEFAULT = {
  slots: ['{shot} {version}', '{name}', '{date}', '{colour}', '{codec}', '{timecode}  {frame}'],
  watermark: '',
  opacity: 0.25,
};

/** The burn-in's texts: one set for every task, as last used. */
function burnTexts() {
  try {
    const b = JSON.parse(localStorage.getItem(BURN_KEY));
    if (Array.isArray(b?.slots) && b.slots.length === 6) return { ...BURN_DEFAULT, ...b };
  } catch {
    // The default, then.
  }
  return BURN_DEFAULT;
}

/** Today by this machine's clock, YYYY-MM-DD. */
function today() {
  const d = new Date();
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

/** How this task last ran (codec, size, colour, place), remembered per task. */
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
  const [texts, setTexts] = useState(burnTexts);
  // Where a token clicked goes: the field last typed in.
  const lastField = useRef(5);

  // Off a server share by default: nothing is ever written there.
  function settingsFor(p) {
    const m = remembered(p);
    let place = m.place ?? (readOnly ? (project ? 'project' : 'folder') : 'beside');
    if (place === 'project' && !project) place = readOnly ? 'folder' : 'beside';
    const codec = p.codecs.some((c) => c.id === m.codec) ? m.codec : p.codecs[0]?.id ?? null;
    return {
      codec,
      size: SIZES.some(([s]) => s === m.size) ? m.size : p.size ?? 'original',
      width: m.width ?? '1920',
      shown: m.shown ?? p.shown,
      burn: m.burn ?? false,
      place,
      sub: m.sub ?? p.folder,
      dir: m.dir ?? '',
      language: m.language ?? '',
      speakers: m.speakers ?? true,
      model: p.fuk?.models.some((x) => x.id === m.model) ? m.model : p.fuk?.models[0]?.id ?? null,
      scale: p.fuk?.scales.includes(m.scale) ? m.scale : p.fuk?.scales[0] ?? null,
      highQuality: m.highQuality ?? false,
    };
  }

  // Each task's settings as changed in this dialog, kept while you look at another.
  const drafts = useRef({});
  const pick = (id) => {
    drafts.current[preset.id] = opts;
    setPresetId(id);
    setOpts(drafts.current[id] ?? settingsFor(presets.find((p) => p.id === id)));
  };

  // A recipe has none: its args say it all.
  const codec = preset.codecs.find((c) => c.id === opts.codec) ?? preset.codecs[0] ?? null;
  const recipe = preset.recipe;
  // EXR out keeps the scene's light: there's no "as shown" for it.
  const shown = !!codec?.display && opts.shown;
  const movie = codec?.kind === 'movie';
  const burning = movie && opts.burn;
  const spec = {
    preset: preset.id,
    codec: codec?.id ?? null,
    size: opts.size,
    width: opts.size === 'width' ? Number(opts.width) || null : null,
    shown,
    place: opts.place,
    folder: opts.place === 'beside' ? opts.sub : opts.place === 'folder' ? opts.dir : null,
    project: project?.root ?? null,
    burn: burning ? { ...texts, date: today(), project: project?.name ?? '' } : null,
    ...(preset.subtitles ? { language: opts.language || null, speakers: opts.speakers } : {}),
    ...(preset.fuk?.task === 'upres' ? { model: opts.model, scale: opts.scale } : {}),
    ...(preset.fuk?.task === 'hdr' ? { highQuality: opts.highQuality } : {}),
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

  const ok = preview?.filter((p) => p.output && !p.skip) ?? [];
  const skipped = preview?.filter((p) => p.skip) ?? [];
  const bad = preview?.filter((p) => p.error) ?? [];
  const submit = (e) => {
    e.preventDefault();
    if (!ok.length) return;
    localStorage.setItem(memoryKey(preset.id), JSON.stringify(opts));
    if (burning) localStorage.setItem(BURN_KEY, JSON.stringify(texts));
    onRun(spec);
  };
  const set = (k) => (e) => setOpts((o) => ({ ...o, [k]: e.target.value }));
  const setSlot = (i, text) => setTexts((t) => ({ ...t, slots: t.slots.map((s, j) => (j === i ? text : s)) }));
  const addToken = (tok) => {
    const at = lastField.current;
    const put = (s) => `${s}${s && !s.endsWith(' ') ? ' ' : ''}{${tok}}`;
    if (at === 'watermark') setTexts((t) => ({ ...t, watermark: put(t.watermark) }));
    else setSlot(at, put(texts.slots[at]));
  };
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
          {presets.map((p, i) => (
            <Fragment key={p.id}>
              {p.recipe && !presets[i - 1]?.recipe && <div className="wtf-task-mine">Yours, from config.toml</div>}
              {p.fuk && !presets[i - 1]?.fuk && <div className="wtf-task-mine">Run in FUK</div>}
              <label className={`wtf-task-choice${p.id === preset.id ? ' on' : ''}${p.fuk?.off ? ' off' : ''}`} title={p.fuk?.off ?? undefined}>
                <input type="radio" name="preset" checked={p.id === preset.id} disabled={!!p.fuk?.off} onChange={() => pick(p.id)} />
                <span>
                  <span className="wtf-task-choice-label">{p.label}</span>
                  <span className="wtf-task-choice-note">{p.fuk?.off ?? p.note}</span>
                </span>
              </label>
            </Fragment>
          ))}
        </fieldset>

        {recipe ? (
          <fieldset className="wtf-task-group">
            <legend className="wtf-modal-label">Runs</legend>
            <div className="wtf-task-cmd mono" title="As config.toml has it: {tokens} are filled in for each item">
              ffmpeg {recipe.args || '(no args)'}
            </div>
            <div className="wtf-modal-note">
              Makes <span className="mono">{recipe.output || '(no output name)'}</span>, for {recipe.types.join(', ')}. Change it in config.toml.
            </div>
          </fieldset>
        ) : preset.fuk?.task === 'hdr' ? (
          <fieldset className="wtf-task-group">
            <legend className="wtf-modal-label">SDR → HDR</legend>
            <div className="wtf-task-row">
              <select className="wtf-modal-input" value={codec?.id ?? ''} onChange={set('codec')} aria-label="EXR colour space">
                {preset.codecs.map((c) => (
                  <option key={c.id} value={c.id}>EXR · {c.label}</option>
                ))}
              </select>
            </div>
            <label className="wtf-task-check">
              <input type="checkbox" checked={opts.highQuality} onChange={(e) => setOpts((o) => ({ ...o, highQuality: e.target.checked }))} />
              High quality (steadier, about twice as long)
            </label>
            <div className="wtf-modal-note">
              A movie makes a folder of EXR frames and an HLG master beside it; a still, one EXR. FUK keeps its own copy in its history.
            </div>
          </fieldset>
        ) : preset.fuk?.task === 'upres' ? (
          <fieldset className="wtf-task-group">
            <legend className="wtf-modal-label">Upres</legend>
            <div className="wtf-task-row">
              <select className="wtf-modal-input" value={opts.model ?? ''} onChange={set('model')} aria-label="Upscaler">
                {preset.fuk.models.map((m) => <option key={m.id} value={m.id}>{m.label}</option>)}
              </select>
              {preset.fuk.scales.map((n) => (
                <label key={n} className={`wtf-task-pill${opts.scale === n ? ' on' : ''}`}>
                  <input type="radio" name="scale" checked={opts.scale === n} onChange={() => setOpts((o) => ({ ...o, scale: n }))} />
                  ×{n}
                </label>
              ))}
              <select className="wtf-modal-input" value={codec?.id ?? ''} onChange={set('codec')} aria-label="Output">
                {preset.codecs.map((c) => <option key={c.id} value={c.id}>{c.label} · {c.kind === 'frames' ? `.${c.ext} frames` : `.${c.ext}`}</option>)}
              </select>
            </div>
            <div className="wtf-modal-note">
              {opts.model === 'seedvr2'
                ? 'SeedVR2 restores the whole clip at once: steadier than frame by frame, and slower. FUK caps its longest side at 1920.'
                : 'Real-ESRGAN works frame by frame: quick, and it can flicker on generated footage.'}
              {preset.fuk.hint ? ` ${preset.fuk.hint}.` : ''}
            </div>
          </fieldset>
        ) : preset.subtitles ? (
          <fieldset className="wtf-task-group">
            <legend className="wtf-modal-label">Subtitles</legend>
            <div className="wtf-task-row">
              <select className="wtf-modal-input" value={codec?.id ?? ''} onChange={set('codec')} aria-label="Format">
                {preset.codecs.map((c) => (
                  <option key={c.id} value={c.id}>{c.label} · .{c.ext}</option>
                ))}
              </select>
              <select className="wtf-modal-input" value={opts.language} onChange={set('language')} aria-label="Language">
                {LANGUAGES.map(([id, label]) => <option key={id} value={id}>{label}</option>)}
              </select>
            </div>
            <label className="wtf-task-check">
              <input type="checkbox" checked={opts.speakers} onChange={(e) => setOpts((o) => ({ ...o, speakers: e.target.checked }))} />
              Speaker labels
            </label>
            <div className="wtf-modal-note">
              From the transcript, transcribed first where there isn't one yet. The language and speaker labels apply when it transcribes.
            </div>
          </fieldset>
        ) : (
          <>
            <fieldset className="wtf-task-group">
              <legend className="wtf-modal-label">Format</legend>
              <div className="wtf-task-row">
                <select className="wtf-modal-input" value={codec?.id ?? ''} onChange={set('codec')} aria-label="Codec" disabled={preset.codecs.length < 2}>
                  {preset.codecs.map((c) => (
                    <option key={c.id} value={c.id}>{c.label} · {c.kind === 'frames' ? `.${c.ext} frames` : `.${c.ext}`}</option>
                  ))}
                </select>
                <select className="wtf-modal-input" value={opts.size} onChange={set('size')} aria-label="Size">
                  {SIZES.map(([id, label]) => <option key={id} value={id}>{label}</option>)}
                </select>
                {opts.size === 'width' && (
                  <input
                    className="wtf-modal-input mono wtf-task-width"
                    type="number"
                    min={16}
                    max={16384}
                    step={2}
                    value={opts.width}
                    onChange={set('width')}
                    aria-label="Width"
                  />
                )}
              </div>
              {(opts.size === 'hd' || opts.size === 'uhd') && (
                <div className="wtf-modal-note">Fitted inside the frame, the shape kept, the rest padded black.</div>
              )}
            </fieldset>

            <fieldset className="wtf-task-group" disabled={!codec?.display}>
              <legend className="wtf-modal-label">Colour</legend>
              <div className="wtf-task-row">
                <label className={`wtf-task-pill${shown ? ' on' : ''}`}>
                  <input type="radio" name="shown" checked={shown} onChange={() => setOpts((o) => ({ ...o, shown: true }))} />
                  As shown
                </label>
                <label className={`wtf-task-pill${!shown ? ' on' : ''}`}>
                  <input type="radio" name="shown" checked={!shown} onChange={() => setOpts((o) => ({ ...o, shown: false }))} />
                  As stored
                </label>
              </div>
              <div className="wtf-modal-note">
                {!codec?.display
                  ? 'EXR keeps the light as it is: written as stored, no view.'
                  : shown
                    ? 'Through the view, as the large view shows it: EXR, and anything with its input colour set.'
                    : 'The pixels as they are, no view applied.'}
              </div>
            </fieldset>

            {movie && (
              <fieldset className="wtf-task-group">
                <legend className="wtf-modal-label">Burn-in</legend>
                <label className="wtf-task-check">
                  <input type="checkbox" checked={opts.burn} onChange={(e) => setOpts((o) => ({ ...o, burn: e.target.checked }))} />
                  Text on every frame
                </label>
                {opts.burn && (
                  <>
                    <div className="wtf-task-slots">
                      {SLOT_NAMES.map((label, i) => (
                        <input
                          key={label}
                          className="wtf-modal-input mono"
                          value={texts.slots[i]}
                          placeholder={label}
                          title={label}
                          aria-label={`Burn-in ${label.toLowerCase()}`}
                          onFocus={() => (lastField.current = i)}
                          onChange={(e) => setSlot(i, e.target.value)}
                          spellCheck={false}
                          autoComplete="off"
                        />
                      ))}
                    </div>
                    <div className="wtf-task-row wtf-task-mark">
                      <input
                        className="wtf-modal-input mono"
                        value={texts.watermark}
                        placeholder="Watermark, e.g. FOR REVIEW"
                        aria-label="Watermark"
                        onFocus={() => (lastField.current = 'watermark')}
                        onChange={(e) => setTexts((t) => ({ ...t, watermark: e.target.value }))}
                        spellCheck={false}
                        autoComplete="off"
                      />
                      <input
                        type="range"
                        min={0.05}
                        max={1}
                        step={0.05}
                        value={texts.opacity}
                        disabled={!texts.watermark.trim()}
                        aria-label="Watermark opacity"
                        title="Watermark opacity"
                        onChange={(e) => setTexts((t) => ({ ...t, opacity: Number(e.target.value) }))}
                      />
                      <span className="wtf-task-pct mono">{Math.round(texts.opacity * 100)}%</span>
                    </div>
                    <div className="wtf-task-tokens">
                      {TOKENS.map((tok) => (
                        <button key={tok} type="button" className="wtf-task-token mono" onMouseDown={(e) => e.preventDefault()} onClick={() => addToken(tok)}>
                          {`{${tok}}`}
                        </button>
                      ))}
                    </div>
                  </>
                )}
              </fieldset>
            )}
          </>
        )}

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
            <div key={p.output} className="wtf-task-out mono" title={p.output}>
              {p.output}
              {p.replaces && <span className="wtf-task-tag">replaces an older one</span>}
            </div>
          ))}
          {ok.length > SHOWN_ROWS && <div className="wtf-modal-note">and {ok.length - SHOWN_ROWS} more</div>}
          {skipped.length > 0 && (
            <div className="wtf-modal-note" title={skipped.map((p) => p.output).join('\n')}>
              {skipped.length === 1 ? `${skipped[0].name} is` : `${skipped.length} are`} up to date already: left alone
            </div>
          )}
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
