"""Unit tests for TTS cleanup segmentation and the segment API.

Run inside the TTS container image (which has the service dependencies):

    docker compose exec -T tts python -m unittest -v test_server

The tests stub the online synthesis calls, so they need no network access.
"""
from __future__ import annotations

import threading
import time
import unittest
from unittest import mock

from fastapi import HTTPException

import tts_service.api as api
import tts_service.engines as engines
from tts_service import config, text


CHINESE_TEXT = (
    "你好，这是一段分段语音播报测试。我们会先合成第一段并尽快开始播放，"
    "同时预取后续内容。这样就不需要等待整段文本全部合成完毕，同时仍然"
    "完整播报回复的全部内容。"
)
LONG_TEXT = (
    "市场早报：今天的重点新闻包括多个板块的变化，投资者需要关注成交量"
    "与政策消息。科技板块表现活跃，消费板块走势平稳，能源板块小幅调整。"
    "分析师建议保持关注，并根据自身情况谨慎决策。"
)


class SplitSpokenSegmentsTest(unittest.TestCase):
    def test_short_text_is_one_segment(self) -> None:
        self.assertEqual(text.split_spoken_segments("你好。"), ["你好。"])

    def test_segments_cover_cleaned_spoken_text(self) -> None:
        spoken = text.build_spoken_text(
            "**你好**，这是一条 Edge TTS 测试消息。[详情](https://example.com)",
            "定时任务：热点速递",
            300,
        )
        segments = text.split_spoken_segments(spoken)
        self.assertGreaterEqual(len(segments), 1)
        # Boundary whitespace is trimmed; every non-whitespace character stays.
        self.assertEqual("".join("".join(segments).split()), "".join(spoken.split()))

    def test_segment_limits_and_order(self) -> None:
        spoken = text.build_spoken_text(LONG_TEXT, "定时任务：热点速递", 300)
        segments = text.split_spoken_segments(spoken)
        self.assertGreater(len(segments), 2)
        self.assertTrue(all(segments))
        self.assertLessEqual(len(segments[0]), config.FIRST_SEGMENT_CHARS)
        for segment in segments[1:]:
            self.assertLessEqual(len(segment), config.SEGMENT_CHARS)
        self.assertEqual("".join(segments), spoken)

    def test_whitespace_between_english_segments_is_preserved_as_words(self) -> None:
        spoken = "Hello world. This is a sentence with several words! And another sentence follows here."
        segments = text.split_spoken_segments(spoken)
        self.assertGreater(len(segments), 1)
        self.assertEqual(" ".join(" ".join(segments).split()), spoken)
        for segment in segments:
            self.assertFalse(segment.startswith(" "))
            self.assertFalse(segment.endswith(" "))


