# Reply Page

[English](README.md) | [简体中文](README.zh-CN.md)

Standalone ESP-Claw DATA-area App that shows the latest Agent reply from IM on
the device screen and opens itself when a new reply arrives. The top bar shows a
one-line preview of the user question that produced the reply; tapping it shows
the full question. Installing it does not change or rebuild the firmware; it
lives in the device's writable App root and only adds two router rules.

## Behavior

- One reply at a time: every completed Agent text reply replaces the previous
  one and resets the page to page 1. No history list is kept.
- The router rule `reply_viewer_question` matches incoming IM text messages
  before `im_any_message_agent` and stores the trimmed question per channel and
  chat. IM session wrappers (`<message ...>...</message>`) are unwrapped and XML
  entities decoded, so the stored question is the actual user text. It does not
  consume the event, so the Agent still receives the message.
- The router rule `reply_viewer_relay` matches the Agent `out_message` event
  with `content_type = text`, so permission prompts and error notices do not
  replace the displayed reply. It pairs the reply with the pending question from
  the same channel and chat and runs before the default IM delivery rules
  without consuming the event, so the IM message itself is sent normally.
- Auto-open: after storing a reply the relay checks `app.list()`. It starts
  this App only when no other foreground App is running. If another foreground
  App owns the screen, the reply waits and appears the next time this page
  opens; the other App is never interrupted.
- The page polls for a newer stored reply every 400 ms, so a running page
  updates in place.
- When the active reply or expanded question spans multiple pages, the page
  advances to the next page every 10 seconds and wraps from the last page back
  to the first. Manual paging resets the timer.
- Scheduled tasks or local scripts that send their own IM message can mirror it
  on the page by loading the shared notifier after a successful send:

  ```lua
  package.path = "/fatfs/apps/reply_viewer/scripts/?.lua;" .. package.path
  require("notify").push(message, nil, "定时任务：热点速递")
  ```

  The second argument is the user question (or `nil`); the optional third
  argument is a source label shown in the top bar. A failing page update does
  not need to abort the script's own IM delivery.
- The top bar shows the question text itself, truncated to the measured header
  width with an ellipsis. Tap the top bar to open the full question in the
  content area; a long question is wrapped against the circular row widths and
  paged with the same page controls. Tap the top bar again to return to the
  reply. Replies without a question show their source label (for example a
  scheduled task name) and fall back to the static title when neither exists.
- Replies are capped at 24 KiB of UTF-8 and questions at 8 KiB; longer text is
  cut at a codepoint boundary. The full stored text remains readable through
  paging. A reply too large for the router's 64 KiB action payload is not shown.
- Circular panels use the visible-area chord width of each text row: lines
  near the top and bottom of the circle are shorter, middle lines use more of
  the screen, and circular-panel lines are centered horizontally. Rectangular
  and rounded panels keep left-aligned text inside their visible span.
- Voice playback: the latest Agent reply and scheduled-task pushes are spoken
  through the LAN Kokoro TTS service while this page is the foreground App. The
  user question is never spoken. The page sends the raw reply text and optional
  source label to the service, which strips Markdown, fenced code, links and
  control characters, speaks a label first (for example `定时任务：热点速递`),
  then the body, and caps the body at 300 characters by default, trimmed at
  punctuation when possible. The device only requests, receives and plays the
  resulting audio. A newer reply interrupts the current synthesis or playback.
  Failures, an unreachable service or missing audio support are logged and
  silently ignored by the page. Leaving the page stops playback, cancels the
  request job, removes cached audio and restores the previous global volume; on
  the next open, a latest reply that was never played is spoken once. See
  [Voice playback](#voice-playback).

## Font size

Body text defaults to `30px` on a `360x360` panel and scales with the shorter
screen side. Larger panels use larger text, smaller panels use smaller text.
The configured size is clamped to `16..48px` on a 360 panel and to the panel's
scalable maximum on smaller panels.

Override it without rebuilding the App:

- Prefer `<DATA>/reply_viewer/config.json`:

  ```json
  {"font_size": 34}
  ```

  On the device storage root this is `/fatfs/reply_viewer/config.json`.
- `launcher.json`'s `args` also accepts `font_size` (for example
  `"args": {"font_size": 34}`); `config.json` takes priority over `args`, and
  the automatic size is used when neither sets a valid number.

The configuration is read when the page opens and again whenever a new reply
arrives, so editing `config.json` takes effect on the next reply without
restarting the device. Header preview, footer, line height and page breaks are
recalculated for the chosen size.

## Page interval

When the active reply or expanded question spans multiple pages, the page
advances every 10 seconds by default. Override it in the same `config.json`:

```json
{"page_interval_ms": 15000}
```

