# 局域网 TTS（Edge TTS 与 Kokoro）

[English](README.md) | [简体中文](README.zh-CN.md)

供回复页语音播报使用的小型 OpenAI 兼容文本转语音服务。它接收原始回复文本和可选来源标签，清理 Markdown/代码/链接，拼接播报文本，并返回 WAV（默认）或 MP3 音频。WAV 是回复页首选格式，因为设备可直接播放；MP3 体积约为 WAV 的 1/6，在闪存空间有限或局域网传输较慢的设备上使用分段播放时推荐使用。可选的 `segment` 请求字段返回播报文本的一个确定性分块，使设备可以更早开始播报，并在前面的音频播放时预取后续分块；不传 `segment` 时，响应与之前一样返回完整音频。

Edge TTS 是默认引擎，通过微软 Edge 在线音色合成语音，因此 Docker 主机需要能够出站访问互联网。Kokoro ONNX v1.1-zh 仍作为离线引擎提供，其模型文件在首次使用时下载。服务在局域网内监听，供其他设备调用。

## API

| 方法 | 路径 | 用途 |
| --- | --- | --- |
| `GET` | `/health` | 就绪状态、当前默认引擎、默认音色、音色列表、采样率、默认正文上限、支持格式和可用引擎；默认引擎就绪前返回 `503` |
| `POST` | `/v1/audio/speech` | 清理文本、拼接标签/正文，并根据 OpenAI 风格的 JSON 请求体合成语音 |

请求体：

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

- `input` 是原始回复正文，必填，最大 32 KiB UTF-8。Markdown 标记、围栏代码、链接、裸 URL 和控制字符会被清理；空白合并为单个空格。请求中可包含换行和代码围栏，但不会被朗读。清理后为空时返回 `400`。
- `label` 是可选的来源标签，例如定时任务名称。它使用相同方式清理，截断到 80 个字符，作为前缀拼接到正文前；若末尾没有标点则补上 `。`。
- `max_chars` 限制清理后的正文，默认 `KOKORO_MAX_CHARS`（`300`），接受 `20..2000`。正文过长时，在预算至少 40% 之后的最后一个句子边界处截断，找不到句子边界则退到最后一个词边界；否则在字符上限处截断。
- `engine` 可选：`edge` 或 `kokoro`。省略时使用 `TTS_ENGINE`（默认 `edge`）；其他值返回 `400`。
- `voice` 默认使用所选引擎的默认音色：
  - Edge：`EDGE_DEFAULT_VOICE`（`zh-CN-XiaoxiaoNeural`）。音色名来自微软 Edge 音色列表，例如 `zh-CN-XiaoxiaoNeural` 或 `zh-CN-YunxiNeural`。
  - Kokoro：`KOKORO_DEFAULT_VOICE`（`zf_001`）。必须是 Kokoro v1.1-zh 音色库中的音色（例如 `zf_001`、`zm_010`、`af_maple`）。
  - 旧的 Piper id `zh_CN-huayan-medium` 会映射到所选引擎的默认音色。使用 Kokoro 默认音色 `zf_001` 的请求在 Edge 引擎下也会回退到 Edge 默认音色，因此切换服务端默认引擎后现有设备配置仍可继续工作。
- `response_format` 为 `wav`（默认）或 `mp3`；`speed` 为 `0.5..2.0`，会映射为 Edge 的百分比语速。
- `segment` 是可选的从 0 开始的整数。传入后，服务先清理、拼接并截断完整播报文本，再按标点确定性切分（首段约 30 字符，后续分段约 55 字符；见 `TTS_FIRST_SEGMENT_CHARS` 和 `TTS_SEGMENT_CHARS`）。对于 Edge 引擎，先合成请求的分块，同时在后台以受限并发合成同一回复的其余分块并缓存在内存中；之后对这些分块的请求会直接从缓存立即返回。缓存以完整清理文本、引擎、音色、语速和格式为键，按 TTL 或 LRU 字节上限过期。Kokoro 请求保持串行。分块按顺序保留完整文本，只去掉边界空白。负数或越界索引返回 `400`。省略 `segment` 时，与之前一样在单次响应中合成完整播报文本。
- `model` 为兼容性而接受，但会被忽略。
- 响应携带 `Content-Type: audio/mpeg` 或 `audio/wav`、`X-TTS-Engine`、`X-TTS-Voice`、`X-Audio-Format`，以及表示本次响应播报文本长度的 `X-Spoken-Chars`（使用 `segment` 时为该分段的长度）。分段响应还会携带 `X-TTS-Segment-Index`、`X-TTS-Segment-Count` 和 `X-TTS-Total-Chars`（完整播报文本长度）。

