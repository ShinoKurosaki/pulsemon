use std::io::{self, BufRead, Write};

use serde_json::{json, Value};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;

/// Reference external plugin for PulseMon speaking NDJSON over Stdio.
/// Demonstrates isolated process execution managed by the host's Windows Job Object.
fn main() {
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();

    for line in stdin.lock().lines().map_while(Result::ok) {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let op = msg.get("op").and_then(Value::as_str).unwrap_or("");

        match op {
            "handshake" => {
                let resp = json!({
                    "op": "manifest",
                    "id": "system_uptime",
                    "description": "Reports Windows 11 system uptime and heartbeat counter via isolated NDJSON plugin"
                });
                let _ = writeln!(stdout, "{}", resp);
                let _ = stdout.flush();
            }
            "poll" => {
                let seq = msg.get("seq").and_then(Value::as_u64).unwrap_or(0);
                let uptime_ms = unsafe { GetTickCount64() };
                let total_secs = uptime_ms / 1000;
                let days = total_secs / 86400;
                let hours = (total_secs % 86400) / 3600;
                let mins = (total_secs % 3600) / 60;
                let secs = total_secs % 60;
                let formatted = if days > 0 {
                    format!("{}d {:02}:{:02}:{:02}", days, hours, mins, secs)
                } else {
                    format!("{:02}:{:02}:{:02}", hours, mins, secs)
                };

                let resp = json!({
                    "op": "sample",
                    "seq": seq,
                    "metrics": [
                        {
                            "key": "system.uptime_human",
                            "label": "System Uptime",
                            "category": "System",
                            "value": formatted,
                            "unit": "none",
                            "chart": "text"
                        },
                        {
                            "key": "system.uptime_hours",
                            "label": "Uptime (Hours)",
                            "category": "System",
                            "value": (total_secs as f64) / 3600.0,
                            "unit": "hrs",
                            "chart": "text"
                        },
                        {
                            "key": "plugin.heartbeat_seq",
                            "label": "Plugin Poll Sequence",
                            "category": "Diagnostics",
                            "value": seq as f64,
                            "unit": "none",
                            "chart": "text"
                        }
                    ]
                });
                let _ = writeln!(stdout, "{}", resp);
                let _ = stdout.flush();
            }
            "shutdown" => break,
            _ => {}
        }
    }
}
