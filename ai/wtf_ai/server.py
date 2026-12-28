"""The HTTP API WTF talks to.

    GET  /health        who's here: version, API version, GPU, models (and which
                        are loaded), index folder
    POST /unload        free the GPU: every model let go of, once work in progress
                        ends; loaded again when next needed. FUK asks this too,
                        before it runs a job (cuss's docs/postprocess-api.md)
    POST /items/check   which of these (path, key) still need looking at
    POST /items/frames  an item's frames (JPEGs, base64): embedded and stored
    POST /items/forget  drop items from the index
    POST /items/settle  folders as they are now: what else was in them goes
    POST /search        items matching words, best first: in their pictures, in
                        what's said (exact words and meaning), fused by rank;
                        with the time matched, and the line for speech.
                        Near-copies follow the best of them ("stack"). How
                        many matched ("total"), how many `exclude` left out
                        ("excluded"), whether weaker matches were ("more";
                        "closest" asks for them), and how many items were
                        looked at ("looked") and listened to ("heard")
    POST /similar       items looking like one already indexed, answered the same way
    GET  /index/stats   how much is indexed
    POST /transcripts/check  which of these still need transcribing
    POST /transcribe    a WAV (the body; path, key, kind, language, speakers
                        in the query): transcribed and stored
    GET  /transcript    an item's lines and speakers
    POST /transcript/render  an item's transcript as SRT, WebVTT or text
    POST /speakers      name one of an item's speakers

Paths are WTF's canonical paths (a server path where it knows one), so the
index means the same on every machine that shares it. Every answer is JSON. It
listens on localhost; a shared server later is the same API on another host.
"""

from __future__ import annotations

import base64
import functools
import re
import threading
import time
from collections.abc import Callable
from pathlib import Path

from fastapi import FastAPI, HTTPException, Query, Request
from fastapi.concurrency import run_in_threadpool
from fastapi.responses import JSONResponse
from pydantic import BaseModel, Field

from wtf_ai import API, __version__
from wtf_ai import embed as siglip
from wtf_ai.gate import Gate
from wtf_ai.index import Index
from wtf_ai.models import MODELS
from wtf_ai.said import Ranked, Said, allowed, fuse, plain
from wtf_ai.said import hits as said_hits
from wtf_ai.search import NEAR_TOP, Excluder, Hit, Searcher, cut, stacked
from wtf_ai.sentences import Sentences
from wtf_ai.transcribe import Line, Transcriber, free_gpu, names, read_wav, render

WHISPER = "whisper-large-v3-turbo"
# A two-hour interview as 16 kHz 16-bit mono is 230 MB.
MOST_WAV = 1 << 30


class Item(BaseModel):
    path: str
    # Changes when the item does (WTF sends size and mtime).
    key: str


class Check(BaseModel):
    items: list[Item]


class Frame(BaseModel):
    # Seconds into it; None for a still.
    t: float | None = None
    jpeg: str  # base64


class Frames(BaseModel):
    path: str
    key: str
    kind: str
    frames: list[Frame] = Field(min_length=1)


class Unload(BaseModel):
    # Seconds to wait for work in progress.
    wait: float = Field(5.0, ge=0, le=60)


class Forget(BaseModel):
    paths: list[str]


class Exclude(BaseModel):
    """`[ai] exclude` as regexes (see search.Excluder)."""

    names: str | None = None
    places: str | None = None


class Settle(BaseModel):
    # Folders just read, and every item that's in them.
    folders: list[str]
    items: list[str]


class Search(BaseModel):
    q: str = Field(min_length=1)
    # Folders (or items) to search within; all of the index when empty.
    under: list[str] = []
    kinds: list[str] = []
    limit: int = Field(100, ge=1, le=5000)
    # What to look in: pictures ("seen"), what's said, or both.
    look: str = Field("all", pattern="^(all|seen|said)$")
    # Weak matches too, after the real ones.
    closest: bool = False
    exclude: Exclude = Exclude()
    # What `exclude` leaves out too.
    excluded: bool = False


class TranscriptCheck(BaseModel):
    items: list[Item]
    # Asked for: a transcript in another language, or without speakers, is
    # made again.
    language: str | None = None
    speakers: bool = True


class Render(BaseModel):
    path: str
    format: str = Field(pattern="^(srt|vtt|txt)$")
    speakers: bool = True


class Speaker(BaseModel):
    path: str
    label: str
    name: str


class Similar(BaseModel):
    path: str
    under: list[str] = []
    kinds: list[str] = []
    limit: int = Field(100, ge=1, le=5000)
    # Those not much like it too, after the ones that are.
    closest: bool = False
    exclude: Exclude = Exclude()
    excluded: bool = False


@functools.cache
def _gpu() -> dict | None:
    # nvidia-smi, not torch: /health has to answer in milliseconds while WTF
    # waits on it, and importing torch takes seconds.
    from cuss.doctor import gpu_info

    return gpu_info()


