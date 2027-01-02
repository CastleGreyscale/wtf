// A fake backend for the browser (see api.js): a small invented tree with
// folders, files and sequences (one with gaps), streamed in two batches the
// way wtf-core does, plus drawn thumbnails and made-up metadata. Anything
// under /mnt/server is a "share": big EXRs there wait for a click, as the
// real thing does. ~/shows/demo is a project (01_projects + 02_assets) to
// pull into. Never loaded inside the app.

const HOME = '/home/artist';
const remote = (path) => path.startsWith('/mnt/server');
const PROJECT = `${HOME}/shows/demo`;
const START = `${PROJECT}/sh010`;

function seq(dir, prefix, ext, first, last, gaps = [], pad = 4) {
  const missing = gaps.reduce((n, [a, b]) => n + b - a + 1, 0);
  const span = last - first + 1;
  const name = `${prefix}${'#'.repeat(pad)}.${ext}`;
  const fmt = (g) => g.map(([a, b]) => (a === b ? `${a}` : `${a}–${b}`)).join(', ');
  const frame = (f) => `${dir}/${prefix}${String(f).padStart(pad, '0')}.${ext}`;
  return {
    name, path: frame(first), kind: 'seq', hidden: false,
    ext, media: 'image', thumb: frame(Math.round((first + last) / 2)),
    remake: (d, p = prefix, e = ext) => seq(d, p, e, first, last, gaps, pad),
    seq: {
      range: `[${first}–${last}]`, count: span - missing, span, missing, gaps: fmt(gaps), padding: pad, dir, prefix,
      first, last, gapList: gaps,
      patterns: [
        { label: '####', name, full: `${dir}/${name}` },
        { label: '%04d', name: `${prefix}%04d.${ext}`, full: `${dir}/${prefix}%04d.${ext}` },
        { label: '$F4', name: `${prefix}$F4.${ext}`, full: `${dir}/${prefix}$F4.${ext}` },
      ],
    },
  };
}

const MEDIA = { exr: 'image', png: 'image', jpg: 'image', mov: 'video', mp4: 'video', wav: 'audio', nk: 'scene', blend: 'scene' };
const file = (dir, name) => {
  const ext = name.includes('.') ? name.split('.').pop() : null;
  const media = MEDIA[ext] || 'other';
  const thumb = media === 'image' || media === 'video' || media === 'audio' ? `${dir}/${name}` : null;
  return {
    name, path: `${dir}/${name}`, kind: 'file', hidden: name.startsWith('.'), ext, media, thumb, seq: null,
    remake: (d, n = name) => file(d, n),
  };
};
const folder = (dir, name) => ({
  name, path: `${dir}/${name}`, kind: 'dir', hidden: name.startsWith('.'), ext: null, media: 'other', thumb: null, seq: null,
  remake: (d, n = name) => folder(d, n),
});

function initial(dir) {
  if (dir === PROJECT) return [folder(dir, '01_projects'), folder(dir, '02_assets'), folder(dir, 'sh010')];
  if (dir === `${PROJECT}/02_assets`) return ['02_images', '03_audio', '06_stock'].map((n) => folder(dir, n));
  // Under the project's asset folders: empty until something's pulled there.
  if (dir.startsWith(`${PROJECT}/02_assets/`)) return [];
  // An old proxy of the ref, made before the ref last changed.
  if (dir === `${START}/Proxy`) return [{ ...file(dir, 'sh010_ref.mov'), stale: true }];
  // Folders other than the start one hold a few files of their own, so a
  // paste into them doesn't clash. Shares have plates and refs to pull.
  if (dir !== START) {
    const base = dir.split('/').pop() || 'root';
    const own = [folder(dir, 'old'), ...[1, 2, 3].map((i) => file(dir, `${base}_${i}.jpg`)), file(dir, 'notes.txt')];
    if (remote(dir)) {
      own.push(seq(dir, `${base}_plate.`, 'exr', 1001, 1100), file(dir, `${base}_ref.mov`), file(dir, 'room_tone.wav'));
    }
    return own;
  }
  const items = [
    folder(dir, 'comp'), folder(dir, 'plates'), folder(dir, 'renders'), folder(dir, 'Proxy'), folder(dir, '.cache'),
    seq(dir, 'sh010_plate.', 'exr', 1001, 1240),
    seq(dir, 'sh010_comp_v003.', 'exr', 1001, 1240, [[1107, 1107], [1180, 1182]]),
    seq(dir, 'sh020_matte.', 'png', 1, 96),
    file(dir, 'sh010_ref.mov'), file(dir, 'temp_mix.wav'), file(dir, 'sh010_comp_v003.nk'),
    file(dir, 'layout.blend'), file(dir, 'notes.txt'), file(dir, '.DS_Store'),
  ];
  for (let i = 1; i <= 40; i++) items.push(file(dir, `still_${String(i).padStart(3, '0')}_v${i % 3 + 1}.jpg`));
  return items;
}

// The fake disk: each folder's items, made up the first time it's listed
// and changed by the file operations below.
const disk = new Map();
const folderItems = (dir) => {
  if (!disk.has(dir)) disk.set(dir, initial(dir));
  return disk.get(dir);
};
// What crosses "IPC": plain data, as the real backend sends.
const listing = (dir) => folderItems(dir).map(({ remake, ...item }) => item);

export async function call(cmd, args) {
  switch (cmd) {
    case 'start_dir': return START;
    // Made up from the name, but always the same: up to 400 days old, up to 2 GB.
    case 'file_stats': return args.paths.map((p) => {
      const h = [...p].reduce((n, c) => (n * 31 + c.charCodeAt(0)) >>> 0, 7);
      return [Math.round(2 ** (10 + (h % 210) / 10)), Date.now() - ((h >>> 8) % 400) * 86400e3];
    });
    case 'places': return [
      { label: 'Home', kind: 'home', path: HOME },
      { label: 'Filesystem', kind: 'drive', path: '/' },
      { label: 'Shows', kind: 'bookmark', path: '/mnt/server/shows' },
      { label: 'plates', kind: 'bookmark', path: `${HOME}/plates` },
    ];
    case 'resolve_path': return args.text.replace(/^~/, HOME).replace(/\/+$/, '') || '/';
    case 'want_thumbs': return wantThumbs(args.req, args.visible, args.prefetch);
    case 'inspect': return inspect(args.req, args.slot, args.path, args.preview);
    case 'view_frame': return viewFrame(args);
    case 'scrub_frame': return scrubFrame(args);
    case 'audio_play': sound = { at: args.at, t: performance.now(), path: args.target.path }; console.info('mock audio_play', args.target.path, args.at.toFixed(2)); return undefined;
    case 'audio_stop': if (sound) console.info('mock audio_stop'); sound = null; return undefined;
    case 'audio_clock': return sound ? sound.at + (performance.now() - sound.t) / 1000 : null;
    case 'audio_volume': console.info('mock audio_volume', args.volume, args.muted); return undefined;
    case 'colour_spaces': return SPACES;
    case 'colour_set': {
      const key = colourKey(args.target);
      if (args.space) colours.set(key, args.space);
      else colours.delete(key);
      return undefined;
    }
    case 'nuke_reads': return nukeReads(args.items);
    case 'drag_out': console.info('mock drag_out', JSON.stringify(args.targets.map((t) => t.path))); return undefined;
    case 'play_open': return playOpen(args);
    case 'play_steer': return undefined;
    case 'play_cached': return playCached(args.session);
    case 'play_close': playing = null; return undefined;
    case 'new_folder': return newFolderOp(args.dir);
    case 'clip_set': clipboard = { targets: args.targets, cut: args.cut }; return undefined;
    case 'clip_peek': return clipboard && { count: clipboard.targets.length, cut: clipboard.cut, ours: true };
    case 'paste': return pasteOp(args.dest);
    case 'rename': return renameOp(args.target, args.newName);
    case 'move_items': return moveOp(args.targets, args.dest);
    case 'trash_items': return trashOp(args.targets);
    case 'undo': return undoOp();
    case 'undo_label': return undoStack.at(-1)?.label ?? null;
    case 'open_with_list': return openWithList(args.target);
    case 'open_with': return `Opened ${nameOf(args.target)} in ${openWithList(args.target).find((a) => a.id === args.id)?.name}`;
    case 'project_for': return projectFor(args.dir);
    case 'project_at': return projectAt(args.root);
    case 'pull_preview': return args.targets.map((t) => landing(t, route(t, args.project)));
    case 'pull': return pullOp(args.targets, args.project, args.into);
    case 'pull_jobs': return jobs.map(view);
    case 'pull_control': return pullControl(args.action, args.id);
    case 'ai_status': return aiState;
    case 'ai_start': return aiStart();
    case 'ai_unload': return aiUnload();
    case 'group_set': return groupSet(args.targets, args.together);
    case 'ai_index': return aiIndex(args.targets);
    case 'ai_transcribe': return aiTranscribe(args.targets);
    case 'ai_transcript': return aiTranscript(args.target.path);
    case 'ai_speaker': return nameSpeaker(args.target.path, args.label, args.name);
    case 'task_presets': return taskPresets();
    case 'task_preview': return taskPreview(args.targets, args.spec);
    case 'task_run': return taskRun(args.targets, args.spec);
    case 'task_jobs': return tasks.map(taskView);
    case 'task_control': return taskControl(args.action, args.id);
    case 'pulled': return [...(manifests.get(args.project) ?? [])];
    case 'open_item': {
      const d = openWithList(args.target).find((a) => a.default);
      if (d) return `Opened ${nameOf(args.target)} in ${d.name}`;
      if (args.target.seq) throw new Error('No app opens this sequence: add one under [[open_with]] in config.toml');
      return null;
    }
    default: throw new Error(`mock: no ${cmd}`);
  }
}


let req = 0;
// The listing thumbnails and metadata are for, and its pending timers.
let current = { req: 0, dir: null, onEvent: () => {}, timers: { thumbs: [], inspect: [] } };

/**
 * Pretend `name` just appeared in the open folder, as the core's watcher
 * would report it. From the devtools console or Playwright:
 * `window.mockChange('new_plate.exr')`.
 */
