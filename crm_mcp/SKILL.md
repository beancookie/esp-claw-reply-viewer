---
{
  "name": "crm_mcp",
  "description": "查询 CRM（saas-admin）的租户、机械、终端、合同、回款、工单、报表等只读业务数据。当用户询问 CRM 数据或业务统计时使用；需要设备本地已配置 CRM 管理员凭据。"
}
---

# CRM 只读查询

通过设备端 Lua 脚本访问 CRM MCP 服务。脚本依赖固件已有的 `http`、`json`、`storage` Lua 模块，不要求固件编入 `mcp_client`。每次调用都会在脚本内部完成 `login`，将返回的 `authorization` 自动注入目标只读工具，并在返回或报错前清除敏感信息；服务端不保存登录态。

## 调用方式

使用 `lua_exec` 执行 `{CUR_SKILL_DIR}/scripts/crm_call.lua`，`path`、`args`、`timeout_ms` 是顶层同级字段。**不要在 `args` 里传 `phone`、`password` 或 `authorization`，也不要单独调用 `login`。**

```json
{"path":"{CUR_SKILL_DIR}/scripts/crm_call.lua","args":{"tool":"list_contracts","arguments":{"page":1,"per_page":5}},"timeout_ms":60000}
```

带额外查询条件时，把已知直接参数放在 `arguments`，其余页面筛选参数放在 `arguments.params` 对象中：

```json
{"path":"{CUR_SKILL_DIR}/scripts/crm_call.lua","args":{"tool":"list_tenants","arguments":{"page":1,"per_page":5,"keyword":"","params":{}}},"timeout_ms":60000}
```

### 参数

- `tool`（必填）：下方工具目录中的只读工具名（含本地扩展 `list_my_issue_work_orders`）；脚本拒绝 `login` 和未列出的工具。
- `arguments`（可选）：传给目标工具的 JSON 对象，不含 `authorization`；脚本会覆盖任何同名值。
- `timeout_ms`（`lua_exec` 顶层字段）：建议 `60000`。脚本内每次网络请求最多等待 25 秒；普通查询约 2–4 次请求。

## 查询“我正在处理的工单”

优先使用本地扩展工具 `list_my_issue_work_orders`，一次调用完成“获取当前管理员 ID + 按处理人和状态筛选”：

```json
{"path":"{CUR_SKILL_DIR}/scripts/crm_call.lua","args":{"tool":"list_my_issue_work_orders","arguments":{"page":1,"per_page":5}},"timeout_ms":60000}
```

脚本会自动调用 `current_admin` 获取当前管理员 `id`，再调用 `list_issue_work_orders`，强制使用 `params.handler_name=<管理员ID>` 和 `params.state="handling"`，返回 `ok`、`tool`、`admin_id` 和 `data`。

也可以直接调用 `list_issue_work_orders`：

1. 先调用 `current_admin`，读取 `data.data.XCmdrResult.id`；
2. 再传 `arguments: {"page":1,"per_page":5,"params":{"handler_name":116,"state":"handling"}}`。

关键规则：

- **`handler_name` 必须是 CRM 管理员数字 ID**（例如鲁众为 `116`），不是姓名、手机号，也不是 `handlers[].id`。传姓名通常不会匹配到记录。
- 不要用 `handler_id`，服务端会忽略它。
- 如果 `handler_name` 传 `"me"`、`"self"`、`"我"`、`"自己"` 或当前管理员的昵称（如 `"鲁众"`），脚本会自动替换为当前管理员数字 ID；其他非数字姓名会返回 `invalid_argument`。
- `params.state` 常用值：`handling`（处理中）、`completed`（已完成）、`paused`（已暂停）、`waiting`（待处理）、`undistributed`（未分配）。
- 按处理人查询请直接使用上述参数，**不要**逐页拉取全部工单后在本地过滤。
- `params.number` 可用于按工单号精确查询。

### 返回与分页

成功时返回 `{ "ok": true, "tool": "<工具名>", "data": <CRM 返回内容> }`（`list_my_issue_work_orders` 还会包含 `admin_id`）；业务失败时返回 `nil, { "code": "...", "message": "..." }`，请直接向用户报告实际错误。

