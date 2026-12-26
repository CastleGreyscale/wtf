"""Searching what's said, and fusing it with the picture search.

Three rankings of items, each by its best match:

* pictures  SigLIP 2 frames (search.py).
* words     FTS5 over the transcripts' lines: every word, each as a prefix;
            if that finds too few items, any word, ranked after (an all-words
            match dies on one word nobody said). Exact names and phrases.
* meaning   bge-m3 vectors of the lines (each with its neighbours): finds
            "money" in "we ran out of budget". Only lines past FLOOR, and
            within NEAR_TOP of the query's best line, count: a search for a
            picture ("red car") shouldn't drag in whatever was said that's
            least far from it.

They're fused by reciprocal rank fusion, as DAMMIT does: score = Σ 1/(K +
rank). The scales differ (cosines of two models, bm25), so ranks, not
scores. A clip found both by its words and their meaning outranks one found
by either alone. A hit found in speech carries the line, and its time.
"""

from __future__ import annotations

import re
import threading
from collections.abc import Callable
from dataclasses import dataclass

import numpy as np

from wtf_ai.index import Index, LineVecs
from wtf_ai.search import Hit, scores, under
from wtf_ai.sentences import DIMS, MODEL, Sentences

K = 60
# bge-m3's cosines are bunched: on made-up interview lines, the ones a query
# wanted scored 0.47-0.64, the others up to 0.59, and a query for a picture
# ("red car") at most 0.43. So a floor, and a band below the best line.
FLOOR = 0.45
NEAR_TOP = 0.1
# Lines fetched per item wanted: an item's lines crowd the top of a ranking.
PER_ITEM = 20

_WORD = re.compile(r"\w+", re.UNICODE)
# Said in every other sentence: as search words they match everything. (A
# query of nothing else keeps them.)
STOPWORDS = frozenset(
    "a an and are as at be been but by did do does for from had has have he her "
    "him his how i if in into is it its me my no not of off on or our over she so "
    "than that the their them then there they this to up us was we were what when "
    "where which who why will with you your".split()
)


def fts_terms(text: str) -> list[str]:
    """Words for FTS5, quoted (so none is read as an operator): stopwords
    dropped, plurals trimmed ("takes" finds "take"), each a prefix but the
    shortest ("ok*" would match "okay", "oktoberfest"...)."""
    words = _WORD.findall(text or "")
    words = [w for w in words if w.lower() not in STOPWORDS] or words
    out = []
    for w in words:
        if len(w) > 4 and w.endswith("s") and not w.endswith("ss"):
            w = w[:-1]
        out.append(f'"{w}"*' if len(w) >= 3 else f'"{w}"')
    return out


@dataclass
class Ranked:
    """One ranking's item: best first, with the line that matched, if any."""

    item: int
    score: float
    line: int | None = None
    t: float | None = None


Allowed = Callable[[int], bool]


def best_per_item(rows: list[tuple[int, int, float]], ok: Allowed) -> list[Ranked]:
    """(line, item, score) best first → each allowed item's best line, in order."""
    seen: set[int] = set()
    out = []
    for line, item, s in rows:
        if item not in seen and ok(item):
            seen.add(item)
            out.append(Ranked(item, s, line))
    return out


def fuse(rankings: list[list[Ranked]], limit: int) -> list[tuple[int, float, Ranked]]:
    """Reciprocal rank fusion: (item, score, the ranking entry it rose
    highest in), best first. On a tie the earlier ranking's entry stays
    (words before meaning: the exact line), unless it has no line."""
    total: dict[int, float] = {}
    best: dict[int, tuple[int, Ranked]] = {}
    for ranking in rankings:
        for rank, r in enumerate(ranking):
            total[r.item] = total.get(r.item, 0.0) + 1.0 / (K + rank + 1)
            b = best.get(r.item)
            if b is None or rank < b[0] or (rank == b[0] and b[1].line is None and r.line):
                best[r.item] = (rank, r)
    order = sorted(total, key=lambda i: -total[i])[:limit]
    return [(i, total[i], best[i][1]) for i in order]


class Said:
    """Transcript search over one index; bge-m3 vectors kept up to date."""

    def __init__(self, index: Index, sentences: Sentences | None):
        self.index = index
        self.sentences = sentences
        self._vecs: LineVecs | None = None
        self._version = -1
        self._lock = threading.Lock()

    def can_mean(self) -> bool:
        return self.sentences is not None and self.sentences.present()

    def catch_up(self) -> int:
        """Embed every line that has no vector yet (just transcribed, or from
        before bge-m3 was here); how many."""
        if not self.can_mean():
            return 0
        todo = self.index.unembedded(MODEL)
        if todo:
            vecs = self.sentences.embed([text for _, text in todo])
            self.index.put_line_vecs(MODEL, [line for line, _ in todo], vecs)
        return len(todo)

    def _current(self) -> LineVecs:
        with self._lock:
            if self._vecs is None or self._version != self.index.version:
                self._version = self.index.version
                self._vecs = self.index.line_vecs(MODEL, DIMS)
            return self._vecs

    def words(self, q: str, limit: int, ok: Allowed) -> list[Ranked]:
        terms = fts_terms(q)
        if not terms:
            return []
        out = best_per_item(self.index.words(" ".join(terms), limit * PER_ITEM), ok)
        if len(out) < min(limit, 20) and len(terms) > 1:
            have = {r.item for r in out}
            for r in best_per_item(self.index.words(" OR ".join(terms), limit * PER_ITEM), ok):
                if r.item not in have:
                    out.append(r)
        return out[:limit]

    def meaning(self, q: str, limit: int, ok: Allowed) -> list[Ranked]:
        if not self.can_mean():
            return []
        self.catch_up()
        v = self._current()
        if len(v.vecs) == 0:
            return []
        s = scores(v.vecs, self.sentences.embed([q]))
        keep = np.flatnonzero(s >= max(FLOOR, float(s.max()) - NEAR_TOP))
        keep = keep[np.argsort(-s[keep], kind="stable")]
        rows = [(int(v.lines[i]), int(v.items[i]), float(s[i])) for i in keep]
        return best_per_item(rows, ok)[:limit]


def hits(
    index: Index, info: dict[int, tuple[str, str]], fused: list[tuple[int, float, Ranked]]
) -> list[Hit]:
    """Fused items as hits (`info`: id → path, kind), with the line's text
    and speaker on those found in speech."""
    lines = index.lines_by_id([r.line for _, _, r in fused if r.line is not None])
    out = []
    for item, score, r in fused:
        if item not in info:
            continue
        path, kind = info[item]
        line = lines.get(r.line) if r.line is not None else None
        out.append(Hit(path, kind, score, line["start"] if line else r.t, line))
    return out


def allowed(
    info: dict[int, tuple[str, str]], paths: list[str] | None, kinds: list[str] | None
) -> Allowed:
    """Items under `paths` and of `kinds`, where given."""

    def ok(item: int) -> bool:
        pk = info.get(item)
        if pk is None:
            return False
        return (not kinds or pk[1] in kinds) and (not paths or under(pk[0], paths))

    return ok
