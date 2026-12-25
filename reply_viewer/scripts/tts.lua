-- Text-to-speech controller for the reply page.
--
-- The page speaks only while it is the foreground App. `tts_worker.lua` sends
-- the raw reply text and optional source label to the LAN TTS service in a
-- child job; the service cleans Markdown/URLs, composes the label and body,
-- truncates the body and synthesizes one audio file or one requested segment
-- of it. This controller owns one reusable `audio.player` per active reply and
-- an ordered FIFO queue of ready segments: it plays the first segment as soon
-- as it arrives, keeps at most one next segment prefetched, and hands queued
-- segments to the same player in sequence. Segmented MP3 audio is cached in
-- the small PSRAM RAM filesystem when the firmware provides one, avoiding
-- DATA flash/disk consumption; the cache falls back to DATA when it does not.
-- A new reply cancels old synthesis/playback, closes that player and replaces
-- the queued/cached audio.
-- Failures are logged and never interrupt page rendering. The
-- last successfully played reply name is stored in `tts_spoken`, so a reply
-- that arrived while another App owned the screen is spoken once when the page
-- next opens. A manual replay bypasses that marker and restarts from segment 0.

local storage = require("storage")
local time = require("time")

local M = {}

M.CONFIG_DEFAULT_URL = "http://172.16.1.14:5000/v1/audio/speech"
M.CONFIG_DEFAULT_ENGINE = ""
M.CONFIG_DEFAULT_VOICE = ""
M.CONFIG_DEFAULT_MODEL = "tts-1"
M.CONFIG_DEFAULT_FORMAT = "wav"
M.CONFIG_DEFAULT_SPEED = 1.0
M.CONFIG_DEFAULT_MAX_CHARS = 300
M.CONFIG_DEFAULT_TIMEOUT_MS = 90000
M.CONFIG_DEFAULT_SEGMENT = true

M.MAX_CHARS_MIN, M.MAX_CHARS_MAX = 20, 2000
M.TIMEOUT_MS_MIN, M.TIMEOUT_MS_MAX = 1000, 120000
M.SPEED_MIN, M.SPEED_MAX = 0.5, 2.0
M.MAX_AUDIO_BYTES = 8 * 1024 * 1024
M.SEGMENT_RETRY_LIMIT = 3
M.SEGMENT_RETRY_DELAY_MS = 1000
M.SEGMENT_RETRY_MAX_DELAY_MS = 8000
M.POLL_MS = 120
-- Keep the amplifier enabled briefly after the player closes so its output
-- settles before PA is cut, avoiding a turn-off pop.
M.PA_OFF_DELAY_MS = 100
M.TTS_DIR = "tts"
M.TTS_SPOKEN_FILE = "tts_spoken"
M.TTS_WORKER_FILE = "tts_worker.lua"
-- The firmware RAMFS is only 512 KiB; compressed segments fit comfortably,
-- while full-rate WAV segments can exceed it on their own.
M.SEGMENT_CACHE_FORMAT = "mp3"
-- ESP-VoCat v1.0 routes the speaker PA enable to GPIO4; the v1.2 board
-- definition drives GPIO15 from the codec driver instead. Driving GPIO4 high
-- is harmless where the pin is unused and enables sound on v1.0 hardware.
M.PA_GPIO_PIN = 4

local function trim(value)
    return (value:gsub("^%s+", ""):gsub("%s+$", ""))
end

local function clamp(value, low, high)
    return math.max(low, math.min(high, value))
end

local function round(value)
    return math.floor(value + 0.5)
end

-- Retry attempt 1..N backs off exponentially (1s, 2s, 4s, ...), capped.
local function retry_delay_ms(attempt)
    local power = math.max(0, math.min(8, (tonumber(attempt) or 1) - 1))
    return math.min(M.SEGMENT_RETRY_DELAY_MS * (2 ^ power), M.SEGMENT_RETRY_MAX_DELAY_MS)
end

local function finite_number(value)
    local number
    if type(value) == "number" then
        number = value
    elseif type(value) == "string" then
        number = tonumber(value)
    end
    if type(number) ~= "number" or number ~= number or number == math.huge or number == -math.huge then
        return nil
    end
    return number
end

-- Accept config strings and numbers, round if requested, then clamp to range.
local function bounded_number(value, low, high, precision)
    local number = finite_number(value)
    if not number then
        return nil
    end
    if precision then
        local scale = 10 ^ precision
        number = math.floor(number * scale + 0.5) / scale
    else
        number = round(number)
    end
    return clamp(number, low, high)
end

local function sanitize_bool(value)
    if type(value) == "boolean" then
        return value
    end
    return nil
end

local function sanitize_text(value, max_bytes, allow_empty)
    if type(value) ~= "string" then
        return nil
    end
    value = trim(value)
    if (not allow_empty and value == "") or #value > max_bytes or value:find("%c") then
        return nil
    end
    return value
end

local function sanitize_url(value)
    local text = sanitize_text(value, 512, false)
    if not text or text:find("%s") or not text:match("^https?://") then
        return nil
    end
    return text
end

