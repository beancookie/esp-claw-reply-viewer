# 回复展示页

[English](README.md) | [简体中文](README.zh-CN.md)

独立的 ESP-Claw DATA 区 App，在设备屏幕上显示来自 IM 的最新 Agent 回复，并在新回复到达时自动打开。顶部栏显示产生该回复的用户提问单行预览；点击可查看完整提问。安装无需修改或重新编译固件；它位于设备可写 App 根目录，只新增两条路由规则。

## 行为

- 一次只显示一条回复：每个完成的 Agent 文本回复都会替换上一条并将页面重置到第 1 页，不保留历史列表。
- 路由规则 `reply_viewer_question` 在 `im_any_message_agent` 之前匹配入站 IM 文本消息，按通道和会话保存去除首尾空白后的提问。IM 会话包装（`<message ...>...</message>`）会被去掉并解码 XML 实体，因此保存的是实际用户文本；同一会话只保留最新提问，后续提问会覆盖旧值。该规则不消费事件，Agent 仍会收到消息。
- 路由规则 `reply_viewer_relay` 匹配 Agent 的 `out_message` 事件且 `content_type = text`，因此权限提示和错误通知不会替换显示中的回复。它会将回复与同一通道和会话的待配对提问绑定，并在默认 IM 投递规则之前运行且不消费事件，因此 IM 消息仍正常发送。
- 自动打开：保存回复后，relay 会检查 `app.list()`。仅当没有其他前台 App 运行时才启动本 App；若其他前台 App 占用屏幕，回复会等待，并在下次打开本页面时显示，绝不打断其他 App。
- 页面每 400 ms 检查是否有更新的已保存回复，因此运行中的页面会原地刷新。
- 当前回复或展开的提问超过一页时，页面每 10 秒自动翻到下一页，最后一页之后回到第一页；手动翻页会重新计时。
- 定时任务或本地脚本自行发送 IM 消息后，可以在发送成功后加载共享通知模块，将同一内容同步到页面：

  ```lua
  package.path = "/fatfs/apps/reply_viewer/scripts/?.lua;" .. package.path
  require("notify").push(message, nil, "定时任务：热点速递")
  ```

  第二个参数为用户提问（或 `nil`）；可选的第三个参数是顶部栏显示的来源标签。页面更新失败不应中断脚本自身的 IM 发送。
