"""SigLIP 2: pictures and words into one space, so words find pictures.

Loaded on first use, onto the GPU in fp16 where there is one (about 2.3 GB of
VRAM), and kept. Vectors come out unit length, so a dot product is the cosine.
"""

from __future__ import annotations

import io
import threading
from collections.abc import Sequence

import numpy as np

from wtf_ai.models import find

MODEL = "siglip2"
DIMS = 1152
# SigLIP was trained on captions: a query reads better as one. The raw words
# and the caption are averaged, which keeps one-word queries ("car") sharp.
# In lowercase, as all of SigLIP 2's training text was; its tokenizer doesn't
# do it, and a capital makes nonsense of a query ("Cat" matched everything).
TEMPLATE = "this is a photo of {}."
BATCH = 32


def captions(query: str) -> list[str]:
    """What `query` is embedded as."""
    q = query.lower()
    return [q, TEMPLATE.format(q)]


class Embedder:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._model = None
        self._processor = None
        self.device = "cpu"

    def _load(self) -> None:
        if self._model is not None:
            return
        import torch
        import transformers
        from transformers import AutoModel, AutoProcessor

        # Its config warnings and load bar would only fill WTF's ai.log.
        transformers.logging.set_verbosity_error()
        transformers.logging.disable_progress_bar()
        path = find(MODEL).path()
        if not find(MODEL).present():
            raise RuntimeError(f"SigLIP 2 isn't downloaded: run `wtf-ai models get {MODEL}`")
        self.device = "cuda" if torch.cuda.is_available() else "cpu"
        dtype = torch.float16 if self.device == "cuda" else torch.float32
        self._processor = AutoProcessor.from_pretrained(path)
        self._model = AutoModel.from_pretrained(path, dtype=dtype).to(self.device).eval()

    def loaded(self) -> bool:
        return self._model is not None

    def unload(self) -> None:
        with self._lock:
            self._model = self._processor = None

    def _unit(self, t) -> np.ndarray:
        # transformers 5 returns an output object; its pooled vector is the embedding.
        t = getattr(t, "pooler_output", t)
        v = t.float().cpu().numpy()
        v /= np.linalg.norm(v, axis=1, keepdims=True).clip(1e-12)
        return v.astype(np.float16)

    def images(self, jpegs: Sequence[bytes]) -> np.ndarray:
        """(n, DIMS) for `jpegs` (any format Pillow reads)."""
        from PIL import Image

        if not jpegs:
            return np.empty((0, DIMS), dtype=np.float16)
        pics = [Image.open(io.BytesIO(b)).convert("RGB") for b in jpegs]
        with self._lock:
            self._load()
            import torch

            out = []
            for i in range(0, len(pics), BATCH):
                batch = self._processor(images=pics[i : i + BATCH], return_tensors="pt")
                batch = {k: v.to(self.device, dtype=self._model.dtype) if v.is_floating_point()
                         else v.to(self.device) for k, v in batch.items()}
                with torch.inference_mode():
                    out.append(self._unit(self._model.get_image_features(**batch)))
        return np.concatenate(out)

    def text(self, query: str) -> np.ndarray:
        """(DIMS,) for `query`."""
        with self._lock:
            self._load()
            import torch

            texts = captions(query)
            # SigLIP was trained on 64-token, max-length padded text.
            batch = self._processor(text=texts, padding="max_length", max_length=64,
                                    truncation=True, return_tensors="pt").to(self.device)
            with torch.inference_mode():
                v = self._unit(self._model.get_text_features(**batch)).astype(np.float32)
        v = v.mean(axis=0)
        return (v / max(np.linalg.norm(v), 1e-12)).astype(np.float16)
