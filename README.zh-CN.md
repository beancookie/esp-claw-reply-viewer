# ESP-Claw 回复展示与局域网语音播报

[English](README.md) | [简体中文](README.zh-CN.md)

独立项目，合并三个 ESP-Claw 配套组件：

- **回复展示 App**（`reply_viewer/`）：运行在 ESP-Claw DATA 分区的 Lua App，在圆屏上显示最新一条 Agent 回复及对应提问；长按屏幕可从头重播当前回复语音。
- **局域网 TTS（Edge TTS）**（`tts_rs/`）：原生 Rust/Windows 后台语音服务，在回复页位于前台时播报 Agent 回复和定时任务推送。兼容 OpenAI 语音接口，默认返回 WAV（纯 Rust 内存中完成 MP3→WAV 解码），也可按请求返回 MP3，无需 Python、Docker 或 ffmpeg。服务提供可选的分段接口，回复页可更早开始播报、按队列播放并复用同一播放器，服务端会并行预合成后续分段并缓存在内存中，同时仍完整播报整条回复。另提供支持局域网访问的 Web 管理台、托盘图标、单实例运行和可选的 Windows 开机自启。
- **CRM MCP Skill**（`crm_mcp/`）：运行在设备 DATA 分区的 Skill，用于只读查询 CRM MCP 服务。Agent 通过 Lua 工作流每次自动登录、把 `authorization` 注入目标只读工具，并对响应和错误中的敏感信息进行脱敏。

回复展示 App 无需重新编译固件，监听 IM/路由器事件，开机后自动进入回复页，只保存最新回复，并通过 HTTP 调用局域网 TTS 服务。

## 目录结构

| 路径 | 用途 |
| --- | --- |
| `reply_viewer/` | 回复展示 App、路由脚本和说明文档 |
| `deploy/` | 设备部署与备份辅助代码：HTTP 控制面部署/备份脚本和设备端辅助 Lua |
| `tts_rs/` | 原生 Rust 局域网 TTS 服务（Edge TTS、WAV/MP3、Web 管理台和 Windows 托盘） |
| `crm_mcp/` | 设备端 CRM MCP 只读查询 Skill 及其工作流脚本 |

各组件详细说明：

- [回复展示 App（中文）](reply_viewer/README.zh-CN.md) /
  [Reply Page (English)](reply_viewer/README.md)
- [局域网 TTS（中文）](tts_rs/README.zh-CN.md) /
  [LAN TTS (English)](tts_rs/README.md)
- [CRM MCP Skill（中文）](crm_mcp/README.zh-CN.md) /
  [CRM MCP Skill (English)](crm_mcp/README.md)

## 快速开始

### 1. 启动局域网 TTS 服务

在安装 Rust 1.88+ 的 Windows 局域网主机上执行：

```powershell
cd tts_rs
cargo build --release
.\target\release\esp-claw-tts.exe --no-open
curl http://127.0.0.1:5000/health
```

服务使用 Edge TTS，需要主机能够访问微软在线语音服务的 HTTPS。默认监听
`0.0.0.0:5000`，SQLite 数据库和日志保存在 `%LOCALAPPDATA%\esp-claw-tts\`，管理台地址为
`http://127.0.0.1:5000`。其他设备调用时需在主机防火墙放行 TCP `5000` 入站连接。管理页面和管理
API 支持本机与局域网访问；管理写操作会校验 `X-Requested-With` 和同源 `Origin`，请仅在可信局域网中使用。回复页默认按短分段请求语音（可通过
`"tts_segment": false` 关闭）；不传可选 `segment` 字段的调用方仍会一次收到完整音频。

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

### 3. 在设备安装 CRM MCP Skill

本地 OpenCode 远程 MCP 服务 `crm-ext-mcp` 指向
`https://saas-gateway.zhgcloud.com/crm-ext-mcp/mcp`，配置在
`mcp.servers` 下，使用 `type: "remote"`、`oauth: false` 和
`protocol: "legacy"`。当前设备固件没有 `mcp_client` 模块，因此设备端 Skill
使用通用 `http` 模块实现 MCP Streamable HTTP。凭据只保存在设备本地，不会输出到
命令行或写入仓库：

```bash
python deploy/crm_skill_deploy.py http://<device-ip> --credentials <本地凭据JSON路径>
python deploy/crm_skill_deploy.py http://<device-ip> --status
python deploy/crm_skill_deploy.py http://<device-ip> --verify
```

凭据格式、安全规则和使用方式详见
[crm_mcp/README.zh-CN.md](crm_mcp/README.zh-CN.md) /
[crm_mcp/README.md](crm_mcp/README.md)。

### 4. 备份设备数据

设备可通过 Wi-Fi 访问时，在仓库根目录执行：

```bash
python deploy/device_backup.py http://<device-ip>
python deploy/device_backup.py http://<device-ip> --output D:/esp-backups/before-ota
python deploy/device_backup.py http://<device-ip> --exclude /agent/transcript
```

备份仅使用现有只读 HTTP 接口（`GET /api/files`、`GET /files/...` 和
`GET /api/status`），不会创建临时规则或调度任务，也不会修改设备数据。默认会把
FATFS DATA 区完整保存到 `~/esp-claw-backups/<设备地址>-<时间戳>/`，保留原始目录
并在 `files/` 下存放文件，同时生成 `manifest.json` 记录设备状态、目录列表、文件
大小和 SHA-256。可用 `--output` 指定其他目录，也可重复使用 `--exclude PATH`
排除文件或整个目录子树。

默认排除 `/crm_ext_mcp/credentials.json`。传入 `--include-credentials` 时才会备份
该凭据文件，并且脚本会拒绝把备份写入 Git 工作区；此类备份必须妥善保管。备份还
包含 Agent 历史会话等私有设备数据，请保存在仓库之外。

## 要求

- ESP-Claw 固件提供路由器以及 `display`、`storage`、`time` Lua 模块；语音播报还需要 `audio`、`http`、`thread` 和 `gpio` 模块。
- CRM MCP Skill 需要设备的 `http`、`json`、`storage` 和 `skill` Lua 模块，HTTP 主机白名单允许 `saas-gateway.zhgcloud.com`，并可 HTTPS 访问 CRM MCP 网关。
- Windows 10/11 局域网主机用于运行 TTS 服务，并需能够通过 HTTPS 访问 Edge TTS；从源码构建时需安装 Rust 1.88+（服务自身无需 Python、Docker 或 ffmpeg 运行时）。
- 设备存在 `/system/fonts/NotoSansSC-Regular-sub.ttf` 字体以显示中文。

## 许可证

Apache License 2.0，详见 [LICENSE](LICENSE)。
