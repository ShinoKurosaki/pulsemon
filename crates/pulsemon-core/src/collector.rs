use std::time::{Duration, Instant};

use bitflags::bitflags;
use thiserror::Error;

use crate::config::AppConfig;
use crate::model::{
    CollectorId, CpuFrame, DiskFrame, DynamicMetric, GpuFrame, MemoryFrame, NetworkFrame,
    ProcessTableFrame, SensorFrame,
};

bitflags! {
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub struct CapabilityFlags: u32 {
        const REQUIRES_ADMIN    = 0b0001;
        const SUPPORTS_DEGRADED = 0b0010;
        const MAY_BLOCK_IO      = 0b0100;
        const WIN11_ENHANCED    = 0b1000;
    }
}

#[derive(Clone, Debug)]
pub struct CollectorMeta {
    pub id: CollectorId,
    pub description: &'static str,
    pub default_interval: Duration,
    pub capabilities: CapabilityFlags,
}

#[derive(Clone, Debug)]
pub struct PlatformEnv {
    pub os_label: String,
    pub hostname: String,
    pub build_number: u32,
    pub is_win11: bool,
    pub is_elevated: bool,
    pub logical_processor_count: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProbeOutcome {
    Ready,
    Degraded(String),
    Unsupported(String),
}

#[derive(Debug, Error)]
pub enum CollectorError {
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("platform api failed: {0}")]
    ApiError(String),
    #[error("transient failure: {0}")]
    Transient(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
}

/// Reusable scratch buffers passed into collectors to minimize hot-path heap allocations.
pub struct SampleContext {
    pub now: Instant,
    pub timestamp_ms: u64,
    pub scratch_bytes: Vec<u8>,
}

impl SampleContext {
    pub fn new(now: Instant, timestamp_ms: u64) -> Self {
        Self {
            now,
            timestamp_ms,
            scratch_bytes: Vec::with_capacity(256 * 1024),
        }
    }
}

#[derive(Clone, Debug)]
pub enum CollectorPayload {
    Cpu(CpuFrame),
    Memory(MemoryFrame),
    Gpu(Vec<GpuFrame>),
    Disk(DiskFrame),
    Network(NetworkFrame),
    Process(ProcessTableFrame),
    Sensor(SensorFrame),
    Custom {
        namespace: String,
        metrics: Vec<DynamicMetric>,
    },
}

/// Core contract implemented by every built-in or adapted collector module.
pub trait Collector: Send {
    fn id(&self) -> CollectorId;
    fn metadata(&self) -> CollectorMeta;
    fn probe(&mut self, env: &PlatformEnv) -> Result<ProbeOutcome, CollectorError>;
    fn sample(&mut self, ctx: &mut SampleContext) -> Result<CollectorPayload, CollectorError>;

    /// Called when no frontend view or alert rule subscribes to this collector.
    fn on_suspend(&mut self) {}
    /// Called when a subscriber becomes active again.
    fn on_resume(&mut self) {}
    /// Hot-apply updated user configuration without restarting the engine.
    fn apply_config(&mut self, _config: &AppConfig) {}
}
