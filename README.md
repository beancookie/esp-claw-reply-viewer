# ESP-Claw Reply Viewer

[English](README.md) | [简体中文](README.zh-CN.md)

A standalone project combining ESP-Claw companion components:

- **Reply Page** (`reply_viewer/`) — an ESP-Claw DATA-area Lua App that
  shows the latest Agent reply and paired user question on a round screen.
  Long-pressing the screen replays the current reply's voice from the start.
- **LAN TTS (Edge TTS)** (`tts_rs/`) — a native Rust/Windows background
  speech service that speaks Agent replies and scheduled-task pushes for the
  Reply Page. It is OpenAI-compatible, returns WAV by default (pure-Rust
  in-memory MP3-to-WAV decoding) or MP3 on request, and needs no Python,
  Docker or ffmpeg. An optional segment API lets the Reply Page start speaking
  sooner, queue later chunks and reuse one player; the service pre-synthesizes
  those chunks in parallel and caches them in memory. It also provides a
  LAN-accessible web admin console, tray icon, single-instance handling and
  optional Windows autostart.
- **CRM MCP Skill** (`crm_mcp/`) — a device DATA Skill for read-only CRM MCP
  queries. The Agent calls one Lua workflow that logs in on every request,
  injects `authorization` into the selected read-only CRM tool and redacts
  secrets from responses and errors.

The Reply Page does not require a firmware rebuild. It listens to IM/router
events, opens automatically after device boot, stores only the latest reply,
and talks to the TTS service over HTTP while it is the foreground App.

## Project layout

| Path | Purpose |
| --- | --- |
| `reply_viewer/` | Reply Page App, router scripts and documentation |
| `deploy/` | Device deployment and backup helpers: HTTP control-plane deploy/backup scripts and device helper Lua |
| `tts_rs/` | Native Rust LAN TTS service (Edge TTS, WAV/MP3, web admin console and Windows tray) |
| `crm_mcp/` | Device DATA Skill for read-only CRM MCP queries and its workflow script |

Each component keeps its own detailed documentation:

- [Reply Page (English)](reply_viewer/README.md) /
  [Reply Page（中文）](reply_viewer/README.zh-CN.md)
- [LAN TTS (English)](tts_rs/README.md) /
  [LAN TTS（中文）](tts_rs/README.zh-CN.md)
- [CRM MCP Skill (English)](crm_mcp/README.md) /
  [CRM MCP Skill（中文）](crm_mcp/README.zh-CN.md)

## Quick start

### 1. Start the LAN TTS service

On a Windows LAN host with Rust 1.88+:

```powershell
cd tts_rs
cargo build --release
.\target\release\esp-claw-tts.exe --no-open
curl http://127.0.0.1:5000/health
```

The service uses Edge TTS and needs outbound HTTPS access to Microsoft's
speech service. It listens on TCP `0.0.0.0:5000` by default, stores its SQLite
database and logs under `%LOCALAPPDATA%\esp-claw-tts\`, and opens the admin
console at `http://127.0.0.1:5000`. Allow inbound TCP `5000` in the host
firewall when other devices on the LAN call it. The admin page and admin API
are reachable from loopback and the LAN; mutating admin requests require
`X-Requested-With` and a same-origin `Origin`, so use the console only on a
trusted LAN. The Reply Page requests short TTS segments by default
(disable with `"tts_segment": false`); callers that omit the optional
`segment` field still receive the complete audio in one response.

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

### 3. Install the CRM MCP Skill on the device

The local OpenCode remote MCP server `crm-ext-mcp` points to
`https://saas-gateway.zhgcloud.com/crm-ext-mcp/mcp` and is configured under
`mcp.servers` with `type: "remote"`, `oauth: false` and
`protocol: "legacy"`. The device skill uses the `http` module to speak MCP
Streamable HTTP because the current firmware does not expose `mcp_client`.
Credentials stay on the device and are never printed or stored in the
repository:

```bash
python deploy/crm_skill_deploy.py http://<device-ip> --credentials <local-credentials-json>
python deploy/crm_skill_deploy.py http://<device-ip> --status
python deploy/crm_skill_deploy.py http://<device-ip> --verify
```

See [crm_mcp/README.md](crm_mcp/README.md) and
[crm_mcp/README.zh-CN.md](crm_mcp/README.zh-CN.md) for credential format,
security rules and usage.

### 4. Back up device data

With the device reachable over Wi-Fi:

```bash
python deploy/device_backup.py http://<device-ip>
python deploy/device_backup.py http://<device-ip> --output D:/esp-backups/before-ota
python deploy/device_backup.py http://<device-ip> --exclude /agent/transcript
```

The backup uses only read-only HTTP endpoints (`GET /api/files`,
`GET /files/...` and `GET /api/status`), creates no temporary rules or
schedules, and does not modify the device. It mirrors the FATFS DATA area into
`~/esp-claw-backups/<host>-<timestamp>/` by default, preserving the original
paths under `files/` and writing `manifest.json` with the device status,
directory list, file sizes and SHA-256 hashes. Use `--output` to choose another
directory and repeat `--exclude PATH` to skip files or directory subtrees.

`/crm_ext_mcp/credentials.json` is excluded by default. Passing
`--include-credentials` backs it up too and refuses to write into a Git working
tree; keep such backups private. The backup also contains Agent transcripts and
other private device data, so store it outside the repository.

## Requirements

- An ESP-Claw firmware build exposing the router, `display`, `storage`, `time`
  Lua modules plus `audio`, `http`, `thread` and `gpio` for voice playback.
- For the CRM MCP Skill: `http`, `json`, `storage` and `skill` Lua modules, a
  host allowlist permitting `saas-gateway.zhgcloud.com`, and HTTPS internet
  access to the CRM MCP gateway.
- Windows 10/11 LAN host for the TTS service, outbound HTTPS access for Edge
  TTS, and Rust 1.88+ when building from source (no Python, Docker or ffmpeg
  runtime required for the service itself).
- A `/system/fonts/NotoSansSC-Regular-sub.ttf` font on the device for Chinese
  text.

## License

Apache License 2.0. See [LICENSE](LICENSE).
