-- Reply page: shows the latest Agent reply full screen.
--
-- The router rule `reply_viewer_relay` stores each completed Agent text,
-- pairs it with the latest incoming question for the same chat, and starts
-- this App when no other foreground App is using the screen. While it runs,
-- the page polls for a newer reply and exits on the `stop` marker that
-- http_deploy.py writes before an update.
--
-- The header shows the question, a scheduled task's source label, or the
-- default title. Tapping the header opens the full question in the content
-- area, paged like the reply; tapping it again returns to the reply.
-- Long-pressing the screen replays the current reply's voice from the start.
--
-- On circular and rounded panels every text line is wrapped against the chord
-- width of the rows it occupies, so text stays inside the visible outline.
-- Lines are centered on circular panels and left-aligned elsewhere.

local display = require("display")
local storage = require("storage")
local time = require("time")

local store = require("reply_store")

local tts_ok, tts = pcall(require, "tts")
if not tts_ok or type(tts) ~= "table" then
    tts = nil
end

local json_ok, json = pcall(require, "json")

local FONT_PATH = "/system/fonts/NotoSansSC-Regular-sub.ttf"
local FONT_FAMILY = "ReplySC"
local FALLBACK_FAMILY = "sans-serif"

-- A 360 px panel uses 30 px body text; other sizes scale from the shorter side.
local FONT_RATIO = 30 / 360
local MIN_FONT, MAX_FONT = 16, 48
local TITLE_RATIO = 0.67
local FOOTER_RATIO = 0.5
local EMPTY_FONT_RATIO = 0.7
local LINE_RATIO = 1.3
local TITLE_FONT_MIN, TITLE_FONT_MAX = 12, 24
local FOOTER_FONT_MIN, FOOTER_FONT_MAX = 11, 18
-- Digit and slash ink sits slightly below the font line-box center. Lift
-- footer text by this fraction of its size so it optically shares the
-- vertical center of the battery icon and paging chevrons.
local FOOTER_TEXT_OPTICAL_SHIFT_RATIO = 0.14
local EMPTY_FONT_MIN, EMPTY_FONT_MAX = 12, 36
local POLL_MS = 400
local WAIT_MS = 120
local LONG_PRESS_MS = 600
local LONG_PRESS_SLOP_RATIO = 0.08
local LONG_PRESS_SLOP_MIN = 12
local EDGE_PAD = 4
local TEXT_PAD_RATIO = 0.33
local TEXT_PAD_MIN, TEXT_PAD_MAX = 6, 16
local CONFIG_FILE = "config.json"
local CONFIG_FONT_KEY = "font_size"
local CONFIG_BATTERY_SHOW_KEY = "battery_show"
local CONFIG_BATTERY_MS_KEY = "battery_interval_ms"
local BATTERY_MS_DEFAULT = 5000
local BATTERY_MS_MIN, BATTERY_MS_MAX = 1000, 600000
local BATTERY_LOW_PERCENT = 20
local BATTERY_CHARGE_ON_MA = 5
local BATTERY_CHARGE_OFF_MA = 2

local MIN_SIZE = 160

local BG = 0xFF12161C
local INK = 0xFFE9EDF3
local MUTED = 0xFF8E9AA9
local ACCENT = 0xFFF0A24A
local LOW_BATTERY = 0xFFE0645A
local DIVIDER = 0xFF2B3441

local EMPTY_ZH = "还没有回复\n\n在 IM 中与 Agent 对话后，\n最新一条回复会显示在这里"
local EMPTY_EN = "No replies yet\n\nChat with the Agent in IM;\nthe latest reply appears here"
local TITLE_ZH = "最新回复"
local TITLE_EN = "LATEST REPLY"

local app_args = type(args) == "table" and args or {}

local function round(value)
    return math.floor(value + 0.5)
end

local function clamp(value, low, high)
    return math.max(low, math.min(high, value))
end

-- Remove CRs, tabs, control characters, trailing spaces and blank-line runs.
local function normalize(text)
    if type(text) ~= "string" then
        return ""
    end
    text = text:gsub("\r\n", "\n"):gsub("\r", "\n"):gsub("\t", "    ")
    text = text:gsub("%c", function(char)
        if char == "\n" then
            return char
        end
        return ""
    end)
    text = text:gsub("[ ]+\n", "\n"):gsub("\n\n\n+", "\n\n")
    return (text:gsub("^%s+", ""):gsub("%s+$", ""))
end

local function utf8_length(byte)
    if byte >= 0xF0 then
        return 4
    end
    if byte >= 0xE0 then
        return 3
    end
    if byte >= 0xC0 then
        return 2
    end
    return 1
end

local function codepoint(char)
    local b1, b2, b3, b4 = char:byte(1, 4)
    if b1 < 0x80 then
        return b1
    end
    if b1 < 0xE0 then
        return (b1 - 0xC0) * 64 + (b2 - 0x80)
    end
    if b1 < 0xF0 then
        return (b1 - 0xE0) * 4096 + (b2 - 0x80) * 64 + (b3 - 0x80)
    end
    return (b1 - 0xF0) * 262144 + (b2 - 0x80) * 4096 + (b3 - 0x80) * 64 + (b4 - 0x80)
