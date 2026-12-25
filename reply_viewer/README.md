# Reply Page

[English](README.md) | [简体中文](README.zh-CN.md)

Standalone ESP-Claw DATA-area App that shows the latest Agent reply from IM on
the device screen and opens itself when a new reply arrives. The top bar shows a
one-line preview of the user question that produced the reply; tapping it shows
the full question. Installing it does not change or rebuild the firmware; it
lives in the device's writable App root and only adds three router rules.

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
- Boot auto-start: the router rule `reply_viewer_startup` matches the firmware
  boot-completed event (`source = app`, `event_type = startup`,
  `event_key = boot_completed`) and runs `scripts/autostart.lua`, which starts
  this App with `replace = true` so the page enters the foreground after every
  boot instead of leaving the Launcher home screen on display.
- The page polls for a newer stored reply every 400 ms, so a running page
  updates in place.
- Pages are not auto-rotated; the old `page_interval_ms` setting is ignored.
  While the active reply is being spoken, the reply page follows the spoken
  character progress up to the `tts_max_chars` limit. The expanded question
  stays on its selected page; returning to the reply resumes at the current
  speech position. Turning a reply page by hand pauses following for that
  reply until the next reply arrives.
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
  through the LAN TTS service (Edge TTS by default, Kokoro optional) while this
  page is the foreground App. The user question is never spoken. The page sends
  the raw reply text and optional source label to the service, which strips
  Markdown, fenced code, links and control characters, speaks a label first
  (for example `定时任务：热点速递`), then the body, caps the body at 300
  characters by default, trimmed at punctuation when possible, and splits the
  spoken text into short punctuation-aware segments. The service pre-synthesizes
  the remaining segments concurrently in the background and caches them in
  memory so later segment requests return quickly; the device starts playing
  segment 0 as soon as it arrives, queues one prefetched segment at a time for
  ordered playback on one reusable player, and still speaks the full reply. On
  PSRAM boards the active and prefetched MP3 segments are cached in the
  firmware's `/ramfs` RAM filesystem (512 KiB, cleared on reboot); when it is
  unavailable, the cache falls back to `<DATA>/reply_viewer/tts/`. A newer reply interrupts
  the current synthesis or playback and removes queued segments. Transient
  segment failures (network errors or HTTP 5xx) retry up to three times with
  capped exponential backoff; hard failures or HTTP 4xx abort the reply.
  Failures, an unreachable service or missing audio
  support are logged and silently ignored by the page. Leaving the page stops
  playback, cancels the request job and removes cached audio without touching
  the device volume; on the next open, a latest reply that was never
  played is spoken once. See [Voice playback](#voice-playback).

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

## Controls

| Control | Action |
| --- | --- |
| Tap the top question bar | Show the full question; tap again to return to the reply |
| Tap the left half or swipe right | Previous page |
| Tap the right half or swipe left | Next page |
| Long-press the screen for about 0.6 s | Replay the current reply's voice from the start; leaves paging and the question view unchanged |

Holding the screen for about 0.6 s replays the current reply's voice from the
start; if it is already playing, playback restarts from segment 0. It also works
while the question view is open, and does nothing for an empty reply or when
voice playback is disabled. The reply page otherwise changes only to follow
voice playback. The footer shows `page / pages` for the active reply or question view. When the
board exposes a BQ27220 fuel gauge on I2C port 0 address `0x55`, the footer also
shows a battery icon and percentage, refreshed every 5 seconds; it turns red at
20% or below and disappears if the gauge cannot be read. While the gauge reports
charge current above +5 mA, the battery body shows a lightning bolt instead of
the fill level; it returns to the normal filled icon once charge current drops
to +2 mA or below (including at full charge). The system exit gesture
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

Voice playback uses the LAN TTS service in [`tts`](../tts/README.md), deployed
with Docker on a PC in the same LAN. Edge TTS is the server default; Kokoro is
available as an offline option. For Edge playback the page requests short
punctuation-aware segments of the reply from `POST /v1/audio/speech` through a
child Lua job, plays the first segment as soon as it arrives, keeps at most one
next segment prefetched, and queues ready segments for ordered playback on one
reusable `audio.player`; requests and downloads never block rendering, paging or
battery updates. This reduces first-audio latency and per-file transfer size
without dropping any spoken content.

- Scope: completed Agent text replies and messages pushed through
  `notify.push`. Only the foreground page speaks; if another App owns the
  screen the reply waits silently and is spoken when the page next opens.
- Each new reply interrupts pending synthesis or playback and removes its
  queued segments; only the newest reply is spoken. The user question is never
  spoken.
- The service owns text preparation: it strips Markdown markers, fenced code,
  links, bare URLs and control characters, collapses whitespace, speaks a
  source label first, and limits the body to `tts_max_chars` (300 by default)
  at the last sentence or word boundary inside the budget when one exists. It
  then splits the full cleaned/truncated spoken text into ordered segments
  (first about 30 characters, later about 55) at punctuation when possible. The
  device does not clean, truncate or split reply text; it sends the raw text
  and requested segment index and plays the returned audio. For Edge, the
  service pre-synthesizes the remaining segments of the reply concurrently and
  caches them in memory, so later segment requests are served quickly without
  extra parallel requests. The device caches the active and one prefetched
  segment as MP3 under its PSRAM `/ramfs` when the firmware provides one,
  otherwise under `<DATA>/reply_viewer/tts/` using `tts_format`. A server
  without segment headers is treated as returning one complete audio file, so
  an older service still works.
- Explicit `"tts_engine": "kokoro"` (or `"tts_segment": false`) keeps the
  original single-request full-audio path, avoiding gaps from slow offline
  synthesis while still speaking the full reply.
- Segment queue and player reuse: the controller keeps one `audio.player` alive
  for the whole reply and feeds it segments from an ordered FIFO queue. It
  creates the player only when the first segment is ready, reuses it for every
  later segment (including after a wait when the next segment has not arrived
  yet), and closes it only when the reply finishes, fails or is interrupted.
  The queue holds at most one prefetched segment behind the active playback;
  out-of-order or malformed segment metadata aborts the reply instead of
  playing the wrong audio. Next-segment failures retry up to three times with
  backoff before aborting.
- Page sync: while the current reply plays, the reply page follows the
  proportional spoken-character position reported through `X-Spoken-Chars` and
  `X-TTS-Total-Chars` (falling back to audio position and segment index on an
  older service), mapped across displayed characters only up to `tts_max_chars`
  so a truncated long reply follows just its spoken prefix. The expanded
  question view is never auto-paged; returning to the reply aligns with current
  speech progress. A manual reply page turn pauses following until the next
  reply. Playback failure, disabled TTS or an already-spoken reply leaves pages
  fully manual.
- Speaker PA enable: ESP-VoCat v1.0 boards wire the amplifier enable to GPIO4,
  while the firmware v1.2 board definition uses GPIO15. Before playback the
  controller drives GPIO4 high through the `gpio` module; after the full reply
  finishes (and also on page close) it drives GPIO4 low again so idle codec
  noise is not amplified. The PA and codec mute state stay continuous
  across all segments. The page never reads or changes `audio.output_volume()`;
  volume is owned entirely by the device firmware and follows any volume change
  made on the device. The codec output is muted after playback while the page
  stays open, unmuted for the next playback, and its previous mute state
  restored on page close; if the module or pin is unavailable it logs once and
  keeps playing.
- Transient segment failures (network errors and HTTP 5xx) retry up to three
  times with capped exponential backoff (1s, 2s, 4s); hard failures and HTTP
  4xx abort the reply. While a prefetched segment fails and retries, the
  currently playing segment finishes; if the failure is final, the reply is
  cleaned up and not marked spoken.
- The spoken marker is written only after the final segment finishes, so a
  reply that failed to synthesize or play can be retried when the page opens
  again.
- Any failure (service unreachable, HTTP error, decoder error, missing
  `audio`, `gpio` or `thread` module) logs one line and leaves the page fully
  usable.

Configure it in `<DATA>/reply_viewer/config.json`; `launcher.json`'s `args`
accepts the same keys, and `config.json` takes priority over `args`:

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

| Key | Default | Notes |
| --- | --- | --- |
| `tts_enabled` | `true` | Boolean; set `false` to silence the page |
| `tts_url` | `http://172.16.1.14:5000/v1/audio/speech` | OpenAI-compatible speech endpoint; host must pass `search_http_allowlist` |
| `tts_engine` | empty | Optional server engine override: `edge` or `kokoro`; empty, `auto` or `server` follows the service default (`edge`) |
| `tts_voice` | empty | Voice name; empty uses the selected engine's service default (Edge `zh-CN-XiaoxiaoNeural`, Kokoro `zf_001`). Edge accepts Microsoft voice names such as `zh-CN-XiaoxiaoNeural` or `zh-CN-YunxiNeural`; Kokoro accepts library ids such as `zf_001` or `zm_010`; the legacy `zh_CN-huayan-medium` maps to the service default |
| `tts_model` | `tts-1` | Request `model` field |
| `tts_format` | `wav` | Requested audio format, `wav` or `mp3`, for single-request/full audio and for segmented playback when `/ramfs` is unavailable. When PSRAM `/ramfs` is available, segmented playback always downloads MP3 segments there; full-rate WAV segments can exceed the 512 KiB RAMFS limit |
| `tts_speed` | `1.0` | Passed to the LAN service, clamped to `0.5..2.0` |
| `tts_max_chars` | `300` | Spoken body limit handed to the LAN service, `20..2000` UTF-8 characters |
| `tts_timeout_ms` | `90000` | Per-request synthesis budget and worker HTTP idle timeout, `1000..120000` ms |
| `tts_segment` | `true` | Boolean; request and prefetch segments for progressive playback. Set `false` (or pin `tts_engine` to `kokoro`) to roll back to one full-audio request |
| `tts_api_key` | empty | Optional bearer token |

For example, pin Kokoro for this page only with
`"tts_engine": "kokoro", "tts_voice": "zf_001"`, or use an Edge voice such as
`"tts_engine": "edge", "tts_voice": "zh-CN-YunxiNeural"`. Omitting
`tts_engine` follows the server's `TTS_ENGINE`; existing configs that still set
`"tts_voice": "zf_001"` keep working on Edge because the service maps that
Kokoro default to its Edge default voice. Set `"tts_segment": false` if the
service does not support the optional `segment` field. The legacy `tts_volume`
key is ignored: playback uses the device's current system volume, which is
controlled by the firmware and device-side volume settings.

The page reads these settings when it opens and again whenever a new reply
arrives. `scripts/tts_worker.lua` runs as a child job that posts the raw text,
label and request options for one segment to the service, parses the segment
headers and downloads the audio; all text cleanup, label composition,
truncation, segmentation and synthesis happen in the `tts` service. The worker
uses the full `tts_timeout_ms` budget as its HTTP idle timeout (up to the
firmware's 120s limit), so slow upstream synthesis is not cut off early. The
parent page polls the child job and the single reusable player state without blocking.
Segment audio is transient cache only: on PSRAM boards at most two MP3 segment
files (the currently playing file and one prefetched file) live in the
firmware's `/ramfs` RAM filesystem and are cleared on reboot. Without `/ramfs`
the same two-file cache lives in `<DATA>/reply_viewer/tts/`; stale files from
either location are removed when the page opens and after playback.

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
python deploy/http_deploy.py http://<device-ip>
python deploy/http_deploy.py http://<device-ip> --status
python deploy/http_deploy.py http://<device-ip> --stop
python deploy/http_deploy.py http://<device-ip> --start
```

- The default run stops a running page, uploads the package files to
  `/apps/reply_viewer`, installs `reply_viewer_relay` before
  `agent_out_message`, `reply_viewer_question` before `im_any_message_agent`,
  and `reply_viewer_startup` for the boot-completed event (or repairs their
  positions when they drifted), then validates and starts the page.
- `--no-rule` skips installing the router rules; `--no-start` installs the files
  without starting the page.
- `--status` reports the App, all three router rules, the stored reply with its
  question/label sidecars, and the stop marker.
- `--stop` closes the running page before the `--stop-timeout` limit (default
  25 seconds); `--start` validates and starts an installed page.
- Re-running the install updates an installed copy without deleting stored
  replies or configuration. Running the page blocks installation, so the
  helper closes it first by signaling the `stop` marker; close it on the device
  if it does not exit. Temporary automation rules, schedules, scripts and result
  files created for deployment are removed afterwards.

## Files

| Path | Purpose |
| --- | --- |
| `scripts/main.lua` | Page rendering, chord-aware wrapping, question preview/expand, paging, input handling, polling |
| `scripts/reply_store.lua` | Reply and question store, pending questions and stop marker |
| `scripts/question.lua` | Router rule action: store the latest incoming user question |
| `scripts/relay.lua` | Router rule action: pair the reply with its question and push it |
| `scripts/autostart.lua` | Router rule action: start the page when the device finishes booting |
| `scripts/notify.lua` | Shared store and auto-open notifier for Agent replies and script pushes |
| `scripts/battery.lua` | BQ27220 battery fuel-gauge reader for the footer charge level and charging state |
| `scripts/tts.lua` | Speech settings, ordered segment queue and single-player reuse, speaker PA enable, codec mute and spoken marker |
| `scripts/tts_worker.lua` | Child job that sends raw text/label/segment and downloads one synthesized segment over HTTP |
| `launcher.json` | Launcher manifest (`foreground`, visible, optional default args) |
| `assets/icon.jpg` | Launcher icon |

Deployment helpers live in [`deploy/`](../deploy) so they stay outside the App
package.

Replies are stored under `<DATA>/reply_viewer/replies/` as
`reply_<uptime ms in hex>.txt`, with an optional matching
`question_<same stamp>.txt` or `label_<same stamp>.txt` sidecar written first.
Each file is written as `.part` and renamed only when complete, so the page
never reads a half-written file. Older replies and sidecars are pruned once a
newer reply is committed. Pending questions live under `<DATA>/reply_viewer/pending/`, keyed by
channel and chat. The optional font override is stored beside them at
`<DATA>/reply_viewer/config.json` and is not part of the App package. Voice
playback keeps at most two active segment files in the PSRAM `/ramfs` when
available (falling back to `<DATA>/reply_viewer/tts/`; the playing audio and
one prefetched segment) and records the last fully played reply name in
`<DATA>/reply_viewer/tts_spoken`.

## Notes

- All input comes from IM: the page has no input page, does not record audio
  and does not access IM itself. Voice playback only speaks stored Agent
  replies and scheduled-task pushes; it never speaks the user question. All
  conversation stays in IM.
- A publish interrupted by power loss can leave a `reply_*.txt.part` or
  `question_*.txt.part` file. It is never displayed and does not affect later
  replies.
- Rules are stored with the router configuration, so they survive reboots, and
  the startup rule opens the page after each boot. A data reset also removes
  the App; re-run `deploy/http_deploy.py` afterwards.
