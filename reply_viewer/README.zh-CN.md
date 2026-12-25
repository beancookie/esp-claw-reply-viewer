# 回复展示页

[English](README.md) | [简体中文](README.zh-CN.md)

独立的 ESP-Claw DATA 区 App，在设备屏幕上显示来自 IM 的最新 Agent 回复，并在新回复到达时自动打开。顶部栏显示产生该回复的用户提问单行预览；点击可查看完整提问。安装无需修改或重新编译固件；它位于设备可写 App 根目录，只新增三条路由规则。

## 行为

- 一次只显示一条回复：每个完成的 Agent 文本回复都会替换上一条并将页面重置到第 1 页，不保留历史列表。
- 路由规则 `reply_viewer_question` 在 `im_any_message_agent` 之前匹配入站 IM 文本消息，按通道和会话保存去除首尾空白后的提问。IM 会话包装（`<message ...>...</message>`）会被去掉并解码 XML 实体，因此保存的是实际用户文本；同一会话只保留最新提问，后续提问会覆盖旧值。该规则不消费事件，Agent 仍会收到消息。
- 路由规则 `reply_viewer_relay` 匹配 Agent 的 `out_message` 事件且 `content_type = text`，因此权限提示和错误通知不会替换显示中的回复。它会将回复与同一通道和会话的待配对提问绑定，并在默认 IM 投递规则之前运行且不消费事件，因此 IM 消息仍正常发送。
- 自动打开：保存回复后，relay 会检查 `app.list()`。仅当没有其他前台 App 运行时才启动本 App；若其他前台 App 占用屏幕，回复会等待，并在下次打开本页面时显示，绝不打断其他 App。
- 开机自动启动：路由规则 `reply_viewer_startup` 匹配固件的启动完成事件（`source = app`、`event_type = startup`、`event_key = boot_completed`），执行 `scripts/autostart.lua`，以 `replace = true` 启动本 App，使设备每次开机后自动进入回复页而不是停留在启动器主屏。
- 页面每 400 ms 检查是否有更新的已保存回复，因此运行中的页面会原地刷新。
- 页面不会自动轮播，旧的 `page_interval_ms` 配置会被忽略。当前回复正在语音播报时，回复页按已播报字符进度跟随翻页，并最多跟随到 `tts_max_chars` 限制的已播文字范围。展开提问时停在提问自己的页面，不跟随翻页；返回回复时再按当前播报进度定位。手动翻动回复页后，当前回复暂停跟随，直到下一条回复到达。
- 定时任务或本地脚本自行发送 IM 消息后，可以在发送成功后加载共享通知模块，将同一内容同步到页面：

  ```lua
  package.path = "/fatfs/apps/reply_viewer/scripts/?.lua;" .. package.path
  require("notify").push(message, nil, "定时任务：热点速递")
  ```

  第二个参数为用户提问（或 `nil`）；可选的第三个参数是顶部栏显示的来源标签。页面更新失败不应中断脚本自身的 IM 发送。
