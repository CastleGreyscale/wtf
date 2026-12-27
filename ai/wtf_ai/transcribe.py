"""Transcripts: Whisper for the words, pyannote for who said them.

WTF sends a 16 kHz mono 16-bit WAV (it decodes the media). Whisper
large-v3-turbo (through transformers, on the GPU in fp16) gives words with
times, the language detected from the first 30 s unless one is given. When
pyannote's community-1 pipeline is downloaded, it says who spoke when, and
each word goes to the speaker whose turn overlaps it most. Words are then
grouped into lines (`lines`) a subtitle can show, broken at a change of
speaker, a sentence's end, a pause, or a length.

Everything below `Transcriber` is plain functions, tested without models.
"""

from __future__ import annotations

import io
import threading
import wave
from dataclasses import asdict, dataclass

import numpy as np

from wtf_ai.models import find

RATE = 16000
# A line ends after this many characters (two subtitle rows of 42), this
# many seconds, or a pause this long.
MAX_CHARS = 84
MAX_SECONDS = 7.0
PAUSE = 1.0
ROW = 42
# A sentence ends at these (with the CJK full stop and fullwidth ? and !).
SENTENCE_END = ".?!\u3002\uff1f\uff01"


@dataclass
class Word:
    start: float
    end: float
    text: str  # with its leading space, as Whisper gives it
    speaker: str | None = None


@dataclass
class Line:
    start: float
    end: float
    text: str
    speaker: str | None

    def to_dict(self) -> dict:
        return asdict(self)


def read_wav(data: bytes) -> np.ndarray:
    """The samples of a 16 kHz mono 16-bit WAV, as float32 in [-1, 1]."""
    try:
        with wave.open(io.BytesIO(data)) as w:
            if (w.getframerate(), w.getnchannels(), w.getsampwidth()) != (RATE, 1, 2):
                raise ValueError(
                    f"want 16 kHz mono 16-bit, got {w.getframerate()} Hz, "
                    f"{w.getnchannels()} channels, {8 * w.getsampwidth()}-bit"
                )
            frames = w.readframes(w.getnframes())
    except (wave.Error, EOFError) as e:
        raise ValueError(f"not a WAV: {e}") from e
    return np.frombuffer(frames, dtype=np.int16).astype(np.float32) / 32768.0


def words_from(chunks: list[dict]) -> list[Word]:
    """Whisper's word chunks as Words; a missing time is filled from its
    neighbours (the last word's end is often None)."""
    out: list[Word] = []
    for c in chunks:
        start, end = c.get("timestamp") or (None, None)
        if start is None:
            start = out[-1].end if out else 0.0
        if end is None or end < start:
            end = start + 0.3
        out.append(Word(float(start), float(end), c.get("text") or ""))
    return out


def assign(words: list[Word], turns: list[tuple[float, float, str]]) -> None:
    """Give each word the speaker whose turn overlaps it most; a word in no
    turn gets the nearest one within a second, else the word before's."""
    for i, w in enumerate(words):
        best, overlap = None, 0.0
        for start, end, who in turns:
            o = min(end, w.end) - max(start, w.start)
            if o > overlap:
                best, overlap = who, o
        if best is None:
            near = min(
                turns,
                key=lambda t: min(abs(t[0] - w.end), abs(t[1] - w.start)),
                default=None,
            )
            if near and min(abs(near[0] - w.end), abs(near[1] - w.start)) <= 1.0:
                best = near[2]
            elif i:
                best = words[i - 1].speaker
        w.speaker = best


def lines(words: list[Word]) -> list[Line]:
    """Words grouped into lines a subtitle can show."""
    out: list[Line] = []
    cur: Line | None = None
    for w in words:
        text = w.text.strip()
        if not text:
            continue
        if cur is not None:
            said = cur.text.strip()
            if (
                w.speaker != cur.speaker
                or w.start - cur.end > PAUSE
                or len(said) + 1 + len(text) > MAX_CHARS
                or w.end - cur.start > MAX_SECONDS
                or (said[-1] in SENTENCE_END and cur.end - cur.start >= 1.0)
            ):
                cur.text = said
                out.append(cur)
                cur = None
        if cur is None:
            cur = Line(w.start, w.end, text, w.speaker)
        else:
            cur.text += w.text
            cur.end = max(cur.end, w.end)
    if cur is not None:
        cur.text = cur.text.strip()
        out.append(cur)
    return out


