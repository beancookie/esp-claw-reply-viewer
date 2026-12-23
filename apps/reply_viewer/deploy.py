#!/usr/bin/env python3
"""Install reply_viewer into a running device's DATA App root over MCP.

The App is a full-screen page that shows the latest Agent reply and the user
question that produced it. Installing the rules makes every completed Agent
text appear on the page automatically; the IM reply is still delivered
normally.

Usage from the repository root:

    python apps/reply_viewer/deploy.py http://<device-ip>
    python apps/reply_viewer/deploy.py http://<device-ip> --show "test text"
    python apps/reply_viewer/deploy.py http://<device-ip> --status
    python apps/reply_viewer/deploy.py http://<device-ip> --remove
"""
from __future__ import annotations

import argparse
import base64
import json
import sys
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "mcp_device"))

from client import DeviceMCP  # noqa: E402

APP_ID = "reply_viewer"
PACKAGE = Path(__file__).resolve().parent
HELPER_PATH = PACKAGE / "deploy_helper.lua"
HELPER_NAME = "reply_viewer_helper.lua"
SKIPPED = {"README.md", "README.zh-CN.md", "deploy.py", "deploy_helper.lua"}
CHUNK_BYTES = 6144
HELPER_TIMEOUT_MS = 45000
PAGE_READY_MARKER = "page ready"
READY_POLL_S = 0.15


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


def installed_app(client: DeviceMCP) -> dict | None:
    value = client.call("app.list", {"app_id": APP_ID}, allow_error=True)
    error = value.get("error")
    if error:
        if isinstance(error, dict) and error.get("code") == "not_found":
            return None
        raise RuntimeError(error)
    return value


def upload(client: DeviceMCP, relative: str, data: bytes) -> None:
    offset = 0
    while offset < len(data):
        chunk = data[offset:offset + CHUNK_BYTES]
        final = offset + len(chunk) == len(data)
        result = client.call("app.upload", {
            "app_id": APP_ID,
            "path": relative,
            "content": base64.b64encode(chunk).decode("ascii"),
            "encoding": "base64",
            "offset": offset,
            "final": final,
        })
        offset = result["next_offset"]
        if result.get("complete", final) != final:
            raise RuntimeError(f"{relative}: unexpected completion state")
    if offset != len(data):
        raise RuntimeError(f"{relative}: uploaded {offset} of {len(data)} bytes")


def upload_helper(client: DeviceMCP) -> str:
    result = client.upload(HELPER_NAME, HELPER_PATH.read_text(encoding="utf-8"))
    path = result.get("path")
    if not path:
        raise RuntimeError("lua.upload did not return a published path")
    return path


def run_helper(client: DeviceMCP, path: str, arguments: dict, timeout_ms: int = HELPER_TIMEOUT_MS):
    started = client.call("lua.start", {
        "path": path,
        "args": arguments,
        "timeout_ms": timeout_ms,
    })
    job = client.wait(started["job_id"], timeout=timeout_ms / 1000 + 5)
    action = arguments.get("action")
    if job.get("status") != "done":
        raise RuntimeError(f"helper {action} {job.get('status')}: {json.dumps(job.get('error'), ensure_ascii=False)}")
    error = job.get("error")
    if error:
        raise RuntimeError(f"helper {action} failed: {json.dumps(error, ensure_ascii=False)}")
    value = job.get("value")
    if not isinstance(value, dict):
        raise RuntimeError(f"helper {action} returned no object")
    return value


def stop_page(client: DeviceMCP, path: str, timeout_s: float) -> None:
    timeout_ms = int(max(5.0, timeout_s) * 1000)
    value = run_helper(client, path, {"action": "stop", "timeout_ms": timeout_ms},
                       timeout_ms=min(120000, timeout_ms + 15000))
    status = value.get("status")
    if status == "timeout":
        raise RuntimeError("the page is still running; close it on the device and retry")
    print(f"page: {status}")


def install_package(client: DeviceMCP, previous: dict | None) -> None:
    revision = previous.get("revision") if previous else None
    client.call("app.begin", {"app_id": APP_ID})
    try:
        files = sorted(package_files(), key=lambda item: item[0] == "launcher.json")
        for relative, data in files:
            upload(client, relative, data)
            print(f"uploaded {relative} ({len(data)} bytes)")

        validation = client.call("app.validate", {"app_id": APP_ID})
        install = {"app_id": APP_ID, "revision": validation["revision"]}
        if revision:
            install["expected_revision"] = revision
        try:
            receipt = client.call("app.install", install)
        except RuntimeError as error:
            raise RuntimeError(f"{error} (stop the running App before updating it)") from error
        print(json.dumps(receipt, indent=2))
    except Exception:
        try:
            client.call("app.discard", {"app_id": APP_ID})
        except Exception:
            pass
        raise


def print_status(client: DeviceMCP, path: str) -> None:
    value = run_helper(client, path, {"action": "status"})
    print(json.dumps(value, ensure_ascii=False, indent=2))