local function sanitize_voice(value)
    if type(value) ~= "string" then
        return nil
    end
    value = trim(value)
    if #value > 128 or value:find("%c") then
        return nil
    end
    return value
end

local function sanitize_engine(value)
    if type(value) ~= "string" then
        return nil
    end
    value = trim(value):lower()
    if value == "" or value == "auto" or value == "server" then
        return ""
    end
    if value == "kokoro" or value == "edge" then
        return value
    end
    return nil
end

local function sanitize_api_key(value)
    return sanitize_text(value, 256, true)
end

local function sanitize_format(value)
    if type(value) ~= "string" then
        return nil
    end
    value = trim(value):lower()
    if value == "mp3" or value == "wav" then
        return value
    end
    return nil
end

local function sanitize_speed(value)
    return bounded_number(value, M.SPEED_MIN, M.SPEED_MAX, 2)
end

local function sanitize_max_chars(value)
    return bounded_number(value, M.MAX_CHARS_MIN, M.MAX_CHARS_MAX)
end

local function sanitize_timeout(value)
    return bounded_number(value, M.TIMEOUT_MS_MIN, M.TIMEOUT_MS_MAX)
end

local function pick(key, default, sanitizer, config, app_args, log_prefix)
    if type(config) == "table" and config[key] ~= nil then
        local value = sanitizer(config[key])
        if value ~= nil then
            return value
        end
        print(log_prefix .. " ignoring invalid " .. key .. " in config.json")
    end
    if type(app_args) == "table" and app_args[key] ~= nil then
        local value = sanitizer(app_args[key])
        if value ~= nil then
            return value
        end
    end
    return default
end

-- Resolve TTS settings with `config.json` first, `launcher.json` args second
-- and the built-in defaults last. Invalid values fall through individually.
function M.resolve_settings(config, app_args, log_prefix)
    log_prefix = log_prefix or "[reply_viewer]"
    return {
        enabled = pick("tts_enabled", true, sanitize_bool, config, app_args, log_prefix),
        url = pick("tts_url", M.CONFIG_DEFAULT_URL, sanitize_url, config, app_args, log_prefix),
        engine = pick("tts_engine", M.CONFIG_DEFAULT_ENGINE, sanitize_engine, config, app_args, log_prefix),
        voice = pick("tts_voice", M.CONFIG_DEFAULT_VOICE, sanitize_voice, config, app_args, log_prefix),
        model = pick("tts_model", M.CONFIG_DEFAULT_MODEL, sanitize_voice, config, app_args, log_prefix),
        api_key = pick("tts_api_key", "", sanitize_api_key, config, app_args, log_prefix),
        format = pick("tts_format", M.CONFIG_DEFAULT_FORMAT, sanitize_format, config, app_args, log_prefix),
        speed = pick("tts_speed", M.CONFIG_DEFAULT_SPEED, sanitize_speed, config, app_args, log_prefix),
        max_chars = pick("tts_max_chars", M.CONFIG_DEFAULT_MAX_CHARS, sanitize_max_chars, config, app_args, log_prefix),
        timeout_ms = pick("tts_timeout_ms", M.CONFIG_DEFAULT_TIMEOUT_MS, sanitize_timeout, config, app_args, log_prefix),
        segment = pick("tts_segment", M.CONFIG_DEFAULT_SEGMENT, sanitize_bool, config, app_args, log_prefix),
    }
end

local function error_text(error)
    if type(error) == "table" then
        local code = error.code and (tostring(error.code) .. ": ") or ""
        return code .. tostring(error.message or error)
    end
    return tostring(error)
end

local function require_module(name)
    local ok, module = pcall(require, name)
    if ok and type(module) == "table" then
        return module
    end
    return nil
end

local function is_tts_artifact(name)
    return name:match("^tts_%x+%.mp3$") ~= nil or
        name:match("^tts_%x+%.wav$") ~= nil or
        name:match("^tts_%x+%.mp3%.lua%-%x+%.part$") ~= nil or
        name:match("^tts_%x+%.wav%.lua%-%x+%.part$") ~= nil
end

-- RAMFS names are owned by this controller too, including any transient file
-- an interrupted HTTP download may have left behind.
local function is_ramfs_artifact(name)
    return name:match("^tts_%x+") ~= nil
end

-- The firmware mounts its PSRAM-backed RAM filesystem as the runtime temp root
-- on PSRAM boards. os.tmpname both discovers that root and proves it writable.
local function detect_ramfs_dir()
    if type(os.tmpname) ~= "function" then
        return nil
    end
    local ok, name = pcall(os.tmpname)
    if not ok or type(name) ~= "string" or name == "" then
        return nil
    end
    os.remove(name)
    local dir = name:match("^(.*)[/\\][^/\\]+$")
    if type(dir) ~= "string" or dir == "" or dir:sub(1, 1) ~= "/" then
        return nil
    end
    return dir
end

local Controller = {}
Controller.__index = Controller

