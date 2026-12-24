# ESP-Claw Reply Viewer

[English](README.md) | [简体中文](README.zh-CN.md)

A standalone project combining two ESP-Claw companion components:

- **Reply Page** (`reply_viewer/`) — an ESP-Claw DATA-area Lua App that
  shows the latest Agent reply and paired user question on a round screen.
- **LAN TTS (Edge TTS / Kokoro)** (`tts/`) — a Dockerized, OpenAI-compatible
  speech service that speaks Agent replies and scheduled-task pushes for the
  Reply Page. Edge TTS is the default online engine; Kokoro ONNX is available
  as an offline option. An optional segment API lets the Reply Page start
  speaking sooner, queue later chunks and reuse one player; the service
  pre-synthesizes those chunks in parallel and caches them in memory.

The Reply Page does not require a firmware rebuild. It listens to IM/router
events, opens automatically after device boot, stores only the latest reply,
and talks to the TTS service over HTTP while it is the foreground App.

## Project layout

| Path | Purpose |
| --- | --- |
| `reply_viewer/` | Reply Page App, router scripts and documentation |
| `deploy/` | Device deployment helper: HTTP control-plane deploy script and device helper Lua |
| `tts/` | LAN TTS FastAPI service (Edge TTS default, Kokoro optional), Docker image and deployment files |

Each component keeps its own detailed documentation:

- [Reply Page (English)](reply_viewer/README.md) /
  [Reply Page（中文）](reply_viewer/README.zh-CN.md)
- [LAN TTS (English)](tts/README.md) /
  [LAN TTS（中文）](tts/README.zh-CN.md)

## Quick start

### 1. Start the LAN TTS service

```bash
cd tts
docker compose up -d --build
curl http://127.0.0.1:5000/health
```

The service defaults to Edge TTS and needs outbound internet access to
Microsoft's speech service. Set `TTS_ENGINE: kokoro` in `tts/docker-compose.yml`
to use Kokoro instead; its first start downloads the Kokoro v1.1-zh model,
voice library and vocabulary config into the `tts_kokoro` Docker volume. The
service listens on TCP `5000`; allow inbound connections in the host firewall
when other devices on the LAN call it. The Reply Page requests short TTS
segments by default (disable with `"tts_segment": false`); callers that omit
the optional `segment` field still receive the complete audio in one response.

### 2. Install the Reply Page on the device

From the repository root, with the device reachable over Wi-Fi:

```bash
python deploy/http_deploy.py http://<device-ip>
python deploy/http_deploy.py http://<device-ip> --status
python deploy/http_deploy.py http://<device-ip> --stop
python deploy/http_deploy.py http://<device-ip> --start
```

Configure the TTS endpoint and voice in `<DATA>/reply_viewer/config.json`
(for example `/fatfs/reply_viewer/config.json` on the device) or in
`launcher.json` arguments. `config.json` takes priority.

See the component READMEs for display behavior, controls, battery indicator,
voice configuration, API details and troubleshooting.

## Requirements

- An ESP-Claw firmware build exposing the router, `display`, `storage`, `time`
  Lua modules plus `audio`, `http`, `thread` and `gpio` for voice playback.
- Docker on a LAN host for the TTS service, with outbound HTTPS access for Edge
  TTS (or internet access on first Kokoro start).
- A `/system/fonts/NotoSansSC-Regular-sub.ttf` font on the device for Chinese
  text.

## License

Apache License 2.0. See [LICENSE](LICENSE).
