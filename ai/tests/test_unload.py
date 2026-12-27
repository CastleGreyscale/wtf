"""Freeing the GPU: /unload, at once when idle, else when the work ends."""

from __future__ import annotations

import base64
import threading
import time

import numpy as np
import pytest
from fastapi.testclient import TestClient

from wtf_ai import server
from wtf_ai.embed import DIMS
from wtf_ai.gate import Gate


class FakeImages:
    """SigLIP's shape; `hold` keeps a batch going until it's set."""

    def __init__(self):
        self.on = False
        self.started, self.hold = threading.Event(), threading.Event()
        self.hold.set()

    def loaded(self):
        return self.on

    def unload(self):
        self.on = False

    def images(self, jpegs):
        self.on = True
        self.started.set()
        assert self.hold.wait(10)
        return np.ones((len(jpegs), DIMS), np.float16)


@pytest.fixture
def frees(monkeypatch):
    calls = []
    monkeypatch.setattr(server, "free_gpu", lambda: calls.append(1))
    return calls


def put(client, path="/a.mov"):
    jpeg = base64.b64encode(b"x").decode()
    return client.post("/items/frames", json={
        "path": path, "key": "k", "kind": "video", "frames": [{"t": 0.0, "jpeg": jpeg}]})


def test_unload_frees_and_the_next_use_loads_again(tmp_path, frees):
    images = FakeImages()
    client = TestClient(server.create_app(tmp_path, embedder=images))
    # Nothing loaded: nothing to do, and torch isn't touched.
    assert client.post("/unload").json() == {"done": True, "loaded": []}
    assert not frees
    assert put(client).status_code == 200
    assert client.get("/health").json()["loaded"] == ["siglip2"]
    assert client.post("/unload", json={"wait": 1}).json() == {"done": True, "loaded": []}
    assert client.get("/health").json()["loaded"] == [] and len(frees) == 1
    assert put(client, "/b.mov").status_code == 200
    assert client.get("/health").json()["loaded"] == ["siglip2"]


def test_work_in_progress_ends_first(tmp_path, frees):
    images = FakeImages()
    images.hold.clear()
    client = TestClient(server.create_app(tmp_path, embedder=images))
    answers = []
    t = threading.Thread(target=lambda: answers.append(put(client).status_code))
    t.start()
    assert images.started.wait(5)
    assert client.post("/unload", json={"wait": 0.05}).json() == {
        "done": False, "loaded": ["siglip2"]}
    assert not frees
    images.hold.set()
    t.join(5)
    # The work was done, and its end freed the models without asking again.
    assert answers == [200] and not images.on and len(frees) == 1


def test_unload_waits_for_the_last_user():
    freed = []
    gate = Gate(lambda: freed.append(time.monotonic()))
    with gate.use():
        with gate.use():
            assert not gate.unload(0)
        assert not freed
    assert len(freed) == 1
    # Asked once, freed once.
    with gate.use():
        pass
    assert len(freed) == 1
