# ESP-Claw TTS（Rust 原生版）

[English](README.md) | [简体中文](README.zh-CN.md)

面向 ESP-Claw 回复页的原生 Rust 后台 TTS 服务。仅使用微软 Edge TTS，保持原有 OpenAI 兼容
`/v1/audio/speech` 协议，并用纯 Rust（Symphonia + hound）在内存中把 Edge 返回的 MP3 分片解码为
16-bit 单声道 24 kHz WAV。运行时不依赖 Python、Docker、ffmpeg，也不会写入临时音频文件。

## 功能

- **仅 Edge TTS**：流式接收 Edge 返回的 MP3 分片；遇到偶发 WebSocket 断开会自动重试（最多 3 次）。
- **默认 WAV，可选 MP3**：`response_format: "wav"` 返回 WAV，`"mp3"` 直接返回 Edge 原始 MP3；
  旧别名（`zf_001`、`zh_CN-huayan-medium`）会解析到当前配置的默认音色。
- **分段播报**：支持 `segment`、`label` 以及原有的 `X-TTS-Segment-*` /
  `X-TTS-Total-Chars` / `X-Spoken-Chars` 响应头。分段请求支持在途去重、按限制并发预取，以及带
  TTL + LRU 淘汰的内存缓存；失败的分段不会被缓存。
- **管理台**：内置中文 Web 管理页面和管理 API，地址 `http://<主机>:5000`
  （Tailwind CSS 4 + DaisyUI 5，已嵌入可执行文件），本机和局域网均可访问。页面按“概览 / 运行参数 /
  试听合成 / 最近请求 / 设备管理”多标签组织，并内嵌设备管理页面。管理写操作会校验
  `X-Requested-With: esp-claw-tts` 与同源 `Origin`，请仅在可信局域网中使用。
- **Windows 桌面集成**：系统托盘图标、单实例运行、左键打开管理页；托盘菜单可打开数据目录、重启或退出。
  支持 `--restart` 重启替换旧实例；可选开机自启写入
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`（默认关闭）。
- **本地持久化**：设置与最近 100 条请求记录保存在 `tts.db`（SQLite），请求记录包含文本原文、请求元数据
  以及 TTS 合成的音频文件内容；日志写入 `logs\tts.log` 并轮转。

## 构建

Windows 上需要 Rust 1.88+（edition 2024）。`build.rs` 使用 MinGW 的 `windres` 把
`assets/esp-claw-tts.ico` 嵌入 exe；找不到时构建仍会成功，托盘图标回退到外部 ico 或系统默认图标。

```powershell
cd tts_rs
cargo build --release
.\target\release\esp-claw-tts.exe
```

前端已预编译并提交了 `web/styles.css`，因此 `cargo build` 不需要 Node。仅修改 `web/` 或
`tailwind.css` 后才需要重新构建前端：

```powershell
npm ci
npm run build
```

检查命令：

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## 使用

```powershell
# 常规启动：托盘图标 + 自动打开 http://127.0.0.1:5000
.\target\release\esp-claw-tts.exe

# 后台启动，不打开浏览器，可指定端口和数据目录
.\target\release\esp-claw-tts.exe --no-open --port 5000 --data-dir D:\tts-data