def create_app(
    index_dir: Path,
    embedder: siglip.Embedder | None = None,
    transcriber: Transcriber | None = None,
    sentences: Sentences | None = None,
) -> FastAPI:
    app = FastAPI(title="wtf-ai", version=__version__)

    # Say what went wrong (WTF shows `detail`), not "Internal Server Error".
    @app.exception_handler(Exception)
    async def failed(_request: Request, e: Exception) -> JSONResponse:
        if type(e).__name__ == "OutOfMemoryError":
            free_gpu()
            return JSONResponse(
                {"detail": "the GPU ran out of memory: is something else using it?"}, 503
            )
        return JSONResponse({"detail": f"{type(e).__name__}: {e}"}, 500)

    index = Index(index_dir)
    images = embedder or siglip.Embedder()
    speech = transcriber or Transcriber()
    searcher = Searcher(index, siglip.MODEL, siglip.DIMS)
    meanings = sentences or Sentences()
    said = Said(index, meanings)
    app.state.index = index

    def loaded() -> list[str]:
        return (
            ([siglip.MODEL] if images.loaded() else [])
            + speech.loaded()
            + (["bge-m3"] if meanings.loaded() else [])
        )

    def free() -> None:
        # Nothing loaded: don't import torch only to empty its cache.
        if loaded():
            for m in (images, speech, meanings):
                m.unload()
            free_gpu()

    gate = Gate(free)
    app.state.gate = gate

    @app.get("/health")
    def health() -> dict:
        gpu = _gpu()
        return {
            "app": "wtf-ai",
            "version": __version__,
            "api": API,
            "gpu": gpu["name"] if gpu else None,
            "index_dir": str(index_dir),
            "models": [m.status() for m in MODELS],
            "loaded": loaded(),
        }

    @app.post("/unload")
    def unload(body: Unload | None = None) -> dict:
        done = gate.unload((body or Unload()).wait)
        # Not done: something is still using them, and they go when it ends.
        return {"done": done, "loaded": loaded()}

    @app.post("/items/check")
    def check(body: Check) -> dict:
        return {"todo": index.todo([(i.path, i.key) for i in body.items], siglip.MODEL)}

    @app.post("/items/frames")
    def frames(body: Frames) -> dict:
        try:
            jpegs = [base64.b64decode(f.jpeg, validate=True) for f in body.frames]
        except ValueError as e:
            raise HTTPException(422, f"a frame isn't base64: {e}") from e
        try:
            with gate.use():
                vecs = images.images(jpegs)
        except OSError as e:  # Pillow: not a picture
            raise HTTPException(422, f"a frame of {body.path} isn't a picture: {e}") from e
        index.put(body.path, body.kind, body.key, siglip.MODEL,
                  [f.t for f in body.frames], vecs)
        return {"path": body.path, "frames": len(vecs)}

    @app.post("/items/forget")
    def forget(body: Forget) -> dict:
        return {"forgotten": index.forget(body.paths)}

    @app.post("/items/settle")
    def settle(body: Settle) -> dict:
        return {"forgotten": index.settle(body.folders, body.items)}

    @app.post("/search")
    def search(body: Search) -> dict:
        with gate.use():
            return find(body)

    def scope(body: Search | Similar):
        """Items by id, which of them to look in, and which `exclude` keeps
        out of that."""
        info = index.items()
        x = None if body.excluded else Excluder(body.exclude.names, body.exclude.places)
        ok, out = allowed(info, body.under, body.kinds, x)
        return info, {path: item for item, (path, _) in info.items()}, ok, out

    def find(body: Search) -> dict:
        info, ids, ok, kept_out = scope(body)
        see, hear = body.look != "said", body.look != "seen"
        # What there is to find it in: says "nothing indexed" from "no match".
        out = {
            "hits": [], "total": 0, "more": False, "excluded": 0,
            "looked": sum(map(ok, searcher.items())) if see else 0,
            "heard": sum(map(ok, index.said())) if hear else 0,
        }
        q = plain(body.q)
        if not re.search(r"\w", q) or not any(ok(i) or kept_out(i) for i in info):
            return out

        def ranked(hits: list[Hit]) -> list[Ranked]:
            return [Ranked(ids[h.path], h.score, None, h.t) for h in hits]

        # Every match counts, so nothing is cut before they're fused.
        every = len(info)
        seen: list[Hit] = []
        if see and not searcher.empty():
            seen = [h for h in searcher.search(images.text(q), None) if h.path in ids]
        strong, weak = cut([h for h in seen if ok(ids[h.path])])
        words, loose, meaning, left = [], [], [], set()
        if hear:
            words, loose = said.words(body.q, every, ok)
            meaning, left = said.meaning(body.q, every, ok)
        found = fuse([ranked(strong), words, meaning], every)
        # What's kept out, by the same measure (its meaning aside).
        others = [h for h in seen if kept_out(ids[h.path])]
        least = strong[0].score - NEAR_TOP if strong else 0.0
        hidden = {ids[h.path] for h in cut(others)[0] if h.score >= least}
        if hear:
            hidden |= {r.item for r in said.words(body.q, every, kept_out)[0]}
        left |= {r.item for r in ranked(weak)} | {r.item for r in loose}
        left -= {item for item, _, _ in found}
        shown = stacked(said_hits(index, info, found[: body.limit]), searcher.vecs)
        if body.closest and left:
            # The matches as they were, then the rest, nearest first.
            near = said.meaning(body.q, every, ok, closest=True)[0] if hear else []
            rest = [[r for r in rs if r.item in left] for rs in (ranked(weak), loose, near)]
            also = stacked(
                said_hits(index, info, fuse(rest, max(0, body.limit - len(shown)))), searcher.vecs
            )
            for h in also:
                h.stack = None if h.stack is None else h.stack + len(shown)
            shown += also
        out["more"] = bool(left) and not body.closest and len(shown) < body.limit
        out["total"], out["excluded"] = len(found), len(hidden)
        out["hits"] = [h.to_dict() for h in shown]
        return out

    @app.post("/similar")
    def similar(body: Similar) -> dict:
        vecs = index.item_vecs(body.path, siglip.MODEL)
        if vecs is None:
            raise HTTPException(404, f"{body.path} isn't indexed for search yet")
        _, ids, ok, kept_out = scope(body)
        near = [h for h in searcher.search(vecs, None, exclude=body.path) if h.path in ids]
        hits = [h for h in near if ok(ids[h.path])]
        strong, weak = cut(hits, alike=True)
        hidden, _ = cut([h for h in near if kept_out(ids[h.path])], alike=True)
        shown = stacked((hits if body.closest else strong)[: body.limit], searcher.vecs)
        return {
            "hits": [h.to_dict() for h in shown],
            "total": len(strong),
            "more": bool(weak) and not body.closest and len(shown) < body.limit,
            "excluded": len(hidden),
            "looked": len(hits),
            "heard": 0,
        }

    @app.get("/index/stats")
    def stats() -> dict:
        return index.stats()

    @app.post("/transcripts/check")
    def transcripts_check(body: TranscriptCheck) -> dict:
        can = speech.can_label()
        todo = index.transcript_todo(
            [(i.path, i.key) for i in body.items], body.language, body.speakers and can
        )
        return {"todo": todo, "can_label": can}

    @app.post("/transcribe")
    async def transcribe(
        request: Request,
        path: str = Query(min_length=1),
        key: str = Query(min_length=1),
        kind: str = "video",
        language: str | None = None,
        speakers: bool = True,
    ) -> dict:
        data = await request.body()
        if len(data) > MOST_WAV:
            raise HTTPException(413, "over 1 GB of sound: about four and a half hours")
        try:
            audio = read_wav(data)
        except ValueError as e:
            raise HTTPException(422, f"{path}: {e}") from e

        def work() -> dict:
            with gate.use():
                out = speech.run(audio, language or None, speakers)
                index.put_transcript(path, kind, key, WHISPER, out["language"],
                                     out["diarized"], out["lines"])
                # Its meaning now, so searching it is instant.
                said.catch_up()
                return out

        out = await run_in_threadpool(work)
        talkers = {ln.speaker for ln in out["lines"] if ln.speaker is not None}
        return {"path": path, "language": out["language"], "diarized": out["diarized"],
                "lines": len(out["lines"]), "speakers": len(talkers)}

    def lines_of(path: str) -> tuple[dict, list[Line], dict[str, str]]:
        t = index.transcript(path)
        if t is None:
            raise HTTPException(404, f"{path} has no transcript yet")
        lines = [Line(start, end, text, speaker) for start, end, text, speaker in t["lines"]]
        return t, lines, names(lines, t["given"])

    @app.get("/transcript")
    def transcript(path: str) -> dict:
        t, lines, who = lines_of(path)
        return {
            "language": t["language"],
            "diarized": t["diarized"],
            "lines": [ln.to_dict() for ln in lines],
            "speakers": [{"label": k, "name": v} for k, v in who.items()],
        }

    @app.post("/transcript/render")
    def transcript_render(body: Render) -> dict:
        t, lines, who = lines_of(body.path)
        marked = who if body.speakers and t["diarized"] else None
        return {"text": render(lines, body.format, marked)}

    @app.post("/speakers")
    def speakers(body: Speaker) -> dict:
        if not index.name_speaker(body.path, body.label, body.name):
            raise HTTPException(404, f"{body.path} isn't indexed")
        return {"ok": True}

    return app


def watch_parent(
    pid: int,
    stop: Callable[[], None],
    alive: Callable[[int], bool] | None = None,
    every: float = 2.0,
) -> threading.Thread:
    """Call `stop` once process `pid` (WTF, which started us) is gone, so a
    crashed WTF never leaves a backend holding the GPU."""
    if alive is None:
        import psutil

        alive = psutil.pid_exists

    def run() -> None:
        while alive(pid):
            time.sleep(every)
        stop()

    t = threading.Thread(target=run, name="wtf-ai-parent", daemon=True)
    t.start()
    return t


def serve(host: str, port: int, index_dir: Path, parent_pid: int | None = None) -> None:
    import uvicorn

    server = uvicorn.Server(uvicorn.Config(create_app(index_dir), host=host, port=port,
                                           log_level="warning"))
    if parent_pid:

        def stop() -> None:
            server.should_exit = True

        watch_parent(parent_pid, stop)
    server.run()
