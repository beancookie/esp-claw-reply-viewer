"""FastAPI application and request orchestration for the LAN TTS service."""
from __future__ import annotations

import logging
import math
from contextlib import asynccontextmanager
from dataclasses import dataclass
from typing import Optional

from fastapi import FastAPI, HTTPException
from fastapi.responses import Response
from pydantic import BaseModel, Field

from . import config, engines, text
from .segment_cache import SegmentCache, segment_cache_key

LOG = logging.getLogger("tts")

segment_cache = SegmentCache(
    ttl_s=config.SEGMENT_CACHE_TTL_S,
    max_bytes=config.SEGMENT_CACHE_MAX_BYTES,
    max_workers=config.EDGE_CONCURRENCY,
)


class SpeechRequest(BaseModel):
    model: Optional[str] = None
    input: str = Field(..., min_length=1)
    voice: Optional[str] = None
    engine: Optional[str] = None
    response_format: str = "wav"
    speed: float = 1.0
    label: Optional[str] = None
    max_chars: Optional[int] = None
    segment: Optional[int] = None


@dataclass(frozen=True)
class _PreparedSpeech:
    engine: str
    voice: str
    audio_format: str
    speed: float
    spoken_text: str
    synth_text: str
    segments: Optional[list[str]]
    segment_index: Optional[int]


def _resolve_engine(requested: Optional[str]) -> str:
    engine = (requested or "").strip().lower() or config.DEFAULT_ENGINE
    if engine not in config.SUPPORTED_ENGINES:
        allowed = ", ".join(config.SUPPORTED_ENGINES)
        raise HTTPException(status_code=400, detail=f"engine must be one of: {allowed}")
    return engine


def _resolve_voice(engine: str, requested: Optional[str]) -> str:
    raw_voice = (requested or "").strip()
    voice_name = raw_voice or config.ENGINE_DEFAULT_VOICES[engine]
    if voice_name in config.LEGACY_VOICE_ALIASES:
        voice_name = config.ENGINE_DEFAULT_VOICES[engine]
    elif engine == "edge" and voice_name == config.KOKORO_DEFAULT_VOICE:
        LOG.info(
            "replacing Kokoro default voice %s with Edge default %s",
            voice_name,
            config.EDGE_DEFAULT_VOICE,
        )
        voice_name = config.EDGE_DEFAULT_VOICE
    return voice_name


def _prepare_speech(request: SpeechRequest) -> _PreparedSpeech:
    raw_input = request.input
    if len(raw_input.encode("utf-8")) > config.MAX_RAW_INPUT_BYTES:
        raise HTTPException(
            status_code=400,
            detail=f"input exceeds {config.MAX_RAW_INPUT_BYTES} UTF-8 bytes",
        )
    raw_label = request.label or ""
    if len(raw_label.encode("utf-8")) > config.MAX_LABEL_BYTES:
        raise HTTPException(
            status_code=400,
            detail=f"label exceeds {config.MAX_LABEL_BYTES} UTF-8 bytes",
        )

    engine = _resolve_engine(request.engine)
    voice_name = _resolve_voice(engine, request.voice)

    audio_format = (request.response_format or "wav").strip().lower()
    if audio_format not in config.SUPPORTED_FORMATS:
        raise HTTPException(status_code=400, detail="response_format must be mp3 or wav")

    speed = float(request.speed)
    if not math.isfinite(speed) or speed < config.MIN_SPEED or speed > config.MAX_SPEED:
        raise HTTPException(
            status_code=400,
            detail=f"speed must be {config.MIN_SPEED}..{config.MAX_SPEED}",
        )

    max_chars = config.DEFAULT_MAX_CHARS if request.max_chars is None else int(request.max_chars)
    if max_chars < config.MIN_MAX_CHARS or max_chars > config.MAX_MAX_CHARS:
        raise HTTPException(
            status_code=400,
            detail=f"max_chars must be {config.MIN_MAX_CHARS}..{config.MAX_MAX_CHARS}",
        )

    spoken_text = text.build_spoken_text(raw_input, raw_label, max_chars)
    if not spoken_text:
        raise HTTPException(status_code=400, detail="input has no speakable text")

    segment_index = request.segment
    segments: Optional[list[str]] = None
    synth_text = spoken_text
    if segment_index is not None:
        if segment_index < 0:
            raise HTTPException(status_code=400, detail="segment must be a non-negative integer")
        segments = text.split_spoken_segments(spoken_text)
        if segment_index >= len(segments):
            raise HTTPException(
                status_code=400,
                detail=f"segment must be 0..{len(segments) - 1}",
            )
        synth_text = segments[segment_index]

    return _PreparedSpeech(
        engine=engine,
        voice=voice_name,
        audio_format=audio_format,
        speed=speed,
        spoken_text=spoken_text,
        synth_text=synth_text,
        segments=segments,
        segment_index=segment_index,
    )


def _synthesize_edge_segmented(prepared: _PreparedSpeech) -> bytes:
    segments = prepared.segments
    segment_index = prepared.segment_index
    if segments is None or segment_index is None:
        raise RuntimeError("segmented synthesis requires segments and an index")
    key = segment_cache_key(
        segments,
        "edge",
        prepared.voice,
        prepared.speed,
        prepared.audio_format,
    )

    def synthesize(index: int) -> bytes:
        return engines.edge_synthesize(
            segments[index],
            prepared.voice,
            prepared.speed,
            prepared.audio_format,
        )

    return segment_cache.get(key, len(segments), segment_index, synthesize)


