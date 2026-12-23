"""Small OpenAI-compatible Kokoro TTS service for the local network.

The device calls ``POST /v1/audio/speech`` with raw reply text and an optional
source label. The service strips Markdown/code/links, composes the spoken text
(label first, then body), truncates the body to ``max_chars`` and returns MP3
(default) or WAV audio. The Kokoro ONNX v1.1-zh model and voice library are
downloaded on first start and reused offline.
"""
from __future__ import annotations

import io
import logging
import math
import os
import re
import threading
import urllib.request
import wave
from contextlib import asynccontextmanager
from pathlib import Path
from typing import Optional

import lameenc
import numpy as np
from fastapi import FastAPI, HTTPException
from fastapi.responses import Response
from kokoro_onnx import Kokoro
from misaki import zh
from pydantic import BaseModel, Field

LOG = logging.getLogger("lan_tts")
logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(name)s: %(message)s")

MODEL_DIR = Path(os.environ.get("KOKORO_MODEL_DIR", "/data/kokoro"))
DEFAULT_VOICE = os.environ.get("KOKORO_DEFAULT_VOICE", "zf_001")
MODEL_URL = os.environ.get(
    "KOKORO_MODEL_URL",
    "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.1/kokoro-v1.1-zh.onnx",
)
VOICES_URL = os.environ.get(
    "KOKORO_VOICES_URL",
    "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.1/voices-v1.1-zh.bin",
)
VOCAB_URL = os.environ.get(
    "KOKORO_VOCAB_URL",
    "https://hf-mirror.com/hexgrad/Kokoro-82M-v1.1-zh/raw/main/config.json",
)
MODEL_PATH = MODEL_DIR / "kokoro-v1.1-zh.onnx"
VOICES_PATH = MODEL_DIR / "voices-v1.1-zh.bin"
VOCAB_PATH = MODEL_DIR / "config.json"
LEGACY_VOICE_ALIASES = {"zh_CN-huayan-medium"}

MIN_MAX_CHARS = 20
MAX_MAX_CHARS = 2000
LABEL_MAX_CHARS = 80
MAX_RAW_INPUT_BYTES = 32 * 1024
MAX_LABEL_BYTES = 1024
MIN_SPEED = 0.5
MAX_SPEED = 2.0
SUPPORTED_FORMATS = {"mp3": "audio/mpeg", "wav": "audio/wav"}
SILENCE_PEAK = 1e-4

_TRIM_CHARS = " \t\r\n\f\v"
_SENTENCE_PUNCT = set("。！？!?；;….")
_END_PUNCT = ("。", "！", "？", "!", "?", "；", ";", "…", ".", ",", "，", ":", "：")
_URL_BODY = r"[A-Za-z0-9_\-\.~:/?#@!$&'()*+,;=]+"
_FENCED_BLOCK_WITH_LANG = re.compile(r"```[^\n]*\n.*?```", re.DOTALL)
_FENCED_BLOCK = re.compile(r"```.*?```", re.DOTALL)
_MD_IMAGE = re.compile(r"!\[([^\]]*)\]\([^)]*\)")
_MD_LINK = re.compile(r"\[([^\]]*)\]\([^)]*\)")
_URL_PATTERNS = (
    re.compile(r"https?://" + _URL_BODY),
    re.compile(r"ftp://" + _URL_BODY),
    re.compile(r"www\." + _URL_BODY),
)
_LINE_QUOTE = re.compile(r"^[ \t\f\v]*>[ \t\f\v]*")
_LINE_HEADING = re.compile(r"^[ \t\f\v]*#+[ \t\f\v]*")
_LINE_BULLET = re.compile(r"^[ \t\f\v]*[-*+][ \t\f\v]+")
_LINE_NUMBER = re.compile(r"^[ \t\f\v]*\d+[.)][ \t\f\v]+")
_LINE_SEPARATOR = re.compile(r"^[ \t\f\v]*[-*_]+[ \t\f\v]*$")
_TABLE_SEPARATOR = re.compile(r"^[ \t\f\v|:\-]+$")
_WHITESPACE = re.compile(r"[ \t\r\n\f\v]+")


def _env_int(name: str, default: int, low: int, high: int) -> int:
    try:
        value = int(os.environ.get(name, str(default)))
    except (TypeError, ValueError):
        return default
    return max(low, min(high, value))


