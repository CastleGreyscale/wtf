"""Searching what's said, and fusing it with the picture search.

Three rankings of items, each by its best match:

* pictures  SigLIP 2 frames (search.py).
* words     FTS5 over the transcripts' lines: every word, with its endings.
            Exact names and phrases. A line with only some of the words, or
            with one that merely starts as a short word does ("catch" for
            "cat"), is a weak match: left out, unless asked for.
* meaning   bge-m3 vectors of the lines (each with its neighbours): finds
            "money" in "we ran out of budget". Only lines past FLOOR, and
            within NEAR_TOP of the query's best line, count: a search for a
            picture ("red car") shouldn't drag in whatever was said that's
            least far from it.

They're fused by reciprocal rank fusion, as DAMMIT does: score = Σ 1/(K +
rank). The scales differ (cosines of two models, bm25), so ranks, not
scores. A clip found both by its words and their meaning outranks one found
by either alone. A hit found in speech carries the line, and its time.

Words in quotes are one thing: a phrase, said just so. Every phrase has to be
there, and a query with one isn't looked for by meaning.
"""

from __future__ import annotations

import re
import threading
from collections.abc import Callable
from dataclasses import dataclass

import numpy as np

from wtf_ai.index import Index, LineVecs
from wtf_ai.search import Excluder, Hit, scores, under
from wtf_ai.sentences import DIMS, MODEL, Sentences

K = 60
# bge-m3's cosines are bunched: on made-up interviews, lines a query wanted
# scored 0.46-0.7 (0.55 the median), and the best line for something nobody
# talked about 0.44 (the median; "night exterior" reached 0.54). So a floor,
# where most of the second go and few of the first, and a band below the best.
FLOOR = 0.5
NEAR_TOP = 0.1
# Lines fetched per item wanted: an item's lines crowd the top of a ranking.
PER_ITEM = 20

# From this many letters, a word finds those that start with it.
PREFIX = 5
ENDINGS = ("", "s", "es", "ed", "ing")

_WORD = re.compile(r"\w+", re.UNICODE)
# Said in every other sentence: as search words they match everything. (A
# query of nothing else keeps them.)
STOPWORDS = frozenset(
    "a an and are as at be been but by did do does for from had has have he her "
    "him his how i if in into is it its me my no not of off on or our over she so "
    "than that the their them then there they this to up us was we were what when "
    "where which who why will with you your".split()
)


def fts_terms(text: str, loose: bool = False) -> list[str]:
    """Words for FTS5, quoted (so none is read as an operator): stopwords
    dropped, plurals trimmed ("trucks" finds "truck"). A long word is a prefix;
    a short one takes only the usual endings ("cat*" would match "catch",
    "category"...), unless `loose`."""
    words = _WORD.findall(text or "")
    words = [w for w in words if w.lower() not in STOPWORDS] or words
    out = []
    for w in words:
        # "news" isn't the plural of "new".
        if len(w) > 3 and w.endswith("s") and not w.endswith("ss") and w.lower() != "news":
            w = w[:-1]
        if len(w) < 3:
            out.append(f'"{w}"')
        elif loose or len(w) >= PREFIX:
            out.append(f'"{w}"*')
        else:
            out.append("(" + " OR ".join(f'"{w}{e}"' for e in ENDINGS) + ")")
    return out


# A quote opens at a word's start, so inches (a 5" monitor) aren't quotes.
_PHRASE = re.compile(r'(?<!\w)"([^"]*)"')
_CURLY = str.maketrans("“”„‟", '""""')


def parse(q: str) -> tuple[list[str], str]:
    """A query's quoted phrases, and the rest. An unclosed quote is nothing."""
    q = q.translate(_CURLY)
    phrases = [p for p in _PHRASE.findall(q) if _WORD.search(p)]
    return phrases, _PHRASE.sub(" ", q)


def plain(q: str) -> str:
    """A query without its quotes, for the models, which read it whole."""
    return " ".join(q.translate(_CURLY).replace('"', " ").split())


def phrase_term(phrase: str) -> str:
    """`phrase` for FTS5: its words together, in order, whole; the last one
    singular or plural."""
    words = _WORD.findall(phrase)
    last = words[-1]
    if len(last) > 4 and last.endswith("s") and not last.endswith("ss"):
        last = last[:-1]
    ends = [last, last + "s"] if len(last) >= 3 else [last]
    return "(" + " OR ".join(f'"{" ".join([*words[:-1], e])}"' for e in ends) + ")"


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

    def words(self, q: str, limit: int, ok: Allowed) -> tuple[list[Ranked], list[Ranked]]:
        """Items by the words in their lines: the matches, and the weak ones."""
        phrases, rest = parse(q)
        must = [phrase_term(p) for p in phrases]
        terms = fts_terms(rest)
        have: set[int] = set()

        def find(*tries: list[str]) -> list[Ranked]:
            out: list[Ranked] = []
            for match in filter(None, tries):
                rows = self.index.words(" AND ".join(match), limit * PER_ITEM)
                out += [r for r in best_per_item(rows, ok) if r.item not in have]
                have.update(r.item for r in out)
            return out[:limit]

        def any_of(ts: list[str]) -> list[str]:
            return ["(" + " OR ".join(ts) + ")"] if ts else []

        if must:
            # The phrases always; the other words only help the ranking.
            return find(must + terms, must + any_of(terms), must), []
        return find(terms), find(any_of(terms), any_of(fts_terms(rest, loose=True)))

    def meaning(
        self, q: str, limit: int, ok: Allowed, closest: bool = False
    ) -> tuple[list[Ranked], set[int]]:
        """Items by their lines' meaning, and those left out as too weak.
        `closest`: none are, nor is a query with a phrase."""
        if not self.can_mean():
            return [], set()
        self.catch_up()
        v = self._current()
        if len(v.vecs) == 0:
            return [], set()
        if parse(q)[0] and not closest:
            return [], {i for i in np.unique(v.items).tolist() if ok(i)}
        s = scores(v.vecs, self.sentences.embed([plain(q)]))
        # The best line in scope, not one in a folder that isn't searched.
        here = np.isin(v.items, [i for i in np.unique(v.items).tolist() if ok(i)])
        if not here.any():
            return [], set()
        least = -np.inf if closest else max(FLOOR, float(s[here].max()) - NEAR_TOP)
        weak = {i for i in np.unique(v.items[s < least]).tolist() if ok(i)}
        keep = np.flatnonzero(s >= least)
        keep = keep[np.argsort(-s[keep], kind="stable")]
        rows = [(int(v.lines[i]), int(v.items[i]), float(s[i])) for i in keep]
        return best_per_item(rows, ok)[:limit], weak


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
    info: dict[int, tuple[str, str]],
    paths: list[str] | None,
    kinds: list[str] | None,
    exclude: Excluder | None = None,
) -> tuple[Allowed, Allowed]:
    """Items under `paths` and of `kinds`, where given: those `exclude` lets
    be, and those it doesn't."""
    ok: set[int] = set()
    out: set[int] = set()
    for item, (path, kind) in info.items():
        if (not kinds or kind in kinds) and (not paths or under(path, paths)):
            (out if exclude and exclude.skips(path, paths or []) else ok).add(item)
    return ok.__contains__, out.__contains__
