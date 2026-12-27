"""bge-m3: what's said, as meaning vectors, so a search finds it in other words.

Loaded on first use, onto the GPU in fp16 where there is one (about 1.1 GB of
VRAM), and kept. Its dense vector is the [CLS] token's, unit length, so a dot
product is the cosine. Queries need no instruction prefix. It reads 100+
languages, so a question in English finds an answer said in French.
"""

from __future__ import annotations

import threading
from collections.abc import Sequence

import numpy as np

from wtf_ai.models import find

MODEL = "bge-m3"
DIMS = 1024
BATCH = 64
# Lines with their neighbours are short: 128 tokens is a long minute of speech.
MAX_TOKENS = 256


class Sentences:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._model = None
        self._tokenizer = None
        self.device = "cpu"

    @staticmethod
    def present() -> bool:
        return find(MODEL).present()

    def loaded(self) -> bool:
        return self._model is not None

    def unload(self) -> None:
        with self._lock:
            self._model = self._tokenizer = None

    def _load(self) -> None:
        if self._model is not None:
            return
        import torch
        import transformers
        from transformers import AutoModel, AutoTokenizer

        transformers.logging.set_verbosity_error()
        transformers.logging.disable_progress_bar()
        m = find(MODEL)
        if not m.present():
            raise RuntimeError(f"bge-m3 isn't downloaded: run `wtf-ai models get {MODEL}`")
        path = m.path()
        self.device = "cuda" if torch.cuda.is_available() else "cpu"
        dtype = torch.float16 if self.device == "cuda" else torch.float32
        self._tokenizer = AutoTokenizer.from_pretrained(path)
        model = AutoModel.from_pretrained(path, dtype=dtype, add_pooling_layer=False)
        _keep_as_safetensors(model, path)
        self._model = model.to(self.device).eval()

    def embed(self, texts: Sequence[str]) -> np.ndarray:
        """(len(texts), DIMS) fp16 unit vectors."""
        import torch

        with self._lock:
            self._load()
            out = []
            for i in range(0, len(texts), BATCH):
                batch = self._tokenizer(
                    list(texts[i : i + BATCH]),
                    padding=True,
                    truncation=True,
                    max_length=MAX_TOKENS,
                    return_tensors="pt",
                ).to(self.device)
                with torch.inference_mode():
                    cls = self._model(**batch).last_hidden_state[:, 0]
                v = cls.float().cpu().numpy()
                v /= np.linalg.norm(v, axis=1, keepdims=True).clip(1e-12)
                out.append(v.astype(np.float16))
        return np.concatenate(out) if out else np.zeros((0, DIMS), np.float16)


def _keep_as_safetensors(model, path) -> None:
    """bge-m3 publishes only pytorch_model.bin (a pickle, slow to load): write
    model.safetensors beside it once, which transformers prefers from then on.
    Skipped quietly where the models folder isn't writable."""
    out = path / "model.safetensors"
    if out.exists():
        return
    try:
        from safetensors.torch import save_file

        tmp = path / "model.safetensors.part"
        state = {k: v.contiguous() for k, v in model.state_dict().items()}
        save_file(state, str(tmp), metadata={"format": "pt"})
        tmp.replace(out)
    except OSError:
        pass
