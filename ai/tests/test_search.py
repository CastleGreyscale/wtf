"""The index, the searcher and their endpoints, with a stand-in embedder:
each "picture" is a JPEG of one flat colour, its vector that colour."""

import base64
import io

import numpy as np
import pytest
from fastapi.testclient import TestClient
from PIL import Image

from wtf_ai.embed import DIMS
from wtf_ai.index import Index
from wtf_ai.search import Searcher, under
from wtf_ai.server import create_app

COLOURS = {"red": (255, 0, 0), "green": (0, 255, 0), "blue": (0, 0, 255)}


def vec(rgb) -> np.ndarray:
    v = np.zeros(DIMS, dtype=np.float32)
    v[:3] = rgb
    v[3] = 1.0  # so black isn't zero
    return (v / np.linalg.norm(v)).astype(np.float16)


class Fake:
    def __init__(self):
        self.calls = 0

    def loaded(self):
        return self.calls > 0

    def images(self, jpegs):
        self.calls += 1
        out = []
        for b in jpegs:
            im = Image.open(io.BytesIO(b)).convert("RGB")
            out.append(vec(np.array(im).reshape(-1, 3).mean(axis=0) / 255))
        return np.stack(out)

    def text(self, q):
        return vec(np.array(COLOURS[q]) / 255)


def jpeg(colour) -> str:
    b = io.BytesIO()
    Image.new("RGB", (32, 32), COLOURS[colour]).save(b, "JPEG", quality=95)
    return base64.b64encode(b.getvalue()).decode()


@pytest.fixture
def client(tmp_path):
    return TestClient(create_app(tmp_path / "index", Fake()))


def put(c, path, *colours, kind="video", key="1"):
    frames = [{"t": float(i), "jpeg": jpeg(col)} for i, col in enumerate(colours)]
    r = c.post("/items/frames", json={"path": path, "key": key, "kind": kind, "frames": frames})
    assert r.status_code == 200, r.text
    return r.json()


def test_check_says_whats_left_and_notices_changes(client):
    assert client.post("/items/check", json={"items": [{"path": "/a", "key": "1"}]}).json() == {
        "todo": ["/a"]
    }
    put(client, "/a", "red")
    todo = client.post(
        "/items/check", json={"items": [{"path": "/a", "key": "1"}, {"path": "/b", "key": "1"}]}
    ).json()["todo"]
    assert todo == ["/b"]
    # A changed key (it was saved over) means look again.
    todo = client.post("/items/check", json={"items": [{"path": "/a", "key": "2"}]}).json()
    assert todo == {"todo": ["/a"]}


def test_search_scores_each_item_by_its_best_frame_and_says_when(client):
    put(client, "/shots/a.mov", "red", "red", "blue")
    put(client, "/shots/b.mov", "green", "green")
    put(client, "/stills/c.jpg", "blue", kind="image")
    hits = client.post("/search", json={"q": "blue"}).json()["hits"]
    assert {h["path"] for h in hits[:2]} == {"/stills/c.jpg", "/shots/a.mov"}
    a = next(h for h in hits if h["path"] == "/shots/a.mov")
    assert a["t"] == 2.0
    assert hits[-1]["path"] == "/shots/b.mov"
    # One hit per item, never one per frame.
    assert len(hits) == 3


def test_search_within_folders_and_kinds(client):
    put(client, "/shots/a.mov", "blue")
    put(client, "/shotsextra/b.mov", "blue")
    put(client, "/shots/c.jpg", "blue", kind="image")
    hits = client.post("/search", json={"q": "blue", "under": ["/shots/"]}).json()["hits"]
    assert sorted(h["path"] for h in hits) == ["/shots/a.mov", "/shots/c.jpg"]
    hits = client.post("/search", json={"q": "blue", "kinds": ["image"]}).json()["hits"]
    assert [h["path"] for h in hits] == ["/shots/c.jpg"]
    assert client.post("/search", json={"q": "blue", "limit": 1}).json()["hits"][0]


def test_reindexing_replaces_an_items_frames(client):
    put(client, "/a.mov", "red", "red")
    put(client, "/a.mov", "green", key="2")
    assert client.get("/index/stats").json() == {
        "items": 1, "frames": {"siglip2": 1}, "transcripts": 0, "lines": 0, "line_vecs": {}
    }
    hits = client.post("/search", json={"q": "green"}).json()["hits"]
    # Scores are fused ranks now (1 / (60 + 1) for a first place).
    assert hits[0]["path"] == "/a.mov" and hits[0]["score"] == round(1 / 61, 4)


def test_similar_finds_lookalikes_but_not_itself(client):
    put(client, "/a.mov", "red", "blue")
    put(client, "/b.mov", "red")
    put(client, "/c.mov", "green")
    hits = client.post("/similar", json={"path": "/a.mov"}).json()["hits"]
    assert [h["path"] for h in hits] == ["/b.mov", "/c.mov"]
    r = client.post("/similar", json={"path": "/nope.mov"})
    assert r.status_code == 404 and "isn't indexed" in r.json()["detail"]


def test_forget_and_bad_frames(client):
    put(client, "/a.mov", "red")
    assert client.post("/items/forget", json={"paths": ["/a.mov"]}).json() == {"forgotten": 1}
    assert client.post("/search", json={"q": "red"}).json() == {"hits": []}
    bad = {"path": "/x", "key": "1", "kind": "image", "frames": [{"jpeg": "not base64!"}]}
    assert client.post("/items/frames", json=bad).status_code == 422
    junk = base64.b64encode(b"not a picture").decode()
    bad["frames"] = [{"jpeg": junk}]
    assert client.post("/items/frames", json=bad).status_code == 422


def test_the_index_survives_a_restart(tmp_path):
    ix = Index(tmp_path)
    ix.put("/a", "image", "1", "m", [None], np.stack([vec((1, 0, 0))]))
    ix.close()
    ix = Index(tmp_path)
    assert ix.todo([("/a", "1")], "m") == []
    hits = Searcher(ix, "m", DIMS).search(vec((1, 0, 0)))
    assert hits[0].path == "/a" and hits[0].t is None


def test_under():
    assert under("/a/b/c.mov", ["/a/b"])
    assert under("/a/b/c.mov", ["/a/b/"])
    assert under("/a/b", ["/a/b"])
    assert not under("/a/bc/d.mov", ["/a/b"])
    assert under("//wopr/raid/x.exr", ["//wopr/raid"])