def _synthesize(prepared: _PreparedSpeech) -> bytes:
    if prepared.engine == "edge":
        if prepared.segments is not None:
            return _synthesize_edge_segmented(prepared)
        return engines.edge_synthesize(
            prepared.synth_text,
            prepared.voice,
            prepared.speed,
            prepared.audio_format,
        )
    return engines.kokoro_synthesize(
        prepared.synth_text,
        prepared.voice,
        prepared.speed,
        prepared.audio_format,
    )


def _log_synthesis(prepared: _PreparedSpeech, raw_chars: int, audio_bytes: int) -> None:
    if prepared.segments is None:
        LOG.info(
            "synth done chars=%d raw_chars=%d speed=%.2f bytes=%d engine=%s voice=%s format=%s",
            len(prepared.synth_text),
            raw_chars,
            prepared.speed,
            audio_bytes,
            prepared.engine,
            prepared.voice,
            prepared.audio_format,
        )
        return
    if prepared.segment_index is None:
        raise RuntimeError("segmented synthesis requires a segment index")
    LOG.info(
        "synth done segment=%d/%d chars=%d total_chars=%d raw_chars=%d speed=%.2f bytes=%d engine=%s voice=%s format=%s",
        prepared.segment_index + 1,
        len(prepared.segments),
        len(prepared.synth_text),
        len(prepared.spoken_text),
        raw_chars,
        prepared.speed,
        audio_bytes,
        prepared.engine,
        prepared.voice,
        prepared.audio_format,
    )


@asynccontextmanager
async def lifespan(_: FastAPI):
    if config.DEFAULT_ENGINE == "kokoro":
        try:
            engines.load_kokoro_engine()
            LOG.info("default voice ready: %s", config.KOKORO_DEFAULT_VOICE)
        except Exception as error:  # stay up so /health can report the failure
            LOG.exception("cannot preload Kokoro engine: %s", error)
    else:
        try:
            engines.load_edge_dependency()
            LOG.info("default engine ready: edge voice=%s", config.EDGE_DEFAULT_VOICE)
        except Exception as error:  # stay up so /health can report the failure
            LOG.exception("cannot load edge-tts: %s", error)
    yield


app = FastAPI(title="LAN TTS", version="2.1.0", lifespan=lifespan)


@app.get("/health")
def health():
    if config.DEFAULT_ENGINE == "kokoro":
        engine, voices = engines.kokoro_status()
        if engine is None or config.KOKORO_DEFAULT_VOICE not in voices:
            raise HTTPException(status_code=503, detail="Kokoro engine is not loaded")
        payload = {
            "status": "ok",
            "engine": "kokoro",
            "model": "v1.1-zh",
            "default_voice": config.KOKORO_DEFAULT_VOICE,
            "voices": sorted(voices),
            "sample_rate": int(engine.config.sample_rate) if hasattr(engine.config, "sample_rate") else 24000,
        }
    else:
        try:
            engines.load_edge_dependency()
        except Exception as error:
            raise HTTPException(status_code=503, detail="Edge TTS is not available") from error
        payload = {
            "status": "ok",
            "engine": "edge",
            "model": "edge-tts",
            "default_voice": config.EDGE_DEFAULT_VOICE,
            "voices": [config.EDGE_DEFAULT_VOICE],
            "sample_rate": config.EDGE_SAMPLE_RATE,
        }
    payload.update({
        "formats": sorted(config.SUPPORTED_FORMATS),
        "default_max_chars": config.DEFAULT_MAX_CHARS,
        "default_engine": config.DEFAULT_ENGINE,
        "available_engines": list(config.SUPPORTED_ENGINES),
        "engine_defaults": dict(config.ENGINE_DEFAULT_VOICES),
    })
    return payload


@app.post("/v1/audio/speech")
def speech(request: SpeechRequest):
    prepared = _prepare_speech(request)
    raw_chars = len(request.input)

    if prepared.engine == "kokoro":
        try:
            engines.load_kokoro_engine()
        except Exception as error:
            LOG.exception("Kokoro engine is unavailable")
            raise HTTPException(status_code=503, detail="Kokoro engine is unavailable") from error

    try:
        audio_bytes = _synthesize(prepared)
        _log_synthesis(prepared, raw_chars, len(audio_bytes))
    except engines.InvalidVoiceError as error:
        raise HTTPException(status_code=400, detail="invalid voice id") from error
    except Exception as error:
        LOG.exception("%s synthesis failed for voice %s", prepared.engine, prepared.voice)
        status = 502 if prepared.engine == "edge" else 500
        detail = "Edge TTS synthesis failed" if prepared.engine == "edge" else "synthesis failed"
        raise HTTPException(status_code=status, detail=detail) from error

    if not audio_bytes:
        raise HTTPException(status_code=500, detail="synthesis produced no audio")

    response_headers = {
        "Cache-Control": "no-store",
        "X-TTS-Engine": prepared.engine,
        "X-TTS-Voice": prepared.voice,
        "X-Audio-Format": prepared.audio_format,
        "X-Spoken-Chars": str(len(prepared.synth_text)),
    }
    if prepared.segments is not None and prepared.segment_index is not None:
        response_headers.update({
            "X-TTS-Segment-Index": str(prepared.segment_index),
            "X-TTS-Segment-Count": str(len(prepared.segments)),
            "X-TTS-Total-Chars": str(len(prepared.spoken_text)),
        })
    return Response(
        content=audio_bytes,
        media_type=config.SUPPORTED_FORMATS[prepared.audio_format],
        headers=response_headers,
    )
