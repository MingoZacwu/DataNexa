# 更新日志

此文件用于维护 DataNexa 官方网站上的版本更新记录，只保留最新版本的更新记录。  
在 Release 时，DataNexa Site 会自动抓取此文件以执行更新流程。  
更早版本的历史记录由官网仓库归档保存，不需要在这里维护。

<!--
官网按版本号解析这个文件，并与官网仓库里归档的历史合并，所以：

  · 一个版本一节，用 `## [版本号] - 发布日期` 作标题（`## 0.9.0`、`## v0.9.0` 也识别）；
  · 每节里用 `### 中文` 与 `### English` 分出两个语言段，这两行本身不会显示在官网上；
  · 正文标题从 `####` 起（比语言标签深一级），列表、代码块、链接、加粗均支持；
    官网会按该版本最浅的标题自适应层级，写成 `###` 同样能正常显示；
  · 正文固定使用「版本亮点」「新增功能」「调整与改进」，英文对应 `Highlights`、`Added`、
    `Changes and Improvements`；「新增功能」和「调整与改进」无内容时省略；
  · 尚未发布的版本写成 `## [Unreleased]`，官网会跳过它。

这里写什么，官网就显示什么，不再做任何自动删减。
发版时若尚未补上对应小节，官网会先用 GitHub Release 正文兜底，并在 CI 中给出提醒。
-->

## 0.9.0

### 中文

#### 版本亮点

- SQLite、MySQL 和 PostgreSQL 新增受控写入(预览版)。允许用户在有需要的时候让 Agent 可以通过 DataNexa 进行受控的写入动作。
- 新增恢复模式。配置文件无法加载时，DataNexa 不再直接退出，可从恢复页面打开配置目录，或备份后重置。

#### 新增功能

##### 受控写入（预览版）

- 支持向已授权的表插入单行，或按完整主键更新、删除单行。原有 SQL 工具和 JDBC 连接仍然只读。
- 在“受控写入”页面设置可写的连接和表，并为访问令牌授予插入、更新或删除权限。每次写入请求都会通过弹窗提示用户进行审批。
- 通过 MCP 提交写入请求后会立即收到回执。审批和执行结果可在审计页面查看。
- 此功能默认关闭，并受到多层权限管控。不会影响到 DataNexa 的只读保护效果。

##### 恢复模式

- 无法读取或解析 DataNexa 的关键配置时会自动进入恢复模式。可手动修复文件后重启，或选择“备份并重置”，恢复默认配置。

#### 调整与改进

- 调整“新增/编辑数据库连接”窗口的布局，优化用户体验。
- 选择常见 JDBC 驱动时，连接窗口会填入 URL 模板，不会覆盖手动填写的 URL。驱动类可自动识别，也可手动指定。
- 编辑连接时会标明密码是否已保存，可选择清除，保存后生效。
- 修复 PostgreSQL 只读查询中的 `LATERAL … WITH ORDINALITY` 被误拦截的问题。

### English

#### Highlights

- Added restricted writes (preview) for SQLite, MySQL, and PostgreSQL. You can now allow agents to submit write requests through DataNexa when needed.
- Added recovery mode. If the configuration file fails to load, DataNexa opens a recovery screen instead of quitting. From there, you can open the configuration folder or back up and reset the configuration.

#### Added

##### Restricted Writes (Preview)

- Insert one row into an authorized table, or update or delete one row by its full primary key. Existing SQL tools and JDBC connections remain read-only.
- Use the Restricted Writes page to select connections and tables that allow writes, and grant insert, update, or delete permissions to access tokens. DataNexa prompts you to approve each write request.
- Submitting a write through MCP returns a receipt immediately. The Audit page shows approval and execution results.
- Restricted writes are off by default and require explicit permission at several levels. Existing read-only protections are unchanged.

##### Recovery Mode

- DataNexa enters recovery mode automatically if it cannot read or parse its configuration file. Fix the file and restart, or choose “Back up and reset” to restore the default configuration.

#### Changes and Improvements

- Updated the layout of the dialog for adding or editing database connections.
- Selecting a common JDBC driver fills in a URL template without replacing a URL you entered. The driver class can be detected automatically or set manually.
- The connection editor shows whether a password is saved. You can choose to clear it the next time you save.
- Valid PostgreSQL read-only queries using `LATERAL … WITH ORDINALITY` are no longer blocked by the SQL policy.
