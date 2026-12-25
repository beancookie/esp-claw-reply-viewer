# ESP-Claw TTS (Rust)

[English](README.md) | [简体中文](README.zh-CN.md)

A native Rust background TTS service for the ESP-Claw Reply Page. It uses
Microsoft Edge TTS only, keeps the existing OpenAI-compatible
`/v1/audio/speech` contract, and converts Edge's MP3 chunks to 16-bit mono
24 kHz WAV entirely in memory with pure Rust (Symphonia + hound). No Python,
Docker, ffmpeg or temporary audio files are needed.

## Features

- **Edge TTS only**: streams MP3 chunks from Edge TTS; transient websocket
  failures are retried automatically (up to 3 attempts).
- **WAV by default, MP3 optional**: `response_format: "wav"` returns WAV;
  `response_format: "mp3"` returns Edge's original MP3. Legacy voices
  (`zf_001`, `zh_CN-huayan-medium`) resolve to the configured default voice.
- **Segmented playback**: supports `segment`, `label`, and the legacy
  `X-TTS-Segment-*` / `X-TTS-Total-Chars` / `X-Spoken-Chars` response headers.
  Segments are de-duplicated in flight, prefetched concurrently with a configurable
  limit, and cached in memory with TTL + LRU eviction. Failed segments are not
  cached.
- **Admin console**: a built-in Chinese web UI and admin API at
  `http://<host>:5000` (Tailwind CSS 4 + DaisyUI 5, embedded in the binary),
  reachable from loopback and the LAN. The page is organized into tabs
  (Overview / Settings / Preview / Recent requests / Device) and embeds the
  device management page. Mutating admin requests require
  `X-Requested-With: esp-claw-tts` and a same-origin `Origin`; use it only on a
  trusted LAN.
- **Windows desktop integration**: tray icon, single-instance behavior,
  left click opens the admin page, tray menu can open the data folder, restart
  or exit. `--restart` replaces a running instance; optional autostart uses
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (disabled by default).
- **Local persistence**: settings and the latest 100 request records are
  stored in `tts.db` (SQLite); each record keeps the raw input text, request
  metadata and the synthesized audio file bytes. Rotating logs go to
  `logs/tts.log`.

## Build

Requires Rust 1.88+ (edition 2024) on Windows. `windres` (MinGW) is used by
`build.rs` to embed `assets/esp-claw-tts.ico`; if it is missing the build still
succeeds with the runtime icon fallback.

```powershell
cd tts_rs
cargo build --release
.\target\release\esp-claw-tts.exe
```

The frontend is already built and `web/styles.css` is committed, so `cargo
build` does not need Node. Only after editing `web/` or `tailwind.css`:

```powershell
npm ci
npm run build
```

Run checks:

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## Usage

```powershell
# Normal launch: tray icon + opens http://127.0.0.1:5000
.\target\release\esp-claw-tts.exe

# Background start without opening the browser, custom port/data folder
.\target\release\esp-claw-tts.exe --no-open --port 5000 --data-dir D:\tts-data

# Console debugging (attaches console output)
.\target\release\esp-claw-tts.exe --console --no-open
```

Options:

| Option | Description |
| --- | --- |
| `--console` | Attach to the parent console for debugging |
| `--no-open` | Do not open the admin page in the browser |
| `--port <PORT>` | Listen port, default `5000` |
| `--data-dir <DIR>` | Data directory, default `%LOCALAPPDATA%\esp-claw-tts\` |
| `--restart` | Ask an existing instance to exit before starting (internal) |

Default data directory layout:

- `tts.db` — SQLite settings and recent request records (raw input and TTS audio)
- `logs\tts.log` — rotating log (about 2 MiB per file)

## HTTP API

Binding is `0.0.0.0:<port>` so LAN devices and browsers can reach the service.
Mutating admin POSTs require `X-Requested-With: esp-claw-tts` and, when present,
an `Origin` matching the request host or a loopback origin; other cross-origin
requests are rejected with HTTP 403. Use the admin console only on a trusted
LAN.

| Endpoint | Access | Purpose |
| --- | --- | --- |
| `GET /health` | LAN + loopback | Health and capability info (`engine: "edge"`, `formats: ["mp3","wav"]`) |
| `POST /v1/audio/speech` | LAN + loopback | OpenAI-compatible speech synthesis |
| `GET /` | LAN + loopback | Embedded admin page |
| `GET /api/status`, `GET/POST /api/settings` | LAN + loopback | Runtime status, settings read/write |
| `GET /api/voices` | LAN + loopback | Edge voice catalog |
| `POST /api/test` | LAN + loopback | Admin audio preview |
| `GET /api/requests` | LAN + loopback | Recent request records (raw input and TTS audio metadata) |
| `GET /api/requests/{id}/audio` | LAN + loopback | Stored TTS audio file for a recent request |
| `POST /api/cache/reset` | LAN + loopback | Clear the segment cache |
| `GET/POST /api/autostart` | LAN + loopback | Read/update Windows autostart |
| `POST /api/open-data` | LAN + loopback | Open the data folder |
| `POST /api/restart`, `POST /api/shutdown` | LAN + loopback | Restart or stop the service |

Example synthesis request:

```powershell
$body = '{"input":"你好，这是语音播报测试。","response_format":"wav","label":"测试"}'
Invoke-WebRequest -UseBasicParsing -Method POST `
  -Uri http://127.0.0.1:5000/v1/audio/speech `
  -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes($body)) `
  -OutFile hello.wav
```

Request fields preserve the legacy contract: `input` (required, max 32 KiB
UTF-8), `response_format` (`wav` default, or `mp3`), `voice`, `speed`
(0.5–2.0), `max_chars` (20–2000, default 300), `segment`, `label`, `engine` /
`model` (`edge` only). Errors are JSON `{"detail":"..."}` (400/502/503).

For segmented playback, send `segment: 0`, `1`, ... until
`X-TTS-Segment-Count`; responses include `X-TTS-Segment-Index`,
`X-TTS-Segment-Count`, `X-TTS-Total-Chars`, `X-Audio-Format`, `X-TTS-Engine`,
`X-TTS-Voice`, `X-Spoken-Chars` and `Cache-Control: no-store`.

## Defaults and environment variables

Runtime defaults are read from the legacy environment variables on first run,
and can then be changed in the admin UI (persisted in SQLite):

| Variable | Default | Meaning |
| --- | --- | --- |
| `EDGE_DEFAULT_VOICE` | `zh-CN-XiaoxiaoNeural` | Default Edge voice |
| `EDGE_PROXY` | unset | Proxy URL mapped to `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` |
| `KOKORO_MAX_CHARS` | `300` | Default `max_chars` (20–2000) |
| `TTS_FIRST_SEGMENT_CHARS` | `30` | First segment length (10–300, <= normal segment length) |
| `TTS_SEGMENT_CHARS` | `55` | Normal segment length (20–300) |
| `TTS_EDGE_CONCURRENCY` | `3` | Max concurrent Edge syntheses (1–8) |
| `TTS_CACHE_TTL_S` | `120` | Segment cache idle TTL in seconds (5–3600) |
| `TTS_CACHE_MAX_BYTES` | `33554432` | Segment cache size cap (1 MiB–512 MiB) |
| `TTS_ENGINE` | `edge` | Accepted for compatibility; only `edge` is supported |

## Device configuration

On the ESP-Claw device, keep `/reply_viewer/config.json` TTS URL pointing to this
host, for example `http://<LAN-IP>:5000/v1/audio/speech`, with `tts_format` set
to `"wav"` (default) or `"mp3"`.

## License

This component follows the repository license; see the root `LICENSE`.
