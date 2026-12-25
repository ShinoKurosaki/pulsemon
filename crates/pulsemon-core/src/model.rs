use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::alert::AlertEvent;

/// Unique identifier for built-in and external collector modules.
/// Serializes as a flat string (`"cpu"`, `"plugin:system_uptime"`) so it is always a valid JSON map key.
#[derive(Clone, Debug, Hash, Eq, PartialEq, Ord, PartialOrd)]
pub enum CollectorId {
    Cpu,
    Memory,
    Gpu,
    Disk,
    Network,
    Process,
    Sensor,
    Plugin(String),
}

impl CollectorId {
    pub fn as_wire_key(&self) -> String {
        match self {
            Self::Cpu => "cpu".to_string(),
            Self::Memory => "memory".to_string(),
            Self::Gpu => "gpu".to_string(),
            Self::Disk => "disk".to_string(),
            Self::Network => "network".to_string(),
            Self::Process => "process".to_string(),
            Self::Sensor => "sensor".to_string(),
            Self::Plugin(name) => format!("plugin:{}", name),
        }
    }

    pub fn from_wire_key(s: &str) -> Self {
        match s {
            "cpu" => Self::Cpu,
            "memory" => Self::Memory,
            "gpu" => Self::Gpu,
            "disk" => Self::Disk,
            "network" => Self::Network,
            "process" => Self::Process,
            "sensor" => Self::Sensor,
            other => {
                let name = other.strip_prefix("plugin:").unwrap_or(other);
                Self::Plugin(name.to_string())
            }
        }
    }

    pub fn display_name(&self) -> &str {
        match self {
            Self::Cpu => "CPU",
            Self::Memory => "Memory",
            Self::Gpu => "GPU",
            Self::Disk => "Disk",
            Self::Network => "Network",
            Self::Process => "Process",
            Self::Sensor => "Sensor",
            Self::Plugin(name) => name.as_str(),
        }
    }
}

impl Serialize for CollectorId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.as_wire_key())
    }
}

impl<'de> Deserialize<'de> for CollectorId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Ok(Self::from_wire_key(&s))
    }
}

/// Health state of a collector tracked by the AdaptiveScheduler.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum CollectorStatus {
    Active,
    Suspended,
    Degraded(String),
    Unsupported(String),
    Backoff { failures: u32, reason: String },
    Faulted(String),
}

