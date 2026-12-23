-- File transport between the router relay and the visible reply page.
--
-- Each Agent reply becomes one file under `<DATA>/reply_viewer/replies/`. The
-- relay writes a `.part` file and renames it when complete, so the page never
-- reads a half-written reply. Names use the uptime millisecond stamp as
-- zero-padded hex, so lexical order follows arrival order and a negative
-- 32-bit stamp still forms a valid, sortable name.

local storage = require("storage")
local time = require("time")

local M = {}

M.APP_ID = "reply_viewer"
M.DATA_DIR = "reply_viewer"
M.REPLY_DIR = "replies"
M.PENDING_DIR = "pending"
M.STOP_MARKER = "stop"

-- One reply is displayed up to this many bytes on a UTF-8 boundary.
M.TEXT_MAX_BYTES = 24576
M.QUESTION_MAX_BYTES = 8192
M.LABEL_MAX_BYTES = 512
M.REPLY_PATTERN = "^reply_%x+%.txt$"
M.QUESTION_PATTERN = "^question_%x+%.txt$"
M.LABEL_PATTERN = "^label_%x+%.txt$"
M.PART_SUFFIX = ".part"
M.MAX_NAME_ATTEMPTS = 1000

function M.root_dir()
    return storage.join_path(storage.get_root_dir(), M.DATA_DIR)
end

function M.reply_dir()
    return storage.join_path(M.root_dir(), M.REPLY_DIR)
end

function M.reply_path(name)
    return storage.join_path(M.reply_dir(), name)
end

function M.pending_dir()
    return storage.join_path(M.root_dir(), M.PENDING_DIR)
end

function M.question_name(reply_name)
    local stamp = type(reply_name) == "string" and reply_name:match("^reply_(%x+)%.txt$") or nil
    if not stamp then
        return nil
    end
    return "question_" .. stamp .. ".txt"
end

function M.question_path(reply_name)
    local name = M.question_name(reply_name)
    if not name then
        return nil
    end
    return storage.join_path(M.reply_dir(), name)
end

function M.label_name(reply_name)
    local stamp = type(reply_name) == "string" and reply_name:match("^reply_(%x+)%.txt$") or nil
    if not stamp then
        return nil
    end
    return "label_" .. stamp .. ".txt"
end

function M.label_path(reply_name)
    local name = M.label_name(reply_name)
    if not name then
        return nil
    end
    return storage.join_path(M.reply_dir(), name)
end

-- Pending questions are keyed by IM channel and chat so a reply from one chat
-- is paired with the question asked in that same chat.
function M.pending_path(channel, chat_id)
    if type(channel) ~= "string" or channel == "" or type(chat_id) ~= "string" or chat_id == "" then
        return nil
    end
    local key = channel .. "\0" .. chat_id
    local hash = 0
    for index = 1, #key do
        hash = (hash * 131 + key:byte(index)) % 2147483647
    end
    return storage.join_path(M.pending_dir(), string.format("pending_%08x.txt", hash))
end

function M.stop_path()
    return storage.join_path(M.root_dir(), M.STOP_MARKER)
end

function M.ensure_dirs()
    local made, err = storage.mkdir(M.reply_dir())
    if not made then
        return nil, {
            code = "storage_error",
            message = "cannot create " .. M.reply_dir(),
            detail = err and err.message,
        }
    end
    return true
end

-- Return the longest prefix of `text` whose UTF-8 encoding fits in `limit`
-- bytes, so a clip never splits a codepoint.
function M.utf8_prefix(text, limit)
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

