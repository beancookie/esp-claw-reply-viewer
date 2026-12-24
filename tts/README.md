# LAN TTS (Edge TTS and Kokoro)

[English](README.md) | [简体中文](README.zh-CN.md)

Small OpenAI-compatible text-to-speech service for the reply page's voice
playback. It receives raw reply text and an optional source label, strips
Markdown/code/links, composes the spoken text, and returns WAV (default) or MP3
audio. WAV is the preferred format for the reply page because it plays directly
on the device; MP3 is about 6x smaller and is recommended when segmented
playback runs on devices with limited flash space or slow LAN transfers. An
optional `segment` request field returns one deterministic
chunk of the spoken text so the device can start speaking sooner and prefetch
later chunks while earlier audio plays; without `segment` the response is the
complete audio as before.

Edge TTS is the default engine and synthesizes speech with Microsoft Edge's
online voices, so the Docker host needs outbound internet access. Kokoro ONNX
v1.1-zh remains available as an offline engine; its model files are downloaded
on first use. The service listens on the LAN for other devices.

## API

| Method | Path | Purpose |
| --- | --- | --- |
| `GET` | `/health` | Readiness, active default engine, default voice, voice list, sample rate, default body limit, supported formats and available engines; returns `503` until the default engine is ready |
| `POST` | `/v1/audio/speech` | Clean text, compose label/body and synthesize speech from an OpenAI-style JSON body |

Request body:

```json
{
  "model": "tts-1",
  "input": "**你好**，这是一条测试消息。[详情](https://example.com)",
  "label": "定时任务：热点速递",
  "max_chars": 300,
  "engine": "edge",
  "voice": "zh-CN-XiaoxiaoNeural",
  "response_format": "wav",
  "speed": 1.0,
  "segment": 0
}
```

- `input` is the raw reply body, required, up to 32 KiB of UTF-8. Markdown
  markers, fenced code, links, bare URLs and control characters are stripped;
  whitespace is collapsed to single spaces. Newlines and code fences are
  accepted in the request and are not read aloud. A body that cleans to nothing
  returns `400`.
- `label` is an optional source label such as a scheduled task name. It is
  cleaned the same way, clipped to 80 characters, prefixed to the body, and
  gets a trailing `。` if it does not already end with punctuation.
- `max_chars` limits the cleaned body, defaulting to `KOKORO_MAX_CHARS` (`300`)
  and accepting `20..2000`. When the body is longer, it is cut at the last
  sentence boundary, or failing that the last word boundary, after at least 40%
  of the budget; otherwise it is cut at the character limit.
- `engine` is optional: `edge` or `kokoro`. When omitted it uses `TTS_ENGINE`
  (`edge` by default); any other value returns `400`.
- `voice` defaults to the selected engine's default voice:
  - Edge: `EDGE_DEFAULT_VOICE` (`zh-CN-XiaoxiaoNeural`). Names come from
    Microsoft Edge's voice list, for example `zh-CN-XiaoxiaoNeural` or
    `zh-CN-YunxiNeural`.
  - Kokoro: `KOKORO_DEFAULT_VOICE` (`zf_001`). It must name a voice in the
    Kokoro v1.1-zh voice library (for example `zf_001`, `zm_010`, `af_maple`).
  - The legacy Piper id `zh_CN-huayan-medium` maps to the default voice of the
    selected engine. A request using the Kokoro default `zf_001` with the Edge
    engine also falls back to the Edge default, so existing device configs keep
    working after switching the server default to Edge.
- `response_format` is `wav` (default) or `mp3`; `speed` is `0.5..2.0` and is
  mapped to Edge's percentage rate.
- `segment` is an optional zero-based integer. When present, the service first
  cleans, composes and truncates the full spoken text, then splits it
  deterministically at punctuation (first segment about 30 characters, later
  segments about 55 characters; see `TTS_FIRST_SEGMENT_CHARS` and
  `TTS_SEGMENT_CHARS`). For the Edge engine the requested chunk is synthesized
  first while the remaining chunks of the same reply are synthesized in the
  background with bounded concurrency and cached in memory; later requests for
  those chunks return immediately from the cache. The cache is keyed by the
  full cleaned text, engine, voice, speed and format, and expires by TTL or LRU
  byte limit. Kokoro requests remain serialized. Chunks keep the full text in
  order; only boundary whitespace is trimmed. A negative or out-of-range index
  returns `400`. When `segment` is omitted, the complete spoken text is
  synthesized in one response exactly as before.
