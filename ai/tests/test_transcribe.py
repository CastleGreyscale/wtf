"""Transcripts: lines from words, speakers, subtitle files, and the
endpoints, with a stand-in transcriber."""

import io
import wave

import numpy as np
import pytest
from fastapi.testclient import TestClient

from wtf_ai.transcribe import (
    Line,
    Word,
    assign,
    clock,
    lines,
    names,
    read_wav,
    render,
    rows,
    words_from,
)


def wav(seconds=2.0, rate=16000, channels=1) -> bytes:
    b = io.BytesIO()
    with wave.open(b, "wb") as w:
        w.setnchannels(channels)
        w.setsampwidth(2)
        w.setframerate(rate)
        w.writeframes(np.zeros(int(seconds * rate) * channels, dtype=np.int16).tobytes())
    return b.getvalue()


def test_reading_wavs():
    assert len(read_wav(wav(1.5))) == 24000
    with pytest.raises(ValueError, match="want 16 kHz mono"):
        read_wav(wav(rate=44100))
    with pytest.raises(ValueError, match="not a WAV"):
        read_wav(b"nope")


def test_words_fill_missing_times():
    w = words_from(
        [
            {"text": " Hi", "timestamp": (0.0, 0.4)},
            {"text": " there.", "timestamp": (0.4, None)},
            {"text": " Yes", "timestamp": (None, 1.2)},
        ]
    )
    assert [(x.start, x.end) for x in w] == [(0.0, 0.4), (0.4, 0.7), (0.7, 1.2)]


def say(text, start=0.0, step=0.3, speaker=None):
    out, t = [], start
    for word in text.split():
        out.append(Word(t, t + step - 0.05, f" {word}", speaker))
        t += step
    return out


def test_speakers_go_to_the_turn_that_overlaps_most():
    words = say("Welcome to the show.") + say("Thanks for having me.", start=2.0)
    assign(words, [(0.0, 1.3, "SPEAKER_00"), (1.9, 3.5, "SPEAKER_01")])
    assert [w.speaker for w in words] == ["SPEAKER_00"] * 4 + ["SPEAKER_01"] * 4
    # Outside any turn: the nearest within a second, else the word before's.
    lone = [Word(5.0, 5.2, " Hm")]
    assign(lone, [(5.6, 6.0, "SPEAKER_01")])
    assert lone[0].speaker == "SPEAKER_01"


def test_lines_break_at_speakers_sentences_pauses_and_length():
    words = (
        say("Welcome to the show.", speaker="A")
        + say("Thanks for having me.", start=1.3, speaker="B")
        + say("I have been compositing for twelve years", start=2.6, speaker="B")
        + say("and before that I edited.", start=6.0, speaker="B")
    )
    got = lines(words)
    assert [(ln.speaker, ln.text) for ln in got] == [
        ("A", "Welcome to the show."),
        ("B", "Thanks for having me."),
        ("B", "I have been compositing for twelve years"),
        ("B", "and before that I edited."),
    ]
    long = lines(say(" ".join(["word"] * 40)))
    assert all(len(ln.text) <= 84 for ln in long) and len(long) > 1
    assert names(got, {"B": "Ana"}) == {"A": "Speaker 1", "B": "Ana"}


def test_subtitle_files():
    ls = [
        Line(0.0, 1.5, "Welcome to the show.", "A"),
        Line(1.6, 3.0, "Thanks for having me, it's lovely to be here today.", "B"),
        Line(3.1, 4.0, "Really.", "B"),
    ]
    who = {"A": "Host", "B": "Ana"}
    assert clock(3661.5) == "01:01:01,500" and clock(1.25, ".") == "00:00:01.250"
    assert rows("Thanks for having me, it's lovely to be here today.") == (
        "Thanks for having me,\nit's lovely to be here today."
    )
    srt = render(ls, "srt", who)
    assert srt.startswith("1\n00:00:00,000 --> 00:00:01,500\nHost: Welcome to the show.\n")
    # The speaker said once per turn.
    assert "3\n00:00:03,100 --> 00:00:04,000\nReally.\n" in srt
    assert "Ana: Thanks" in srt
    vtt = render(ls, "vtt", who)
    assert vtt.startswith("WEBVTT\n") and "00:00:01.600 --> 00:00:03.000\n<v Ana>Thanks" in vtt
    assert render(ls, "srt", None).count(":") == render(ls, "srt", None).count("-->") * 4
    txt = render(ls, "txt", who)
    assert txt.startswith("Host  [00:00:00]\nWelcome to the show.\n")
    assert "Ana  [00:00:01]\nThanks for having me, it's lovely to be here today. Really.\n" in txt
    with pytest.raises(ValueError):
        render(ls, "doc", None)


