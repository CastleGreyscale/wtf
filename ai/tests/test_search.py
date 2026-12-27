"""The index, the searcher and their endpoints, with a stand-in embedder:
each "picture" is a JPEG of one flat colour, its vector that colour."""

import base64
import io

import numpy as np
import pytest
from fastapi.testclient import TestClient
from PIL import Image

from wtf_ai.embed import DIMS, captions
from wtf_ai.index import Index
from wtf_ai.search import Hit, Searcher, cut, under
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
    hits = client.post("/search", json={"q": "blue", "closest": True}).json()["hits"]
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
    r = client.post("/similar", json={"path": "/a.mov"}).json()
    assert [h["path"] for h in r["hits"]] == ["/b.mov"]
    assert r["more"] and r["searched"] == 2
    r = client.post("/similar", json={"path": "/a.mov", "closest": True}).json()
    assert [h["path"] for h in r["hits"]] == ["/b.mov", "/c.mov"] and not r["more"]
    r = client.post("/similar", json={"path": "/nope.mov"})
    assert r.status_code == 404 and "isn't indexed" in r.json()["detail"]


def test_forget_and_bad_frames(client):
    put(client, "/a.mov", "red")
    assert client.post("/items/forget", json={"paths": ["/a.mov"]}).json() == {"forgotten": 1}
    assert client.post("/search", json={"q": "red"}).json() == {
        "hits": [], "more": False, "searched": 0
    }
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


def test_weak_matches_are_left_out_until_asked_for(client):
    put(client, "/a.mov", "blue")
    put(client, "/b.mov", "green")
    r = client.post("/search", json={"q": "blue"}).json()
    assert [h["path"] for h in r["hits"]] == ["/a.mov"]
    assert r["more"] and r["searched"] == 2
    r = client.post("/search", json={"q": "blue", "closest": True}).json()
    assert [h["path"] for h in r["hits"]] == ["/a.mov", "/b.mov"]
    assert not r["more"]


def test_nothing_past_the_floor_is_no_match(client, monkeypatch):
    monkeypatch.setattr("wtf_ai.search.FLOOR", 0.9)
    put(client, "/b.mov", "green")
    r = client.post("/search", json={"q": "blue"}).json()
    assert r == {"hits": [], "more": True, "searched": 1}
    r = client.post("/search", json={"q": "blue", "closest": True}).json()
    assert [h["path"] for h in r["hits"]] == ["/b.mov"]


def test_the_band_is_below_the_best_in_scope(client):
    put(client, "/here/b.mov", "green")
    put(client, "/there/a.mov", "blue")
    r = client.post("/search", json={"q": "blue", "under": ["/here"]}).json()
    # Weaker than the one over there, but the best here, and past the floor.
    assert [h["path"] for h in r["hits"]] == ["/here/b.mov"]
    assert not r["more"] and r["searched"] == 1


def test_cut():
    def of(*scores):
        return [Hit(str(s), "image", s, None) for s in scores]

    assert [len(x) for x in cut(of(0.07, 0.05))] == [0, 2]
    assert [len(x) for x in cut(of(0.12, 0.08, 0.07))] == [2, 1]
    assert [len(x) for x in cut(of(0.2, 0.15, 0.13))] == [2, 1]
    assert cut([]) == ([], [])
    # Like a picture: no band, so a copy doesn't hide the other takes.
    assert [len(x) for x in cut(of(1.0, 0.75, 0.69), alike=True)] == [2, 1]


def test_queries_are_lowercase_to_siglip():
    assert captions("Red Car") == ["red car", "this is a photo of red car."]


def test_quotes_are_not_for_the_picture_model(client):
    put(client, "/a.mov", "blue")
    for q in ('"blue"', "“blue”", 'blue"'):
        assert client.post("/search", json={"q": q}).json()["hits"], q
    # Nothing but punctuation finds nothing.
    assert client.post("/search", json={"q": '""'}).json()["hits"] == []


def test_movies_indexed_as_a_sequence_are_dropped(tmp_path):
    ix = Index(tmp_path)
    for path, kind in [("/a##.MOV", "sequence"), ("/a01.mov", "video"), ("/a####.exr", "sequence")]:
        ix.put(path, kind, "1", "m", [None], np.stack([vec((1, 0, 0))]))
    ix.close()
    ix = Index(tmp_path)
    assert sorted(p for p, _ in ix.items().values()) == ["/a####.exr", "/a01.mov"]
    assert ix.stats()["frames"] == {"m": 2}
