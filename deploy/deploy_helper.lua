-- Deployment helper for reply_viewer, executed from a temporary scheduler rule
-- written by http_deploy.py.
--
-- It performs the device-side steps that the HTTP control plane cannot do
-- directly: stopping the router-started page before an update, storing one
-- test reply, reporting status, starting the page, and installing or removing
-- the router rules.
--
-- Actions: stop, start, show, status, install_rule, remove_rule, remove_data.

local app = require("app")
local router = require("router")
local runtime = require("runtime")
local storage = require("storage")
local time = require("time")

local APP_ID = "reply_viewer"
local RULE_ID = "reply_viewer_relay"
local ANCHOR_RULE_ID = "agent_out_message"
local QUESTION_RULE_ID = "reply_viewer_question"
local QUESTION_ANCHOR_RULE_ID = "im_any_message_agent"
local STARTUP_RULE_ID = "reply_viewer_startup"

local DATA_ROOT = storage.get_root_dir()
local APP_ROOT = storage.join_path(DATA_ROOT, "apps", APP_ID)
local DATA_DIR = storage.join_path(DATA_ROOT, APP_ID)
local REPLY_DIR = storage.join_path(DATA_DIR, "replies")
local STOP_PATH = storage.join_path(DATA_DIR, "stop")
local RELAY_PATH = storage.join_path(APP_ROOT, "scripts", "relay.lua")
local QUESTION_PATH = storage.join_path(APP_ROOT, "scripts", "question.lua")
local AUTOSTART_PATH = storage.join_path(APP_ROOT, "scripts", "autostart.lua")
local REPLY_PATTERN = "^reply_%x+%.txt$"
local PART_SUFFIX = ".part"
local RULE_TIMEOUT_MS = 3000
local DEFAULT_STOP_TIMEOUT_MS = 35000
local SHOW_MAX_BYTES = 24576
local MAX_NAME_ATTEMPTS = 1000

local function app_entry()
    local entries = app.list()
    if type(entries) ~= "table" then
        return nil
    end
    for _, entry in ipairs(entries) do
        if type(entry) == "table" and entry.app_id == APP_ID then
            return entry
        end
    end
    return nil
end

