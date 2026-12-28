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
    lines_fts  the lines' words, for FTS5 (kept by triggers on lines).
    line_vecs  a line's meaning vector (bge-m3), per model; gone with it.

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
CREATE VIRTUAL TABLE IF NOT EXISTS lines_fts USING fts5(
    text, content='lines', content_rowid='id', tokenize='unicode61 remove_diacritics 2'
);
CREATE TRIGGER IF NOT EXISTS lines_fts_add AFTER INSERT ON lines BEGIN
    INSERT INTO lines_fts (rowid, text) VALUES (new.id, new.text);
END;
CREATE TRIGGER IF NOT EXISTS lines_fts_drop AFTER DELETE ON lines BEGIN
    INSERT INTO lines_fts (lines_fts, rowid, text) VALUES ('delete', old.id, old.text);
END;
CREATE TABLE IF NOT EXISTS line_vecs (
    line INTEGER NOT NULL REFERENCES lines(id) ON DELETE CASCADE,
    model TEXT NOT NULL,
    vec BLOB NOT NULL,
    PRIMARY KEY (line, model)
);
"""

# Each line's meaning is embedded with the lines either side of it: a line
# is at most 7 s, often half a sentence.
CONTEXT = 1


@dataclass
class LineVecs:
    """Every line with a vector for one model: row i is line i."""

    lines: np.ndarray  # line id per row (int64)
    items: np.ndarray  # its item (int64)
    vecs: np.ndarray  # (rows, dims) fp16, unit length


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
        # Lines written before lines_fts existed: put their words in once.
        if not self._db.execute("SELECT 1 FROM meta WHERE k = 'lines_fts'").fetchone():
            self._db.execute("INSERT INTO lines_fts (lines_fts) VALUES ('rebuild')")
            self._db.execute("INSERT INTO meta VALUES ('lines_fts', '1')")
        # Numbered movies (take01.mov, take02.mov) were once one "sequence".
        # Each is an item of its own now: these names lead nowhere.
        for ext in ("mov", "mp4", "mxf", "mkv", "avi", "webm", "m4v", "mts"):
            self._db.execute(
                "DELETE FROM items WHERE kind = 'sequence' AND path LIKE ?", (f"%.{ext}",)
            )
        # Every video had 12 looks at most; one over two minutes gets more now
        # (WTF's ai/search.rs `looks`). Its key forgotten, it's looked at again.
        if not self._db.execute("SELECT 1 FROM meta WHERE k = 'long_looks'").fetchone():
            self._db.execute(
                "UPDATE items SET key = '' WHERE kind = 'video' AND id IN "
                "(SELECT item FROM frames GROUP BY item, model "
                "HAVING COUNT(*) = 12 AND MAX(t) > 115)"
            )
            self._db.execute("INSERT INTO meta VALUES ('long_looks', '1')")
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

    def settle(self, folders: list[str], there: list[str]) -> int:
        """`folders` were just read, and hold `there`: forget what else the
        index has in them (deleted, renamed, or files that were taken for a
        sequence). What has a transcript stays: that took a while, and its
        speakers' names were typed. How many went."""
        dirs, keep = set(folders), set(there)
        with self._lock, self._db:
            gone = [
                (i,)
                for i, path in self._db.execute(
                    "SELECT id, path FROM items WHERE id NOT IN (SELECT item FROM transcripts)"
                )
                if path not in keep and path.rpartition("/")[0] in dirs
            ]
            self._db.executemany("DELETE FROM items WHERE id = ?", gone)
            if gone:
                self.version += 1
        return len(gone)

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
            self.version += 1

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

    # ── Searching what's said ────────────────────────────────────────────

    def items(self) -> dict[int, tuple[str, str]]:
        """Every item: id → (path, kind)."""
        with self._lock:
            return {i: (p, k) for i, p, k in self._db.execute("SELECT id, path, kind FROM items")}

    def said(self) -> set[int]:
        """The items with a transcript."""
        with self._lock:
            return {i for (i,) in self._db.execute("SELECT item FROM transcripts")}

    def words(self, match: str, limit: int) -> list[tuple[int, int, float]]:
        """Lines whose words match the FTS5 query `match`: (line, item,
        score), best first (bm25, negated: higher is better)."""
        with self._lock:
            rows = self._db.execute(
                "SELECT lines.id, lines.item, bm25(lines_fts) AS s FROM lines_fts "
                "JOIN lines ON lines.id = lines_fts.rowid WHERE lines_fts MATCH ? "
                "ORDER BY s LIMIT ?",
                (match, limit),
            ).fetchall()
        return [(line, item, -s) for line, item, s in rows]

    def unembedded(self, model: str) -> list[tuple[int, str]]:
        """Lines with no vector for `model`: (line, its text with the lines
        either side, CONTEXT of them, from the same item)."""
        with self._lock:
            rows = self._db.execute(
                "SELECT id, item, text, EXISTS (SELECT 1 FROM line_vecs v "
                "WHERE v.line = lines.id AND v.model = ?) FROM lines "
                "WHERE item IN (SELECT item FROM lines WHERE NOT EXISTS "
                "(SELECT 1 FROM line_vecs v WHERE v.line = lines.id AND v.model = ?)) "
                "ORDER BY item, start, id",
                (model, model),
            ).fetchall()
        out = []
        for i, (line, item, _text, done) in enumerate(rows):
            if done:
                continue
            near = [
                r[2]
                for r in rows[max(0, i - CONTEXT) : i + CONTEXT + 1]
                if r[1] == item
            ]
            out.append((line, " ".join(near)))
        return out

    def put_line_vecs(self, model: str, lines: list[int], vecs: np.ndarray) -> None:
        vecs = np.ascontiguousarray(vecs, dtype=np.float16)
        with self._lock, self._db:
            # A line re-transcribed away meanwhile is skipped (its id is gone).
            self._db.executemany(
                "INSERT OR REPLACE INTO line_vecs (line, model, vec) "
                "SELECT ?, ?, ? WHERE EXISTS (SELECT 1 FROM lines WHERE id = ?)",
                [(ln, model, v.tobytes(), ln) for ln, v in zip(lines, vecs, strict=True)],
            )
            self.version += 1

    def line_vecs(self, model: str, dims: int) -> LineVecs:
        with self._lock:
            rows = self._db.execute(
                "SELECT v.line, lines.item, v.vec FROM line_vecs v "
                "JOIN lines ON lines.id = v.line WHERE v.model = ? ORDER BY v.line",
                (model,),
            ).fetchall()
        n = len(rows)
        return LineVecs(
            lines=np.fromiter((r[0] for r in rows), dtype=np.int64, count=n),
            items=np.fromiter((r[1] for r in rows), dtype=np.int64, count=n),
            vecs=np.frombuffer(b"".join(r[2] for r in rows), dtype=np.float16).reshape(n, dims),
        )

    def lines_by_id(self, ids: list[int]) -> dict[int, dict]:
        """These lines: start, end, text, and the speaker's name (given in
        WTF, else "Speaker N" as the transcript numbers them)."""
        if not ids:
            return {}
        with self._lock:
            marks = ",".join("?" * len(ids))
            rows = self._db.execute(
                f"SELECT id, item, start, end, text, speaker FROM lines WHERE id IN ({marks})",
                ids,
            ).fetchall()
            items = sorted({r[1] for r in rows})
            marks = ",".join("?" * len(items))
            # Speakers in order of first speaking, as names() numbers them.
            order = self._db.execute(
                f"SELECT item, speaker FROM lines WHERE item IN ({marks}) "
                "AND speaker IS NOT NULL GROUP BY item, speaker ORDER BY item, MIN(start)",
                items,
            ).fetchall()
            given = {
                (i, label): name
                for i, label, name in self._db.execute(
                    f"SELECT item, label, name FROM speakers WHERE item IN ({marks})", items
                )
            }
        number: dict[tuple[int, str], str] = {}
        counts: dict[int, int] = {}
        for item, label in order:
            counts[item] = counts.get(item, 0) + 1
            number[(item, label)] = given.get((item, label), f"Speaker {counts[item]}")
        return {
            line: {
                "start": start,
                "end": end,
                "text": text,
                "speaker": number.get((item, who)) if who is not None else None,
            }
            for line, item, start, end, text, who in rows
        }

    def stats(self) -> dict:
        with self._lock:
            (items,) = self._db.execute("SELECT COUNT(*) FROM items").fetchone()
            by_model = dict(
                self._db.execute("SELECT model, COUNT(*) FROM frames GROUP BY model").fetchall()
            )
            (transcripts,) = self._db.execute("SELECT COUNT(*) FROM transcripts").fetchone()
            (lines,) = self._db.execute("SELECT COUNT(*) FROM lines").fetchone()
            by_line_model = dict(
                self._db.execute("SELECT model, COUNT(*) FROM line_vecs GROUP BY model").fetchall()
            )
        return {
            "items": items,
            "frames": by_model,
            "transcripts": transcripts,
            "lines": lines,
            "line_vecs": by_line_model,
        }
