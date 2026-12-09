// The Rust side (crates/wtf-app/src/main.rs). Outside Tauri, i.e. `bun run dev`
// in a plain browser, a fake backend stands in (mock.js) so the UI can be
// worked on and screenshotted without the app.
import { invoke, Channel } from '@tauri-apps/api/core';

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
 * List `path`. `onEvent` gets this listing's events (batch, done, failed)
 * and nothing else: each call has its own channel, and the Rust side stops
 * feeding a channel once a newer listing replaces it.
 * Resolves to { req, dir, name, parent }.
 */
export async function openDir(path, onEvent) {
  if (mock) return (await mock).openDir(path, onEvent);
  const channel = new Channel();
  channel.onmessage = onEvent;
  return invoke('open_dir', { path, onEvent: channel });
}
