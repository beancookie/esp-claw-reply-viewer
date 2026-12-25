-- Device-side helper for deploy/crm_skill_deploy.py.
-- Actions: publish, status.
-- Never reads or returns the contents of crm_ext_mcp/credentials.json.

local runtime = require("runtime")
local skill = require("skill")
local storage = require("storage")

local SKILL_ID = "crm_mcp"
local DATA_ROOT = storage.get_root_dir()
local SKILL_DIR = storage.join_path(DATA_ROOT, "skills", SKILL_ID)
local SKILL_DOC = storage.join_path(SKILL_DIR, "SKILL.md")
local SCRIPT_PATH = storage.join_path(SKILL_DIR, "scripts", "crm_call.lua")
local CREDENTIALS_PATH = storage.join_path(DATA_ROOT, "crm_ext_mcp", "credentials.json")

local function has_module(name)
    local ok, modules = pcall(runtime.modules)
    if not ok or type(modules) ~= "table" then return false end
    for _, item in ipairs(modules) do
        if type(item) == "table" and item.name == name then return true end
    end
    return false
end

local function credentials_info()
    local info = storage.stat(CREDENTIALS_PATH)
    if type(info) ~= "table" or info.type ~= "file" then return nil end
    return info
end

local function action_status()
    local credentials = credentials_info()
    local script_valid, script_error = nil, nil
    if storage.exists(SCRIPT_PATH) then
        script_valid, script_error = runtime.check({ path = SCRIPT_PATH })
    end
    return {
        status = "ok",
        skill_id = SKILL_ID,
        skill_doc_present = storage.exists(SKILL_DOC),
        script_present = storage.exists(SCRIPT_PATH),
        script_valid = script_valid ~= nil,
        script_error = script_error and script_error.message or nil,
        credentials_present = credentials ~= nil,
        credentials_bytes = credentials and credentials.size or nil,
        http_module = has_module("http"),
        json_module = has_module("json"),
        storage_module = has_module("storage"),
    }
end

local function action_publish()
    if not has_module("http") or not has_module("json") or not has_module("storage") then
        return nil, {
            code = "unsupported_firmware",
            message = "this firmware does not expose the http, json and storage Lua modules required by crm_mcp",
        }
    end
    for _, path in ipairs({ SKILL_DOC, SCRIPT_PATH }) do
        if not storage.exists(path) then
            return nil, { code = "not_found", message = "missing skill file: " .. path }
        end
    end
    local valid, check_error = runtime.check({ path = SCRIPT_PATH })
    if not valid then return nil, check_error end

    local published, publish_error = skill.publish(SKILL_ID)
    if not published then return nil, publish_error end
    return {
        status = "published",
        skill_id = published.skill_id or SKILL_ID,
        credentials_present = credentials_info() ~= nil,
        http_module = true,
    }
end

local actions = {
    publish = action_publish,
    status = action_status,
}

local action = type(args) == "table" and args.action or nil
local handler = actions[action]
if not handler then
    return nil, { code = "invalid_argument", message = "unknown action: " .. tostring(action) }
end
return handler()
