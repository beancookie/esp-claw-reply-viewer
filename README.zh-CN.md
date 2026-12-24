# ESP-Claw 回复展示与局域网语音播报

[English](README.md) | [简体中文](README.zh-CN.md)

独立项目，合并两个 ESP-Claw 配套组件：

- **回复展示 App**（`reply_viewer/`）：运行在 ESP-Claw DATA 分区的 Lua App，在圆屏上显示最新一条 Agent 回复及对应提问。
- **局域网 TTS（Edge TTS / Kokoro）**（`tts/`）：Docker 部署的 OpenAI 兼容语音服务，默认使用在线 Edge TTS，也可切换为离线 Kokoro ONNX，在回复页位于前台时播报 Agent 回复和定时任务推送。服务提供可选的分段接口，回复页可更早开始播报、按队列播放并复用同一播放器，服务端会并行预合成后续分段并缓存在内存中，同时仍完整播报整条回复。

回复展示 App 无需重新编译固件，监听 IM/路由器事件，开机后自动进入回复页，只保存最新回复，并通过 HTTP 调用局域网 TTS 服务。

## 目录结构

| 路径 | 用途 |
| --- | --- |
| `reply_viewer/` | 回复展示 App、路由脚本和说明文档 |
| `deploy/` | 设备部署辅助代码：HTTP 控制面部署脚本和设备端辅助 Lua |
| `tts/` | 局域网 TTS FastAPI 服务（默认 Edge TTS，可选 Kokoro）、Docker 镜像和部署文件 |

各组件详细说明：

- [回复展示 App（中文）](reply_viewer/README.zh-CN.md) /
  [Reply Page (English)](reply_viewer/README.md)
- [局域网 TTS（中文）](tts/README.zh-CN.md) /
  [LAN TTS (English)](tts/README.md)

## 快速开始

### 1. 启动局域网 TTS 服务

```bash
cd tts
docker compose up -d --build
curl http://127.0.0.1:5000/health
```

服务默认使用 Edge TTS，需要主机能够访问微软在线语音服务。将 `tts/docker-compose.yml` 中的 `TTS_ENGINE` 改为 `kokoro` 可切换为 Kokoro；首次 Kokoro 启动会把 v1.1-zh 模型、音色库和词表配置下载到 `tts_kokoro` Docker 卷。服务监听 TCP `5000`；其他设备调用时需在主机防火墙放行入站连接。回复页默认按短分段请求语音（可通过 `"tts_segment": false` 关闭）；不传可选 `segment` 字段的调用方仍会一次收到完整音频。

### 2. 安装回复展示 App

在仓库根目录且设备可通过 Wi-Fi 访问时：

```bash
python deploy/http_deploy.py http://<device-ip>
python deploy/http_deploy.py http://<device-ip> --status
python deploy/http_deploy.py http://<device-ip> --stop
python deploy/http_deploy.py http://<device-ip> --start
```

在设备 `<DATA>/reply_viewer/config.json`（设备存储根目录下通常为 `/fatfs/reply_viewer/config.json`）或 `launcher.json` 的 `args` 中配置 TTS 地址和音色，`config.json` 优先。

显示行为、触控翻页、电量指示、语音配置、服务端 API 与故障排查详见各组件 README。

## 要求

- ESP-Claw 固件提供路由器以及 `display`、`storage`、`time` Lua 模块；语音播报还需要 `audio`、`http`、`thread` 和 `gpio` 模块。
- 局域网主机安装 Docker，用于运行 TTS 服务；Edge TTS 需能访问外网 HTTPS，Kokoro 首次启动也需联网下载模型。
- 设备存在 `/system/fonts/NotoSansSC-Regular-sub.ttf` 字体以显示中文。

## 许可证

Apache License 2.0，详见 [LICENSE](LICENSE)。
