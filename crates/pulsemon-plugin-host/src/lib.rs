pub mod job;
pub mod protocol;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use pulsemon_core::{
    CapabilityFlags, ChartHint, Collector, CollectorError, CollectorId, CollectorMeta,
    CollectorPayload, DynamicMetric, MetricUnit, MetricValue, PlatformEnv, ProbeOutcome,
    SampleContext,
};
use serde::Deserialize;

use crate::job::PluginJobObject;
use crate::protocol::{HostMessage, PluginMessage, WireMetric, WireValue};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, Deserialize)]
pub struct PluginManifest {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub executable: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_interval_ms")]
    pub interval_ms: u64,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_interval_ms() -> u64 {
    2000
}

fn default_timeout_ms() -> u64 {
    500
}

fn default_enabled() -> bool {
    true
}

/// Discover plugin manifests from `%APPDATA%\PulseMon\plugins\*\plugin.toml`
/// and portable `<exe_dir>\plugins\*\plugin.toml`.
pub fn discover_plugin_collectors() -> Vec<Box<dyn Collector>> {
    let mut search_roots = Vec::new();

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            search_roots.push(dir.join("plugins"));
        }
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        search_roots.push(PathBuf::from(appdata).join("PulseMon").join("plugins"));
    }

    discover_plugin_collectors_in(&search_roots)
}

pub fn discover_plugin_collectors_in(roots: &[PathBuf]) -> Vec<Box<dyn Collector>> {
    let job = PluginJobObject::new().map(Arc::new);
    let mut seen_ids = std::collections::HashSet::new();
    let mut collectors: Vec<Box<dyn Collector>> = Vec::new();

    for root in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let manifest_path = dir.join("plugin.toml");
            let Ok(raw) = fs::read_to_string(&manifest_path) else {
                continue;
            };
            let Ok(manifest) = toml::from_str::<PluginManifest>(&raw) else {
                continue;
            };
            if !manifest.enabled || manifest.id.trim().is_empty() {
                continue;
            }
            if !seen_ids.insert(manifest.id.clone()) {
                continue;
            }

            collectors.push(Box::new(ExternalPluginCollector::new(
                dir,
                manifest,
                job.clone(),
            )));
        }
    }

    collectors
}

struct RunningPlugin {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<String>,
}

pub struct ExternalPluginCollector {
    plugin_dir: PathBuf,
    manifest: PluginManifest,
    job: Option<Arc<PluginJobObject>>,
    running: Option<RunningPlugin>,
    seq: u64,
}

impl ExternalPluginCollector {
    pub fn new(
        plugin_dir: PathBuf,
        manifest: PluginManifest,
        job: Option<Arc<PluginJobObject>>,
    ) -> Self {
        Self {
            plugin_dir,
            manifest,
            job,
            running: None,
            seq: 0,
        }
    }

    fn resolve_executable(&self) -> PathBuf {
        let p = Path::new(&self.manifest.executable);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.plugin_dir.join(p)
        }
    }

    fn spawn_and_handshake(&mut self) -> Result<(), CollectorError> {
        self.stop_child();

        let exe = self.resolve_executable();
        if !exe.exists() {
            return Err(CollectorError::Unsupported(format!(
                "plugin executable not found: {}",
                exe.display()
            )));
        }

        let mut cmd = Command::new(&exe);
        cmd.args(&self.manifest.args)
            .current_dir(&self.plugin_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);

        let mut child = cmd
            .spawn()
            .map_err(|e| CollectorError::ApiError(format!("spawn plugin failed: {}", e)))?;

        if let Some(job) = &self.job {
            let raw_handle = child.as_raw_handle();
            job.assign_process(raw_handle as windows_sys::Win32::Foundation::HANDLE);
        }

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| CollectorError::ApiError("plugin stdin unavailable".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| CollectorError::ApiError("plugin stdout unavailable".to_string()))?;

        let (tx, rx) = mpsc::channel::<String>();
        let thread_name = format!("plugin-rx-{}", self.manifest.id);
        let _ = thread::Builder::new().name(thread_name).spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(text) => {
                        if tx.send(text).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        self.running = Some(RunningPlugin { child, stdin, rx });

        // Handshake with timeout
        let timeout = Duration::from_millis(self.manifest.timeout_ms.max(200) * 2);
        let msg = self.send_and_recv(&HostMessage::Handshake { protocol: 1 }, timeout)?;
        match msg {
            PluginMessage::Manifest { .. } => Ok(()),
            PluginMessage::Error { message } => {
                self.stop_child();
                Err(CollectorError::ApiError(format!(
                    "plugin handshake error: {}",
                    message
                )))
            }
            _ => {
                self.stop_child();
                Err(CollectorError::ApiError(
                    "unexpected plugin handshake response".to_string(),
                ))
            }
        }
    }

    fn send_and_recv(
        &mut self,
        req: &HostMessage,
        timeout: Duration,
    ) -> Result<PluginMessage, CollectorError> {
        let proc = self
            .running
            .as_mut()
            .ok_or_else(|| CollectorError::Transient("plugin process not running".to_string()))?;

        let mut line = serde_json::to_string(req)
            .map_err(|e| CollectorError::ApiError(format!("serialize failed: {}", e)))?;
        line.push('\n');

        if let Err(e) = proc.stdin.write_all(line.as_bytes()).and_then(|_| proc.stdin.flush()) {
            self.stop_child();
            return Err(CollectorError::Transient(format!(
                "plugin write failed: {}",
                e
            )));
        }

        match proc.rx.recv_timeout(timeout) {
            Ok(resp_line) => serde_json::from_str::<PluginMessage>(&resp_line).map_err(|e| {
                CollectorError::Transient(format!("invalid plugin JSON frame: {}", e))
            }),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.stop_child();
                Err(CollectorError::Transient(format!(
                    "plugin '{}' timed out after {}ms",
                    self.manifest.id,
                    timeout.as_millis()
                )))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.stop_child();
                Err(CollectorError::Transient(format!(
                    "plugin '{}' exited unexpectedly",
                    self.manifest.id
                )))
            }
        }
    }

    fn stop_child(&mut self) {
        if let Some(mut proc) = self.running.take() {
            let shutdown = serde_json::to_string(&HostMessage::Shutdown).unwrap_or_default();
            let _ = writeln!(proc.stdin, "{}", shutdown);
            let _ = proc.stdin.flush();
            let _ = proc.child.kill();
            let _ = proc.child.wait();
        }
    }
}