DEFAULT_MAX_CHARS = _env_int("KOKORO_MAX_CHARS", 300, MIN_MAX_CHARS, MAX_MAX_CHARS)

_engine: Optional[Kokoro] = None
_g2p: Optional[zh.ZHG2P] = None
_voices: frozenset[str] = frozenset()
_engine_lock = threading.Lock()
_synth_lock = threading.Lock()


class SpeechRequest(BaseModel):
    model: Optional[str] = None
    input: str = Field(..., min_length=1)
    voice: Optional[str] = None
    response_format: str = "mp3"
    speed: float = 1.0
    label: Optional[str] = None
    max_chars: Optional[int] = None


def _trim(value: str) -> str:
    return value.strip(_TRIM_CHARS)


def clean_text(text: Optional[str]) -> str:
    """Strip Markdown, code fences, links and bare URLs, keeping spoken prose.

    Whitespace is collapsed to single spaces. Mirrors the previous device-side
    cleanup so replies read the same way.
    """
    if not isinstance(text, str):
        return ""
    text = text.replace("\r\n", "\n").replace("\r", "\n")
    text = _FENCED_BLOCK_WITH_LANG.sub(" ", text)
    text = _FENCED_BLOCK.sub(" ", text)
    text = _MD_IMAGE.sub(r"\1", text)
    text = _MD_LINK.sub(r"\1", text)
    for pattern in _URL_PATTERNS:
        text = pattern.sub(" ", text)

    parts: list[str] = []
    for line in text.split("\n"):
        current = _LINE_QUOTE.sub("", line)
        current = _LINE_HEADING.sub("", current)
        current = _LINE_BULLET.sub("", current)
        current = _LINE_NUMBER.sub("", current)
        separator = bool(_LINE_SEPARATOR.match(current)) or (
            "|" in current and bool(_TABLE_SEPARATOR.match(current))
        )
        if not separator:
            current = current.replace("|", " ")
            current = current.replace("**", "").replace("__", "").replace("~~", "")
            current = current.replace("`", "").replace("*", "")
            current = _trim(current)
            if current:
                parts.append(current)

    joined = " ".join(parts)
    joined = "".join(" " if ord(ch) < 32 or ord(ch) == 127 else ch for ch in joined)
    return _trim(_WHITESPACE.sub(" ", joined))


