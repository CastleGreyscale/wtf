"""The HTTP API WTF talks to.

    GET  /health        who's here: version, API version, GPU, models, index folder
    POST /items/check   which of these (path, key) still need looking at
    POST /items/frames  an item's frames (JPEGs, base64): embedded and stored
    POST /items/forget  drop items from the index
    POST /search        items matching words, best first, with the time matched
    POST /similar       items looking like one already indexed
    GET  /index/stats   how much is indexed

Paths are WTF's canonical paths (a server path where it knows one), so the
index means the same on every machine that shares it. Every answer is JSON. It
listens on localhost; a shared server later is the same API on another host.
"""

from __future__ import annotations

import base64
import functools
import threading
import time
from collections.abc import Callable
from pathlib import Path

from fastapi import FastAPI, HTTPException
from pydantic import BaseModel, Field

from wtf_ai import API, __version__
from wtf_ai import embed as siglip
from wtf_ai.index import Index
from wtf_ai.models import MODELS
from wtf_ai.search import Searcher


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


class Forget(BaseModel):
    paths: list[str]


class Search(BaseModel):
    q: str = Field(min_length=1)
    # Folders (or items) to search within; all of the index when empty.
    under: list[str] = []
    kinds: list[str] = []
    limit: int = Field(100, ge=1, le=2000)


class Similar(BaseModel):
    path: str
    under: list[str] = []
    kinds: list[str] = []
    limit: int = Field(100, ge=1, le=2000)


@functools.cache
def _gpu() -> dict | None:
    # nvidia-smi, not torch: /health has to answer in milliseconds while WTF
    # waits on it, and importing torch takes seconds.
    from cuss.doctor import gpu_info

    return gpu_info()


def create_app(index_dir: Path, embedder: siglip.Embedder | None = None) -> FastAPI:
    app = FastAPI(title="wtf-ai", version=__version__)
    index = Index(index_dir)
    images = embedder or siglip.Embedder()
    searcher = Searcher(index, siglip.MODEL, siglip.DIMS)
    app.state.index = index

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
            "loaded": [siglip.MODEL] if images.loaded() else [],
        }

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
            vecs = images.images(jpegs)
        except OSError as e:  # Pillow: not a picture
            raise HTTPException(422, f"a frame of {body.path} isn't a picture: {e}") from e
        index.put(body.path, body.kind, body.key, siglip.MODEL,
                  [f.t for f in body.frames], vecs)
        return {"path": body.path, "frames": len(vecs)}

    @app.post("/items/forget")
    def forget(body: Forget) -> dict:
        return {"forgotten": index.forget(body.paths)}

    @app.post("/search")
    def search(body: Search) -> dict:
        hits = searcher.search(images.text(body.q), body.limit, body.under, body.kinds)
        return {"hits": [h.to_dict() for h in hits]}

    @app.post("/similar")
    def similar(body: Similar) -> dict:
        vecs = index.item_vecs(body.path, siglip.MODEL)
        if vecs is None:
            raise HTTPException(404, f"{body.path} isn't indexed for search yet")
        hits = searcher.search(vecs, body.limit, body.under, body.kinds, exclude=body.path)
        return {"hits": [h.to_dict() for h in hits]}

    @app.get("/index/stats")
    def stats() -> dict:
        return index.stats()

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
