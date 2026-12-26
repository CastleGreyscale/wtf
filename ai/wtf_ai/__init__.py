"""wtf-ai: the AI backend for WTF (semantic search and transcription).

WTF, the Rust app, starts it on localhost when an AI feature is first used and
hands it plain inputs (small JPEGs, 16 kHz WAVs): media decoding stays in WTF.
This side embeds, transcribes and searches, and keeps the index.
"""

import os as _os

__version__ = "0.1.0"

# The HTTP API's version: WTF refuses a backend whose `api` differs.
API = 1

# pyannote.audio sends usage metrics to pyannoteAI unless told not to: off,
# before anything imports it. (An explicit PYANNOTE_METRICS_ENABLED wins.)
_os.environ.setdefault("PYANNOTE_METRICS_ENABLED", "false")
