// A fake backend for the browser (see api.js): a small invented tree with
// folders, files and sequences (one with gaps), streamed in two batches the
// way wtf-core does, plus drawn thumbnails and made-up metadata. Anything
// under /mnt/server is a "share": big EXRs there wait for a click, as the
// real thing does. Never loaded inside the app.

const HOME = '/home/artist';

function seq(dir, prefix, ext, first, last, gaps = []) {
  const pad = 4;
  const missing = gaps.reduce((n, [a, b]) => n + b - a + 1, 0);
  const span = last - first + 1;
  const name = `${prefix}${'#'.repeat(pad)}.${ext}`;
  const fmt = (g) => g.map(([a, b]) => (a === b ? `${a}` : `${a}–${b}`)).join(', ');
  const frame = (f) => `${dir}/${prefix}${String(f).padStart(pad, '0')}.${ext}`;
  return {
    name, path: frame(first), kind: 'seq', hidden: false,
    ext, media: 'image', thumb: frame(Math.round((first + last) / 2)),
    seq: {
      range: `[${first}–${last}]`, count: span - missing, span, missing, gaps: fmt(gaps), padding: pad, dir,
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
  const thumb = media === 'image' || media === 'video' ? `${dir}/${name}` : null;
  return { name, path: `${dir}/${name}`, kind: 'file', hidden: name.startsWith('.'), ext, media, thumb, seq: null };
};
const folder = (dir, name) => ({
  name, path: `${dir}/${name}`, kind: 'dir', hidden: name.startsWith('.'), ext: null, media: 'other', thumb: null, seq: null,
});

// Files "written" since startup, per folder: see mockChange below.
const added = new Map();

function listing(dir) {
  const items = [
    ...(added.get(dir) || []).map((name) => file(dir, name)),
    folder(dir, 'comp'), folder(dir, 'plates'), folder(dir, 'renders'), folder(dir, '.cache'),
    seq(dir, 'sh010_plate.', 'exr', 1001, 1240),
    seq(dir, 'sh010_comp_v003.', 'exr', 1001, 1240, [[1107, 1107], [1180, 1182]]),
    seq(dir, 'sh020_matte.', 'png', 1, 96),
    file(dir, 'sh010_ref.mov'), file(dir, 'temp_mix.wav'), file(dir, 'sh010_comp_v003.nk'),
    file(dir, 'layout.blend'), file(dir, 'notes.txt'), file(dir, '.DS_Store'),
  ];
  for (let i = 1; i <= 40; i++) items.push(file(dir, `still_${String(i).padStart(3, '0')}_v${i % 3 + 1}.jpg`));
  return items;
}

export async function call(cmd, args) {
  switch (cmd) {
    case 'start_dir': return `${HOME}/shows/demo/sh010`;
    case 'places': return [
      { label: 'Home', kind: 'home', path: HOME },
      { label: 'Filesystem', kind: 'drive', path: '/' },
      { label: 'Shows', kind: 'bookmark', path: '/mnt/server/shows' },
      { label: 'plates', kind: 'bookmark', path: `${HOME}/plates` },
    ];
    case 'resolve_path': return args.text.replace(/^~/, HOME).replace(/\/+$/, '') || '/';
    case 'open_default': return null;
    case 'want_thumbs': return wantThumbs(args.req, args.visible, args.prefetch);
    case 'inspect': return inspect(args.req, args.slot, args.path, args.preview);
    default: throw new Error(`mock: no ${cmd}`);
  }
}

const remote = (path) => path.startsWith('/mnt/server');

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
  added.set(current.dir, [...(added.get(current.dir) || []), name]);
  current.onEvent({ type: 'changed', req: current.req });
}
if (typeof window !== 'undefined') window.mockChange = mockChange;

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
function picture(source, w, h) {
  const name = source.split('/').pop();
  let hue = 0;
  for (const c of name.replace(/\d+/g, '')) hue = (hue * 31 + c.charCodeAt(0)) % 360;
  const frame = (name.match(/(\d+)\.\w+$/) || [])[1] || '';
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="0 0 160 90">
    <defs><linearGradient id="s" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="hsl(${hue},45%,62%)"/><stop offset="1" stop-color="hsl(${(hue + 40) % 360},35%,30%)"/>
    </linearGradient></defs>
    <rect width="160" height="90" fill="url(#s)"/>
    <path d="M0 64 L40 50 L70 58 L110 42 L160 56 L160 90 L0 90 Z" fill="hsl(${(hue + 180) % 360},20%,18%)"/>
    <circle cx="124" cy="24" r="9" fill="hsl(${hue},80%,85%)"/>
    <text x="6" y="84" font-family="monospace" font-size="7" fill="#fff" opacity=".8">${frame}</text>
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

const META = {
  exr: () => ({
    heading: 'OpenEXR',
    facts: [
      { k: 'Resolution', v: '4096 × 2160' },
      { k: 'Data window', v: '4224 × 2288 at -64, -64' },
      { k: 'Layers', v: 'R G B A\ncrypto00: R G B A\ndepth: Z\ndiffuse: R G B\nspecular: R G B' },
      { k: 'Pixel type', v: 'half ×16, float ×1' },
      { k: 'Compression', v: 'DWAA · level 45' },
      { k: 'Primaries', v: 'ACES AP0' },
      { k: 'Frame rate', v: '24' },
      { k: 'Timecode', v: '01:00:41:17' },
      { k: 'Software', v: 'Nuke 16.0v3' },
    ],
    size: 48_234_112,
  }),
  png: () => ({ heading: 'PNG', facts: [{ k: 'Resolution', v: '1920 × 1080' }, { k: 'Colour', v: 'RGBA, 16-bit' }], size: 6_120_448 }),
  jpg: () => ({ heading: 'JPEG', facts: [{ k: 'Resolution', v: '3840 × 2160' }, { k: 'Colour', v: 'RGB, 8-bit' }], size: 2_402_011 }),
  mov: () => ({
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
  current.timers.inspect.forEach(clearTimeout);
  current.timers.inspect = [];
  later('inspect', 30, () => current.onEvent({
    type: 'meta', req: r, slot, meta: { path, modifiedMs: Date.UTC(2026, 11, 8, 15, 42), error: null, ...m },
  }));
  if (preview) later('inspect', 160, () => current.onEvent(thumbEvent(r, preview, 'preview')));
}