local function reply_names()
    local items = storage.listdir(REPLY_DIR)
    if not items then
        return {}
    end
    local names = {}
    for _, entry in ipairs(items) do
        if entry.type == "file" and entry.name:match(REPLY_PATTERN) then
            names[#names + 1] = entry.name
        end
    end
    table.sort(names)
    return names
end

local function utf8_prefix(text, limit)
    local index, bytes = 1, 0
    while index <= #text do
        local lead = text:byte(index)
        local size = 1
        if lead >= 0xF0 then
            size = 4
        elseif lead >= 0xE0 then
            size = 3
        elseif lead >= 0xC0 then
            size = 2
        end
        if bytes + size > limit then
            break
        end
        bytes = bytes + size
        index = index + size
    end
    return text:sub(1, index - 1)
end

local function publish(text)
    local made, mkdir_err = storage.mkdir(REPLY_DIR)
    if not made then
        return nil, {
            code = "storage_error",
            message = "cannot create " .. REPLY_DIR,
            detail = mkdir_err and mkdir_err.message,
        }
    end
    if #text > SHOW_MAX_BYTES then
        text = utf8_prefix(text, SHOW_MAX_BYTES)
    end

    local stamp = time.millis()
    local name, final
    for _ = 1, MAX_NAME_ATTEMPTS do
        name = string.format("reply_%08x.txt", stamp)
        final = storage.join_path(REPLY_DIR, name)
        if not storage.exists(final) then
            break
        end
        stamp = stamp + 1
        final = nil
    end
    if not final then
        return nil, {code = "storage_error", message = "cannot allocate a reply file name"}
    end

    local partial = final .. PART_SUFFIX
    local file = io.open(partial, "wb")
    if not file then
        return nil, {code = "storage_error", message = "cannot write " .. partial}
    end
    local wrote = file:write(text)
    local closed = file:close()
    if not wrote or not closed then
        os.remove(partial)
        return nil, {code = "storage_error", message = "cannot write " .. partial}
    end
    if not os.rename(partial, final) then
        os.remove(partial)
        return nil, {code = "storage_error", message = "cannot publish " .. final}
    end
    for _, entry in ipairs(storage.listdir(REPLY_DIR) or {}) do
        if entry.type == "file" then
            if entry.name ~= name and entry.name:match(REPLY_PATTERN) then
                os.remove(storage.join_path(REPLY_DIR, entry.name))
            elseif entry.name:match("^question_%x+%.txt$") then
                os.remove(storage.join_path(REPLY_DIR, entry.name))
            elseif entry.name:match("^label_%x+%.txt$") then
                os.remove(storage.join_path(REPLY_DIR, entry.name))
            end
        end
    end
    return final
end

local function action_stop()
    local entry = app_entry()
    if not entry then
        os.remove(STOP_PATH)
        return {status = "not_installed"}
    end
    if not entry.running then
        os.remove(STOP_PATH)
        return {status = "not_running"}
    end
    local made, mkdir_err = storage.mkdir(DATA_DIR)
    if not made then
        return nil, {
            code = "storage_error",
            message = "cannot create " .. DATA_DIR,
            detail = mkdir_err and mkdir_err.message,
        }
    end
    local file = io.open(STOP_PATH, "wb")
    if not file then
        return nil, {code = "storage_error", message = "cannot write " .. STOP_PATH}
    end
    file:close()

    local timeout = tonumber(args.timeout_ms) or DEFAULT_STOP_TIMEOUT_MS
    local began = time.millis()
    while time.elapsed_ms(began) < timeout do
        local current = app_entry()
        if not current or not current.running then
            return {status = "stopped", waited_ms = time.elapsed_ms(began)}
        end
        time.sleep_ms(250)
    end
    return {
        status = "timeout",
        message = "the page is still running; close it on the device and retry",
    }
end

local function action_start()
    local entry = app_entry()
    if entry and entry.running then
        return {status = "running", app_id = APP_ID}
    end
    if not entry then
        return nil, {code = "not_found", message = "install the App before starting it"}
    end
    local scripts = {
        "main.lua",
        "reply_store.lua",
        "relay.lua",
        "question.lua",
        "notify.lua",
        "battery.lua",
        "tts.lua",
        "tts_worker.lua",
        "autostart.lua",
    }
    for _, name in ipairs(scripts) do
        local path = storage.join_path(APP_ROOT, "scripts", name)
        if not storage.exists(path) then
            return nil, {code = "not_found", message = "missing App script: " .. path}
        end
        local checked, check_err = runtime.check({path = path})
        if not checked then
            return nil, check_err
        end
    end
    local started, err = app.start(APP_ID, {replace = true})
    if not started then
        return nil, err
    end
    local began = time.millis()
    local running = false
    while time.elapsed_ms(began) < 3000 do
        local current = app_entry()
        if current and current.running then
            running = true
            break
        end
        time.sleep_ms(100)
    end
    return {
        status = running and "started" or "starting",
        app_id = APP_ID,
        running = running,
        job_id = started.job_id,
    }
end

local function action_show()
    local text = type(args.text) == "string" and args.text or nil
    if not text then
        return nil, {code = "invalid_argument", message = "args.text is required"}
    end
    text = text:gsub("^%s+", ""):gsub("%s+$", "")
    if text == "" then
        return nil, {code = "invalid_argument", message = "args.text is empty"}
    end
    local path, err = publish(text)
    if not path then
        return nil, err
    end
    return {status = "queued", path = path}
end

local function rule_state(rules, rule_id, anchor_id)
    local state = "missing"
    if type(rules) ~= "table" then
        return state
    end
    local rule_index, anchor_index
    for index, rule in ipairs(rules) do
        if rule.id == rule_id then rule_index = index end
        if rule.id == anchor_id then anchor_index = index end
    end
    if rule_index then
        if not anchor_id then
            state = "installed"
        elseif not anchor_index then
            state = "unanchored"
        elseif rule_index < anchor_index then
            state = "installed"
        else
            state = "misplaced"
        end
    end
    return state
end

local function action_status()
    local entry = app_entry()
    local names = reply_names()
    local latest = names[#names]
    local latest_size, latest_path, latest_question, latest_label
    if latest then
        latest_path = storage.join_path(REPLY_DIR, latest)
        local info = storage.stat(latest_path)
        latest_size = info and info.size or nil
        local stamp = latest:match("^reply_(%x+)%.txt$")
        if stamp then
            local question_path = storage.join_path(REPLY_DIR, "question_" .. stamp .. ".txt")
            latest_question = storage.exists(question_path) and question_path or nil
            local label_path = storage.join_path(REPLY_DIR, "label_" .. stamp .. ".txt")
            latest_label = storage.exists(label_path) and label_path or nil
        end
    end

    local rules = router.list()
    local relay_state = rule_state(rules, RULE_ID, ANCHOR_RULE_ID)
    local question_rule_state = rule_state(rules, QUESTION_RULE_ID, QUESTION_ANCHOR_RULE_ID)
    local startup_rule_state = rule_state(rules, STARTUP_RULE_ID)

    return {
        installed = entry ~= nil,
        running = entry and entry.running or false,
        run_mode = entry and entry.run_mode or nil,
        visible = entry and entry.visible or nil,
        rule = relay_state,
        question_rule = question_rule_state,
        startup_rule = startup_rule_state,
        replies = #names,
        latest = latest,
        latest_bytes = latest_size,
        latest_question = latest_question,
        latest_label = latest_label,
        stop_marker = storage.exists(STOP_PATH),
        relay_present = storage.exists(RELAY_PATH),
        question_script_present = storage.exists(QUESTION_PATH),
        autostart_script_present = storage.exists(AUTOSTART_PATH),
    }
end

local function build_rule()
    return {
        id = RULE_ID,
        description = "Show completed Agent replies on the device page.",
        enabled = true,
        consume_on_match = false,
        match = {event_type = "out_message", source = "agent", content_type = "text"},
        actions = {{
            type = "run_script",
            fail_open = true,
            input = {
                path = RELAY_PATH,
                args = {
                    text = "{{event.text}}",
                    source_channel = "{{event.source_channel}}",
                    chat_id = "{{event.chat_id}}",
                },
                timeout_ms = RULE_TIMEOUT_MS,
            },
        }},
    }
end

local function build_question_rule()
    return {
        id = QUESTION_RULE_ID,
        description = "Remember the latest user question for the device reply page.",
        enabled = true,
        consume_on_match = false,
        match = {event_type = "message", event_key = "text", content_type = "text"},
        actions = {{
            type = "run_script",
            fail_open = true,
            input = {
                path = QUESTION_PATH,
                args = {
                    text = "{{event.text}}",
                    source_channel = "{{event.source_channel}}",
                    chat_id = "{{event.chat_id}}",
                },
                timeout_ms = RULE_TIMEOUT_MS,
            },
        }},
    }
end

local function build_startup_rule()
    return {
        id = STARTUP_RULE_ID,
        description = "Open the reply page after the device boots.",
        enabled = true,
        consume_on_match = false,
        match = {source = "app", event_type = "startup", event_key = "boot_completed"},
        actions = {{
            type = "run_script",
            fail_open = true,
            input = {
                path = AUTOSTART_PATH,
                args = {},
                timeout_ms = RULE_TIMEOUT_MS,
            },
        }},
    }
end

local function ensure_rule(rule, anchor_rule_id)
    local rules = router.list()
    if type(rules) ~= "table" then
        return nil, {code = "unavailable", message = "cannot read router rules"}
    end
    local rule_index, anchor_index
    for index, existing in ipairs(rules) do
        if existing.id == rule.id then rule_index = index end
        if existing.id == anchor_rule_id then anchor_index = index end
    end

    local saved, err
    local moved = false
    if rule_index and (not anchor_index or rule_index < anchor_index) then
        saved, err = router.update(rule)
    elseif rule_index then
        -- The default rule consumes the event, so this rule must sit before it.
        -- Remove and reinsert instead of updating in place.
        local removed, remove_err = router.remove(rule.id)
        if not removed then
            return nil, remove_err
        end
        saved, err = router.insert_before(rule, anchor_rule_id)
        if not saved then
            local restored = router.add(rule)
            return nil, {
                code = "not_found",
                message = restored and
                    ("cannot place the rule before " .. anchor_rule_id .. "; it was appended instead") or
                    ("cannot place the rule before " .. anchor_rule_id .. " and restore it"),
                detail = err and err.message,
            }
        end
        moved = true
    elseif anchor_index then
        saved, err = router.insert_before(rule, anchor_rule_id)
    else
        saved, err = router.add(rule)
    end
    if not saved then
        return nil, err
    end
    return {
        status = saved.status,
        rule_id = rule.id,
        before = anchor_index and anchor_rule_id or nil,
        moved = moved,
    }
end

local function action_install_rule()
    for _, path in ipairs({RELAY_PATH, QUESTION_PATH, AUTOSTART_PATH}) do
        if not storage.exists(path) then
            return nil, {code = "not_found", message = "install the App before its rule: " .. path}
        end
        local checked, check_err = runtime.check({path = path})
        if not checked then
            return nil, check_err
        end
    end

    local relay_result, relay_err = ensure_rule(build_rule(), ANCHOR_RULE_ID)
    if not relay_result then
        return nil, relay_err
    end
    local question_result, question_err = ensure_rule(build_question_rule(), QUESTION_ANCHOR_RULE_ID)
    if not question_result then
        return nil, question_err
    end
    local startup_result, startup_err = ensure_rule(build_startup_rule())
    if not startup_result then
        return nil, startup_err
    end
    return {
        status = "installed",
        rule_id = RULE_ID,
        relay = relay_result,
        question_rule = question_result,
        startup_rule = startup_result,
    }
end

local function action_remove_rule()
    local rules = router.list()
    local removed = {}
    if type(rules) == "table" then
        local present = {}
        for _, rule in ipairs(rules) do
            present[rule.id] = true
        end
        for _, id in ipairs({RULE_ID, QUESTION_RULE_ID, STARTUP_RULE_ID}) do
            if present[id] then
                local ok, err = router.remove(id)
                if not ok then
                    return nil, err
                end
                removed[#removed + 1] = id
            end
        end
    end
    return {status = #removed > 0 and "removed" or "absent", removed = removed}
end

local function action_remove_data()
    local removed, err = storage.remove_tree(DATA_DIR)
    if not removed then
        return nil, err
    end
    return {status = "removed"}
end

local actions = {
    stop = action_stop,
    start = action_start,
    show = action_show,
    status = action_status,
    install_rule = action_install_rule,
    remove_rule = action_remove_rule,
    remove_data = action_remove_data,
}

local action = type(args) == "table" and args.action or nil
local handler = actions[action]
if not handler then
    return nil, {code = "invalid_argument", message = "unknown action: " .. tostring(action)}
end
return handler()
