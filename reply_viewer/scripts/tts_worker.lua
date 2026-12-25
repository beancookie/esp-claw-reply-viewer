-- Child job: synthesize one reply segment into a WAV/MP3 file over HTTP.
--
-- `tts.lua` starts this script with `thread.start` so the blocking HTTP
-- request never stalls the page loop. The script posts the raw reply text,
-- optional source label and optional zero-based segment index; the LAN service
-- strips Markdown/URLs, prepends the label, truncates to `max_chars`, splits
-- the spoken text and synthesizes the requested segment. The audio is streamed
-- into the caller-selected output path (the parent chooses DATA or the PSRAM
-- RAM filesystem); `http.request` fails without leaving the destination behind.

local http = require("http")

local MAX_INPUT_BYTES = 32 * 1024
local MAX_LABEL_BYTES = 1024
local MAX_URL_BYTES = 512
local MAX_TOKEN_BYTES = 256
local MAX_OUTPUT_PATH_BYTES = 256
local MAX_NAME_BYTES = 128
local DEFAULT_TIMEOUT_MS = 90000
local DEFAULT_MAX_BYTES = 4 * 1024 * 1024
local DEFAULT_SPEED = 1.0
local DEFAULT_MAX_CHARS = 300
local DEFAULT_MODEL = "tts-1"
local MIN_TIMEOUT_MS, MAX_TIMEOUT_MS = 1000, 120000
-- Firmware accepts io_timeout_ms up to 120000; use the full request budget so
-- slow upstream synthesis is not cut off by a short socket idle timeout.
local MAX_IO_TIMEOUT_MS = 120000
local MIN_SPEED, MAX_SPEED = 0.5, 2.0
local MIN_MAX_CHARS, MAX_MAX_CHARS = 20, 2000
local MIN_MAX_BYTES, MAX_MAX_BYTES = 1024, 16 * 1024 * 1024

local function fail(code, message, extra)
    local result = {
        ok = false,
        code = code,
        message = message,
        error = message,
    }
    if type(extra) == "table" then
        for key, value in pairs(extra) do
            result[key] = value
        end
    end
    return result
end

local function header_integer(headers, wanted)
    if type(headers) ~= "table" then
        return nil
    end
    wanted = wanted:lower()
    local found = nil
    for _, header in ipairs(headers) do
        local name, value = nil, nil
        if type(header) == "table" then
            name = header.name or header[1]
            value = header.value or header[2]
        end
        if type(name) == "string" and name:lower() == wanted then
            local number = tonumber(value)
            if number and number >= 0 and number == math.floor(number) then
                found = number
            end
        end
    end
    return found
end

local function trimmed_arg(value, max_bytes)
    if type(value) ~= "string" then
        return nil
    end
    value = value:gsub("^%s+", ""):gsub("%s+$", "")
    if value == "" or #value > max_bytes or value:find("%c") then
        return nil
    end
    return value
end

-- Raw reply text and labels may contain newlines and Markdown; only reject
-- empty, oversized or NUL-containing payloads so the service can clean them.
local function raw_arg(value, max_bytes)
    if type(value) ~= "string" or #value > max_bytes or value:find("\0", 1, true) then
        return nil
    end
    if not value:match("%S") then
        return nil
    end
    return value
end

local function bounded_number(value, default, low, high, integer)
    if type(value) ~= "number" or value ~= value or value == math.huge or value == -math.huge then
        return default
    end
    if integer then
        value = math.floor(value + 0.5)
    end
    return math.max(low, math.min(high, value))
end