- `model` is accepted for compatibility and ignored.
- Responses carry `Content-Type: audio/mpeg` or `audio/wav`, `X-TTS-Engine`,
  `X-TTS-Voice`, `X-Audio-Format`, and `X-Spoken-Chars` with the spoken text
  length of this response (the segment length when `segment` is used). Segment
  responses also carry `X-TTS-Segment-Index`, `X-TTS-Segment-Count` and
  `X-TTS-Total-Chars` (the full spoken text length).

## Run with Docker Compose

From this directory:

```bash
docker compose up -d --build
docker compose logs -f
```

The container listens on `0.0.0.0:5000`. By default it serves Edge TTS and
needs outbound HTTPS access to Microsoft's speech service; it does not download
the Kokoro model until a Kokoro request arrives. Check it from the host:

```bash
curl http://127.0.0.1:5000/health
curl -X POST http://127.0.0.1:5000/v1/audio/speech \
  -H "Content-Type: application/json" \
  -d '{"input":"**你好**，这是一条测试消息。[链接](https://example.com)","label":"定时任务：热点速递","max_chars":300,"engine":"edge","voice":"zh-CN-XiaoxiaoNeural","response_format":"wav"}' \
  --output test.wav
```

To make Kokoro the default instead, set `TTS_ENGINE: kokoro` in
`docker-compose.yml` and restart the service. The first Kokoro start downloads
the v1.1-zh model, voice library and vocabulary config into the `tts_kokoro`
volume (about 330 MB); the model files are then reused offline. Edge does not
use that volume.

For another PC on the LAN, replace `127.0.0.1` with the host's LAN address
(for example `http://172.16.1.14:5000/health`) and allow inbound TCP 5000 in the
host firewall. The reply page's default `tts_url` is
`http://172.16.1.14:5000/v1/audio/speech`; change it in
`<DATA>/reply_viewer/config.json` when the service runs on another host.

## Environment

| Variable | Default | Purpose |
| --- | --- | --- |
| `TTS_ENGINE` | `edge` | Default engine when a request omits `engine`: `edge` or `kokoro` |
| `EDGE_DEFAULT_VOICE` | `zh-CN-XiaoxiaoNeural` | Edge voice used when an Edge request omits `voice` |
| `EDGE_PROXY` | empty | Optional HTTP proxy for Edge TTS, for example `http://host.docker.internal:7897` from Docker Desktop when a host proxy listens on loopback |
| `KOKORO_MODEL_DIR` | `/data/kokoro` | Directory holding the Kokoro model, voice library and vocabulary config |
| `KOKORO_DEFAULT_VOICE` | `zf_001` | Kokoro voice preloaded when Kokoro is the default and used when a Kokoro request omits `voice` |
| `KOKORO_MAX_CHARS` | `300` | Default spoken body limit when a request omits `max_chars`, clamped to `20..2000` |
| `TTS_FIRST_SEGMENT_CHARS` | `30` | Target maximum characters of segment 0 when `segment` is used, clamped to `10..300` and capped by `TTS_SEGMENT_CHARS` |
| `TTS_SEGMENT_CHARS` | `55` | Target maximum characters of later segments when `segment` is used, clamped to `20..300` |
| `TTS_EDGE_CONCURRENCY` | `3` | Maximum concurrent Edge synthesis jobs, clamped to `1..8` |
| `TTS_CACHE_TTL_S` | `120` | In-memory segment cache idle TTL in seconds, clamped to `5..3600` |
| `TTS_CACHE_MAX_BYTES` | `33554432` | In-memory segment cache byte limit, clamped to `1 MiB..512 MiB`; least recently used entries are evicted first |
| `KOKORO_MODEL_URL` | `https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.1/kokoro-v1.1-zh.onnx` | Download URL for the ONNX model |
| `KOKORO_VOICES_URL` | `https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.1/voices-v1.1-zh.bin` | Download URL for the voice library |
| `KOKORO_VOCAB_URL` | `https://hf-mirror.com/hexgrad/Kokoro-82M-v1.1-zh/raw/main/config.json` | Download URL for the vocabulary config |

