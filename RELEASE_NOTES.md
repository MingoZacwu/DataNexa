# DataNexa v0.9.0

[English Release Notes](https://github.com/MingoZacwu/DataNexa/blob/v0.9.0/docs/RELEASE_NOTES.en.md)

## 版本亮点

- SQLite、MySQL 和 PostgreSQL 新增受控写入(预览版)。允许用户在有需要的时候让 Agent 可以通过 DataNexa 进行受控的写入动作。
- 新增恢复模式。配置文件无法加载时，DataNexa 不再直接退出，可从恢复页面打开配置目录，或备份后重置。

## 新增功能

### 受控写入（预览版）

- 支持向已授权的表插入单行，或按完整主键更新、删除单行。原有 SQL 工具和 JDBC 连接仍然只读。
- 在“受控写入”页面设置可写的连接和表，并为访问令牌授予插入、更新或删除权限。每次写入请求都会通过弹窗提示用户进行审批。
- 通过 MCP 提交写入请求后会立即收到回执。审批和执行结果可在审计页面查看。
- 此功能默认关闭，并受到多层权限管控。不会影响到 DataNexa 的只读保护效果。

### 恢复模式

- 无法读取或解析 DataNexa 的关键配置时会自动进入恢复模式。可手动修复文件后重启，或选择“备份并重置”，恢复默认配置。

## 调整与改进

- 调整“新增/编辑数据库连接”窗口的布局，优化用户体验。
- 选择常见 JDBC 驱动时，连接窗口会填入 URL 模板，不会覆盖手动填写的 URL。驱动类可自动识别，也可手动指定。
- 编辑连接时会标明密码是否已保存，可选择清除，保存后生效。
- 修复 PostgreSQL 只读查询中的 `LATERAL … WITH ORDINALITY` 被误拦截的问题。

## 提交反馈

- 如果升级后遇到问题，欢迎在 [GitHub Issues](https://github.com/MingoZacwu/DataNexa/issues) 提交反馈，并尽量附上问题的复现步骤与环境信息。
- 如需协助定位问题，可以在“设置 → 关于”页面连续点按版本号区域 5 次，打开隐藏的调试日志选项；开启后复现问题，再在设置中打开日志文件夹获取日志文件。日志内容已经过脱敏处理，不会记录明文凭据，随 Issue 一并提交可以帮助我们更快定位问题。

## 安装与使用说明

- macOS 版本要求 macOS 15.0 或更高版本。

- macOS 应用使用 Developer ID 签名，但尚未进行 Apple 公证。首次启动时，macOS 可能显示 Gatekeeper 安全提示。您可以在终端中执行以下命令来解除警告：

```shell
sudo xattr -d com.apple.quarantine /Applications/DataNexa.app
```

- Windows 安装包暂未进行 Authenticode 代码签名，Microsoft Defender SmartScreen 可能显示安全提示。
