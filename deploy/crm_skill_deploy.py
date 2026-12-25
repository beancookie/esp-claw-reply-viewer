#!/usr/bin/env python3
"""Install the device-side CRM MCP Skill over the HTTP control plane (port 80).

The Skill package in crm_mcp/ is uploaded to /skills/crm_mcp and published with
skill.publish(). Credentials are optional and uploaded only when --credentials
is given; their contents are never printed. Existing reply_viewer data, router
rules and unrelated device files are left untouched.

Usage from the repository root:

    python deploy/crm_skill_deploy.py http://<device-ip> --credentials <json-file>
    python deploy/crm_skill_deploy.py http://<device-ip> --status
    python deploy/crm_skill_deploy.py http://<device-ip> --verify
"""
from __future__ import annotations

import argparse
import json
import secrets
import sys
import time
import urllib.error
import urllib.parse
from pathlib import Path

DEPLOY_DIR = Path(__file__).resolve().parent
REPO = DEPLOY_DIR.parent
sys.path.insert(0, str(DEPLOY_DIR))

from http_deploy import HttpDevice, RUNNER_LUA  # noqa: E402

PACKAGE = REPO / "crm_mcp"
HELPER_PATH = DEPLOY_DIR / "crm_skill_helper.lua"
SKILL_ID = "crm_mcp"
DEVICE_SKILL_ROOT = f"/skills/{SKILL_ID}"
DEVICE_CREDENTIALS_PATH = "/crm_ext_mcp/credentials.json"
SKIPPED = {"README.md", "README.zh-CN.md"}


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


def load_credentials(path: Path) -> bytes:
    try:
        raw = path.read_text(encoding="utf-8")
        data = json.loads(raw)
    except Exception as error:
        raise ValueError(f"cannot parse credentials JSON file: {type(error).__name__}") from None
    if not isinstance(data, dict):
        raise ValueError("credentials JSON must be an object")
    phone = data.get("phone")
    password = data.get("password")
    if not isinstance(phone, str) or not phone.strip():
        raise ValueError("credentials JSON field 'phone' must be a non-empty string")
    if not isinstance(password, str) or not password:
        raise ValueError("credentials JSON field 'password' must be a non-empty string")
    clean = {"phone": phone.strip(), "password": password}
    code = data.get("code")
    if code is not None:
        if not isinstance(code, str):
            raise ValueError("credentials JSON field 'code' must be a string when present")
        if code:
            clean["code"] = code
    return json.dumps(clean, ensure_ascii=False, separators=(",", ":")).encode("utf-8")


def ensure_parent_directory(device: HttpDevice, path: str) -> None:
    parent = path.rsplit("/", 1)[0]
    if not parent or parent == "/":
        return
    device.request("POST", "/api/files/mkdir", data={"path": parent, "recursive": True})


def _retry_conflict(operation, attempts: int = 4):
    for attempt in range(attempts):
        try:
            return operation()
        except urllib.error.HTTPError as error:
            if error.code != 409 or attempt == attempts - 1:
                raise
            time.sleep(0.25 * (attempt + 1))


def _start_schedule(device: HttpDevice, key: str, rule: dict) -> None:
    _retry_conflict(lambda: device.add_rule(rule))
    schedules = device.get_json("/api/automation/schedules")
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
    _retry_conflict(lambda: device.request("POST", "/api/automation/schedules", data=schedule))
    _retry_conflict(lambda: device.request(
        "POST",
        "/api/automation/schedules/" + urllib.parse.quote(key, safe="") + "/trigger",
    ))


def _wait_result(device: HttpDevice, http_result: str, timeout_s: float):
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        try:
            status, text = device.request("GET", http_result, timeout=5)
            if status == 200 and text:
                return text
        except urllib.error.HTTPError as error:
            if error.code != 404:
                raise
        time.sleep(0.25)
    raise TimeoutError(f"temporary device script timed out after {timeout_s:.0f}s")


def _cleanup_temporary(device: HttpDevice, key: str, paths) -> None:
    try:
        device.request(
            "DELETE",
            "/api/automation/schedules/" + urllib.parse.quote(key, safe=""),
        )
    except Exception:
        pass
    try:
        device.remove_rule(key)
    except Exception:
        pass
    for path in paths:
        try:
            device.delete_file(path)
        except Exception:
            pass


