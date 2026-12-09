import { Copy } from 'lucide-react';
import ItemIcon from './ItemIcon.jsx';
import { kindText, thousands } from '../format.js';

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

/** The selected item, or the open folder when nothing is selected. */
export default function Detail({ item, cwd, status, onCopy }) {
  const facts = [];
  if (!item) {
    if (cwd) facts.push({ k: 'Path', v: cwd.dir, copy: cwd.dir });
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

  return (
    <aside className="wtf-detail">
      {/* Dark gray, not black: true black in a frame must stay
          distinguishable from the chrome. */}
      <div className="wtf-preview">
        <ItemIcon item={item} size={52} className="wtf-thumb-icon" />
        <span className="dim">No preview yet</span>
      </div>
      <div className="wtf-detail-title">{item ? item.name : cwd?.name ?? ''}</div>
      <div className="wtf-detail-kind">{kindText(item)}</div>
      <dl className="wtf-facts">
        {facts.map((f) => (
          <Fact key={f.k} {...f} onCopy={onCopy} />
        ))}
      </dl>
    </aside>
  );
}