- 顶部栏直接显示提问文本本身，按标题区域实测像素宽度截断并追加省略号。点击顶部栏在正文区域显示完整提问；长提问按圆屏逐行宽度换行并使用相同翻页控件分页。再次点击顶部栏返回回复。没有提问时显示来源标签（例如定时任务名称）；两者都没有时显示静态标题。
- 回复上限为 24 KiB UTF-8，提问上限为 8 KiB，超出部分在 UTF-8 码点边界截断；完整已保存文本仍可通过分页阅读。超过路由 64 KiB action 负载上限的回复不会显示。
- 圆形屏幕按每行文字所在高度的可见区域弦宽排版：靠近圆形顶部和底部的行较短，中间行可用宽度更大，且圆屏文字水平居中。矩形和圆角屏保留左对齐文字，并限制在可见范围内。
- 语音播报：当本页面处于前台时，通过局域网 TTS 服务（默认 Edge TTS，可选 Kokoro）播报最新 Agent 回复和定时任务推送；不播报用户提问。页面把原始回复文本和可选来源标签发送给服务，由服务端清理 Markdown、代码块、链接和控制字符，先播报来源标签（例如 `定时任务：热点速递`）再播正文，默认将正文限制在 300 字以内、尽量在标点处收尾，并把完整播报文本切分为按标点切分的短分段。设备端在第一个分段到达后立即开始播放，当前分段播放时最多保留一个预取下一段并按顺序交给同一个复用的播放器，仍完整播报整条回复。在 PSRAM 设备上，当前分段和预取分段的 MP3 音频缓存于固件的 `/ramfs` 内存文件系统（512 KiB，重启清空）；不可用时回退到 `<DATA>/reply_viewer/tts/`。服务端会并发预合成同一条回复的后续分段并缓存在内存中，使后续分段请求快速返回。新回复会打断旧的合成或播放并清理排队分段。分段请求遇到网络错误或 HTTP 5xx 时重试一次，硬错误或 HTTP 4xx 则中止该回复。服务不可达、解码失败或缺少音频模块时仅记录日志并静默降级，页面保持可用。退出页面会停止播放、取消请求子任务并清理音频缓存，不会修改设备音量；下次打开页面时，尚未播报过的最新回复会补播一次。详见[语音播报](#语音播报)。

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

## 控制

| 操作 | 行为 |
| --- | --- |
| 点击顶部提问栏 | 显示完整提问；再次点击返回回复 |
| 点击左半屏或右滑 | 上一页 |
| 点击右半屏或左滑 | 下一页 |
| 长按屏幕约 0.6 秒 | 从头重播当前回复的语音；不影响翻页或提问视图 |

长按约 0.6 秒会从头重播当前回复的语音；若正在播放会先中断再从头开始，展开提问时同样有效，空回复或关闭播报时无动作。回复页除此之外只在语音播报时跟随进度翻页。页脚显示当前回复或提问视图的 `页码 / 总页数`。当主板在 I2C 端口 0、地址 `0x55` 提供 BQ27220 电量计时，页脚还会显示电池图标和电量百分比，每 5 秒刷新一次；电量不高于 20% 时转为红色，读取失败时自动隐藏。当电量计报告的充电电流高于 +5 mA 时，电池框内显示闪电标志代替电量填充；电流降至 +2 mA 或以下（包括充满）后恢复普通填充图标。系统退出手势（从底部边缘上滑）也会关闭 App。空状态会说明回复如何显示。

## 电量显示

电量显示默认开启。可在 `<DATA>/reply_viewer/config.json` 中配置：

```json
{"battery_show": true, "battery_interval_ms": 5000}
```

`launcher.json` 的 `args` 也支持相同键名。`battery_show` 必须为布尔值；`battery_interval_ms` 限制在 `1000..600000` 毫秒。`config.json` 优先于 `args`，配置在页面打开以及每次新回复到达时重新读取。

## 语音播报

语音播报使用 [`tts`](../tts/README.zh-CN.md) 中的局域网 TTS 服务，通过 Docker 部署在同一局域网的本机或服务器上；服务端默认使用 Edge TTS，也可切换为离线 Kokoro。Edge 播报时，页面在 Lua 子任务中分段请求 `POST /v1/audio/speech`，第一段到达后立即通过复用的 `audio.player` 播放，当前分段播放期间最多预取一个下一分段，并把就绪分段放入有序 FIFO 队列依次播放；请求和下载不会阻塞页面绘制、翻页或电量刷新。这样可降低首音延迟和单个文件传输大小，同时不丢失任何播报内容。

- 播报范围：完成的 Agent 文本回复以及通过 `notify.push` 推送的消息；仅页面在前台显示时播报。若其他前台 App 占用屏幕，回复只保存不抢占，下次打开本页面时对尚未播报的最新回复播报一次。
- 新回复会打断正在进行的合成或播放并清理其排队分段，只播报最新一条；不播报用户提问。
- 文本预处理全部在服务端完成：服务清理 Markdown 标记、代码块、链接、裸 URL 和控制字符并合并空白，有来源标签时先播标签再播正文，正文默认限制为 `tts_max_chars`（默认 300 字），超出时尽量在预算内的句末或词边界处收尾。随后服务把完整清理/截断后的播报文本按标点切分为有序分段（首段约 30 字，后续约 55 字）。设备端不清理、截断或切分回复文本，只发送原始文本和分段序号并播放返回的音频。设备把当前分段和一个预取分段缓存在固件提供的 PSRAM `/ramfs` 中（MP3）；没有 `/ramfs` 时按 `tts_format` 缓存在 `<DATA>/reply_viewer/tts/`。若服务不返回分段响应头，设备按完整单文件处理，因此旧服务仍可兼容。
- 显式配置 `"tts_engine": "kokoro"`（或 `"tts_segment": false`）会保留原来的单次整段请求路径，避免离线合成较慢时产生段间空白，同时仍完整播报回复。
- 分段队列与播放器复用：控制器在整条回复期间只保留一个 `audio.player`，从有序 FIFO 队列依次送入分段。只有第一段就绪时才创建播放器，后续分段（包括下一段尚未到达、需要等待之后再播的情况）始终复用同一播放器，仅在整条回复播完、失败或被新回复打断时关闭。当前分段播放期间队列最多保存一个预取分段；若返回的分段索引或数量异常，会中止该回复而不是播放错误音频。下一分段失败时先重试一次，最终失败则中止回复。
- 文字翻页同步：当前回复播放时，页面根据 `X-Spoken-Chars` 和 `X-TTS-Total-Chars` 得到的已播报字符比例（旧服务缺少响应头时退化为按音频播放位置和分段序号估算），在当前回复已显示文字中定位并翻到对应页；定位范围最多到 `tts_max_chars`，因此被截断的长回复只会跟随实际播报的前缀。展开提问时不自动翻页，返回回复时按当前播报进度重新定位。用户手动翻动回复页后，本条回复暂停自动跟随，直到下一条回复到达。播报失败、关闭或已播报过的回复保持纯手动翻页。
- 功放使能：ESP-VoCat v1.0 硬件的功放使能脚是 GPIO4，而不是 v1.2 板级定义使用的 GPIO15。开始播放前控制器通过 `gpio` 模块将 GPIO4 拉高并占用该引脚，整条回复播放结束（以及页面关闭）后再次拉低 GPIO4，避免空闲 codec 噪声被继续放大。功放和 codec 静音状态在所有分段间保持连续。页面从不读取或修改 `audio.output_volume()`，音量完全由设备端固件控制，并跟随设备上的音量调整。播放结束后页面停留期间还会静音 codec 输出，下次播放前解除静音，页面关闭时恢复之前的静音状态；若模块不可用或引脚无法占用，只记录一次日志并继续播放。
- 分段请求遇到网络错误和 HTTP 5xx 会短暂延迟后重试一次；硬错误和 HTTP 4xx 则中止回复。预取分段失败重试期间，当前播放分段会先播完；若最终失败，则清理该回复且不写入已播标记。
- 只有最后一个分段完整播放结束后才写入已播标记；合成或播放失败的回复可在下次打开页面时重试。
- 任何失败（服务不可达、HTTP 错误、解码错误、缺少 `audio`、`gpio` 或 `thread` 模块）只记录一行日志，不影响页面其他功能。

可在 `<DATA>/reply_viewer/config.json` 中配置；`launcher.json` 的 `args` 支持相同键名，`config.json` 优先于 `args`：

```json
{
  "tts_enabled": true,
  "tts_url": "http://172.16.1.14:5000/v1/audio/speech",
  "tts_engine": "",
  "tts_voice": "",
  "tts_format": "wav",
  "tts_speed": 1.0,
  "tts_max_chars": 300,
  "tts_timeout_ms": 90000,
  "tts_segment": true,
  "tts_api_key": ""
}
```

| 键名 | 默认值 | 说明 |
| --- | --- | --- |
| `tts_enabled` | `true` | 布尔值；设为 `false` 关闭播报 |
| `tts_url` | `http://172.16.1.14:5000/v1/audio/speech` | OpenAI 兼容语音接口；主机需通过 `search_http_allowlist` |
| `tts_engine` | 空 | 可选的引擎覆盖：`edge` 或 `kokoro`；空、`auto` 或 `server` 表示跟随服务端默认（`edge`） |
| `tts_voice` | 空 | 音色名；空表示使用所选引擎的服务端默认音色（Edge `zh-CN-XiaoxiaoNeural`，Kokoro `zf_001`）。Edge 使用微软音色名，例如 `zh-CN-XiaoxiaoNeural`、`zh-CN-YunxiNeural`；Kokoro 使用音色库 ID，例如 `zf_001`、`zm_010`；旧的 `zh_CN-huayan-medium` 会映射到服务端默认音色 |
| `tts_model` | `tts-1` | 请求中的 `model` 字段 |
| `tts_format` | `wav` | 请求的音频格式，`wav` 或 `mp3`，用于单次完整音频请求以及没有 `/ramfs` 时的分段播放。固件提供 PSRAM `/ramfs` 时，分段播放始终把 MP3 分段下载到其中；全码率 WAV 分段可能超过 512 KiB 的 RAMFS 上限 |
| `tts_speed` | `1.0` | 传给局域网服务，限制在 `0.5..2.0` |
| `tts_max_chars` | `300` | 传给局域网服务的播报正文上限，`20..2000` 个 UTF-8 字符 |
| `tts_timeout_ms` | `90000` | 单个合成请求超时 `1000..120000` 毫秒 |
| `tts_segment` | `true` | 布尔值；请求并预取分段以渐进播放。设为 `false`（或将 `tts_engine` 固定为 `kokoro`）可回退为单次完整音频请求 |
| `tts_api_key` | 空 | 可选 Bearer 令牌 |

例如，仅为该页面固定使用 Kokoro 可配置 `"tts_engine": "kokoro", "tts_voice": "zf_001"`；使用 Edge 音色可配置 `"tts_engine": "edge", "tts_voice": "zh-CN-YunxiNeural"`。不配置 `tts_engine` 时跟随服务端 `TTS_ENGINE`；旧配置中的 `"tts_voice": "zf_001"` 在 Edge 下仍可使用，服务会将该 Kokoro 默认音色映射到 Edge 默认音色。若服务不支持可选的 `segment` 字段，可设置 `"tts_segment": false`。旧的 `tts_volume` 键会被忽略：播报使用设备当前系统音量，由固件和设备端音量设置控制。

页面在打开以及每次新回复到达时重新读取这些配置。子脚本 `scripts/tts_worker.lua` 负责把某个分段的原始文本、标签和请求参数发送给服务，解析分段响应头并下载音频；文本清理、标签拼接、截断、分段、并行预合成缓存和语音合成都由 `tts` 服务完成。父页面轮询子任务与复用的单个播放器状态，不阻塞主循环。分段音频只是临时缓存：在 PSRAM 设备上最多两个 MP3 分段文件（当前播放文件和一个预取文件）位于 `/ramfs` 并在重启后清空；没有 `/ramfs` 时位于 `<DATA>/reply_viewer/tts/`。页面打开及播放结束后会清理两个位置的残留文件。

## 要求

- 支持触摸输入的显示屏，分辨率至少 160x160。布局通过 `display_shape` 库适配矩形、圆角及圆形屏幕。
- `display` Lua 模块和路由器。IM 集成必须发布入站文本 `message` 事件和 Agent `out_message` 事件（与投递规则所消费的事件相同）。
- 语音播报需要包含 `player` 的 `audio` 模块（直接支持 WAV 播放；使用 MP3 时还需要 `mp3` 解码器）、`thread` 与 `http` Lua 模块、ESP-VoCat v1.0 上用于功放使能的 `gpio` 模块，并且 `search_http_allowlist` 允许访问局域网 TTS 主机（`*` 或 `172.16.1.*`）。若固件提供 PSRAM `/ramfs`，分段缓存会自动使用它，否则回退到 DATA 目录。缺少这些能力时页面仍可正常显示。
- 中文显示需要 `/system/fonts/NotoSansSC-Regular-sub.ttf`。缺少时页面回退到内置 ASCII 字体，并将标签切换为英文。

## 安装与维护

在仓库根目录且设备可通过 Wi-Fi 访问时：

```bash
python deploy/http_deploy.py http://<device-ip>
python deploy/http_deploy.py http://<device-ip> --status
python deploy/http_deploy.py http://<device-ip> --stop
python deploy/http_deploy.py http://<device-ip> --start
```

- 默认运行会先停止正在运行的页面，把包文件上传到 `/apps/reply_viewer`，然后将 `reply_viewer_relay` 放在 `agent_out_message` 之前、`reply_viewer_question` 放在 `im_any_message_agent` 之前，并安装匹配启动完成事件的 `reply_viewer_startup`（位置偏移时会修复），最后校验并启动页面。
- `--no-rule` 跳过安装路由规则；`--no-start` 只安装文件，不启动页面。
- `--status` 报告 App、全部三条路由规则、已存回复及其提问/标签附属文件和 stop 标记。
- `--stop` 在 `--stop-timeout` 时限内（默认 25 秒）关闭运行中的页面；`--start` 校验并启动已安装页面。
- 重新安装会更新已安装副本，不删除已存回复和配置。运行中的 App 会阻止安装，因此辅助脚本会先通过 `stop` 标记关闭页面；若页面未退出，请在设备上关闭。部署期间创建的临时自动化规则、调度任务、脚本和结果文件会在结束后清理。

## 文件

| 路径 | 用途 |
| --- | --- |
| `scripts/main.lua` | 页面绘制、按圆弦宽换行、提问预览/展开、分页、输入处理和轮询 |
| `scripts/reply_store.lua` | 回复和提问存储、待配对提问及 stop 标记 |
| `scripts/question.lua` | 路由规则动作：保存最新入站用户提问 |
| `scripts/relay.lua` | 路由规则动作：将回复与提问绑定并推送页面 |
| `scripts/autostart.lua` | 路由规则动作：设备启动完成后打开本页面 |
| `scripts/notify.lua` | Agent 回复与脚本推送共用的保存和自动打开通知模块 |
| `scripts/battery.lua` | 页脚电量与充电状态检测使用的 BQ27220 电量计读取模块 |
| `scripts/tts.lua` | 播报配置、有序分段队列与单播放器复用、功放使能、codec 静音与已播标记 |
| `scripts/tts_worker.lua` | 发送原始文本/标签/分段序号并通过 HTTP 下载单个合成分段的子任务 |
| `launcher.json` | 启动器清单（`foreground`、可见、可选默认参数） |
| `assets/icon.jpg` | 启动器图标 |

部署辅助代码统一放在 [`deploy/`](../deploy)，不混入 App 包。

回复保存在 `<DATA>/reply_viewer/replies/` 下，文件名为 `reply_<设备运行毫秒数的十六进制>.txt`，可选的对应 `question_<相同时间戳>.txt` 或 `label_<相同时间戳>.txt` 附属文件会先写入。每个文件先写为 `.part`，完整后才重命名，因此页面绝不会读到半写入文件。新回复提交后会清理旧回复和旧附属文件。待配对提问位于 `<DATA>/reply_viewer/pending/`，按通道和会话区分；同一会话的新提问会覆盖旧内容。可选字号覆盖配置位于同级的 `<DATA>/reply_viewer/config.json`，不属于 App 包。语音播报在固件提供 PSRAM `/ramfs` 时于其中最多保留两个 MP3 活动分段文件（播放中的音频和一个预取分段），没有 `/ramfs` 时回退到 `<DATA>/reply_viewer/tts/`，并在 `<DATA>/reply_viewer/tts_spoken` 记录最近一次完整播放的回复文件名。

## 说明

- 所有输入都来自 IM：App 不包含输入页面、不录音，也不直接访问 IM；语音播报只播报已保存的 Agent 回复和定时任务推送，绝不播报用户提问。所有对话仍在 IM 中。
- 发布过程中断电可能残留 `reply_*.txt.part` 或 `question_*.txt.part` 文件，它们永远不会被显示，也不影响后续回复。
- 规则保存在路由配置中，重启后仍然有效，启动规则会在每次开机后打开页面。数据重置也会删除 App，之后需重新运行 `deploy/http_deploy.py`。
