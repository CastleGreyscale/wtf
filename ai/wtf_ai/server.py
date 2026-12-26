"""The HTTP API WTF talks to.

    GET /health   who's here: version, API version, GPU, models, index folder

Search, indexing and transcripts come next. Every answer is JSON. It listens on
localhost; a shared server later is the same API on another host.
"""

from __future__ import annotations

import functools
import threading
import time
from collections.abc import Callable
from pathlib import Path

from fastapi import FastAPI

from wtf_ai import API, __version__
from wtf_ai.models import MODELS


@functools.cache
def _gpu() -> dict | None:
    # nvidia-smi, not torch: /health has to answer in milliseconds while WTF
    # waits on it, and importing torch takes seconds.
    from cuss.doctor import gpu_info

    return gpu_info()


def create_app(index_dir: Path) -> FastAPI:
    app = FastAPI(title="wtf-ai", version=__version__)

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
        }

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