def truncate_chars(text: str, limit: int) -> str:
    """Clip to at most ``limit`` characters, preferring a sentence/word cut."""
    if limit < 1 or not text:
        return ""
    total = 0
    end = 0
    last_sentence_end: Optional[int] = None
    last_sentence_chars = 0
    last_space_end: Optional[int] = None
    last_space_chars = 0
    for index, char in enumerate(text):
        if total >= limit:
            break
        total += 1
        end = index + 1
        if char in _SENTENCE_PUNCT:
            last_sentence_end = end
            last_sentence_chars = total
        elif char in (" ", "\t", "\n"):
            last_space_end = end
            last_space_chars = total
    else:
        return _trim(text)

    min_keep = max(1, (limit * 2) // 5)
    if last_sentence_end is not None and last_sentence_chars >= min_keep:
        return _trim(text[:last_sentence_end])
    if last_space_end is not None and last_space_chars >= min_keep:
        return _trim(text[:last_space_end])
    return _trim(text[:end])


def ends_with_punctuation(value: str) -> bool:
    return any(value.endswith(mark) for mark in _END_PUNCT)


def build_spoken_text(text: str, label: Optional[str], max_chars: int) -> str:
    """Compose the text sent to Kokoro: optional label first, then clean body.

    The user question is never sent here. Returns an empty string when there is
    no speakable body after cleanup.
    """
    body = clean_text(text)
    if not body:
        return ""
    body = truncate_chars(body, max_chars)
    prefix = clean_text(label)
    if not prefix:
        return body
    prefix = truncate_chars(prefix, LABEL_MAX_CHARS)
    if not ends_with_punctuation(prefix):
        prefix += "。"
    return prefix + body


def _download(url: str, destination: Path) -> None:
    destination.parent.mkdir(parents=True, exist_ok=True)
    partial = destination.with_suffix(destination.suffix + ".part")
    LOG.info("downloading %s -> %s", url, destination)
    request = urllib.request.Request(url, headers={"User-Agent": "esp-claw-lan-tts/2.0"})
    try:
        with urllib.request.urlopen(request, timeout=120) as response, open(partial, "wb") as output:
            total = 0
            while True:
                chunk = response.read(1024 * 256)
                if not chunk:
                    break
                output.write(chunk)
                total += len(chunk)
        os.replace(partial, destination)
        LOG.info("downloaded %s (%d bytes)", destination.name, total)
    finally:
        if partial.exists():
            partial.unlink()


def _ensure_model_files() -> None:
    MODEL_DIR.mkdir(parents=True, exist_ok=True)
    for path, url in ((MODEL_PATH, MODEL_URL), (VOICES_PATH, VOICES_URL), (VOCAB_PATH, VOCAB_URL)):
        if not path.is_file() or path.stat().st_size == 0:
            _download(url, path)


def _english_phonemes(text: str) -> str:
    # The Kokoro tokenizer configures phonemizer's espeak-ng wrapper.
    from phonemizer import phonemize

    phonemes = phonemize(text, "en-us", preserve_punctuation=True, with_stress=True)
    return (phonemes or "").strip()


def _load_engine() -> tuple[Kokoro, zh.ZHG2P, frozenset[str]]:
    global _engine, _g2p, _voices
    with _engine_lock:
        if _engine is not None and _g2p is not None:
            return _engine, _g2p, _voices
        _ensure_model_files()
        LOG.info("loading Kokoro model %s", MODEL_PATH)
        engine = Kokoro(str(MODEL_PATH), str(VOICES_PATH), vocab_config=str(VOCAB_PATH))
        voices = frozenset(engine.get_voices())
        if DEFAULT_VOICE not in voices:
            raise ValueError(f"default voice {DEFAULT_VOICE!r} is not in the voice library")
        g2p = zh.ZHG2P(version="1.1", en_callable=_english_phonemes)
        _engine = engine
        _g2p = g2p
        _voices = voices
        LOG.info("Kokoro engine ready: %d voices, default=%s", len(voices), DEFAULT_VOICE)
        return _engine, _g2p, _voices


def _samples_to_wav(samples: np.ndarray, sample_rate: int) -> bytes:
    samples = np.asarray(samples, dtype=np.float32).reshape(-1)
    if samples.size == 0:
        raise RuntimeError("synthesis produced no audio samples")
    if not np.isfinite(samples).all():
        raise RuntimeError("synthesis produced non-finite samples")
    peak = float(np.max(np.abs(samples)))
    if peak <= SILENCE_PEAK:
        raise RuntimeError("synthesis produced silent audio")
    pcm16 = (np.clip(samples, -1.0, 1.0) * 32767.0).round().astype("<i2")
    buffer = io.BytesIO()
    with wave.open(buffer, "wb") as wav_file:
        wav_file.setnchannels(1)
        wav_file.setsampwidth(2)
        wav_file.setframerate(int(sample_rate))
        wav_file.writeframes(pcm16.tobytes())
    return buffer.getvalue()


def _wav_to_mp3(wav_bytes: bytes) -> bytes:
    with wave.open(io.BytesIO(wav_bytes), "rb") as wav_file:
        channels = wav_file.getnchannels()
        sample_width = wav_file.getsampwidth()
        sample_rate = wav_file.getframerate()
        frames = wav_file.readframes(wav_file.getnframes())
    if sample_width != 2:
        raise RuntimeError(f"unexpected sample width: {sample_width}")
    encoder = lameenc.Encoder()
    encoder.set_bit_rate(64)
    encoder.set_in_sample_rate(sample_rate)
    encoder.set_channels(channels)
    encoder.set_quality(2)
    encoded = encoder.encode(frames)
    encoded += encoder.flush()
    if not encoded:
        raise RuntimeError("MP3 encoding produced no audio")
    return bytes(encoded)


@asynccontextmanager
async def lifespan(_: FastAPI):
    try:
        _load_engine()
        LOG.info("default voice ready: %s", DEFAULT_VOICE)
    except Exception as error:  # stay up so /health can report the failure
        LOG.exception("cannot preload Kokoro engine: %s", error)
    yield


app = FastAPI(title="LAN Kokoro TTS", version="2.0.0", lifespan=lifespan)


@app.get("/health")
def health():
    with _engine_lock:
        engine = _engine
        voices = _voices
    if engine is None or DEFAULT_VOICE not in voices:
        raise HTTPException(status_code=503, detail="Kokoro engine is not loaded")
    return {
        "status": "ok",
        "engine": "kokoro",
        "model": "v1.1-zh",
        "default_voice": DEFAULT_VOICE,
        "voices": sorted(voices),
        "sample_rate": int(engine.config.sample_rate) if hasattr(engine.config, "sample_rate") else 24000,
        "formats": sorted(SUPPORTED_FORMATS),
        "default_max_chars": DEFAULT_MAX_CHARS,
    }


@app.post("/v1/audio/speech")
def speech(request: SpeechRequest):
    raw_input = request.input
    if len(raw_input.encode("utf-8")) > MAX_RAW_INPUT_BYTES:
        raise HTTPException(
            status_code=400,
            detail=f"input exceeds {MAX_RAW_INPUT_BYTES} UTF-8 bytes",
        )
    raw_label = request.label or ""
    if len(raw_label.encode("utf-8")) > MAX_LABEL_BYTES:
        raise HTTPException(
            status_code=400,
            detail=f"label exceeds {MAX_LABEL_BYTES} UTF-8 bytes",
        )

    voice_name = (request.voice or DEFAULT_VOICE).strip()
    if voice_name in LEGACY_VOICE_ALIASES:
        voice_name = DEFAULT_VOICE

    audio_format = (request.response_format or "mp3").strip().lower()
    if audio_format not in SUPPORTED_FORMATS:
        raise HTTPException(status_code=400, detail="response_format must be mp3 or wav")

    speed = float(request.speed)
    if not math.isfinite(speed) or speed < MIN_SPEED or speed > MAX_SPEED:
        raise HTTPException(status_code=400, detail=f"speed must be {MIN_SPEED}..{MAX_SPEED}")

    max_chars = DEFAULT_MAX_CHARS if request.max_chars is None else int(request.max_chars)
    if max_chars < MIN_MAX_CHARS or max_chars > MAX_MAX_CHARS:
        raise HTTPException(
            status_code=400,
            detail=f"max_chars must be {MIN_MAX_CHARS}..{MAX_MAX_CHARS}",
        )

    spoken_text = build_spoken_text(raw_input, raw_label, max_chars)
    if not spoken_text:
        raise HTTPException(status_code=400, detail="input has no speakable text")

    try:
        engine, g2p, voices = _load_engine()
    except Exception as error:
        LOG.exception("Kokoro engine is unavailable")
        raise HTTPException(status_code=503, detail="Kokoro engine is unavailable") from error
    if voice_name not in voices:
        raise HTTPException(status_code=400, detail="invalid voice id")

    try:
        with _synth_lock:
            phonemes, _ = g2p(spoken_text)
            if not (phonemes or "").strip():
                raise RuntimeError("text produced no phonemes")
            samples, sample_rate = engine.create(
                phonemes,
                voice=voice_name,
                speed=speed,
                is_phonemes=True,
            )
            wav_bytes = _samples_to_wav(samples, sample_rate)
            LOG.info(
                "synth done chars=%d raw_chars=%d speed=%.2f wav_bytes=%d engine=kokoro voice=%s",
                len(spoken_text),
                len(raw_input),
                speed,
                len(wav_bytes),
                voice_name,
            )
            if audio_format == "mp3":
                audio_bytes = _wav_to_mp3(wav_bytes)
            else:
                audio_bytes = wav_bytes
    except Exception as error:
        LOG.exception("synthesis failed for voice %s", voice_name)
        raise HTTPException(status_code=500, detail="synthesis failed") from error

    if not audio_bytes:
        raise HTTPException(status_code=500, detail="synthesis produced no audio")

    return Response(
        content=audio_bytes,
        media_type=SUPPORTED_FORMATS[audio_format],
        headers={
            "Cache-Control": "no-store",
            "X-TTS-Voice": voice_name,
            "X-Audio-Format": audio_format,
            "X-Spoken-Chars": str(len(spoken_text)),
        },
    )