## 使用 Docker Compose 运行

在本目录执行：

```bash
docker compose up -d --build
docker compose logs -f
```

容器监听 `0.0.0.0:5000`。默认提供 Edge TTS，需要主机能够出站访问微软语音服务；在收到 Kokoro 请求之前不会下载 Kokoro 模型。在主机上检查：

```bash
curl http://127.0.0.1:5000/health
curl -X POST http://127.0.0.1:5000/v1/audio/speech \
  -H "Content-Type: application/json" \
  -d '{"input":"**你好**，这是一条测试消息。[链接](https://example.com)","label":"定时任务：热点速递","max_chars":300,"engine":"edge","voice":"zh-CN-XiaoxiaoNeural","response_format":"wav"}' \
  --output test.wav
```

若要把默认引擎改为 Kokoro，在 `docker-compose.yml` 中设置 `TTS_ENGINE: kokoro` 并重启服务。首次以 Kokoro 启动会把 v1.1-zh 模型、音色库和词表配置下载到 `tts_kokoro` 卷（约 330 MB）；之后模型文件可离线复用。Edge 不使用该卷。

局域网内其他 PC 使用时，将 `127.0.0.1` 替换为主机局域网地址（例如 `http://172.16.1.14:5000/health`），并在主机防火墙中允许入站 TCP 5000。回复页默认 `tts_url` 为 `http://172.16.1.14:5000/v1/audio/speech`；服务运行在另一台主机时，请在 `<DATA>/reply_viewer/config.json` 中修改。

## 环境变量

| 环境变量 | 默认值 | 用途 |
| --- | --- | --- |
| `TTS_ENGINE` | `edge` | 请求省略 `engine` 时的默认引擎：`edge` 或 `kokoro` |
| `EDGE_DEFAULT_VOICE` | `zh-CN-XiaoxiaoNeural` | Edge 请求省略 `voice` 时使用的 Edge 音色 |
| `EDGE_PROXY` | 空 | 可选的 Edge TTS HTTP 代理，例如 Docker Desktop 中宿主机代理监听回环地址时使用 `http://host.docker.internal:7897` |
| `KOKORO_MODEL_DIR` | `/data/kokoro` | 存放 Kokoro 模型、音色库和词表配置的目录 |
| `KOKORO_DEFAULT_VOICE` | `zf_001` | Kokoro 作为默认引擎时预加载的音色，也是 Kokoro 请求省略 `voice` 时使用的音色 |
| `KOKORO_MAX_CHARS` | `300` | 请求省略 `max_chars` 时的默认播报正文上限，限制在 `20..2000` |
| `TTS_FIRST_SEGMENT_CHARS` | `30` | 使用 `segment` 时第 0 段的目标最大字符数，限制在 `10..300`，且不超过 `TTS_SEGMENT_CHARS` |
| `TTS_SEGMENT_CHARS` | `55` | 使用 `segment` 时后续分段的目标最大字符数，限制在 `20..300` |
| `TTS_EDGE_CONCURRENCY` | `3` | Edge 合成任务最大并发数，限制在 `1..8` |
| `TTS_CACHE_TTL_S` | `120` | 内存分段缓存空闲 TTL，单位秒，限制在 `5..3600` |
| `TTS_CACHE_MAX_BYTES` | `33554432` | 内存分段缓存字节上限，限制在 `1 MiB..512 MiB`；最久未使用的条目优先淘汰 |
| `KOKORO_MODEL_URL` | `https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.1/kokoro-v1.1-zh.onnx` | ONNX 模型下载 URL |
| `KOKORO_VOICES_URL` | `https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.1/voices-v1.1-zh.bin` | 音色库下载 URL |
| `KOKORO_VOCAB_URL` | `https://hf-mirror.com/hexgrad/Kokoro-82M-v1.1-zh/raw/main/config.json` | 词表配置下载 URL |