class SpeechSegmentApiTest(unittest.TestCase):
    def setUp(self) -> None:
        api.segment_cache.reset()
        self.addCleanup(api.segment_cache.reset)
        self.calls: list[tuple[str, str, float, str]] = []
        self.calls_lock = threading.Lock()

        def fake_edge(text: str, voice: str, speed: float, audio_format: str) -> bytes:
            with self.calls_lock:
                self.calls.append((text, voice, speed, audio_format))
            return ("audio:" + text).encode("utf-8")

        self.edge_patch = mock.patch.object(engines, "edge_synthesize", side_effect=fake_edge)
        self.edge_patch.start()
        self.addCleanup(self.edge_patch.stop)

    def _request(self, **overrides):
        payload = {
            "input": CHINESE_TEXT,
            "label": "测试",
            "max_chars": 300,
            "engine": "edge",
            "voice": "zf_001",
            "response_format": "wav",
        }
        payload.update(overrides)
        return api.speech(api.SpeechRequest(**payload))

    def test_without_segment_keeps_legacy_single_request(self) -> None:
        response = self._request()
        spoken = text.build_spoken_text(CHINESE_TEXT, "测试", 300)
        self.assertEqual(response.status_code, 200)
        self.assertEqual(len(self.calls), 1)
        self.assertEqual(self.calls[0][0], spoken)
        self.assertEqual(response.body, ("audio:" + spoken).encode("utf-8"))
        self.assertEqual(response.headers["x-tts-engine"], "edge")
        self.assertEqual(response.headers["x-tts-voice"], "zh-CN-XiaoxiaoNeural")
        self.assertEqual(response.headers["x-spoken-chars"], str(len(spoken)))
        self.assertNotIn("x-tts-segment-count", response.headers)
        self.assertNotIn("x-tts-segment-index", response.headers)
        self.assertNotIn("x-tts-total-chars", response.headers)

    def test_segment_requests_cover_full_spoken_text(self) -> None:
        first = self._request(segment=0)
        spoken = text.build_spoken_text(CHINESE_TEXT, "测试", 300)
        expected = text.split_spoken_segments(spoken)
        count = int(first.headers["x-tts-segment-count"])
        self.assertGreater(count, 1)
        self.assertEqual(count, len(expected))
        self.assertEqual(first.headers["x-tts-segment-index"], "0")
        self.assertEqual(first.headers["x-tts-total-chars"], str(len(spoken)))

        responses = [first]
        for index in range(1, count):
            response = self._request(segment=index)
            self.assertEqual(response.status_code, 200)
            self.assertEqual(response.headers["x-tts-segment-index"], str(index))
            self.assertEqual(response.headers["x-tts-segment-count"], str(count))
            self.assertEqual(response.headers["x-tts-total-chars"], str(len(spoken)))
            responses.append(response)

        synthesized = [call[0] for call in self.calls]
        self.assertEqual(len(synthesized), count)
        self.assertEqual(sorted(synthesized), sorted(expected))
        self.assertLessEqual(len(expected[0]), config.FIRST_SEGMENT_CHARS)
        for segment in expected[1:]:
            self.assertLessEqual(len(segment), config.SEGMENT_CHARS)
        for index, response in enumerate(responses):
            self.assertEqual(response.headers["x-spoken-chars"], str(len(expected[index])))
            self.assertEqual(response.body, ("audio:" + expected[index]).encode("utf-8"))

        # A second pass over every segment is served from the in-memory cache.
        calls_before = len(self.calls)
        for index in range(count):
            response = self._request(segment=index)
            self.assertEqual(response.body, ("audio:" + expected[index]).encode("utf-8"))
        self.assertEqual(len(self.calls), calls_before)

    def test_segment_synthesis_runs_concurrently_bounded(self) -> None:
        active = 0
        max_active = 0
        lock = threading.Lock()

        def slow_edge(text: str, voice: str, speed: float, audio_format: str) -> bytes:
            nonlocal active, max_active
            with lock:
                active += 1
                max_active = max(max_active, active)
            time.sleep(0.05)
            with lock:
                active -= 1
            return ("audio:" + text).encode("utf-8")

        workers = api.segment_cache.max_workers
        with mock.patch.object(engines, "edge_synthesize", side_effect=slow_edge):
            response = self._request(segment=0)
            self.assertEqual(response.status_code, 200)
            spoken = text.build_spoken_text(CHINESE_TEXT, "测试", 300)
            count = len(text.split_spoken_segments(spoken))
            for index in range(1, count):
                self._request(segment=index)
        self.assertLessEqual(max_active, workers)
        if workers > 1 and count > 1:
            self.assertGreaterEqual(max_active, 2)

    def test_failed_segment_is_not_cached_and_can_retry(self) -> None:
        spoken = text.build_spoken_text(CHINESE_TEXT, "测试", 300)
        first_segment = text.split_spoken_segments(spoken)[0]
        failed = {"done": False}

        def flaky_edge(text: str, voice: str, speed: float, audio_format: str) -> bytes:
            with self.calls_lock:
                self.calls.append((text, voice, speed, audio_format))
            if text == first_segment and not failed["done"]:
                failed["done"] = True
                raise RuntimeError("temporary failure")
            return ("audio:" + text).encode("utf-8")

        with mock.patch.object(engines, "edge_synthesize", side_effect=flaky_edge):
            with self.assertRaises(HTTPException) as context:
                self._request(segment=0)
            self.assertEqual(context.exception.status_code, 502)
            response = self._request(segment=0)
            for index in range(1, len(text.split_spoken_segments(spoken))):
                self._request(segment=index)
        self.assertEqual(response.status_code, 200)
        self.assertEqual(response.body, ("audio:" + first_segment).encode("utf-8"))
        first_calls = [call for call in self.calls if call[0] == first_segment]
        self.assertEqual(len(first_calls), 2)

    def test_segment_cache_expires_by_ttl(self) -> None:
        response = self._request(segment=0)
        self.assertEqual(response.status_code, 200)
        spoken = text.build_spoken_text(CHINESE_TEXT, "测试", 300)
        count = len(text.split_spoken_segments(spoken))
        for index in range(1, count):
            self._request(segment=index)
        calls_before = len(self.calls)
        time.sleep(0.01)
        with mock.patch.object(api.segment_cache, "ttl_s", 0):
            response = self._request(segment=0)
            self.assertEqual(response.status_code, 200)
            for index in range(1, count):
                self._request(segment=index)
        self.assertGreaterEqual(len(self.calls), calls_before + 1)

    def test_out_of_range_and_negative_segment_are_400(self) -> None:
        spoken = text.build_spoken_text(CHINESE_TEXT, "测试", 300)
        count = len(text.split_spoken_segments(spoken))
        with self.assertRaises(HTTPException) as context:
            self._request(segment=count)
        self.assertEqual(context.exception.status_code, 400)
        with self.assertRaises(HTTPException) as context:
            self._request(segment=-1)
        self.assertEqual(context.exception.status_code, 400)
        self.assertEqual(self.calls, [])

    def test_segment_validation_happens_before_synthesis(self) -> None:
        with self.assertRaises(HTTPException) as context:
            self._request(engine="unknown", segment=0)
        self.assertEqual(context.exception.status_code, 400)
        self.assertEqual(self.calls, [])


if __name__ == "__main__":
    unittest.main()
