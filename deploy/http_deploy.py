#!/usr/bin/env python3
"""Install reply_viewer over the device's HTTP control plane (port 80).

This entry point uses the always-on HTTP API: it uploads package files to
/apps/reply_viewer and runs deploy_helper.lua through a temporary automation
rule and one-shot schedule. Existing router rules and stored replies are kept.

Usage from the repository root:

    python deploy/http_deploy.py http://<device-ip>
    python deploy/http_deploy.py http://<device-ip> --status
    python deploy/http_deploy.py http://<device-ip> --stop
    python deploy/http_deploy.py http://<device-ip> --start
"""
from __future__ import annotations

import argparse
import json
import secrets
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

DEPLOY_DIR = Path(__file__).resolve().parent
REPO = DEPLOY_DIR.parent
PACKAGE = REPO / "reply_viewer"
HELPER_PATH = DEPLOY_DIR / "deploy_helper.lua"
SKIPPED = {"README.md", "README.zh-CN.md"}
CHUNK_BYTES = 32 * 1024

RUNNER_LUA = r'''
local HELPER_PATH = "__HELPER__"
local RESULT_PATH = "__RESULT__"

local function escape(s)
    s = s:gsub("\\", "\\\\"):gsub('"', '\\"')
    s = s:gsub("\b", "\\b"):gsub("\f", "\\f")
    s = s:gsub("\n", "\\n"):gsub("\r", "\\r"):gsub("\t", "\\t")
    s = s:gsub("[%z\1-\31]", function(c)
        return string.format("\\u%04x", string.byte(c))
    end)
    return s
end

local function encode(value, depth)
    depth = depth or 0
    local kind = type(value)
    if value == nil then
        return "null"
    elseif kind == "boolean" then
        return value and "true" or "false"
    elseif kind == "number" then
        if value ~= value or value == math.huge or value == -math.huge then
            return "null"
        end
        return tostring(value)
    elseif kind == "string" then
        return '"' .. escape(value) .. '"'
    elseif kind == "table" then
        if depth >= 8 then
            return '"[depth]"'
        end
        local count, array = 0, #value > 0
        for key in pairs(value) do
            count = count + 1
            if type(key) ~= "number" or key < 1 or key > #value or math.floor(key) ~= key then
                array = false
                break
            end
        end
        local parts = {}
        if array and count == #value then
            for index = 1, #value do
                parts[#parts + 1] = encode(value[index], depth + 1)
            end
            return "[" .. table.concat(parts, ",") .. "]"
        end
        for key, item in pairs(value) do
            if type(key) == "string" or type(key) == "number" then
                parts[#parts + 1] = '"' .. escape(tostring(key)) .. '":' .. encode(item, depth + 1)
            end
        end
        return "{" .. table.concat(parts, ",") .. "}"
    end
    return '"' .. escape(tostring(value)) .. '"'
end

local called, value, err = pcall(dofile, HELPER_PATH)
local payload = '{"called":' .. tostring(called and "true" or "false") ..
    ',"value":' .. encode(value) .. ',"error":' .. encode(err) .. "}"
local file = io.open(RESULT_PATH, "w")
if file then
    file:write(payload)
    file:close()
end
'''


def package_files():
    for path in sorted(PACKAGE.rglob("*")):
        if not path.is_file():
            continue
        relative = path.relative_to(PACKAGE)
        if relative.as_posix() in SKIPPED:
            continue
        if any(part.startswith(".") or part == "__pycache__" for part in relative.parts):
            continue
        yield relative.as_posix(), path.read_bytes()


