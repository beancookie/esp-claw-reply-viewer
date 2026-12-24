"""ASGI entry point for the LAN TTS service."""
from __future__ import annotations

from tts_service.api import app

__all__ = ["app"]
