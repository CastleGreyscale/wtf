"""Searching the index's frames: exact, by matrix multiply.

An item scores its best frame; a hit says that frame's time, so WTF can open a
video where it matched. No ANN index: 100k frames is one 460 MB pass in fp32
chunks, a few tens of milliseconds.
"""

from __future__ import annotations

import re
import threading
from collections.abc import Callable
from dataclasses import dataclass

import numpy as np

from wtf_ai.index import Frames, Index

CHUNK = 65536
# What counts as a match for words. SigLIP 2's cosines are low and bunched: on
# 322 real items, things that weren't there ("cat", "pizza", "fire truck")
# peaked at 0.05-0.072, and things that were ("fire", "face", "computer
# screen") at 0.11-0.20. So a floor, and a band below the best match. A long
# query can fall short ("night exterior wet street": 0.075), hence WTF's "Show
# closest anyway".
FLOOR = 0.075
NEAR_TOP = 0.06
# Picture against picture is another scale. On 374 real items, takes and
# versions of a shot, and pictures of the same thing, scored 0.73 and up; the
# unrelated, 0.69 and down. No band: a copy (1.0) would hide the lookalikes.
ALIKE = 0.72
# Near-copies: a preview of a picture, a movie's web version, a picture tried
# again with hardly a change. They're shown as one. By eye, on 617 real
# pictures: from 0.99 up it's the same picture; below, it's more and more
# the same thing in another pose or from another side, which must stay apart.
COPIES = 0.99


@dataclass
class Hit:
    path: str
    kind: str
    score: float
    t: float | None
    # Found in what's said: the line (start, end, text, speaker).
    line: dict | None = None
    # Near-copies share one: the place of the first of them (`stacked`).
    stack: int | None = None

    def to_dict(self) -> dict:
        d = {"path": self.path, "kind": self.kind, "score": round(self.score, 4), "t": self.t}
        if self.stack is not None:
            d["stack"] = self.stack
        if self.line is not None:
            d["line"] = self.line
        return d


def under(path: str, prefixes: list[str]) -> bool:
    """Is `path` one of `prefixes`, or inside one (a folder)?"""
    return root_of(path, prefixes) is not None


def root_of(path: str, prefixes: list[str]) -> str | None:
    """The deepest of `prefixes` that `path` is, or is inside."""
    at = [p for p in (p.rstrip("/") for p in prefixes) if path == p or path.startswith(p + "/")]
    return max(at, key=len, default=None)


class Excluder:
    """`[ai] exclude`, as WTF's ai/exclude.rs makes it: `names`, a regex for
    the path below the folder searched, and `places`, one for whole paths.
    The folder searched is never excluded itself."""

    def __init__(self, names: str | None = None, places: str | None = None):
        self.names = re.compile(names) if names else None
        self.places = re.compile(places) if places else None

    def skips(self, path: str, prefixes: list[str]) -> bool:
        if not self.names and not self.places:
            return False
        root = root_of(path, prefixes) or ""
        if self.names and self.names.search(path[len(root):]):
            return True
        return bool(
            self.places and self.places.search(path) and not self.places.search(root + "/")
        )


def scores(vecs: np.ndarray, query: np.ndarray) -> np.ndarray:
    """Each row of `vecs` against `query` (k, dims): its best match."""
    q = np.atleast_2d(query).astype(np.float32).T
    out = np.empty(len(vecs), dtype=np.float32)
    for i in range(0, len(vecs), CHUNK):
        out[i : i + CHUNK] = (vecs[i : i + CHUNK].astype(np.float32) @ q).max(axis=1)
    return out


def cut(hits: list[Hit], alike: bool = False) -> tuple[list[Hit], list[Hit]]:
    """`hits`, best first: the matches, and those too weak to be. For words,
    or `alike`: for a picture."""
    if not hits:
        return [], []
    least = ALIKE if alike else max(FLOOR, hits[0].score - NEAR_TOP)
    n = sum(h.score >= least for h in hits)
    return hits[:n], hits[n:]


