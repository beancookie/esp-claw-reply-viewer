-- Text-to-speech controller for the reply page.
--
-- The page speaks only while it is the foreground App. `tts_worker.lua` sends
-- the raw reply text and optional source label to the LAN Kokoro service in a
-- child job; the service cleans Markdown/URLs, composes the label and body,
-- truncates the body and synthesizes one audio file. This controller only
-- receives that file and plays it asynchronously with `audio.player`. A new
-- reply cancels the old synthesis or playback and replaces the cached audio.
-- Failures are logged and never interrupt page rendering. The last
-- successfully played reply name is stored in `tts_spoken`, so a reply that
-- arrived while another App owned the screen is spoken once when the page next
-- opens.

local storage = require("storage")
local time = require("time")

local M = {}

M.CONFIG_DEFAULT_URL = "http://172.16.1.14:5000/v1/audio/speech"
M.CONFIG_DEFAULT_VOICE = "zf_001"
M.CONFIG_DEFAULT_MODEL = "tts-1"
M.CONFIG_DEFAULT_FORMAT = "wav"
M.CONFIG_DEFAULT_SPEED = 1.0
M.CONFIG_DEFAULT_VOLUME = 80
M.CONFIG_DEFAULT_MAX_CHARS = 300
M.CONFIG_DEFAULT_TIMEOUT_MS = 90000

M.MAX_CHARS_MIN, M.MAX_CHARS_MAX = 20, 2000
M.TIMEOUT_MS_MIN, M.TIMEOUT_MS_MAX = 1000, 120000
M.SPEED_MIN, M.SPEED_MAX = 0.5, 2.0
M.VOLUME_MIN, M.VOLUME_MAX = 0, 100
M.MAX_AUDIO_BYTES = 8 * 1024 * 1024
M.POLL_MS = 120
M.TTS_DIR = "tts"
M.TTS_SPOKEN_FILE = "tts_spoken"
M.TTS_WORKER_FILE = "tts_worker.lua"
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
    return sanitize_text(value, 128, false)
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

local function sanitize_volume(value)
    return bounded_number(value, M.VOLUME_MIN, M.VOLUME_MAX)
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
        voice = pick("tts_voice", M.CONFIG_DEFAULT_VOICE, sanitize_voice, config, app_args, log_prefix),
        model = pick("tts_model", M.CONFIG_DEFAULT_MODEL, sanitize_voice, config, app_args, log_prefix),
        api_key = pick("tts_api_key", "", sanitize_api_key, config, app_args, log_prefix),
        format = pick("tts_format", M.CONFIG_DEFAULT_FORMAT, sanitize_format, config, app_args, log_prefix),
        speed = pick("tts_speed", M.CONFIG_DEFAULT_SPEED, sanitize_speed, config, app_args, log_prefix),
        volume = pick("tts_volume", M.CONFIG_DEFAULT_VOLUME, sanitize_volume, config, app_args, log_prefix),
        max_chars = pick("tts_max_chars", M.CONFIG_DEFAULT_MAX_CHARS, sanitize_max_chars, config, app_args, log_prefix),
        timeout_ms = pick("tts_timeout_ms", M.CONFIG_DEFAULT_TIMEOUT_MS, sanitize_timeout, config, app_args, log_prefix),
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
        spoken_path = storage.join_path(data_dir, M.TTS_SPOKEN_FILE),
        audio_module = nil,
        audio_checked = false,
        thread_module = nil,
        thread_checked = false,
        gpio_module = nil,
        gpio_checked = false,
        pa_enabled = false,
        worker = nil,
        playback = nil,
        last_output_stamp = 0,
        reply_name = nil,
        settings = nil,
        spoken_name = nil,
        poll_at = nil,
        saved_volume = nil,
        volume_saved = false,
        warned = {},
        closed = false,
    }, Controller)
    self.spoken_name = self:_read_spoken()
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
    local items = storage.listdir(self.dir)
    if not items then
        return
    end
    for _, entry in ipairs(items) do
        if entry.type == "file" and is_tts_artifact(entry.name) then
            local path = storage.join_path(self.dir, entry.name)
            if path ~= keep then
                os.remove(path)
            end
        end
    end
end

function Controller:_choose_output(format)
    local stamp = time.millis()
    if stamp <= self.last_output_stamp then
        stamp = self.last_output_stamp + 1
    end
    for _ = 1, 1000 do
        local name = string.format("tts_%08x.%s", stamp, format)
        local path = storage.join_path(self.dir, name)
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

function Controller:_close_player()
    local playback = self.playback
    self.playback = nil
    if playback then
        pcall(playback.player.stop, playback.player)
        pcall(playback.player.close, playback.player)
    end
end

-- Delete the active audio, forget the reply and clear stale artifacts.
function Controller:_abort(path, message)
    if message then
        self:_log(message)
    end
    if path then
        os.remove(path)
    end
    self.reply_name = nil
    self:_restore_volume()
    self:_cleanup_audio_dir(nil)
end

-- Stop any synthesis or playback, drop cached audio and forget the active
-- target. The spoken marker is deliberately kept.
function Controller:_cancel_active()
    local active = self.playback or self.worker
    self:_close_player()
    self:_stop_worker()
    self:_abort(active and active.output or nil, nil)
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
-- through the Lua gpio module keeps the lease for the page lifetime, so the
-- output stays driven until close() or the page Lua state is torn down.
function Controller:_enable_pa()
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
    if not self.pa_enabled then
        return
    end
    self.pa_enabled = false
    if self.gpio_module then
        pcall(self.gpio_module.set_level, M.PA_GPIO_PIN, 0)
    end