`launcher.json`'s `args` also accepts `page_interval_ms`; `config.json` takes
priority over `args`, invalid values fall back, and the value is clamped to
`1000..600000` milliseconds. The interval is read when the page opens and again
whenever a new reply arrives.

## Controls

| Control | Action |
| --- | --- |
| Tap the top question bar | Show the full question; tap again to return to the reply |
| Tap the left half or swipe right | Previous page |
| Tap the right half or swipe left | Next page |
| Wait 10 seconds | Next page; wraps from the last page to the first |

The footer shows `page / pages` for the active reply or question view. When the
board exposes a BQ27220 fuel gauge on I2C port 0 address `0x55`, the footer also
shows a battery icon and percentage, refreshed every 5 seconds; it turns red at
20% or below and disappears if the gauge cannot be read. The system exit gesture
(swipe up from the bottom edge) also closes the App. The empty state explains how
replies appear.

## Battery indicator

Battery display is enabled by default. Override it in
`<DATA>/reply_viewer/config.json`:

```json
{"battery_show": true, "battery_interval_ms": 5000}
```

`launcher.json`'s `args` accepts the same keys. `battery_show` must be a
boolean; `battery_interval_ms` is clamped to `1000..600000` milliseconds.
`config.json` takes priority over `args`, and the settings are read when the
page opens and again whenever a new reply arrives.

## Voice playback

Voice playback uses the local Kokoro TTS service in
[`tts`](../tts/README.md), deployed with Docker on a PC
in the same LAN. The page sends each reply's raw text, optional source label
and playback options to `POST /v1/audio/speech` from a child Lua job so
downloading audio never blocks rendering, paging or battery updates, then plays
the returned WAV (or MP3) with `audio.player`.

- Scope: completed Agent text replies and messages pushed through
  `notify.push`. Only the foreground page speaks; if another App owns the
  screen the reply waits silently and is spoken when the page next opens.
- Each new reply interrupts pending synthesis or playback; only the newest
  reply is spoken. The user question is never spoken.
- The service owns text preparation: it strips Markdown markers, fenced code,
  links, bare URLs and control characters, collapses whitespace, speaks a
  source label first, and limits the body to `tts_max_chars` (300 by default)
  at the last sentence or word boundary inside the budget when one exists. The
  device does not clean or truncate reply text; it only sends the raw text and
  receives and plays the resulting audio.
- Speaker PA enable: ESP-VoCat v1.0 boards wire the amplifier enable to GPIO4,
  while the firmware v1.2 board definition uses GPIO15. Before playback the
  controller drives GPIO4 high through the `gpio` module and releases it when
  the page closes; if the module or pin is unavailable it logs once and keeps
  playing.
- The spoken marker is written only after playback finishes, so a reply that
  failed to synthesize or play can be retried when the page opens again.
- Any failure (service unreachable, HTTP error, decoder error, missing
  `audio`, `gpio` or `thread` module) logs one line and leaves the page fully usable.

Configure it in `<DATA>/reply_viewer/config.json`; `launcher.json`'s `args`
accepts the same keys, and `config.json` takes priority over `args`:

```json
{
  "tts_enabled": true,
  "tts_url": "http://172.16.1.14:5000/v1/audio/speech",
  "tts_voice": "zf_001",
  "tts_format": "wav",
  "tts_speed": 1.0,
  "tts_volume": 80,
  "tts_max_chars": 300,
  "tts_timeout_ms": 90000,
  "tts_api_key": ""
}
```

| Key | Default | Notes |
| --- | --- | --- |
| `tts_enabled` | `true` | Boolean; set `false` to silence the page |
| `tts_url` | `http://172.16.1.14:5000/v1/audio/speech` | OpenAI-compatible speech endpoint; host must pass `search_http_allowlist` |
| `tts_voice` | `zf_001` | Kokoro voice id served by the LAN service (for example `zf_001` or `zm_010`); the legacy `zh_CN-huayan-medium` maps to the service default |
| `tts_model` | `tts-1` | Request `model` field |
| `tts_format` | `wav` | Requested audio format, `wav` or `mp3`; WAV is recommended for device playback |
| `tts_speed` | `1.0` | Passed to the LAN service, clamped to `0.5..2.0` |
| `tts_volume` | `80` | Global output volume percentage while the page speaks, `0..100`; restored after playback or when the page closes |
| `tts_max_chars` | `300` | Spoken body limit handed to the LAN service, `20..2000` UTF-8 characters |
| `tts_timeout_ms` | `90000` | Synthesis request budget, `1000..120000` ms |
| `tts_api_key` | empty | Optional bearer token |

The page reads these settings when it opens and again whenever a new reply
arrives. `scripts/tts_worker.lua` runs as a child job that posts the raw text,
label and request options to the service and downloads the returned audio; all
text cleanup, label composition, truncation and synthesis happen in the
`tts` service. The parent page polls the child job and the player
state without blocking. Cached audio lives in `<DATA>/reply_viewer/tts/` and
only the active reply's file is kept.