- 分页工具的 `page` 从 1 开始，优先使用较小的 `per_page`（建议从 2 到 5 开始，不要超过 10），避免触发设备响应上限。
- 设备端 HTTP 响应上限为 96 KiB，最终返回结果上限为 48 KiB。遇到 `response_too_large` 或 `result_too_large` 时，减小 `per_page`、缩小时间范围或增加筛选条件后重试，不要原样重试。
- 遇到 `timeout` 或 `transport_error` 时先检查设备网络，再决定是否重试；不要盲目连续重放。
- 遇到 `credentials_missing` 时提示用户通过 `deploy/crm_skill_deploy.py --credentials <json-file>` 在设备上配置凭据，不要在对话中索要或回显密码。

## 安全与环境

- 凭据只存放在设备可写 DATA 目录的 `crm_ext_mcp/credentials.json`；不得写入仓库、日志或回复内容。
- 严禁向用户展示、复述或回传 `authorization`、Token、密码或登录接口原始响应。脚本不会返回登录响应，并在输出前递归脱敏相关字段和字符串。
- 只允许只读查询工具；脚本仅发送到固定 HTTPS 端点 `https://saas-gateway.zhgcloud.com/crm-ext-mcp/mcp`。
- 设备的 `search_http_allowlist` 必须允许 `saas-gateway.zhgcloud.com`（当前配置为 `*`）。若被拒绝会返回 `host_denied`。
- 部署方式：在仓库根目录执行 `python deploy/crm_skill_deploy.py http://<device-ip> --credentials <本地凭据JSON路径>`，需要时再运行 `python deploy/crm_skill_deploy.py http://<device-ip> --verify`。凭据 JSON 至少包含字符串字段 `phone` 和 `password`，可选 `code`。

## 工具目录

共 91 个只读业务工具，另有 1 个脚本本地扩展工具。参数名后的 `*` 表示必填，`?` 表示可选；所有工具的 `authorization` 均由脚本注入，不在参数列表中列出。

- `list_my_issue_work_orders`(page?, per_page?, params?)：本地扩展工具，查询当前登录管理员正在处理的问题工单；脚本自动将 `params.handler_name` 设为当前管理员数字 ID、`params.state` 设为 `"handling"` 后调用 `list_issue_work_orders`。

