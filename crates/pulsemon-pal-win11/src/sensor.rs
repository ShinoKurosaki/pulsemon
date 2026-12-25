use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use pulsemon_core::{ChartHint, DynamicMetric, MetricUnit, MetricValue};
use serde_json::Value;
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

use crate::disk::query_physical_disks;

/// Collect 100% pure user-mode sensors (HVCI & anti-cheat safe):
/// - NVMe / Storage temperatures via IOCTL_STORAGE_QUERY_PROPERTY
/// - Battery charge / AC status via GetSystemPowerStatus
pub fn query_user_mode_sensors() -> Vec<DynamicMetric> {
    let mut metrics = Vec::new();

    // 1. Storage temperatures (pure user mode)
    for disk in query_physical_disks() {
        if let Some(temp) = disk.temperature_celsius {
            metrics.push(DynamicMetric {
                key: format!("storage.disk{}.temp", disk.index),
                label: format!("{} Temp", disk.name),
                category: "Storage".to_string(),
                value: MetricValue::Float(temp as f64),
                unit: MetricUnit::Celsius,
                chart_hint: ChartHint::Gauge,
                source: "Win11 Storage IOCTL".to_string(),
            });
        }
    }

    // 2. Battery / AC Power status
    let mut power = SYSTEM_POWER_STATUS {
        ACLineStatus: 255,
        BatteryFlag: 255,
        BatteryLifePercent: 255,
        SystemStatusFlag: 0,
        BatteryLifeTime: u32::MAX,
        BatteryFullLifeTime: u32::MAX,
    };
    if unsafe { GetSystemPowerStatus(&mut power) } != 0 {
        let ac_text = match power.ACLineStatus {
            0 => "Battery",
            1 => "AC Power",
            _ => "Unknown",
        };
        metrics.push(DynamicMetric {
            key: "power.ac_status".to_string(),
            label: "Power Source".to_string(),
            category: "Power".to_string(),
            value: MetricValue::Text(ac_text.to_string()),
            unit: MetricUnit::None,
            chart_hint: ChartHint::TextOnly,
            source: "Win32 Power API".to_string(),
        });

        // BatteryFlag 128 == No system battery
        if (power.BatteryFlag & 128) == 0 && power.BatteryLifePercent <= 100 {
            metrics.push(DynamicMetric {
                key: "power.battery_percent".to_string(),
                label: "Battery Charge".to_string(),
                category: "Power".to_string(),
                value: MetricValue::Float(power.BatteryLifePercent as f64),
                unit: MetricUnit::Percent,
                chart_hint: ChartHint::Bar,
                source: "Win32 Power API".to_string(),
            });
        }
    }

    metrics
}

/// Optional external sensor bridge query (e.g., LibreHardwareMonitor HTTP JSON server on localhost).
/// Uses std::net::TcpStream directly to avoid heavy HTTP client crates and keep binary tiny.
pub fn query_external_bridge_sensors(bridge_url: &str, timeout: Duration) -> Result<Vec<DynamicMetric>, String> {
    let (host_port, path) = parse_http_url(bridge_url)?;
    let addr: SocketAddr = host_port
        .to_socket_addrs()
        .map_err(|e| format!("bridge DNS resolve error: {}", e))?
        .next()
        .ok_or_else(|| "bridge address resolved to empty list".to_string())?;

    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("bridge connect failed ({}): {}", host_port, e))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let req = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAccept: application/json\r\n\r\n",
        path, host_port
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("bridge write error: {}", e))?;

    let mut response = Vec::with_capacity(64 * 1024);
    stream
        .read_to_end(&mut response)
        .map_err(|e| format!("bridge read error: {}", e))?;

    let body_start = find_http_body(&response)
        .ok_or_else(|| "invalid HTTP response from sensor bridge".to_string())?;
    let root: Value = serde_json::from_slice(&response[body_start..])
        .map_err(|e| format!("invalid JSON from sensor bridge: {}", e))?;

    let mut metrics = Vec::new();
    walk_lhm_tree(&root, "", "", &mut metrics);
    Ok(metrics)
}

fn parse_http_url(url: &str) -> Result<(String, String), String> {
    let stripped = url
        .strip_prefix("http://")
        .ok_or_else(|| "only local http:// bridge URLs are supported".to_string())?;
    if let Some((host, rest)) = stripped.split_once('/') {
        Ok((host.to_string(), format!("/{}", rest)))
    } else {
        Ok((stripped.to_string(), "/".to_string()))
    }
}

fn find_http_body(resp: &[u8]) -> Option<usize> {
    resp.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|idx| idx + 4)
}

/// Parse LibreHardwareMonitor / OpenHardwareMonitor hierarchical JSON tree into DynamicMetrics.
fn walk_lhm_tree(node: &Value, device: &str, group: &str, out: &mut Vec<DynamicMetric>) {
    let text = node.get("Text").and_then(Value::as_str).unwrap_or("");
    let sensor_type = node.get("Type").and_then(Value::as_str).unwrap_or("");
    let val_str = node.get("Value").and_then(Value::as_str).unwrap_or("");

    let is_leaf = node
        .get("Children")
        .and_then(Value::as_array)
        .map(|a| a.is_empty())
        .unwrap_or(true);

    if is_leaf && !val_str.is_empty() && !text.is_empty() {
        let unit = match sensor_type {
            "Temperature" => Some(MetricUnit::Celsius),
            "Fan" => Some(MetricUnit::Rpm),
            "Power" => Some(MetricUnit::Watts),
            "Voltage" => Some(MetricUnit::Volts),
            "Clock" => Some(MetricUnit::MHz),
            _ => None,
        };
        if let Some(u) = unit {
            if let Some(num) = parse_leading_f64(val_str) {
                let category = if device.is_empty() {
                    sensor_type.to_string()
                } else {
                    device.to_string()
                };
                out.push(DynamicMetric {
                    key: format!("bridge.{}.{}", category, text),
                    label: format!("{} - {}", group, text).trim_start_matches(" - ").to_string(),
                    category,
                    value: MetricValue::Float(num),
                    unit: u,
                    chart_hint: ChartHint::Gauge,
                    source: "External Bridge".to_string(),
                });
            }
        }
    }

    if let Some(children) = node.get("Children").and_then(Value::as_array) {
        let next_device = if device.is_empty() && text != "Sensor" && !text.is_empty() {
            text
        } else {
            device
        };
        for child in children {
            walk_lhm_tree(child, next_device, text, out);
        }
    }
}

fn parse_leading_f64(s: &str) -> Option<f64> {
    let token = s.split_whitespace().next()?.replace(',', ".");
    token.parse::<f64>().ok()
}