/// Core architectural class for Windows 11 hybrid CPUs (Intel P/E-Core, ARM big.LITTLE).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum CoreKind {
    Performance,
    Efficiency,
    Standard,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LogicalCoreUsage {
    pub index: u32,
    pub group: u16,
    pub core_index: u8,
    pub efficiency_class: u8,
    pub kind: CoreKind,
    pub usage_percent: f32,
    pub current_mhz: u32,
    pub max_mhz: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CpuFrame {
    pub total_usage_percent: f32,
    pub kernel_usage_percent: f32,
    pub user_usage_percent: f32,
    pub is_hybrid: bool,
    pub p_core_usage_percent: Option<f32>,
    pub e_core_usage_percent: Option<f32>,
    pub avg_mhz: u32,
    pub max_mhz: u32,
    pub logical_cores: Vec<LogicalCoreUsage>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryFrame {
    pub total_phys_bytes: u64,
    pub avail_phys_bytes: u64,
    pub used_phys_bytes: u64,
    pub used_percent: f32,
    pub commit_total_bytes: u64,
    pub commit_limit_bytes: u64,
    pub kernel_paged_bytes: u64,
    pub kernel_nonpaged_bytes: u64,
    pub system_cache_bytes: u64,
    /// Filled from the Windows 11 "Memory Compression" system process when available.
    pub compressed_bytes: Option<u64>,
    pub process_count: u32,
    pub thread_count: u32,
    pub handle_count: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GpuFrame {
    pub index: u32,
    pub name: String,
    pub vendor: String,
    pub luid_low: u32,
    pub luid_high: i32,
    pub utilization_percent: f32,
    pub engine_3d_percent: f32,
    pub engine_copy_percent: f32,
    pub engine_video_decode_percent: f32,
    pub engine_video_encode_percent: f32,
    pub vram_used_bytes: u64,
    pub vram_total_bytes: u64,
    pub vram_budget_bytes: u64,
    pub shared_used_bytes: u64,
    pub shared_total_bytes: u64,
    pub temperature_celsius: Option<i32>,
    pub power_watts: Option<f32>,
    pub fan_percent: Option<u32>,
    pub core_clock_mhz: Option<u32>,
    pub vendor_enhanced: bool,
    pub sleeping_guarded: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VolumeUsage {
    pub mount_point: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub used_bytes: u64,
    pub used_percent: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PhysicalDiskFrame {
    pub index: u32,
    pub name: String,
    pub read_bytes_per_sec: u64,
    pub write_bytes_per_sec: u64,
    pub read_iops: u32,
    pub write_iops: u32,
    pub queue_depth: u32,
    pub temperature_celsius: Option<i16>,
    pub perf_available: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiskFrame {
    pub physical_disks: Vec<PhysicalDiskFrame>,
    pub volumes: Vec<VolumeUsage>,
    pub total_read_bytes_per_sec: u64,
    pub total_write_bytes_per_sec: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NetIfFrame {
    pub luid: u64,
    pub alias: String,
    pub description: String,
    pub is_up: bool,
    pub link_speed_bps: u64,
    pub rx_bytes_per_sec: u64,
    pub tx_bytes_per_sec: u64,
    pub total_rx_bytes: u64,
    pub total_tx_bytes: u64,
    pub errors: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NetworkFrame {
    pub interfaces: Vec<NetIfFrame>,
    pub total_rx_bytes_per_sec: u64,
    pub total_tx_bytes_per_sec: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessEntry {
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
    pub cpu_percent: f32,
    pub working_set_bytes: u64,
    pub private_commit_bytes: u64,
    pub io_read_bytes_per_sec: u64,
    pub io_write_bytes_per_sec: u64,
    pub thread_count: u32,
    pub handle_count: u32,
    /// Windows 11 Efficiency Mode (EcoQoS / PROCESS_POWER_THROTTLING_EXECUTION_SPEED)
    pub eco_qos: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessTableFrame {
    pub total_processes: usize,
    pub total_threads: u32,
    pub total_handles: u32,
    pub compressed_memory_bytes: Option<u64>,
    pub entries: Vec<ProcessEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum MetricValue {
    Float(f64),
    Int(i64),
    Bool(bool),
    Text(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum MetricUnit {
    Percent,
    Bytes,
    BytesPerSec,
    Celsius,
    Rpm,
    Watts,
    Volts,
    MHz,
    None,
    Custom(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ChartHint {
    Line,
    Sparkline,
    Bar,
    Gauge,
    TextOnly,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DynamicMetric {
    pub key: String,
    pub label: String,
    pub category: String,
    pub value: MetricValue,
    pub unit: MetricUnit,
    pub chart_hint: ChartHint,
    pub source: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SensorFrame {
    pub active_mode: String,
    pub bridge_connected: bool,
    pub bridge_endpoint: Option<String>,
    pub metrics: Vec<DynamicMetric>,
}

/// Time-series history arrays stored compactly for sparklines and charts.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HistorySnapshot {
    pub cpu_total: Vec<f32>,
    pub memory_percent: Vec<f32>,
    pub gpu_total: Vec<f32>,
    pub disk_read_mbps: Vec<f32>,
    pub disk_write_mbps: Vec<f32>,
    pub net_rx_kbps: Vec<f32>,
    pub net_tx_kbps: Vec<f32>,
}

/// Immutable global snapshot published lock-free via ArcSwap.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SystemSnapshot {
    pub timestamp_ms: u64,
    pub sequence_id: u64,
    pub os_label: String,
    pub hostname: String,
    pub is_elevated: bool,
    pub cpu: Option<Arc<CpuFrame>>,
    pub memory: Option<Arc<MemoryFrame>>,
    pub gpus: Option<Arc<Vec<GpuFrame>>>,
    pub disk: Option<Arc<DiskFrame>>,
    pub network: Option<Arc<NetworkFrame>>,
    pub processes: Option<Arc<ProcessTableFrame>>,
    pub sensors: Option<Arc<SensorFrame>>,
    pub custom_metrics: Arc<BTreeMap<String, Vec<DynamicMetric>>>,
    pub collector_health: Arc<BTreeMap<CollectorId, CollectorStatus>>,
    pub active_alerts: Arc<Vec<AlertEvent>>,
    pub history: Arc<HistorySnapshot>,
}
