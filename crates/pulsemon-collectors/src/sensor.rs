use std::time::Duration;

use pulsemon_core::config::SensorConfig;
use pulsemon_core::{
    AppConfig, CapabilityFlags, Collector, CollectorError, CollectorId, CollectorMeta,
    CollectorPayload, PlatformEnv, ProbeOutcome, SampleContext, SensorFrame, SensorMode,
};
use pulsemon_pal_win11::sensor::{query_external_bridge_sensors, query_user_mode_sensors};

pub struct SensorCollector {
    config: SensorConfig,
}

impl SensorCollector {
    pub fn new(config: SensorConfig) -> Self {
        Self { config }
    }
}

impl Collector for SensorCollector {
    fn id(&self) -> CollectorId {
        CollectorId::Sensor
    }

    fn metadata(&self) -> CollectorMeta {
        CollectorMeta {
            id: CollectorId::Sensor,
            description: "Dual-mode sensors: pure user-mode (HVCI-safe) + optional external bridge",
            default_interval: Duration::from_millis(2500),
            capabilities: CapabilityFlags::MAY_BLOCK_IO | CapabilityFlags::SUPPORTS_DEGRADED,
        }
    }

    fn probe(&mut self, _env: &PlatformEnv) -> Result<ProbeOutcome, CollectorError> {
        match self.config.mode {
            SensorMode::UserMode => Ok(ProbeOutcome::Ready),
            SensorMode::Auto => Ok(ProbeOutcome::Ready),
            SensorMode::ExternalBridge => {
                let timeout = Duration::from_millis(self.config.timeout_ms.max(100));
                match query_external_bridge_sensors(&self.config.bridge_url, timeout) {
                    Ok(_) => Ok(ProbeOutcome::Ready),
                    Err(err) => Ok(ProbeOutcome::Degraded(format!(
                        "External bridge unreachable ({}); falling back until available",
                        err
                    ))),
                }
            }
        }
    }

    fn sample(&mut self, _ctx: &mut SampleContext) -> Result<CollectorPayload, CollectorError> {
        let timeout = Duration::from_millis(self.config.timeout_ms.max(100));
        let mut metrics = Vec::new();
        let mut bridge_connected = false;
        let bridge_endpoint = match self.config.mode {
            SensorMode::UserMode => None,
            SensorMode::Auto | SensorMode::ExternalBridge => Some(self.config.bridge_url.clone()),
        };

        match self.config.mode {
            SensorMode::UserMode => {
                metrics.extend(query_user_mode_sensors());
            }
            SensorMode::Auto => {
                metrics.extend(query_user_mode_sensors());
                if let Ok(ext) = query_external_bridge_sensors(&self.config.bridge_url, timeout) {
                    bridge_connected = true;
                    metrics.extend(ext);
                }
            }
            SensorMode::ExternalBridge => {
                match query_external_bridge_sensors(&self.config.bridge_url, timeout) {
                    Ok(ext) => {
                        bridge_connected = true;
                        metrics.extend(ext);
                    }
                    Err(_) => {
                        // Gracefully keep user-mode NVMe/Battery readings visible while bridge is offline
                        metrics.extend(query_user_mode_sensors());
                    }
                }
            }
        }

        Ok(CollectorPayload::Sensor(SensorFrame {
            active_mode: self.config.mode.label().to_string(),
            bridge_connected,
            bridge_endpoint,
            metrics,
        }))
    }

    fn apply_config(&mut self, config: &AppConfig) {
        self.config = config.sensors.clone();
    }
}
