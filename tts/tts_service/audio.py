"""Audio encoding and conversion helpers."""
from __future__ import annotations

import io
import subprocess
import wave

import lameenc
import numpy as np

from . import config


def samples_to_wav(samples: np.ndarray, sample_rate: int) -> bytes:
    samples = np.asarray(samples, dtype=np.float32).reshape(-1)
    if samples.size == 0:
        raise RuntimeError("synthesis produced no audio samples")
    if not np.isfinite(samples).all():
        raise RuntimeError("synthesis produced non-finite samples")
    peak = float(np.max(np.abs(samples)))
    if peak <= config.SILENCE_PEAK:
        raise RuntimeError("synthesis produced silent audio")
    pcm16 = (np.clip(samples, -1.0, 1.0) * 32767.0).round().astype("<i2")
    buffer = io.BytesIO()
    with wave.open(buffer, "wb") as wav_file:
        wav_file.setnchannels(1)
        wav_file.setsampwidth(2)
        wav_file.setframerate(int(sample_rate))
        wav_file.writeframes(pcm16.tobytes())
    return buffer.getvalue()


def wav_to_mp3(wav_bytes: bytes) -> bytes:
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


def mp3_to_wav(mp3_bytes: bytes) -> bytes:
    # Let ffmpeg decode raw PCM; a non-seekable WAV pipe would leave an unknown
    # RIFF/data size (0xFFFFFFFF), so wrap the PCM with a real WAV header here.
    command = [
        "ffmpeg",
        "-hide_banner",
        "-loglevel",
        "error",
        "-i",
        "pipe:0",
        "-f",
        "s16le",
        "-acodec",
        "pcm_s16le",
        "-ac",
        "1",
        "-ar",
        str(config.EDGE_SAMPLE_RATE),
        "pipe:1",
    ]
    try:
        result = subprocess.run(
            command,
            input=mp3_bytes,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=False,
            timeout=60,
        )
    except FileNotFoundError as error:
        raise RuntimeError("ffmpeg is required to convert Edge TTS audio to WAV") from error
    except subprocess.TimeoutExpired as error:
        raise RuntimeError("ffmpeg timed out converting Edge TTS audio") from error
    if result.returncode != 0 or not result.stdout:
        detail = result.stderr.decode("utf-8", "replace").strip()
        raise RuntimeError(f"ffmpeg failed to convert Edge TTS audio: {detail[:200]}")
    pcm = result.stdout
    if len(pcm) % 2:
        pcm = pcm[:-1]
    if not pcm:
        raise RuntimeError("ffmpeg produced no PCM audio")
    buffer = io.BytesIO()
    with wave.open(buffer, "wb") as wav_file:
        wav_file.setnchannels(1)
        wav_file.setsampwidth(2)
        wav_file.setframerate(config.EDGE_SAMPLE_RATE)
        wav_file.writeframes(pcm)
    return buffer.getvalue()
