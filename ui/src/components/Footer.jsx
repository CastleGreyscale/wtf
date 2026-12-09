import { statusText } from '../format.js';

export default function Footer({ status, count }) {
  return (
    <footer className="wtf-footer">
      <span className="wtf-brand" title="Wrangling Toolkit for Files">WTF</span>
      {status.state === 'listing' && <span className="wtf-spinner" aria-label="Listing" />}
      <span className="wtf-status">{statusText(status, count)}</span>
    </footer>
  );
}