function mockChange(name) {
  if (!current.dir) return;
  folderItems(current.dir).push(file(current.dir, name));
  current.onEvent({ type: 'changed', req: current.req });
}
if (typeof window !== 'undefined') window.mockChange = mockChange;

/**
 * Search the mock index: an item scores by how many of the words its name
 * holds (with a made-up spread, so the order isn't alphabetical), quoted
 * words as one; none is a weak match, for `closest` only; like an
 * item, by sharing its type. Its answer is a listing of the hits.
 */
export async function aiSearch({
  q, like, within, look = 'all', closest = false, excluded = false, unindexed = false,
}, onEvent) {
  if (aiState.state !== 'ready') await aiStart();
  if (unindexed) return notIndexed(within, onEvent);
  aiState = { ...aiState, loaded: ['siglip2'] };
  await new Promise((r) => setTimeout(r, 150));
  const words = [...(q ?? '').toLowerCase().matchAll(/"([^"]+)"|[^\s"]+/g)].map((m) => m[1] ?? m[0]);
  let more = false;
  let hidden = 0;
  const looked = new Set();
  const heard = new Set();
  const likeItem = like && take(like).item;
  const hash = (str) => [...str].reduce((h, c) => (h * 31 + c.charCodeAt(0)) % 997, 7) / 997;
  const hits = [];
  for (const item of look === 'said' && !like ? [] : indexed.values()) {
    if (within && !item.path.startsWith(`${within}/`)) continue;
    if (!likeItem) looked.add(item.path);
    let score;
    if (likeItem) {
      if (item.path === likeItem.path) continue;
      looked.add(item.path);
      // A lookalike, to the mock: the same type.
      if (item.media !== likeItem.media && !closest) {
        more = true;
        continue;
      }
      score = (item.media === likeItem.media ? 0.6 : 0.3) + hash(item.name) * 0.2;
    } else {
      const name = item.name.toLowerCase();
      const n = words.filter((w) => name.includes(w)).length;
      if (!n && !closest) {
        more = true;
        continue;
      }
      score = 0.2 + n * 0.1 + hash(item.name) * 0.05;
    }
    // Standing in for [ai] exclude: anything in renders/.
    if (!excluded && item.path.includes('/renders/') && !within?.includes('/renders')) {
      hidden += 1;
      looked.delete(item.path);
      continue;
    }
    hits.push({ item, score });
  }
  // What's said: a transcript line with one of the words (as said.py's
  // words ranking, without the meaning).
  if (!likeItem && look !== 'seen') {
    const wanted = words.filter((w) => w.length >= 3);
    for (const [path, tx] of transcripts) {
      if (within && !path.startsWith(`${within}/`)) continue;
      heard.add(path);
      const line = tx.lines.find((l) => wanted.some((w) => l.text.toLowerCase().includes(w)));
      if (!line) continue;
      const dir = path.slice(0, path.lastIndexOf('/'));
      const item = folderItems(dir).find((i) => i.path === path);
      if (!item) continue;
      const speaker = tx.speakers.find((sp) => sp.label === line.speaker)?.name ?? null;
      const found = { start: line.start, end: line.end, text: line.text, speaker };
      const there = hits.find((h) => h.item.path === path);
      if (there) {
        there.line = found;
        there.score += 0.5;
      } else hits.push({ item, score: 0.6, line: found });
    }
  }
  hits.sort((a, b) => b.score - a.score);
  // Near-copies, to the mock: stills of the same version, behind the best.
  const copyOf = (h) => (h.line ? null : h.item.name.match(/^still_\d+_(v\d)/)?.[1] ?? null);
  const best = new Map();
  hits.forEach((h, n) => copyOf(h) && !best.has(copyOf(h)) && best.set(copyOf(h), n));
  hits.forEach((h, n) => { h.place = best.get(copyOf(h)) ?? n; });
  hits.sort((a, b) => a.place - b.place);
  hits.forEach((h) => { if (copyOf(h)) h.stack = hits.findIndex((o) => o.place === h.place); });
  const items = hits.map((h) => h.item);
  const r = ++req;
  Object.values(current.timers).flat().forEach(clearTimeout);
  current = { req: r, dir: null, onEvent, timers: { thumbs: [], inspect: [] } };
  setTimeout(() => {
    onEvent({ type: 'batch', req: r, start: 0, added: items, updated: [] });
    onEvent({ type: 'done', req: r, elapsedMs: 1, errors: 0, stats: { entries: items.length, items: items.length, dirs: 0, files: items.length, sequences: 0, frames: 0 } });
  }, 30);
  return {
    req: r,
    name: likeItem ? `Like ${likeItem.name}` : `${/["“”]/.test(q) ? q : `“${q}”`}${look === 'seen' ? ' in pictures' : look === 'said' ? " in what's said" : ''}`,
    within,
    storage: { remote: false, fs: null, label: 'Local' },
    // Where it matched: a sequence's middle frame, 40% into a video.
    hits: hits.map((h, slot) => ({
      slot,
      score: h.score,
      t: h.line ? h.line.start : h.item.seq ? Math.round((h.item.seq.first + h.item.seq.last) / 2) : h.item.media === 'video' ? 4.2 : null,
      line: h.line ?? null,
      stack: h.stack ?? null,
    })),
    missing: 0,
    total: hits.length,
    more,
    excluded: hidden,
    looked: looked.size,
    heard: heard.size,
    of: null,
  };
}

/** What's in `dir` that the mock index hasn't looked at. */
function notIndexed(dir, onEvent) {
  const found = [];
  const walk = (d, depth) => {
    for (const i of folderItems(d)) {
      if (i.hidden) continue;
      if (i.kind === 'dir') {
        if (!MADE_HERE.has(i.name) && i.name !== 'renders' && depth < 3) walk(i.path, depth + 1);
      } else if (i.kind === 'seq' || i.media === 'video' || i.media === 'image') found.push(i);
    }
  };
  walk(dir, 1);
  const items = found.filter((i) => !indexed.has(i.path)).map(({ remake, ...i }) => i);
  const r = ++req;
  Object.values(current.timers).flat().forEach(clearTimeout);
  current = { req: r, dir: null, onEvent, timers: { thumbs: [], inspect: [] } };
  setTimeout(() => {
    onEvent({ type: 'batch', req: r, start: 0, added: items, updated: [] });
    onEvent({ type: 'done', req: r, elapsedMs: 1, errors: 0, stats: { entries: items.length, items: items.length, dirs: 0, files: items.length, sequences: 0, frames: 0 } });
  }, 30);
  return {
    req: r, name: `Not indexed in ${dir.split('/').pop()}`, within: dir, storage: { remote: false, fs: null, label: 'Local' },
    hits: items.map((_, slot) => ({ slot, score: 0, t: null, line: null, stack: null })),
    missing: 0, total: 0, more: false, excluded: 0, looked: 0, heard: 0, of: found.length,
  };
}

/** Numbered files as a sequence, or a sequence as files. */
function groupSet(targets, together) {
  const names = [];
  for (const t of targets) {
    // Grouped already, with one before it.
    if (together && names.length && !folderItems(dirOf(t)).some((i) => i.name === nameOf(t))) continue;
    const { item, dir } = take(t);
    const list = folderItems(dir);
    let made;
    if (!together) {
      const { prefix, first, last, padding } = item.seq;
      made = [];
      for (let f = first; f <= last && made.length < 100; f++) made.push(file(dir, `${prefix}${String(f).padStart(padding, '0')}.${item.ext}`));
      disk.set(dir, [...list.filter((i) => i !== item && i.path !== item.path), ...made]);
    } else {
      const m = item.name.match(/^(.*?)(\d+)\.(\w+)$/);
      const like = list.filter((i) => i.kind === 'file' && i.name.startsWith(m[1]) && i.name.endsWith(`.${m[3]}`)
        && /^\d+$/.test(i.name.slice(m[1].length, -m[3].length - 1)) && i.name.length === item.name.length);
      if (like.length < 2) throw `Nothing else here is numbered like ${item.name}`;
      const n = like.map((i) => Number(i.name.slice(m[1].length, -m[3].length - 1)));
      made = [seq(dir, m[1], m[3], Math.min(...n), Math.max(...n), [], m[2].length)];
      disk.set(dir, [...list.filter((i) => !like.includes(i)), ...made]);
    }
    names.push(...made.map((i) => i.name));
  }
  return names;
}

export async function openDir(path, onEvent) {
  const r = ++req;
  const items = listing(path);
  Object.values(current.timers).flat().forEach(clearTimeout);
  current = { req: r, dir: path, onEvent, timers: { thumbs: [], inspect: [] } };
  const half = Math.ceil(items.length / 2);
  setTimeout(() => onEvent({ type: 'batch', req: r, start: 0, added: items.slice(0, half), updated: [] }), 30);
  setTimeout(() => {
    onEvent({ type: 'batch', req: r, start: half, added: items.slice(half), updated: [] });
    const seqs = items.filter((i) => i.kind === 'seq');
    onEvent({
      type: 'done', req: r, elapsedMs: 3.2, errors: 0,
      stats: {
        entries: items.length + seqs.reduce((n, s) => n + s.seq.count - 1, 0), items: items.length,
        dirs: items.filter((i) => i.kind === 'dir').length, files: items.filter((i) => i.kind === 'file').length,
        sequences: seqs.length, frames: seqs.reduce((n, s) => n + s.seq.count, 0),
      },
    });
  }, 120);
  const parts = path.split('/').filter(Boolean);
  const storage = remote(path)
    ? { remote: true, fs: 'nfs4', label: 'Server · NFS · read-only' }
    : { remote: false, fs: null, label: 'Local' };
  return {
    req: r, dir: path, name: parts.at(-1) || '/', parent: parts.length ? `/${parts.slice(0, -1).join('/')}` : null, storage,
  };
}

