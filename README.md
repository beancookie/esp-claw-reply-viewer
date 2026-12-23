# ESP-Claw Reply Viewer

[English](README.md) | [简体中文](README.zh-CN.md)

A standalone project combining two ESP-Claw companion components:

- **Reply Page** (`apps/reply_viewer/`) — an ESP-Claw DATA-area Lua App that
  shows the latest Agent reply and paired user question on a round screen.
- **LAN Kokoro TTS** (`tools/lan_tts/`) — a Dockerized, OpenAI-compatible
  Kokoro ONNX speech service that speaks Agent replies and scheduled-task pushes
  for the Reply Page.

The Reply Page does not require a firmware rebuild. It listens to IM/router
events, stores only the latest reply, and talks to the TTS service over HTTP
while it is the foreground App.

## Project layout

| Path | Purpose |
| --- | --- |
| `apps/reply_viewer/` | Reply Page App, router scripts, deployment helper and documentation |
| `tools/lan_tts/` | Kokoro TTS FastAPI service, Docker image and deployment files |
| `tools/mcp_device/client.py` | Device MCP client used by `apps/reply_viewer/deploy.py` |

Each component keeps its own detailed documentation:

- [Reply Page (English)](apps/reply_viewer/README.md) /
  [Reply Page（中文）](apps/reply_viewer/README.zh-CN.md)
- [LAN Kokoro TTS](tools/lan_tts/README.md)

## Quick start

### 1. Start the LAN TTS service

```bash
cd tools/lan_tts
docker compose up -d --build
curl http://127.0.0.1:5000/health
```

The first start downloads the Kokoro v1.1-zh model, voice library and
vocabulary config into the `lan_tts_kokoro` Docker volume. The service listens
on TCP `5000`; allow inbound connections in the host firewall when other devices
on the LAN call it.

### 2. Install the Reply Page on the device

From the repository root, with the device reachable over Wi-Fi:

```bash
python apps/reply_viewer/deploy.py http://<device-ip>
python apps/reply_viewer/deploy.py http://<device-ip> --show "test reply"
python apps/reply_viewer/deploy.py http://<device-ip> --status
python apps/reply_viewer/deploy.py http://<device-ip> --remove
```

Configure the TTS endpoint and voice in `<DATA>/reply_viewer/config.json`
(for example `/fatfs/reply_viewer/config.json` on the device) or in
`launcher.json` arguments. `config.json` takes priority.

See the component READMEs for display behavior, controls, battery indicator,
voice configuration, API details and troubleshooting.

## Requirements

- An ESP-Claw firmware build exposing the router, `display`, `storage`, `time`
  Lua modules plus `audio`, `http`, `thread` and `gpio` for voice playback.
- Docker on a LAN host for the Kokoro TTS service.
- A `/system/fonts/NotoSansSC-Regular-sub.ttf` font on the device for Chinese
  text.

## License

Apache License 2.0. See [LICENSE](LICENSE).
