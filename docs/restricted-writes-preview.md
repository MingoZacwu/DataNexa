# 受限写入 / Restricted writes

[English](#english)

## 中文

受限写入是**默认关闭**的可选功能：Agent 通过 MCP 工具提交一条**结构化**的写入请求，由本机用户在独立审批窗口中批准后才执行。只读 SQL 工具与 JDBC 连接的行为不变。

它不是"给 Agent 一个可写账号"。整条链路上有五道独立的闸门，任意一道关闭都会拒绝写入：

1. 连接级开关 `write_enabled`（默认关闭）；
2. 该连接下**显式勾选**的允许写入的表；
3. 访问令牌级的 `insert` / `update` / `delete` 授权（默认不授权）；
4. `datanexa_submit_write` 工具开关（默认关闭）；
5. 每一次写入都必须由本机用户**人工审批**（5 分钟过期）。

### 能力范围

只要一张表**有主键**，它就能被写入。除此之外不再检查表的形态：

- 支持的操作：单行 `INSERT`、按完整主键的单行 `UPDATE`、按完整主键的单行 `DELETE`。
- 主键可以是单列、复合列、整数或文本类型。
- 列类型覆盖：`boolean`、各宽度有符号/无符号整数、`decimal` / `numeric`、`float` / `double`、`char` / `varchar` / 全部 `text` 族、`date` / `time` / `datetime` / `timestamp`（含时区）、`json` / `jsonb`、`uuid`、`enum` / `set`、`year`。二进制、几何等类型仍可作为普通列读取，但**不可写**——该列会被标记为只读，不影响整张表。
- 以下情况**不再是拒绝理由**，而是提示：二级索引、外键、`CHECK` / `UNIQUE` 约束、触发器、分区表、列默认值、自增列、生成列、`ON UPDATE CURRENT_TIMESTAMP`、不可见列、任意字符集与排序规则、表/列数量。
- 仍然拒绝：视图 / 物化视图、系统 schema 与系统表、无主键表、主键可空的表、MySQL 非 InnoDB 引擎（无法提供事务语义）、PostgreSQL 启用了 RLS 或有改写规则的表。

`INSERT` 可以省略带默认值或自增的列，由数据库填充；审批窗口会列出这些列，让审批人知道数据库还会写什么。`UPDATE` 不能修改主键列，也不能给出主键之外的任何条件。`DELETE` 只接受完整主键。

### 安全模型

值永不进入 SQL 文本：SQL 只含占位符，所有值通过驱动绑定传输，因此审批人看到的 SQL 可以放心展示。数值一律用十进制字符串传输（`{"type":"number","value":"12.50"}`），从不经过浮点数，金额不会被静默截断。

执行阶段与审批阶段是分开的：审批时的旧值会在**执行事务内重新读取并逐列比对**，任何变化都会让请求作废（`stale_preview`），因此"审批时看到 A、执行时变成 B"不可能发生。写入必须影响恰好一行，且目标行由完整主键唯一定位。

### 使用步骤

1. 在「访问控制」启用 Bearer 鉴权，并创建一个专用令牌。
2. 在「工具」页启用 `datanexa_submit_write`（`datanexa_list_write_targets` 与 `datanexa_get_write_status` 可单独启用）。
3. 在「受控写入」选择连接：
   - 打开「允许此连接申请写入」；
   - 「添加表」从服务器返回的 schema/表中勾选目标表，每张表会显示它支持的操作；
   - 在「令牌授权」中为该令牌点选需要的 `插入` / `更新` / `删除`；
   - 以上更改会自动保存，无需手动点击保存按钮。
4. Agent 先调用 `datanexa_list_write_targets` 获取 `target_id`，再调用 `datanexa_submit_write` 提交；审批窗口会自动弹出。这次调用会**同步等待至多 45 秒**：用户在这段时间内做出决定，就当场返回最终结果（已提交 / 已拒绝 / 已过期 / 失败）；用户还没决定，则返回 `pending` 与 `request_id`，之后用 `datanexa_get_write_status` 查询。

`datanexa_submit_write` 调用示例（更新一行）：

```json
{
  "connection_id": "TEST_CONNECTION_ID",
  "operation": "update",
  "target_id": "wt_…",
  "primary_key": { "id": { "type": "number", "value": "1" } },
  "values": { "stock_limit": { "type": "number", "value": "30" } },
  "idempotency_key": "demo-update-001",
  "reason": "Adjust the stock limit."
}
```

插入一行时省略自增主键与时间戳列：

```json
{
  "connection_id": "TEST_CONNECTION_ID",
  "operation": "insert",
  "target_id": "wt_…",
  "values": {
    "note": { "type": "text", "value": "DEMO DATA" },
    "stock_limit": { "type": "number", "value": "20" }
  },
  "idempotency_key": "demo-insert-001"
}
```

删除一行只需要完整主键：

```json
{
  "connection_id": "TEST_CONNECTION_ID",
  "operation": "delete",
  "target_id": "wt_…",
  "primary_key": { "id": { "type": "number", "value": "1" } },
  "idempotency_key": "demo-delete-001"
}
```

以上示例均为演示数据；`TEST_CONNECTION_ID` 不是凭据。

### 结果状态

- `pending`：等待本机审批（提交调用已超时返回，或仍在处理中）；`executing` / `committing`：正在执行或等待提交确认。
- `committed`：已收到提交确认；`rolled_back`：已确认回滚。
- `rejected` / `cancelled` / `expired`：没有执行任何写入。
- `failed`：准备或执行失败，`error_code` 指出原因（例如 `stale_preview`、`invalid_value`、`row_count_mismatch`、`no_primary_key`）。
- `unknown`：无法确定数据库最终结果。**不要自动重试，也不要换幂等键盲目再写**，先人工核对目标记录与数据库日志。

重复发送相同幂等键与相同内容只会返回同一个请求；同一个键用于不同内容会被拒绝。写完是否需要读取生成的主键值，请用只读工具查询该行。

### 运维要点

- 写参数、旧值与 Agent 的说明只短期保存在内存；持久日志（`write-operations.db`）只保存目标、状态与带密钥的指纹，不保存明文值或 SQL。审计日志同样不含值与 SQL。
- 幂等日志按时间淘汰旧记录，达到容量上限时淘汰最旧的记录，而不会让写入永久失效。
- 退出应用、重启或安装更新前会先停止接收新的写入请求并等待在途事务收敛；如果流程被中止（例如安装失败），写入会自动恢复可用。
- 崩溃或重启后不会自动执行任何旧请求：未执行的请求取消，遗留的执行阶段保守标记为 `unknown`。
- 撤销授权、停用令牌、修改连接或紧急断开都会取消相关待审批请求；已确认提交的写入无法被追溯撤销。

### 权限要求

写账号只需要 `SELECT` 以及对应的 `INSERT` / `UPDATE` / `DELETE` 权限。不再需要 `LOCK TABLES`，也不再需要 `TRIGGER` 权限——早期预览版本曾要求这两项，那是不必要的。

## English

Restricted writes are **off by default**. An agent submits one **structured** write request through MCP; nothing runs until a local user approves it in a separate native window. Read-only SQL tools and JDBC connections are unchanged.

Five independent gates must all be open: the per-connection switch, the explicit table selection, the per-token `insert`/`update`/`delete` grant, the `datanexa_submit_write` tool switch, and human approval for every single request (5-minute TTL).

### Capability

Any table **with a primary key** is writable. Table shape is no longer a gate:

- Supported operations: single-row `INSERT`, single-row `UPDATE` by full primary key, single-row `DELETE` by full primary key.
- Primary keys may be single, composite, numeric or text.
- Supported column types: boolean, all signed/unsigned integer widths, decimal/numeric, float/double, char/varchar/all text types, date/time/datetime/timestamp (with and without time zone), json/jsonb, uuid, enum/set, year. Binary and geometric types stay readable but are not writable — only that column is marked read-only; the table stays writable.
- These are **notes, not rejections**: secondary indexes, foreign keys, CHECK/UNIQUE constraints, triggers, partitioned tables, column defaults, auto-increment, generated columns, `ON UPDATE CURRENT_TIMESTAMP`, invisible columns, any charset or collation, table or column counts.
- Still rejected: views and materialized views, system schemas and tables, tables without a primary key, tables whose primary key allows null, MySQL storage engines other than InnoDB (no transaction semantics), and PostgreSQL tables with row-level security or rewrite rules.

`INSERT` may omit columns that have a default or are auto-generated; the approval window lists them so the approver knows what the database fills in. `UPDATE` cannot change a primary-key column and cannot add predicates beyond the primary key. `DELETE` accepts the full primary key only.

### Safety model

Values never enter SQL text: statements carry placeholders only, so the SQL shown to the approver is safe to display. Numbers always travel as decimal strings, never through floating point, so amounts cannot be silently truncated.

Approval and execution are separate phases. The stored values are re-read **inside the executing transaction** and compared column by column; any change invalidates the request (`stale_preview`). A write must affect exactly one row, and that row is identified by the complete primary key.

### Outcomes

`datanexa_submit_write` waits up to 45 seconds for the local decision, so a present user is answered in a single call: the result is returned directly when it is already terminal. If the user has not decided by then, the call answers `pending` with a `request_id` and `datanexa_get_write_status` takes over.

`committed` means a commit confirmation was received; `rolled_back` means rollback was confirmed. `rejected`, `cancelled` and `expired` never executed anything. `failed` carries an `error_code` such as `stale_preview`, `invalid_value`, `row_count_mismatch` or `no_primary_key`.

**`unknown` means the final database outcome could not be established: do not retry automatically and do not switch idempotency keys.** Inspect the target row first.

Repeating an identical request with the same idempotency key returns the same request; the same key with different content is rejected.

### Operations

Request values, before-images and agent explanations stay in memory only. The durable journal stores targets, statuses and keyed fingerprints — never plaintext values or SQL — and the audit log also excludes values and SQL. The idempotency journal evicts its oldest entries instead of blocking writes forever. Exit, restart and update installation stop admitting new requests and wait for in-flight transactions; if the flow is abandoned (for example a failed install) admission is restored. After a crash no old request is resumed: pending requests are cancelled and interrupted executions are conservatively marked `unknown`.

### Privileges

A write account needs `SELECT` plus the matching `INSERT`/`UPDATE`/`DELETE` privileges. `LOCK TABLES` and `TRIGGER` privileges are no longer required — the earlier preview asked for them, which was unnecessary.
