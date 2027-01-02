// The Rust side (crates/wtf-app/src/main.rs). Outside Tauri, i.e. `bun run dev`
// in a plain browser, a fake backend stands in (mock.js) so the UI can be
// worked on and screenshotted without the app.
import { invoke, Channel, convertFileSrc } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

const inTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
// Dev server only: release builds leave mock.js out entirely.
const mock = !inTauri && import.meta.env.DEV ? import('./mock.js') : null;

async function call(cmd, args) {
  if (mock) return (await mock).call(cmd, args);
  return invoke(cmd, args);
}

export const startDir = () => call('start_dir');
export const places = () => call('places');
export const resolvePath = (text) => call('resolve_path', { text });

/**
 * List `path`. `onEvent` gets this listing's events (batch, done, failed,
 * then meta / thumb / thumbFailed / thumbSkipped as they're asked for) and
 * nothing else: each call has its own channel, and the Rust side stops
 * feeding a channel once a newer listing replaces it.
 * Resolves to { req, dir, name, parent, storage: { remote, fs, label } }.
 */
export async function openDir(path, onEvent) {
  if (mock) return (await mock).openDir(path, onEvent);
  const channel = new Channel();
  channel.onmessage = onEvent;
  return invoke('open_dir', { path, onEvent: channel });
}

/**
 * Grid thumbnails for listing `req`: `visible` first, then `prefetch`, each
 * [{ slot, source, force }]. Replaces the previous call's; results arrive
 * on the listing's onEvent.
 */
export const wantThumbs = (req, visible, prefetch) => call('want_thumbs', { req, visible, prefetch });

/** Metadata for the selection's `path`, plus its large preview ({ slot, source, force } or null). */
export const inspect = (req, slot, path, preview) => call('inspect', { req, slot, path, preview });

/**
 * The viewer's picture of `item` (a sequence's `frame`; a video `at`
 * seconds in) at `size`, 'large' (about 2.5K) or 'full' (every pixel):
 * resolves to an <img> URL. `ahead` is a guess at what's next and never
 * replaces anything; otherwise this replaces requests still waiting, which
 * reject with 'superseded'.
 */
export async function viewFrame(item, { frame = null, size = 'large', at = null, ahead = false } = {}) {
  const file = await call('view_frame', { target: targetOf(item), frame, size, at, ahead });
  return imageUrl(file);
}

/**
 * Hover-scrub's sample `sample` of `samples` across `item` (a video, or a
 * sequence over its range) at `size`, 'grid' or 'preview': resolves to
 * { url, frame }. `ahead` (the rest of the strip) waits behind the one
 * under the cursor and survives the cursor moving within the same item; a
 * request for another item replaces them, and they reject 'superseded'.
 */
export async function scrubFrame(item, { sample, samples, size, ahead = false }) {
  const s = item.seq;
  const r = await call('scrub_frame', {
    target: targetOf(item), first: s?.first ?? null, last: s?.last ?? null, sample, samples, size, ahead,
  });
  return { url: imageUrl(r.file), frame: r.frame };
}

// ── Playback (the large view's frames of a video or sequence, from RAM) ─

// Opens and closes go one at a time, in order: an older open answering
// late would otherwise take the clip back from a newer one.
let playChain = Promise.resolve();
function playInOrder(fn) {
  const p = playChain.then(fn, fn);
  playChain = p.catch(() => {});
  return p;
}

/**
 * Open `item` for playback; its frames start filling RAM from `head`. A
 * sequence gives its `first` and `last` frames; a video's come from its
 * metadata. Resolves to { session, first, last, fps }.
 */
export const playOpen = (item, { first = null, last = null, head = null } = {}) =>
  playInOrder(() => call('play_open', { target: targetOf(item), first, last, head }));
/** Stop making frames; `forget` lets the RAM go (the large view closed). */
export const playClose = (forget = false) => playInOrder(() => call('play_close', { forget }));
/** The direction of play (1 or -1), and where the head is now. */
export const playSteer = (session, dir, head = null) => call('play_steer', { session, dir, head });
/** The frames held in RAM, as [[first, last], ...]. */
export const playCached = (session) => call('play_cached', { session });

const onWindows = typeof navigator !== 'undefined' && /Windows/.test(navigator.userAgent);
const FRAMES = onWindows ? 'http://wtfframe.localhost' : 'wtfframe://localhost';

/** One load of a frame URL as an image (no fetch: a custom scheme isn't CORS-enabled everywhere). */
const loadImage = (url) => new Promise((resolve, reject) => {
  const img = new Image();
  img.onload = () => resolve(img);
  img.onerror = () => reject();
  img.src = url;
});

