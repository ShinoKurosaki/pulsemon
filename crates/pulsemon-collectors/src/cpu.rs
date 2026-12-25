use std::time::Duration;

use pulsemon_core::{
    CapabilityFlags, Collector, CollectorError, CollectorId, CollectorMeta, CollectorPayload,
    CoreKind, CpuFrame, LogicalCoreUsage, PlatformEnv, ProbeOutcome, SampleContext,
};
use pulsemon_pal_win11::cpu::{
    query_cpu_topology, query_processor_frequencies, query_processor_perf_times, CpuTopology,
    RawProcPerfTime,
};

pub struct CpuCollector {
    topology: Option<CpuTopology>,
    prev_times: Vec<RawProcPerfTime>,
}

impl CpuCollector {
    pub fn new() -> Self {
        Self {
            topology: None,
            prev_times: Vec::new(),
        }
    }
}

impl Default for CpuCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl Collector for CpuCollector {
    fn id(&self) -> CollectorId {
        CollectorId::Cpu
    }

    fn metadata(&self) -> CollectorMeta {
        CollectorMeta {
            id: CollectorId::Cpu,
            description: "Windows 11 logical CPU utilization with P/E-core hybrid topology",
            default_interval: Duration::from_millis(1000),
            capabilities: CapabilityFlags::WIN11_ENHANCED,
        }
    }

    fn probe(&mut self, _env: &PlatformEnv) -> Result<ProbeOutcome, CollectorError> {
        self.topology = Some(query_cpu_topology());
        self.prev_times = query_processor_perf_times()?;
        Ok(ProbeOutcome::Ready)
    }

    fn sample(&mut self, _ctx: &mut SampleContext) -> Result<CollectorPayload, CollectorError> {
        let current = query_processor_perf_times()?;
        let topo = self.topology.get_or_insert_with(query_cpu_topology);
        let freqs = query_processor_frequencies(current.len());

        let mut logical_cores = Vec::with_capacity(current.len());
        let mut total_busy = 0u64;
        let mut total_kernel_busy = 0u64;
        let mut total_user_busy = 0u64;
        let mut total_all = 0u64;

        let mut p_sum = 0.0f64;
        let mut p_cnt = 0usize;
        let mut e_sum = 0.0f64;
        let mut e_cnt = 0usize;
        let mut mhz_sum = 0u64;
        let mut max_mhz_overall = 0u32;

        for (i, cur) in current.iter().enumerate() {
            let prev = self.prev_times.get(i).copied().unwrap_or(*cur);
            let d_idle = cur.idle_time.saturating_sub(prev.idle_time).max(0) as u64;
            // On Windows, KernelTime includes IdleTime.
            let d_kernel_total = cur.kernel_time.saturating_sub(prev.kernel_time).max(0) as u64;
            let d_kernel_busy = d_kernel_total.saturating_sub(d_idle);
            let d_user = cur.user_time.saturating_sub(prev.user_time).max(0) as u64;

            let d_total = d_kernel_total.saturating_add(d_user);
            let d_busy = d_kernel_busy.saturating_add(d_user);

            let usage = if d_total > 0 {
                ((d_busy as f64 / d_total as f64) * 100.0).clamp(0.0, 100.0) as f32
            } else {
                0.0
            };

            total_busy = total_busy.saturating_add(d_busy);
            total_kernel_busy = total_kernel_busy.saturating_add(d_kernel_busy);
            total_user_busy = total_user_busy.saturating_add(d_user);
            total_all = total_all.saturating_add(d_total);

            let core_meta = topo.cores.get(i);
            let kind = core_meta.map(|c| c.kind).unwrap_or(CoreKind::Standard);
            let (cur_mhz, max_mhz) = freqs.get(i).copied().unwrap_or((0, 0));
            mhz_sum += cur_mhz as u64;
            max_mhz_overall = max_mhz_overall.max(max_mhz);

            match kind {
                CoreKind::Performance => {
                    p_sum += usage as f64;
                    p_cnt += 1;
                }
                CoreKind::Efficiency => {
                    e_sum += usage as f64;
                    e_cnt += 1;
                }
                CoreKind::Standard => {}
            }

            logical_cores.push(LogicalCoreUsage {
                index: i as u32,
                group: core_meta.map(|c| c.group).unwrap_or(0),
                core_index: core_meta.map(|c| c.core_index).unwrap_or((i & 0xFF) as u8),
                efficiency_class: core_meta.map(|c| c.efficiency_class).unwrap_or(0),
                kind,
                usage_percent: usage,
                current_mhz: cur_mhz,
                max_mhz,
            });
        }

        self.prev_times = current;

        let total_usage_percent = if total_all > 0 {
            ((total_busy as f64 / total_all as f64) * 100.0).clamp(0.0, 100.0) as f32
        } else {
            0.0
        };
        let kernel_usage_percent = if total_all > 0 {
            ((total_kernel_busy as f64 / total_all as f64) * 100.0).clamp(0.0, 100.0) as f32
        } else {
            0.0
        };
        let user_usage_percent = if total_all > 0 {
            ((total_user_busy as f64 / total_all as f64) * 100.0).clamp(0.0, 100.0) as f32
        } else {
            0.0
        };
        let avg_mhz = if !logical_cores.is_empty() {
            (mhz_sum / logical_cores.len() as u64) as u32
        } else {
            0
        };

        Ok(CollectorPayload::Cpu(CpuFrame {
            total_usage_percent,
            kernel_usage_percent,
            user_usage_percent,
            is_hybrid: topo.is_hybrid,
            p_core_usage_percent: if p_cnt > 0 {
                Some((p_sum / p_cnt as f64) as f32)
            } else {
                None
            },
            e_core_usage_percent: if e_cnt > 0 {
                Some((e_sum / e_cnt as f64) as f32)
            } else {
                None
            },
            avg_mhz,
            max_mhz: max_mhz_overall,
            logical_cores,
        }))
    }
}