# 控制台调试模式
.\target\release\esp-claw-tts.exe --console --no-open
```

参数：

| 参数 | 说明 |
| --- | --- |
| `--console` | 附加父控制台输出，便于调试 |
| `--no-open` | 启动时不自动打开管理页 |
| `--port <PORT>` | 监听端口，默认 `5000` |
| `--data-dir <DIR>` | 数据目录，默认 `%LOCALAPPDATA%\esp-claw-tts\` |
| `--restart` | 等待旧实例退出后启动（内部使用） |

默认数据目录内容：

- `tts.db`：SQLite 设置与最近请求记录（含文本原文与 TTS 音频）
- `logs\tts.log`：轮转日志（约 2 MiB/文件）

## HTTP 接口

服务默认绑定 `0.0.0.0:<port>`，方便局域网设备和浏览器访问。管理写操作需要
`X-Requested-With: esp-claw-tts`，并在携带 `Origin` 时要求其与请求 Host 同源（或为本机回环
Origin），其他跨站来源会返回 HTTP 403。请仅在可信局域网中使用管理台。

| 接口 | 访问范围 | 说明 |
| --- | --- | --- |
| `GET /health` | 局域网 + 本机 | 健康检查与能力信息（`engine: "edge"`，`formats: ["mp3","wav"]`） |
| `POST /v1/audio/speech` | 局域网 + 本机 | OpenAI 兼容语音合成 |
| `GET /` | 局域网 + 本机 | 内置管理页面 |
| `GET /api/status`、`GET/POST /api/settings` | 局域网 + 本机 | 运行状态、参数读取/保存 |
| `GET /api/voices` | 局域网 + 本机 | Edge 音色列表 |
| `POST /api/test` | 局域网 + 本机 | 管理台试听合成 |
| `GET /api/requests` | 局域网 + 本机 | 最近请求记录（含文本原文与 TTS 音频元数据） |
| `GET /api/requests/{id}/audio` | 局域网 + 本机 | 获取最近请求保存的 TTS 音频文件 |
| `POST /api/cache/reset` | 局域网 + 本机 | 清空分段缓存 |
| `GET/POST /api/autostart` | 局域网 + 本机 | 读取/修改 Windows 开机自启 |
| `POST /api/open-data` | 局域网 + 本机 | 打开数据目录 |
| `POST /api/restart`、`POST /api/shutdown` | 局域网 + 本机 | 重启或退出服务 |

合成示例：

```powershell
$body = '{"input":"你好，这是语音播报测试。","response_format":"wav","label":"测试"}'
Invoke-WebRequest -UseBasicParsing -Method POST `
  -Uri http://127.0.0.1:5000/v1/audio/speech `
  -ContentType 'application/json' -Body ([Text.Encoding]::UTF8.GetBytes($body)) `
  -OutFile hello.wav
```

请求字段兼容旧协议：`input`（必填，最多 32 KiB UTF-8）、`response_format`（默认 `wav`，或
`mp3`）、`voice`、`speed`（0.5–2.0）、`max_chars`（20–2000，默认 300）、`segment`、`label`、
`engine` / `model`（仅 `edge`）。错误统一为 JSON `{"detail":"..."}`（400/502/503）。

分段播报从 `segment: 0` 开始依次请求 `1`、`2`…直到 `X-TTS-Segment-Count`；响应头包含
`X-TTS-Segment-Index`、`X-TTS-Segment-Count`、`X-TTS-Total-Chars`、`X-Audio-Format`、
`X-TTS-Engine`、`X-TTS-Voice`、`X-Spoken-Chars` 以及 `Cache-Control: no-store`。

## 默认值与环境变量

首次运行时从旧版环境变量读取默认值，之后可在管理台修改并持久化到 SQLite：

| 环境变量 | 默认值 | 说明 |
| --- | --- | --- |
| `EDGE_DEFAULT_VOICE` | `zh-CN-XiaoxiaoNeural` | 默认 Edge 音色 |
| `EDGE_PROXY` | 未设置 | 代理地址，映射到 `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` |
| `KOKORO_MAX_CHARS` | `300` | 默认 `max_chars`（20–2000） |
| `TTS_FIRST_SEGMENT_CHARS` | `30` | 首段最大长度（10–300，且不大于普通分段长度） |
| `TTS_SEGMENT_CHARS` | `55` | 普通分段最大长度（20–300） |
| `TTS_EDGE_CONCURRENCY` | `3` | Edge 并发合成上限（1–8） |
| `TTS_CACHE_TTL_S` | `120` | 分段缓存闲置 TTL（秒，5–3600） |
| `TTS_CACHE_MAX_BYTES` | `33554432` | 分段缓存上限（1 MiB–512 MiB） |
| `TTS_ENGINE` | `edge` | 为兼容保留；仅支持 `edge` |

## 设备端配置

设备上的 `/reply_viewer/config.json` 将 TTS 地址指向本机局域网地址即可，例如
`http://<局域网IP>:5000/v1/audio/speech`，`tts_format` 保持 `"wav"`（默认）或 `"mp3"`。

## 许可证

本组件遵循仓库许可证，详见根目录 `LICENSE`。