function M.new(opts)
    opts = type(opts) == "table" and opts or {}
    local data_dir = opts.data_dir or storage.join_path(storage.get_root_dir(), "reply_viewer")
    local worker_path = opts.worker_path
    if type(worker_path) ~= "string" or worker_path == "" then
        local runtime = require_module("runtime")
        if runtime and type(runtime.context) == "function" then
            local ok, ctx = pcall(runtime.context)
            local script_path = ok and type(ctx) == "table" and ctx.script_path or nil
            if type(script_path) == "string" then
                local directory = script_path:match("^(.*)/[^/]+$")
                if directory then
                    worker_path = storage.join_path(directory, M.TTS_WORKER_FILE)
                end
            end
        end
        if not worker_path then
            worker_path = storage.join_path(storage.get_root_dir(), "apps",
                opts.app_id or "reply_viewer", "scripts", M.TTS_WORKER_FILE)
        end
    end
    local self = setmetatable({
        data_dir = data_dir,
        worker_path = worker_path,
        log_prefix = opts.log_prefix or "[reply_viewer]",
        dir = storage.join_path(data_dir, M.TTS_DIR),
        ramfs_dir = detect_ramfs_dir(),
        spoken_path = storage.join_path(data_dir, M.TTS_SPOKEN_FILE),
        audio_module = nil,
        audio_checked = false,
        thread_module = nil,
        thread_checked = false,
        gpio_module = nil,
        gpio_checked = false,
        pa_enabled = false,
        pa_off_from = nil,
        worker = nil,
        player = nil,
        playback = nil,
        queue = {},
        next_play = 0,
        segmented = false,
        segment_count = nil,
        next_fetch = nil,
        input_text = nil,
        input_label = nil,
        retry_segment = nil,
        retry_at = nil,
        retry_attempts = 0,
        pending_failure = nil,
        total_spoken_chars = nil,
        spoken_done = 0,
        progress_reply = nil,
        progress_version = 0,
        progress_ratio = 0,
        progress_total_chars = nil,
        progress_active = false,
        last_output_stamp = 0,
        reply_name = nil,
        settings = nil,
        spoken_name = nil,
        poll_at = nil,
        saved_muted = nil,
        mute_saved = false,
        warned = {},
        closed = false,
    }, Controller)
    self.spoken_name = self:_read_spoken()
    self:_cleanup_audio_dir(nil)
    return self
end

function Controller:_log(message)
    print(self.log_prefix .. " " .. message)
end

function Controller:_log_once(key, message)
    if not self.warned[key] then
        self.warned[key] = true
        self:_log(message)
    end
end

function Controller:_clear_progress()
    self.progress_reply = nil
    self.progress_ratio = 0
    self.progress_total_chars = nil
    self.progress_active = false
    self.progress_version = (self.progress_version or 0) + 1
end

function Controller:_publish_progress(reply, ratio, total_chars, active)
    if type(reply) ~= "string" or reply == "" then
        return
    end
    ratio = tonumber(ratio) or 0
    if ratio ~= ratio then
        ratio = 0
    end
    self.progress_version = (self.progress_version or 0) + 1
    self.progress_reply = reply
    self.progress_ratio = clamp(ratio, 0, 1)
    if type(total_chars) == "number" and total_chars > 0 then
        self.progress_total_chars = total_chars
    else
        self.progress_total_chars = nil
    end
    self.progress_active = active == true
end

-- Return the spoken-character ratio for the active audio segment. Segments are
-- sequential, so the completed character count plus the player's position in
-- the current segment gives a monotonic position across the whole reply.
function Controller:_playback_progress(playback)
    local position = tonumber(playback.position_ms) or 0
    local duration = tonumber(playback.duration_ms) or 0
    local within = duration > 0 and clamp(position / duration, 0, 1) or 0
    local total = self.total_spoken_chars
    if type(total) == "number" and total > 0 then
        local segment_chars = playback.spoken_chars
        local done
        if type(segment_chars) == "number" and segment_chars > 0 then
            done = (playback.char_start or 0) + segment_chars * within
        else
            local count = self.segment_count or 1
            local segment = playback.segment or 0
            done = (segment + within) / count * total
        end
        return clamp(done / total, 0, 1), total
    end
    local count = self.segment_count or 1
    local segment = playback.segment or 0
    return clamp((segment + within) / count, 0, 1), nil
end

-- Return a snapshot of the current spoken-character progress for page sync.
function Controller:progress()
    if type(self.progress_reply) ~= "string" or self.progress_reply == "" then
        return nil
    end
    return {
        reply = self.progress_reply,
        ratio = clamp(self.progress_ratio or 0, 0, 1),
        total_chars = self.progress_total_chars,
        active = self.progress_active == true,
        version = self.progress_version or 0,
    }
end

function Controller:_read_spoken()
    local file = io.open(self.spoken_path, "rb")
    if not file then
        return nil
    end
    local text = file:read("a")
    file:close()
    if type(text) ~= "string" then
        return nil
    end
    text = trim(text)
    if text == "" then
        return nil
    end
    return text
end

function Controller:_write_spoken(name)
    local partial = self.spoken_path .. ".part"
    local file = io.open(partial, "wb")
    if not file then
        return false
    end
    local wrote = file:write(name)
    local closed = file:close()
    if not wrote or not closed then
        os.remove(partial)
        return false
    end
    if not os.rename(partial, self.spoken_path) then
        os.remove(self.spoken_path)
        if not os.rename(partial, self.spoken_path) then
            os.remove(partial)
            return false
        end
    end
    return true
