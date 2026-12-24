-- Router action for the firmware boot-completed event.
--
-- The rule `reply_viewer_startup` runs this script once after the device
-- finishes booting so the Reply Page becomes the foreground App instead of
-- staying on the Launcher home screen. The page is started with Launcher
-- semantics (`replace = true`) so it can take over the display at boot.

local app = require("app")

local APP_ID = "reply_viewer"

local started, err = app.start(APP_ID, {replace = true})
if not started then
    if type(err) == "table" and err.code == "not_found" then
        return {status = "ignored", reason = "not_installed"}
    end
    return nil, err
end
return {status = "started", app_id = APP_ID, job_id = started.job_id}