镜像安装 `espeak-ng` 用于 Kokoro 音素转换，安装 `ffmpeg` 将 Edge TTS 原生的 MP3 输出转换为 WAV（带标准 WAV 头的 PCM）；Kokoro 可选的 MP3 编码使用进程内的 `lameenc`。默认引擎不可用时 `GET /health` 返回 `503`：Edge 在无法导入 `edge-tts` 包时不可用；Kokoro 在模型仍在下载或加载时不可用。Edge 使用微软在线音色，主机无法访问微软语音服务时合成返回 `502`。具体原因请查看 `docker compose logs`。

## 文件

| 路径 | 用途 |
| --- | --- |
| `server.py` | 轻量 ASGI 入口，导出 `tts_service.api:app` 供 `uvicorn server:app` 使用 |
| `tts_service/config.py` | 环境变量解析、各引擎默认值、限制以及缓存/并发设置 |
| `tts_service/text.py` | Markdown 清理、截断、播报文本拼接和确定性分段 |
| `tts_service/audio.py` | WAV/MP3 编码与转换辅助函数 |
| `tts_service/engines.py` | Edge TTS 合成以及 Kokoro 模型懒加载/合成 |
| `tts_service/segment_cache.py` | 带 TTL/LRU 淘汰、请求去重和受限并发预取的内存分段缓存 |
| `tts_service/api.py` | FastAPI 路由（`/health`、`/v1/audio/speech`）、请求校验、响应头和错误映射 |
| `test_server.py` | 标点切分、分段响应头/覆盖、缓存复用/过期、受限并发、失败重试和旧版整段音频行为的单元测试 |
| `requirements.txt` | 固定版本的 Python 依赖（`fastapi`、`uvicorn`、`kokoro-onnx`、`misaki[zh]`、`lameenc`、`edge-tts`） |
| `Dockerfile` | 包含系统包（`ffmpeg`、`espeak-ng`）、Python 依赖和应用代码的镜像 |
| `docker-compose.yml` | 暴露 TCP 5000 的单服务部署配置 |

可选的 Kokoro 卷保存 `kokoro-v1.1-zh.onnx`、`voices-v1.1-zh.bin` 和 `config.json`。完整模型约 330 MB，因此首次以 Kokoro 启动需要联网，并且预热时间比后续启动更长。

测试使用桩替代合成，无需网络访问：

```bash
docker compose up -d --build
docker compose cp test_server.py tts:/app/test_server.py
docker compose exec -T tts python -m unittest -v test_server
```

## 故障排查

- **端口 5000 已被占用**：停止冲突服务，或修改 `docker-compose.yml` 中的宿主机端口映射并同步更新 `tts_url`。
- **`502 Edge TTS synthesis failed`**：主机无法访问微软 Edge 语音服务，或音色名无效；确认可以出站访问 HTTPS 并检查服务日志。若直连被阻断或速度很慢，将 `EDGE_PROXY` 设置为可达的 HTTP 代理（写入 `tts/.env` 可让 Compose 自动加载，例如 `EDGE_PROXY=http://host.docker.internal:7897`）。
- **`/health` 返回 `503`**：默认引擎尚未就绪。Edge 请检查 `edge-tts` 是否已安装；Kokoro 可能仍在下载/加载模型，或主机无法访问模型、词表 URL。
- **`400 input has no speakable text`**：原始回复清理后只包含 Markdown、代码或 URL。
- **`400 invalid voice id`**：使用 Kokoro 时请选择 `/health` 列出的 Kokoro 音色，或使用旧版 `zh_CN-huayan-medium` 别名。
- **设备无法连接**：确认主机 IP、`0.0.0.0:5000` 映射、Windows 防火墙 TCP 5000 入站规则以及设备的 `search_http_allowlist`。
- **设备没有声音**：查看页面日志中的 `tts synth failed` 或 `tts play failed`；TTS 不可用时页面仍会继续显示回复。
- **合成缓慢或内存占用高**：Kokoro 默认在 CPU 上运行，初始模型加载会占用数百 MB 内存。可将 `KOKORO_MODEL_URL` 指向 fp16/int8 模型变体以减小占用。Edge TTS 不加载本地模型，但受网络延迟影响。