def run_device_lua(device: HttpDevice, script_path: str, script_args: dict,
                   timeout_s: float = 20.0, action_timeout_ms: int = 15000,
                   upload_helper: bytes | None = None):
    """Run one Lua file on the device through a temporary scheduler action.

    With upload_helper, the helper receives action args (action/status/publish).
    Without it, the target script receives script_args directly through the
    standard Lua `args` global.
    """
    key = "crmd_" + secrets.token_hex(4)
    runner_path = f"/scripts/{key}_runner.lua"
    result_name = f"{key}_result.txt"
    fs_runner = f"/fatfs/scripts/{key}_runner.lua"
    fs_result = f"/fatfs/scripts/{result_name}"
    http_result = f"/files/scripts/{result_name}"

    paths = [runner_path, f"/scripts/{result_name}"]
    try:
        target_fs = script_path
        action_args = dict(script_args)
        if upload_helper is not None:
            helper_http_path = f"/scripts/{key}_helper.lua"
            fs_helper = f"/fatfs/scripts/{key}_helper.lua"
            paths.append(helper_http_path)
            device.upload_file(helper_http_path, upload_helper)
            target_fs = fs_helper

        runner = RUNNER_LUA.replace("__HELPER__", target_fs).replace("__RESULT__", fs_result)
        device.upload_file(runner_path, runner.encode("utf-8"))
        device.delete_file(f"/scripts/{result_name}")

        rule = {
            "id": key,
            "description": "Temporary CRM MCP Skill deployment helper",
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
        _start_schedule(device, key, rule)
        raw = _wait_result(device, http_result, timeout_s)
        return json.loads(raw)
    finally:
        _cleanup_temporary(device, key, paths)


def run_helper(device: HttpDevice, action: str, arguments=None,
               timeout_s: float = 20.0, action_timeout_ms: int = 15000):
    payload = {"action": action}
    if arguments:
        payload.update(arguments)
    result = run_device_lua(
        device,
        "/fatfs/scripts/unused.lua",
        payload,
        timeout_s=timeout_s,
        action_timeout_ms=action_timeout_ms,
        upload_helper=HELPER_PATH.read_bytes(),
    )
    if not result.get("called"):
        raise RuntimeError(f"helper action {action} raised: {result.get('value')}")
    value = result.get("value")
    error = result.get("error")
    if value is None and error is not None:
        detail = error.get("message") if isinstance(error, dict) else error
        code = error.get("code") if isinstance(error, dict) else None
        prefix = f"{code}: " if code else ""
        raise RuntimeError(f"helper action {action} failed: {prefix}{detail}")
    return value


def run_verification(device: HttpDevice) -> None:
    target = f"/fatfs{DEVICE_SKILL_ROOT}/scripts/crm_call.lua"
    result = run_device_lua(
        device,
        target,
        {"tool": "current_admin", "arguments": {}},
        timeout_s=30.0,
        action_timeout_ms=30000,
    )
    if not result.get("called"):
        raise RuntimeError(f"CRM verification raised: {result.get('value')}")
    value = result.get("value")
    error = result.get("error")
    if value is None and error is not None:
        detail = error.get("message") if isinstance(error, dict) else error
        code = error.get("code") if isinstance(error, dict) else None
        prefix = f"{code}: " if code else ""
        raise RuntimeError(f"CRM verification failed: {prefix}{detail}")
    if not isinstance(value, dict) or value.get("ok") is not True:
        raise RuntimeError("CRM verification returned an unexpected result")
    print("crm_mcp: verification passed (read-only current_admin call succeeded)")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("url", help="device base URL, for example http://172.16.1.54")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--status", action="store_true", help="print Skill and credential status, then exit")
    mode.add_argument("--verify", action="store_true", help="run a read-only current_admin verification call, then exit")
    parser.add_argument("--credentials", type=Path,
                        help="local JSON file with device CRM credentials (content is never printed)")
    args = parser.parse_args()

    try:
        device = HttpDevice(args.url)
        if args.status:
            value = run_helper(device, "status", timeout_s=15, action_timeout_ms=12000)
            print(json.dumps(value, ensure_ascii=False, indent=2))
            return 0
        if args.verify:
            run_verification(device)
            return 0

        if not (PACKAGE / "SKILL.md").is_file():
            raise RuntimeError("missing crm_mcp/SKILL.md")
        credentials_payload = None
        if args.credentials is not None:
            credentials_payload = load_credentials(args.credentials)

        files = list(package_files())
        files.sort(key=lambda item: item[0] == "SKILL.md")
        for relative, data in files:
            target = DEVICE_SKILL_ROOT + "/" + relative
            ensure_parent_directory(device, target)
            device.upload_file(target, data)
            print(f"uploaded {relative} ({len(data)} bytes)")

        if credentials_payload is not None:
            ensure_parent_directory(device, DEVICE_CREDENTIALS_PATH)
            device.upload_file(DEVICE_CREDENTIALS_PATH, credentials_payload)
            print(f"credentials: uploaded to device {DEVICE_CREDENTIALS_PATH} (content hidden)")

        value = run_helper(device, "publish", timeout_s=20, action_timeout_ms=15000)
        print(json.dumps(value, ensure_ascii=False, indent=2))
        if args.credentials is not None:
            print("crm_mcp: credentials configured on device")
        return 0
    except Exception as error:
        print(f"deploy failed: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