def wait_page_ready(client: DeviceMCP, job_id: str, timeout_s: float):
    """Poll the session-owned page job until it logs that the page is drawn.

    Returns ``(status, lines, failure)``. The status snapshot and the log lines
    seen while polling are returned either way so the caller can report them.
    """
    deadline = time.monotonic() + max(0.0, timeout_s)
    lines = []
    status = None
    while True:
        snapshot = client.call("app.status", {"job_id": job_id}, allow_error=True)
        if not isinstance(snapshot, dict) or snapshot.get("error"):
            return status, lines, "the page job is no longer visible in this session"
        status = snapshot

        logs = client.call("app.logs", {"job_id": job_id}, allow_error=True)
        if isinstance(logs, dict) and not logs.get("error"):
            text = logs.get("log") or ""
            if logs.get("log_truncated"):
                lines.append("(earlier page logs were dropped)")
            lines.extend(line for line in text.splitlines() if line)
            if PAGE_READY_MARKER in text:
                return status, lines, None

        if status.get("status") in ("failed", "timeout", "stopped"):
            return status, lines, f"the page stopped before drawing ({status.get('status')})"
        if time.monotonic() >= deadline:
            return status, lines, "timed out waiting for the page to draw"
        time.sleep(READY_POLL_S)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("url", help="device base URL, for example http://192.168.1.23")
    parser.add_argument("--show", metavar="TEXT", help="show one test reply after installing")
    parser.add_argument("--wait", type=float, default=10.0,
                        help="seconds to keep the --show page open once it is ready (default: 10)")
    parser.add_argument("--ready-timeout", type=float, default=10.0,
                        help="seconds to wait for the --show page to draw (default: 10)")
    parser.add_argument("--no-rule", action="store_true", help="install the App but not the router rule")
    parser.add_argument("--status", action="store_true", help="print App, rule and reply status, then exit")
    parser.add_argument("--remove", action="store_true", help="stop and remove the rule and the App, then exit")
    parser.add_argument("--stop-timeout", type=float, default=35.0,
                        help="seconds to wait for the page to close (default: 35)")
    args = parser.parse_args()

    client = DeviceMCP(args.url)
    helper = None
    try:
        helper = upload_helper(client)

        if args.remove:
            value = run_helper(client, helper, {"action": "remove_rule"})
            print(json.dumps(value, indent=2))
            current = installed_app(client)
            if not current:
                print(f"{APP_ID}: is not installed")
                return 0
            if current.get("running"):
                stop_page(client, helper, args.stop_timeout)
            client.call("app.remove", {"app_id": APP_ID, "expected_revision": current.get("revision")})
            print(f"{APP_ID}: removed")
            try:
                data = run_helper(client, helper, {"action": "remove_data"})
                print(f"{APP_ID}: replies {data.get('status')}")
            except Exception as error:
                print(f"warning: stored replies were not removed: {error}", file=sys.stderr)
            return 0

        if args.status:
            print_status(client, helper)
            return 0

        previous = installed_app(client)
        print(f"{APP_ID}: {'updating ' + str(previous.get('revision')) if previous else 'installing'}")
        if previous and previous.get("running"):
            stop_page(client, helper, args.stop_timeout)

        install_package(client, previous)

        if not args.no_rule:
            value = run_helper(client, helper, {"action": "install_rule"})
            print(json.dumps(value, indent=2))

        if args.show:
            queued = run_helper(client, helper, {"action": "show", "text": args.show})
            print(json.dumps(queued, indent=2))
            started = client.call("app.start", {"app_id": APP_ID}, allow_error=True)
            error = started.get("error")
            if error:
                if isinstance(error, dict) and error.get("code") == "busy":
                    print("page: another App is open; the reply will show next time the page opens",
                          file=sys.stderr)
                    print_status(client, helper)
                    return 0
                print(f"app.start: {json.dumps(error, ensure_ascii=False)}", file=sys.stderr)
                return 1

            job_id = started.get("job_id")
            if not job_id:
                print("page: app.start returned no job id, so the page cannot be checked",
                      file=sys.stderr)
                return 1
            began = time.monotonic()
            status, lines, failure = wait_page_ready(client, job_id, args.ready_timeout)
            for line in lines:
                print(f"log: {line}")
            if failure:
                detail = status.get("error") if isinstance(status, dict) else None
                suffix = f": {json.dumps(detail, ensure_ascii=False)}" if detail else ""
                print(f"page check: {failure}{suffix}", file=sys.stderr)
                return 1
            print(f"page: ready in {time.monotonic() - began:.1f}s")
            time.sleep(max(0.0, args.wait))
            print_status(client, helper)
            print("note: a page started from this session closes when the script disconnects; "
                  "the router opens it automatically for later replies", file=sys.stderr)
    except Exception as error:
        print(f"deploy failed: {error}", file=sys.stderr)
        return 1
    finally:
        if helper:
            try:
                client.call("lua.remove", {"path": helper})
            except Exception:
                pass
        client.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