- 顶部栏直接显示提问文本本身，按标题区域实测像素宽度截断并追加省略号。点击顶部栏在正文区域显示完整提问；长提问按圆屏逐行宽度换行并使用相同翻页控件分页。再次点击顶部栏返回回复。没有提问时显示来源标签（例如定时任务名称）；两者都没有时显示静态标题。
- 回复上限为 24 KiB UTF-8，提问上限为 8 KiB，超出部分在 UTF-8 码点边界截断；完整已保存文本仍可通过分页阅读。超过路由 64 KiB action 负载上限的回复不会显示。
- 圆形屏幕按每行文字所在高度的可见区域弦宽排版：靠近圆形顶部和底部的行较短，中间行可用宽度更大，且圆屏文字水平居中。矩形和圆角屏保留左对齐文字，并限制在可见范围内。
- 语音播报：当本页面处于前台时，通过局域网 Kokoro TTS 服务播报最新 Agent 回复和定时任务推送；不播报用户提问。页面把原始回复文本和可选来源标签发送给服务，由服务端清理 Markdown、代码块、链接和控制字符，先播报来源标签（例如 `定时任务：热点速递`）再播正文，并默认将正文限制在 300 字以内、尽量在标点处收尾；设备端只请求、接收并播放生成的音频。新回复会打断旧的合成或播放。服务不可达、解码失败或缺少音频模块时仅记录日志并静默降级，页面保持可用。退出页面会停止播放、取消请求子任务、清理音频缓存并恢复原全局音量；下次打开页面时，尚未播报过的最新回复会补播一次。详见[语音播报](#语音播报)。

## 字号

正文在 `360x360` 屏幕默认 `30px`，并随屏幕短边缩放：屏幕越大字号越大，屏幕越小字号越小。字号在 360 屏上限制在 `16..48px`，在更小屏幕上限制在该屏可缩放的最大值。

无需重新构建 App 即可覆盖字号：

- 优先使用 `<DATA>/reply_viewer/config.json`：

  ```json
  {"font_size": 34}
  ```

  在设备存储根目录下即 `/fatfs/reply_viewer/config.json`。
- `launcher.json` 的 `args` 也可设置 `font_size`（例如 `"args": {"font_size": 34}`）；`config.json` 优先于 `args`，两者都未设置有效数字时使用自动字号。

页面打开以及每次新回复到达时都会读取配置，因此修改 `config.json` 后会在下一条回复生效，无需重启设备。顶部预览、页脚、行高和分页会按所选字号重新计算。

## 翻页间隔

当前回复或展开的提问超过一页时，默认每 10 秒自动翻页。可在同一个 `config.json` 中覆盖：

```json
{"page_interval_ms": 15000}
```

`launcher.json` 的 `args` 也支持 `page_interval_ms`；`config.json` 优先于 `args`，无效值会回退，数值限制在 `1000..600000` 毫秒。页面打开以及每次新回复到达时都会重新读取该间隔。

## 控制

| 操作 | 行为 |
| --- | --- |
| 点击顶部提问栏 | 显示完整提问；再次点击返回回复 |
| 点击左半屏或右滑 | 上一页 |
| 点击右半屏或左滑 | 下一页 |
| 等待 10 秒 | 下一页；最后一页之后回到第一页 |

页脚显示当前回复或提问视图的 `页码 / 总页数`。当主板在 I2C 端口 0、地址 `0x55` 提供 BQ27220 电量计时，页脚还会显示电池图标和电量百分比，每 5 秒刷新一次；电量不高于 20% 时转为红色，读取失败时自动隐藏。系统退出手势（从底部边缘上滑）也会关闭 App。空状态会说明回复如何显示。

## 电量显示

电量显示默认开启。可在 `<DATA>/reply_viewer/config.json` 中配置：

```json
{"battery_show": true, "battery_interval_ms": 5000}
```

`launcher.json` 的 `args` 也支持相同键名。`battery_show` 必须为布尔值；`battery_interval_ms` 限制在 `1000..600000` 毫秒。`config.json` 优先于 `args`，配置在页面打开以及每次新回复到达时重新读取。

## 语音播报

语音播报使用 [`tools/lan_tts`](../../tools/lan_tts/README.md) 中的局域网 Kokoro TTS 服务，通过 Docker 部署在同一局域网的本机或服务器上。页面在 Lua 子任务中把回复的原始文本、可选来源标签和播放参数发送到 `POST /v1/audio/speech`，因此下载过程不会阻塞页面绘制、翻页或电量刷新；下载完成后通过 `audio.player` 异步播放服务返回的 MP3（或 WAV）。

- 播报范围：完成的 Agent 文本回复以及通过 `notify.push` 推送的消息；仅页面在前台显示时播报。若其他前台 App 占用屏幕，回复只保存不抢占，下次打开本页面时对尚未播报的最新回复播报一次。
- 新回复会打断正在进行的合成或播放，只播报最新一条；不播报用户提问。
- 文本预处理全部在服务端完成：服务清理 Markdown 标记、代码块、链接、裸 URL 和控制字符并合并空白，有来源标签时先播标签再播正文，正文默认限制为 `tts_max_chars`（默认 300 字），超出时尽量在预算内的句末或词边界处收尾。设备端不清理或截断回复文本，只发送原始文本并接收、播放音频。
- 功放使能：ESP-VoCat v1.0 硬件的功放使能脚是 GPIO4，而不是 v1.2 板级定义使用的 GPIO15。开始播放前控制器通过 `gpio` 模块将 GPIO4 拉高并占用该引脚，页面关闭时释放；若模块不可用或引脚无法占用，只记录一次日志并继续播放。
- 只有播放完整结束后才写入已播标记；合成或播放失败的回复可在下次打开页面时重试。
- 任何失败（服务不可达、HTTP 错误、解码错误、缺少 `audio`、`gpio` 或 `thread` 模块）只记录一行日志，不影响页面其他功能。

可在 `<DATA>/reply_viewer/config.json` 中配置；`launcher.json` 的 `args` 支持相同键名，`config.json` 优先于 `args`：

```json
{
  "tts_enabled": true,
  "tts_url": "http://172.16.1.14:5000/v1/audio/speech",
  "tts_voice": "zf_001",
  "tts_format": "mp3",
  "tts_speed": 1.0,
  "tts_volume": 80,
  "tts_max_chars": 300,
  "tts_timeout_ms": 90000,
  "tts_api_key": ""
}
```

| 键名 | 默认值 | 说明 |
| --- | --- | --- |
| `tts_enabled` | `true` | 布尔值；设为 `false` 关闭播报 |
| `tts_url` | `http://172.16.1.14:5000/v1/audio/speech` | OpenAI 兼容语音接口；主机需通过 `search_http_allowlist` |
| `tts_voice` | `zf_001` | TTS 服务提供的 Kokoro 音色 ID（例如 `zf_001` 或 `zm_010`）；旧的 `zh_CN-huayan-medium` 会映射到服务默认音色 |
| `tts_model` | `tts-1` | 请求中的 `model` 字段 |
| `tts_format` | `mp3` | 请求的音频格式，`mp3` 或 `wav` |
| `tts_speed` | `1.0` | 传给局域网服务，限制在 `0.5..2.0` |
| `tts_volume` | `80` | 页面播报时的全局音量百分比 `0..100`，关闭页面时恢复原值 |
| `tts_max_chars` | `300` | 传给局域网服务的播报正文上限，`20..2000` 个 UTF-8 字符 |
| `tts_timeout_ms` | `90000` | 合成请求超时 `1000..120000` 毫秒 |
| `tts_api_key` | 空 | 可选 Bearer 令牌 |

页面在打开以及每次新回复到达时重新读取这些配置。子脚本 `scripts/tts_worker.lua` 负责把原始文本、标签和请求参数发送给服务并下载返回的音频；文本清理、标签拼接、截断和语音合成都由 `tools/lan_tts` 服务完成。父页面轮询子任务与播放器状态，不阻塞主循环。音频缓存位于 `<DATA>/reply_viewer/tts/`，只保留当前回复对应的文件。

## 要求

- 支持触摸输入的显示屏，分辨率至少 160x160。布局通过 `display_shape` 库适配矩形、圆角及圆形屏幕。
- `display` Lua 模块和路由器。IM 集成必须发布入站文本 `message` 事件和 Agent `out_message` 事件（与投递规则所消费的事件相同）。
- 语音播报需要包含 `player` 和 `mp3` 解码器的 `audio` 模块、`thread` 与 `http` Lua 模块、ESP-VoCat v1.0 上用于功放使能的 `gpio` 模块，并且 `search_http_allowlist` 允许访问局域网 TTS 主机（`*` 或 `172.16.1.*`）。缺少这些能力时页面仍可正常显示。
- 中文显示需要 `/system/fonts/NotoSansSC-Regular-sub.ttf`。缺少时页面回退到内置 ASCII 字体，并将标签切换为英文。

## 安装与维护

在仓库根目录且设备可通过 Wi-Fi 访问时：

```bash
python apps/reply_viewer/deploy.py http://<device-ip>
python apps/reply_viewer/deploy.py http://<device-ip> --show "test reply"
python apps/reply_viewer/deploy.py http://<device-ip> --status
python apps/reply_viewer/deploy.py http://<device-ip> --remove
```

- 默认运行会上传并安装包，然后将 `reply_viewer_relay` 放在 `agent_out_message` 之前、`reply_viewer_question` 放在 `im_any_message_agent` 之前（位置偏移时会修复）。
- `--show TEXT` 保存一条本地回复、打开页面并等待日志出现就绪信息（包含屏幕尺寸、形状、正文字号和每页行数），随后保持打开 `--wait` 秒（默认 10）。`--ready-timeout`（默认 10）限制等待时间；页面绘制失败时命令以非零退出。可用于不发送 IM 消息检查布局；加 `--no-rule` 跳过路由规则。
- `--status` 报告 App、两条规则位置、已存回复及其提问/标签附属文件和 stop 标记。
- `--remove` 停止页面，删除两条规则和 App，并删除 `<DATA>/reply_viewer/` 下的回复、提问及配置。
- 重新安装会更新已安装副本。运行中的 App 会阻止安装，因此 `deploy.py` 会先写入 `stop` 标记，最多等待 `--stop-timeout` 秒（默认 35）让页面退出，然后才上传新文件。若页面未退出，请在设备上关闭页面。

## 文件

| 路径 | 用途 |
| --- | --- |
| `scripts/main.lua` | 页面绘制、按圆弦宽换行、提问预览/展开、分页、输入处理和轮询 |
| `scripts/reply_store.lua` | 回复和提问存储、待配对提问及 stop 标记 |
| `scripts/question.lua` | 路由规则动作：保存最新入站用户提问 |
| `scripts/relay.lua` | 路由规则动作：将回复与提问绑定并推送页面 |
| `scripts/notify.lua` | Agent 回复与脚本推送共用的保存和自动打开通知模块 |
| `scripts/battery.lua` | 页脚电量指示使用的 BQ27220 电量计读取模块 |
| `scripts/tts.lua` | 播报配置、请求/播放状态、功放使能、音量与已播标记 |
| `scripts/tts_worker.lua` | 发送原始文本/标签并通过 HTTP 下载单个合成音频文件的子任务 |
| `deploy_helper.lua` | 设备端停止、显示、状态及规则操作 |
| `deploy.py` | MCP 安装、更新、测试和卸载入口 |
| `launcher.json` | 启动器清单（`foreground`、可见、可选默认参数） |
| `assets/icon.jpg` | 启动器图标 |

回复保存在 `<DATA>/reply_viewer/replies/` 下，文件名为 `reply_<设备运行毫秒数的十六进制>.txt`，可选的对应 `question_<相同时间戳>.txt` 或 `label_<相同时间戳>.txt` 附属文件会先写入。每个文件先写为 `.part`，完整后才重命名，因此页面绝不会读到半写入文件。新回复提交后会清理旧回复和旧附属文件。待配对提问位于 `<DATA>/reply_viewer/pending/`，按通道和会话区分；同一会话的新提问会覆盖旧内容。可选字号覆盖配置位于同级的 `<DATA>/reply_viewer/config.json`，不属于 App 包。语音播报只在 `<DATA>/reply_viewer/tts/` 保留当前音频文件，并在 `<DATA>/reply_viewer/tts_spoken` 记录最近一次完整播放的回复文件名。

## 说明

- 所有输入都来自 IM：App 不包含输入页面、不录音，也不直接访问 IM；语音播报只播报已保存的 Agent 回复和定时任务推送，绝不播报用户提问。所有对话仍在 IM 中。
- 发布过程中断电可能残留 `reply_*.txt.part` 或 `question_*.txt.part` 文件，它们永远不会被显示，也不影响后续回复。
- 规则保存在路由配置中，重启后仍然有效。数据重置也会删除 App，之后需重新运行 `deploy.py`。
