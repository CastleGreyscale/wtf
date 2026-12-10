// A fake backend for the browser (see api.js): a small invented tree with
// folders, files and sequences (one with gaps), streamed in two batches the
// way wtf-core does. Never loaded inside the app.

const HOME = '/home/artist';

function seq(dir, prefix, ext, first, last, gaps = []) {
  const pad = 4;
  const missing = gaps.reduce((n, [a, b]) => n + b - a + 1, 0);
  const span = last - first + 1;
  const name = `${prefix}${'#'.repeat(pad)}.${ext}`;
  const fmt = (g) => g.map(([a, b]) => (a === b ? `${a}` : `${a}–${b}`)).join(', ');
  return {
    name, path: `${dir}/${prefix}${String(first).padStart(pad, '0')}.${ext}`, kind: 'seq', hidden: false,
    ext, media: 'image',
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
  return { name, path: `${dir}/${name}`, kind: 'file', hidden: name.startsWith('.'), ext, media: MEDIA[ext] || 'other', seq: null };
};
const folder = (dir, name) => ({ name, path: `${dir}/${name}`, kind: 'dir', hidden: name.startsWith('.'), ext: null, media: 'other', seq: null });

function listing(dir) {
  const items = [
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
    default: throw new Error(`mock: no ${cmd}`);
  }
}

let req = 0;
export async function openDir(path, onEvent) {
  const r = ++req;
  const items = listing(path);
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
  return { req: r, dir: path, name: parts.at(-1) || '/', parent: parts.length ? `/${parts.slice(0, -1).join('/')}` : null };
}
