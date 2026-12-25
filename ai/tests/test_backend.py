"""The backend's plumbing: /health, the parent watch, the model table and CLI."""

from __future__ import annotations

import json
import threading

import pytest
from fastapi.testclient import TestClient

from wtf_ai import API, __version__, cli, models, settings
from wtf_ai.server import create_app, watch_parent


@pytest.fixture
def models_root(tmp_path, monkeypatch):
    root = tmp_path / "models"
    monkeypatch.setattr(settings, "models_root", lambda: root)
    return root


def test_health_says_who_and_what(tmp_path, models_root):
    (models_root / "openai/whisper-large-v3-turbo").mkdir(parents=True)
    (models_root / "openai/whisper-large-v3-turbo/model.safetensors").write_bytes(b"x")
    body = TestClient(create_app(tmp_path / "index")).get("/health").json()
    assert (body["app"], body["version"], body["api"]) == ("wtf-ai", __version__, API)
    assert body["index_dir"] == str(tmp_path / "index")
    present = {m["key"]: m["present"] for m in body["models"]}
    assert present == {"siglip2": False, "whisper": True, "bge-m3": False, "pyannote": False}
    assert {m["key"]: m["gated"] for m in body["models"]}["pyannote"] is True


def test_the_parent_going_stops_it():
    gone = threading.Event()
    alive = iter([True, True, False])
    t = watch_parent(1234, gone.set, alive=lambda pid: next(alive), every=0.01)
    t.join(2)
    assert gone.is_set()


def test_models_are_named_and_found(models_root):
    assert models.find("whisper").repo == "openai/whisper-large-v3-turbo"
    assert models.find("BAAI/bge-m3").key == "bge-m3"
    with pytest.raises(KeyError):
        models.find("gpt")
    m = models.find("siglip2")
    assert m.path() == models_root / "google/siglip2-so400m-patch16-384" and not m.present()
    # Every model's licence allows commercial use.
    assert {x.licence for x in models.MODELS} <= {"Apache-2.0", "MIT", "CC-BY-4.0"}


def test_models_list_as_json(models_root, capsys):
    assert cli.main(["models", "list", "--json"]) == 0
    out = json.loads(capsys.readouterr().out)
    assert out["models_root"] == str(models_root)
    assert [m["key"] for m in out["models"]] == ["siglip2", "whisper", "bge-m3", "pyannote"]


def test_index_dir_defaults_to_wtfs_data(tmp_path, monkeypatch):
    monkeypatch.setenv("WTF_DATA_DIR", str(tmp_path / "data"))
    assert settings.index_dir() == tmp_path / "data" / "index"
    assert settings.index_dir(tmp_path / "mine") == tmp_path / "mine"


def test_doctor_reports_as_json(tmp_path, models_root, monkeypatch, capsys):
    monkeypatch.setattr(models, "has_token", lambda: False)
    cli.main(["doctor", "--json", "--index-dir", str(tmp_path / "index")])
    out = json.loads(capsys.readouterr().out)
    ids = {r["id"]: r["status"] for r in out["results"]}
    assert ids["models.whisper"] == "warn" and ids["hf.token"] == "warn"
    assert ids["index.dir"] == "pass"