end

-- Characters that may break anywhere, unlike a run of Latin letters.
local function breakable(cp)
    return (cp >= 0x2E80 and cp <= 0x9FFF) or
        (cp >= 0xF900 and cp <= 0xFAFF) or
        (cp >= 0xFE30 and cp <= 0xFE4F) or
        (cp >= 0xFF00 and cp <= 0xFFEF) or
        (cp >= 0x1F000 and cp <= 0x1FAFF) or
        (cp >= 0x20000 and cp <= 0x2FFFF)
end

local function each_utf8_char(text, callback)
    local index, length = 1, #text
    while index <= length do
        local size = utf8_length(text:byte(index))
        if index + size - 1 > length then
            size = 1
        end
        callback(text:sub(index, index + size - 1))
        index = index + size
    end
end

local function utf8_char_count(text)
    local count = 0
    each_utf8_char(text, function()
        count = count + 1
    end)
    return count
end

-- Wrap normalized text into visual lines using per-row pixel widths. Row
-- widths repeat every `lines_per_page` lines, matching what each page shows.
-- The width of a string is the sum of its cached glyph advances, so wrapping
-- stays linear in the text length and never draws wider than the measured sum.
local function wrap_lines(text, ctx, font, row_widths, lines_per_page)
    ctx.font = font
    local glyph_widths = {}

    local function glyph_width(char)
        local width = glyph_widths[char]
        if width == nil then
            local metrics = ctx:measureText(char)
            width = metrics and metrics.width or 0
            glyph_widths[char] = width
        end
        return width
    end

    local function text_width(value)
        local width = 0
        each_utf8_char(value, function(char)
            width = width + glyph_width(char)
        end)
        return width
    end

    local lines = {}

    local function layout_paragraph(paragraph)
        if paragraph == "" then
            lines[#lines + 1] = ""
            return
        end

        local current, current_width = "", 0
        local pending, pending_width = "", 0
        local emitted = #lines

        local function current_max()
            return row_widths[(#lines % lines_per_page) + 1]
        end

        local function flush()
            lines[#lines + 1] = current
            current, current_width = "", 0
            pending, pending_width = "", 0
        end

        local function append(value, width)
            current = current .. value
            current_width = current_width + width
        end

        local function add_piece(piece, width)
            if current ~= "" and current_width + pending_width + width > current_max() then
                flush()
            end
            if current == "" then
                pending, pending_width = "", 0
            end
            if width <= current_max() then
                append(pending .. piece, pending_width + width)
                pending, pending_width = "", 0
                return
            end
            -- A single word wider than the row breaks between its characters.
            pending, pending_width = "", 0
            each_utf8_char(piece, function(char)
                local char_width = glyph_width(char)
                if current ~= "" and current_width + char_width > current_max() then
                    flush()
                end
                append(char, char_width)
            end)
        end

        local function add_space(char)
            if current ~= "" or pending ~= "" then
                local width = glyph_width(char)
                pending = pending .. char
                pending_width = pending_width + width
            end
        end

        local word = {}
        local function flush_word()
            if #word == 0 then
                return
            end
            local piece = table.concat(word)
            word = {}
            add_piece(piece, text_width(piece))
        end

        each_utf8_char(paragraph, function(char)
            local cp = codepoint(char)
            if cp == 0x20 or cp == 0x3000 then
                flush_word()
                add_space(char)
            elseif breakable(cp) then
                flush_word()
                add_piece(char, glyph_width(char))
            else
                word[#word + 1] = char
            end
        end)
        flush_word()

        if current ~= "" then
            flush()
        elseif #lines == emitted then
            lines[#lines + 1] = ""
        end
    end

    for paragraph in (text .. "\n"):gmatch("(.-)\n") do
        layout_paragraph(paragraph)
    end
    return lines
end

local function config_path()
    return storage.join_path(store.root_dir(), CONFIG_FILE)
end

local function load_config()
    local raw = store.read(config_path())
    if not raw then
        return nil
    end
    if not json_ok or type(json) ~= "table" or type(json.decode) ~= "function" then
        return nil
    end
    local ok, decoded = pcall(json.decode, raw)
    if not ok or type(decoded) ~= "table" then
        print("[reply_viewer] ignoring invalid " .. CONFIG_FILE)
        return nil
    end
    return decoded
end

local function make_tts_controller()
    if not tts or type(tts.new) ~= "function" then
        return nil
    end
    local made, controller = pcall(tts.new, {
        data_dir = store.root_dir(),
        log_prefix = "[reply_viewer]",
    })
    if made and controller then
        return controller
    end
    print("[reply_viewer] tts unavailable: " .. tostring(controller))
    return nil
end

local function run()
    if store.stop_requested() then
        store.clear_stop()
        return {status = "stopped"}
    end

    local tts_ctl <close> = make_tts_controller()

    local opened, open_err = display.open()
    if not opened then
        error("display unavailable: " .. tostring(open_err and open_err.message or open_err), 0)
    end
    local screen <close> = opened

    local info = screen:info()
    local width, height = info.width, info.height
    if type(width) ~= "number" or type(height) ~= "number" or width < MIN_SIZE or height < MIN_SIZE then
        error("invalid screen size", 0)
    end
    local ctx = screen:getContext("2d")
    local short_side = math.min(width, height)

    local font_ok, loaded_font = pcall(display.loadFont, FONT_FAMILY, FONT_PATH)
    local face <close> = font_ok and loaded_font or nil
    local family = face and FONT_FAMILY or FALLBACK_FAMILY
    local has_cjk = face ~= nil

    local shape_ok, display_shape = pcall(require, "display_shape")
    local frame
    if shape_ok then
        local made, result = pcall(display_shape.new, width, height)
        if made then
            frame = result
        end
    end

    local function span_at(y, h)
        if frame then
            return frame:span(y, h)
        end
        return 0, width
    end

    local is_circle = frame ~= nil and frame.shape == "circle"
    local max_font = clamp(round(short_side * (MAX_FONT / 360)), MIN_FONT, MAX_FONT)
    local auto_font = clamp(round(short_side * FONT_RATIO), MIN_FONT, max_font)
    local title = has_cjk and TITLE_ZH or TITLE_EN
    local empty_text = has_cjk and EMPTY_ZH or EMPTY_EN

    local function single_line(value)
        return (value:gsub("%s+", " "))
    end

    -- Clip one line to the measured pixel width of the header, keeping room
    -- for an ellipsis when the text does not fit.
    local function fit_text(value, max_width, font)
        ctx.font = font
        local metrics = ctx:measureText(value)
        local width = metrics and metrics.width or 0
        if width <= max_width then
            return value
        end
        local ellipsis = "…"
        local ellipsis_metrics = ctx:measureText(ellipsis)
        local ellipsis_width = ellipsis_metrics and ellipsis_metrics.width or 0
        if ellipsis_width > max_width then
            ellipsis = "."
            ellipsis_metrics = ctx:measureText(ellipsis)
            ellipsis_width = ellipsis_metrics and ellipsis_metrics.width or 0
        end
        if ellipsis_width > max_width then
            return ""
        end
        local widths = {}
        local result, used = {}, 0
        local stopped = false
        each_utf8_char(value, function(char)
            if stopped then
                return
            end
            local char_width = widths[char]
            if char_width == nil then
                local char_metrics = ctx:measureText(char)
                char_width = char_metrics and char_metrics.width or 0
                widths[char] = char_width
            end
            if used + char_width + ellipsis_width > max_width then
                stopped = true
                return
            end
            result[#result + 1] = char
            used = used + char_width
        end)
        return table.concat(result) .. ellipsis
    end

    local function sanitize_font_size(value)
        local number
        if type(value) == "number" then
            number = value
        elseif type(value) == "string" then
            number = tonumber(value)
        end
        if type(number) ~= "number" or number ~= number or number == math.huge or number == -math.huge then
            return nil
        end
        return clamp(round(number), MIN_FONT, max_font)
    end

    local function resolve_font_size()
        local config = load_config()
        if type(config) == "table" and config[CONFIG_FONT_KEY] ~= nil then
            local size = sanitize_font_size(config[CONFIG_FONT_KEY])
            if size then
                return size
            end
            print("[reply_viewer] ignoring invalid " .. CONFIG_FONT_KEY .. " in " .. CONFIG_FILE)
        end
        if app_args[CONFIG_FONT_KEY] ~= nil then
            local size = sanitize_font_size(app_args[CONFIG_FONT_KEY])
            if size then
                return size
            end
        end
        return auto_font
    end

    local function sanitize_interval(value, low, high)
        local number
        if type(value) == "number" then
            number = value
        elseif type(value) == "string" then
            number = tonumber(value)
        end
        if type(number) ~= "number" or number ~= number or number == math.huge or number == -math.huge then
            return nil
        end
        return clamp(round(number), low, high)
    end

    local function sanitize_battery_interval(value)
        return sanitize_interval(value, BATTERY_MS_MIN, BATTERY_MS_MAX)
    end

    local function resolve_battery_show(config)
        if type(config) == "table" and config[CONFIG_BATTERY_SHOW_KEY] ~= nil then
            if type(config[CONFIG_BATTERY_SHOW_KEY]) == "boolean" then
                return config[CONFIG_BATTERY_SHOW_KEY]
            end
            print("[reply_viewer] ignoring invalid " .. CONFIG_BATTERY_SHOW_KEY .. " in " .. CONFIG_FILE)
        end
        if type(app_args[CONFIG_BATTERY_SHOW_KEY]) == "boolean" then
            return app_args[CONFIG_BATTERY_SHOW_KEY]
        end
        return true
    end

    local function resolve_battery_interval(config)
        if type(config) == "table" and config[CONFIG_BATTERY_MS_KEY] ~= nil then
            local interval = sanitize_battery_interval(config[CONFIG_BATTERY_MS_KEY])
            if interval then
                return interval
            end
            print("[reply_viewer] ignoring invalid " .. CONFIG_BATTERY_MS_KEY .. " in " .. CONFIG_FILE)
        end
        if app_args[CONFIG_BATTERY_MS_KEY] ~= nil then
            local interval = sanitize_battery_interval(app_args[CONFIG_BATTERY_MS_KEY])
            if interval then
                return interval
            end
        end
        return BATTERY_MS_DEFAULT
    end

    local function resolve_battery_settings()
        local config = load_config()
        return resolve_battery_show(config), resolve_battery_interval(config)
    end

    local function make_layout(body_size)
        local line_h = math.max(body_size + 4, round(body_size * LINE_RATIO))
        local title_size = clamp(round(body_size * TITLE_RATIO), TITLE_FONT_MIN, TITLE_FONT_MAX)
        local footer_size = clamp(round(body_size * FOOTER_RATIO), FOOTER_FONT_MIN, FOOTER_FONT_MAX)
        local text_pad = clamp(round(body_size * TEXT_PAD_RATIO), TEXT_PAD_MIN, TEXT_PAD_MAX)
        local body_font = string.format("%dpx %s", body_size, family)
        local title_font = string.format("%dpx %s", title_size, family)
        local footer_font = string.format("%dpx %s", footer_size, family)

        local title_y = clamp(round(height * 0.115), 24, 44)
        local header_top = title_y - math.ceil(title_size / 2)
        local _, header_span_width = span_at(header_top, title_size)
        local header_max_width = math.max(1, header_span_width - text_pad * 2)

        -- The footer band must fit inside the visible outline. Ask the shape for
        -- the lowest band that fits the counter and both chevrons, then place
        -- the glyphs at that band's center so they never collapse at a round bottom.
        local footer_h = clamp(round(footer_size * 1.7), 16, 30)
        local footer_need = clamp(round(width * 0.36), 108, 180)
        local footer_y = (frame and frame:bottom_for(footer_need, footer_h)) or (height - footer_h)
        local footer_center = footer_y + math.floor(footer_h / 2)
        local foot_left, foot_width = span_at(footer_center - math.ceil(footer_size / 2), footer_size)

        local text_top = math.max(round(height * 0.19), title_y + math.ceil(title_size / 2) + 12)
        local text_bottom = footer_y - 12
        local text_height = text_bottom - text_top
        local lines_per_page = math.floor(text_height / line_h)
        if lines_per_page < 1 then
            error("screen is too small for text", 0)
        end

        local row_widths, row_x, row_align = {}, {}, {}
        for row = 0, lines_per_page - 1 do
            local y = text_top + row * line_h
            local span_left, span_width = span_at(y, line_h)
            local available = span_width - text_pad * 2
            if available < body_size then
                error(string.format("screen is too narrow for text at row %d", row + 1), 0)
            end
            row_widths[row + 1] = available
            if is_circle then
                row_x[row + 1] = span_left + span_width / 2
                row_align[row + 1] = "center"
            else
                row_x[row + 1] = span_left + text_pad
                row_align[row + 1] = "left"
            end
        end

        local divider_y = text_top - 8
        local divider_left, divider_width = span_at(divider_y, 1)

        local empty_size = clamp(round(body_size * EMPTY_FONT_RATIO), EMPTY_FONT_MIN, EMPTY_FONT_MAX)
        local empty_line_h = math.max(empty_size + 4, round(empty_size * 1.35))
        local empty_capacity = math.max(1, math.floor(text_height / empty_line_h))
        local empty_row_widths, empty_row_x = {}, {}
        for row = 0, empty_capacity - 1 do
            local y = text_top + row * empty_line_h
            local span_left, span_width = span_at(y, empty_line_h)
            local available = span_width - text_pad * 2
            if available < body_size then
                error(string.format("screen is too narrow for text at row %d", row + 1), 0)
            end
            empty_row_widths[row + 1] = available
            empty_row_x[row + 1] = span_left + span_width / 2
        end
        local empty_font = string.format("%dpx %s", empty_size, family)
        local empty_lines = wrap_lines(empty_text, ctx, empty_font, empty_row_widths, empty_capacity)
        if #empty_lines > empty_capacity then
            local trimmed = {}
            for index = 1, empty_capacity do
                trimmed[index] = empty_lines[index]
            end
            empty_lines = trimmed
        end

        return {
            body_size = body_size,
            line_h = line_h,
            title_size = title_size,
            footer_size = footer_size,
            text_pad = text_pad,
            body_font = body_font,
            title_font = title_font,
            footer_font = footer_font,
            title_y = title_y,
            header_max_width = header_max_width,
            header_hit_bottom = divider_y + 4,
            footer_y = footer_y,
            footer_center = footer_center,
            foot_left = foot_left,
            foot_width = foot_width,
            text_top = text_top,
            text_bottom = text_bottom,
            lines_per_page = lines_per_page,
            row_widths = row_widths,
            row_x = row_x,
            row_align = row_align,
            divider_y = divider_y,
            divider_left = divider_left + text_pad,
            divider_right = divider_left + divider_width - text_pad,
            empty_font = empty_font,
            empty_line_h = empty_line_h,
            empty_capacity = empty_capacity,
            empty_row_x = empty_row_x,
            empty_lines = empty_lines,
        }
    end

    local layout = make_layout(resolve_font_size())
    local battery_show, battery_interval_ms = resolve_battery_settings()

    local text, current_name, lines, pages, page, dirty = "", nil, {}, 1, 1, true
    local raw_reply_text, raw_reply_label = nil, nil
    local page_char_ranges, reply_chars = {}, 0
    local question = ""
    local label = ""
    local question_lines, question_pages, question_page = {}, 1, 1
    local question_open = false
    local header_text = title
    local tts_follow = true
    local tts_max_chars = (tts and tonumber(tts.CONFIG_DEFAULT_MAX_CHARS)) or 300
    local battery_poll_at = 0
    local battery_reader = nil
    local battery_soc = nil
    local battery_charging = false
    local battery_module_checked, battery_module = false, nil
    local battery_ready_logged = false
    local long_press_slop = math.max(LONG_PRESS_SLOP_MIN,
        round(math.min(width, height) * LONG_PRESS_SLOP_RATIO))
    local long_press = nil
    local suppress_tap = false
    local running, stopped = true, false

    local function showing_question()
        return question_open and question ~= ""
    end

    local function build_page_ranges(wrapped_lines, page_count, per_page)
        local ranges = {}
        local total = 0
        for p = 1, page_count do
            local first = (p - 1) * per_page + 1
            local last = math.min(#wrapped_lines, p * per_page)
            local count = 0
            for index = first, last do
                count = count + utf8_char_count(wrapped_lines[index])
            end
            if count > 0 then
                ranges[p] = {start = total, finish = total + count}
                total = total + count
            end
        end
        return ranges, total
    end

    local function update_header()
        if question ~= "" then
            header_text = fit_text(single_line(question),
                layout.header_max_width, layout.title_font)
        elseif label ~= "" then
            header_text = fit_text(single_line(label),
                layout.header_max_width, layout.title_font)
        else
            header_text = fit_text(title, layout.header_max_width, layout.title_font)
        end
    end

    local function apply_reply(value, question_value, label_value)
        raw_reply_text = value
        raw_reply_label = label_value
        text = normalize(value)
        question = normalize(question_value or "")
        label = normalize(label_value or "")
        pages = 1
        page = 1
        question_open = false
        question_page = 1
        tts_follow = true
        if text == "" then
            lines = {}
            page_char_ranges = {}
            reply_chars = 0
        else
            lines = wrap_lines(text, ctx, layout.body_font, layout.row_widths, layout.lines_per_page)
            pages = math.max(1, math.ceil(#lines / layout.lines_per_page))
            page_char_ranges, reply_chars = build_page_ranges(lines, pages, layout.lines_per_page)
        end
        if question == "" then
            question_lines = {}
            question_pages = 1
        else
            question_lines = wrap_lines(question, ctx, layout.body_font, layout.row_widths,
                layout.lines_per_page)
            question_pages = math.max(1, math.ceil(#question_lines / layout.lines_per_page))
        end
        update_header()
        dirty = true
    end

    local function resolve_tts_settings()
        if not tts_ctl or not tts or type(tts.resolve_settings) ~= "function" then
            return nil
        end
        local ok, settings = pcall(tts.resolve_settings, load_config(), app_args)
        if not ok or type(settings) ~= "table" then
            return nil
        end
        local max_chars = tonumber(settings.max_chars)
        if max_chars and max_chars > 0 then
            tts_max_chars = max_chars
        end
        return settings
    end

    local function replay_current_reply()
        if not tts_ctl or type(current_name) ~= "string" or current_name == ""
                or type(raw_reply_text) ~= "string" then
            return false
        end
        if type(tts_ctl.replay_reply) ~= "function" then
            return false
        end
        local settings = resolve_tts_settings()
        if not settings then
            return false
        end
        local ok, replayed = pcall(tts_ctl.replay_reply, tts_ctl,
            current_name, raw_reply_text, raw_reply_label, settings)
        return ok and replayed == true
    end

    local function battery_close()
        if battery_reader then
            local reader = battery_reader
            battery_reader = nil
            pcall(function()
                reader:close()
            end)
        end
    end

    local function load_battery_module()
        if not battery_module_checked then
            battery_module_checked = true
            local ok, module = pcall(require, "battery")
            if ok and type(module) == "table" and type(module.open) == "function" then
                battery_module = module
            end
        end
        return battery_module
    end

    local function battery_refresh()
        if not battery_show then
            battery_close()
            if battery_soc ~= nil or battery_charging then
                battery_soc = nil
                battery_charging = false
                dirty = true
            end
            return
        end
        if not battery_reader then
            local module = load_battery_module()
            if not module then
                return
            end
            local ok_open, reader = pcall(module.open)
            if not ok_open or reader == nil then
                return
            end
            battery_reader = reader
        end
        local ok, soc = pcall(function()
            return battery_reader:read_soc()
        end)
        if not ok or type(soc) ~= "number" then
            battery_close()
            if battery_soc ~= nil or battery_charging then
                battery_soc = nil
                battery_charging = false
                dirty = true
            end
            return
        end
        soc = clamp(round(soc), 0, 100)
        if battery_soc ~= soc then
            battery_soc = soc
            dirty = true
        end
        local ok_current, current = pcall(function()
            return battery_reader:read_current()
        end)
        local charging = false
        local current_ma = nil
        if ok_current and type(current) == "number" then
            current_ma = current
            if current >= BATTERY_CHARGE_ON_MA then
                charging = true
            elseif current <= BATTERY_CHARGE_OFF_MA then
                charging = false
            else
                charging = battery_charging
            end
        end
        if charging ~= battery_charging then
            battery_charging = charging
            dirty = true
            if current_ma then
                print(string.format("[reply_viewer] battery %s (%d mA)",
                    charging and "charging" or "not charging", current_ma))
            else
                print("[reply_viewer] battery charge state unavailable")
            end
        end
        if not battery_ready_logged then
            battery_ready_logged = true
            if current_ma then
                print(string.format("[reply_viewer] battery %d%% (%d mA)", soc, current_ma))
            else
                print(string.format("[reply_viewer] battery %d%%", soc))
            end
        end
    end

    -- Take the newest stored reply when its file name changed. The page only
    -- reads; the relay prunes older files after publishing, so the page must
    -- not delete a file that a concurrent publish just committed.
    local function refresh(reload_font)
        local name = store.latest_name()
        if not name or name == current_name then
            return false
        end
        local value = store.read(store.reply_path(name))
        if not value then
            return false
        end
        local question_path = store.question_path(name)
        local question_value = question_path and store.read(question_path) or nil
        local label_path = store.label_path(name)
        local label_value = label_path and store.read(label_path) or nil
        current_name = name
        if reload_font then
            local body_size = resolve_font_size()
            if body_size ~= layout.body_size then
                layout = make_layout(body_size)
                print(string.format("[reply_viewer] font %dpx", body_size))
            end
            local show, battery_ms = resolve_battery_settings()
            if show ~= battery_show or battery_ms ~= battery_interval_ms then
                battery_show, battery_interval_ms = show, battery_ms
                battery_poll_at = time.millis() - battery_interval_ms
                if not battery_show then
                    battery_close()
                    battery_soc = nil
                    battery_charging = false
                end
            end
        end
        apply_reply(value, question_value, label_value)
        local settings = resolve_tts_settings()
        if settings then
            pcall(tts_ctl.play_reply, tts_ctl, name, value, label_value, settings)
        end
        return true
    end

    local function turn(delta)
        if showing_question() then
            local target = question_page + delta
            if target >= 1 and target <= question_pages and target ~= question_page then
                question_page = target
                dirty = true
                return true
            end
        else
            local target = page + delta
            if target >= 1 and target <= pages and target ~= page then
                page = target
                tts_follow = false
                dirty = true
                return true
            end
        end
        return false
    end

    local function page_for_char(index)
        local fallback = 1
        for p = 1, pages do
            local range = page_char_ranges[p]
            if range then
                fallback = p
                if index < range.finish then
                    return p
                end
            end
        end
        return fallback
    end

    -- Follow the spoken character ratio within the displayed portion that the
    -- service actually speaks. Manual paging pauses this until the next reply.
    local function sync_tts_page()
        if not tts_ctl or not tts_follow or text == "" or pages <= 1
                or showing_question() or reply_chars <= 0 then
            return false
        end
        if type(tts_ctl.progress) ~= "function" then
            return false
        end
        local ok, progress = pcall(tts_ctl.progress, tts_ctl)
        if not ok or type(progress) ~= "table" or progress.reply ~= current_name then
            return false
        end
        local ratio = tonumber(progress.ratio)
        if not ratio or ratio ~= ratio then
            return false
        end
        local limit = math.min(reply_chars, tts_max_chars)
        local total_chars = tonumber(progress.total_chars)
        if total_chars and total_chars > 0 then
            limit = math.min(limit, total_chars)
        end
        if limit <= 0 then
            return false
        end
        local spoken = math.floor(clamp(ratio, 0, 1) * limit)
        local char_index = 0
        if spoken > 0 then
            char_index = math.min(spoken - 1, reply_chars - 1)
        end
        local target = page_for_char(char_index)
        if target ~= page then
            page = target
            dirty = true
            return true
        end
        return false
    end

    local function draw()
        local L = layout
        screen:beginFrame({clear = BG})

        ctx.textAlign = "center"
        ctx.textBaseline = "middle"
        ctx.font = L.title_font
        ctx.fillStyle = (question ~= "" or label ~= "") and ACCENT or MUTED
        ctx:fillText(header_text, math.floor(width / 2), L.title_y)

        ctx.strokeStyle = DIVIDER
        ctx.lineWidth = 1
        ctx:line(L.divider_left, L.divider_y, L.divider_right, L.divider_y)

        local open_question = showing_question()
        if open_question then
            ctx.font = L.body_font
            ctx.fillStyle = INK
            ctx.textBaseline = "middle"
            local first = (question_page - 1) * L.lines_per_page
            for row = 0, L.lines_per_page - 1 do
                local line = question_lines[first + row + 1]
                if not line then
                    break
                end
                if line ~= "" then
                    ctx.textAlign = L.row_align[row + 1]
                    local y = L.text_top + row * L.line_h + L.line_h / 2
                    ctx:fillText(line, L.row_x[row + 1], y)
                end
            end
        elseif text == "" then
            ctx.font = L.empty_font
            ctx.fillStyle = INK
            ctx.textAlign = "center"
            ctx.textBaseline = "middle"
            for index, line in ipairs(L.empty_lines) do
                if line ~= "" then
                    local row = ((index - 1) % L.empty_capacity) + 1
                    local y = L.text_top + (index - 1) * L.empty_line_h + L.empty_line_h / 2
                    ctx:fillText(line, L.empty_row_x[row], y)
                end
            end
        else
            ctx.font = L.body_font
            ctx.fillStyle = INK
            ctx.textBaseline = "middle"
            local first = (page - 1) * L.lines_per_page
            for row = 0, L.lines_per_page - 1 do
                local line = lines[first + row + 1]
                if not line then
                    break
                end
                if line ~= "" then
                    ctx.textAlign = L.row_align[row + 1]
                    local y = L.text_top + row * L.line_h + L.line_h / 2
                    ctx:fillText(line, L.row_x[row + 1], y)
                end
            end
        end

        local active_page = open_question and question_page or page
        local active_pages = open_question and question_pages or pages
        local chevron = clamp(round(L.footer_size * 0.34), 3, 6)
        ctx.font = L.footer_font
        ctx.textBaseline = "middle"
        local page_text = string.format("%d / %d", active_page, active_pages)
        local page_metrics = ctx:measureText(page_text)
        local page_width = page_metrics and page_metrics.width or 0
        local battery_text = battery_soc and string.format("%d%%", battery_soc) or nil
        local battery_color = battery_soc and battery_soc <= BATTERY_LOW_PERCENT and LOW_BATTERY or MUTED
        local battery_text_width = 0
        if battery_text then
            local metrics = ctx:measureText(battery_text)
            battery_text_width = metrics and metrics.width or 0
        end
        local icon_gap = 3
        local icon_w = battery_text and clamp(round(L.footer_size * 1.15), 12, 22) or 0
        local gap = 8
        local function footer_width(icon_width, icon_space, text_width)
            if not battery_text then
                return page_width
            end
            return page_width + gap + icon_width + icon_space + text_width
        end
        local total_width = footer_width(icon_w, icon_w > 0 and icon_gap or 0, battery_text_width)
        local max_width = math.max(1, L.foot_width - 28 - 2 * chevron - 8)
        if battery_text and total_width > max_width then
            icon_w = 0
            total_width = footer_width(0, 0, battery_text_width)
            if total_width > max_width then
                battery_text = nil
                total_width = page_width
            end
        end
        local start_x = round((width - total_width) / 2)
        local footer_text_y = L.footer_center - round(L.footer_size * FOOTER_TEXT_OPTICAL_SHIFT_RATIO)
        ctx.textAlign = "left"
        ctx.fillStyle = MUTED
        ctx:fillText(page_text, start_x, footer_text_y)
        if battery_text then
            local x = start_x + page_width + gap
            if icon_w > 0 then
                local icon_h = clamp(round(L.footer_size * 0.62), 7, 13)
                local nub_w = math.max(1, round(icon_w * 0.12))
                local body_w = icon_w - nub_w
                local icon_y = L.footer_center - math.floor(icon_h / 2)
                ctx.strokeStyle = battery_color
                ctx.fillStyle = battery_color
                ctx.lineWidth = 1
                ctx:strokeRect(x + 0.5, icon_y + 0.5, body_w - 1, icon_h - 1)
                local nub_h = math.max(2, round(icon_h * 0.5))
                ctx:fillRect(x + body_w, L.footer_center - math.floor(nub_h / 2), nub_w, nub_h)
                if battery_charging then
                    -- Leave the body unfilled so the charging bolt stays legible
                    -- against the dark page background.
                    local cx = x + body_w / 2
                    local top = icon_y + 1
                    local middle = icon_y + icon_h / 2
                    local bottom = icon_y + icon_h - 1
                    local dx = math.max(1.5, body_w * 0.16)
                    ctx.strokeStyle = ACCENT
                    ctx.lineWidth = icon_h >= 11 and 2 or 1
                    ctx.lineCap = "round"
                    ctx:line(cx + dx, top, cx - dx, middle - 0.5)
                    ctx:line(cx - dx, middle - 0.5, cx + dx * 0.6, middle + 0.5)
                    ctx:line(cx + dx * 0.6, middle + 0.5, cx - dx * 0.7, bottom)
                else
                    local fill_max = body_w - 3
                    local fill_w = round(fill_max * battery_soc / 100)
                    if fill_w > 0 then
                        ctx:fillRect(x + 1.5, icon_y + 2, fill_w, math.max(1, icon_h - 4))
                    end
                end
                x = x + icon_w + icon_gap
            end
            ctx.fillStyle = battery_color
            ctx:fillText(battery_text, x, footer_text_y)
        end

        if open_question or text ~= "" then
            ctx.strokeStyle = active_page > 1 and MUTED or DIVIDER
            ctx.lineWidth = 2
            ctx.lineCap = "round"
            local left_x = L.foot_left + 14
            local right_x = L.foot_left + L.foot_width - 14
            if active_page > 1 then
                ctx:line(left_x + chevron, L.footer_center - chevron, left_x, L.footer_center)
                ctx:line(left_x, L.footer_center, left_x + chevron, L.footer_center + chevron)
            end
            ctx.strokeStyle = active_page < active_pages and MUTED or DIVIDER
            if active_page < active_pages then
                ctx:line(right_x - chevron, L.footer_center - chevron, right_x, L.footer_center)
                ctx:line(right_x, L.footer_center, right_x - chevron, L.footer_center + chevron)
            end
        end

        screen:endFrame()
    end

    local function long_press_distance(x, y)
        local dx = x - long_press.x
        local dy = y - long_press.y
        return dx * dx + dy * dy
    end

    local function fire_long_press()
        if not long_press or long_press.fired then
            return false
        end
        if time.elapsed_ms(long_press.started) < LONG_PRESS_MS then
            return false
        end
        long_press.fired = true
        suppress_tap = true
        local replayed = replay_current_reply()
        print(string.format("[reply_viewer] long press replay %s (%s)",
            current_name or "?", replayed and "started" or "ignored"))
        return true
    end

    local function handle(event)
        if event.type == "down" then
            suppress_tap = false
            long_press = {
                id = event.id,
                x = event.x,
                y = event.y,
                started = time.millis(),
                fired = false,
            }
        elseif event.type == "move" then
            if long_press and not long_press.fired
                    and (event.id == long_press.id or event.id == nil)
                    and long_press_distance(event.x, event.y)
                        > long_press_slop * long_press_slop then
                long_press = nil
            end
        elseif event.type == "up" then
            if long_press and (event.id == long_press.id or event.id == nil) then
                fire_long_press()
                long_press = nil
            end
        elseif event.type == "tap" then
            if suppress_tap then
                suppress_tap = false
            elseif question ~= "" and event.y <= layout.header_hit_bottom then
                question_open = not question_open
                if question_open then
                    question_page = 1
                end
                dirty = true
            elseif event.x < width / 2 then
                turn(-1)
            else
                turn(1)
            end
        elseif event.type == "swipe" then
            local long_press_fired = long_press and long_press.fired
            long_press = nil
            suppress_tap = false
            if not long_press_fired then
                if event.direction == "left" then
                    turn(1)
                elseif event.direction == "right" then
                    turn(-1)
                end
            end
        end
    end

    refresh(false)
    battery_refresh()
    battery_poll_at = time.millis()
    dirty = true
    print(string.format("[reply_viewer] page ready on %dx%d %s, font %dpx, %d lines/page",
        width, height, frame and frame.shape or "screen", layout.body_size, layout.lines_per_page))

    local poll_at = 0
    while running do
        for event in screen:events() do
            handle(event)
        end
        fire_long_press()

        local now = time.millis()
        if time.elapsed_ms(poll_at) >= POLL_MS then
            poll_at = now
            if store.stop_requested() then
                stopped = true
                running = false
            elseif refresh(true) then
                dirty = true
            end
        end

        if battery_show and time.elapsed_ms(battery_poll_at) >= battery_interval_ms then
            battery_poll_at = now
            battery_refresh()
        end

        if tts_ctl then
            pcall(tts_ctl.poll, tts_ctl)
            sync_tts_page()
        end

        if dirty then
            draw()
            dirty = false
        end
        if running then
            local event = screen:poll(WAIT_MS)
            if event then
                handle(event)
            end
        end
    end

    battery_close()
    if stopped then
        store.clear_stop()
    end
    return {status = stopped and "stopped" or "closed"}
end

local ok, result = xpcall(run, debug.traceback)
if not ok then
    print("[reply_viewer] ERROR: " .. tostring(result))
    error(result, 0)
end
return result
