# DataNexa JDBC Runtime

This directory is the stable Tauri resource path for the bundled JDBC runtime.

Release builds populate it with a `jlink` Java runtime and the shaded JDBC sidecar by running:

- Windows: `scripts/prepare-jdbc-runtime.ps1`
- macOS: `scripts/prepare-jdbc-runtime.sh`

Development builds may use `DATANEXA_JAVA_HOME`, `JAVA_HOME`, or `java` from `PATH`. Generated runtime files are intentionally excluded from source control.
