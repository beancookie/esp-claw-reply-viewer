-- Router action for completed Agent replies.
--
-- The rule `reply_viewer_relay` runs this script for every `out_message` event
-- with `source = agent` and `content_type = text`. It pairs the reply with the
-- pending question from the same IM channel and chat, stores both for the page
-- through the shared notifier, and opens the page when no other foreground App
-- is using the screen. Every step is quick, so the IM text reply that follows
-- is not delayed.

local store = require("reply_store")
local notify = require("notify")

local text = type(args) == "table" and args.text or nil
if type(text) ~= "string" then
    return {status = "ignored", reason = "missing_text"}
end

local channel = type(args) == "table" and args.source_channel or nil
local chat_id = type(args) == "table" and args.chat_id or nil
local question = store.read_pending_question(channel, chat_id)
return notify.push(text, question)
