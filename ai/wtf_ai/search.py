"""Searching the index's frames: exact, by matrix multiply.

An item scores its best frame; a hit says that frame's time, so WTF can open a
video where it matched. No ANN index: 100k frames is one 460 MB pass in fp32
chunks, a few tens of milliseconds.
"""

from __future__ import annotations

import threading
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


@dataclass
class Hit:
    path: str
    kind: str
    score: float
    t: float | None
    # Found in what's said: the line (start, end, text, speaker).
    line: dict | None = None

    def to_dict(self) -> dict:
        d = {"path": self.path, "kind": self.kind, "score": round(self.score, 4), "t": self.t}
        if self.line is not None:
            d["line"] = self.line
        return d


def under(path: str, prefixes: list[str]) -> bool:
    """Is `path` one of `prefixes`, or inside one (a folder)?"""
    for p in prefixes:
        p = p.rstrip("/")
        if path == p or path.startswith(p + "/"):
            return True
    return False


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


class Searcher:
    """One model's frames, loaded once and reloaded when the index changes."""

    def __init__(self, index: Index, model: str, dims: int):
        self.index, self.model, self.dims = index, model, dims
        self._frames: Frames | None = None
        self._version = -1
        self._lock = threading.Lock()

    def _current(self) -> Frames:
        with self._lock:
            if self._frames is None or self._version != self.index.version:
                self._version = self.index.version
                self._frames = self.index.frames(self.model, self.dims)
            return self._frames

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