class HttpDevice:
    def __init__(self, url: str, timeout: float = 30):
        parsed = urllib.parse.urlsplit(url)
        if parsed.scheme not in {"http", "https"} or not parsed.hostname:
            raise ValueError("Expected an HTTP(S) device URL")
        self.base = urllib.parse.urlunsplit((parsed.scheme, parsed.netloc, "", "", "")).rstrip("/")
        self.timeout = timeout
        # Device control-plane calls must never go through a desktop proxy.
        self.opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def request(self, method, path, data=None, headers=None, timeout=None, raw=False):
        h = dict(headers or {})
        if raw:
            body = data if data is None or isinstance(data, bytes) else data.encode("utf-8")
        else:
            body = None if data is None else json.dumps(data, ensure_ascii=False).encode("utf-8")
            if data is not None:
                h.setdefault("Content-Type", "application/json")
        request = urllib.request.Request(self.base + path, data=body, method=method, headers=h)
        with self.opener.open(request, timeout=timeout or self.timeout) as response:
            content = response.read()
            text = content.decode("utf-8", "replace")
            if "application/json" in (response.headers.get("Content-Type") or ""):
                try:
                    return response.status, json.loads(text)
                except ValueError:
                    pass
            return response.status, text

    def get_json(self, path):
        _, value = self.request("GET", path)
        return value

    def upload_file(self, path, data: bytes):
        total = len(data)
        if total <= CHUNK_BYTES:
            status, body = self.request(
                "POST",
                "/api/files/upload?path=" + urllib.parse.quote(path, safe=""),
                data=data,
                headers={"Content-Type": "application/octet-stream"},
                raw=True,
                timeout=60,
            )
            if not 200 <= status < 300:
                raise RuntimeError(f"upload {path} failed: {status} {body}")
            return
        offset = 0
        while offset < total:
            chunk = data[offset:offset + CHUNK_BYTES]
            suffix = "&offset=0&total=" + str(total) if offset == 0 else "&offset=" + str(offset)
            url = "/api/files/upload?path=" + urllib.parse.quote(path, safe="") + suffix
            last_error = None
            for attempt in range(3):
                try:
                    status, body = self.request(
                        "POST",
                        url,
                        data=chunk,
                        headers={"Content-Type": "application/octet-stream"},
                        raw=True,
                        timeout=60,
                    )
                    if not 200 <= status < 300:
                        raise RuntimeError(f"upload {path} failed: {status} {body}")
                    last_error = None
                    break
                except Exception as error:
                    last_error = error
                    if attempt == 2:
                        raise
                    time.sleep(0.3)
            if last_error:
                raise last_error
            offset += len(chunk)

    def delete_file(self, path):
        try:
            self.request("DELETE", "/api/files?path=" + urllib.parse.quote(path, safe=""))
        except urllib.error.HTTPError as error:
            if error.code != 404:
                raise

    def add_rule(self, rule):
        rules = self.get_json("/api/automation/rules")
        revision = rules.get("revision")
        items = [item for item in rules.get("rules", []) if item.get("id") != rule["id"]]
        items.append(rule)
        _, body = self.request(
            "PUT",
            "/api/automation/rules?revision=" + urllib.parse.quote(str(revision), safe=""),
            data=items,
        )
        return body

    def remove_rule(self, rule_id):
        for _ in range(3):
            try:
                rules = self.get_json("/api/automation/rules")
                revision = rules.get("revision")
                items = [item for item in rules.get("rules", []) if item.get("id") != rule_id]
                if len(items) == len(rules.get("rules", [])):
                    return
                self.request(
                    "PUT",
                    "/api/automation/rules?revision=" + urllib.parse.quote(str(revision), safe=""),
                    data=items,
                )
                return
            except urllib.error.HTTPError as error:
                if error.code != 409:
                    raise
                time.sleep(0.2)
        raise RuntimeError(f"could not remove temporary rule {rule_id}")

    def run_helper(self, action, arguments=None, timeout_s=20.0, action_timeout_ms=15000):
        key = "rvd_" + secrets.token_hex(4)
        helper_path = f"/scripts/{key}_helper.lua"
        runner_path = f"/scripts/{key}_runner.lua"
        result_name = f"{key}_result.txt"
        fs_helper = f"/fatfs/scripts/{key}_helper.lua"
        fs_runner = f"/fatfs/scripts/{key}_runner.lua"
        fs_result = f"/fatfs/scripts/{result_name}"
        http_result = f"/files/scripts/{result_name}"

        runner = RUNNER_LUA.replace("__HELPER__", fs_helper).replace("__RESULT__", fs_result)
        action_args = {"action": action}
        if arguments:
            action_args.update(arguments)
        rule = {
            "id": key,
            "description": "Temporary reply_viewer HTTP deployment helper",
            "enabled": True,
            "consume_on_match": True,
            "match": {"event_type": "schedule", "event_key": key},
            "actions": [
                {
                    "type": "run_script",
                    "fail_open": True,
                    "input": {
                        "path": fs_runner,
                        "args": action_args,
                        "timeout_ms": action_timeout_ms,
                    },
                }
            ],
        }
        try:
            self.upload_file(helper_path, HELPER_PATH.read_text(encoding="utf-8").encode("utf-8"))
            self.upload_file(runner_path, runner.encode("utf-8"))
            self.delete_file(f"/scripts/{result_name}")

            self.add_rule(rule)
            schedules = self.get_json("/api/automation/schedules")
            now_ms = int(schedules.get("now_ms", 0))
            schedule = {
                "id": key,
                "enabled": True,
                "kind": "once",
                "start_at_ms": str(now_ms + 3600000),
                "end_at_ms": "0",
                "interval_ms": "0",
                "cron_expr": "",
                "event_type": "schedule",
                "event_key": key,
                "source_channel": "time",
                "chat_id": "",
                "content_type": "trigger",
                "session_policy": "trigger",
                "text": key,
                "payload_json": "{}",
                "max_runs": 0,
            }
            self.request("POST", "/api/automation/schedules", data=schedule)
            self.request(
                "POST",
                "/api/automation/schedules/" + urllib.parse.quote(key, safe="") + "/trigger",
            )

            deadline = time.monotonic() + timeout_s
            raw = None
            while time.monotonic() < deadline:
                try:
                    status, text = self.request("GET", http_result, timeout=5)
                    if status == 200 and text:
                        raw = text
                        break
                except urllib.error.HTTPError as error:
                    if error.code != 404:
                        raise
                time.sleep(0.25)
            if raw is None:
                raise TimeoutError(f"helper action {action} timed out")

            result = json.loads(raw)
            if not result.get("called"):
                raise RuntimeError(f"helper action {action} raised: {result.get('value')}")
            value = result.get("value")
            error = result.get("error")
            if value is None and error is not None:
                raise RuntimeError(f"helper action {action} failed: {json.dumps(error, ensure_ascii=False)}")
            return value
        finally:
            try:
                self.request(
                    "DELETE",
                    "/api/automation/schedules/" + urllib.parse.quote(key, safe=""),
                )
            except Exception:
                pass
            try:
                self.remove_rule(key)
            except Exception:
                pass
            for path in (helper_path, runner_path, f"/scripts/{result_name}"):
                try:
                    self.delete_file(path)
                except Exception:
                    pass


