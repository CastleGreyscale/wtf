"""The models wtf-ai uses, and getting them.

Every one was checked for commercial use (on its Hugging Face model card,
2026-12-25); add none without doing the same. Their notices are in
THIRD_PARTY_LICENSES.md at the repo root.
"""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path

from wtf_ai import settings


@dataclass(frozen=True)
class Model:
    key: str
    repo: str
    purpose: str
    licence: str
    # Hugging Face makes you accept its conditions and log in (`hf auth login`).
    gated: bool
    # What to download: weights, configs and tokenizers, not the repo's extras.
    allow: tuple[str, ...]
    # A file whose presence says it's all there.
    marker: str

    def path(self) -> Path:
        return settings.models_root() / self.repo

    def present(self) -> bool:
        return (self.path() / self.marker).is_file()

    def status(self) -> dict:
        return {
            "key": self.key,
            "repo": self.repo,
            "purpose": self.purpose,
            "licence": self.licence,
            "gated": self.gated,
            "present": self.present(),
            "path": str(self.path()),
        }


MODELS: tuple[Model, ...] = (
    Model(
        "siglip2", "google/siglip2-so400m-patch16-384", "Image search", "Apache-2.0", False,
        ("*.json", "model.safetensors", "tokenizer.model"), "model.safetensors",
    ),
    Model(
        "whisper", "openai/whisper-large-v3-turbo", "Transcription", "MIT", False,
        ("*.json", "model.safetensors", "merges.txt"), "model.safetensors",
    ),
    Model(
        # Only pytorch_model.bin is published; it's converted to safetensors
        # once, when first loaded.
        "bge-m3", "BAAI/bge-m3", "Searching what's said", "MIT", False,
        ("*.json", "pytorch_model.bin", "sentencepiece.bpe.model", "1_Pooling/*"), "config.json",
    ),
    Model(
        "pyannote", "pyannote/speaker-diarization-community-1", "Speaker labels", "CC-BY-4.0",
        True, ("config.yaml", "*/pytorch_model.bin", "plda/*.npz", "*README.md"), "config.yaml",
    ),
)


def find(key: str) -> Model:
    for m in MODELS:
        if key in (m.key, m.repo):
            return m
    raise KeyError(f"no model {key!r}: one of {', '.join(m.key for m in MODELS)}")


class Gated(Exception):
    """A gated model you haven't been let into yet."""


def get(model: Model, log: Callable[[str], None] = print) -> Path:
    """Download `model` if it isn't there; its folder."""
    target = model.path()
    if model.present():
        return target
    from huggingface_hub import snapshot_download
    from huggingface_hub.errors import GatedRepoError

    log(f"Downloading {model.repo} → {target}")
    target.mkdir(parents=True, exist_ok=True)
    try:
        snapshot_download(
            repo_id=model.repo, local_dir=str(target), allow_patterns=list(model.allow)
        )
    except GatedRepoError as e:
        raise Gated(
            f"{model.repo} needs you to accept its conditions at "
            f"https://huggingface.co/{model.repo}, then log in once with `hf auth login`"
        ) from e
    return target


def has_token() -> bool:
    """Is a Hugging Face token set (for the gated ones)? Never says what it is."""
    from huggingface_hub import get_token

    return bool(get_token())
