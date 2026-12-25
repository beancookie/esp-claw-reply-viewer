-- Device-side CRM MCP caller for the crm_mcp DATA Skill.
--
-- The current ESP-Claw firmware used by this project exposes the generic
-- `http` module but not `mcp_client`. This script speaks the small subset of
-- MCP Streamable HTTP needed for `initialize`, `notifications/initialized`,
-- `tools/call` and session cleanup over HTTPS.
--
-- Usage (from the Agent via lua_exec):
--   args = { tool = "list_contracts", arguments = { page = 1, per_page = 5 } }
--
-- Credentials live only in <DATA>/crm_ext_mcp/credentials.json on the device.
-- The script logs in on every call, never returns the login result, injects the
-- authorization token into the requested read-only tool call, and redacts
-- secrets from any error message or response.

local http = require("http")
local json = require("json")
local storage = require("storage")

local MCP_URL = "https://saas-gateway.zhgcloud.com/crm-ext-mcp/mcp"
local MCP_PROTOCOL = "2025-06-18"
local REQUEST_TIMEOUT_MS = 25000
local IO_TIMEOUT_MS = 10000
local MAX_HTTP_BYTES = 96 * 1024
local MAX_RESULT_BYTES = 48 * 1024
local MAX_CREDENTIAL_BYTES = 4096
local CREDENTIALS_PATH = storage.join_path(storage.get_root_dir(), "crm_ext_mcp", "credentials.json")

local ALLOWED_TOOLS = { ["get_workbench_receive_money"] = true, ["get_workbench_unreceive_money"] = true, ["get_workbench_delivery_money"] = true, ["get_workbench_contract_number"] = true,
    ["get_workbench_latest_monthly_report"] = true, ["list_approval_center"] = true, ["get_approval_center_statistic"] = true, ["get_new_tenant_monthly_stat"] = true,
    ["get_new_machine_monthly_stat"] = true, ["list_tenants"] = true, ["get_tenant_detail"] = true, ["list_tenant_users"] = true,
    ["list_tenant_roles"] = true, ["list_tenant_options"] = true, ["list_tenant_access_records"] = true, ["list_authorize_applications"] = true,
    ["list_refuel_records"] = true, ["list_fuel_alarms"] = true, ["list_hardware_tool_logs"] = true, ["list_machines"] = true,
    ["get_machine_detail"] = true, ["list_machine_info"] = true, ["list_ships"] = true, ["get_ship_detail"] = true,
    ["list_machine_categories"] = true, ["list_machine_brands"] = true, ["list_machine_models"] = true, ["list_devices"] = true,
    ["get_device_detail"] = true, ["list_device_bind_records"] = true, ["list_pending_store_devices"] = true, ["list_sensors"] = true,
    ["list_pending_store_sensors"] = true, ["list_inbound_orders"] = true, ["list_device_inbound_records"] = true, ["list_sensor_inbound_records"] = true,
    ["list_warehouses"] = true, ["list_accessories"] = true, ["list_complete_machine_boms"] = true, ["get_finished_products_report"] = true,
    ["list_clients"] = true, ["list_certified_clients"] = true, ["list_clue_pool"] = true, ["list_pending_assign_clue_pool"] = true,
    ["list_contracts"] = true, ["get_contract_detail"] = true, ["get_contract_money_info"] = true, ["list_contract_distribution"] = true,
    ["list_delivery_distribution"] = true, ["list_receive_distribution"] = true, ["list_delivery_details"] = true, ["list_invoice_details"] = true,
    ["list_bad_debts"] = true, ["list_issue_work_orders"] = true, ["list_delivery_work_orders"] = true, ["list_invoice_work_orders"] = true,
    ["list_parts_purchase_work_orders"] = true, ["list_material_work_orders"] = true, ["list_visit_signs"] = true, ["list_work_logs"] = true,
    ["list_wechat_h5_users"] = true, ["list_wechat_h5_share_records"] = true, ["get_clue_area_statistics"] = true, ["get_business_performance_weekly"] = true,
    ["get_visit_sign_statistics"] = true, ["list_device_service_fees"] = true, ["list_device_renew_logs"] = true, ["get_customer_success_client_stat"] = true,
    ["get_customer_success_tenant_stat"] = true, ["list_time_sharing_policies"] = true, ["list_device_abnormals"] = true, ["list_sensor_abnormals"] = true,
    ["list_custom_sql_reports"] = true, ["execute_custom_sql_report"] = true, ["current_admin"] = true, ["list_admins"] = true,
    ["list_roles"] = true, ["list_roles_with_permissions"] = true, ["list_permission_tree"] = true, ["list_payment_schemes"] = true,
    ["list_tenant_schemes"] = true, ["list_brand_sub_systems"] = true, ["list_api_route_groups"] = true, ["list_api_routes"] = true,
    ["list_algorithm_versions"] = true, ["list_algorithm_time_zones"] = true, ["list_scenes"] = true, ["list_common_questions"] = true,
    ["list_crm_custom_reports"] = true, ["list_my_crm_custom_reports"] = true, ["crm_readonly_get"] = true, }