def stop_page(device: HttpDevice, timeout_s: float):
    # The automation rule schema caps run_script timeout_ms at 30000.
    wait_s = min(max(1.0, timeout_s), 25.0)
    timeout_ms = int(wait_s * 1000)
    value = device.run_helper(
        "stop",
        {"timeout_ms": str(timeout_ms)},
        timeout_s=wait_s + 5,
        action_timeout_ms=min(30000, timeout_ms + 3000),
    )
    if value.get("status") == "timeout":
        raise RuntimeError("the page is still running; close it on the device and retry")
    return value


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("url", help="device base URL, for example http://192.168.137.98")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--status", action="store_true", help="print App and rule status, then exit")
    mode.add_argument("--stop", action="store_true", help="stop the running page, then exit")
    mode.add_argument("--start", action="store_true", help="validate and start the installed page, then exit")
    parser.add_argument("--no-rule", action="store_true", help="install the App but not the router rules")
    parser.add_argument("--no-start", action="store_true", help="install the App without starting the page")
    parser.add_argument("--stop-timeout", type=float, default=25.0,
                        help="seconds to wait for the page to close, max 25 (default: 25)")
    args = parser.parse_args()

    try:
        device = HttpDevice(args.url)
        if args.status:
            value = device.run_helper("status", timeout_s=15, action_timeout_ms=10000)
            print(json.dumps(value, ensure_ascii=False, indent=2))
            return 0
        if args.stop:
            value = stop_page(device, args.stop_timeout)
            print(json.dumps(value, ensure_ascii=False, indent=2))
            return 0
        if args.start:
            value = device.run_helper("start", timeout_s=15, action_timeout_ms=12000)
            print(json.dumps(value, ensure_ascii=False, indent=2))
            return 0

        previous = device.run_helper("status", timeout_s=15, action_timeout_ms=10000)
        print(f"reply_viewer: {'updating' if previous.get('installed') else 'installing'}")
        if previous.get("installed") and previous.get("running"):
            value = stop_page(device, args.stop_timeout)
            print(f"page: {value.get('status')}")

        files = sorted(package_files(), key=lambda item: item[0] == "launcher.json")
        for relative, data in files:
            device.upload_file("/apps/reply_viewer/" + relative, data)
            print(f"uploaded {relative} ({len(data)} bytes)")

        if not args.no_rule:
            value = device.run_helper("install_rule", timeout_s=20, action_timeout_ms=15000)
            print(json.dumps(value, ensure_ascii=False, indent=2))

        if not args.no_start:
            value = device.run_helper("start", timeout_s=20, action_timeout_ms=15000)
            print(json.dumps(value, ensure_ascii=False, indent=2))
            if value.get("status") == "running":
                print("reply_viewer: running")
        return 0
    except Exception as error:
        print(f"deploy failed: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