// A stand-in "frame": sky, ground and the file's name, hued by its name.
// `label` replaces the frame number in the corner; `fine` adds a hairline
// grid, so the viewer's 100% visibly holds more than its fitted view.
// ── Input colour spaces set by hand ─────────────────────────────────────
// By file, or a sequence's `dir/prefix####.ext`, as the core keeps them.
// A picture with one set shows shifted in hue, so a change is visible.

const SPACES = [
  ['lin-rec709', 'Linear Rec.709', 'Scene-linear'], ['acescg', 'ACEScg', 'Scene-linear'],
  ['aces2065-1', 'ACES2065-1', 'Scene-linear'], ['lin-rec2020', 'Linear Rec.2020', 'Scene-linear'],
  ['lin-p3d65', 'Linear P3-D65', 'Scene-linear'], ['srgb', 'sRGB', 'Encoded'],
  ['camera-rec709', 'Camera Rec.709', 'Encoded'], ['acescct', 'ACEScct', 'Encoded'],
  ['apple-log', 'Apple Log', 'Camera log'], ['arri-logc3', 'ARRI LogC3 (EI800)', 'Camera log'],
  ['arri-logc4', 'ARRI LogC4', 'Camera log'], ['bmdfilm-gen5', 'BMDFilm WideGamut Gen5', 'Camera log'],
  ['slog3-sgamut3', 'Sony S-Log3 S-Gamut3', 'Camera log'],
].map(([name, label, group]) => ({ name, label, group }));
const colours = new Map();
/** The sound playing: { at, t, path }; its clock runs from `at` seconds at `t`. */
let sound = null;
const colourKey = (t) => (t.seq ? `${t.seq.dir}/${t.seq.prefix}${'#'.repeat(t.seq.padding)}.${t.seq.ext}` : t.path);
function colourFor(path) {
  if (colours.has(path)) return colours.get(path);
  const m = path.match(/^(.*?)(\d+)\.([A-Za-z0-9]+)$/);
  return m ? colours.get(`${m[1]}${'#'.repeat(m[2].length)}.${m[3]}`) ?? null : null;
}

