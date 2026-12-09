// Display helpers. Items arrive with their strings already worked out by the
// Rust side (crates/wtf-app/src/dto.rs); these only arrange them.

export const thousands = (n) => Number(n).toLocaleString('en-US');

/** `EXR`, or `Folder`: the type tag on cells and in the list. */
export const typeText = (item) => (item.kind === 'dir' ? 'Folder' : (item.ext || '').toUpperCase());

export function kindText(item) {
  if (!item) return 'Current folder';
  if (item.kind === 'dir') return 'Folder';
  const t = typeText(item);
  if (item.kind === 'seq') return `${t} sequence`;
  return t ? `${t} file` : 'File';
}

// Browser order, as wtf-core's compare_items: folders first, then natural,
// case-insensitive names (shot_2 before shot_10).
const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });
export function compareItems(a, b) {
  return (b.kind === 'dir') - (a.kind === 'dir') || collator.compare(a.name, b.name);
}

export function statusText(status, count) {
  switch (status.state) {
    case 'listing': return `Listing…  ${thousands(count)} items`;
    case 'failed': return `Can't list this folder: ${status.error}`;
    case 'done': {
      const s = status.stats;
      const parts = [`${thousands(s.items)} items`];
      if (s.sequences > 0) parts.push(`${thousands(s.sequences)} sequences (${thousands(s.frames)} frames)`);
      parts.push(`${thousands(s.dirs)} folders`, `${thousands(s.files)} files`);
      if (status.errors > 0) parts.push(`${status.errors} unreadable`);
      return `${parts.join('  ·  ')}   ·   listed in ${(status.elapsedMs / 1000).toFixed(2)} s`;
    }
    default: return '';
  }
}

/** Clipboard: the async API, with the old execCommand path where a webview refuses it. */
export async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return;
  } catch {
    const ta = document.createElement('textarea');
    ta.value = text;
    ta.style.position = 'fixed';
    ta.style.opacity = '0';
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand('copy');
    ta.remove();
    if (!ok) throw new Error('clipboard unavailable');
  }
}