end

function Controller:_mark_spoken(name)
    self.spoken_name = name
    if not self:_write_spoken(name) then
        self:_log("tts warning: cannot save spoken marker")
    end
    self:_log("tts played " .. name)
end

function Controller:_ensure_modules()
    if not self.audio_checked then
        self.audio_checked = true
        local audio = require_module("audio")
        if audio and type(audio.player) == "function" then
            self.audio_module = audio
        end
    end
    if not self.thread_checked then
        self.thread_checked = true
        local thread = require_module("thread")
        if thread and type(thread.start) == "function" and type(thread.get) == "function"
                and type(thread.stop) == "function" then
            self.thread_module = thread
        end
    end
    if not self.audio_module then
        self:_log_once("audio", "tts disabled: audio player is unavailable")
        return false
    end
    if not self.thread_module then
        self:_log_once("thread", "tts disabled: thread module is unavailable")
        return false
    end
    return true
end

function Controller:_cleanup_audio_dir(keep)
    local keep_set = {}
    if type(keep) == "string" then
        keep_set[keep] = true
    elseif type(keep) == "table" then
        for path in pairs(keep) do
            keep_set[path] = true
        end
    end
    local function cleanup(dir, matcher)
        if type(dir) ~= "string" or dir == "" then
            return
        end
        local items = storage.listdir(dir)
        if not items then
            return
        end
        for _, entry in ipairs(items) do
            if entry.type == "file" and matcher(entry.name) then
                local path = storage.join_path(dir, entry.name)
                if not keep_set[path] then
                    os.remove(path)
                end
            end
        end
    end
    cleanup(self.dir, is_tts_artifact)
    if self.ramfs_dir and self.ramfs_dir ~= self.dir then
        cleanup(self.ramfs_dir, is_ramfs_artifact)
    end
end

function Controller:_choose_output(dir, format)
    local stamp = time.millis()
    if stamp <= self.last_output_stamp then
        stamp = self.last_output_stamp + 1
    end
    for _ = 1, 1000 do
        local name = string.format("tts_%08x.%s", stamp, format)
        local path = storage.join_path(dir, name)
        if not storage.exists(path) then
            self.last_output_stamp = stamp
            return path
        end
        stamp = stamp + 1
    end
    return nil
end

function Controller:_stop_worker()
    local worker = self.worker
    self.worker = nil
    if worker and self.thread_module then
        pcall(self.thread_module.stop, worker.job_id)
    end
end

-- Close the one player owned by the current reply. The queue is cleared by the
-- callers; a normal segment transition keeps the player alive and reuses it.
function Controller:_close_player()
    local player = self.player
    self.player = nil
    self.playback = nil
    if player then
        pcall(player.stop, player)
        pcall(player.close, player)
    end
end

function Controller:_clear_queue()
    for _, item in ipairs(self.queue or {}) do
        if item.path then
            os.remove(item.path)
        end
    end
    self.queue = {}
    self.next_play = 0
end

