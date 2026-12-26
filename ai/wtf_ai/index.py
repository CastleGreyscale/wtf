"""The index: what's been looked at, and its vectors, in one SQLite file.

    items   one row per item: its canonical path (a server path where WTF
            knows one, so the index can be shared later), kind, and content
            key (size and mtime, as WTF says them). A changed key means the
            item is looked at again.
    frames  an item's vectors, one per frame looked at, with the time into
            it (seconds; None for a still), per model, as fp16 blobs.
    transcripts  an item's transcript: its own content key (the item's may
            move on with its frames), language, whether speakers were told
            apart.
    lines   the transcript's lines: start, end, speaker, text.
    speakers  names given to an item's speakers in WTF.

Vectors live in SQLite rather than shard files: replacing an item is one
delete and one insert, nothing is left orphaned, and the index is a single
folder to move. At 1152 dims a frame is 2.3 KB, so 600k frames is 1.4 GB.
"""

from __future__ import annotations

import sqlite3
import threading
import time
from dataclasses import dataclass
from pathlib import Path

import numpy as np

SCHEMA = 1

_SQL = """
CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS items (
    id INTEGER PRIMARY KEY,
    path TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL,
    key TEXT NOT NULL,
    indexed REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS frames (
    id INTEGER PRIMARY KEY,
    item INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    model TEXT NOT NULL,
    t REAL,
    vec BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS frames_item ON frames(item, model);
CREATE TABLE IF NOT EXISTS transcripts (
    item INTEGER PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    language TEXT NOT NULL,
    diarized INTEGER NOT NULL,
    model TEXT NOT NULL,
    made REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS lines (
    id INTEGER PRIMARY KEY,
    item INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    start REAL NOT NULL,
    end REAL NOT NULL,
    speaker TEXT,
    text TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS lines_item ON lines(item, start);
CREATE TABLE IF NOT EXISTS speakers (
    item INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    name TEXT NOT NULL,
    PRIMARY KEY (item, label)
);
"""


@dataclass
class Frames:
    """Every frame of one model, ready to search: row i is frame i."""

    items: np.ndarray  # item id per row (int64)
    times: np.ndarray  # time per row (float64, NaN for a still)
    vecs: np.ndarray  # (rows, dims) fp16, unit length
    paths: dict[int, str]  # item id → path
    kinds: dict[int, str]