impl Drop for ExternalPluginCollector {
    fn drop(&mut self) {
        self.stop_child();
    }
}

impl Collector for ExternalPluginCollector {
    fn id(&self) -> CollectorId {
        CollectorId::Plugin(self.manifest.id.clone())
    }

    fn metadata(&self) -> CollectorMeta {
        CollectorMeta {
            id: self.id(),
            description: "External isolated process plugin (NDJSON over stdio)",
            default_interval: Duration::from_millis(self.manifest.interval_ms.max(250)),
            capabilities: CapabilityFlags::MAY_BLOCK_IO,
        }
    }

    fn probe(&mut self, _env: &PlatformEnv) -> Result<ProbeOutcome, CollectorError> {
        self.spawn_and_handshake()?;
        Ok(ProbeOutcome::Ready)
    }

    fn sample(&mut self, _ctx: &mut SampleContext) -> Result<CollectorPayload, CollectorError> {
        if self.running.is_none() {
            self.spawn_and_handshake()?;
        }

        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;
        let timeout = Duration::from_millis(self.manifest.timeout_ms.max(150));
        let msg = self.send_and_recv(&HostMessage::Poll { seq }, timeout)?;

        match msg {
            PluginMessage::Sample { metrics, .. } => {
                let source = if self.manifest.name.is_empty() {
                    format!("Plugin: {}", self.manifest.id)
                } else {
                    self.manifest.name.clone()
                };
                let converted = metrics
                    .into_iter()
                    .map(|w| wire_to_dynamic(w, &source))
                    .collect();
                Ok(CollectorPayload::Custom {
                    namespace: self.manifest.id.clone(),
                    metrics: converted,
                })
            }
            PluginMessage::Error { message } => Err(CollectorError::Transient(message)),
            _ => Err(CollectorError::Transient(
                "unexpected plugin response to poll".to_string(),
            )),
        }
    }

    fn on_suspend(&mut self) {
        // Keep plugin idle; no poll messages are sent while suspended.
    }
}

fn wire_to_dynamic(w: WireMetric, source: &str) -> DynamicMetric {
    let value = match w.value {
        WireValue::Float(v) => MetricValue::Float(v),
        WireValue::Bool(b) => MetricValue::Bool(b),
        WireValue::Text(s) => MetricValue::Text(s),
    };
    let unit = match w.unit.to_ascii_lowercase().as_str() {
        "%" | "percent" => MetricUnit::Percent,
        "b" | "bytes" => MetricUnit::Bytes,
        "b/s" | "bytes_per_sec" => MetricUnit::BytesPerSec,
        "c" | "celsius" => MetricUnit::Celsius,
        "rpm" => MetricUnit::Rpm,
        "w" | "watts" => MetricUnit::Watts,
        "v" | "volts" => MetricUnit::Volts,
        "mhz" => MetricUnit::MHz,
        "" | "none" => MetricUnit::None,
        other => MetricUnit::Custom(format!(" {}", other)),
    };
    let chart_hint = match w.chart.to_ascii_lowercase().as_str() {
        "line" => ChartHint::Line,
        "sparkline" => ChartHint::Sparkline,
        "bar" => ChartHint::Bar,
        "gauge" => ChartHint::Gauge,
        _ => ChartHint::TextOnly,
    };

    DynamicMetric {
        key: w.key,
        label: w.label,
        category: w.category,
        value,
        unit,
        chart_hint,
        source: source.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_plugin_executable_reports_unsupported_gracefully() {
        let manifest = PluginManifest {
            id: "missing_demo".into(),
            name: "Missing Demo".into(),
            description: "test".into(),
            executable: "does_not_exist_12345.exe".into(),
            args: vec![],
            interval_ms: 1000,
            timeout_ms: 300,
            enabled: true,
        };
        let env = PlatformEnv {
            os_label: "Win11".into(),
            hostname: "HOST".into(),
            build_number: 26100,
            is_win11: true,
            is_elevated: false,
            logical_processor_count: 8,
        };
        let mut c = ExternalPluginCollector::new(std::env::temp_dir(), manifest, None);
        let res = c.probe(&env);
        assert!(matches!(res, Err(CollectorError::Unsupported(_))));
    }

    #[test]
    fn wire_metric_unit_and_chart_conversion() {
        let wm = WireMetric {
            key: "fan.rpm".into(),
            label: "Chassis Fan".into(),
            category: "Cooling".into(),
            value: WireValue::Float(1250.0),
            unit: "rpm".into(),
            chart: "gauge".into(),
        };
        let dm = wire_to_dynamic(wm, "TestPlugin");
        assert!(matches!(dm.unit, MetricUnit::Rpm));
        assert!(matches!(dm.chart_hint, ChartHint::Gauge));
        assert_eq!(dm.source, "TestPlugin");
    }
}
