# LAN Kokoro TTS

Small OpenAI-compatible text-to-speech service for the reply page's voice
playback. It receives raw reply text and an optional source label, strips
Markdown/code/links, composes the spoken text, and returns WAV (default) or MP3
audio. WAV is the preferred format for the reply page because it plays directly
on the device. It runs Kokoro ONNX v1.1-zh in Docker, downloads the model files
on first start, and serves other devices on the LAN.

## API

| Method | Path | Purpose |
| --- | --- | --- |
| `GET` | `/health` | Readiness, engine, default voice, voice list, sample rate, default body limit and supported formats; returns `503` until the default voice is loaded |
| `POST` | `/v1/audio/speech` | Clean text, compose label/body and synthesize speech from an OpenAI-style JSON body |

Request body:

```json
{
  "model": "tts-1",
  "input": "**你好**，这是一条测试消息。[详情](https://example.com)",
  "label": "定时任务：热点速递",
  "max_chars": 300,
  "voice": "zf_001",
  "response_format": "wav",
  "speed": 1.0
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
- `voice` defaults to `KOKORO_DEFAULT_VOICE` (`zf_001`) and must name a voice
  in the Kokoro v1.1-zh voice library (for example `zf_001`, `zm_010`,
  `af_maple`). The legacy Piper id `zh_CN-huayan-medium` maps to the default
  voice for compatibility with existing device configuration.
- `response_format` is `wav` (default) or `mp3`; `speed` is `0.5..2.0`.
- `model` is accepted for compatibility and ignored.
- Responses carry `Content-Type: audio/mpeg` or `audio/wav`, `X-TTS-Voice`,
  `X-Audio-Format`, and `X-Spoken-Chars` with the final spoken text length.

## Run with Docker Compose

From this directory:

```bash
docker compose up -d --build
docker compose logs -f
```

The container listens on `0.0.0.0:5000` and stores the Kokoro model, voice
library and vocabulary config in the `tts_kokoro` volume. Check it from the
host:

```bash
curl http://127.0.0.1:5000/health
curl -X POST http://127.0.0.1:5000/v1/audio/speech \
  -H "Content-Type: application/json" \
  -d '{"input":"**你好**，这是一条测试消息。[链接](https://example.com)","label":"定时任务：热点速递","max_chars":300,"voice":"zf_001","response_format":"wav"}' \
  --output test.wav
```

For another PC on the LAN, replace `127.0.0.1` with the host's LAN address
(for example `http://172.16.1.14:5000/health`) and allow inbound TCP 5000 in the
host firewall. The reply page's default `tts_url` is
`http://172.16.1.14:5000/v1/audio/speech`; change it in
`<DATA>/reply_viewer/config.json` when the service runs on another host.

## Environment

| Variable | Default | Purpose |
| --- | --- | --- |
| `KOKORO_MODEL_DIR` | `/data/kokoro` | Directory holding the model, voice library and vocabulary config |
| `KOKORO_DEFAULT_VOICE` | `zf_001` | Voice preloaded at startup and used when a request omits `voice` |
| `KOKORO_MAX_CHARS` | `300` | Default spoken body limit when a request omits `max_chars`, clamped to `20..2000` |
| `KOKORO_MODEL_URL` | `https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.1/kokoro-v1.1-zh.onnx` | Download URL for the ONNX model |
| `KOKORO_VOICES_URL` | `https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.1/voices-v1.1-zh.bin` | Download URL for the voice library |
| `KOKORO_VOCAB_URL` | `https://hf-mirror.com/hexgrad/Kokoro-82M-v1.1-zh/raw/main/config.json` | Download URL for the vocabulary config |

The image installs `espeak-ng` for phonemization, returns WAV directly and
encodes optional MP3 in-process with `lameenc` (no `ffmpeg` required). The model
files are fetched once from the Kokoro ONNX release and vocabulary config URL,
written atomically into the volume, and reused offline. `GET /health` returns
`503` while the Kokoro engine is still downloading or loading; check
`docker compose logs` for the reason.

## Files

| Path | Purpose |
| --- | --- |
| `server.py` | FastAPI application implementing `/health`, text cleanup, Kokoro synthesis and `/v1/audio/speech` |
| `requirements.txt` | Pinned Python dependencies (`fastapi`, `uvicorn`, `kokoro-onnx`, `misaki[zh]`, `lameenc`) |
| `Dockerfile` | Image with system packages, Python dependencies and the app |
| `docker-compose.yml` | Single-service deployment exposing TCP 5000 |

The volume stores `kokoro-v1.1-zh.onnx`, `voices-v1.1-zh.bin` and `config.json`.
The complete model is about 330 MB, so the first start needs internet access and
a longer warm-up than subsequent starts.

## Troubleshooting

- **Port 5000 already in use**: stop the conflicting service or change the host
  port mapping in `docker-compose.yml` and update `tts_url`.
- **`503` on `/health`**: the model is still downloading or the host cannot
  reach the model or vocabulary URLs; follow the logs and confirm the container
  has internet access on first start.
- **`400 input has no speakable text`**: the raw reply contained only Markdown,
  code or URLs after cleanup.
- **`400 invalid voice id`**: choose a voice listed by `/health`, or use the
  legacy `zh_CN-huayan-medium` alias.
- **Device cannot connect**: verify the host IP, `0.0.0.0:5000` mapping, Windows
  firewall inbound rule for TCP 5000 and the device's `search_http_allowlist`.
- **No speech on the device**: check the page log for `tts synth failed` or
  `tts play failed`; the page keeps displaying replies when TTS is down.
- **Slow synthesis or high memory use**: Kokoro runs on CPU by default; the
  initial model load uses several hundred MB of RAM. You can point
  `KOKORO_MODEL_URL` to the fp16/int8 model variant for a smaller footprint.