/** An audio file's picture: a made-up waveform, the same for the same name. */
function waveform(source, w, h) {
  let seed = 0;
  for (const c of source) seed = (seed * 31 + c.charCodeAt(0)) % 9973;
  const bars = [];
  for (let x = 0; x < 160; x++) {
    const a = 6 + 30 * Math.abs(Math.sin(x / 9 + seed) * Math.sin(x / 23 + seed / 7));
    bars.push(`<rect x="${x}" y="${45 - a}" width="0.8" height="${2 * a}"/>`);
  }
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="0 0 160 90" preserveAspectRatio="none">
    <rect width="160" height="90" fill="#2b2b2b"/><g fill="#b4b4b4">${bars.join('')}</g></svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

function picture(source, w, h, label = null, fine = false) {
  if (source.endsWith('.wav')) return waveform(source, w, h);
  const name = source.split('/').pop();
  let hue = 0;
  for (const c of name.replace(/\d+/g, '')) hue = (hue * 31 + c.charCodeAt(0)) % 360;
  if (colourFor(source)) hue = (hue + 150) % 360;
  const frame = label ?? ((name.match(/(\d+)\.\w+$/) || [])[1] || '');
  const grid = fine
    ? `<pattern id="g" width="2" height="2" patternUnits="userSpaceOnUse"><path d="M2 0H0V2" fill="none" stroke="#fff" stroke-width=".04" opacity=".5"/></pattern><rect width="160" height="90" fill="url(#g)"/>`
    : '';
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="0 0 160 90">
    <defs><linearGradient id="s" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="hsl(${hue},45%,62%)"/><stop offset="1" stop-color="hsl(${(hue + 40) % 360},35%,30%)"/>
    </linearGradient></defs>
    <rect width="160" height="90" fill="url(#s)"/>
    <path d="M0 64 L40 50 L70 58 L110 42 L160 56 L160 90 L0 90 Z" fill="hsl(${(hue + 180) % 360},20%,18%)"/>
    <circle cx="124" cy="24" r="9" fill="hsl(${hue},80%,85%)"/>
    <text x="6" y="84" font-family="monospace" font-size="7" fill="#fff" opacity=".8">${frame}</text>
    ${grid}
  </svg>`;
  return `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
}

function later(bucket, ms, fn) {
  current.timers[bucket].push(setTimeout(fn, ms));
}

/** Thumbnails, visible first, ~25 ms each like a quick local disk. */
export function wantThumbs(r, visible, prefetch) {
  if (r !== current.req) return;
  // Each call replaces the queue, as the engine does.
  current.timers.thumbs.forEach(clearTimeout);
  current.timers.thumbs = [];
  [...visible, ...prefetch].forEach((job, i) => {
    later('thumbs', 40 + i * 25, () => current.onEvent(thumbEvent(r, job, 'grid')));
  });
}

function thumbEvent(r, { slot, source, force }, size) {
  const base = { req: r, slot, size, source };
  if (source.includes('still_013')) return { ...base, type: 'thumbFailed', reason: 'ffmpeg: Invalid data found when processing input' };
  if (remote(source) && source.endsWith('.exr') && !force) {
    return { ...base, type: 'thumbSkipped', reason: '412 MB on a server share' };
  }
  const [w, h] = size === 'grid' ? [352, 198] : [768, 432];
  return { ...base, type: 'thumb', file: picture(source, w, h) };
}

// The core's nuke::script, roughly: braces round a path with a space.
function nukeReads(items) {
  const reads = [];
  for (const t of items) {
    const ext = t.path.split('.').pop().toLowerCase();
    const media = t.seq ? 'image' : MEDIA[ext];
    if (media !== 'image' && media !== 'video') continue;
    const file = t.seq ? `${t.seq.dir}/${t.seq.prefix}${'#'.repeat(t.seq.padding)}.${t.seq.ext}` : t.path;
    const frames = media === 'video' ? (META[ext]?.().video?.frames ?? 240) : null;
    const range = t.seq ? [t.first, t.last] : frames && [1, frames];
    const r = range ? ` first ${range[0]}\n last ${range[1]}\n origfirst ${range[0]}\n origlast ${range[1]}\n origset true\n` : '';
    const q = /^[\w/.#%:+,@=~-]+$/.test(file) ? file : `{${file}}`;
    reads.push(`Read {\n inputs 0\n file ${q}\n${r} xpos ${reads.length * 110}\n ypos 0\n}\n`);
  }
  console.info('mock nuke_reads\n' + reads.join(''));
  return { text: reads.join(''), count: reads.length, skipped: items.length - reads.length };
}

const META = {
  exr: () => ({
    dims: [4096, 2160],
    heading: 'OpenEXR',
    facts: [
      { k: 'Resolution', v: '4096 × 2160' },
      { k: 'Data window', v: '4224 × 2288 at -64, -64' },
      { k: 'Layers', v: 'R G B A\ncrypto00: R G B A\ndepth: Z\ndiffuse: R G B\nspecular: R G B' },
      { k: 'Pixel type', v: 'half ×16, float ×1' },
      { k: 'Compression', v: 'DWAA · level 45' },
      { k: 'Primaries', v: 'ACES AP0' },
      { k: 'Colour space', v: 'ACES2065-1' },
      { k: 'View', v: 'ACES 1.0 SDR' },
      { k: 'Frame rate', v: '24' },
      { k: 'Timecode', v: '01:00:41:17' },
      { k: 'Software', v: 'Nuke 16.0v3' },
    ],
    size: 48_234_112,
  }),
  wav: () => ({
    video: { duration: 42.5, fps: null, frames: null, audio: true },
    heading: 'WAV',
    facts: [{ k: 'Duration', v: '00:00:42.50' }, { k: 'Audio', v: 'pcm_s24le · 48 kHz · stereo' }],
    size: 31_457_280,
  }),
  png: () => ({ dims: [1920, 1080], heading: 'PNG', facts: [{ k: 'Resolution', v: '1920 × 1080' }, { k: 'Colour', v: 'RGBA, 16-bit' }], size: 6_120_448 }),
  jpg: () => ({ dims: [3840, 2160], heading: 'JPEG', facts: [{ k: 'Resolution', v: '3840 × 2160' }, { k: 'Colour', v: 'RGB, 8-bit' }], size: 2_402_011 }),
  mov: () => ({
    dims: [1920, 1080],
    video: { duration: 10.01, fps: 23.976, frames: 240, audio: true },
    heading: 'QuickTime / MOV',
    facts: [
      { k: 'Codec', v: 'prores · HQ' },
      { k: 'Resolution', v: '1920 × 1080' },
      { k: 'Frame rate', v: '23.976' },
      { k: 'Duration', v: '00:00:10.01 · 240 frames' },
      { k: 'Pixel format', v: 'yuv422p10le' },
      { k: 'Colour', v: 'bt709 / bt709 / bt709' },
      { k: 'Timecode', v: '01:00:00:00' },
      { k: 'Bit rate', v: '176.0 Mb/s' },
      { k: 'Audio', v: 'pcm_s24le · 48 kHz · stereo' },
    ],
    size: 220_331_008,
  }),
};

/** The selection's metadata, then its large preview. */
export function inspect(r, slot, path, preview) {
  if (r !== current.req) return;
  const ext = path.split('.').pop();
  const m = (META[ext] || (() => ({ heading: '', facts: [], size: 18_204 })))();
  const colour = colourFor(path);
  m.colourAuto = ext === 'exr' ? 'ACES2065-1' : 'As stored';
  m.colour = colour;
  if (colour) {
    const set = `${SPACES.find((x) => x.name === colour)?.label ?? colour} (set by hand)`;
    const f = m.facts.find((x) => x.k === 'Colour space');
    if (f) f.v = set;
    else m.facts.push({ k: 'Colour space', v: set }, { k: 'View', v: 'ACES 1.0 SDR' });
  }
  current.timers.inspect.forEach(clearTimeout);
  current.timers.inspect = [];
  later('inspect', 30, () => current.onEvent({
    type: 'meta', req: r, slot, meta: { path, modifiedMs: Date.UTC(2026, 11, 8, 15, 42), error: null, ...m },
  }));
  if (preview) later('inspect', 160, () => current.onEvent(thumbEvent(r, preview, 'preview')));
}

// ── The viewer ──────────────────────────────────────────────────────────
// Large in ~150 ms, full in ~600 (a decode); a newer request that isn't
// `ahead` supersedes the ones still waiting, as the core's queue does.

let viewWaiting = [];

function viewFrame({ target, frame, size, at, ahead }) {
  const s = target.seq;
  let source = target.path;
  if (s) {
    const gap = (s.gaps ?? findGaps(s)).some(([a, b]) => frame >= a && frame <= b);
    if (gap) return Promise.reject(new Error(`Frame ${frame} is missing`));
    source = `${s.dir}/${s.prefix}${String(frame).padStart(s.padding, '0')}.${s.ext}`;
  }
  if (!ahead) {
    viewWaiting.forEach((w) => w.reject(new Error('superseded')));
    viewWaiting = [];
  }
  const ext = source.split('.').pop();
  const [w, h] = META[ext]?.().dims ?? [1600, 900];
  const scale = size === 'full' ? 1 : Math.min(1, 2560 / Math.max(w, h));
  const label = at != null ? `${at.toFixed(2)}s` : null;
  return new Promise((resolve, reject) => {
    const waiting = { reject };
    const t = setTimeout(() => {
      viewWaiting = viewWaiting.filter((x) => x !== waiting);
      resolve(picture(source, Math.round(w * scale), Math.round(h * scale), label, size === 'full'));
    }, size === 'full' ? 600 : 150);
    waiting.reject = (e) => { clearTimeout(t); reject(e); };
    viewWaiting.push(waiting);
  });
}

// ── Hover-scrub ─────────────────────────────────────────────────────────
// One queue, 60 ms a sample; made ones answer at once. As in Rust, one for
// the cursor drops everything waiting but its own clip's ahead samples.

const scrubMade = new Set();
let scrubQueue = [];
let scrubBusy = false;

function scrubFrame({ target, first, last, sample: k, samples: n, size, ahead }) {
  const s = target.seq;
  let frame;
  let source = target.path;
  let label = null;
  if (s) {
    const len = last - first + 1;
    frame = first + Math.min(len - 1, Math.floor(((2 * k + 1) * len) / (2 * n)));
    const gaps = findGaps(s) ?? [];
    while (gaps.some(([a, b]) => frame >= a && frame <= b) && frame < last) frame += 1;
    source = `${s.dir}/${s.prefix}${String(frame).padStart(s.padding, '0')}.${s.ext}`;
  } else {
    const v = META[target.path.split('.').pop()]?.().video ?? { frames: 240 };
    frame = Math.floor(((2 * k + 1) * v.frames) / (2 * n));
    label = `${frame}`;
  }
  const [w, h] = size === 'grid' ? [352, 198] : [768, 432];
  const answer = () => ({ file: picture(source, w, h, label), frame });
  const key = `${size} ${source} ${label}`;
  if (scrubMade.has(key)) return Promise.resolve(answer());
  return new Promise((resolve, reject) => {
    const job = { group: target.path, ahead, reject, run: () => { scrubMade.add(key); resolve(answer()); } };
    if (ahead) scrubQueue.push(job);
    else {
      const keep = scrubQueue.filter((j) => j.ahead && j.group === job.group);
      scrubQueue.filter((j) => !keep.includes(j)).forEach((j) => j.reject(new Error('superseded')));
      scrubQueue = [job, ...keep];
    }
    if (!scrubBusy) scrubNext();
  });
}

function scrubNext() {
  const job = scrubQueue.shift();
  scrubBusy = !!job;
  if (job) setTimeout(() => { job.run(); scrubNext(); }, 60);
}

// ── Playback ────────────────────────────────────────────────────────────
// A session fills "RAM" from its head at ~120 frames a second; a frame not
// in yet takes 80 ms, one in takes 8.

let sessions = 0;
let playing = null; // { session, target, first, last, fps, head, opened, frameOf }

function playOpen({ target, first, last, head }) {
  sessions += 1;
  const s = target.seq;
  if (s) {
    const gaps = findGaps(s);
    const name = (f) => `${s.dir}/${s.prefix}${String(f).padStart(s.padding, '0')}.${s.ext}`;
    playing = { session: sessions, first, last, fps: 24, head: head ?? first, gaps, name, video: false };
  } else {
    const v = META[target.path.split('.').pop()]?.().video ?? { fps: 24, frames: 240 };
    playing = { session: sessions, first: 0, last: v.frames - 1, fps: v.fps, head: head ?? Math.floor((v.frames - 1) / 10), gaps: [], name: () => target.path, video: true };
  }
  playing.opened = performance.now();
  const { session, first: a, last: b, fps } = playing;
  return { session, first: a, last: b, fps };
}

/** How many frames from the head are "in" by now. */
const filled = (p) => Math.floor(((performance.now() - p.opened) / 1000) * 120);

function playCached(session) {
  const p = playing;
  if (!p || p.session !== session) return [];
  const end = Math.min(p.last, p.head + filled(p));
  return [[p.head, end]];
}

export function playFrame(session, f, ahead) {
  const p = playing;
  if (!p || p.session !== session) return Promise.reject(new Error('closed'));
  if (p.gaps.some(([a, b]) => f >= a && f <= b)) return Promise.reject(new Error(`Frame ${f} is missing`));
  if (!ahead) p.head = f;
  const inRam = f >= p.head && f <= p.head + filled(p);
  const label = p.video ? `${f}` : null;
  return new Promise((resolve) => setTimeout(() => {
    const [w, h] = META[p.name(f).split('.').pop()]?.().dims ?? [1600, 900];
    const k = Math.min(1, 2560 / Math.max(w, h));
    resolve({ url: picture(p.name(f), Math.round(w * k), Math.round(h * k), label), release() {} });
  }, inRam ? 8 : 80));
}

// The mock's sequences carry their gaps in the listing; find them there.
function findGaps(s) {
  for (const items of disk.values()) {
    const it = items.find((i) => i.seq?.dir === s.dir && i.seq.prefix === s.prefix);
    if (it) return it.seq.gapList;
  }
  return [];
}

// ── File operations on the fake disk ───────────────────────────────────
// Enough of the real rules to see the UI's side: shares refuse, clashes
// refuse, undo puts things back. A change in the open folder is reported
// the way the core's watch reports it.

const undoStack = [];
const dirOf = (t) => (t.seq ? t.seq.dir : t.path.slice(0, t.path.lastIndexOf('/')) || '/');
const nameOf = (t) => (t.seq ? `${t.seq.prefix}${'#'.repeat(t.seq.padding)}.${t.seq.ext}` : t.path.split('/').pop());
const touched = (...dirs) => {
  if (dirs.includes(current.dir)) setTimeout(() => current.onEvent({ type: 'changed', req: current.req }), 30);
};
const refuseShare = (dir) => {
  if (remote(dir)) throw new Error(`${dir} is on a server share: WTF never changes files there`);
};
function take(t) {
  const dir = dirOf(t);
  const list = folderItems(dir);
  const at = list.findIndex((i) => i.name === nameOf(t));
  if (at < 0) throw new Error(`${dir}/${nameOf(t)}: No such file or directory`);
  return { dir, list, at, item: list[at] };
}

function renameOp(target, newName) {
  const { dir, list, at, item } = take(target);
  refuseShare(dir);
  const name = newName.trim();
  if (!name) throw new Error("A name can't be empty");
  if (name.includes('/')) throw new Error('A name can\'t contain “/”');
  if (list.some((i) => i.name === name)) throw new Error(`${dir}/${name} already exists`);
  let next;
  if (item.kind === 'seq') {
    const m = name.match(/^([^#]*)(#+)\.([A-Za-z0-9]+)$/);
    if (!m || m[2].length !== item.seq.padding) throw new Error(`Keep ${'#'.repeat(item.seq.padding)} for the frame number`);
    next = item.remake(dir, m[1], m[3]);
  } else next = item.remake(dir, name);
  list[at] = next;
  undoStack.push({ label: 'Undo rename', undo: () => { list[list.indexOf(next)] = item; return [dir, [item.name]]; } });
  touched(dir);
  return { message: `Renamed ${item.name} to ${name}`, dir, select: [name] };
}

function moveOp(targets, dest) {
  refuseShare(dest);
  const taken = targets.map(take);
  taken.forEach((t) => refuseShare(t.dir));
  const destList = folderItems(dest);
  for (const t of taken) {
    if (t.dir === dest) throw new Error(`${t.item.name} is already in ${dest}`);
    if (destList.some((i) => i.name === t.item.name)) throw new Error(`${dest}/${t.item.name} already exists`);
  }
  const moved = taken.map((t) => {
    t.list.splice(t.list.indexOf(t.item), 1);
    const n = t.item.remake(dest);
    destList.push(n);
    return [t, n];
  });
  const from = taken[0].dir;
  undoStack.push({
    label: 'Undo move',
    undo: () => {
      for (const [t, n] of moved) {
        destList.splice(destList.indexOf(n), 1);
        t.list.push(t.item);
      }
      touched(dest, ...taken.map((t) => t.dir));
      return [from, taken.map((t) => t.item.name)];
    },
  });
  touched(dest, ...taken.map((t) => t.dir));
  const names = taken.map((t) => t.item.name);
  return { message: `Moved ${names.length === 1 ? names[0] : `${names.length} items`} to ${dest.split('/').pop()}`, dir: dest, select: names };
}

let clipboard = null; // { targets, cut }

function newFolderOp(dir) {
  refuseShare(dir);
  const list = folderItems(dir);
  let name = 'New folder';
  for (let n = 2; list.some((i) => i.name === name); n++) name = `New folder ${n}`;
  const made = folder(dir, name);
  list.push(made);
  disk.set(made.path, []);
  undoStack.push({ label: 'Undo new folder', undo: () => { list.splice(list.indexOf(made), 1); return [null, []]; } });
  touched(dir);
  return { message: '', dir, select: [name] };
}

function pasteOp(dest) {
  if (!clipboard) throw new Error('There are no files on the clipboard');
  const { targets, cut } = clipboard;
  if (cut) {
    const out = moveOp(targets, dest);
    clipboard = null;
    return { ...out, message: `${out.message} · Ctrl+Z to undo` };
  }
  return copyOp(targets, dest);
}

/** A copy's item at its destination: beside the original, under a new name. */
function copyOf(item, from, dest, n = 1) {
  if (from !== dest) return item.remake(dest);
  const tag = `_copy${n > 1 ? n : ''}`;
  if (item.kind === 'seq') return item.remake(dest, item.seq.prefix.replace(/[._\- ]*$/, (sep) => `${tag}${sep || '_'}`));
  const dot = item.kind === 'file' ? item.name.lastIndexOf('.') : -1;
  return item.remake(dest, dot > 0 ? `${item.name.slice(0, dot)}${tag}${item.name.slice(dot)}` : `${item.name}${tag}`);
}

function copyOp(targets, dest) {
  refuseShare(dest);
  const taken = targets.map(take);
  const list = folderItems(dest);
  const there = (i) => list.some((x) => x.name === i.name);
  const made = taken.map(({ item, dir }) => {
    let n = 1;
    let c = copyOf(item, dir, dest);
    while (dir === dest && there(c)) c = copyOf(item, dir, dest, ++n);
    if (there(c)) throw new Error(`${dest}/${c.name} already exists`);
    return c;
  });
  const names = taken.map((t) => t.item.name);
  const name = names.length === 1 ? names[0] : `${names.length} items`;
  const files = taken.reduce((sum, { item }) => sum + (item.kind === 'seq' ? item.seq.count : 1), 0);
  const job = {
    id: nextJob++, kind: 'copy', name, source: taken[0].item.path, dest, project: null,
    status: 'queued', files, filesDone: 0, filesSkipped: 0, bytes: files * 5e6, bytesDone: 0, rate: 0, error: null,
    made,
  };
  jobs.push(job);
  emit(job);
  pump();
  undoStack.push({
    label: 'Undo copy',
    undo: () => {
      made.forEach((m) => list.includes(m) && list.splice(list.indexOf(m), 1));
      touched(dest);
      return [null, []];
    },
  });
  return { message: `Copying ${name} to ${dest.split('/').pop()}`, dir: dest, select: made.map((m) => m.name) };
}

function trashOp(targets) {
  const taken = targets.map(take);
  taken.forEach((t) => refuseShare(t.dir));
  taken.forEach((t) => t.list.splice(t.list.indexOf(t.item), 1));
  const dir = taken[0].dir;
  undoStack.push({
    label: 'Undo move to trash',
    undo: () => {
      taken.forEach((t) => t.list.push(t.item));
      return [dir, taken.map((t) => t.item.name)];
    },
  });
  touched(dir);
  const names = taken.map((t) => t.item.name);
  return { message: `Moved ${names.length === 1 ? names[0] : `${names.length} items`} to the trash`, dir: null, select: [] };
}

// As if config.toml had Nuke (EXR, sequences) and mpv (video, the
// default), and the desktop had a couple of viewers.
function openWithList(t) {
  const ext = (t.seq ? t.seq.ext : t.path.split('.').pop()).toLowerCase();
  const out = [];
  if (t.seq || ext === 'exr') out.push({ id: 'config:0', name: 'Nuke', configured: true, default: !!t.seq });
  if (['mov', 'mp4'].includes(ext)) out.push({ id: 'config:1', name: 'mpv', configured: true, default: true });
  if (['exr', 'png', 'jpg'].includes(ext)) {
    out.push({ id: 'desktop:djv.desktop', name: 'DJV', configured: false, default: false });
    out.push({ id: 'desktop:org.gimp.GIMP.desktop', name: 'GIMP', configured: false, default: false });
  }
  return out;
}

function undoOp() {
  const op = undoStack.pop();
  if (!op) throw new Error('Nothing to undo');
  const [dir, select] = op.undo();
  touched(dir);
  return { message: `Undid ${op.label.replace(/^Undo /, '')}`, dir, select };
}

// ── Pull to project ────────────────────────────────────────────────────
// The real puller's shape: one job at a time, a scan, then bytes moving
// (faster than any network, so a pull takes seconds), pause / resume /
// cancel, and a manifest of sources per project.

const projects = new Set([PROJECT]);
const manifests = new Map(); // project root → Set of sources
const projectOf = (root) => ({ root, name: root.split('/').pop() || root });

function projectFor(dir) {
  let at = dir;
  while (at && at !== '/' && at !== HOME) {
    if (projects.has(at)) return projectOf(at);
    at = at.slice(0, at.lastIndexOf('/')) || '/';
  }
  return null;
}

function projectAt(root) {
  refuseShare(root);
  return projectOf(root);
}

const ROUTES = { image: '02_assets/02_images', video: '02_assets/06_stock', audio: '02_assets/03_audio' };
const seqFolder = (prefix) => prefix.replace(/^[._\- ]+|[._\- ]+$/g, '') || 'sequence';

/** The folder an item goes to in the current project. */
function route(t, project) {
  const { item } = take(t);
  const sub = item.kind === 'seq' ? ROUTES.image : ROUTES[item.media] ?? '02_assets/06_stock';
  return `${project}/${sub}`;
}

/** [base, dest]: a folder copies as itself, a sequence into its own folder. */
function landing(t, base) {
  const { item } = take(t);
  if (item.kind === 'seq') return [base, `${base}/${seqFolder(item.seq.prefix)}`];
  if (item.kind === 'dir') return [base, `${base}/${item.name}`];
  return [base, base];
}

const jobs = [];
const pullHandlers = new Set();
let nextJob = 1;
let worker = null; // { job, timer }

const SIZES = { exr: 48_234_112, png: 6_120_448, jpg: 2_402_011, mov: 220_331_008, wav: 31_457_280 };

function pullOp(targets, project, into) {
  refuseShare(project);
  const ids = targets.map((t) => {
    const { item } = take(t);
    const [, dest] = landing(t, into ?? route(t, project));
    refuseShare(dest);
    const each = SIZES[item.ext] ?? 18_204;
    const files = item.kind === 'seq' ? item.seq.count : item.kind === 'dir' ? 4 : 1;
    const job = {
      id: nextJob++, kind: 'pull', name: item.name, source: item.seq ? item.seq.patterns[0].full : item.path, dest, project,
      status: 'queued', files, filesDone: 0, filesSkipped: 0, bytes: files * each, bytesDone: 0, rate: 0, error: null,
      item, target: t,
    };
    jobs.push(job);
    emit(job);
    return job.id;
  });
  pump();
  return ids;
}

/** What crosses "IPC" for a job. */
const view = ({ item, target, made, ...j }) => j;
const emit = (job) => pullHandlers.forEach((h) => h(view(job)));

export async function onPull(handler) {
  pullHandlers.add(handler);
  return () => pullHandlers.delete(handler);
}

function pump() {
  if (worker) return;
  const job = jobs.find((j) => j.status === 'queued');
  if (!job) return;
  job.status = 'scanning';
  emit(job);
  const step = () => {
    if (job.status === 'scanning') job.status = 'copying';
    else {
      // About four seconds a job, however big.
      job.rate = Math.round(job.bytes / 4);
      job.bytesDone = Math.min(job.bytes, job.bytesDone + job.bytes / 16);
      job.filesDone = Math.min(job.files, Math.floor((job.files * job.bytesDone) / job.bytes));
      if (job.bytesDone >= job.bytes) {
        job.status = 'done';
        job.rate = 0;
        land(job);
      }
    }
    emit(job);
    if (job.status === 'done') {
      worker = null;
      pump();
    } else worker.timer = setTimeout(step, 250);
  };
  worker = { job, timer: setTimeout(step, 400) };
}

function stop(job, status) {
  if (worker?.job === job) {
    clearTimeout(worker.timer);
    worker = null;
  }
  job.status = status;
  job.rate = 0;
  emit(job);
  pump();
}

function pullControl(action, id) {
  if (action === 'clear') {
    for (let i = jobs.length - 1; i >= 0; i--) {
      if (['done', 'failed', 'cancelled'].includes(jobs[i].status)) jobs.splice(i, 1);
    }
    return null;
  }
  const job = jobs.find((j) => j.id === id);
  if (!job) throw new Error(`No transfer ${id}`);
  if (action === 'pause' && ['queued', 'scanning', 'copying'].includes(job.status)) stop(job, 'paused');
  else if (action === 'cancel' && !['done', 'failed', 'cancelled'].includes(job.status)) stop(job, 'cancelled');
  else if (action === 'resume' && ['paused', 'failed'].includes(job.status)) {
    // As the real one: what's already there and the right size is skipped.
    job.filesSkipped = job.filesDone;
    job.status = 'queued';
    job.error = null;
    emit(job);
    pump();
  }
  return null;
}

/** The pulled item shows up in its destination, folders made on the way. */
function land(job) {
  const { item, dest, project, made } = job;
  if (made) { // a paste
    folderItems(dest).push(...made);
    touched(dest);
    return;
  }
  const mkdirs = (dir) => {
    if (dir === project) return;
    const parent = dir.slice(0, dir.lastIndexOf('/'));
    mkdirs(parent);
    const siblings = folderItems(parent);
    const name = dir.split('/').pop();
    if (!siblings.some((i) => i.name === name)) {
      siblings.push(folder(parent, name));
      disk.set(dir, []);
      touched(parent);
    }
  };
  const into = item.kind === 'dir' ? dest.slice(0, dest.lastIndexOf('/')) : dest;
  mkdirs(into);
  const list = folderItems(into);
  if (!list.some((i) => i.name === item.name)) list.push(item.remake(into));
  touched(into);
  if (!manifests.has(project)) manifests.set(project, new Set());
  manifests.get(project).add(job.source);
  projects.add(project);
}

// ── Tasks ──────────────────────────────────────────────────────────────
// The real queue's shape (tasks.rs, tasks/ffmpeg.rs): presets, outputs
// beside the source (or the project, or a folder), refusals said up front,
// ` (2)` for a name that's taken, two jobs at once, frames counting up.

// [id, label, tag, ext, kind, display]: as stored only, for EXR out.
const CODEC = (id, label, tag, ext, kind = 'movie', display = true) => ({ id, label, tag, ext, kind, display });
const TASK_CODECS = [
  CODEC('h264', 'H.264', 'review', 'mp4'),
  CODEC('h265', 'H.265 (10-bit)', 'review_h265', 'mp4'),
  CODEC('av1', 'AV1 (10-bit)', 'review_av1', 'mp4'),
  CODEC('prores_hq', 'ProRes 422 HQ (ffmpeg)', 'prores_hq', 'mov'),
  CODEC('prores_422', 'ProRes 422 (ffmpeg)', 'prores', 'mov'),
  CODEC('prores_lt', 'ProRes 422 LT (ffmpeg)', 'prores_lt', 'mov'),
  CODEC('prores_proxy', 'ProRes 422 Proxy (ffmpeg)', 'prores_proxy', 'mov'),
  CODEC('prores_4444', 'ProRes 4444 (ffmpeg)', 'prores_4444', 'mov'),
  CODEC('prores_4444xq', 'ProRes 4444 XQ (ffmpeg)', 'prores_4444xq', 'mov'),
  CODEC('dnxhr_hq', 'DNxHR HQ', 'dnxhr_hq', 'mov'),
  CODEC('dnxhr_sq', 'DNxHR SQ', 'dnxhr_sq', 'mov'),
  CODEC('dnxhr_lb', 'DNxHR LB', 'dnxhr_lb', 'mov'),
  CODEC('dnxhr_hqx', 'DNxHR HQX (10-bit)', 'dnxhr_hqx', 'mov'),
  CODEC('dnxhr_444', 'DNxHR 444 (10-bit)', 'dnxhr_444', 'mov'),
  CODEC('ffv1', 'FFV1 (lossless)', 'ffv1', 'mkv'),
  CODEC('hap_q', 'HAP Q', 'hap', 'mov'),
  CODEC('exr_half', 'EXR half (ZIP)', 'exr', 'exr', 'frames', false),
  CODEC('exr_float', 'EXR float (ZIP)', 'exr32', 'exr', 'frames', false),
  CODEC('dpx10', 'DPX 10-bit', 'dpx', 'dpx', 'frames'),
  CODEC('tiff16', 'TIFF 16-bit', 'tif', 'tif', 'frames'),
  CODEC('png16', 'PNG 16-bit', 'png', 'png', 'frames'),
  CODEC('png8', 'PNG 8-bit', 'png8', 'png', 'frames'),
  CODEC('jpeg', 'JPEG', 'jpg', 'jpg', 'frames'),
];
const PRESET = (id, label, note, shown, folder, stills, ids, size = 'original', keepName = false) => ({
  id, label, note, shown, folder, stills, size, keepName,
  codecs: ids.map((c) => {
    const { tag, ...dto } = TASK_CODECS.find((k) => k.id === c);
    return dto;
  }),
});
// The AI backend: off until something starts it, then ready after a moment.
const AI_MODELS = [
  { key: 'siglip2', purpose: 'Image search', licence: 'Apache-2.0', gated: false, present: true },
  { key: 'whisper', purpose: 'Transcription', licence: 'MIT', gated: false, present: true },
  { key: 'bge-m3', purpose: "Searching what's said", licence: 'MIT', gated: false, present: false },
  { key: 'pyannote', purpose: 'Speaker labels', licence: 'CC-BY-4.0', gated: true, present: false },
];
let aiState = { state: 'off', reason: "The AI backend isn't running: it starts when an AI feature is used", version: null, gpu: null, models: [], loaded: [] };
async function aiStart() {
  await new Promise((r) => setTimeout(r, 1200));
  aiState = { state: 'ready', reason: null, version: '0.1.0', gpu: 'NVIDIA GeForce RTX 4090', models: AI_MODELS, loaded: [] };
  return aiState;
}
async function aiUnload() {
  await new Promise((r) => setTimeout(r, 400));
  aiState = { ...aiState, loaded: [] };
  return aiState;
}
const TASK_PRESETS = [
  PRESET('review', 'Review', 'A movie to watch and send: small, plays anywhere', true, '_transcodes', false, ['h264', 'h265', 'av1']),
  PRESET('proxy', 'Proxies', 'Small stand-ins to cut with, in Proxy/ under the name Resolve looks for',
    true, 'Proxy', false, ['prores_proxy', 'h264', 'dnxhr_lb'], 'half', true),
  PRESET('editorial', 'Editorial', 'For the edit: 10-bit, light to decode, sound as PCM', true, '_transcodes', false,
    ['prores_hq', 'prores_422', 'prores_lt', 'prores_proxy', 'dnxhr_hq', 'dnxhr_sq', 'dnxhr_lb']),
  PRESET('master', 'Master', 'The most a movie holds: 4:4:4, alpha kept where there is one', true, '_transcodes', false,
    ['prores_4444', 'prores_4444xq', 'dnxhr_444', 'dnxhr_hqx']),
  PRESET('archive', 'Archive', 'Lossless: every bit kept, in a fraction of the space', false, '_transcodes', false, ['ffv1']),
  PRESET('realtime', 'Realtime playback', 'HAP: decoded by the graphics card, for media servers and live shows', true, '_transcodes', false, ['hap_q']),
  PRESET('frames', 'Frames', 'A file per frame in another format, from a movie, a sequence or a still', true, '_converted', true,
    ['exr_half', 'exr_float', 'dpx10', 'tiff16', 'png16', 'png8', 'jpeg']),
  // dto.rs `PresetDto::subtitles`.
  {
    id: 'subtitles', label: 'Subtitles', note: "What's said, as a file beside the clip: transcribed first if need be",
    shown: false, folder: '', stills: false, size: 'original', keepName: false, subtitles: true,
    codecs: [['srt', 'SRT'], ['vtt', 'WebVTT'], ['txt', 'Text']].map(([id, label]) => ({ id, label, ext: id, kind: 'subtitles', display: false })),
  },
  // dto.rs `PresetDto::fuk_hdr` and `fuk_upres`, FUK running (see `fukOn`).
  {
    id: 'fuk-hdr', label: 'SDR → HDR (FUK)', note: 'An 8-bit movie or still made HDR by FUK: EXR frames and an HLG master',
    shown: false, folder: '', stills: true, size: 'original', keepName: false,
    codecs: [['acescg', 'ACEScg'], ['srgb_linear', 'Linear Rec.709'], ['acescct', 'ACEScct']].map(([id, label]) => ({ id, label, ext: 'exr', kind: 'frames', display: false })),
    fuk: { task: 'hdr', off: null, models: [], scales: [], hint: null },
  },
  {
    id: 'fuk-upres', label: 'Upres (FUK)', note: 'A movie made ×2 or ×4 the size by FUK',
    shown: false, folder: '', stills: false, size: 'original', keepName: false,
    codecs: [{ id: 'mp4', label: 'Movie', ext: 'mp4', kind: 'movie', display: false }, { id: 'png', label: 'PNG frames', ext: 'png', kind: 'frames', display: false }],
    fuk: { task: 'upres', off: null, models: [{ id: 'realesrgan', label: 'Real-ESRGAN' }, { id: 'seedvr2', label: 'SeedVR2' }], scales: [2, 4], hint: null },
  },
  // config.toml's [[task]]s, as the app lists them.
  RECIPE('GIF for chat', 'Small, loops', ['video', 'sequence'], '{input} -vf "fps=12,scale=480:-2:flags=lanczos" -loop 0 {out}', '{name}_chat.gif', '_gifs'),
  RECIPE('Mono WAV', '', ['audio'], '{input} -ac 1 -c:a pcm_s24le {out}', '{name}_mono.wav'),
];
/** A recipe's mock entry (see dto.rs `From<&Recipe> for PresetDto`). */
function RECIPE(label, note, types, args, output, folder = '_transcodes') {
  return {
    id: `recipe:${label}`, label, note: note || 'Yours, from config.toml', shown: false, folder,
    stills: types.includes('image') || types.includes('*'), codecs: [], size: 'original', keepName: false,
    recipe: { args, output, types },
  };
}
/** Does recipe `p` take `item` (as tasks/recipe.rs `takes`)? */
function recipeTakes(p, item) {
  const seq = item.kind === 'seq';
  return p.recipe.types.some((t) => t === '*' || (t === 'sequence' ? seq
    : ['video', 'image', 'audio'].includes(t) ? !seq && item.media === t : (item.ext ?? '').toLowerCase() === t));
}
/** Is the mock FUK running? `window.mockFuk(false)` stops it. */
let fukOn = true;
const FUK_OFF = "FUK isn't running (nothing answers at http://127.0.0.1:8000): start it, then try again";
if (typeof window !== 'undefined') window.mockFuk = (on) => { fukOn = on; };
const taskPresets = () => TASK_PRESETS.map((p) => (p.fuk && !fukOn ? { ...p, fuk: { ...p.fuk, off: FUK_OFF } } : p));
const SIZE_NAMES = ['original', 'half', 'quarter', 'width', 'hd', 'uhd'];
const MADE_HERE = new Set(TASK_PRESETS.map((p) => p.folder).filter(Boolean));
const sounds = (i) => i.kind === 'file' && (i.media === 'video' || i.media === 'audio');

/** Folders swapped for what's in them that the task takes (as tasks/ffmpeg.rs `expand`). */
function expandTargets(targets, spec) {
  const preset = TASK_PRESETS.find((p) => p.id === spec.preset);
  const stills = preset?.stills ?? false;
  const keep = (i) => (preset?.fuk ? fukTakes(preset, i) : preset?.recipe ? recipeTakes(preset, i) : preset?.subtitles ? sounds(i)
    : i.kind === 'seq' || i.media === 'video' || (stills && i.media === 'image'));
  const out = [];
  const walk = (dir, depth) => {
    // The made-up tree goes on for ever ("old" in "old"...): three down.
    if (depth > 3) return;
    for (const i of [...folderItems(dir)].sort((a, b) => a.name.localeCompare(b.name))) {
      if (i.hidden) continue;
      if (i.kind === 'dir') {
        if (!MADE_HERE.has(i.name)) walk(i.path, depth + 1);
      } else if (!keep(i)) continue;
      else if (i.kind === 'seq') {
        out.push({ path: i.path, seq: { dir: i.seq.dir, prefix: i.seq.prefix, padding: i.seq.padding, ext: i.ext } });
      } else out.push({ path: i.path, seq: null });
    }
  };
  for (const t of targets) {
    let item = null;
    try {
      item = take(t).item;
    } catch {
      // Said by taskPlan.
    }
    if (item?.kind === 'dir') walk(item.path, 1);
    else out.push(t);
  }
  return out;
}
const fileAt = (path) => {
  const dir = path.slice(0, path.lastIndexOf('/'));
  // Only folders there already (folderItems makes one up for any path).
  const there = disk.has(dir) || dir === `${START}/Proxy`;
  return there ? folderItems(dir).find((i) => i.name === path.split('/').pop()) : null;
};
const tasks = [];
// What Index for search has looked at, by path.
const indexed = new Map();
if (typeof window !== 'undefined') window.mockIndexed = indexed;

/** Index for search: one job over every picture, video and sequence in `targets`. */
function aiIndex(targets) {
  const found = [];
  const walk = (dir, depth) => {
    if (depth > 3) return;
    for (const i of folderItems(dir)) {
      if (i.hidden) continue;
      if (i.kind === 'dir') {
        if (!MADE_HERE.has(i.name)) walk(i.path, depth + 1);
      } else if (i.kind === 'seq' || i.media === 'video' || i.media === 'image') found.push(i);
    }
  };
  for (const t of targets) {
    const { item } = take(t);
    if (item.kind === 'dir') walk(item.path, 1);
    else found.push(item);
  }
  const job = {
    id: nextTask++, name: targets.length === 1 ? nameOf(targets[0]) : `${targets.length} items`, task: 'Index for search',
    source: targets[0]?.path ?? '', output: '', dest: '', status: 'queued', frames: found.length, framesDone: 0,
    unit: 'items', error: null, found,
  };
  tasks.push(job);
  emitTask(job);
  pumpTasks();
  return null;
}

// Transcripts by path (as the backend's index keeps them). The start
// folder's ref has one already; Transcribe makes the same for others.
const transcripts = new Map();
if (typeof window !== 'undefined') window.mockTranscripts = transcripts;
const SAMPLE = [
  [0.4, 3.1, 'A', 'So tell me how the shot came together.'],
  [3.6, 8.2, 'B', 'We started with the plate, which was shot at night in the rain,'],
  [8.2, 11.9, 'B', 'and the reflections on the street were the hard part.'],
  [12.8, 15.0, 'A', 'How long did the comp take?'],
  [15.6, 19.4, 'B', 'About three weeks, most of it on the wet ground.'],
  [20.5, 24.8, 'A', 'And the matte painting at the back, was that yours?'],
  [25.3, 31.0, 'B', 'No, that came from the environment team, we just graded it in.'],
];
function sampleTranscript() {
  return {
    language: 'en',
    diarized: true,
    // Squeezed into the mock clip's 10 s.
    lines: SAMPLE.map(([start, end, speaker, text]) => ({ start: start * 0.3, end: end * 0.3, speaker, text })),
    speakers: [{ label: 'A', name: 'Speaker 1' }, { label: 'B', name: 'Speaker 2' }],
  };
}
transcripts.set(`${START}/sh010_ref.mov`, sampleTranscript());
/** As ai/transcribe.rs `transcript`: starts the backend if need be. */
async function aiTranscript(path) {
  if (aiState.state !== 'ready') await aiStart();
  return transcripts.get(path) ?? null;
}
function nameSpeaker(path, label, name) {
  const t = transcripts.get(path);
  const who = t?.speakers.find((s) => s.label === label);
  if (!who) throw new Error('no such speaker');
  who.name = name.trim() || `Speaker ${t.speakers.indexOf(who) + 1}`;
  return null;
}

/** Transcribe: one job over every video and sound file in `targets`. */
function aiTranscribe(targets) {
  const found = [];
  const walk = (dir, depth) => {
    if (depth > 3) return;
    for (const i of folderItems(dir)) {
      if (i.hidden) continue;
      if (i.kind === 'dir') {
        if (!MADE_HERE.has(i.name)) walk(i.path, depth + 1);
      } else if (sounds(i)) found.push(i);
    }
  };
  for (const t of targets) {
    const { item } = take(t);
    if (item.kind === 'dir') walk(item.path, 1);
    else if (sounds(item)) found.push(item);
  }
  const job = {
    id: nextTask++, name: targets.length === 1 ? nameOf(targets[0]) : `${targets.length} items`, task: 'Transcribe',
    source: targets[0]?.path ?? '', output: '', dest: '', status: 'queued', frames: found.length, framesDone: 0,
    unit: 'items', error: null, transcribe: found, found: [],
  };
  tasks.push(job);
  emitTask(job);
  pumpTasks();
  return null;
}

const taskHandlers = new Set();
let nextTask = 1;
const TASK_WORKERS = 2;
const running = new Map(); // id → timer

export async function onTask(handler) {
  taskHandlers.add(handler);
  return () => taskHandlers.delete(handler);
}

const taskView = ({ item, sequence, found, transcribe, ...j }) => ({ unit: 'frames', ...j });
const emitTask = (job) => taskHandlers.forEach((h) => h(taskView(job)));
const exists = (path) => {
  const dir = path.slice(0, path.lastIndexOf('/'));
  return disk.has(dir) && folderItems(dir).some((i) => i.name === path.split('/').pop());
};

/** One item's planned output, or throws why it can't run. */
function taskPlan(t, spec) {
  const preset = TASK_PRESETS.find((p) => p.id === spec.preset);
  if (!preset && spec.preset.startsWith('recipe:')) throw new Error(`config.toml has no [[task]] “${spec.preset.slice(7)}” any more`);
  if (!preset) throw new Error(`No task "${spec.preset}"`);
  if (preset.recipe) return recipePlan(t, spec, preset);
  if (preset.subtitles) return subtitlesPlan(t, spec, preset);
  if (preset.fuk) return fukPlan(t, spec, preset);
  const codec = TASK_CODECS.find((c) => c.id === (spec.codec ?? preset.codecs[0].id));
  if (!codec || !preset.codecs.some((c) => c.id === codec.id)) throw new Error(`${preset.label} has no codec "${spec.codec}"`);
  const size = spec.size || 'original';
  if (!SIZE_NAMES.includes(size)) throw new Error(`No size "${size}"`);
  if (size === 'width' && !(spec.width >= 16 && spec.width <= 16384)) throw new Error('A width from 16 to 16384');
  const burn = spec.burn && (spec.burn.slots?.some((x) => x.trim()) || spec.burn.watermark?.trim());
  if (burn && codec.kind === 'frames') throw new Error(`${codec.label}: burn-ins go on movies, not frames`);
  const { item, dir } = take(t);
  const still = item.kind === 'file' && item.media === 'image';
  if (item.kind !== 'seq' && item.media !== 'video' && !(still && preset.stills)) {
    throw new Error(`${item.name}: this task takes ${preset.stills ? 'videos, image sequences and pictures' : 'videos and image sequences'}`);
  }
  let out;
  if (spec.place === 'beside') out = spec.folder?.trim() ? `${dir}/${spec.folder.trim()}` : dir;
  else if (spec.place === 'project') {
    if (!spec.project) throw new Error('No project yet');
    out = route(t, spec.project);
  } else {
    if (!spec.folder?.trim()) throw new Error('Which folder?');
    out = spec.folder.trim();
  }
  if (remote(out)) throw new Error(`${out} is on a server share: WTF never writes there`);
  const base = item.seq ? item.seq.prefix.replace(/[._\- ]+$/, '') || 'sequence' : item.name.replace(/\.[^.]+$/, '');
  const frames = still ? 1 : item.seq ? item.seq.count : (META[item.ext]?.().video?.frames ?? 240);
  // Frames from a movie or a sequence: a folder of them, numbered as the
  // sequence was (gaps kept), or from 1001 for a movie.
  if (preset.keepName) {
    // A sequence's is named as Resolve shows it.
    const s = item.seq;
    const n = (f) => String(f).padStart(s.padding, '0');
    const file = s ? `${s.prefix}[${n(s.first)}-${n(s.last)}].mov` : `${base}.${codec.ext}`;
    return { preset, codec, item, output: `${out}/${file}`, frames, replace: true };
  }
  if (codec.kind === 'frames' && !still) {
    const prefix = item.seq ? item.seq.prefix : `${base}.`;
    return { preset, codec, item, output: `${out}/${base}_${codec.tag}`, frames, sequence: { prefix, ext: codec.ext } };
  }
  return { preset, codec, item, output: `${out}/${base}_${codec.tag}.${codec.ext}`, frames };
}

/** Where `spec` puts `t`'s output: the folder. */
function outFolder(t, spec, dir) {
  let out;
  if (spec.place === 'beside') out = spec.folder?.trim() ? `${dir}/${spec.folder.trim()}` : dir;
  else if (spec.place === 'project') {
    if (!spec.project) throw new Error('No project yet');
    out = route(t, spec.project);
  } else {
    if (!spec.folder?.trim()) throw new Error('Which folder?');
    out = spec.folder.trim();
  }
  if (remote(out)) throw new Error(`${out} is on a server share: WTF never writes there`);
  return out;
}

/** Subtitles for `t` (as ai/transcribe.rs `subtitles_job`): `clip.srt` beside it. */
function subtitlesPlan(t, spec, preset) {
  const codec = preset.codecs.find((c) => c.id === (spec.codec ?? 'srt'));
  if (!codec) throw new Error(`no subtitle format "${spec.codec}"`);
  const { item, dir } = take(t);
  if (item.kind === 'seq') throw new Error(`${item.name}: a sequence has no sound`);
  if (!sounds(item)) throw new Error(`${item.name}: subtitles are for videos and sound files`);
  const out = outFolder(t, spec, dir);
  return { preset, codec, item, output: `${out}/${item.name.replace(/\.[^.]+$/, '')}.${codec.ext}`, frames: 1, unit: 'items', transcribe: [item] };
}

/** What FUK's task takes (as fuk.rs `hdr_takes`, `upres_takes`). */
function fukTakes(preset, i) {
  if (i.kind !== 'file') return false;
  return i.media === 'video' || (preset.fuk.task === 'hdr' && i.media === 'image' && !['exr', 'hdr', 'dpx'].includes((i.ext ?? '').toLowerCase()));
}

/** FUK's SDR → HDR or Upres of `t` (as fuk.rs `hdr_job`, `upres_job`). */
function fukPlan(t, spec, preset) {
  if (!fukOn) throw new Error(FUK_OFF);
  const { item, dir } = take(t);
  if (item.kind === 'seq') throw new Error(`${item.name}: FUK takes a movie or a still, not a sequence`);
  if (!fukTakes(preset, item)) {
    throw new Error(preset.fuk.task === 'hdr' && item.media === 'image' ? `${item.name}: already HDR; SDR → HDR takes 8-bit movies and stills`
      : `${item.name}: ${preset.fuk.task === 'hdr' ? 'SDR → HDR takes movies and stills' : 'Upres takes movies'}`);
  }
  const out = outFolder(t, spec, dir);
  const base = item.name.replace(/\.[^.]+$/, '');
  const count = item.media === 'video' ? (META[item.ext]?.().video?.frames ?? 240) : 1;
  const common = { preset, codec: null, item, frames: 100, unit: 'percent', count };
  if (preset.fuk.task === 'hdr') {
    const space = preset.codecs.find((c) => c.id === (spec.codec ?? 'acescg')) ?? preset.codecs[0];
    const label = `SDR → HDR (FUK) · ${space.label}`;
    if (item.media === 'image') return { ...common, label, output: `${out}/${base}_hdr.exr` };
    return { ...common, label, output: `${out}/${base}_hdr`, sequence: { prefix: `${base}_hdr.`, ext: 'exr' }, extra: `${base}_hdr_hlg.mp4` };
  }
  const scale = spec.scale ?? 2;
  if (![2, 4].includes(scale)) throw new Error(`Upres is ×2 or ×4, not ×${scale}`);
  const model = preset.fuk.models.find((m) => m.id === (spec.model ?? 'realesrgan'));
  const frames = spec.codec === 'png';
  const label = `Upres (FUK) · ×${scale} ${model?.label ?? spec.model}${frames ? ' · PNG frames' : ''}`;
  if (frames) return { ...common, label, output: `${out}/${base}_x${scale}`, sequence: { prefix: `${base}_x${scale}.`, ext: 'png' } };
  return { ...common, label, output: `${out}/${base}_x${scale}.mp4` };
}

/** A recipe's output for `t` (as tasks/recipe.rs `plan`). */
function recipePlan(t, spec, preset) {
  const { item, dir } = take(t);
  if (!recipeTakes(preset, item)) throw new Error(`${item.name}: ${preset.label} takes ${preset.recipe.types.join(', ')}`);
  const out = outFolder(t, spec, dir);
  const base = item.seq ? item.seq.prefix.replace(/[._\- ]+$/, '') || 'sequence' : item.name.replace(/\.[^.]+$/, '');
  const frames = item.seq ? item.seq.count : item.media === 'video' ? (META[item.ext]?.().video?.frames ?? 240) : 0;
  const name = preset.recipe.output.replaceAll('{name}', base);
  // Frames: their folder is the output.
  const output = /#|%\d*d/.test(name) ? `${out}/${name.slice(0, name.lastIndexOf('/'))}` : `${out}/${name}`;
  return { preset, codec: null, item, output, frames };
}

function uniqueOut(path, taken) {
  const free = (p) => !taken.includes(p) && !exists(p);
  if (free(path)) return path;
  const dot = path.lastIndexOf('.') > path.lastIndexOf('/') ? path.lastIndexOf('.') : path.length;
  for (let n = 2; ; n++) {
    const p = `${path.slice(0, dot)} (${n})${path.slice(dot)}`;
    if (free(p)) return p;
  }
}

const reserved = () => tasks.filter((j) => !['done', 'failed', 'cancelled'].includes(j.status)).map((j) => j.output);

function taskPreview(targets, spec) {
  const taken = reserved();
  return expandTargets(targets, spec).map((t) => {
    const name = nameOf(t);
    const row = (output, error = null, skip = false, replaces = false) => ({ name, output, error, skip, replaces });
    try {
      const plan = taskPlan(t, spec);
      if (plan.replace) {
        // Mock rule: a proxy there is up to date unless marked stale.
        if (taken.includes(plan.output)) return row(null, `${plan.output}: already queued`);
        const there = fileAt(plan.output);
        if (there && !there.stale) return row(plan.output, null, true);
        taken.push(plan.output);
        return row(plan.output, null, false, !!there);
      }
      const out = uniqueOut(plan.output, taken);
      taken.push(out);
      return row(out);
    } catch (e) {
      return row(null, e.message);
    }
  });
}

function taskRun(targets, spec) {
  let queued = 0;
  let skipped = 0;
  const errors = [];
  for (const t of expandTargets(targets, spec)) {
    try {
      const { preset, codec, item, output, frames, sequence, replace, unit, transcribe, label, count, extra } = taskPlan(t, spec);
      let out = output;
      if (replace) {
        if (reserved().includes(output)) throw new Error(`${output}: already queued`);
        const there = fileAt(output);
        if (there && !there.stale) {
          skipped += 1;
          continue;
        }
      } else out = uniqueOut(output, reserved());
      const job = {
        id: nextTask++, name: item.name, task: label ?? (codec ? `${preset.label} · ${codec.label}${spec.burn ? ' + burn-in' : ''}` : preset.label), source: item.seq ? item.seq.patterns[0].full : item.path,
        output: out, dest: out.slice(0, out.lastIndexOf('/')), status: 'queued', frames, framesDone: 0, error: null, item, sequence,
        ...(unit ? { unit, transcribe } : {}),
        ...(count ? { count, extra } : {}),
      };
      tasks.push(job);
      emitTask(job);
      queued += 1;
    } catch (e) {
      errors.push(e.message);
    }
  }
  pumpTasks();
  return [queued, errors, skipped];
}

function pumpTasks() {
  while (running.size < TASK_WORKERS) {
    const job = tasks.find((j) => j.status === 'queued');
    if (!job) return;
    job.status = 'running';
    emitTask(job);
    const step = () => {
      // About three seconds a job.
      job.framesDone = Math.min(job.frames, job.framesDone + Math.ceil(job.frames / 12));
      if (job.framesDone >= job.frames) {
        job.status = 'done';
        running.delete(job.id);
        if (job.found) {
          // The first time over many, a few fail, as on a real share.
          const bad = job.found.length > 10 && !job.tried ? job.found.slice(0, 4) : [];
          job.tried = true;
          job.found.filter((i) => !bad.includes(i)).forEach((i) => indexed.set(i.path, i));
          job.failures = bad.map((i, n) => ({
            name: i.name, path: i.path, why: n < 3 ? 'Error opening output files: Invalid argument' : 'No such file or directory (os error 2)',
          }));
          if (bad.length) Object.assign(job, { status: 'failed', error: `${bad.length} of ${job.frames} couldn't be indexed` });
        }
        if (job.transcribe) job.transcribe.forEach((i) => transcripts.has(i.path) || transcripts.set(i.path, sampleTranscript(i)));
        if (!job.found && job.output) landTask(job);
        emitTask(job);
        pumpTasks();
        return;
      }
      emitTask(job);
      running.set(job.id, setTimeout(step, 250));
    };
    running.set(job.id, setTimeout(step, 250));
  }
}

/** The output appears in its folder, made if need be. */
function landTask(job) {
  const dir = job.dest;
  const parent = dir.slice(0, dir.lastIndexOf('/'));
  const name = dir.split('/').pop();
  if (disk.has(parent) && !folderItems(parent).some((i) => i.name === name)) {
    folderItems(parent).push(folder(parent, name));
    disk.set(dir, []);
    touched(parent);
  }
  const name2 = job.output.split('/').pop();
  if (job.sequence) {
    // A folder of frames, numbered as the source was.
    folderItems(dir).push(folder(dir, name2));
    const s = job.item.seq;
    const first = s ? s.first : 1001;
    const last = s ? s.last : 1001 + (job.count ?? job.frames) - 1;
    disk.set(job.output, [seq(job.output, job.sequence.prefix, job.sequence.ext, first, last, s ? s.gapList : [])]);
  } else {
    // A proxy made again takes the old one's place.
    const list = folderItems(dir);
    const old = list.findIndex((i) => i.name === name2);
    if (old >= 0) list.splice(old, 1);
    list.push(file(dir, name2));
  }
  // FUK's SDR → HDR: the HLG master beside its frames, a name of its own.
  if (job.extra) {
    const at = uniqueOut(`${dir}/${job.extra}`, []);
    folderItems(dir).push(file(dir, at.split('/').pop()));
  }
  touched(dir);
}

function taskControl(action, id) {
  if (action === 'clear') {
    for (let i = tasks.length - 1; i >= 0; i--) {
      if (['done', 'failed', 'cancelled'].includes(tasks[i].status)) tasks.splice(i, 1);
    }
    return null;
  }
  const job = tasks.find((j) => j.id === id);
  if (!job) throw new Error(`No task ${id}`);
  if (action === 'cancel' && ['queued', 'running'].includes(job.status)) {
    clearTimeout(running.get(id));
    running.delete(id);
    job.status = 'cancelled';
    emitTask(job);
    pumpTasks();
  } else if (action === 'retry' && ['failed', 'cancelled'].includes(job.status)) {
    if (job.output) job.output = uniqueOut(job.output, reserved());
    job.status = 'queued';
    job.framesDone = 0;
    job.error = null;
    emitTask(job);
    pumpTasks();
  }
  return null;
}