local function run(options)
    options = type(options) == "table" and options or {}
    local url = trimmed_arg(options.url, MAX_URL_BYTES)
    if not url or not url:match("^https?://") then
        return fail("invalid_args", "url must be an http(s) URL")
    end
    local input = raw_arg(options.input, MAX_INPUT_BYTES)
    if not input then
        return fail("invalid_args", "input must be non-empty text up to 32768 bytes")
    end
    local output = trimmed_arg(options.output_path, MAX_OUTPUT_PATH_BYTES)
    if not output then
        return fail("invalid_args", "output_path is required")
    end
    local format = options.format == "mp3" and "mp3" or "wav"
    local engine = trimmed_arg(options.engine, MAX_NAME_BYTES)
    local voice = trimmed_arg(options.voice, MAX_NAME_BYTES)
    local model = trimmed_arg(options.model, MAX_NAME_BYTES) or DEFAULT_MODEL
    local api_key = options.api_key
    if type(api_key) ~= "string" or #api_key > MAX_TOKEN_BYTES or api_key:find("%c") then
        api_key = ""
    end
    local label = raw_arg(options.label, MAX_LABEL_BYTES)
    local timeout_ms = bounded_number(options.timeout_ms, DEFAULT_TIMEOUT_MS,
        MIN_TIMEOUT_MS, MAX_TIMEOUT_MS, true)
    local max_bytes = bounded_number(options.max_bytes, DEFAULT_MAX_BYTES,
        MIN_MAX_BYTES, MAX_MAX_BYTES, true)
    local max_chars = bounded_number(options.max_chars, DEFAULT_MAX_CHARS,
        MIN_MAX_CHARS, MAX_MAX_CHARS, true)
    local speed = bounded_number(options.speed, DEFAULT_SPEED, MIN_SPEED, MAX_SPEED, false)
    local segment = nil
    if options.segment ~= nil then
        if type(options.segment) ~= "number" or options.segment < 0
                or options.segment ~= math.floor(options.segment) then
            return fail("invalid_args", "segment must be a non-negative integer")
        end
        segment = options.segment
    end

    local json_ok, json = pcall(require, "json")
    if not json_ok or type(json) ~= "table" or type(json.encode) ~= "function" then
        return fail("no_json", "json module is unavailable")
    end
    local payload = {
        model = model,
        input = input,
        response_format = format,
        speed = speed,
        max_chars = max_chars,
    }
    if segment ~= nil then
        payload.segment = segment
    end
    if engine then
        payload.engine = engine
    end
    if voice then
        payload.voice = voice
    end
    if label then
        payload.label = label
    end
    local encoded_ok, body = pcall(json.encode, payload)
    if not encoded_ok or type(body) ~= "string" then
        return fail("encode_failed", "cannot encode speech request")
    end

    local headers = {
        ["Content-Type"] = "application/json",
        ["Accept"] = format == "wav" and "audio/wav" or "audio/mpeg",
    }
    if api_key ~= "" then
        headers["Authorization"] = "Bearer " .. api_key
    end

    local response, err = http.request({
        url = url,
        method = "POST",
        headers = headers,
        body = body,
        output_path = output,
        timeout_ms = timeout_ms,
        io_timeout_ms = math.min(timeout_ms, MAX_IO_TIMEOUT_MS),
        max_bytes = max_bytes,
    })
    if not response then
        local code = type(err) == "table" and err.code or "request_failed"
        local message = type(err) == "table" and err.message or tostring(err)
        return fail(tostring(code), tostring(message), {
            retryable = code ~= "host_denied" and code ~= "redirect_denied"
                and code ~= "response_too_large" and code ~= "cancelled",
        })
    end

    local status = tonumber(response.status) or 0
    local bytes = tonumber(response.bytes) or 0
    local path = response.output_path or output
    if status < 200 or status >= 300 or bytes <= 0 then
        os.remove(path)
        return fail("unexpected_response",
            string.format("TTS returned HTTP %d (%d bytes)", status, bytes), {
                http_status = status,
                retryable = status >= 500,
            })
    end
    return {
        ok = true,
        path = path,
        bytes = bytes,
        status = status,
        segment = segment,
        segment_index = header_integer(response.headers, "x-tts-segment-index"),
        segment_count = header_integer(response.headers, "x-tts-segment-count"),
        spoken_chars = header_integer(response.headers, "x-spoken-chars"),
        total_chars = header_integer(response.headers, "x-tts-total-chars"),
    }
end

local ok, value = xpcall(run, debug.traceback, args)
if not ok then
    error(value, 0)
end
return value
