#!/usr/bin/env python3
"""Back up the ESP-Claw device DATA area over the HTTP control plane.

The backup only uses read-only endpoints (`GET /api/files`, `GET /files/...`
and `GET /api/status`), so it never creates temporary automation rules or
modifies device data. By default the whole FATFS DATA area is mirrored into a
timestamped local directory and the CRM credentials file is excluded.

Usage from the repository root:

    python deploy/device_backup.py http://<device-ip>
    python deploy/device_backup.py http://<device-ip> --output D:/esp-backups/before-ota
    python deploy/device_backup.py http://<device-ip> --exclude /agent/transcript
    python deploy/device_backup.py http://<device-ip> --include-credentials
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import sys
import time
import urllib.error
import urllib.parse
from datetime import datetime
from pathlib import Path, PurePosixPath

DEPLOY_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(DEPLOY_DIR))

from http_deploy import HttpDevice  # noqa: E402

CREDENTIALS_PATH = "/crm_ext_mcp/credentials.json"
DEFAULT_BACKUP_ROOT = Path.home() / "esp-claw-backups"
DOWNLOAD_CHUNK_BYTES = 64 * 1024
DOWNLOAD_ATTEMPTS = 3
MANIFEST_SCHEMA = 1


class BackupError(RuntimeError):
    pass


def normalize_device_path(raw: str) -> str:
    text = raw.strip().replace("\\", "/")
    if not text:
        raise ValueError("device path must not be empty")
    parts = []
    for part in text.split("/"):
        if part in ("", "."):
            continue
        if part == "..":
            raise ValueError(f"device path must not contain '..': {raw}")
        parts.append(part)
    return "/" + "/".join(parts)


def path_matches_rule(path: str, rule: str) -> bool:
    lowered = path.lower().rstrip("/") or "/"
    target = rule.lower().rstrip("/") or "/"
    if target == "/":
        return True
    return lowered == target or lowered.startswith(target + "/")


def find_git_root(path: Path) -> Path | None:
    current = path.resolve()
    for candidate in (current, *current.parents):
        if (candidate / ".git").exists():
            return candidate
    return None


def make_output_directory(args, device_url: str, now: datetime, include_credentials: bool) -> Path:
    if args.output:
        output = Path(args.output).expanduser()
        if output.exists():
            if not output.is_dir():
                raise BackupError(f"output path is not a directory: {output}")
            if any(output.iterdir()):
                raise BackupError(f"output directory is not empty: {output}")
        output = output.resolve()
        git_root = find_git_root(output)
        if git_root is not None:
            if include_credentials:
                raise BackupError(
                    f"refusing to write credentials into a Git working tree ({git_root}); "
                    "choose an --output directory outside the repository"
                )
            print(f"warning: backup is inside a Git working tree ({git_root}); "
                  "do not commit device data or secrets", file=sys.stderr)
        output.mkdir(parents=True, exist_ok=True, mode=0o700)
        return output

    parsed = urllib.parse.urlsplit(device_url)
    host = parsed.hostname or "device"
    if parsed.port:
        host = f"{host}-{parsed.port}"
    safe_host = re.sub(r"[^A-Za-z0-9._-]+", "-", host).strip("-") or "device"
    base = DEFAULT_BACKUP_ROOT / f"{safe_host}-{now.strftime('%Y%m%d-%H%M%S')}"
    output = base
    suffix = 2
    while output.exists():
        output = Path(f"{base}-{suffix}")
        suffix += 1
    git_root = find_git_root(output)
    if git_root is not None and include_credentials:
        raise BackupError(
            f"refusing to write credentials into a Git working tree ({git_root}); "
            "choose an --output directory outside the repository"
        )
    output.mkdir(parents=True, mode=0o700)
    return output.resolve()


def list_directory(device: HttpDevice, path: str) -> list[dict]:
    entries: list[dict] = []
    offset = 0
    seen_offsets = set()
    while True:
        if offset in seen_offsets:
            raise BackupError(f"directory listing loop detected at {path}")
        seen_offsets.add(offset)
        query = urllib.parse.urlencode(
            {"path": path, "offset": str(offset), "limit": "64"},
            quote_via=urllib.parse.quote,
        )
        try:
            page = device.get_json("/api/files?" + query)
        except Exception as error:
            raise BackupError(f"failed to list {path}: {error}") from error
        if not isinstance(page, dict) or not isinstance(page.get("entries"), list):
            raise BackupError(f"unexpected directory listing response for {path}")
        for entry in page["entries"]:
            if not isinstance(entry, dict):
                continue
            entry_path = entry.get("path")
            if not isinstance(entry_path, str) or not entry_path.startswith("/"):
                raise BackupError(f"device returned an invalid entry path under {path}")
            entries.append({
                "path": normalize_device_path(entry_path),
                "is_dir": bool(entry.get("is_dir")),
                "size": int(entry.get("size") or 0),
                "name": str(entry.get("name") or ""),
            })
        next_offset = page.get("next_offset")
        if next_offset is None:
            break
        offset = int(next_offset)
    entries.sort(key=lambda item: item["path"])
    return entries


def safe_local_path(files_root: Path, device_path: str) -> Path:
    relative = device_path.lstrip("/")
    if not relative:
        raise BackupError(f"invalid file path: {device_path}")
    parts = PurePosixPath(relative).parts
    if any(part in ("", ".", "..") for part in parts):
        raise BackupError(f"unsafe device path: {device_path}")
    root = files_root.resolve()
    target = files_root.joinpath(*parts).resolve()
    if target != root and root not in target.parents:
        raise BackupError(f"device path escapes backup directory: {device_path}")
    return target


def download_file(device: HttpDevice, path: str, destination: Path, expected_size: int) -> tuple[int, str]:
    quoted = urllib.parse.quote(path, safe="/")
    url = device.base + "/files" + quoted
    destination.parent.mkdir(parents=True, exist_ok=True)
    temp_path = destination.with_name(destination.name + ".part")
    last_error: Exception | None = None
    for attempt in range(DOWNLOAD_ATTEMPTS):
        try:
            digest = hashlib.sha256()
            total = 0
            request = urllib.request.Request(url, method="GET")
            with device.opener.open(request, timeout=60) as response:
                status = getattr(response, "status", None) or response.getcode()
                if status != 200:
                    raise BackupError(f"HTTP {status}")
                with open(temp_path, "wb") as handle:
                    while True:
                        chunk = response.read(DOWNLOAD_CHUNK_BYTES)
                        if not chunk:
                            break
                        handle.write(chunk)
                        digest.update(chunk)
                        total += len(chunk)
            if total != expected_size:
                raise BackupError(f"size changed during download (listed {expected_size}, got {total} bytes)")
            temp_path.replace(destination)
            return total, digest.hexdigest()
        except urllib.error.HTTPError as error:
            last_error = error
            try:
                temp_path.unlink()
            except OSError:
                pass
            if error.code in (400, 404):
                break
        except Exception as error:
            last_error = error
            try:
                temp_path.unlink()
            except OSError:
                pass
        if attempt + 1 < DOWNLOAD_ATTEMPTS:
            time.sleep(0.5 * (attempt + 1))
    try:
        temp_path.unlink()
    except OSError:
        pass
    raise BackupError(f"failed to download {path}: {last_error}")


def collect_backup(device: HttpDevice, output: Path, exclude_rules: list[tuple[str, str]],
                   include_credentials: bool) -> dict:
    files_root = output / "files"
    files_root.mkdir(parents=True, exist_ok=True)
    directories: list[str] = ["/"]
    files: list[dict] = []
    skipped: list[dict] = []
    total_bytes = 0
    visited_dirs: set[str] = set()

    def walk(directory: str) -> None:
        nonlocal total_bytes
        if directory in visited_dirs:
            return
        visited_dirs.add(directory)
        entries = list_directory(device, directory)
        for entry in entries:
            entry_path = entry["path"]
            matching_rule = next(
                (rule for rule in exclude_rules if path_matches_rule(entry_path, rule[0])),
                None,
            )
            if matching_rule is not None:
                skipped.append({
                    "path": entry_path,
                    "type": "directory" if entry["is_dir"] else "file",
                    "reason": matching_rule[1],
                })
                continue
            if entry["is_dir"]:
                directories.append(entry_path)
                safe_local_path(files_root, entry_path).mkdir(parents=True, exist_ok=True)
                walk(entry_path)
                continue
            destination = safe_local_path(files_root, entry_path)
            size, sha256 = download_file(device, entry_path, destination, entry["size"])
            if include_credentials and entry_path.lower() == CREDENTIALS_PATH:
                try:
                    os.chmod(destination, 0o600)
                except OSError:
                    pass
            backup_path = destination.relative_to(output.resolve()).as_posix()
            files.append({
                "path": entry_path,
                "backup_path": backup_path,
                "size": size,
                "sha256": sha256,
            })
            total_bytes += size

    walk("/")
    directories.sort()
    files.sort(key=lambda item: item["path"])
    skipped.sort(key=lambda item: item["path"])
    return {
        "directories": directories,
        "files": files,
        "skipped": skipped,
        "total_bytes": total_bytes,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("url", help="device base URL, for example http://192.168.1.54")
    parser.add_argument(
        "--output",
        help="backup directory (default: ~/esp-claw-backups/<host>-<timestamp>)",
    )
    parser.add_argument(
        "--exclude",
        action="append",
        default=[],
        metavar="PATH",
        help="device path to exclude; repeatable (directories exclude their subtree)",
    )
    parser.add_argument(
        "--include-credentials",
        action="store_true",
        help=f"include {CREDENTIALS_PATH} in the backup (keep the backup private)",
    )
    args = parser.parse_args()

    try:
        device = HttpDevice(args.url)
        now = datetime.now().astimezone()

        exclude_rules: list[tuple[str, str]] = []
        if not args.include_credentials:
            exclude_rules.append((CREDENTIALS_PATH, "CRM credentials excluded; use --include-credentials to include"))
        for raw_path in args.exclude:
            try:
                normalized = normalize_device_path(raw_path)
            except ValueError as error:
                raise BackupError(str(error)) from error
            exclude_rules.append((normalized, "excluded by --exclude"))

        output = make_output_directory(args, args.url, now, args.include_credentials)

        try:
            status = device.get_json("/api/status")
        except Exception as error:
            status = None
            print(f"warning: could not read /api/status: {error}", file=sys.stderr)

        collected = collect_backup(device, output, exclude_rules, args.include_credentials)
        manifest = {
            "schema_version": MANIFEST_SCHEMA,
            "created_at": now.isoformat(timespec="seconds"),
            "device_url": device.base,
            "storage_root": "/",
            "include_credentials": bool(args.include_credentials),
            "exclude_paths": [rule[0] for rule in exclude_rules],
            "device_status": status,
            "directories": collected["directories"],
            "files": collected["files"],
            "skipped": collected["skipped"],
            "summary": {
                "file_count": len(collected["files"]),
                "directory_count": len(collected["directories"]),
                "total_bytes": collected["total_bytes"],
                "skipped_count": len(collected["skipped"]),
            },
        }
        manifest_path = output / "manifest.json"
        manifest_path.write_text(
            json.dumps(manifest, ensure_ascii=False, indent=2) + "\n",
            encoding="utf-8",
        )

        print(f"backup completed: {output}")
        print(f"files: {len(collected['files'])}, directories: {len(collected['directories'])}, "
              f"bytes: {collected['total_bytes']}, skipped: {len(collected['skipped'])}")
        for item in collected["skipped"]:
            print(f"skipped {item['path']}: {item['reason']}")
        if args.include_credentials:
            print("warning: backup includes device credentials; keep it private and outside Git",
                  file=sys.stderr)
        return 0
    except KeyboardInterrupt:
        print("backup interrupted", file=sys.stderr)
        return 130
    except (BackupError, OSError, ValueError) as error:
        print(f"backup failed: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
