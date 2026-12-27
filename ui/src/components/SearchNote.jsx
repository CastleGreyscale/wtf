/**
 * What a search says about itself: over an empty view, why it's empty; above
 * the results, that weaker matches were left out. Either offers those.
 */
export default function SearchNote({ cwd, count, onClosest }) {
  const { name, within, missing, more, searched } = cwd.results;
  const byWords = !!cwd.source?.search?.q;
  const button = (label) => (
    <button
      type="button"
      className="wtf-btn"
      onClick={onClosest}
      // The view's keys (Enter opens the selection) aren't for the button.
      onKeyDown={(e) => e.stopPropagation()}
    >
      {label}
    </button>
  );
  if (count) {
    return more ? <div className="wtf-search-more">Weaker matches left out {button('Show them')}</div> : null;
  }
  const where = within ? ` in ${within.split(/[\\/]/).filter(Boolean).pop() ?? within}` : '';
  // Like an item: its name is "Like sh010.mov".
  let title = byWords ? `No matches for ${name}` : `Nothing ${name.replace(/^Like/, 'looks like')}`;
  let hint = `Looked through ${searched} indexed ${searched === 1 ? 'item' : 'items'}${where}.`;
  if (missing) {
    title = 'What matched is gone';
    hint = 'It was moved or deleted since it was indexed.';
  } else if (!byWords && !searched) {
    title = 'Nothing else to compare with';
    hint = 'Index more pictures and videos: right-click → Tasks → Index for search.';
  } else if (!searched) {
    const look = cwd.source.search.look;
    title = look === 'said' ? `Nothing${where} is transcribed yet` : `Nothing${where} is indexed yet`;
    const ways = [look !== 'said' && 'Index for search (pictures)', look !== 'seen' && 'Transcribe (what\'s said)'];
    hint = `Right-click files or folders → Tasks → ${ways.filter(Boolean).join(' or ')}.`;
  }
  return (
    <div className="wtf-search-none">
      <strong>{title}</strong>
      <span>{hint}</span>
      {more && button('Show closest anyway')}
    </div>
  );
}
