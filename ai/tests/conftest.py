"""Every test app gets a fake bge-m3: the real one is a 2 GB GPU load."""

from __future__ import annotations

import re
import zlib
from typing import ClassVar

import numpy as np
import pytest

from wtf_ai.sentences import DIMS

# Words that mean the same to the fake: a query for one finds the others.
CONCEPTS = {
    "money": {"money", "budget", "cash", "funds", "paid", "cost"},
    "weather": {"rain", "wet", "storm", "weather", "drizzle"},
    "food": {"lunch", "dinner", "food", "pizza", "eat"},
}


class FakeSentences:
    """Bag of concepts, plus a faint trace of the other words."""

    calls: ClassVar[list[int]] = []

    @staticmethod
    def present() -> bool:
        return True

    def loaded(self) -> bool:
        return False

    def unload(self) -> None:
        pass

    def embed(self, texts):
        FakeSentences.calls.append(len(texts))
        out = np.zeros((len(texts), DIMS), np.float32)
        for row, text in enumerate(texts):
            for w in re.findall(r"\w+", text.lower()):
                hit = [i for i, words in enumerate(CONCEPTS.values()) if w in words]
                if hit:
                    out[row, hit[0]] += 1.0
                else:
                    out[row, 10 + zlib.crc32(w.encode()) % (DIMS - 10)] += 0.15
            out[row] /= max(np.linalg.norm(out[row]), 1e-9)
        return out.astype(np.float16)


@pytest.fixture(autouse=True)
def fake_sentences(monkeypatch):
    FakeSentences.calls = []
    monkeypatch.setattr("wtf_ai.server.Sentences", FakeSentences)
    return FakeSentences
