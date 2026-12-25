use std::collections::HashMap;
use std::time::{Duration, Instant};

use pulsemon_core::{
    AppConfig, CapabilityFlags, Collector, CollectorError, CollectorId, CollectorMeta,
    CollectorPayload, GpuFrame, PlatformEnv, ProbeOutcome, SampleContext,
};
use pulsemon_pal_win11::gpu::{query_gpus, GpuEngineKind, NvmlSession};

pub struct GpuCollector {
    d3cold_anti_wake: bool,
    prev_nodes: HashMap<(u32, i32, u32), u64>,
    prev_time: Option<Instant>,
    nvml: Option<NvmlSession>,
    nvml_checked: bool,
}

impl GpuCollector {
    pub fn new(d3cold_anti_wake: bool) -> Self {
        Self {
            d3cold_anti_wake,
            prev_nodes: HashMap::new(),
            prev_time: None,
            nvml: None,
            nvml_checked: false,
        }
    }
}

impl Collector for GpuCollector {
    fn id(&self) -> CollectorId {
        CollectorId::Gpu
    }

    fn metadata(&self) -> CollectorMeta {
        CollectorMeta {
            id: CollectorId::Gpu,
            description: "Universal DXGI + D3DKMT GPU engines & VRAM with optional NVML telemetry",
            default_interval: Duration::from_millis(1000),
            capabilities: CapabilityFlags::WIN11_ENHANCED | CapabilityFlags::SUPPORTS_DEGRADED,
        }
    }

    fn probe(&mut self, _env: &PlatformEnv) -> Result<ProbeOutcome, CollectorError> {
        let adapters = query_gpus()?;
        if adapters.is_empty() {
            return Ok(ProbeOutcome::Unsupported(
                "No hardware DXGI GPU adapter found".to_string(),
            ));
        }

        for a in &adapters {
            for n in &a.nodes {
                self.prev_nodes
                    .insert((a.luid.low_part, a.luid.high_part, n.node_id), n.running_time_100ns);
            }
        }
        self.prev_time = Some(Instant::now());
        Ok(ProbeOutcome::Ready)
    }

    fn sample(&mut self, ctx: &mut SampleContext) -> Result<CollectorPayload, CollectorError> {
        let adapters = query_gpus()?;
        let elapsed_100ns = self
            .prev_time
            .map(|t| ctx.now.saturating_duration_since(t).as_secs_f64() * 10_000_000.0)
            .unwrap_or(0.0);

        let is_multi_gpu = adapters.len() > 1;
        let mut next_nodes = HashMap::new();
        let mut frames = Vec::with_capacity(adapters.len());
        let mut should_poll_nvml = false;

        for a in &adapters {
            let mut max_3d = 0.0f32;
            let mut max_copy = 0.0f32;
            let mut max_vdec = 0.0f32;
            let mut max_venc = 0.0f32;
            let mut max_overall = 0.0f32;

            for n in &a.nodes {
                let key = (a.luid.low_part, a.luid.high_part, n.node_id);
                let pct = if elapsed_100ns > 100_000.0 {
                    if let Some(&prev_rt) = self.prev_nodes.get(&key) {
                        let delta = n.running_time_100ns.saturating_sub(prev_rt) as f64;
                        ((delta / elapsed_100ns) * 100.0).clamp(0.0, 100.0) as f32
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };

                next_nodes.insert(key, n.running_time_100ns);
                max_overall = max_overall.max(pct);

                match n.engine_kind {
                    GpuEngineKind::ThreeD => max_3d = max_3d.max(pct),
                    GpuEngineKind::Copy => max_copy = max_copy.max(pct),
                    GpuEngineKind::VideoDecode => max_vdec = max_vdec.max(pct),
                    GpuEngineKind::VideoEncode => max_venc = max_venc.max(pct),
                    GpuEngineKind::Other => {}
                }
            }

            // Notebook Optimus D3cold anti-wake guard:
            // Avoid polling vendor NVML when an auxiliary dGPU appears completely idle.
            let is_nvidia = a.vendor_id == 0x10DE;
            let sleeping_guarded = is_nvidia
                && self.d3cold_anti_wake
                && is_multi_gpu
                && max_overall < 0.5
                && a.vram_used_bytes < 64 * 1024 * 1024;

            if is_nvidia && !sleeping_guarded {
                should_poll_nvml = true;
            }

            frames.push(GpuFrame {
                index: a.index,
                name: a.name.clone(),
                vendor: a.vendor_name.clone(),
                luid_low: a.luid.low_part,
                luid_high: a.luid.high_part,
                utilization_percent: max_overall,
                engine_3d_percent: max_3d,
                engine_copy_percent: max_copy,
                engine_video_decode_percent: max_vdec,
                engine_video_encode_percent: max_venc,
                vram_used_bytes: a.vram_used_bytes,
                vram_total_bytes: a.vram_total_bytes,
                vram_budget_bytes: a.vram_budget_bytes,
                shared_used_bytes: a.shared_used_bytes,
                shared_total_bytes: a.shared_total_bytes,
                temperature_celsius: None,
                power_watts: None,
                fan_percent: None,
                core_clock_mhz: None,
                vendor_enhanced: false,
                sleeping_guarded,
            });
        }

        // Lazily load and query NVML only if an active NVIDIA GPU is present.
        if should_poll_nvml {
            if !self.nvml_checked {
                self.nvml = NvmlSession::try_load();
                self.nvml_checked = true;
            }
            if let Some(nvml) = &self.nvml {
                let telemetry = nvml.query_all();
                for frame in frames.iter_mut().filter(|f| f.vendor == "NVIDIA" && !f.sleeping_guarded)
                {
                    if let Some(t) = telemetry
                        .iter()
                        .find(|t| {
                            frame.name.to_ascii_lowercase().contains(&t.name.to_ascii_lowercase())
                                || t.name.to_ascii_lowercase().contains(&frame.name.to_ascii_lowercase())
                        })
                        .or_else(|| telemetry.first())
                    {
                        frame.temperature_celsius = t.temperature_celsius;
                        frame.power_watts = t.power_watts;
                        frame.fan_percent = t.fan_percent;
                        frame.core_clock_mhz = t.core_clock_mhz;
                        frame.vendor_enhanced = true;
                    }
                }
            }
        }

        self.prev_nodes = next_nodes;
        self.prev_time = Some(ctx.now);

        Ok(CollectorPayload::Gpu(frames))
    }

    fn apply_config(&mut self, config: &AppConfig) {
        self.d3cold_anti_wake = config.modules.gpu_d3cold_anti_wake;
    }
}
