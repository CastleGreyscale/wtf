import Marked from './Marked.jsx';
import { Copy } from 'lucide-react';
import ItemIcon from './ItemIcon.jsx';
import { ScrubLine } from './Grid.jsx';
import { bytesText, dateText, kindText, thousands } from '../format.js';
import { useScrub } from '../scrub.js';

function Fact({ k, v, warn, copy, onCopy }) {
  return (
    <>
      <dt>{k}</dt>
      <dd className={`mono${warn ? ' warn' : ''}`}>{v}</dd>
      <dd className="wtf-fact-copy">
        {copy && (
          <button type="button" className="wtf-icon-btn sm" title="Copy full path" onClick={() => onCopy(copy)}>
            <Copy size={13} strokeWidth={1.8} aria-hidden="true" />
          </button>
        )}
      </dd>
    </>
  );
}

function Facts({ facts, onCopy }) {
  return (
    <dl className="wtf-facts">
      {facts.map((f) => (
        <Fact key={f.k} {...f} onCopy={onCopy} />
      ))}
    </dl>
  );
}

/**
 * The preview well. Until the large preview lands, the grid thumbnail
 * stands in (soft, but the right picture); the icon when there's neither.
 */
function Preview({ item, preview, thumb, onForce, onView }) {
  const img = preview?.state === 'ok' ? preview : thumb?.state === 'ok' ? thumb : null;
  let note = null;
  if (img) note = null;
  else if (!item || item.kind === 'dir') note = null;
  else if (!item.thumb) note = <span className="dim">No preview for this type</span>;
  else if (preview?.state === 'failed') note = <span className="dim wtf-preview-note">{preview.reason}</span>;
  else if (preview?.state === 'skipped' || thumb?.state === 'skipped') {
    note = (
      <>
        <span className="dim wtf-preview-note">{(preview ?? thumb).reason}</span>
        <button type="button" className="wtf-btn" onClick={onForce}>Generate preview</button>
      </>
    );
  } else note = <span className="wtf-spinner" aria-label="Loading preview" />;
  const scrub = useScrub(item, 'preview', img?.url ?? null);

  return (
    // Dark gray, not black: true black in a frame must stay
    // distinguishable from the chrome.
    <div className="wtf-preview" {...scrub.handlers}>
      {img
        ? <img className="wtf-preview-img" src={scrub.url ?? img.url} alt="" draggable={false} title="Double-click or Space: view large" onDoubleClick={onView} />
        : <ItemIcon item={item} size={52} className="wtf-thumb-icon" />}
      <ScrubLine at={scrub.at} />
      {note}
    </div>
  );
}

/** The selected item, or the open folder when nothing is selected. */
export default function Detail({ item, count = 0, cwd, hit = null, re = null, status, meta, preview, thumb, onCopy, onForce, onView }) {
  const facts = [];
  // A search result found in what's said: the line, whole.
  if (item && hit?.line) {
    const l = hit.line;
    facts.push({ k: 'Said', v: <>{l.speaker ? `${l.speaker}: ` : ''}“<Marked text={l.text} re={re} />”</>, copy: l.text });
  }
  if (!item && cwd?.results) {
    // Search results: what was searched, and where.
    facts.push({ k: 'Within', v: cwd.results.within ?? 'Everything indexed', copy: cwd.results.within ?? undefined });
    if (status.state === 'done') facts.push({ k: 'Found', v: thousands(status.stats.items) });
  } else if (!item) {
    if (cwd) facts.push({ k: 'Path', v: cwd.dir, copy: cwd.dir });
    if (cwd?.storage) facts.push({ k: 'Storage', v: cwd.storage.label });
    if (status.state === 'done') {
      facts.push({ k: 'Items', v: thousands(status.stats.items) });
      facts.push({ k: 'Entries', v: thousands(status.stats.entries) });
    }
  } else if (item.seq) {
    const s = item.seq;
    facts.push({ k: 'Range', v: s.range });
    facts.push({ k: 'Frames', v: s.missing ? `${thousands(s.count)} of ${thousands(s.span)}` : thousands(s.count) });
    if (s.missing) facts.push({ k: 'Missing', v: s.gaps, warn: true });
    facts.push({ k: 'Padding', v: String(s.padding) });
    for (const p of s.patterns) facts.push({ k: p.label, v: p.name, copy: p.full });
    facts.push({ k: 'Folder', v: s.dir });
  } else {
    facts.push({ k: 'Path', v: item.path, copy: item.path });
  }

  // Header facts: only once they're for this item (a sequence's first
  // frame can change while it streams in).
  const m = item && item.kind !== 'dir' && meta?.path === item.path ? meta : null;
  const metaFacts = [];
  if (m) {
    metaFacts.push(...m.facts);
    metaFacts.push({ k: item.seq ? 'Frame size' : 'Size', v: bytesText(m.size) });
    if (m.modifiedMs != null) metaFacts.push({ k: 'Modified', v: dateText(m.modifiedMs) });
    if (m.error) metaFacts.push({ k: 'Header', v: m.error, warn: true });
  }
  const heading = m && [m.heading || 'File', item.seq && 'first frame'].filter(Boolean).join(' · ');

  return (
    <aside className="wtf-detail">
      {count > 1 && <div className="wtf-detail-count">{count} items selected</div>}
      <Preview item={item} preview={preview} thumb={thumb} onForce={onForce} onView={onView} />
      <div className="wtf-detail-title">{item ? item.name : cwd?.name ?? ''}</div>
      <div className="wtf-detail-kind">{!item && cwd?.results ? 'Search results' : kindText(item)}</div>
      <Facts facts={facts} onCopy={onCopy} />
      {m && (
        <>
          <div className="wtf-section">{heading}</div>
          <Facts facts={metaFacts} onCopy={onCopy} />
        </>
      )}
    </aside>
  );
}
