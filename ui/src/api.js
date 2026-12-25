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
