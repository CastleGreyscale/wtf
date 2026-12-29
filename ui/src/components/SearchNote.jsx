import { thousands } from '../format.js';

const plural = (n, one, many = `${one}s`) => `${thousands(n)} ${n === 1 ? one : many}`;

/**
 * What a search says about itself: over an empty view, why it's empty; above
 * the results, how many there are and what isn't shown: near-copies folded
 * into one, matches past the most it answers, those config.toml's
 * `[ai] exclude` leaves out, and weak ones. Nothing is left out unsaid.
 */
export default function SearchNote({ cwd, count, stacked, unstacked, onUnstack, onClosest, onExcluded, onBoth, onIndex }) {
  const { name, within, missing, of, total = 0, more, excluded = 0, looked = 0, heard = 0 } = cwd.results;
  const { q, look, unindexed } = cwd.source?.search ?? {};
  const button = (label, onClick) => (
    <button
      type="button"
      className="wtf-btn"
      onClick={onClick}
      // The view's keys (Enter opens the selection) aren't for the button.
      onKeyDown={(e) => e.stopPropagation()}
    >
      {label}
    </button>
  );
  const place = within ? within.split(/[\\/]/).filter(Boolean).pop() ?? within : null;
  const things = 'pictures, videos and sequences';

  if (unindexed) {
    if (count) {
      return (
        <div className="wtf-search-more">
          <span>{thousands(count)} of {thousands(of)} {things} aren&apos;t indexed, or changed since</span>
          {button('Index them', onIndex)}
        </div>
      );
    }
    return (
      <div className="wtf-search-none">
        <strong>{of ? `All of ${place} is indexed` : `No ${things} in ${place}`}</strong>
        {of > 0 && <span>{thousands(of)} {things}.</span>}
        <span>What <code>[ai] exclude</code> in config.toml leaves out doesn&apos;t count.</span>
      </div>
    );
  }

  const leftOut = excluded > 0 && `${plural(excluded, 'match', 'matches')} in what config.toml excludes`;
  if (count) {
    const found = Math.max(total, count);
    return (
      <div className="wtf-search-more">
        <span>{found > count ? `The best ${thousands(count)} of ${thousands(found)} found` : `${thousands(count)} found`}</span>
        {(stacked > 0 || unstacked) && button(unstacked ? 'Fold near-copies' : `Unfold ${plural(stacked, 'near-copy', 'near-copies')}`, onUnstack)}
        {leftOut && <span>{leftOut}</span>}
        {leftOut && button('Include them', onExcluded)}
        {more && <span>Weaker matches left out</span>}
        {more && button('Show them', onClosest)}
      </div>
    );
  }

  const where = place ? ` in ${place}` : '';
  // Like an item: its name is "Like sh010.mov".
  let title = q ? `No matches for ${name}` : `Nothing ${name.replace(/^Like/, 'looks like')}`;
  // Apart: a clip that's transcribed may never have been looked at.
  const through = [
    look !== 'said' && plural(looked, 'indexed item'),
    q && look !== 'seen' && plural(heard, 'transcript'),
  ].filter(Boolean).join(' and ');
  let hint = `Looked through ${through}${where}.`;
  if (missing) {
    title = 'What matched is gone';
    hint = 'It was moved or deleted since it was indexed.';
  } else if (!q && !looked) {
    title = 'Nothing else to compare with';
    hint = 'Index more pictures and videos: right-click → Tasks → Index for search.';
  } else if (!looked && !heard && !excluded) {
    title = look === 'said' ? `Nothing${where} is transcribed yet` : `Nothing${where} is indexed yet`;
    const ways = [look !== 'said' && 'Index for search (pictures)', look !== 'seen' && 'Transcribe (what\'s said)'];
    hint = `Right-click files or folders → Tasks → ${ways.filter(Boolean).join(' or ')}.`;
  }
  // The pill stays as it was left, and is easily forgotten.
  const half = q && { said: ["Only what's said was searched", 'Search pictures too'], seen: ['Only pictures were searched', "Search what's said too"] }[look];
  return (
    <div className="wtf-search-none">
      <strong>{title}</strong>
      <span>{hint}</span>
      {half && <span>{half[0]}. {button(half[1], onBoth)}</span>}
      {leftOut && <span>{leftOut}. {button('Include them', onExcluded)}</span>}
      {more && button('Show closest anyway', onClosest)}
    </div>
  );
}