class FakeSpeech:
    def __init__(self):
        self.calls = []

    def loaded(self):
        return []

    @staticmethod
    def can_label():
        return True

    def run(self, audio, language, speakers):
        self.calls.append((len(audio), language, speakers))
        return {
            "language": language or "en",
            "diarized": speakers,
            "lines": [
                Line(0.0, 1.0, "Hello there.", "SPEAKER_00" if speakers else None),
                Line(1.2, 2.0, "Hi.", "SPEAKER_01" if speakers else None),
            ],
        }


@pytest.fixture
def speech():
    return FakeSpeech()


@pytest.fixture
def client(tmp_path, speech):
    from wtf_ai.server import create_app

    return TestClient(create_app(tmp_path / "index", transcriber=speech))


def post_wav(c, path="/a.mov", key="1", **q):
    return c.post(
        "/transcribe",
        params={"path": path, "key": key, **q},
        content=wav(),
        headers={"content-type": "audio/wav"},
    )


def test_transcribing_and_reading_back(client, speech):
    check = {"items": [{"path": "/a.mov", "key": "1"}]}
    assert client.post("/transcripts/check", json=check).json() == {
        "todo": ["/a.mov"],
        "can_label": True,
    }
    r = post_wav(client)
    assert r.json() == {
        "path": "/a.mov",
        "language": "en",
        "diarized": True,
        "lines": 2,
        "speakers": 2,
    }
    assert speech.calls == [(32000, None, True)]
    assert client.post("/transcripts/check", json=check).json()["todo"] == []
    # Another language asked for, or a changed file: again.
    assert client.post("/transcripts/check", json={**check, "language": "fr"}).json()["todo"] == [
        "/a.mov"
    ]
    changed = {"items": [{"path": "/a.mov", "key": "2"}]}
    assert client.post("/transcripts/check", json=changed).json()["todo"] == ["/a.mov"]

    t = client.get("/transcript", params={"path": "/a.mov"}).json()
    assert t["language"] == "en" and t["diarized"]
    assert [ln["text"] for ln in t["lines"]] == ["Hello there.", "Hi."]
    assert t["speakers"] == [
        {"label": "SPEAKER_00", "name": "Speaker 1"},
        {"label": "SPEAKER_01", "name": "Speaker 2"},
    ]

    assert client.post(
        "/speakers", json={"path": "/a.mov", "label": "SPEAKER_01", "name": "Ana"}
    ).json() == {"ok": True}
    srt = client.post("/transcript/render", json={"path": "/a.mov", "format": "srt"}).json()["text"]
    assert "Speaker 1: Hello there." in srt and "Ana: Hi." in srt
    plain = client.post(
        "/transcript/render", json={"path": "/a.mov", "format": "srt", "speakers": False}
    ).json()["text"]
    assert "Ana" not in plain
    # The name stays when it's transcribed again.
    post_wav(client, key="2")
    names_ = client.get("/transcript", params={"path": "/a.mov"}).json()["speakers"]
    assert names_[1]["name"] == "Ana"
    # Back to the default.
    client.post("/speakers", json={"path": "/a.mov", "label": "SPEAKER_01", "name": " "})
    assert (
        client.get("/transcript", params={"path": "/a.mov"}).json()["speakers"][1]["name"]
        == "Speaker 2"
    )


def test_transcript_errors(client):
    assert client.get("/transcript", params={"path": "/nope"}).status_code == 404
    assert post_wav(client).status_code == 200
    r = client.post("/transcribe", params={"path": "/b.mov", "key": "1"}, content=wav(rate=8000))
    assert r.status_code == 422 and "16 kHz" in r.json()["detail"]
    assert (
        client.post("/transcript/render", json={"path": "/a.mov", "format": "doc"}).status_code
        == 422
    )
    assert (
        client.post("/speakers", json={"path": "/nope", "label": "A", "name": "x"}).status_code
        == 404
    )


def test_language_given_and_no_speakers(client, speech):
    r = post_wav(client, language="fr", speakers="false")
    assert r.json()["language"] == "fr" and not r.json()["diarized"]
    assert speech.calls[-1][1:] == ("fr", False)
    # Asked for speakers now: made again.
    check = {"items": [{"path": "/a.mov", "key": "1"}], "speakers": True}
    assert client.post("/transcripts/check", json=check).json()["todo"] == ["/a.mov"]


class OutOfMemoryError(RuntimeError):
    """Named like torch's, which the server knows by name."""


@pytest.mark.parametrize(
    ("error", "status", "says"),
    [
        (OutOfMemoryError("CUDA out of memory"), 503, "the GPU ran out of memory"),
        (KeyError("chunks"), 500, "KeyError: 'chunks'"),
    ],
)
def test_a_failed_run_says_why(tmp_path, speech, error, status, says):
    from wtf_ai.server import create_app

    def boom(*_a):
        raise error

    speech.run = boom
    app = create_app(tmp_path / "index", transcriber=speech)
    c = TestClient(app, raise_server_exceptions=False)
    r = post_wav(c)
    assert r.status_code == status
    assert says in r.json()["detail"]
