import { statusText } from '../format.js';

export default function Footer({ status, count, storage }) {
  return (
    <footer className="wtf-footer">
      <span className="wtf-brand" title="Wrangling Toolkit for Files">WTF</span>
      {status.state === 'listing' && <span className="wtf-spinner" aria-label="Listing" />}
      <span className="wtf-status">{statusText(status, count)}</span>
      {storage && <span className={`wtf-storage${storage.remote ? ' remote' : ''}`}>{storage.label}</span>}
    </footer>
  );
}
