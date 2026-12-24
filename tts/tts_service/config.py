"""Configuration and limits for the LAN TTS service."""
from __future__ import annotations

import logging
import os
from pathlib import Path

logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(name)s: %(message)s")

MODEL_DIR = Path(os.environ.get("KOKORO_MODEL_DIR", "/data/kokoro"))
KOKORO_DEFAULT_VOICE = os.environ.get("KOKORO_DEFAULT_VOICE", "zf_001")
EDGE_DEFAULT_VOICE = (os.environ.get("EDGE_DEFAULT_VOICE", "zh-CN-XiaoxiaoNeural") or "").strip() or "zh-CN-XiaoxiaoNeural"
EDGE_PROXY = (os.environ.get("EDGE_PROXY", "") or "").strip() or None
SUPPORTED_ENGINES = ("kokoro", "edge")
DEFAULT_ENGINE = (os.environ.get("TTS_ENGINE", "edge") or "").strip().lower() or "edge"
if DEFAULT_ENGINE not in SUPPORTED_ENGINES:
    logging.getLogger("tts").warning("unknown TTS_ENGINE %r; falling back to edge", DEFAULT_ENGINE)
    DEFAULT_ENGINE = "edge"
ENGINE_DEFAULT_VOICES = {"kokoro": KOKORO_DEFAULT_VOICE, "edge": EDGE_DEFAULT_VOICE}
EDGE_SAMPLE_RATE = 24000
EDGE_MIN_RATE_PERCENT = -50
EDGE_MAX_RATE_PERCENT = 100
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


def _env_int(name: str, default: int, low: int, high: int) -> int:
    try:
        value = int(os.environ.get(name, str(default)))
    except (TypeError, ValueError):
        return default
    return max(low, min(high, value))


DEFAULT_MAX_CHARS = _env_int("KOKORO_MAX_CHARS", 300, MIN_MAX_CHARS, MAX_MAX_CHARS)
SEGMENT_CHARS = _env_int("TTS_SEGMENT_CHARS", 55, 20, 300)
FIRST_SEGMENT_CHARS = min(
    SEGMENT_CHARS,
    _env_int("TTS_FIRST_SEGMENT_CHARS", 30, 10, 300),
)
EDGE_CONCURRENCY = _env_int("TTS_EDGE_CONCURRENCY", 3, 1, 8)
SEGMENT_CACHE_TTL_S = _env_int("TTS_CACHE_TTL_S", 120, 5, 3600)
SEGMENT_CACHE_MAX_BYTES = _env_int("TTS_CACHE_MAX_BYTES", 32 * 1024 * 1024, 1024 * 1024, 512 * 1024 * 1024)