-- Delete the active audio, forget the reply and clear stale artifacts.
function Controller:_abort(path, message)
    if message then
        self:_log(message)
    end
    local worker = self.worker
    local playback = self.playback
    local stale = {}
    if type(path) == "string" and path ~= "" then
        stale[#stale + 1] = path
    end
    if worker and type(worker.output) == "string" then
        stale[#stale + 1] = worker.output
    end
    if playback and type(playback.output) == "string" then
        stale[#stale + 1] = playback.output
    end
    self:_close_player()
    self:_stop_worker()
    for _, stale_path in ipairs(stale) do
        os.remove(stale_path)
    end
    self.reply_name = nil
    self.settings = nil
    self:_clear_queue()
    self.segmented = false
    self.segment_count = nil
    self.next_fetch = nil
    self.input_text = nil
    self.input_label = nil
    self.retry_segment = nil
    self.retry_at = nil
    self.retry_attempts = 0
    self.pending_failure = nil
    self.total_spoken_chars = nil
    self.spoken_done = 0
    self:_clear_progress()
    self:_mute_idle_output()
    self:_schedule_pa_disable()
    self:_cleanup_audio_dir(nil)
end

-- Stop any synthesis or playback, drop cached audio and forget the active
-- target. The spoken marker is deliberately kept.
function Controller:_cancel_active()
    local active_output = (self.playback and self.playback.output)
        or (self.worker and self.worker.output)
    self:_abort(active_output, nil)
end

function Controller:_cancel_if_active()
    if self.reply_name then
        self:_cancel_active()
    end
end

function Controller:cancel()
    self:_cancel_active()
end

-- Enable the external speaker amplifier before playback. Claiming the pin
-- through the Lua gpio module keeps the lease for the page lifetime; the
-- output level is driven low again after playback ends or when close() runs.
function Controller:_enable_pa()
    self.pa_off_from = nil
    if self.pa_enabled then
        return true
    end
    if not self.gpio_checked then
        self.gpio_checked = true
        local gpio = require_module("gpio")
        if gpio and type(gpio.set_direction) == "function" and type(gpio.set_level) == "function" then
            self.gpio_module = gpio
        end
    end
    local gpio = self.gpio_module
    if not gpio then
        self:_log_once("pa", "tts warning: gpio module is unavailable; speaker PA not enabled")
        return false
    end
    local ok, err = pcall(function()
        gpio.set_direction(M.PA_GPIO_PIN, "output")
        gpio.set_level(M.PA_GPIO_PIN, 1)
    end)
    if not ok then
        self:_log_once("pa", "tts warning: cannot enable speaker PA on GPIO" .. M.PA_GPIO_PIN
            .. ": " .. error_text(err))
        return false
    end
    self.pa_enabled = true
    self:_log("tts PA enabled on GPIO" .. M.PA_GPIO_PIN)
    return true
end

function Controller:_disable_pa()
    self.pa_off_from = nil
    if not self.pa_enabled then
        return
    end
    self.pa_enabled = false
    if self.gpio_module then
        pcall(self.gpio_module.set_level, M.PA_GPIO_PIN, 0)
    end
end

-- Release the speaker amplifier after playback so the idle codec output is
-- not amplified into audible hiss. A new playback cancels the pending off.
function Controller:_schedule_pa_disable()
    if self.pa_enabled then
        self.pa_off_from = time.millis()
    end
end

function Controller:_poll_pa()
    if self.pa_off_from and time.elapsed_ms(self.pa_off_from) >= M.PA_OFF_DELAY_MS then
        self:_disable_pa()
    end
end

function Controller:_set_output_mute(muted)
    local audio = self.audio_module
    if not audio or type(audio.output_mute) ~= "function" then
        return false
    end
    local ok, applied, err = pcall(audio.output_mute, muted)
    if not ok or not applied then
        self:_log_once("mute", "tts mute error: " .. error_text(ok and err or applied))
        return false
    end
    return true
end

function Controller:_save_output_mute()
    if self.mute_saved then
        return
    end
    self.mute_saved = true
    local audio = self.audio_module
    if not audio or type(audio.output_mute) ~= "function" then
        return
    end
    local ok, current = pcall(audio.output_mute)
    if ok and type(current) == "boolean" then
        self.saved_muted = current
    end
end

-- Unmute the codec output just before playback; the previous state is restored
-- when the page closes, while the idle page keeps the output muted.
function Controller:_unmute_output()
    self:_save_output_mute()
    self:_set_output_mute(false)
end

function Controller:_mute_idle_output()
    if self.mute_saved then
        self:_set_output_mute(true)
    end
end

function Controller:_restore_output_mute()
    if self.mute_saved and type(self.saved_muted) == "boolean" then
        self:_set_output_mute(self.saved_muted)
    end
    self.mute_saved = false
    self.saved_muted = nil
end

function Controller:_start_worker(settings, text, label, segment)
    local cache_dir = self.dir
    local format = settings.format
    local cache_name = "data"
    if segment ~= nil and self.ramfs_dir then
        cache_dir = self.ramfs_dir
        format = M.SEGMENT_CACHE_FORMAT
        cache_name = "ramfs"
    end
    -- /ramfs is pre-mounted and firmware rejects mkdir on it, so only create
    -- the directory when it is missing (such as the DATA fallback directory).
    if not storage.exists(cache_dir) then
        local made, mkdir_err = storage.mkdir(cache_dir)
        if not made then
            self:_abort(nil, "tts failed: cannot create audio directory: " .. error_text(mkdir_err))
            return false
        end
    end
    local keep = {}
    if self.playback and self.playback.output then
        keep[self.playback.output] = true
    end
    for _, item in ipairs(self.queue or {}) do
        if item.path then
            keep[item.path] = true
        end
    end
    local output = self:_choose_output(cache_dir, format)
    if not output then
        self:_abort(nil, "tts failed: cannot allocate audio file name")
        return false
    end
    keep[output] = true
    self:_cleanup_audio_dir(keep)

    local worker_args = {
        url = settings.url,
        engine = settings.engine,
        model = settings.model,
        voice = settings.voice,
        api_key = settings.api_key,
        format = format,
        speed = settings.speed,
        input = text,
        label = label,
        max_chars = settings.max_chars,
        output_path = output,
        timeout_ms = settings.timeout_ms,
        max_bytes = M.MAX_AUDIO_BYTES,
    }
    if segment ~= nil then
        worker_args.segment = segment
    end
    local started, start_err = self.thread_module.start(self.worker_path, worker_args, {
        timeout_ms = settings.timeout_ms + 3000,
    })
    if not started or not started.job_id then
        self:_abort(output, "tts synth failed: " .. error_text(start_err))
        return false
    end
    self.worker = {
        job_id = started.job_id,
        reply = self.reply_name,
        output = output,
        segment = segment,
    }
    if segment ~= nil then
        self.next_fetch = segment + 1
    else
        self.next_fetch = nil
    end
    self:_log(string.format("tts synth start engine=%s voice=%s format=%s cache=%s speed=%.2f input_bytes=%d%s",
        settings.engine ~= "" and settings.engine or "server",
        settings.voice ~= "" and settings.voice or "default",
        format, cache_name, settings.speed, #text,
        segment ~= nil and string.format(" segment=%d", segment) or ""))
    return true
end

function Controller:_ensure_player()
    if self.player then
        return true
    end
    local ok_create, player, create_err = pcall(self.audio_module.player, {gain = 1})
    if not ok_create or player == nil then
        self:_abort(nil, "tts player failed: " .. error_text(ok_create and create_err or player))
        return false
    end
    self.player = player
    return true
end

function Controller:_start_playback(item)
    local name = self.reply_name
    local path = item and item.path
    local segment = item and item.segment or 0
    local settings = self.settings
    if not name or not settings or type(path) ~= "string" then
        self:_abort(path, "tts play failed: inactive reply")
        return false
    end
    local reused = self.player ~= nil
    self:_enable_pa()
    self:_unmute_output()
    if not self:_ensure_player() then
        return false
    end
    local player = self.player
    local ok_play, played, play_err = pcall(player.play, player, path)
    if not ok_play or not played then
        self:_abort(nil, "tts play failed: " .. error_text(ok_play and play_err or played))
        return false
    end
    self.playback = {
        reply = name,
        output = path,
        started_at = time.millis(),
        segment = segment,
        spoken_chars = item and item.spoken_chars or nil,
        char_start = self.spoken_done or 0,
        position_ms = 0,
        duration_ms = nil,
    }
    self.next_play = segment + 1
    local ratio, total_chars = self:_playback_progress(self.playback)
    self:_publish_progress(name, ratio, total_chars, true)
    if segment ~= nil and self.segmented then
        self:_log(string.format("tts play %s seg=%d/%d player=%s queue=%d",
            name, segment + 1, self.segment_count or 1,
            reused and "reuse" or "new", #(self.queue or {})))
    else
        self:_log("tts play " .. name)
    end
    return true
end

function Controller:_handle_worker_failure(worker, reason, retryable)
    if worker.output then
        os.remove(worker.output)
    end
    if worker.reply ~= self.reply_name then
        return
    end
    local segment = worker.segment or 0
    if retryable and self.segmented and (self.retry_attempts or 0) < M.SEGMENT_RETRY_LIMIT then
        local attempt = (self.retry_attempts or 0) + 1
        local delay = retry_delay_ms(attempt)
        self.retry_attempts = attempt
        self.retry_segment = segment
        self.retry_at = time.millis()
        self.next_fetch = segment
        self:_log(string.format("tts synth retry %d/%d seg=%d in %dms: %s",
            attempt, M.SEGMENT_RETRY_LIMIT, segment, delay, tostring(reason)))
        return
    end
    local detail = "tts synth failed: " .. tostring(reason)
    if self.playback then
        self.pending_failure = detail
        self.retry_segment = nil
        self.retry_at = nil
        self:_log(detail)
    else
        self:_abort(nil, detail)
    end
end

function Controller:_prefetch_next()
    if not self.reply_name or not self.segmented or self.pending_failure then
        return
    end
    if self.worker or self.retry_segment or self.retry_at then
        return
    end
    if not self.segment_count or not self.settings or type(self.input_text) ~= "string" then
        return
    end
    local segment = self.next_fetch
    if type(segment) ~= "number" or segment >= self.segment_count then
        return
    end
    -- Keep at most one ready segment queued behind the active playback.
    if self.queue and #self.queue >= 1 then
        return
    end
    self:_start_worker(self.settings, self.input_text, self.input_label, segment)
end

-- Hand queued segments to the existing player in strict order. Returns true
-- when a segment was dequeued and playback started.
function Controller:_play_next_queued()
    if not self.reply_name or self.playback then
        return false
    end
    local item = self.queue and table.remove(self.queue, 1) or nil
    if not item then
        return false
    end
    local expected = self.next_play or 0
    if item.segment ~= expected then
        self:_abort(nil, string.format(
            "tts queue failed: expected seg=%d got seg=%d", expected, item.segment or -1))
        return false
    end
    if not storage.exists(item.path) then
        self:_abort(nil, "tts synth failed: queued audio is missing")
        return false
    end
    if not self:_start_playback(item) then
        return false
    end
    self:_prefetch_next()
    return true
end

function Controller:_handle_worker_terminal(worker, snapshot)
    local name = worker.reply
    local output = worker.output
    local status = snapshot and snapshot.status or "failed"

    if status ~= "done" then
        local reason = error_text(snapshot and snapshot.error or "worker failed")
        self:_handle_worker_failure(worker,
            "tts synth " .. tostring(status) .. ": " .. reason, false)
        return
    end

    local value = snapshot.value
    if type(value) ~= "table" or value.ok ~= true then
        local reason = "invalid worker result"
        local retryable = false
        if type(value) == "table" then
            reason = value.message or value.error or value.code or reason
            retryable = value.retryable == true
        end
        self:_handle_worker_failure(worker, reason, retryable)
        return
    end

    local path = value.path or output
    if path ~= output or type(path) ~= "string" or not storage.exists(path) then
        self:_handle_worker_failure(worker, "audio file is missing", true)
        return
    end
    if worker.reply ~= self.reply_name then
        os.remove(path)
        return
    end

    self.retry_attempts = 0
    local segment = worker.segment or 0
    if self.segmented then
        local returned = tonumber(value.segment_index)
        if returned and returned ~= segment then
            self:_handle_worker_failure(worker, string.format(
                "unexpected segment index %d (requested %d)", returned, segment), false)
            return
        end
    end
    local count = tonumber(value.segment_count)
    if count and count >= 1 then
        if self.segment_count and self.segment_count ~= count then
            self:_handle_worker_failure(worker, string.format(
                "segment count changed from %d to %d", self.segment_count, count), false)
            return
        end
        self.segment_count = count
    elseif not self.segment_count then
        -- An older service ignores segment and returns the entire audio.
        self.segment_count = 1
    end
    if self.segmented and segment >= (self.segment_count or 1) then
        self:_handle_worker_failure(worker, string.format(
            "segment index %d out of range (%d)", segment, self.segment_count), false)
        return
    end
    local expected = self.next_play or 0
    if segment ~= expected then
        self:_handle_worker_failure(worker, string.format(
            "unexpected segment %d (expected %d)", segment, expected), false)
        return
    end

    local spoken_chars = tonumber(value.spoken_chars)
    if not spoken_chars or spoken_chars < 0 or spoken_chars ~= math.floor(spoken_chars) then
        spoken_chars = nil
    end
    local total_chars = tonumber(value.total_chars)
    if not total_chars or total_chars <= 0 or total_chars ~= math.floor(total_chars) then
        total_chars = nil
    end
    if total_chars then
        self.total_spoken_chars = total_chars
    elseif not self.total_spoken_chars and spoken_chars and spoken_chars > 0
            and (not self.segmented or (self.segment_count or 1) <= 1) then
        self.total_spoken_chars = spoken_chars
    end

    self.queue[#self.queue + 1] = {
        path = path,
        segment = segment,
        spoken_chars = spoken_chars,
    }
    if self.segmented then
        self:_log(string.format("tts queued %s seg=%d/%d queue=%d",
            name, segment + 1, self.segment_count or 1, #self.queue))
    end
    if not self.playback then
        self:_play_next_queued()
    else
        self:_prefetch_next()
    end
end

function Controller:_finish_segment_playback(success, message)
    local playback = self.playback
    local name = playback and playback.reply or nil
    local output = playback and playback.output or nil
    local segment = playback and playback.segment or 0
    -- Keep the player open between segments; only _abort/_close_player closes it.
    self.playback = nil
    if output then
        os.remove(output)
    end
    if not success then
        self:_abort(nil, "tts play failed: " .. tostring(message))
        return
    end
    if self.pending_failure then
        local detail = self.pending_failure
        self:_abort(nil, detail)
        return
    end
    local count = self.segment_count or 1
    local total_chars = self.total_spoken_chars
    if type(total_chars) == "number" and total_chars > 0 then
        local segment_chars = playback and playback.spoken_chars or nil
        if type(segment_chars) == "number" and segment_chars > 0 then
            self.spoken_done = clamp(
                (playback and playback.char_start or 0) + segment_chars,
                0,
                total_chars)
        else
            self.spoken_done = clamp(((segment + 1) / count) * total_chars, 0, total_chars)
        end
    end
    if not self.segmented then
        self:_abort(nil, nil)
        if name then
            self:_publish_progress(name, 1, total_chars, false)
            self:_mark_spoken(name)
        end
        return
    end
    self:_log(string.format("tts segment done %s seg=%d/%d", name or "?", segment + 1, count))
    if segment + 1 >= count then
        self:_abort(nil, nil)
        if name then
            self:_publish_progress(name, 1, total_chars, false)
            self:_mark_spoken(name)
        end
        return
    end
    if name then
        local completed_ratio
        if type(total_chars) == "number" and total_chars > 0 then
            completed_ratio = clamp((self.spoken_done or 0) / total_chars, 0, 1)
        else
            completed_ratio = clamp((segment + 1) / count, 0, 1)
        end
        self:_publish_progress(name, completed_ratio, total_chars, true)
    end
    if self:_play_next_queued() then
        return
    end
    if not self.reply_name then
        return
    end
    self:_prefetch_next()
    if self.reply_name and not self.playback and not self.worker
            and not self.retry_segment and not self.retry_at then
        self:_log(string.format("tts waiting %s seg=%d/%d player=ready",
            self.reply_name, (self.next_play or 0) + 1, count))
    end
end

function Controller:_poll_retry()
    if not self.reply_name or not self.retry_segment or not self.retry_at then
        return
    end
    if time.elapsed_ms(self.retry_at) < retry_delay_ms(self.retry_attempts or 1) then
        return
    end
    local segment = self.retry_segment
    self.retry_segment = nil
    self.retry_at = nil
    if not self.settings or type(self.input_text) ~= "string" then
        self:_abort(nil, "tts synth retry failed: inactive reply")
        return
    end
    self:_start_worker(self.settings, self.input_text, self.input_label, segment)
end

function Controller:_poll_worker()
    local worker = self.worker
    if not worker then
        return
    end
    local snapshot, err = self.thread_module.get(worker.job_id)
    if not snapshot then
        self.worker = nil
        if self.thread_module then
            pcall(self.thread_module.stop, worker.job_id)
        end
        self:_abort(worker.output, "tts worker lost: " .. error_text(err))
        return
    end
    local status = snapshot.status
    if status == "queued" or status == "running" or status == "stopping" then
        return
    end
    self.worker = nil
    self:_handle_worker_terminal(worker, snapshot)
end

function Controller:_poll_player()
    local playback = self.playback
    if not playback then
        return
    end
    local player = self.player
    if not player then
        self:_finish_segment_playback(false, "player handle is missing")
        return
    end
    local ok, status, status_err = pcall(player.status, player)
    if not ok or type(status) ~= "table" then
        self:_finish_segment_playback(false,
            "status unavailable: " .. error_text(ok and status_err or status))
        return
    end
    local position = tonumber(status.position_ms)
    if position and position >= 0 and position == position then
        playback.position_ms = position
    end
    local duration = tonumber(status.duration_ms)
    if duration and duration > 0 and duration == duration then
        playback.duration_ms = duration
    end
    local state = status.state
    if state == "finished" then
        self:_finish_segment_playback(true, nil)
        return
    elseif state == "error" then
        local detail = tostring(status.last_error or "decode error")
        if status.error_code then
            detail = detail .. " (" .. tostring(status.error_code) .. ")"
        end
        if status.http_status then
            detail = detail .. " HTTP " .. tostring(status.http_status)
        end
        self:_finish_segment_playback(false, detail)
        return
    elseif state == "idle" or state == "stopped" then
        if time.elapsed_ms(playback.started_at) > 1500 then
            self:_finish_segment_playback(false, "player stopped")
            return
        end
    end
    if self.playback == playback then
        local ratio, total_chars = self:_playback_progress(playback)
        self:_publish_progress(playback.reply, ratio, total_chars, true)
    end
end

-- Cancel any active speech and begin a fresh request for `name` from segment 0.
function Controller:_begin_reply(name, text, label, settings)
    self:_cancel_active()
    self.reply_name = name
    self.settings = settings
    local label_text = type(label) == "string" and label or nil
    self.input_text = text
    self.input_label = label_text
    self.queue = {}
    self.next_play = 0
    self.segmented = settings.segment ~= false and settings.engine ~= "kokoro"
    self.segment_count = nil
    self.next_fetch = 0
    self.retry_segment = nil
    self.retry_at = nil
    self.retry_attempts = 0
    self.pending_failure = nil
    return self:_start_worker(settings, text, label_text, self.segmented and 0 or nil)
end

-- Queue or replace speech for one stored reply. `name` is the reply file name;
-- `text` is the raw reply body and `label` is an optional raw source label.
-- The LAN service owns text cleanup, label composition, truncation, segment
-- splitting and audio synthesis; this controller only requests, receives and
-- plays the audio segments in order.
function Controller:play_reply(name, text, label, settings)
    if self.closed or type(name) ~= "string" or name == "" then
        return
    end
    settings = settings or M.resolve_settings()
    if not settings.enabled then
        self:_cancel_if_active()
        return
    end
    if name == self.spoken_name or name == self.reply_name then
        return
    end
    if type(text) ~= "string" or not text:match("%S") then
        self:_cancel_if_active()
        return
    end
    if not self:_ensure_modules() then
        self:_cancel_if_active()
        return
    end

    self:_begin_reply(name, text, label, settings)
end

-- Manually replay a stored reply from the beginning, interrupting any current
-- synthesis or playback. The spoken marker is left untouched so a replay does
-- not cause the page to repeat the reply after a restart.
function Controller:replay_reply(name, text, label, settings)
    if self.closed or type(name) ~= "string" or name == "" then
        return false
    end
    settings = settings or M.resolve_settings()
    if not settings.enabled then
        self:_cancel_if_active()
        return false
    end
    if type(text) ~= "string" or not text:match("%S") then
        self:_cancel_if_active()
        return false
    end
    if not self:_ensure_modules() then
        self:_cancel_if_active()
        return false
    end
    return self:_begin_reply(name, text, label, settings)
end

function Controller:poll()
    if self.closed then
        return
    end
    if self.poll_at and time.elapsed_ms(self.poll_at) < M.POLL_MS then
        return
    end
    self.poll_at = time.millis()
    self:_poll_retry()
    self:_poll_worker()
    self:_poll_player()
    self:_poll_pa()
end

-- Stop synthesis/playback and remove cached audio. Device volume is owned by
-- the firmware/device side and is never read or changed here.
function Controller:close()
    if self.closed then
        return
    end
    self.closed = true
    self:_cancel_active()
    self:_disable_pa()
    self:_restore_output_mute()
    self:_cleanup_audio_dir(nil)
end

Controller.__close = Controller.close

return M