/**
 * Frame `f` of playback `session`, from RAM: resolves to { url, release }
 * once it's loaded (release is for the mock's sake; a frame URL holds
 * nothing). Waits while the frame is being made, unless `ahead` (a guess
 * at what's next), which gives up with 'not yet'. Rejects with the reason
 * a frame has no picture, or 'closed' once another clip is open.
 */
export async function playFrame(session, f, ahead = false) {
  if (mock) return (await mock).playFrame(session, f, ahead);
  const url = `${FRAMES}/${session}/${f}${ahead ? '?ahead' : ''}`;
  for (;;) {
    try {
      // eslint-disable-next-line no-await-in-loop
      await loadImage(url);
      return { url, release() {} };
    } catch {
      // An image load can't read the error: ask why.
      // eslint-disable-next-line no-await-in-loop
      const why = await call('play_why', { session, frame: f });
      if (why != null || ahead) throw new Error(why ?? 'not yet');
    }
  }
}

/** A thumbnail file (in the cache) as an <img> URL. The mock hands out data: URLs already. */
export const imageUrl = (file) => (inTauri ? convertFileSrc(file) : file);

// ── File operations ─────────────────────────────────────────────────────
// Each resolves to { message, dir, select }: a toast line, and the names to
// select in `dir` once it's listed again. They reject with a message the
// UI can show as is (a clash, a server share, a bad name).

/** How an operation names an item: a sequence by its parts, else its path. */
export function targetOf(item) {
  const s = item.seq;
  return { path: item.path, seq: s ? { dir: s.dir, prefix: s.prefix, padding: s.padding, ext: item.ext } : null };
}

/**
 * Hand `items` to the system as a drag of their files (a sequence: every
 * frame), from where the pointer is now; the button must still be down.
 * The first item's thumbnail rides under the cursor.
 */
export const dragOut = (items) =>
  call('drag_out', { targets: items.map(targetOf), thumb: items.find((i) => i.thumb)?.thumb ?? null });

/**
 * "Copy for Nuke": `items` as Nuke Read nodes, script text to paste into its
 * Node Graph. Resolves to { text, count, skipped }: what a Read doesn't take
 * (sound, folders, scenes) is left out and counted.
 */
export const nukeReads = (items) => call('nuke_reads', {
  items: items.map((i) => ({ ...targetOf(i), first: i.seq?.first ?? null, last: i.seq?.last ?? null })),
});

/** Play an item's sound (a video's, or an audio file) from `at` seconds; resolves once it's started. */
export const audioPlay = (item, at) => call('audio_play', { target: targetOf(item), at });
export const audioStop = () => call('audio_stop');
/** Seconds into the file the sound has reached, or null when none plays. */
export const audioClock = () => call('audio_clock');
export const audioVolume = (volume, muted) => call('audio_volume', { volume, muted });

/** The input colour spaces: [{ name, label, group }], fetched once. */
let spaces = null;
export const colourSpaces = () => (spaces ??= call('colour_spaces').catch((e) => { spaces = null; throw e; }));
/** Say what an item's pixels are (a space's name), or null: what it says itself. */
export const colourSet = (item, space) => call('colour_set', { target: targetOf(item), space });

/** Make a folder in `dir`, under a free name: the one in `select`. */
export const newFolder = (dir) => call('new_folder', { dir });
/** Copy (or `cut`) `items` to the system's clipboard, as files. */
export const clipSet = (items, cut) => call('clip_set', { targets: items.map(targetOf), cut });
/** What a paste would bring, whoever copied it: { count, cut, ours }, or null. */
export const clipPeek = () => call('clip_peek');
/** Paste into `dest`: what was cut moves, a copy joins the transfers. */
export const paste = (dest) => call('paste', { dest });
export const rename = (item, newName) => call('rename', { target: targetOf(item), newName });
export const moveItems = (items, dest) => call('move_items', { targets: items.map(targetOf), dest });
export const trashItems = (items) => call('trash_items', { targets: items.map(targetOf) });
export const undo = () => call('undo');
/** "Undo rename", or null when there's nothing to undo. */
export const undoLabel = () => call('undo_label');

// ── Open with ───────────────────────────────────────────────────────────

/** [{ id, name, configured, default }]: config.toml's apps, then the desktop's. */
export const openWithList = (item) => call('open_with_list', { target: targetOf(item) });
/** Resolves to the toast line ("Opened … in Nuke"). */
export const openWith = (item, id) => call('open_with', { target: targetOf(item), id });
/** Double-click: the configured default, else the desktop's; resolves to a toast line or null. */
export const openItem = (item) => call('open_item', { target: targetOf(item) });

// ── Pull to project ─────────────────────────────────────────────────────