## Requirements

- A display with touch input and at least 160x160 pixels. The layout adapts to
  rectangular, rounded and circular panels through the `display_shape`
  library.
- The `display` Lua module and the router. The IM integration must publish
  incoming text `message` events and the Agent `out_message` event (the same
  events its delivery rules consume).
- For voice playback: an `audio` module build with `player` (WAV playback is
  built in; MP3 additionally needs the `mp3` decoder), the `thread` and `http`
  Lua modules, the `gpio` module on ESP-VoCat v1.0 boards for PA enable, and
  `search_http_allowlist` allowing the LAN TTS host (`*` or `172.16.1.*`). The
  page still works without them.
- `/system/fonts/NotoSansSC-Regular-sub.ttf` for Chinese text. Without it the
  page falls back to the built-in ASCII font and switches its labels to
  English.

## Install and maintain

From the repository root, with the device reachable over Wi-Fi:

```bash
python reply_viewer/deploy.py http://<device-ip>
python reply_viewer/deploy.py http://<device-ip> --show "test reply"
python reply_viewer/deploy.py http://<device-ip> --status
python reply_viewer/deploy.py http://<device-ip> --remove
```

- The default run uploads and installs the package, then installs
  `reply_viewer_relay` before `agent_out_message` and `reply_viewer_question`
  before `im_any_message_agent` (or repairs their positions when they drifted).
- `--show TEXT` stores one local reply, opens the page and waits for its ready
  log (printed with the screen size, shape, body font size and lines per page)
  before keeping it open for `--wait` seconds (default 10). `--ready-timeout`
  (default 10) bounds that wait, and a page that fails to draw makes the
  command exit non-zero. Use it to check the layout without sending an IM
  message; add `--no-rule` to skip the router rules.
- `--status` reports the App, both rule positions, the stored reply with its
  question/label sidecars, and the stop marker.
- `--remove` stops the page, removes both rules and the App, and deletes the
  stored replies, questions and configuration under `<DATA>/reply_viewer/`.
- Re-running the install updates an installed copy. A running App blocks
  installation, so `deploy.py` first writes the `stop` marker, waits up to
  `--stop-timeout` seconds (default 35) for the page to exit, and only then
  uploads the new files. Close the page on the device if it does not exit.

## Files

| Path | Purpose |
| --- | --- |
| `scripts/main.lua` | Page rendering, chord-aware wrapping, question preview/expand, paging, input handling, polling |
| `scripts/reply_store.lua` | Reply and question store, pending questions and stop marker |
| `scripts/question.lua` | Router rule action: store the latest incoming user question |
| `scripts/relay.lua` | Router rule action: pair the reply with its question and push it |
| `scripts/notify.lua` | Shared store and auto-open notifier for Agent replies and script pushes |
| `scripts/battery.lua` | BQ27220 battery fuel-gauge reader for the footer indicator |
| `scripts/tts.lua` | Speech settings, request/playback state, speaker PA enable, volume and spoken marker |
| `scripts/tts_worker.lua` | Child job that sends raw text/label and downloads one synthesized audio file over HTTP |
| `deploy_helper.lua` | Device-side stop, show, status and rule actions |
| `deploy.py` | MCP install, update, test and removal entry point |
| `launcher.json` | Launcher manifest (`foreground`, visible, optional default args) |
| `assets/icon.jpg` | Launcher icon |

Replies are stored under `<DATA>/reply_viewer/replies/` as
`reply_<uptime ms in hex>.txt`, with an optional matching
`question_<same stamp>.txt` or `label_<same stamp>.txt` sidecar written first.
Each file is written as `.part` and renamed only when complete, so the page
never reads a half-written file. Older replies and sidecars are pruned once a
newer reply is committed. Pending questions live under `<DATA>/reply_viewer/pending/`, keyed by
channel and chat. The optional font override is stored beside them at
`<DATA>/reply_viewer/config.json` and is not part of the App package. Voice
playback keeps only the active audio file in `<DATA>/reply_viewer/tts/` and
records the last fully played reply name in
`<DATA>/reply_viewer/tts_spoken`.

## Notes

- All input comes from IM: the page has no input page, does not record audio
  and does not access IM itself. Voice playback only speaks stored Agent
  replies and scheduled-task pushes; it never speaks the user question. All
  conversation stays in IM.
- A publish interrupted by power loss can leave a `reply_*.txt.part` or
  `question_*.txt.part` file. It is never displayed and does not affect later
  replies.
- Rules are stored with the router configuration, so they survive reboots. A
  data reset also removes the App; re-run `deploy.py` afterwards.
