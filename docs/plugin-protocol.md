# PulseMon External Plugin Protocol (v1)

PulseMon supports out-of-process, crash-isolated plugins written in any language (Rust, Go, C++, Python, PowerShell, etc.) using **NDJSON (Newline-Delimited JSON) over `stdin`/`stdout`**.

## 1. Plugin Discovery

On startup, PulseMon scans two directories for `plugin.toml` manifests:
1. `<executable_dir>\plugins\<plugin_folder>\plugin.toml` (portable mode)
2. `%APPDATA%\PulseMon\plugins\<plugin_folder>\plugin.toml` (per-user mode)

### `plugin.toml` Example

```toml
id = "system_uptime"
name = "System Uptime Plugin"
description = "Reports Windows 11 uptime via isolated process"
executable = "pulsemon-plugin-uptime.exe"
args = []
interval_ms = 2000
timeout_ms = 500
enabled = true
```

## 2. Process Isolation & Lifecycle

- Every plugin process is launched with `CREATE_NO_WINDOW` and attached to a Windows **Job Object** (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), guaranteeing zero zombie processes if PulseMon exits or crashes.
- Plugins participate in **demand-driven polling**: `poll` frames are only sent when a frontend (GUI `Plugins` page, TUI `Sensors` tab, or `--dump`) actively subscribes to plugins.
- If a plugin exceeds `timeout_ms` or exits unexpectedly, the host kills it and applies exponential backoff without affecting the UI or built-in collectors.

## 3. NDJSON Message Reference

### Host -> Plugin (`stdin`)
- Handshake: `{"op":"handshake","protocol":1}`
- Sample Poll: `{"op":"poll","seq":42}`
- Graceful Exit: `{"op":"shutdown"}`

### Plugin -> Host (`stdout`)
- Manifest Reply:
  ```json
  {"op":"manifest","id":"system_uptime","description":"Example plugin"}
  ```
- Sample Reply:
  ```json
  {
    "op": "sample",
    "seq": 42,
    "metrics": [
      {
        "key": "system.uptime_human",
        "label": "System Uptime",
        "category": "System",
        "value": "02:14:35",
        "unit": "none",
        "chart": "text"
      }
    ]
  }
  ```
- Supported `unit` values: `"%"`, `"bytes"`, `"bytes_per_sec"`, `"c"` / `"celsius"`, `"rpm"`, `"w"` / `"watts"`, `"v"` / `"volts"`, `"mhz"`, `"none"`, or any custom unit string.
