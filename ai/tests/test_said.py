"""Searching what's said: words (FTS5), meaning (the fake bge-m3 in
conftest.py), and their fusion with the picture search."""

import sqlite3

import pytest
from fastapi.testclient import TestClient
from test_search import Fake, put

from wtf_ai.index import Index
from wtf_ai.said import K, Ranked, fts_terms, fuse, parse, phrase_term
from wtf_ai.server import create_app
from wtf_ai.transcribe import Line


def said(index, path, *texts, kind="video", key="1", speakers=None):
    lines = [
        Line(float(i * 3), float(i * 3 + 2), t, speakers[i] if speakers else None)
        for i, t in enumerate(texts)
    ]
    index.put_transcript(path, kind, key, "whisper", "en", bool(speakers), lines)


@pytest.fixture
def app(tmp_path):
    return create_app(tmp_path / "index", Fake())


@pytest.fixture
def client(app):
    return TestClient(app)


def search(c, q, **body):
    r = c.post("/search", json={"q": q, **body})
    assert r.status_code == 200, r.text
    return r.json()["hits"]


def test_fts_terms_are_quoted_prefixes():
    def ends(w):
        return f'("{w}" OR "{w}s" OR "{w}es" OR "{w}ed" OR "{w}ing")'

    assert fts_terms('the "budget" AND (cash NEAR') == ['"budget"*', ends("cash"), ends("NEAR")]
    assert fts_terms("cats and glass") == [ends("cat"), '"glass"*']
    assert fts_terms("cats and glass", loose=True) == ['"cat"*', '"glass"*']
    assert fts_terms("news") == [ends("news")]
    assert fts_terms("ok go") == ['"ok"', '"go"']
    # Nothing but stopwords: they're the query.
    assert fts_terms("who are you") == [ends("who"), ends("are"), ends("you")]
    assert fts_terms("  ") == []


def test_words_find_lines_and_their_time(app, client):
    ix = app.state.index
    said(ix, "/a.mov", "Good morning everyone.", "The director wanted another take.")
    said(ix, "/b.mov", "Nothing to see here.")
    hits = search(client, "director take")
    assert [h["path"] for h in hits] == ["/a.mov"]
    assert hits[0]["t"] == 3.0
    assert hits[0]["line"]["text"] == "The director wanted another take."
    # As prefixes, and without accents mattering.
    assert search(client, "direct")[0]["path"] == "/a.mov"
    said(ix, "/c.mov", "We shot it in the café.")
    assert search(client, "cafe")[0]["path"] == "/c.mov"


def test_some_of_the_words_is_a_weak_match(app, client):
    ix = app.state.index
    said(ix, "/both.mov", "The camera and the crane.")
    said(ix, "/one.mov", "Only the crane today.")
    assert [h["path"] for h in search(client, "camera crane")] == ["/both.mov"]
    hits = search(client, "camera crane", closest=True)
    assert [h["path"] for h in hits] == ["/both.mov", "/one.mov"]


def test_operators_in_a_query_are_just_words(client):
    assert search(client, 'NEAR(" AND OR') == []


def test_meaning_finds_other_words_and_skips_the_unrelated(app, client):
    ix = app.state.index
    said(ix, "/money.mov", "We ran out of budget halfway.")
    said(ix, "/rain.mov", "It was raining the whole week.")
    hits = search(client, "money")
    assert [h["path"] for h in hits] == ["/money.mov"]
    assert hits[0]["line"]["text"] == "We ran out of budget halfway."


def test_lines_are_embedded_once(app, client, fake_sentences):
    ix = app.state.index
    said(ix, "/a.mov", "The cost of it all.", "And lunch was late.")
    search(client, "money")
    embedded = sum(fake_sentences.calls)
    search(client, "food")
    # Only the queries were embedded the second time.
    assert sum(fake_sentences.calls) == embedded + 1
    assert ix.stats()["line_vecs"] == {"bge-m3": 2}