-- Local convenience tools implemented by this script (not CRM MCP tools).
local LOCAL_TOOLS = {
    ["list_my_issue_work_orders"] = true,
}

local function error_table(code, message, extra)
    local value = { code = code, message = message }
    if type(extra) == "table" then
        for key, item in pairs(extra) do
            if value[key] == nil then value[key] = item end
        end
    end
    return value
end

local function replace_plain(text, needle, replacement)
    if type(needle) ~= "string" or needle == "" then return text end
    local pieces, start = {}, 1
    while true do
        local first, last = text:find(needle, start, true)
        if not first then break end
        pieces[#pieces + 1] = text:sub(start, first - 1)
        pieces[#pieces + 1] = replacement
        start = last + 1
    end
    pieces[#pieces + 1] = text:sub(start)
    return table.concat(pieces)
end

local function redact_text(text, secrets)
    if type(text) ~= "string" then return text end
    for _, secret in ipairs(secrets or {}) do
        text = replace_plain(text, secret, "[redacted]")
    end
    text = text:gsub("[Bb][Ee][Aa][Rr][Ee][Rr]%s+[%w%._~%+/%-%=]+", "Bearer [redacted]")
    return text
end

local function utf8_prefix(text, limit)
    local index, bytes = 1, 0
    while index <= #text do
        local lead = text:byte(index)
        local size = 1
        if lead >= 0xF0 then size = 4
        elseif lead >= 0xE0 then size = 3
        elseif lead >= 0xC0 then size = 2 end
        if bytes + size > limit then break end
        bytes = bytes + size
        index = index + size
    end
    return text:sub(1, index - 1)
end

local function is_sensitive_key(key)
    if type(key) ~= "string" then return false end
    local lower = key:lower()
    if lower == "authorization" or lower == "proxy-authorization" or
        lower == "password" or lower == "passwd" or lower == "secret" or
        lower == "token" or lower == "access_token" or lower == "refresh_token" or
        lower == "id_token" or lower == "api_key" or lower == "apikey" then
        return true
    end
    return lower:find("password", 1, true) ~= nil or
        lower:find("secret", 1, true) ~= nil or
        lower:find("authorization", 1, true) ~= nil or
        lower:find("token", 1, true) ~= nil or
        lower:find("api_key", 1, true) ~= nil
end

local function sanitize(value, secrets, depth)
    depth = depth or 0
    if depth > 32 then return "[depth]" end
    local kind = type(value)
    if kind == "string" then
        return redact_text(value, secrets)
    elseif kind ~= "table" then
        return value
    end
    local cleaned = {}
    for key, item in pairs(value) do
        local clean_key = key
        if type(key) == "string" then clean_key = redact_text(key, secrets) end
        if is_sensitive_key(key) then
            cleaned[clean_key] = "[redacted]"
        else
            cleaned[clean_key] = sanitize(item, secrets, depth + 1)
        end
    end
    return cleaned
end

local function read_credentials(secrets)
    local info = storage.stat(CREDENTIALS_PATH)
    if not info or info.type ~= "file" then
        return nil, error_table("credentials_missing",
            "CRM credentials are not configured on the device; upload them with deploy/crm_skill_deploy.py --credentials <json-file>")
    end
    if info.size and info.size > MAX_CREDENTIAL_BYTES then
        return nil, error_table("invalid_credentials", "CRM credentials file is too large")
    end
    local file, open_error = io.open(CREDENTIALS_PATH, "rb")
    if not file then
        return nil, error_table("credentials_unreadable", "Cannot read the device CRM credentials file")
    end
    local raw = file:read(MAX_CREDENTIAL_BYTES + 1)
    file:close()
    if not raw or #raw > MAX_CREDENTIAL_BYTES then
        return nil, error_table("invalid_credentials", "CRM credentials file is too large")
    end
    local parsed, decoded = pcall(json.decode, raw)
    if not parsed or type(decoded) ~= "table" then
        return nil, error_table("invalid_credentials", "CRM credentials file must be a valid JSON object")
    end
    if type(decoded.phone) ~= "string" or decoded.phone == "" or
        type(decoded.password) ~= "string" or decoded.password == "" then
        return nil, error_table("invalid_credentials", "CRM credentials must include non-empty string phone and password")
    end
    local code = ""
    if decoded.code ~= nil then
        if type(decoded.code) ~= "string" then
            return nil, error_table("invalid_credentials", "CRM credentials code must be a string")
        end
        code = decoded.code
    end
    secrets[#secrets + 1] = decoded.password
    return { phone = decoded.phone, password = decoded.password, code = code }
end

local function header_value(response, name)
    local target = name:lower()
    for _, item in ipairs(response.headers or {}) do
        if type(item) == "table" and type(item.name) == "string" and
            item.name:lower() == target then
            return tostring(item.value or "")
        end
    end
    return nil
end

local function http_error(err, secrets)
    local code = type(err) == "table" and tostring(err.code or "http_error") or "http_error"
    local message = type(err) == "table" and tostring(err.message or "") or tostring(err or "")
    message = redact_text(message, secrets)
    if code == "response_too_large" then
        message = "CRM MCP response exceeded the device response limit; retry with a smaller per_page or narrower query"
    elseif message == "" then
        message = "MCP HTTP request failed"
    end
    return error_table(code, message)
end

local function mcp_post(payload, session_id, secrets)
    local headers = {
        ["Content-Type"] = "application/json",
        ["Accept"] = "application/json, text/event-stream",
    }
    if session_id and session_id ~= "" then
        headers["Mcp-Session-Id"] = session_id
        headers["MCP-Protocol-Version"] = MCP_PROTOCOL
    end
    local response, err = http.request({
        url = MCP_URL,
        method = "POST",
        headers = headers,
        body = json.encode(payload),
        timeout_ms = REQUEST_TIMEOUT_MS,
        io_timeout_ms = IO_TIMEOUT_MS,
        max_bytes = MAX_HTTP_BYTES,
    })
    if not response then return nil, nil, http_error(err, secrets) end
    local next_session = header_value(response, "mcp-session-id") or session_id
    local status = tonumber(response.status) or 0
    if status < 200 or status >= 300 then
        return nil, next_session, error_table("mcp_http_error", "MCP server returned HTTP " .. tostring(status), { status = status })
    end
    return {
        status = status,
        body = tostring(response.body or ""),
        content_type = header_value(response, "content-type") or "",
    }, next_session
end

local function decode_rpc_message(message, expected_id, secrets)
    if type(message) ~= "table" then
        return nil, error_table("invalid_response", "MCP response is not a JSON object")
    end
    if message.error ~= nil then
        local message_text = "MCP server returned a JSON-RPC error"
        local rpc_code = nil
        if type(message.error) == "table" then
            if type(message.error.message) == "string" and message.error.message ~= "" then
                message_text = redact_text(message.error.message, secrets)
            end
            if type(message.error.code) == "number" or type(message.error.code) == "string" then
                rpc_code = message.error.code
            end
        end
        return nil, error_table("mcp_rpc_error", message_text, { rpc_code = rpc_code })
    end
    if message.id ~= nil and expected_id ~= nil and message.id ~= expected_id then
        return nil, error_table("invalid_response", "MCP response id did not match the request")
    end
    return message
end

local function parse_sse_rpc(body, expected_id, secrets)
    local normalized = body:gsub("\r\n", "\n"):gsub("\r", "\n")
    local data_lines = {}
    local function flush()
        if #data_lines == 0 then return nil end
        local payload = table.concat(data_lines, "\n")
        data_lines = {}
        local ok, message = pcall(json.decode, payload)
        if not ok or type(message) ~= "table" then return nil end
        if message.id == expected_id then return message end
        return nil
    end
    for line in (normalized .. "\n"):gmatch("(.-)\n") do
        if line == "" then
            local message = flush()
            if message then return decode_rpc_message(message, expected_id, secrets) end
        elseif line:sub(1, 5) == "data:" then
            local value = line:sub(6)
            if value:sub(1, 1) == " " then value = value:sub(2) end
            data_lines[#data_lines + 1] = value
        end
    end
    local message = flush()
    if message then return decode_rpc_message(message, expected_id, secrets) end
    return nil, error_table("invalid_response", "MCP SSE response did not contain a matching JSON-RPC response")
end

local function parse_rpc_response(response, expected_id, secrets)
    local body = response.body or ""
    if body == "" then
        return nil, error_table("invalid_response", "MCP response body is empty")
    end
    local content_type = (response.content_type or ""):lower()
    if content_type:find("text/event-stream", 1, true) or
        body:sub(1, 6) == "event:" or body:find("data:", 1, true) == 1 then
        return parse_sse_rpc(body, expected_id, secrets)
    end
    local ok, message = pcall(json.decode, body)
    if not ok then
        return nil, error_table("invalid_response", "MCP response is not valid JSON")
    end
    return decode_rpc_message(message, expected_id, secrets)
end

local function open_session(secrets)
    local initialize = {
        jsonrpc = "2.0",
        id = 1,
        method = "initialize",
        params = {
            protocolVersion = MCP_PROTOCOL,
            capabilities = json.object({}),
            clientInfo = { name = "esp-claw-crm-skill", version = "1.0" },
        },
    }
    local response, session_id, err = mcp_post(initialize, nil, secrets)
    if not response then return nil, nil, err end
    local message, parse_err = parse_rpc_response(response, 1, secrets)
    if not message then return nil, session_id, parse_err end
    if type(message.result) ~= "table" then
        return nil, session_id, error_table("invalid_response", "MCP initialize returned no result")
    end
    local notification = { jsonrpc = "2.0", method = "notifications/initialized" }
    local notify_response, notify_session, notify_err = mcp_post(notification, session_id, secrets)
    if not notify_response then return nil, session_id, notify_err end
    return notify_session or session_id, message.result
end

local function close_session(session_id)
    if not session_id or session_id == "" then return end
    pcall(http.request, {
        url = MCP_URL,
        method = "DELETE",
        headers = {
            ["Mcp-Session-Id"] = session_id,
            ["MCP-Protocol-Version"] = MCP_PROTOCOL,
        },
        timeout_ms = 2000,
        io_timeout_ms = 1000,
        max_bytes = 1024,
    })
end

local function mcp_call_tool(session_id, request_id, tool_name, arguments, secrets)
    local payload = {
        jsonrpc = "2.0",
        id = request_id,
        method = "tools/call",
        params = { name = tool_name, arguments = arguments },
    }
    local response, next_session, err = mcp_post(payload, session_id, secrets)
    if not response then return nil, next_session, err end
    local message, parse_err = parse_rpc_response(response, request_id, secrets)
    if not message then return nil, next_session, parse_err end
    if type(message.result) ~= "table" then
        return nil, next_session, error_table("invalid_response", "MCP tools/call returned no result")
    end
    return message.result, next_session
end

local function call_result_payload(result)
    if type(result.structuredContent) == "table" then
        return result.structuredContent
    end
    local texts = {}
    if type(result.content) == "table" then
        for _, item in ipairs(result.content) do
            if type(item) == "table" and item.type == "text" and type(item.text) == "string" then
                texts[#texts + 1] = item.text
            end
        end
    end
    if #texts == 0 then
        return nil, error_table("invalid_response", "MCP tool result had no content")
    end
    local joined = table.concat(texts, "\n")
    local ok, decoded = pcall(json.decode, joined)
    if ok then return decoded end
    return joined
end

local function remote_error_text(result, secrets)
    local ok, payload = pcall(call_result_payload, result)
    if ok and type(payload) == "string" then
        local text = redact_text(payload, secrets)
        return utf8_prefix(text, 400)
    end
    if ok and type(payload) == "table" then
        for _, key in ipairs({ "message", "error", "detail", "msg" }) do
            if type(payload[key]) == "string" then
                return utf8_prefix(redact_text(payload[key], secrets), 400)
            end
        end
        local encoded_ok, encoded = pcall(json.encode, sanitize(payload, secrets, 0))
        if encoded_ok then return utf8_prefix(encoded, 400) end
    end
    return "CRM tool returned an error"
end

local function fetch_current_admin(session_id, request_id, authorization, secrets)
    local result, next_session, err = mcp_call_tool(
        session_id, request_id, "current_admin", { authorization = authorization }, secrets)
    if next_session then session_id = next_session end
    if not result then return nil, session_id, err end
    if result.isError == true then
        return nil, session_id, error_table("remote_error", remote_error_text(result, secrets))
    end
    local payload, payload_error = call_result_payload(result)
    if payload == nil then return nil, session_id, payload_error end
    local inner = type(payload) == "table" and payload.data or nil
    local admin = type(inner) == "table" and inner.XCmdrResult or nil
    if type(admin) ~= "table" and type(payload) == "table" then
        admin = payload.XCmdrResult
    end
    local id = type(admin) == "table" and admin.id or nil
    local numeric_id = type(id) == "number"
    if type(id) == "string" and id:match("^%d+$") then
        numeric_id = true
        id = tonumber(id)
    end
    if not numeric_id or id <= 0 then
        return nil, session_id, error_table("current_admin_failed", "Could not determine the current CRM admin id")
    end
    return {
        id = id,
        nick_name = type(admin) == "table" and type(admin.nick_name) == "string" and admin.nick_name or nil,
    }, session_id
end

local function run()
    if type(args) ~= "table" then
        return nil, error_table("invalid_argument", "args must be a JSON object")
    end
    local tool = args.tool
    if type(tool) ~= "string" or tool == "" then
        return nil, error_table("invalid_argument", "args.tool must be a non-empty string")
    end
    if tool == "login" then
        return nil, error_table("read_only_workflow", "login is handled automatically by this script and cannot be called directly")
    end
    if not ALLOWED_TOOLS[tool] and not LOCAL_TOOLS[tool] then
        return nil, error_table("invalid_tool", "Unknown read-only CRM tool: " .. tool)
    end
    local arguments = args.arguments
    if arguments == nil then arguments = {} end
    if type(arguments) ~= "table" then
        return nil, error_table("invalid_argument", "args.arguments must be a JSON object")
    end

    local secrets = {}
    local credentials, credentials_error = read_credentials(secrets)
    if not credentials then return nil, credentials_error end

    local session_id, _, session_error = open_session(secrets)
    if not session_id then return nil, session_error end
    local function abort(err)
        close_session(session_id)
        return nil, err
    end

    local login_arguments = {
        phone = credentials.phone,
        password = credentials.password,
        code = credentials.code,
    }
    local login_result, next_session, login_error = mcp_call_tool(session_id, 2, "login", login_arguments, secrets)
    if next_session then session_id = next_session end
    if not login_result then return abort(login_error) end
    local login_payload, payload_error = call_result_payload(login_result)
    if not login_payload then return abort(payload_error) end
    local authorization = type(login_payload) == "table" and login_payload.authorization or nil
    if type(authorization) == "string" and authorization ~= "" then
        secrets[#secrets + 1] = authorization
    end
    if login_result.isError == true or type(login_payload) ~= "table" or
        login_payload.logged_in ~= true or type(authorization) ~= "string" or authorization == "" then
        local message = "CRM login failed"
        if login_result.isError == true then
            message = remote_error_text(login_result, secrets)
        end
        return abort(error_table("login_failed", message))
    end

    local call_arguments = {}
    for key, value in pairs(arguments) do call_arguments[key] = value end
    call_arguments.authorization = authorization

    local request_id = 3
    local call_tool = tool
    local output_extra = nil
    local need_admin = false
    local normalize_mode = nil
    local pending_handler = nil

    if tool == "list_my_issue_work_orders" then
        call_tool = "list_issue_work_orders"
        local params = {}
        if arguments.params ~= nil then
            if type(arguments.params) ~= "table" then
                return abort(error_table("invalid_argument", "args.arguments.params must be a JSON object"))
            end
            for key, value in pairs(arguments.params) do params[key] = value end
        end
        call_arguments.params = params
        need_admin = true
        normalize_mode = "my"
    elseif tool == "list_issue_work_orders" and type(call_arguments.params) == "table" then
        local handler = call_arguments.params.handler_name
        if handler ~= nil then
            if type(handler) == "number" then
                if handler <= 0 or handler ~= math.floor(handler) then
                    return abort(error_table("invalid_argument",
                        "args.arguments.params.handler_name must be a positive CRM admin numeric id"))
                end
            elseif type(handler) == "string" then
                local trimmed = handler:match("^%s*(.-)%s*$") or ""
                if trimmed:match("^%d+$") then
                    local numeric = tonumber(trimmed)
                    if not numeric or numeric <= 0 or numeric ~= math.floor(numeric) then
                        return abort(error_table("invalid_argument",
                            "args.arguments.params.handler_name must be a positive CRM admin numeric id"))
                    end
                    call_arguments.params.handler_name = numeric
                elseif trimmed:lower() == "me" or trimmed:lower() == "self" or
                    trimmed == "我" or trimmed == "自己" then
                    need_admin = true
                    normalize_mode = "handler"
                elseif trimmed ~= "" then
                    need_admin = true
                    normalize_mode = "handler_match"
                    pending_handler = trimmed
                else
                    call_arguments.params.handler_name = nil
                end
            else
                return abort(error_table("invalid_argument",
                    "args.arguments.params.handler_name must be a CRM admin numeric id"))
            end
        end
    end

    if need_admin then
        local identity, next_session, admin_error = fetch_current_admin(
            session_id, request_id, authorization, secrets)
        if next_session then session_id = next_session end
        if not identity then return abort(admin_error) end
        request_id = request_id + 1
        if normalize_mode == "my" then
            call_arguments.params.handler_name = identity.id
            call_arguments.params.state = "handling"
            output_extra = { admin_id = identity.id }
        elseif normalize_mode == "handler" then
            call_arguments.params.handler_name = identity.id
        elseif normalize_mode == "handler_match" then
            if identity.nick_name == pending_handler then
                call_arguments.params.handler_name = identity.id
            else
                return abort(error_table("invalid_argument",
                    "args.arguments.params.handler_name must be the CRM admin numeric id, not a display name; use current_admin or list_my_issue_work_orders for the current admin"))
            end
        end
    end

    local result, call_session, call_error = mcp_call_tool(session_id, request_id, call_tool, call_arguments, secrets)
    if call_session then session_id = call_session end
    if not result then return abort(call_error) end
    if result.isError == true then
        return abort(error_table("remote_error", remote_error_text(result, secrets)))
    end
    local payload, result_error = call_result_payload(result)
    if payload == nil then return abort(result_error) end

    local output = {
        ok = true,
        tool = tool,
        data = sanitize(payload, secrets, 0),
    }
    if output_extra then
        for key, value in pairs(output_extra) do output[key] = value end
    end
    local encoded_ok, encoded = pcall(json.encode, output)
    if not encoded_ok then
        return abort(error_table("invalid_response", "CRM response could not be encoded as JSON"))
    end
    if #encoded > MAX_RESULT_BYTES then
        return abort(error_table("result_too_large",
            string.format("CRM result is %d bytes, above the %d-byte device limit; retry with a smaller per_page or a narrower query",
                #encoded, MAX_RESULT_BYTES),
            { encoded_bytes = #encoded, max_bytes = MAX_RESULT_BYTES }))
    end
    close_session(session_id)
    return output
end

local called, result, err = pcall(run)
if not called then
    return nil, error_table("internal_error", "CRM workflow failed while processing the request")
end
return result, err
