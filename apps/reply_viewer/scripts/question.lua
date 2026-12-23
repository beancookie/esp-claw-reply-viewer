-- Router action for incoming user text messages.
--
-- The rule `reply_viewer_question` runs before `im_any_message_agent` and
-- stores the trimmed question per IM channel and chat. The reply relay reads
-- this pending question when the matching Agent reply completes, so the page
-- can show what the user asked. The original event is not consumed.

local store = require("reply_store")

local XML_ENTITIES = {amp = "&", lt = "<", gt = ">", quot = "\"", apos = "'"}

local function decode_entities(value)
    return (value:gsub("&(%a+);", function(name)
        return XML_ENTITIES[name] or ("&" .. name .. ";")
    end))
end

-- IM session messages are wrapped as
-- `<message channel="..." chat_id="...">\n...\n</message>` for the Agent.
-- Store only the user's actual message text for the page header.
local function question_body(value)
    local body = value:match('^<message%s+[^>]*>\r?\n(.-)\r?\n</message>$')
    if body then
        value = body
    end
    return decode_entities(value)
end

local text = type(args) == "table" and args.text or nil
if type(text) ~= "string" then
    return {status = "ignored", reason = "missing_text"}
end
text = question_body(text):match("^%s*(.-)%s*$")
if text == "" then
    return {status = "ignored", reason = "empty_text"}
end

local channel = type(args) == "table" and args.source_channel or nil
local chat_id = type(args) == "table" and args.chat_id or nil
local path, err = store.save_pending_question(channel, chat_id, text)
if not path then
    return nil, err
end
return {status = "stored", path = path}