-- Reply file names, oldest first.
function M.names()
    local items = storage.listdir(M.reply_dir())
    if not items then
        return {}
    end
    local names = {}
    for _, entry in ipairs(items) do
        if entry.type == "file" and entry.name:match(M.REPLY_PATTERN) then
            names[#names + 1] = entry.name
        end
    end
    table.sort(names)
    return names
end

-- Newest committed reply name, or nil when nothing was received yet.
function M.latest_name()
    local names = M.names()
    return names[#names]
end

-- Keep only `keep_name` among committed replies, question sidecars and source
-- labels. Best effort: a failure never affects the reply that was just stored,
-- and an in-flight `.part` file is left for its writer to finish.
function M.prune(keep_name)
    local keep_question = M.question_name(keep_name)
    local keep_label = M.label_name(keep_name)
    local items = storage.listdir(M.reply_dir())
    if not items then
        return
    end
    for _, entry in ipairs(items) do
        if entry.type == "file" then
            if entry.name ~= keep_name and entry.name:match(M.REPLY_PATTERN) then
                os.remove(M.reply_path(entry.name))
            elseif entry.name ~= keep_question and entry.name:match(M.QUESTION_PATTERN) then
                os.remove(M.reply_path(entry.name))
            elseif entry.name ~= keep_label and entry.name:match(M.LABEL_PATTERN) then
                os.remove(M.reply_path(entry.name))
            end
        end
    end
end

function M.save_pending_question(channel, chat_id, text)
    if type(text) ~= "string" then
        return nil, {code = "invalid_argument", message = "question text is required"}
    end
    text = text:match("^%s*(.-)%s*$")
    if text == "" then
        return nil, {code = "invalid_argument", message = "question text is empty"}
    end
    local path = M.pending_path(channel, chat_id)
    if not path then
        return nil, {code = "invalid_argument", message = "channel and chat_id are required"}
    end
    local made, err = storage.mkdir(M.pending_dir())
    if not made then
        return nil, {
            code = "storage_error",
            message = "cannot create " .. M.pending_dir(),
            detail = err and err.message,
        }
    end
    if #text > M.QUESTION_MAX_BYTES then
        text = M.utf8_prefix(text, M.QUESTION_MAX_BYTES)
    end
    local partial = path .. M.PART_SUFFIX
    local file, open_err = io.open(partial, "wb")
    if not file then
        return nil, {code = "storage_error", message = "cannot write " .. partial, detail = tostring(open_err)}
    end
    local wrote, write_err = file:write(text)
    local closed, close_err = file:close()
    if not wrote or not closed then
        os.remove(partial)
        return nil, {
            code = "storage_error",
            message = "cannot write " .. partial,
            detail = tostring(write_err or close_err),
        }
    end
    if not os.rename(partial, path) then
        -- FatFS cannot rename onto an existing file; replace the old pending
        -- question explicitly so each chat keeps only its latest question.
        os.remove(path)
        if not os.rename(partial, path) then
            os.remove(partial)
            return nil, {code = "storage_error", message = "cannot publish " .. path}
        end
    end
    return path
end

function M.read_pending_question(channel, chat_id)
    local path = M.pending_path(channel, chat_id)
    if not path then
        return nil
    end
    local text = M.read(path)
    if type(text) ~= "string" then
        return nil
    end
    text = text:match("^%s*(.-)%s*$")
    if text == "" then
        return nil
    end
    return text
end

local function normalize_meta(value, limit)
    if type(value) ~= "string" then
        return nil
    end
    value = value:match("^%s*(.-)%s*$")
    if value == "" then
        return nil
    end
    if #value > limit then
        value = M.utf8_prefix(value, limit)
    end
    return value
end

local function write_complete(path, content)
    local partial = path .. M.PART_SUFFIX
    local file, open_err = io.open(partial, "wb")
    if not file then
        return nil, {code = "storage_error", message = "cannot write " .. partial, detail = tostring(open_err)}
    end
    local wrote, write_err = file:write(content)
    local closed, close_err = file:close()
    if not wrote or not closed then
        os.remove(partial)
        return nil, {
            code = "storage_error",
            message = "cannot write " .. partial,
            detail = tostring(write_err or close_err),
        }
    end
    if not os.rename(partial, path) then
        os.remove(partial)
        return nil, {code = "storage_error", message = "cannot publish " .. path}
    end
    return true
end

-- Store one reply and its optional question/label sidecars, returning the
-- committed reply path.
function M.publish(text, question, label)
    if type(text) ~= "string" or text == "" then
        return nil, {code = "invalid_argument", message = "text is required"}
    end
    local made, err = M.ensure_dirs()
    if not made then
        return nil, err
    end
    if #text > M.TEXT_MAX_BYTES then
        text = M.utf8_prefix(text, M.TEXT_MAX_BYTES)
    end
    question = normalize_meta(question, M.QUESTION_MAX_BYTES)
    label = normalize_meta(label, M.LABEL_MAX_BYTES)

    local stamp = time.millis()
    local name, final, qname, qfinal, lname, lfinal
    for _ = 1, M.MAX_NAME_ATTEMPTS do
        name = string.format("reply_%08x.txt", stamp)
        final = storage.join_path(M.reply_dir(), name)
        qname = question and M.question_name(name) or nil
        qfinal = qname and storage.join_path(M.reply_dir(), qname) or nil
        lname = label and M.label_name(name) or nil
        lfinal = lname and storage.join_path(M.reply_dir(), lname) or nil
        if not storage.exists(final) and
                (not qfinal or not storage.exists(qfinal)) and
                (not lfinal or not storage.exists(lfinal)) then
            break
        end
        stamp = stamp + 1
        final, qname, qfinal, lname, lfinal = nil, nil, nil, nil, nil
    end
    if not final then
        return nil, {code = "storage_error", message = "cannot allocate a reply file name"}
    end

    -- Commit the sidecars first so the page never observes a new reply without
    -- the question or source label that produced it.
    local committed = {}
    local function cleanup_sidecars()
        for _, path in ipairs(committed) do
            os.remove(path)
        end
    end
    for _, item in ipairs({
        {path = qfinal, content = question},
        {path = lfinal, content = label},
    }) do
        if item.path then
            local ok, write_err = write_complete(item.path, item.content)
            if not ok then
                cleanup_sidecars()
                return nil, write_err
            end
            committed[#committed + 1] = item.path
        end
    end

    local ok, write_err = write_complete(final, text)
    if not ok then
        cleanup_sidecars()
        return nil, write_err
    end

    M.prune(name)
    return final
end

function M.read(path)
    local file = io.open(path, "rb")
    if not file then
        return nil
    end
    local text = file:read("a")
    file:close()
    if type(text) ~= "string" then
        return nil
    end
    return text
end

function M.stop_requested()
    return storage.exists(M.stop_path())
end

function M.request_stop()
    local made, err = M.ensure_dirs()
    if not made then
        return nil, err
    end
    local file = io.open(M.stop_path(), "wb")
    if not file then
        return nil, {code = "storage_error", message = "cannot write " .. M.stop_path()}
    end
    file:close()
    return true
end

function M.clear_stop()
    os.remove(M.stop_path())
end

return M