def test_a_line_is_embedded_with_its_neighbours(tmp_path):
    ix = Index(tmp_path)
    said(ix, "/a.mov", "one", "two", "three")
    said(ix, "/b.mov", "four")
    texts = [t for _, t in ix.unembedded("bge-m3")]
    assert texts == ["one two", "one two three", "two three", "four"]


def test_transcribing_again_replaces_words_and_meaning(app, client):
    ix = app.state.index
    said(ix, "/a.mov", "We paid cash.")
    assert search(client, "cash")
    said(ix, "/a.mov", "It started to drizzle.", key="2")
    assert search(client, "cash") == []
    assert search(client, "weather")[0]["line"]["text"] == "It started to drizzle."
    assert ix.stats()["line_vecs"] == {"bge-m3": 1}


def test_speakers_are_named_as_in_the_transcript(app, client):
    ix = app.state.index
    said(ix, "/a.mov", "Hello.", "The budget, please.", speakers=["S1", "S0"])
    assert search(client, "budget")[0]["line"]["speaker"] == "Speaker 2"
    ix.name_speaker("/a.mov", "S0", "Dana")
    assert search(client, "budget")[0]["line"]["speaker"] == "Dana"


def test_said_and_seen_are_fused(app, client):
    ix = app.state.index
    # "red" is a picture to the fake SigLIP, and a word in one transcript.
    put(client, "/red.mov", "red", "red")
    put(client, "/blue.mov", "blue")
    said(ix, "/talk.mov", "Paint it red.")
    hits = search(client, "red")
    assert {h["path"] for h in hits[:2]} == {"/red.mov", "/talk.mov"}
    talk = next(h for h in hits if h["path"] == "/talk.mov")
    assert talk["line"]["text"] == "Paint it red."
    seen = next(h for h in hits if h["path"] == "/red.mov")
    assert "line" not in seen


def test_found_both_ways_outranks_found_once():
    pics = [Ranked(1, 0.9), Ranked(2, 0.8)]
    words = [Ranked(2, 5.0, line=10)]
    fused = fuse([pics, words], 10)
    assert [i for i, _, _ in fused] == [2, 1]
    assert fused[0][1] == pytest.approx(1 / (K + 2) + 1 / (K + 1))
    # The line it was found by comes with it.
    assert fused[0][2].line == 10


def test_within_and_kinds_filter_before_the_limit(app, client):
    ix = app.state.index
    for i in range(5):
        said(ix, f"/elsewhere/{i}.mov", "the budget again")
    said(ix, "/here/x.wav", "the budget", kind="audio")
    hits = search(client, "budget", under=["/here"], limit=1)
    assert [h["path"] for h in hits] == ["/here/x.wav"]
    assert search(client, "budget", kinds=["audio"], limit=1)[0]["path"] == "/here/x.wav"


def test_no_frames_means_no_picture_model(app, client):
    said(app.state.index, "/a.mov", "a word nobody paints")
    # The fake SigLIP knows only colours: asking it would fail.
    assert search(client, "nobody")[0]["path"] == "/a.mov"


def test_lines_from_before_fts_are_found(tmp_path):
    # An index made by part 3: lines, but no lines_fts.
    db = sqlite3.connect(tmp_path / "index.sqlite")
    db.executescript(
        "CREATE TABLE items (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, "
        "kind TEXT NOT NULL, key TEXT NOT NULL, indexed REAL NOT NULL);"
        "CREATE TABLE lines (id INTEGER PRIMARY KEY, item INTEGER NOT NULL, start REAL NOT NULL,"
        " end REAL NOT NULL, speaker TEXT, text TEXT NOT NULL);"
        "INSERT INTO items VALUES (1, '/old.mov', 'video', '1', 0);"
        "INSERT INTO lines VALUES (1, 1, 0, 2, NULL, 'from the old days');"
    )
    db.commit()
    db.close()
    ix = Index(tmp_path)
    assert ix.words('"old"*', 10) == [(1, 1, pytest.approx(ix.words('"old"*', 10)[0][2]))]
    ix.close()
    # Rebuilt once, not on every open.
    ix = Index(tmp_path)
    assert len(ix.words('"days"*', 10)) == 1