def stacked(hits: list[Hit], vecs: Callable[[str], np.ndarray | None]) -> list[Hit]:
    """`hits`, best first, each followed by its near-copies, which share its
    `stack`. Pictures by how alike they look (`vecs`: a path's frames); what
    was found in speech by the line being the same one: two answers in an
    interview look alike, but aren't."""
    stacks: list[list[Hit]] = []
    lines: dict[str, list[tuple[float, int]]] = {}
    seen = np.empty((0, 0), dtype=np.float32)  # each picture stack's first frames
    owner: list[int] = []
    n = 0
    for h in hits:
        at = None
        mine = None
        if h.line is not None:
            text = h.line["text"].strip().lower()
            near = lines.setdefault(text, [])
            at = next((i for t, i in near if abs(t - h.line["start"]) <= 1.0), None)
            if at is None:
                near.append((h.line["start"], len(stacks)))
        else:
            mine = vecs(h.path)
            if mine is not None and n:
                s = seen[:n] @ mine.astype(np.float32).T
                best = int(s.max(axis=1).argmax())
                at = owner[best] if s[best].max() >= COPIES else None
        if at is not None:
            stacks[at].append(h)
            continue
        if mine is not None:
            k = len(mine)
            if n + k > len(seen):
                grown = np.empty((max(256, 2 * (n + k)), mine.shape[1]), dtype=np.float32)
                if n:
                    grown[:n] = seen[:n]
                seen = grown
            seen[n : n + k] = mine
            owner += [len(stacks)] * k
            n += k
        stacks.append([h])
    out: list[Hit] = []
    for s in stacks:
        first = len(out)
        for h in s:
            if len(s) > 1:
                h.stack = first
            out.append(h)
    return out


class Searcher:
    """One model's frames, loaded once and reloaded when the index changes."""

    def __init__(self, index: Index, model: str, dims: int):
        self.index, self.model, self.dims = index, model, dims
        self._frames: Frames | None = None
        self._rows: dict[str, np.ndarray] = {}
        self._version = -1
        self._lock = threading.Lock()

    def _current(self) -> Frames:
        with self._lock:
            if self._frames is None or self._version != self.index.version:
                self._version = self.index.version
                f = self._frames = self.index.frames(self.model, self.dims)
                order = np.argsort(f.items, kind="stable")
                ids, starts = np.unique(f.items[order], return_index=True)
                self._rows = {
                    f.paths[int(i)]: rows
                    for i, rows in zip(ids, np.split(order, starts[1:]), strict=True)
                } if len(ids) else {}
            return self._frames

    def vecs(self, path: str) -> np.ndarray | None:
        """`path`'s frames."""
        f = self._current()
        rows = self._rows.get(path)
        return None if rows is None else f.vecs[rows]

    def empty(self) -> bool:
        return len(self._current().vecs) == 0

    def items(self) -> set[int]:
        """The items with frames."""
        return set(np.unique(self._current().items).tolist())

    def search(
        self,
        query: np.ndarray,
        limit: int | None = 100,
        paths: list[str] | None = None,
        kinds: list[str] | None = None,
        exclude: str | None = None,
    ) -> list[Hit]:
        """The `limit` items (None: all) best matching `query`, best first: only those
        under `paths` and of `kinds`, when given, and never `exclude`."""
        f = self._current()
        if len(f.vecs) == 0:
            return []
        s = scores(f.vecs, query)
        order = np.argsort(-s, kind="stable")
        # Each item's first row in score order is its best frame.
        _, first = np.unique(f.items[order], return_index=True)
        hits = []
        for row in order[np.sort(first)]:
            item = int(f.items[row])
            path, kind = f.paths[item], f.kinds[item]
            if path == exclude or (kinds and kind not in kinds):
                continue
            if paths and not under(path, paths):
                continue
            t = float(f.times[row])
            hits.append(Hit(path, kind, float(s[row]), None if np.isnan(t) else t))
            if limit is not None and len(hits) >= limit:
                break
        return hits
