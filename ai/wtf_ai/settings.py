"""Where wtf-ai keeps things.

- The index (SQLite and vector shards): `--index-dir`, else WTF's data folder
  (`~/.local/share/cuss/wtf/data/index`, `%LOCALAPPDATA%\\cuss\\wtf\\data\\index`),
  through cuss's rules (`WTF_DATA_DIR`, cuss.toml `[apps.wtf] data_dir`). It is
  self-contained, keyed by canonical paths, so it can move to a shared server.
- Model weights: cuss.toml's `models_dir` (shared with FUK and DAMMIT), laid out
  `<models_dir>/<org>/<name>`; without one, WTF's own data folder.
"""

from __future__ import annotations

from pathlib import Path

from cuss import config
from cuss.paths import AppPaths

APP = AppPaths("wtf")


def index_dir(given: str | Path | None = None) -> Path:
    return Path(given).expanduser() if given else APP.data_dir / "index"


def models_root() -> Path:
    configured = (config.get("models_dir") or "").strip()
    return Path(configured).expanduser() if configured else APP.data_dir / "models"