The image installs `espeak-ng` for Kokoro phonemization and `ffmpeg` to convert
Edge TTS's native MP3 output to WAV (PCM wrapped with a standard WAV header);
optional MP3 encoding for Kokoro uses `lameenc` in-process. `GET /health` returns `503` while the default engine is
not available: for Edge, when the `edge-tts` package cannot be imported; for
Kokoro, while the model is still downloading or loading. Edge uses online
Microsoft voices, so synthesis fails with `502` if the host cannot reach the
Microsoft speech service. Check `docker compose logs` for the reason.

## Files

| Path | Purpose |
| --- | --- |
| `server.py` | Thin ASGI entry point exporting `tts_service.api:app` for `uvicorn server:app` |
| `tts_service/config.py` | Environment variable parsing, engine defaults, limits and cache/concurrency settings |
| `tts_service/text.py` | Markdown cleanup, truncation, spoken-text composition and deterministic segmentation |
| `tts_service/audio.py` | WAV/MP3 encoding and conversion helpers |
| `tts_service/engines.py` | Edge TTS synthesis and lazy Kokoro model loading/synthesis |
| `tts_service/segment_cache.py` | In-memory segment cache with TTL/LRU eviction, request deduplication and bounded parallel prefetch |
| `tts_service/api.py` | FastAPI routes (`/health`, `/v1/audio/speech`), request validation, response headers and error mapping |
| `test_server.py` | Unit tests for punctuation splitting, segment headers/coverage, cache reuse/expiry, bounded concurrency, failure retry and legacy full-audio behavior |
| `requirements.txt` | Pinned Python dependencies (`fastapi`, `uvicorn`, `kokoro-onnx`, `misaki[zh]`, `lameenc`, `edge-tts`) |
| `Dockerfile` | Image with system packages (`ffmpeg`, `espeak-ng`), Python dependencies and the app |
| `docker-compose.yml` | Single-service deployment exposing TCP 5000 |

The optional Kokoro volume stores `kokoro-v1.1-zh.onnx`,
`voices-v1.1-zh.bin` and `config.json`. The complete model is about 330 MB, so
the first Kokoro start needs internet access and a longer warm-up than
subsequent starts.

The tests stub out synthesis and need no network access:

```bash
docker compose up -d --build
docker compose cp test_server.py tts:/app/test_server.py
docker compose exec -T tts python -m unittest -v test_server
```

## Troubleshooting

- **Port 5000 already in use**: stop the conflicting service or change the host
  port mapping in `docker-compose.yml` and update `tts_url`.
- **`502 Edge TTS synthesis failed`**: the host cannot reach Microsoft's Edge
  speech service or the voice name is invalid; confirm outbound HTTPS access
  and check the service logs. If direct access is blocked or slow, set
  `EDGE_PROXY` to a reachable HTTP proxy (put it in `tts/.env` to have Compose
  load it automatically, for example `EDGE_PROXY=http://host.docker.internal:7897`).
- **`503` on `/health`**: the default engine is not ready. For Edge, check that
  `edge-tts` installed; for Kokoro, the model is still downloading/loading or
  the host cannot reach the model or vocabulary URLs.
- **`400 input has no speakable text`**: the raw reply contained only Markdown,
  code or URLs after cleanup.
- **`400 invalid voice id`**: choose a Kokoro voice listed by `/health` when
  using Kokoro, or use the legacy `zh_CN-huayan-medium` alias.
- **Device cannot connect**: verify the host IP, `0.0.0.0:5000` mapping, Windows
  firewall inbound rule for TCP 5000 and the device's `search_http_allowlist`.
- **No speech on the device**: check the page log for `tts synth failed` or
  `tts play failed`; the page keeps displaying replies when TTS is down.
- **Slow synthesis or high memory use**: Kokoro runs on CPU by default; the
  initial model load uses several hundred MB of RAM. You can point
  `KOKORO_MODEL_URL` to the fp16/int8 model variant for a smaller footprint.
  Edge TTS does not load the local model but depends on network latency.
