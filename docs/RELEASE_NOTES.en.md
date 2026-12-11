# DataNexa v0.9.0

[中文发布说明](https://github.com/MingoZacwu/DataNexa/blob/v0.9.0/RELEASE_NOTES.md)

## Highlights

- Added restricted writes (preview) for SQLite, MySQL, and PostgreSQL. You can now allow agents to submit write requests through DataNexa when needed.
- Added recovery mode. If the configuration file fails to load, DataNexa opens a recovery screen instead of quitting. From there, you can open the configuration folder or back up and reset the configuration.

## Added

### Restricted Writes (Preview)

- Insert one row into an authorized table, or update or delete one row by its full primary key. Existing SQL tools and JDBC connections remain read-only.
- Use the Restricted Writes page to select connections and tables that allow writes, and grant insert, update, or delete permissions to access tokens. DataNexa prompts you to approve each write request.
- Submitting a write through MCP returns a receipt immediately. The Audit page shows approval and execution results.
- Restricted writes are off by default and require explicit permission at several levels. Existing read-only protections are unchanged.

### Recovery Mode

- DataNexa enters recovery mode automatically if it cannot read or parse its configuration file. Fix the file and restart, or choose “Back up and reset” to restore the default configuration.

## Changes and Improvements

- Updated the layout of the dialog for adding or editing database connections.
- Selecting a common JDBC driver fills in a URL template without replacing a URL you entered. The driver class can be detected automatically or set manually.
- The connection editor shows whether a password is saved. You can choose to clear it the next time you save.
- Valid PostgreSQL read-only queries using `LATERAL … WITH ORDINALITY` are no longer blocked by the SQL policy.

## Feedback

- If you run into problems after upgrading, please report them on [GitHub Issues](https://github.com/MingoZacwu/DataNexa/issues) with steps to reproduce and details about your environment.
- To help us diagnose problems faster: on the Settings > About page, tap the version number area 5 times to reveal the hidden debug logging option. Enable it, reproduce the problem, then open the log folder from the settings to collect the log file. Log content is sanitized and never records plaintext credentials; attaching it to your issue can help us locate the problem faster.

## Installation Notes

- The macOS version requires macOS 15.0 or later.

- The macOS application is Developer ID signed but is not yet notarized. macOS may display a Gatekeeper warning on first launch. You can remove the warning by running the following command in Terminal:

```shell
sudo xattr -d com.apple.quarantine /Applications/DataNexa.app
```

- The Windows installer is not Authenticode signed yet and may display a Microsoft Defender SmartScreen warning.
