# CRM MCP Skill（设备端只读查询）

[English](README.md) | [简体中文](README.zh-CN.md)

`crm_mcp/` 是 ESP-Claw 的 DATA Skill，用于让设备上的 Agent 按需调用 CRM
（`saas-admin`）远程 MCP 服务的只读业务工具。Skill 会通过
`lua_exec` 执行 `scripts/crm_call.lua`，脚本自动完成登录并把
`authorization` 注入目标工具；Agent 和用户都不会接触 Token 或明文密码。

## 适用固件

当前项目设备固件没有编入 `mcp_client`，但包含通用的 `http`、`json`、
`storage` 和 `skill` 模块。`crm_call.lua` 使用 `http` 模块实现 MCP
Streamable HTTP（HTTPS + SSE + `Mcp-Session-Id`）的最小调用流程，因此无需重编译固件。

设备需满足：

- `runtime.modules()` 中存在 `http`、`json`、`storage`、`skill`。
- 设备可通过 DNS/TLS 访问 `https://saas-gateway.zhgcloud.com`。
- `search_http_allowlist` 允许该域名（当前设备为 `*`；否则会返回 `host_denied`）。

## 本地 OpenCode 远程 MCP

本地 OpenCode 已添加远程 MCP `crm-ext-mcp`。对应的配置片段位于
`~/.config/opencode/opencode.json`：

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

也可通过 CLI 创建：

```bash
opencode mcp add crm-ext-mcp --global --url https://saas-gateway.zhgcloud.com/crm-ext-mcp/mcp
opencode mcp list
```

该 MCP 不使用 OAuth。需要查询 CRM 时，先在对话中让 Agent 调用 `login`
工具（参数 `phone`、`password`；`code` 可选），再把返回的
`authorization` 传给只读业务工具。服务端不保存登录态，所以每次查询都需要
`login`。严禁把 `authorization` 或明文密码展示给用户、写入源码或提交到仓库。

## 安装与配置设备端 Skill

凭据只保存在设备本地的 `<DATA>/crm_ext_mcp/credentials.json`（通常为
`/fatfs/crm_ext_mcp/credentials.json`），内容格式：

```json
{
  "phone": "11 位 CRM 管理员手机号",
  "password": "CRM 登录密码"
}
```

`code` 为可选字符串字段。不要把真实凭据文件放进仓库。

在仓库根目录执行：

```bash
python deploy/crm_skill_deploy.py http://<device-ip> --credentials <本地凭据文件路径>
python deploy/crm_skill_deploy.py http://<device-ip> --status
python deploy/crm_skill_deploy.py http://<device-ip> --verify
```

- 首次部署或更新 Skill 文件时运行第一条命令；`--credentials` 可省略，此时只更新
  设备上的 Skill 文件而不改动已有凭据。
- 部署脚本通过端口 80 的 HTTP 控制面上传文件，创建
  `/skills/crm_mcp/` 并调用 `skill.publish("crm_mcp")` 刷新 Skill 注册表。
- `--status` 只输出文件、模块和凭据是否存在，不读取凭据内容。
- `--verify` 执行一次只读 `current_admin` 验证调用，输出不含业务数据或密钥。
- 临时自动化规则、调度任务、辅助脚本和结果文件都会自动清理；现有
  `reply_viewer` 数据、路由器规则和其他文件不会被改动。
- 凭据内容不会显示在命令行输出或仓库中。上传通过局域网 HTTP 控制面完成，
  请仅在可信局域网中使用并限制设备 HTTP 控制面的访问。

## 设备端使用方式

Skill 发布后，Agent 可在用户询问 CRM 业务数据时通过 `lua_exec` 运行：

```json
{"path":"{CUR_SKILL_DIR}/scripts/crm_call.lua","args":{"tool":"list_contracts","arguments":{"page":1,"per_page":5}},"timeout_ms":60000}
```

查询当前管理员正在处理的问题工单时，优先使用本地扩展工具
`list_my_issue_work_orders`（脚本会自动查询 `current_admin`，并把
`params.handler_name` 设为当前管理员数字 ID、`params.state` 设为 `"handling"`）：

```json
{"path":"{CUR_SKILL_DIR}/scripts/crm_call.lua","args":{"tool":"list_my_issue_work_orders","arguments":{"page":1,"per_page":5}},"timeout_ms":60000}
```

直接调用 `list_issue_work_orders` 时，`params.handler_name` 必须是 CRM 管理员数字
ID（例如 `116`），不能传姓名或 `handlers[].id`。脚本也会把 `"me"`、`"self"`、
`"我"`、`"自己"` 和当前管理员昵称映射为数字 ID，其他非数字姓名会返回
`invalid_argument`。

脚本会：

1. 从设备 DATA 文件读取凭据并建立 MCP 会话。
2. 调用 `login` 获取本次会话所需的 `authorization`。
3. 只调用白名单中的 91 个只读业务工具之一（以及本地扩展
   `list_my_issue_work_orders`），并覆盖调用方传入的 `authorization`；直接调用
   `login` 会被拒绝。
4. 递归脱敏响应和错误中的密码、Token、`authorization` 等敏感字段。
5. 返回 `{ "ok": true, "tool": "...", "data": ... }`；失败时返回
   `nil, { "code": "...", "message": "..." }`。

所有可用只读工具、参数、分页建议和安全规则都在 [SKILL.md](SKILL.md) 中。

## 限制与错误处理

- 每次调用内部会发两次远程 MCP 请求（`login` + 目标工具）；使用
  `list_my_issue_work_orders` 或按姓名解析 `handler_name` 时会增加一次
  `current_admin` 请求（共三次）。单次 HTTP 请求超时为 25 秒，`lua_exec` 建议设置
  `timeout_ms` 为 `60000`。
- 设备端 HTTP 响应体上限为 96 KiB，最终结果上限为 48 KiB。列表查询建议使用较小的
  `per_page`（从 2 到 5 开始，不要超过 10）；遇到 `response_too_large` 或 `result_too_large`
  时缩小查询范围或减少每页条数，不要原样重试。
- 常见错误码：`credentials_missing`、`invalid_credentials`、`login_failed`、
  `remote_error`、`response_too_large`、`result_too_large`、`timeout`、
  `transport_error`、`host_denied`。