def names(lines_: list[Line], given: dict[str, str]) -> dict[str, str]:
    """Each speaker's name: one given (renamed in WTF), else "Speaker 1",
    "Speaker 2"... in the order they first speak."""
    out: dict[str, str] = {}
    for ln in lines_:
        if ln.speaker is not None and ln.speaker not in out:
            out[ln.speaker] = given.get(ln.speaker) or f"Speaker {len(out) + 1}"
    return out


# ── Subtitle files ─────────────────────────────────────────────────────


def clock(t: float, sep: str = ",") -> str:
    ms = round(max(t, 0.0) * 1000)
    h, ms = divmod(ms, 3_600_000)
    m, ms = divmod(ms, 60_000)
    s, ms = divmod(ms, 1000)
    return f"{h:02d}:{m:02d}:{s:02d}{sep}{ms:03d}"


def rows(text: str) -> str:
    """A line as at most two rows of about ROW characters, broken at a
    space near the middle, after a comma if there's one near."""
    if len(text) <= ROW:
        return text
    mid = len(text) // 2
    spaces = [i for i, c in enumerate(text) if c == " "]
    if not spaces:
        return text
    cut = min(spaces, key=lambda i: abs(i - mid) - (6 if text[i - 1] in ",;:" else 0))
    return f"{text[:cut]}\n{text[cut + 1 :]}"


def render(lines_: list[Line], fmt: str, who: dict[str, str] | None) -> str:
    """`lines_` as an SRT, a WebVTT or a plain text file. With `who` (the
    speakers' names), each change of speaker is marked."""
    if fmt == "srt":
        out, last = [], None
        for i, ln in enumerate(lines_, 1):
            text = rows(ln.text)
            if who and ln.speaker is not None and ln.speaker != last:
                text = f"{who[ln.speaker]}: {text}"
            last = ln.speaker
            out.append(f"{i}\n{clock(ln.start)} --> {clock(ln.end)}\n{text}\n")
        return "\n".join(out)
    if fmt == "vtt":
        out = ["WEBVTT\n"]
        for ln in lines_:
            text = rows(ln.text)
            if who and ln.speaker is not None:
                text = f"<v {who[ln.speaker]}>{text}"
            out.append(f"{clock(ln.start, '.')} --> {clock(ln.end, '.')}\n{text}\n")
        return "\n".join(out)
    if fmt == "txt":
        # Paragraphs: a speaker's turn, or (without speakers) talk between
        # long pauses, each with when it starts.
        paras: list[tuple[float, str | None, list[str]]] = []
        prev_end = 0.0
        for ln in lines_:
            new = not paras or (
                ln.speaker != paras[-1][1] if who else ln.start - prev_end > 2 * PAUSE
            )
            if new:
                paras.append((ln.start, ln.speaker, [ln.text]))
            else:
                paras[-1][2].append(ln.text)
            prev_end = ln.end
        out = []
        for start, speaker, texts in paras:
            stamp = clock(start)[:8]
            head = f"{who[speaker]}  [{stamp}]" if who and speaker is not None else f"[{stamp}]"
            out.append(f"{head}\n{' '.join(texts)}\n")
        return "\n".join(out)
    raise ValueError(f"no subtitle format {fmt!r}: srt, vtt or txt")


# ── The models ─────────────────────────────────────────────────────────