end

function Controller:_apply_volume(volume)
    local audio = self.audio_module
    if not audio or type(audio.output_volume) ~= "function" then
        return
    end
    if not self.volume_saved then
        local ok, current = pcall(audio.output_volume)
        if ok and type(current) == "number" then
            self.saved_volume = current
        end
        self.volume_saved = true
    end
    local ok, applied, err = pcall(audio.output_volume, volume)
    if not ok or not applied then
        self:_log_once("volume", "tts volume error: " .. error_text(ok and err or applied))
    end
end

function Controller:_restore_volume()
    if self.volume_saved and self.saved_volume ~= nil and self.audio_module then
        pcall(self.audio_module.output_volume, self.saved_volume)
    end
    self.volume_saved = false
    self.saved_volume = nil
end

function Controller:_start_worker(settings, text, label)
    local made, mkdir_err = storage.mkdir(self.dir)
    if not made then
        self:_abort(nil, "tts failed: cannot create audio directory: " .. error_text(mkdir_err))
        return false
    end
    local output = self:_choose_output(settings.format)
    if not output then
        self:_abort(nil, "tts failed: cannot allocate audio file name")
        return false
    end
    self:_cleanup_audio_dir(output)

    local worker_args = {
        url = settings.url,
        model = settings.model,
        voice = settings.voice,
        api_key = settings.api_key,
        format = settings.format,
        speed = settings.speed,
        input = text,
        label = label,
        max_chars = settings.max_chars,
        output_path = output,
        timeout_ms = settings.timeout_ms,
        max_bytes = M.MAX_AUDIO_BYTES,
    }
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
    }
    self:_log(string.format("tts synth start voice=%s format=%s speed=%.2f input_bytes=%d",
        settings.voice, settings.format, settings.speed, #text))
    return true
end

function Controller:_start_playback(path, name)
    local settings = self.settings
    self:_enable_pa()
    self:_apply_volume(settings.volume)
    local ok_create, player, create_err = pcall(self.audio_module.player, {gain = 1})
    if not ok_create or player == nil then
        self:_abort(path, "tts player failed: " .. error_text(ok_create and create_err or player))
        return
    end
    local ok_play, played, play_err = pcall(player.play, player, path)
    if not ok_play or not played then
        pcall(player.close, player)
        self:_abort(path, "tts play failed: " .. error_text(ok_play and play_err or played))
        return
    end
    self.playback = {
        player = player,
        reply = name,
        output = path,
        started_at = time.millis(),
    }
    self:_log("tts play " .. name)
end

function Controller:_handle_worker_terminal(worker, snapshot)
    local name = worker.reply
    local output = worker.output
    local status = snapshot and snapshot.status or "failed"

    if status ~= "done" then
        self:_abort(output, "tts synth " .. tostring(status) .. ": "
            .. error_text(snapshot and snapshot.error))
        return
    end

    local value = snapshot.value
    if type(value) ~= "table" or value.ok ~= true then
        local reason = type(value) == "table" and (value.error or value.code) or "invalid worker result"
        self:_abort(output, "tts synth failed: " .. tostring(reason))
        return
    end

    local path = value.path or output
    if path ~= output or type(path) ~= "string" or not storage.exists(path) then
        self:_abort(output, "tts synth failed: audio file is missing")
        return
    end

    self:_start_playback(path, name)
end

function Controller:_finish_playback(success, message)
    local playback = self.playback
    local name = playback and playback.reply or nil
    self:_close_player()
    local detail = nil
    if not success then
        detail = "tts play failed: " .. tostring(message)
    end
    self:_abort(playback and playback.output or nil, detail)
    return name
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
    local ok, status, status_err = pcall(playback.player.status, playback.player)
    if not ok or type(status) ~= "table" then
        self:_finish_playback(false, "status unavailable: " .. error_text(ok and status_err or status))
        return
    end
    local state = status.state
    if state == "finished" then
        local name = self:_finish_playback(true, nil)
        if name then
            self:_mark_spoken(name)
        end
    elseif state == "error" then
        local detail = tostring(status.last_error or "decode error")
        if status.error_code then
            detail = detail .. " (" .. tostring(status.error_code) .. ")"
        end
        if status.http_status then
            detail = detail .. " HTTP " .. tostring(status.http_status)
        end
        self:_finish_playback(false, detail)
    elseif state == "idle" or state == "stopped" then
        if time.elapsed_ms(playback.started_at) > 1500 then
            self:_finish_playback(false, "player stopped")
        end
    end
end

-- Queue or replace speech for one stored reply. `name` is the reply file name;
-- `text` is the raw reply body and `label` is an optional raw source label.
-- The LAN service owns text cleanup, label composition, truncation and audio
-- synthesis; this controller only requests, receives and plays the audio.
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

    self:_cancel_active()
    self.reply_name = name
    self.settings = settings
    self:_start_worker(settings, text, type(label) == "string" and label or nil)
end

function Controller:poll()
    if self.closed then
        return
    end
    if self.poll_at and time.elapsed_ms(self.poll_at) < M.POLL_MS then
        return
    end
    self.poll_at = time.millis()
    self:_poll_worker()
    self:_poll_player()
end

-- Stop synthesis/playback, remove cached audio and restore the global volume.
function Controller:close()
    if self.closed then
        return
    end
    self.closed = true
    self:_cancel_active()
    self:_disable_pa()
    self:_restore_volume()
    self:_cleanup_audio_dir(nil)
end

Controller.__close = Controller.close

return M
