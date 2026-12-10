// The Rust side (crates/wtf-app/src/main.rs). Outside Tauri, i.e. `bun run dev`
// in a plain browser, a fake backend stands in (mock.js) so the UI can be
// worked on and screenshotted without the app.
import { invoke, Channel, convertFileSrc } from '@tauri-apps/api/core';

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
export const openDefault = (path) => call('open_default', { path });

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

/** A thumbnail file (in the cache) as an <img> URL. The mock hands out data: URLs already. */
export const imageUrl = (file) => (inTauri ? convertFileSrc(file) : file);
