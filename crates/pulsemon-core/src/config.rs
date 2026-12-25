use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// User-selectable hardware sensor backend strategy.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensorMode {
    /// 100% pure user-mode APIs (HVCI & anti-cheat safe: NVMe IOCTL, Battery, optional GPU vendor DLLs).
    UserMode,
    /// Prefer pure user-mode and automatically attach to a configured external sensor bridge if running.
    Auto,
    /// Explicitly query an external signed sensor bridge (e.g., LibreHardwareMonitor / PawnIO JSON bridge).
    ExternalBridge,
}

impl Default for SensorMode {
    fn default() -> Self {
        Self::UserMode
    }
}

impl SensorMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::UserMode => "user_mode (HVCI-safe)",
            Self::Auto => "auto (user_mode + bridge)",
            Self::ExternalBridge => "external_bridge",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    pub refresh_ms: u64,
    pub theme: String,
    pub ascii_mode: bool,
    pub daemon_mode: bool,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            refresh_ms: 1000,
            theme: "auto".to_string(),
            ascii_mode: false,
            daemon_mode: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SensorConfig {
    pub mode: SensorMode,
    /// Optional local bridge URL (e.g., LibreHardwareMonitor web server "http://127.0.0.1:8085/data.json").
    pub bridge_url: String,
    pub timeout_ms: u64,
}

impl Default for SensorConfig {
    fn default() -> Self {
        Self {
            mode: SensorMode::UserMode,
            bridge_url: "http://127.0.0.1:8085/data.json".to_string(),
            timeout_ms: 350,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ModulesConfig {
    pub enabled: Vec<String>,
    pub intervals_ms: HashMap<String, u64>,
    pub cpu_group_by_efficiency_class: bool,
    pub gpu_d3cold_anti_wake: bool,
    pub process_detect_eco_qos: bool,
    pub process_max_rows: usize,
}

impl Default for ModulesConfig {
    fn default() -> Self {
        let mut intervals_ms = HashMap::new();
        intervals_ms.insert("cpu".to_string(), 1000);
        intervals_ms.insert("memory".to_string(), 1000);
        intervals_ms.insert("gpu".to_string(), 1000);
        intervals_ms.insert("disk".to_string(), 2000);
        intervals_ms.insert("network".to_string(), 1000);
        intervals_ms.insert("process".to_string(), 2000);
        intervals_ms.insert("sensor".to_string(), 2500);

        Self {
            enabled: vec![
                "cpu".to_string(),
                "memory".to_string(),
                "gpu".to_string(),
                "disk".to_string(),
                "network".to_string(),
                "process".to_string(),
                "sensor".to_string(),
            ],
            intervals_ms,
            cpu_group_by_efficiency_class: true,
            gpu_d3cold_anti_wake: true,
            process_detect_eco_qos: true,
            process_max_rows: 150,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertsConfig {
    pub enabled: bool,
    pub cpu_high_percent: f32,
    pub cpu_duration_sec: u64,
    pub mem_high_percent: f32,
    pub mem_duration_sec: u64,
    pub gpu_high_percent: f32,
    pub gpu_temp_high_c: i32,
    pub gpu_duration_sec: u64,
}

impl Default for AlertsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            cpu_high_percent: 90.0,
            cpu_duration_sec: 10,
            mem_high_percent: 92.0,
            mem_duration_sec: 5,
            gpu_high_percent: 95.0,
            gpu_temp_high_c: 85,
            gpu_duration_sec: 10,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub general: GeneralConfig,
    pub modules: ModulesConfig,
    pub sensors: SensorConfig,
    pub alerts: AlertsConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            general: GeneralConfig::default(),
            modules: ModulesConfig::default(),
            sensors: SensorConfig::default(),
            alerts: AlertsConfig::default(),
        }
    }
}

impl AppConfig {
    pub fn default_path() -> Option<PathBuf> {
        std::env::var_os("APPDATA").map(|dir| PathBuf::from(dir).join("PulseMon").join("config.toml"))
    }

    pub fn load_or_default(path: Option<&Path>) -> Self {
        let target = path
            .map(PathBuf::from)
            .or_else(Self::default_path);

        if let Some(p) = target {
            if let Ok(raw) = fs::read_to_string(&p) {
                if let Ok(parsed) = toml::from_str::<Self>(&raw) {
                    return parsed;
                }
            }
        }
        Self::default()
    }

    pub fn save(&self, path: Option<&Path>) -> Result<PathBuf, String> {
        let target = path
            .map(PathBuf::from)
            .or_else(Self::default_path)
            .ok_or_else(|| "cannot determine config.toml path".to_string())?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("failed to create config dir: {}", e))?;
        }
        let body = toml::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize config: {}", e))?;
        fs::write(&target, body).map_err(|e| format!("failed to write config: {}", e))?;
        Ok(target)
    }

    pub fn interval_for(&self, module_key: &str, fallback_ms: u64) -> u64 {
        self.modules
            .intervals_ms
            .get(module_key)
            .copied()
            .unwrap_or(fallback_ms)
            .max(200)
    }

    pub fn is_module_enabled(&self, module_key: &str) -> bool {
        self.modules
            .enabled
            .iter()
            .any(|m| m.eq_ignore_ascii_case(module_key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_save_load_roundtrip_and_interval_clamping() {
        let tmp = std::env::temp_dir().join(format!(
            "pulsemon_cfg_test_{}.toml",
            std::process::id()
        ));
        let mut cfg = AppConfig::default();
        cfg.general.refresh_ms = 500;
        cfg.general.theme = "dark".to_string();
        cfg.sensors.mode = SensorMode::Auto;
        cfg.sensors.bridge_url = "http://127.0.0.1:9999/data.json".to_string();
        cfg.alerts.cpu_high_percent = 82.5;
        cfg.modules.intervals_ms.insert("cpu".to_string(), 50);

        let saved = cfg.save(Some(&tmp)).expect("config save should succeed");
        assert_eq!(saved, tmp);

        let loaded = AppConfig::load_or_default(Some(&tmp));
        assert_eq!(loaded.general.refresh_ms, 500);
        assert_eq!(loaded.general.theme, "dark");
        assert_eq!(loaded.sensors.mode, SensorMode::Auto);
        assert_eq!(loaded.sensors.bridge_url, "http://127.0.0.1:9999/data.json");
        assert!((loaded.alerts.cpu_high_percent - 82.5).abs() < 0.01);
        // Sub-200ms intervals are safely clamped to 200ms
        assert_eq!(loaded.interval_for("cpu", 1000), 200);
        assert!(loaded.is_module_enabled("GPU"));

        let _ = std::fs::remove_file(&tmp);
    }
}