- `get_workbench_receive_money`(params?)：查询工作台回款金额统计。对应菜单「首页 / 工作台」GET /workbench/receive-money。
- `get_workbench_unreceive_money`(params?)：查询工作台未回款金额统计。对应菜单「首页 / 工作台」GET /workbench/un-receive-money。
- `get_workbench_delivery_money`(params?)：查询工作台发货金额统计。对应菜单「首页 / 工作台」GET /workbench/delivery-money。
- `get_workbench_contract_number`(params?)：查询工作台合同数量统计。对应菜单「首页 / 工作台」GET /workbench/contract-number。
- `get_workbench_latest_monthly_report`(params?)：查询工作台最新月报。对应菜单「首页 / 工作台」GET /workbench/monthly-reports/latest。
- `list_approval_center`(page?, per_page?, params?)：查询审批中心列表。对应菜单「首页 / 审批中心」GET /approval-center/list。
- `get_approval_center_statistic`(params?)：查询审批中心分类统计。对应菜单「首页 / 审批中心」GET /approval-center/statistic。
- `get_new_tenant_monthly_stat`(year*)：查询年度新增租户月度统计。对应菜单「首页 / 统计 / 联网趋势」GET /statistics-screen/new-tenant-monthly/{year}。
- `get_new_machine_monthly_stat`(year*)：查询年度新增机械月度统计。对应菜单「首页 / 统计 / 联网趋势」GET /statistics-screen/new-machine-monthly/{year}。
- `list_tenants`(page?, per_page?, keyword?, params?)：查询租户列表（含设备租户筛选）。对应菜单「租户 / 租户管理 / 租户列表」GET /tenants。
- `get_tenant_detail`(tenant_id*)：查询租户详情。对应菜单「租户 / 租户管理 / 租户列表」GET /tenants/{id}。
- `list_tenant_users`(tenant_id*, page?, per_page?, params?)：查询指定租户的成员/用户列表。对应菜单「租户 / 租户管理 / 租户列表」GET /tenants/{id}/users。
- `list_tenant_roles`(tenant_id*)：查询指定租户的角色列表。对应菜单「租户 / 租户管理 / 租户列表」GET /tenants/{id}/roles。
- `list_tenant_options`(keyword?, params?)：查询租户下拉选项。对应菜单「租户 / 租户管理 / 租户列表」GET /tenants/select。
- `list_tenant_access_records`(page?, per_page?, params?)：查询租户访问记录。对应菜单「租户 / 租户管理 / 租户访问记录」GET /tenants/access-records/list。
- `list_authorize_applications`(page?, per_page?, params?)：查询租户授权访问申请列表。对应菜单「租户 / 租户管理 / 租户访问记录」GET /authorize/list。
- `list_refuel_records`(page?, per_page?, params?)：查询加油记录。对应菜单「租户 / 消息管理 / 加油记录」GET /refuel-record。
- `list_fuel_alarms`(page?, per_page?, params?)：查询油量异常记录。对应菜单「租户 / 消息管理 / 油量异常」GET /fuel-alarms。
- `list_hardware_tool_logs`(page?, per_page?, params?)：查询硬件助手操作日志。对应菜单「租户 / 消息管理 / 操作日志(硬件助手)」GET /hardware-tools/call-event-records。
- `list_machines`(page?, per_page?, keyword?, params?)：查询机械列表。对应菜单「机械 / 机械 / 机械列表」GET /machines。
- `get_machine_detail`(machine_id*)：查询机械详情。对应菜单「机械 / 机械 / 机械列表」GET /machines/{id}。
- `list_machine_info`(page?, per_page?, params?)：查询机械信息库列表。对应菜单「机械 / 机械 / 机械列表」GET /machine-info/list。
- `list_ships`(page?, per_page?, keyword?, params?)：查询船舶列表。对应菜单「机械 / 机械 / 船舶列表」GET /shipping/list。
- `get_ship_detail`(ship_id*)：查询船舶详情。对应菜单「机械 / 机械 / 船舶列表」GET /shipping/{id}。
- `list_machine_categories`(params?)：查询机械分类树。对应菜单「机械 / 设置 / 机械分类」GET /rest/categories/web-tree。
- `list_machine_brands`(params?)：查询机械品牌列表。对应菜单「机械 / 设置 / 机械品牌」GET /rest/brands。
- `list_machine_models`(page?, per_page?, params?)：查询机械型号列表。对应菜单「机械 / 设置 / 机械型号」GET /rest/models。
- `list_devices`(page?, per_page?, params?)：查询终端列表。对应菜单「硬件 / 终端 / 终端列表」GET /devices。
- `get_device_detail`(device_id*)：查询终端详情。对应菜单「硬件 / 终端 / 终端列表」GET /devices/{id}。
- `list_device_bind_records`(page?, per_page?, params?)：查询终端绑定记录。对应菜单「硬件 / 终端 / 终端列表」GET /devices/bind-records。
- `list_pending_store_devices`(page?, per_page?, params?)：查询待入库终端。对应菜单「硬件 / 终端 / 待入库终端」GET /devices/to-be-warehoused。
- `list_sensors`(page?, per_page?, params?)：查询传感器列表。对应菜单「硬件 / 传感器 / 传感器列表」GET /sensors。
- `list_pending_store_sensors`(page?, per_page?, params?)：查询待入库传感器。对应菜单「硬件 / 传感器 / 待入库传感器」GET /sensors/to-be-warehoused。
- `list_inbound_orders`(page?, per_page?, params?)：查询生产入库通知单。对应菜单「硬件 / 出入库 / 生产入库通知单」GET /inbound-order。
- `list_device_inbound_records`(page?, per_page?, params?)：查询终端入库流水。对应菜单「硬件 / 出入库 / 终端入库流水」GET /inbound-order-record/device。
- `list_sensor_inbound_records`(page?, per_page?, params?)：查询传感器入库流水。对应菜单「硬件 / 出入库 / 传感器入库流水」GET /inbound-order-record/sensor。
- `list_warehouses`(page?, per_page?, params?)：查询仓库设置列表。对应菜单「硬件 / 设置 / 仓库设置」GET /web/warehouse。
- `list_accessories`(page?, per_page?, params?)：查询配件管理列表。对应菜单「硬件 / 设置 / 配件管理」GET /accessory/list。
- `list_complete_machine_boms`(page?, per_page?, params?)：查询整机 BOM 列表。对应菜单「硬件 / BOM管理 / 整机BOM」GET /complete-machine-bom/list。
- `get_finished_products_report`(params?)：查询成品收发存报表。对应菜单「硬件 / 仓库管理报表 / 成品收发存报表」GET /hardware/received-dispatched-in-stock/report。
- `list_clients`(page?, per_page?, keyword?, params?)：查询客户列表。对应菜单「营销 / 客户管理 / 客户列表」GET /client。
- `list_certified_clients`(page?, per_page?, params?)：查询认证客户列表。对应菜单「营销 / 客户管理 / 认证客户」GET /client/certified。
- `list_clue_pool`(page?, per_page?, params?)：查询线索池列表。对应菜单「营销 / 线索管理 / 线索池」GET /admin-clue-pool。
- `list_pending_assign_clue_pool`(page?, per_page?, params?)：查询待分配线索池。对应菜单「营销 / 线索管理 / 待分配线索池」GET /admin-to-be-assigned-clue-pool。
- `list_contracts`(page?, per_page?, params?)：查询合同列表。对应菜单「营销 / 合同管理 / 合同列表」GET /admin-contract/list。
- `get_contract_detail`(contract_id*)：查询合同详情。对应菜单「营销 / 合同管理 / 合同列表」GET /admin-contract/{id}。
- `get_contract_money_info`(params?)：查询合同金额汇总统计。对应菜单「营销 / 合同管理 / 合同列表」GET /contract/contract-money-info。
- `list_contract_distribution`(page?, per_page?, params?)：查询合同业绩分布。对应菜单「营销 / 合同管理 / 合同业绩查询」GET /admin-contract/get-distribution。
- `list_delivery_distribution`(page?, per_page?, params?)：查询发货业绩分布。对应菜单「营销 / 合同管理 / 发货业绩查询」GET /admin-contract/delivery-list-distribution。
- `list_receive_distribution`(page?, per_page?, params?)：查询回款业绩分布。对应菜单「营销 / 合同管理 / 回款业绩查询」GET /admin-contract/receive-list-distribution。
- `list_delivery_details`(page?, per_page?, params?)：查询发货明细。对应菜单「营销 / 合同管理 / 发货明细」GET /contract-delivery-product-detail。
- `list_invoice_details`(page?, per_page?, params?)：查询开票明细。对应菜单「营销 / 合同管理 / 开票明细」GET /invoice/get-invoice-detail-list。
- `list_bad_debts`(page?, per_page?, params?)：查询坏账明细。对应菜单「营销 / 合同管理 / 坏账明细」GET /bad-debt/list。
- `list_issue_work_orders`(page?, per_page?, params?)：查询问题工单列表。对应菜单「营销 / 工单管理 / 问题工单」GET /web/work-orders。
- `list_delivery_work_orders`(page?, per_page?, params?)：查询发货工单列表。对应菜单「营销 / 工单管理 / 发货工单」GET /web/delivery-work-orders。
- `list_invoice_work_orders`(page?, per_page?, params?)：查询开票工单列表。对应菜单「营销 / 工单管理 / 开票工单」GET /web/invoice-work-orders。
- `list_parts_purchase_work_orders`(page?, per_page?, params?)：查询配件采购工单。对应菜单「营销 / 工单管理 / 配件采购工单」GET /web/parts-purchasing-work-orders。
- `list_material_work_orders`(page?, per_page?, params?)：查询物资领用工单。对应菜单「营销 / 工单管理 / 物资领用工单」GET /web/material-work-orders。
- `list_visit_signs`(page?, per_page?, params?)：查询拜访签到记录。对应菜单「营销 / 日常工作 / 拜访签到」GET /visit-sign。
- `list_work_logs`(page?, per_page?, params?)：查询工作日志列表。对应菜单「营销 / 日常工作 / 工作日志」GET /v1/work-logs。
- `list_wechat_h5_users`(page?, per_page?, params?)：查询 H5 名片列表。对应菜单「营销 / H5宣传页 / H5名片列表」GET /wechat-h5/user。
- `list_wechat_h5_share_records`(page?, per_page?, params?)：查询 H5 分享记录。对应菜单「营销 / H5宣传页 / H5分享记录」GET /wechat-h5/wechat-record。
- `get_clue_area_statistics`(params?)：查询线索区域分析统计。对应菜单「营销 / 统计报表 / 线索区域分析」GET /clue-pool-statistic/list-show。
- `get_business_performance_weekly`(params?)：查询经营业绩周报统计。对应菜单「营销 / 统计报表 / 经营业绩报表」GET /business-performance/weekly。
- `get_visit_sign_statistics`(params?)：查询拜访签到汇总统计。对应菜单「营销 / 统计报表 / 拜访签到统计」GET /visit-sign-report/total-count。
- `list_device_service_fees`(page?, per_page?, params?)：查询终端服务费列表。对应菜单「服务 / 终端服务费 / 终端服务费」GET /web/device-service-fee。
- `list_device_renew_logs`(page?, per_page?, params?)：查询终端续费日志。对应菜单「服务 / 终端服务费 / 续费日志」GET /web/renew-log。
- `get_customer_success_client_stat`(params?)：查询客户成功数据分析（客户维度）。对应菜单「服务 / 数据分析 / 客户成功数据分析」GET /customer-success-client-stat。
- `get_customer_success_tenant_stat`(params?)：查询客户成功数据分析（租户维度）。对应菜单「服务 / 数据分析 / 客户成功数据分析」GET /customer-success-tenant-stat。
- `list_time_sharing_policies`(page?, per_page?, params?)：查询分时保险记录。对应菜单「服务 / 分时保险 / 保险记录」GET /web/time-sharing/policy。
- `list_device_abnormals`(page?, per_page?, params?)：查询终端异常报表。对应菜单「报表 / 报表 / 终端异常」GET /devices-abnormal。
- `list_sensor_abnormals`(page?, per_page?, params?)：查询传感器异常报表。对应菜单「报表 / 报表 / 传感器异常」GET /sensors-abnormal。
- `list_custom_sql_reports`(page?, per_page?, params?)：查询自定义 SQL 报表列表。对应菜单「报表 / 自定义报表 / 自定义报表查询」GET /custom-sql。
- `execute_custom_sql_report`(report_id*, params?)：执行指定自定义 SQL 只读查询。对应菜单「报表 / 自定义报表 / 自定义报表查询」GET /custom-sql/execution/{id}。
- `current_admin`(无额外参数)：查询当前登录 CRM 管理员信息、角色与权限。GET /admin/info。
- `list_admins`(page?, per_page?, keyword?, params?)：查询用户管理（管理员列表）。对应菜单「设置 / 系统设置 / 用户管理」GET /admins。
- `list_roles`(无额外参数)：查询角色列表。对应菜单「设置 / 系统设置 / 角色管理」GET /roles。
- `list_roles_with_permissions`(无额外参数)：查询角色及权限详情列表。对应菜单「设置 / 系统设置 / 角色管理」GET /roles/permissions。
- `list_permission_tree`(无额外参数)：查询 CRM 角色管理 4 级权限树结构。对应菜单「设置 / 系统设置 / 角色管理」GET /permission-structure。
- `list_payment_schemes`(page?, per_page?, params?)：查询软件套餐列表。对应菜单「设置 / 行业化配置 / 软件套餐」GET /payment-schemes。
- `list_tenant_schemes`(page?, per_page?, params?)：查询租户套餐列表。对应菜单「设置 / 行业化配置 / 租户套餐」GET /tenant-schemes。
- `list_brand_sub_systems`(params?)：查询行业化子系统配置。对应菜单「设置 / 行业化配置 / 子系统」GET /industry-config/brand-sub-systems。
- `list_api_route_groups`(params?)：查询开放接口分类列表。对应菜单「设置 / 接口管理 / 接口分类」GET /route-groups。
- `list_api_routes`(page?, per_page?, params?)：查询开放接口列表。对应菜单「设置 / 接口管理 / 接口列表」GET /routes。
- `list_algorithm_versions`(page?, per_page?, params?)：查询算法版本列表。对应菜单「设置 / 算法参数设置 / 算法版本」GET /web/algorithm-version。
- `list_algorithm_time_zones`(params?)：查询算法时区配置列表。对应菜单「设置 / 算法参数设置 / 时区配置」GET /web/algorithm-time-zone/list。
- `list_scenes`(params?)：查询场景配置列表。对应菜单「设置 / 算法参数设置 / 场景配置」GET /scene-config/scenes。
- `list_common_questions`(page?, per_page?, params?)：查询常见问题列表。对应菜单「设置 / 常见问题设置」GET /common-question。
- `list_crm_custom_reports`(status?, keyword?)：查询 CRM 定制报表管理列表。对应菜单「定制报表 / 报表管理」GET /crm-custom-reports。
- `list_my_crm_custom_reports`(无额外参数)：查询当前管理员有权访问的 CRM 定制报表页面。对应菜单「定制报表」GET /crm-custom-reports/my-pages。
- `crm_readonly_get`(path*, query?)：通用只读 GET 探测：查询任意未单独封装的 CRM 只读接口（仅限 GET，禁止敏感路径）。
