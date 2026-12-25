use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::config::AlertsConfig;
use crate::model::SystemSnapshot;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertSeverity {
    Warning,
    Critical,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AlertEvent {
    pub rule_id: String,
    pub severity: AlertSeverity,
    pub title: String,
    pub message: String,
    pub value: f64,
    pub threshold: f64,
    pub triggered_at_ms: u64,
}

struct RuleTrack {
    breached_since: Option<Instant>,
    triggered_at_ms: Option<u64>,
}

/// Evaluates sustained threshold alerts against each SystemSnapshot with zero heap churn
/// when the system is healthy.
pub struct AlertEngine {
    config: AlertsConfig,
    tracks: HashMap<&'static str, RuleTrack>,
}

impl AlertEngine {
    pub fn new(config: AlertsConfig) -> Self {
        Self {
            config,
            tracks: HashMap::new(),
        }
    }

    pub fn update_config(&mut self, config: AlertsConfig) {
        self.config = config;
    }

    pub fn evaluate(&mut self, snap: &SystemSnapshot, now: Instant) -> Vec<AlertEvent> {
        if !self.config.enabled {
            self.tracks.clear();
            return Vec::new();
        }

        let mut active = Vec::new();

        // 1. High CPU usage
        if let Some(cpu) = &snap.cpu {
            if let Some(ev) = self.check_rule(
                "cpu_high",
                "High CPU Usage",
                cpu.total_usage_percent as f64,
                self.config.cpu_high_percent as f64,
                Duration::from_secs(self.config.cpu_duration_sec),
                AlertSeverity::Warning,
                "%",
                now,
                snap.timestamp_ms,
            ) {
                active.push(ev);
            }
        }

        // 2. High Memory usage
        if let Some(mem) = &snap.memory {
            if let Some(ev) = self.check_rule(
                "mem_high",
                "High Memory Usage",
                mem.used_percent as f64,
                self.config.mem_high_percent as f64,
                Duration::from_secs(self.config.mem_duration_sec),
                AlertSeverity::Critical,
                "%",
                now,
                snap.timestamp_ms,
            ) {
                active.push(ev);
            }
        }

        // 3. High GPU utilization & temperature
        if let Some(gpus) = &snap.gpus {
            let max_gpu = gpus
                .iter()
                .map(|g| g.utilization_percent as f64)
                .fold(0.0f64, f64::max);
            if let Some(ev) = self.check_rule(
                "gpu_high",
                "High GPU Load",
                max_gpu,
                self.config.gpu_high_percent as f64,
                Duration::from_secs(self.config.gpu_duration_sec),
                AlertSeverity::Warning,
                "%",
                now,
                snap.timestamp_ms,
            ) {
                active.push(ev);
            }

            if let Some(max_temp) = gpus
                .iter()
                .filter_map(|g| g.temperature_celsius)
                .max()
            {
                if let Some(ev) = self.check_rule(
                    "gpu_temp_high",
                    "High GPU Temperature",
                    max_temp as f64,
                    self.config.gpu_temp_high_c as f64,
                    Duration::from_secs(self.config.gpu_duration_sec),
                    AlertSeverity::Critical,
                    "°C",
                    now,
                    snap.timestamp_ms,
                ) {
                    active.push(ev);
                }
            }
        }

        active
    }

    #[allow(clippy::too_many_arguments)]
    fn check_rule(
        &mut self,
        rule_id: &'static str,
        title: &str,
        value: f64,
        threshold: f64,
        min_duration: Duration,
        severity: AlertSeverity,
        unit: &str,
        now: Instant,
        timestamp_ms: u64,
    ) -> Option<AlertEvent> {
        if threshold <= 0.0 {
            return None;
        }
        let track = self.tracks.entry(rule_id).or_insert(RuleTrack {
            breached_since: None,
            triggered_at_ms: None,
        });

        if value >= threshold {
            let since = *track.breached_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= min_duration {
                let ts = *track.triggered_at_ms.get_or_insert(timestamp_ms);
                return Some(AlertEvent {
                    rule_id: rule_id.to_string(),
                    severity,
                    title: title.to_string(),
                    message: format!(
                        "{}: {:.1}{} (>= {:.1}{} for {}s)",
                        title,
                        value,
                        unit,
                        threshold,
                        unit,
                        min_duration.as_secs()
                    ),
                    value,
                    threshold,
                    triggered_at_ms: ts,
                });
            }
        } else {
            track.breached_since = None;
            track.triggered_at_ms = None;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::model::CpuFrame;

    #[test]
    fn alert_engine_requires_sustained_breach_duration() {
        let mut cfg = AlertsConfig::default();
        cfg.cpu_high_percent = 80.0;
        cfg.cpu_duration_sec = 5;

        let mut engine = AlertEngine::new(cfg);
        let t0 = Instant::now();

        let snap = SystemSnapshot {
            timestamp_ms: 1000,
            cpu: Some(Arc::new(CpuFrame {
                total_usage_percent: 92.0,
                kernel_usage_percent: 20.0,
                user_usage_percent: 72.0,
                is_hybrid: false,
                p_core_usage_percent: None,
                e_core_usage_percent: None,
                avg_mhz: 4000,
                max_mhz: 4500,
                logical_cores: vec![],
            })),
            ..SystemSnapshot::default()
        };

        // At t=0s, not yet sustained for 5s
        assert!(engine.evaluate(&snap, t0).is_empty());
        // At t=3s, still below 5s
        assert!(engine.evaluate(&snap, t0 + Duration::from_secs(3)).is_empty());
        // At t=5s, alert fires!
        let fired = engine.evaluate(&snap, t0 + Duration::from_secs(5));
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].rule_id, "cpu_high");

        // Drop below threshold -> clears alert & resets breach timer
        let mut cool_snap = snap.clone();
        let mut cpu_cool = (**cool_snap.cpu.as_ref().unwrap()).clone();
        cpu_cool.total_usage_percent = 30.0;
        cool_snap.cpu = Some(Arc::new(cpu_cool));
        assert!(engine
            .evaluate(&cool_snap, t0 + Duration::from_secs(6))
            .is_empty());

        // Brief spike after recovery does not immediately re-trigger
        assert!(engine
            .evaluate(&snap, t0 + Duration::from_secs(7))
            .is_empty());
    }

    #[test]
    fn alert_engine_respects_disabled_flag_and_gpu_temp() {
        let mut cfg = AlertsConfig::default();
        cfg.gpu_temp_high_c = 80;
        cfg.gpu_duration_sec = 0;

        let mut engine = AlertEngine::new(cfg.clone());
        let t0 = Instant::now();
        let snap = SystemSnapshot {
            timestamp_ms: 2000,
            gpus: Some(Arc::new(vec![crate::model::GpuFrame {
                index: 0,
                name: "Mock GPU".into(),
                vendor: "NVIDIA".into(),
                luid_low: 1,
                luid_high: 0,
                utilization_percent: 50.0,
                engine_3d_percent: 50.0,
                engine_copy_percent: 0.0,
                engine_video_decode_percent: 0.0,
                engine_video_encode_percent: 0.0,
                vram_used_bytes: 0,
                vram_total_bytes: 0,
                vram_budget_bytes: 0,
                shared_used_bytes: 0,
                shared_total_bytes: 0,
                temperature_celsius: Some(88),
                power_watts: None,
                fan_percent: None,
                core_clock_mhz: None,
                vendor_enhanced: true,
                sleeping_guarded: false,
            }])),
            ..SystemSnapshot::default()
        };

        let fired = engine.evaluate(&snap, t0);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].rule_id, "gpu_temp_high");

        cfg.enabled = false;
        engine.update_config(cfg);
        assert!(engine.evaluate(&snap, t0 + Duration::from_secs(1)).is_empty());
    }
}