/** { root, name } for the project `dir` is in, or null. */
export const projectFor = (dir) => call('project_for', { dir });
/** Make any local folder the project ("Set as project"). */
export const projectAt = (root) => call('project_at', { root });
/** Per item, [base, dest]: the folder it's routed to and where its files land. */
export const pullPreview = (items, project) => call('pull_preview', { targets: items.map(targetOf), project });
/** Queue pulls; `into` overrides the routing (a folder). Resolves to job ids. */
export const pull = (items, project, into = null) => call('pull', { targets: items.map(targetOf), project, into });
// ── Tasks (transcodes and the like) ────────────────────────────────────

/** The built-in tasks: [{ id, label, note, ext, shown, folder }]. */
export const taskPresets = () => call('task_presets');
/**
 * What running `spec` ({ preset, shown, place: 'beside'|'project'|'folder',
 * folder, project }) on `items` would make: [{ name, output, error }].
 */
export const taskPreview = (items, spec) => call('task_preview', { targets: items.map(targetOf), spec });
/** Queue it: resolves to [queued, errors]. */
export const taskRun = (items, spec) => call('task_run', { targets: items.map(targetOf), spec });
export const taskJobs = () => call('task_jobs');
/** 'cancel' | 'retry' a job, or 'clear' the finished ones. */
export const taskControl = (action, id = null) => call('task_control', { action, id });
/** `handler(job)` on every change to a task job. Resolves to an unlisten function. */
export async function onTask(handler) {
  if (mock) return (await mock).onTask(handler);
  return listen('task', (e) => handler(e.payload));
}

// ── AI backend (search and transcripts) ──────────────────────────────

/** { state: 'none'|'off'|'starting'|'ready', reason, version, gpu, models, loaded }, not started. */
export const aiStatus = () => call('ai_status');
/** Each path's [size, modified (ms)], or null for one that can't be read. */
export const fileStats = (paths) => call('file_stats', { paths });
/** Start it if it's ours to start: resolves to its status once it answers. */
export const aiStart = () => call('ai_start');
/** Take its models off the GPU: resolves to its status then. */
export const aiUnload = () => call('ai_unload');
/**
 * Show `items`' numbered files as a sequence (`together`) or as files, from
 * now on: resolves to the names they then go by.
 */
export const groupSet = (items, together) => call('group_set', { targets: items.map(targetOf), together });
/** Queue Index for search on `items` (folders: what's in them). */
export const aiIndex = (items) => call('ai_index', { targets: items.map(targetOf) });
/** Queue Transcribe on `items` (folders: their videos and sound files). */
export const aiTranscribe = (items) => call('ai_transcribe', { targets: items.map(targetOf) });
/** `item`'s transcript ({ language, diarized, lines, speakers }), or null. */
export const aiTranscript = (item) => call('ai_transcript', { target: targetOf(item) });
/** Call one of `item`'s speakers `name` ('' for "Speaker N" again). */
export const aiSpeaker = (item, label, name) => call('ai_speaker', { target: targetOf(item), label, name });

/**
 * Search the index, by words (`q`, looking in pictures and what's said:
 * `look` 'all' | 'seen' | 'said') or like an item (`like`), within a folder
 * (`within`) or everywhere: resolves to { req, name, within, storage, hits:
 * [{ slot, score, t, line, stack }], missing, total, more, excluded, looked,
 * heard }, its items streaming to `onEvent` as a folder's do. `line`
 * ({ start, end, text, speaker }): found in speech. Near-copies share a
 * `stack`, one after another. `total` matched, though only so many are
 * answered. Weak matches are left out (`more`: some were) unless `closest`,
 * and config.toml's `[ai] exclude` (`excluded`: how many) unless `excluded`;
 * there were `looked` items to find it in by picture, `heard` by transcript.
 *
 * `unindexed`: not a search, but what in `within` isn't indexed, `of` how many.
 */
export async function aiSearch({ q = null, like = null, within = null, look = 'all', closest = false, excluded = false, unindexed = false }, onEvent) {
  const search = { q, like: like ? targetOf(like) : null, within, look, closest, excluded, unindexed };
  if (mock) return (await mock).aiSearch(search, onEvent);
  const channel = new Channel();
  channel.onmessage = onEvent;
  return invoke('ai_search', { search, onEvent: channel });
}

export const pullJobs = () => call('pull_jobs');
/** action: 'pause' | 'resume' | 'cancel' (with id), or 'clear' (finished ones). */
export const pullControl = (action, id = null) => call('pull_control', { action, id });
/** Sources the project's manifest says were pulled. */
export const pulled = (project) => call('pulled', { project });

/** Every change to a transfer, as a whole job. Resolves to an unsubscribe. */
export async function onPull(handler) {
  if (mock) return (await mock).onPull(handler);
  return listen('pull', (e) => handler(e.payload));
}

/** What a manifest records as an item's source: a sequence's #### path. */
export const sourceOf = (item) => item.seq?.patterns[0]?.full ?? item.path;