class Transcriber:
    """Whisper and pyannote, loaded on first use and kept."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._whisper = None
        self._pipe = None
        self._diarizer = None

    def loaded(self) -> list[str]:
        return [k for k, m in (("whisper", self._pipe), ("pyannote", self._diarizer)) if m]

    def unload(self) -> None:
        with self._lock:
            self._whisper = self._pipe = self._diarizer = None

    @staticmethod
    def can_label() -> bool:
        return find("pyannote").present()

    def _load_whisper(self) -> None:
        if self._pipe is not None:
            return
        import torch
        import transformers
        from transformers import AutoProcessor, WhisperForConditionalGeneration, pipeline

        transformers.logging.set_verbosity_error()
        transformers.logging.disable_progress_bar()
        m = find("whisper")
        if not m.present():
            raise RuntimeError("Whisper isn't downloaded: run `wtf-ai models get whisper`")
        cuda = torch.cuda.is_available()
        dtype = torch.float16 if cuda else torch.float32
        model = WhisperForConditionalGeneration.from_pretrained(m.path(), dtype=dtype)
        model = model.to("cuda" if cuda else "cpu").eval()
        # Word times turn on output_attentions, which would keep every
        # encoder layer's attention (32 of 20 x 1500 x 1500 a chunk: ~22 GB
        # at batch 8). The times only need the decoder's cross-attention.
        model.get_encoder().register_forward_pre_hook(_no_attentions, with_kwargs=True)
        proc = AutoProcessor.from_pretrained(m.path())
        self._whisper = (model, proc)
        self._pipe = pipeline(
            "automatic-speech-recognition",
            model=model,
            tokenizer=proc.tokenizer,
            feature_extractor=proc.feature_extractor,
            dtype=dtype,
            device=model.device,
        )

    def _load_diarizer(self) -> None:
        if self._diarizer is not None:
            return
        import warnings

        import torch

        # Its notes on TF32 and short-window statistics would only fill ai.log.
        warnings.filterwarnings("ignore", module=r"pyannote\..*")
        from pyannote.audio import Pipeline

        p = Pipeline.from_pretrained(str(find("pyannote").path()))
        if torch.cuda.is_available():
            p.to(torch.device("cuda"))
        self._diarizer = p

    def language(self, audio: np.ndarray) -> str:
        """The language spoken in the first 30 s (Whisper's code: "en")."""
        model, proc = self._whisper
        feats = proc(audio[: RATE * 30], sampling_rate=RATE, return_tensors="pt").input_features
        feats = feats.to(model.device, dtype=model.dtype)
        token = proc.tokenizer.decode(model.detect_language(feats)[0])
        return token.strip("<|>") or "en"

    def run(self, audio: np.ndarray, language: str | None, speakers: bool) -> dict:
        """Words, speakers and lines for `audio` (16 kHz float32)."""
        with self._lock:
            try:
                return self._run(audio, language, speakers)
            finally:
                free_gpu()

    def _run(self, audio: np.ndarray, language: str | None, speakers: bool) -> dict:
        self._load_whisper()
        lang = language or self.language(audio)
        out = self._pipe(
            audio.copy(),
            return_timestamps="word",
            chunk_length_s=30,
            batch_size=8,
            generate_kwargs={"language": lang, "task": "transcribe"},
        )
        words = words_from(out.get("chunks") or [])
        diarized = False
        if speakers and self.can_label() and len(audio) > RATE:
            import torch

            self._load_diarizer()
            d = self._diarizer({"waveform": torch.from_numpy(audio)[None], "sample_rate": RATE})
            ann = getattr(d, "exclusive_speaker_diarization", d)
            turns = [(t.start, t.end, str(who)) for t, who in ann]
            assign(words, turns)
            diarized = True
        return {"language": lang, "diarized": diarized, "lines": lines(words)}


def _no_attentions(_module, args: tuple, kwargs: dict) -> tuple[tuple, dict]:
    return args, {**kwargs, "output_attentions": False}


def free_gpu() -> None:
    """Give back what a run (or a failed one: its traceback's frames hold
    tensors in a cycle until the collector runs) left on the GPU."""
    import gc

    gc.collect()
    try:
        import torch
    except ImportError:
        return
    if torch.cuda.is_available():
        torch.cuda.empty_cache()