def test_look_in_pictures_or_speech_only(app, client):
    put(client, "/red.mov", "red")
    said(app.state.index, "/talk.mov", "Paint it red.")
    assert [h["path"] for h in search(client, "red", look="seen")] == ["/red.mov"]
    assert [h["path"] for h in search(client, "red", look="said")] == ["/talk.mov"]


def test_meaning_keeps_near_the_best_line(app, client):
    ix = app.state.index
    # One line all money; one with money in a crowd of other words.
    said(ix, "/strong.mov", "budget")
    crowd = " ".join(f"word{i}" for i in range(30))
    said(ix, "/weak.mov", f"budget {crowd}")
    assert [h["path"] for h in search(client, "money", look="said")] == ["/strong.mov"]


def test_parsing_quotes():
    assert parse('"fire truck" night') == (["fire truck"], "  night")
    assert parse("“fire truck”")[0] == ["fire truck"]
    assert parse('"fire truck') == ([], '"fire truck')
    assert parse('a 5" and a 7" monitor')[0] == []
    assert parse('"" "."')[0] == []
    assert phrase_term("fire trucks") == '("fire truck" OR "fire trucks")'


def test_a_phrase_is_one_thing(app, client):
    ix = app.state.index
    said(ix, "/truck.mov", "Then the fire trucks came.")
    said(ix, "/apart.mov", "The truck was on fire.")
    said(ix, "/fire.mov", "Light the fire.")
    hits = search(client, "fire truck", look="said")
    assert {h["path"] for h in hits} == {"/truck.mov", "/apart.mov"}
    assert [h["path"] for h in search(client, '"fire truck"', look="said")] == ["/truck.mov"]
    # The other words help, but aren't needed; the phrase is.
    hits = search(client, '"fire truck" pizza oven', look="said")
    assert [h["path"] for h in hits] == ["/truck.mov"]
    # Whole words: not "firetruck", "category" for "cat".
    said(ix, "/category.mov", "Another category.")
    assert search(client, '"cat"', look="said") == []


def test_a_phrase_isnt_looked_for_by_meaning_unless_asked(app, client):
    said(app.state.index, "/money.mov", "We ran out of budget.")
    assert search(client, "money", look="said")
    r = client.post("/search", json={"q": '"money"', "look": "said"}).json()
    assert r["hits"] == [] and r["more"] and (r["looked"], r["heard"]) == (0, 1)
    assert search(client, '"money"', look="said", closest=True)[0]["path"] == "/money.mov"


def test_only_what_can_be_found_counts_as_searched(app, client):
    put(client, "/red.mov", "red")
    r = client.post("/search", json={"q": "red", "look": "said"}).json()
    assert r["hits"] == [] and not r["more"] and (r["looked"], r["heard"]) == (0, 0)


def test_a_short_word_isnt_a_prefix(app, client):
    ix = app.state.index
    said(ix, "/catch.mov", "We catch the light, whatever the category.")
    r = client.post("/search", json={"q": "cat"}).json()
    assert r["hits"] == [] and r["more"]
    assert search(client, "cat", closest=True)[0]["path"] == "/catch.mov"
    said(ix, "/cats.mov", "Three cats.")
    assert [h["path"] for h in search(client, "cat")] == ["/cats.mov"]
    said(ix, "/film.mov", "We were filming all night.")
    assert [h["path"] for h in search(client, "film")] == ["/film.mov"]


def test_the_best_line_is_the_best_in_scope(app, client):
    ix = app.state.index
    said(ix, "/there/strong.mov", "budget")
    said(ix, "/here/weak.mov", "budget " + " ".join(f"word{i}" for i in range(30)))
    hits = search(client, "money", look="said", under=["/here"])
    assert [h["path"] for h in hits] == ["/here/weak.mov"]
