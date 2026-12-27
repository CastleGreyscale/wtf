// What a search's words matched in a line, to highlight: the rules said.py
// finds lines by (`parse`, `fts_terms`), so what's lit is why it was found.
// A line found by its meaning alone may have nothing to light.

const STOPWORDS = new Set(
  ('a an and are as at be been but by did do does for from had has have he her him his how i if in into is it its me '
  + 'my no not of off on or our over she so than that the their them then there they this to up us was we were what '
  + 'when where which who why will with you your').split(' '),
);
const PREFIX = 5;
const WORD = /[\p{L}\p{N}_]+/gu;

/** Lowercase and without accents, letter for letter, so places still line up. */
const fold = (s) => [...s].map((c) => {
  const f = c.normalize('NFD')[0].toLowerCase();
  return f.length === c.length ? f : c;
}).join('');
const singular = (w, least) => (w.length > least && w.endsWith('s') && !w.endsWith('ss') && w !== 'news' ? w.slice(0, -1) : w);

/** A regex for what `q` looks for in a line; null when that's nothing. */
export function matcher(q) {
  const text = fold((q ?? '').replace(/[“”„‟]/g, '"'));
  const any = [];
  const rest = text.replace(/(?<![\p{L}\p{N}_])"([^"]*)"/gu, (_, phrase) => {
    const words = phrase.match(WORD);
    if (words) any.push(`${[...words.slice(0, -1), singular(words.at(-1), 4)].join('[^\\p{L}\\p{N}_]+')}s?`);
    return ' ';
  });
  const all = rest.match(WORD) ?? [];
  const telling = all.filter((w) => !STOPWORDS.has(w));
  // Nothing but stopwords: they're the query, unless there's a phrase.
  for (const w of telling.length || any.length ? telling : all) {
    const one = singular(w, 3);
    any.push(one.length < 3 ? one : one.length >= PREFIX ? `${one}[\\p{L}\\p{N}_]*` : `${one}(?:s|es|ed|ing)?`);
  }
  if (!any.length) return null;
  return new RegExp(`(?<![\\p{L}\\p{N}_])(?:${any.join('|')})(?![\\p{L}\\p{N}_])`, 'gu');
}

/** `text` in pieces: [{ text, hit }], the hits being what `re` (a matcher) finds. */
export function pieces(text, re) {
  if (!re) return [{ text, hit: false }];
  const out = [];
  let at = 0;
  for (const m of fold(text).matchAll(re)) {
    if (m.index > at) out.push({ text: text.slice(at, m.index), hit: false });
    at = m.index + m[0].length;
    out.push({ text: text.slice(m.index, at), hit: true });
  }
  if (at < text.length) out.push({ text: text.slice(at), hit: false });
  return out;
}

/** `text` from a few words before its first hit, for where there's little room. */
export function excerpt(text, re, lead = 14) {
  const first = re ? fold(text).search(new RegExp(re.source, 'u')) : -1;
  if (first <= lead) return text;
  const from = text.lastIndexOf(' ', first - lead / 2);
  return from > 0 ? `…${text.slice(from + 1)}` : text;
}
