"""In-memory segment cache and bounded parallel synthesis scheduler."""
from __future__ import annotations

import concurrent.futures
import hashlib
import logging
import threading
import time
from collections import OrderedDict
from typing import Callable, Optional

LOG = logging.getLogger("tts")


def segment_cache_key(
    segments: list[str],
    engine: str,
    voice: str,
    speed: float,
    audio_format: str,
) -> str:
    digest = hashlib.sha256()
    digest.update(f"{engine}\0{voice}\0{speed:.6f}\0{audio_format}\0{len(segments)}\0".encode("utf-8"))
    for segment in segments:
        digest.update(segment.encode("utf-8"))
        digest.update(b"\0")
    return digest.hexdigest()


class SegmentCache:
    """Cache synthesized segments and prefetch the rest in parallel.

    Each entry is keyed by the full segmented spoken text and synthesis
    parameters. Jobs for segments that are not cached are submitted to a
    bounded executor, deduplicated per ``(key, segment_index)``, and only
    successful results are stored. Expired or over-budget entries are evicted
    in LRU order; failed segments remain uncached so a later request retries.
    """

    def __init__(self, *, ttl_s: int, max_bytes: int, max_workers: int) -> None:
        self.ttl_s = ttl_s
        self.max_bytes = max_bytes
        self.max_workers = max_workers
        self._lock = threading.Lock()
        self._entries: OrderedDict[str, dict] = OrderedDict()
        self._bytes = 0
        self._inflight: dict[tuple[str, int], concurrent.futures.Future[bytes]] = {}
        self._executor = concurrent.futures.ThreadPoolExecutor(
            max_workers=max_workers,
            thread_name_prefix="edge-tts",
        )

    def _trim_locked(self, now: float, keep_key: Optional[str] = None) -> None:
        expired = [
            key for key, entry in self._entries.items()
            if key != keep_key and now - entry["last_used"] > self.ttl_s
        ]
        for key in expired:
            entry = self._entries.pop(key)
            self._bytes -= entry["bytes"]
        while self._bytes > self.max_bytes:
            victim = next((key for key in self._entries if key != keep_key), None)
            if victim is None:
                break
            entry = self._entries.pop(victim)
            self._bytes -= entry["bytes"]
            LOG.info("segment cache evicted key=%s bytes=%d total_bytes=%d",
                     victim[:8], entry["bytes"], self._bytes)

    def _run_job(
        self,
        key: str,
        index: int,
        synthesize: Callable[[int], bytes],
    ) -> bytes:
        try:
            audio_bytes = synthesize(index)
            if not audio_bytes:
                raise RuntimeError("synthesis produced no audio")
        except BaseException:
            with self._lock:
                self._inflight.pop((key, index), None)
            raise
        now = time.monotonic()
        with self._lock:
            self._inflight.pop((key, index), None)
            entry = self._entries.get(key)
            if entry is not None:
                existing = entry["segments"].get(index)
                if existing is None:
                    entry["segments"][index] = audio_bytes
                    entry["bytes"] += len(audio_bytes)
                    self._bytes += len(audio_bytes)
                entry["last_used"] = now
                self._entries.move_to_end(key)
                self._trim_locked(now, keep_key=key)
                LOG.info("segment cached key=%s segment=%d bytes=%d cache_bytes=%d",
                         key[:8], index + 1, len(audio_bytes), self._bytes)
        return audio_bytes

    def get(
        self,
        key: str,
        segment_count: int,
        requested: int,
        synthesize: Callable[[int], bytes],
    ) -> bytes:
        """Return ``requested`` audio bytes, prefetching other segments."""
        now = time.monotonic()
        with self._lock:
            self._trim_locked(now)
            entry = self._entries.get(key)
            if entry is None:
                entry = {"segments": {}, "last_used": now, "bytes": 0}
                self._entries[key] = entry
            cached = entry["segments"].get(requested)
            if cached is not None:
                entry["last_used"] = now
                self._entries.move_to_end(key)
                LOG.info("segment cache hit key=%s segment=%d/%d bytes=%d",
                         key[:8], requested + 1, segment_count, len(cached))
                return cached

            order = [requested] + [i for i in range(segment_count) if i != requested]
            future: Optional[concurrent.futures.Future[bytes]] = None
            scheduled: list[int] = []
            for index in order:
                inflight = self._inflight.get((key, index))
                if inflight is None and index not in entry["segments"] and index not in scheduled:
                    inflight = self._executor.submit(self._run_job, key, index, synthesize)
                    self._inflight[(key, index)] = inflight
                    scheduled.append(index)
                if index == requested:
                    future = inflight
        if scheduled:
            LOG.info("segment cache miss key=%s segment=%d/%d scheduled=%s",
                     key[:8], requested + 1, segment_count,
                     ",".join(str(index + 1) for index in scheduled))
        if future is None:
            raise RuntimeError("segment synthesis was not scheduled")
        return future.result()

    def reset(self) -> None:
        with self._lock:
            self._entries.clear()
            self._bytes = 0
            self._inflight.clear()
