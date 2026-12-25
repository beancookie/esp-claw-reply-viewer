# CRM MCP Skill (device-side read-only queries)

[English](README.md) | [简体中文](README.zh-CN.md)

`crm_mcp/` is an ESP-Claw DATA Skill that lets the on-device Agent call the
read-only business tools exposed by the CRM (`saas-admin`) remote MCP service.
The skill runs `scripts/crm_call.lua` through `lua_exec`; the script logs in
internally and injects `authorization` into the selected tool, so neither the
Agent nor the user needs to see the token or plaintext password.

## Firmware requirements

The device firmware in this project does not include `mcp_client`, but it
provides the generic `http`, `json`, `storage` and `skill` modules.
`crm_call.lua` implements the minimal MCP Streamable HTTP flow (HTTPS, SSE and
`Mcp-Session-Id`) with the `http` module, so no firmware rebuild is required.

The device must have:

- `http`, `json`, `storage` and `skill` listed by `runtime.modules()`.
- DNS/TLS access to `https://saas-gateway.zhgcloud.com`.
- `search_http_allowlist` allowing that host (currently `*` on the device;
  otherwise requests fail with `host_denied`).

## Local OpenCode remote MCP

The local OpenCode global configuration now includes the remote MCP server
`crm-ext-mcp`. The relevant `~/.config/opencode/opencode.json` fragment is:

```json
{
  "mcp": {
    "servers": {
      "crm-ext-mcp": {
        "type": "remote",
        "url": "https://saas-gateway.zhgcloud.com/crm-ext-mcp/mcp",
        "oauth": false,
        "protocol": "legacy"
      }
    }
  }
}
```

It can also be added from the CLI:

```bash
opencode mcp add crm-ext-mcp --global --url https://saas-gateway.zhgcloud.com/crm-ext-mcp/mcp
opencode mcp list
```

This MCP server does not use OAuth. For a CRM query, first ask the Agent to
call the `login` tool (`phone`, `password`; optional `code`), then pass the
returned `authorization` to the read-only business tool. The server keeps no
login state, so every query needs `login`. Never display `authorization` or the
plaintext password to the user, and never write them into source code or Git.

## Installing and configuring the device Skill

Credentials live only in the device-local DATA file
`<DATA>/crm_ext_mcp/credentials.json` (normally
`/fatfs/crm_ext_mcp/credentials.json`):

```json
{
  "phone": "11-digit CRM admin phone number",
  "password": "CRM login password"
}
```

`code` is an optional string field. Do not put a real credentials file in the
repository.

Run from the repository root:

```bash
python deploy/crm_skill_deploy.py http://<device-ip> --credentials <local-credentials-json>
python deploy/crm_skill_deploy.py http://<device-ip> --status
python deploy/crm_skill_deploy.py http://<device-ip> --verify
```

- Run the first command for the initial install or to update the skill files.
  Omit `--credentials` to update only the skill files and leave existing
  device credentials untouched.
- The deploy script uploads files through the port-80 HTTP control plane,
  creates `/skills/crm_mcp/` and calls `skill.publish("crm_mcp")` to refresh
  the Skill registry.
- `--status` reports file/module/credential presence without reading
  credential contents.
- `--verify` performs one read-only `current_admin` call and prints no business
  data or secrets.
- Temporary automation rules, schedules, helper scripts and result files are
  removed automatically. Existing `reply_viewer` data, router rules and other
  files are preserved.
- Credential contents are never printed to the CLI or written to the
  repository. Upload uses the LAN HTTP control plane, so use this only on a
  trusted LAN and restrict access to the device HTTP plane.

## Using it on the device

After publishing, the Agent can run the script via `lua_exec` when the user asks
for CRM business data:

```json
{"path":"{CUR_SKILL_DIR}/scripts/crm_call.lua","args":{"tool":"list_contracts","arguments":{"page":1,"per_page":5}},"timeout_ms":60000}
```

To list the current admin's in-progress issue work orders, use the local
convenience tool `list_my_issue_work_orders` (it looks up `current_admin` and
sets `params.handler_name` to the numeric admin ID and `params.state` to
`"handling"` automatically):

```json
{"path":"{CUR_SKILL_DIR}/scripts/crm_call.lua","args":{"tool":"list_my_issue_work_orders","arguments":{"page":1,"per_page":5}},"timeout_ms":60000}
```

For `list_issue_work_orders`, `params.handler_name` must be the numeric CRM
admin ID (for example `116`), not a display name or `handlers[].id`. The script
also maps `"me"`, `"self"`, `"我"`, `"自己"` and the current admin's nickname to
that numeric ID, and rejects other non-numeric names with `invalid_argument`.

The script:

1. Reads device credentials and opens an MCP session.
2. Calls `login` to obtain the `authorization` needed for this call.
3. Calls exactly one of 91 allowlisted read-only business tools (plus the local
   `list_my_issue_work_orders` wrapper) and overwrites any caller-supplied
   `authorization`; direct calls to `login` are rejected.
4. Recursively redacts passwords, tokens, `authorization` and similar fields
   from responses and errors.
5. Returns `{ "ok": true, "tool": "...", "data": ... }`, or
   `nil, { "code": "...", "message": "..." }` on failure.

The full list of read-only tools, arguments, pagination guidance and security
rules is in [SKILL.md](SKILL.md).

## Limits and error handling

- Each call makes two remote MCP requests (`login` + the target tool);
  `list_my_issue_work_orders` and `handler_name` name resolution add one
  `current_admin` call (three requests total). Each HTTP request has a 25-second
  timeout; set `lua_exec.timeout_ms` to `60000`.
- The device HTTP response cap is 96 KiB and the final result cap is 48 KiB.
  Prefer small `per_page` values (start with 2 to 5, at most 10) for list
  queries. On `response_too_large` or `result_too_large`, narrow the query or
  reduce the page size instead of retrying unchanged.
- Common error codes: `credentials_missing`, `invalid_credentials`,
  `login_failed`, `remote_error`, `response_too_large`, `result_too_large`,
  `timeout`, `transport_error`, `host_denied`.
