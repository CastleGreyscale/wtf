import { pieces } from '../marks.js';

/** `text` with what `re` (marks.js's matcher) finds in it lit. */
export default function Marked({ text, re }) {
  return pieces(text, re).map((p, i) => (p.hit ? <mark key={i} className="wtf-mark">{p.text}</mark> : p.text));
}
