# ESP-Claw 回复展示与局域网语音播报

[English](README.md) | [简体中文](README.zh-CN.md)

独立项目，合并两个 ESP-Claw 配套组件：

- **回复展示 App**（`apps/reply_viewer/`）：运行在 ESP-Claw DATA 分区的 Lua App，在圆屏上显示最新一条 Agent 回复及对应提问。
- **局域网 Kokoro TTS**（`tools/lan_tts/`）：Docker 部署的 OpenAI 兼容 Kokoro ONNX 语音服务，在回复页位于前台时播报 Agent 回复和定时任务推送。

回复展示 App 无需重新编译固件，监听 IM/路由器事件、只保存最新回复，并通过 HTTP 调用局域网 TTS 服务。

## 目录结构

| 路径 | 用途 |
| --- | --- |
| `apps/reply_viewer/` | 回复展示 App、路由脚本、部署工具和说明文档 |
| `tools/lan_tts/` | Kokoro TTS FastAPI 服务、Docker 镜像和部署文件 |
| `tools/mcp_device/client.py` | `apps/reply_viewer/deploy.py` 使用的设备 MCP 客户端 |

各组件详细说明：

- [回复展示 App（中文）](apps/reply_viewer/README.zh-CN.md) /
  [Reply Page (English)](apps/reply_viewer/README.md)
- [局域网 Kokoro TTS](tools/lan_tts/README.md)

## 快速开始

### 1. 启动局域网 TTS 服务

```bash
cd tools/lan_tts
docker compose up -d --build
curl http://127.0.0.1:5000/health
```

首次启动会把 Kokoro v1.1-zh 模型、音色库和词表配置下载到 `lan_tts_kokoro` Docker 卷。服务监听 TCP `5000`；其他设备调用时需在主机防火墙放行入站连接。

### 2. 安装回复展示 App

在仓库根目录且设备可通过 Wi-Fi 访问时：

```bash
python apps/reply_viewer/deploy.py http://<device-ip>
python apps/reply_viewer/deploy.py http://<device-ip> --show "test reply"
python apps/reply_viewer/deploy.py http://<device-ip> --status
python apps/reply_viewer/deploy.py http://<device-ip> --remove
```

在设备 `<DATA>/reply_viewer/config.json`（设备存储根目录下通常为 `/fatfs/reply_viewer/config.json`）或 `launcher.json` 的 `args` 中配置 TTS 地址和音色，`config.json` 优先。

显示行为、触控翻页、电量指示、语音配置、服务端 API 与故障排查详见各组件 README。

## 要求

- ESP-Claw 固件提供路由器以及 `display`、`storage`、`time` Lua 模块；语音播报还需要 `audio`、`http`、`thread` 和 `gpio` 模块。
- 局域网主机安装 Docker，用于运行 Kokoro TTS 服务。
- 设备存在 `/system/fonts/NotoSansSC-Regular-sub.ttf` 字体以显示中文。

## 许可证

Apache License 2.0，详见 [LICENSE](LICENSE)。
