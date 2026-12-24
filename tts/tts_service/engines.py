"""Edge TTS and Kokoro ONNX synthesis engines."""
from __future__ import annotations

import logging
import os
import threading
import urllib.request
from pathlib import Path
from typing import Optional

from kokoro_onnx import Kokoro
from misaki import zh

from . import audio, config

LOG = logging.getLogger("tts")


class InvalidVoiceError(ValueError):
    """Raised when the requested voice is not in the Kokoro voice library."""


_engine: Optional[Kokoro] = None
_g2p: Optional[zh.ZHG2P] = None
_voices: frozenset[str] = frozenset()
_engine_lock = threading.Lock()
_synth_lock = threading.Lock()
_edge_synth_slots = threading.BoundedSemaphore(config.EDGE_CONCURRENCY)


def _download(url: str, destination: Path) -> None:
    destination.parent.mkdir(parents=True, exist_ok=True)
    partial = destination.with_suffix(destination.suffix + ".part")
    LOG.info("downloading %s -> %s", url, destination)
    request = urllib.request.Request(url, headers={"User-Agent": "esp-claw-tts/2.0"})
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
    config.MODEL_DIR.mkdir(parents=True, exist_ok=True)
    for path, url in (
        (config.MODEL_PATH, config.MODEL_URL),
        (config.VOICES_PATH, config.VOICES_URL),
        (config.VOCAB_PATH, config.VOCAB_URL),
    ):
        if not path.is_file() or path.stat().st_size == 0:
            _download(url, path)


def _english_phonemes(text: str) -> str:
    # The Kokoro tokenizer configures phonemizer's espeak-ng wrapper.
    from phonemizer import phonemize

    phonemes = phonemize(text, "en-us", preserve_punctuation=True, with_stress=True)
    return (phonemes or "").strip()


def load_kokoro_engine() -> tuple[Kokoro, zh.ZHG2P, frozenset[str]]:
    global _engine, _g2p, _voices
    with _engine_lock:
        if _engine is not None and _g2p is not None:
            return _engine, _g2p, _voices
        _ensure_model_files()
        LOG.info("loading Kokoro model %s", config.MODEL_PATH)
        engine = Kokoro(
            str(config.MODEL_PATH),
            str(config.VOICES_PATH),
            vocab_config=str(config.VOCAB_PATH),
        )
        voices = frozenset(engine.get_voices())
        if config.KOKORO_DEFAULT_VOICE not in voices:
            raise ValueError(
                f"default voice {config.KOKORO_DEFAULT_VOICE!r} is not in the voice library"
            )
        g2p = zh.ZHG2P(version="1.1", en_callable=_english_phonemes)
        _engine = engine
        _g2p = g2p
        _voices = voices
        LOG.info("Kokoro engine ready: %d voices, default=%s", len(voices), config.KOKORO_DEFAULT_VOICE)
        return _engine, _g2p, _voices


def kokoro_status() -> tuple[Optional[Kokoro], frozenset[str]]:
    with _engine_lock:
        return _engine, _voices


def _edge_rate(speed: float) -> str:
    percent = int(round((speed - 1.0) * 100.0))
    percent = max(config.EDGE_MIN_RATE_PERCENT, min(config.EDGE_MAX_RATE_PERCENT, percent))
    return f"{percent:+d}%"


def _edge_synthesize_mp3(text: str, voice: str, speed: float) -> bytes:
    try:
        import edge_tts
    except Exception as error:  # pragma: no cover - deployment dependency check
        raise RuntimeError("edge-tts is not installed") from error

    rate = _edge_rate(speed)
    options: dict[str, object] = {"rate": rate}
    if config.EDGE_PROXY:
        options["proxy"] = config.EDGE_PROXY
    LOG.info("edge synth request voice=%s rate=%s proxy=%s chars=%d",
             voice, rate, "on" if config.EDGE_PROXY else "off", len(text))
    communicate = edge_tts.Communicate(text, voice, **options)
    chunks: list[bytes] = []
    for item in communicate.stream_sync():
        if item.get("type") != "audio":
            continue
        data = item.get("data")
        if data:
            chunks.append(data)
    output = b"".join(chunks)
    if not output:
        raise RuntimeError("Edge TTS produced no audio")
    return output


def edge_synthesize(text: str, voice: str, speed: float, audio_format: str) -> bytes:
    with _edge_synth_slots:
        mp3_bytes = _edge_synthesize_mp3(text, voice, speed)
        return mp3_bytes if audio_format == "mp3" else audio.mp3_to_wav(mp3_bytes)


def kokoro_synthesize(text: str, voice: str, speed: float, audio_format: str) -> bytes:
    engine, g2p, voices = load_kokoro_engine()
    if voice not in voices:
        raise InvalidVoiceError("invalid voice id")
    with _synth_lock:
        phonemes, _ = g2p(text)
        if not (phonemes or "").strip():
            raise RuntimeError("text produced no phonemes")
        samples, sample_rate = engine.create(
            phonemes,
            voice=voice,
            speed=speed,
            is_phonemes=True,
        )
        wav_bytes = audio.samples_to_wav(samples, sample_rate)
        return audio.wav_to_mp3(wav_bytes) if audio_format == "mp3" else wav_bytes


def load_edge_dependency() -> None:
    import edge_tts  # noqa: F401
