# DataNexa 本机插件 HTTP API

[OpenAPI 3.1 契约](plugin-api.openapi.yaml)定义 `/plugin-api` 下的接口。它与 Agent 和 SDK 无关：任何能调用本机 HTTP 并安全保存凭据的原生插件都可以接入，不需要支持 MCP 协议，也不需要修改 Agent 宿主项目。

## 启用监听

DataNexa 启动时在 `127.0.0.1` 监听 HTTP（支持 HTTP Keep-Alive 连接复用与空闲自动回收），无需证书或环境变量。端口见 **设置 → 常规 → 服务策略 → 插件服务监听端口**，默认 `17432`；已有 MCP 使用 `17432` 的旧配置默认使用 `17433`。两个服务的端口必须不同。保存新端口时先尝试绑定；若端口被占用，则保留原配置和监听。

插件只要求地址和端口时，填 `http://127.0.0.1:<port>`；要求 API 基础 URL 时，填 `http://127.0.0.1:<port>/plugin-api`。状态探针为 `GET /plugin-api/status`。接口仅限本机，不得经代理转发或暴露到局域网。

## 接入及权限生命周期

1. 请求 `GET /plugin-api/status` 和 `GET /plugin-api/compatibility`；仅在状态为 `ready` 且版本兼容时继续。可通过 `revisions_by_major` 与 `protocol_features` 判断服务端支持的扩展能力。
2. 重连时复用已保存的 Bearer，调用 `GET /plugin-api/v1/status`；返回 `200` 就继续使用，不要重新申请。可在到期前调用 `POST /plugin-api/v1/grant/renew` 顺延 90 天有效期；用户在插件侧主动断开时应调用 `POST /plugin-api/v1/grant/revoke` 立即销毁凭据并清理在途写入。网络错误、`429` 和 `503` 不表示凭据失效；`401` 停止自动调用，由用户主动重新连接，不在后台连续提交申请。首次连接或用户主动重新授权时用 `POST /plugin-api/v1/authorizations` 提交申请，DataNexa 弹出 60 秒原生窗口。在允许之后，同一申请的插件可按规范轮询、领取，在本机安全存储保存凭据后再激活。插件令牌不等于 MCP 访问令牌。
3. 用 `GET /plugin-api/v1/tools` 决定展示哪些工具；数据库菜单直接使用 `GET /plugin-api/v1/connections`（含每个连接的 `effective_capabilities`）。发现结果不是授权证明，每次调用仍要通过服务端检查。
4. 在 DataNexa「访问控制 → 插件授权」可启停插件授权、管理数据库/工具/自身日志权限或删除授权。若插件在窗口期内连续触发策略拒绝达到阈值，自动熔断器会将其暂停并在桌面发出告警。新增、修改、删除授权在既有「受控写入」按连接设置，默认全关。实际写入还需通过现有原生逐笔审批。

同一次授权申请遇到网络重试时，应重用原 `client_request_id` 与 `poll_verifier`；服务端在申请保留期内返回原回执，不重复弹窗。`plugin_id` 和显示名称由客户端申报，不能用它们自动覆盖或认领已有授权。

## 相比 MCP 的插件增强能力

- **跨表目录检索与批量列结构快照**：
  - `GET /plugin-api/v1/connections/{id}/catalog?q=<keyword>&include_columns=true&limit=100`：单次请求按表名/Schema/列名模糊检索或拉取完整补全索引（`include_columns=true` 需同时具备 `schema.read` 与 `tables.describe` 权限），避免 IDE 补全与表树展开时的 N+1 请求。
  - `POST /plugin-api/v1/connections/{id}/tables/batch-describe`：一次查询最多 50 张表的列结构，不存在的表在单项内标记 `status: "not_found"`，不中断整批返回。
- **实时本机事件流（SSE）**：
  - `GET /plugin-api/v1/events`：仅向当前 Bearer 推送归属自身的事件（`connected`、`grant.updated`、`grant.revoked`、`grant.expired`、`connections.changed`、`write.status_changed`、`resync_required`、`service.stopping`），无需高频轮询即可实时同步权限变更、连接列表更新和原生写入审批结果。
- **SQL 静态分析与结构化错误诊断**：
  - `policy-check` 与查询接口在 `policy` 对象中额外返回结构化 `reason_code`（拒绝时）或 `statement_kind`、`referenced_tables`、`limit_injected`、`effective_max_rows`（允许时）。
  - 执行失败时在 `error.detail` 与 `error.database_code` 中返回遵循桌面脱敏策略的错误摘要与状态码，便于插件及 Agent 精准自愈；写入回执自带 `next_action` 状态机指引与 `error_message`。

访问服务停止或急停后，仅全局状态探针可用。已激活授权不因停服被删除；重新就绪后可继续使用。急停要在 DataNexa 桌面手动恢复。写入响应丢失时，用原回执 ID 或原连接和幂等键查询，不用新的键重试。

插件自己的日志（`GET /plugin-api/v1/logs`，支持按 `connection_id` 过滤）为运行期内的有限历史，只含调用时间、追踪 ID、连接 ID、工具能力、结果、耗时和公开错误码。它不返回数据库值、SQL、连接配置、凭据或其他主体的事件；桌面审计仍使用 DataNexa 现有存储。