class Index:
    def __init__(self, folder: Path):
        folder.mkdir(parents=True, exist_ok=True)
        self.folder = folder
        self._db = sqlite3.connect(folder / "index.sqlite", check_same_thread=False)
        self._db.execute("PRAGMA journal_mode=WAL")
        self._db.execute("PRAGMA foreign_keys=ON")
        self._db.executescript(_SQL)
        self._db.execute("INSERT OR IGNORE INTO meta VALUES ('schema', ?)", (str(SCHEMA),))
        self._db.commit()
        self._lock = threading.Lock()
        # Bumped on every change: searchers rebuild when it moves.
        self.version = 0

    def close(self) -> None:
        with self._lock:
            self._db.close()

    def todo(self, items: list[tuple[str, str]], model: str) -> list[str]:
        """Of `items` (path, key), those not looked at by `model` as they are now."""
        with self._lock:
            done = {
                (p, k)
                for p, k in self._db.execute(
                    "SELECT path, key FROM items WHERE EXISTS "
                    "(SELECT 1 FROM frames WHERE frames.item = items.id AND model = ?)",
                    (model,),
                )
            }
        return [p for p, k in items if (p, k) not in done]

    def put(self, path: str, kind: str, key: str, model: str,
            times: list[float | None], vecs: np.ndarray) -> None:
        """`path`'s frames for `model`, replacing what it had."""
        if len(times) != len(vecs):
            raise ValueError(f"{len(times)} times for {len(vecs)} vectors")
        vecs = np.ascontiguousarray(vecs, dtype=np.float16)
        with self._lock, self._db:
            self._db.execute(
                "INSERT INTO items (path, kind, key, indexed) VALUES (?, ?, ?, ?) "
                "ON CONFLICT(path) DO UPDATE SET kind = excluded.kind, key = excluded.key, "
                "indexed = excluded.indexed",
                (path, kind, key, time.time()),
            )
            (item,) = self._db.execute("SELECT id FROM items WHERE path = ?", (path,)).fetchone()
            self._db.execute("DELETE FROM frames WHERE item = ? AND model = ?", (item, model))
            self._db.executemany(
                "INSERT INTO frames (item, model, t, vec) VALUES (?, ?, ?, ?)",
                [(item, model, t, v.tobytes()) for t, v in zip(times, vecs, strict=True)],
            )
            self.version += 1

    def forget(self, paths: list[str]) -> int:
        with self._lock, self._db:
            n = self._db.executemany("DELETE FROM items WHERE path = ?", [(p,) for p in paths])
            self.version += 1
            return n.rowcount

    def frames(self, model: str, dims: int) -> Frames:
        with self._lock:
            rows = self._db.execute(
                "SELECT frames.item, frames.t, frames.vec FROM frames WHERE model = ? "
                "ORDER BY frames.id",
                (model,),
            ).fetchall()
            items = dict(
                (i, (p, k)) for i, p, k in self._db.execute("SELECT id, path, kind FROM items")
            )
        n = len(rows)
        vecs = np.frombuffer(b"".join(r[2] for r in rows), dtype=np.float16).reshape(n, dims)
        return Frames(
            items=np.fromiter((r[0] for r in rows), dtype=np.int64, count=n),
            times=np.fromiter((np.nan if r[1] is None else r[1] for r in rows), dtype=np.float64,
                              count=n),
            vecs=vecs,
            paths={i: pk[0] for i, pk in items.items()},
            kinds={i: pk[1] for i, pk in items.items()},
        )

    def item_vecs(self, path: str, model: str) -> np.ndarray | None:
        with self._lock:
            rows = self._db.execute(
                "SELECT frames.vec FROM frames JOIN items ON items.id = frames.item "
                "WHERE items.path = ? AND model = ? ORDER BY frames.id",
                (path, model),
            ).fetchall()
        if not rows:
            return None
        return np.stack([np.frombuffer(b, dtype=np.float16) for (b,) in rows])

    # ── Transcripts ──────────────────────────────────────────────────────

    def _item(self, path: str, kind: str, key: str) -> int:
        """`path`'s row, made if it has none (an existing one keeps its key:
        that's its frames')."""
        self._db.execute(
            "INSERT INTO items (path, kind, key, indexed) VALUES (?, ?, ?, ?) "
            "ON CONFLICT(path) DO NOTHING",
            (path, kind, key, time.time()),
        )
        (item,) = self._db.execute("SELECT id FROM items WHERE path = ?", (path,)).fetchone()
        return item

    def transcript_todo(
        self, items: list[tuple[str, str]], language: str | None, speakers: bool
    ) -> list[str]:
        """Of `items` (path, key), those with no transcript as they are now,
        or one in another language than asked, or without the speakers
        asked for."""
        with self._lock:
            have = {
                p: (k, lang, bool(d))
                for p, k, lang, d in self._db.execute(
                    "SELECT items.path, t.key, t.language, t.diarized "
                    "FROM transcripts t JOIN items ON items.id = t.item"
                )
            }
        todo = []
        for p, k in items:
            h = have.get(p)
            if (
                h is None
                or h[0] != k
                or (language and h[1] != language)
                or (speakers and not h[2])
            ):
                todo.append(p)
        return todo

    def put_transcript(
        self, path: str, kind: str, key: str, model: str, language: str, diarized: bool,
        lines: list,
    ) -> None:
        """`path`'s transcript, replacing what it had. Names given to its
        speakers stay (the same voice usually gets the same label again)."""
        with self._lock, self._db:
            item = self._item(path, kind, key)
            self._db.execute(
                "INSERT OR REPLACE INTO transcripts VALUES (?, ?, ?, ?, ?, ?)",
                (item, key, language, int(diarized), model, time.time()),
            )
            self._db.execute("DELETE FROM lines WHERE item = ?", (item,))
            self._db.executemany(
                "INSERT INTO lines (item, start, end, speaker, text) VALUES (?, ?, ?, ?, ?)",
                [(item, ln.start, ln.end, ln.speaker, ln.text) for ln in lines],
            )

    def transcript(self, path: str) -> dict | None:
        """`path`'s transcript: language, diarized, lines, and the names
        given to its speakers; None if it has none."""
        with self._lock:
            row = self._db.execute(
                "SELECT t.item, t.language, t.diarized FROM transcripts t "
                "JOIN items ON items.id = t.item WHERE items.path = ?",
                (path,),
            ).fetchone()
            if row is None:
                return None
            item, language, diarized = row
            lines = self._db.execute(
                "SELECT start, end, text, speaker FROM lines WHERE item = ? ORDER BY start, id",
                (item,),
            ).fetchall()
            given = dict(
                self._db.execute("SELECT label, name FROM speakers WHERE item = ?", (item,))
            )
        return {"language": language, "diarized": bool(diarized), "lines": lines, "given": given}

    def name_speaker(self, path: str, label: str, name: str) -> bool:
        """Call `path`'s speaker `label` `name` (empty: its default again)."""
        with self._lock, self._db:
            row = self._db.execute("SELECT id FROM items WHERE path = ?", (path,)).fetchone()
            if row is None:
                return False
            if name.strip():
                self._db.execute(
                    "INSERT OR REPLACE INTO speakers VALUES (?, ?, ?)",
                    (row[0], label, name.strip()),
                )
            else:
                self._db.execute(
                    "DELETE FROM speakers WHERE item = ? AND label = ?", (row[0], label)
                )
            return True

    def stats(self) -> dict:
        with self._lock:
            (items,) = self._db.execute("SELECT COUNT(*) FROM items").fetchone()
            by_model = dict(
                self._db.execute("SELECT model, COUNT(*) FROM frames GROUP BY model").fetchall()
            )
            (transcripts,) = self._db.execute("SELECT COUNT(*) FROM transcripts").fetchone()
        return {"items": items, "frames": by_model, "transcripts": transcripts}
