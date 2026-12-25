use std::collections::HashMap;
use std::time::{Duration, Instant};

use pulsemon_core::{
    CapabilityFlags, Collector, CollectorError, CollectorId, CollectorMeta, CollectorPayload,
    PlatformEnv, ProbeOutcome, ProcessEntry, ProcessTableFrame, SampleContext,
};
use pulsemon_pal_win11::process::{is_process_eco_qos, query_processes};

struct PrevProc {
    cpu_time_100ns: u64,
    read_bytes: u64,
    write_bytes: u64,
}

pub struct ProcessCollector {
    detect_eco_qos: bool,
    max_rows: usize,
    logical_cpus: u32,
    prev_map: HashMap<u32, PrevProc>,
    prev_time: Option<Instant>,
}

impl ProcessCollector {
    pub fn new(detect_eco_qos: bool, max_rows: usize) -> Self {
        Self {
            detect_eco_qos,
            max_rows: max_rows.max(20),
            logical_cpus: 1,
            prev_map: HashMap::new(),
            prev_time: None,
        }
    }
}

impl Collector for ProcessCollector {
    fn id(&self) -> CollectorId {
        CollectorId::Process
    }

    fn metadata(&self) -> CollectorMeta {
        CollectorMeta {
            id: CollectorId::Process,
            description: "Single-syscall NT process table with Win11 EcoQoS & Memory Compression",
            default_interval: Duration::from_millis(2000),
            capabilities: CapabilityFlags::WIN11_ENHANCED | CapabilityFlags::SUPPORTS_DEGRADED,
        }
    }

    fn probe(&mut self, env: &PlatformEnv) -> Result<ProbeOutcome, CollectorError> {
        self.logical_cpus = env.logical_processor_count.max(1);
        let mut scratch = Vec::with_capacity(256 * 1024);
        let raw = query_processes(&mut scratch)?;
        for p in raw {
            self.prev_map.insert(
                p.pid,
                PrevProc {
                    cpu_time_100ns: p.cpu_time_100ns,
                    read_bytes: p.read_transfer_bytes,
                    write_bytes: p.write_transfer_bytes,
                },
            );
        }
        self.prev_time = Some(Instant::now());
        Ok(ProbeOutcome::Ready)
    }

    fn sample(&mut self, ctx: &mut SampleContext) -> Result<CollectorPayload, CollectorError> {
        let raw = query_processes(&mut ctx.scratch_bytes)?;
        let elapsed_secs = self
            .prev_time
            .map(|t| ctx.now.saturating_duration_since(t).as_secs_f64())
            .unwrap_or(0.0);
        // 100ns units elapsed across all logical processors
        let denom_100ns = elapsed_secs * 10_000_000.0 * (self.logical_cpus as f64);

        let total_processes = raw.len();
        let mut total_threads = 0u32;
        let mut total_handles = 0u32;
        let mut compressed_memory_bytes = None;
        let mut entries = Vec::with_capacity(raw.len());
        let mut next_map = HashMap::with_capacity(raw.len());

        for p in raw {
            total_threads = total_threads.saturating_add(p.thread_count);
            total_handles = total_handles.saturating_add(p.handle_count);

            if p.name.eq_ignore_ascii_case("Memory Compression") {
                compressed_memory_bytes = Some(p.working_set_bytes);
            }

            let (cpu_percent, io_r_bps, io_w_bps) = if elapsed_secs > 0.05 && denom_100ns > 0.0 {
                if let Some(prev) = self.prev_map.get(&p.pid) {
                    let d_cpu = p.cpu_time_100ns.saturating_sub(prev.cpu_time_100ns) as f64;
                    let cpu_pct = if p.pid == 0 {
                        0.0
                    } else {
                        ((d_cpu / denom_100ns) * 100.0).clamp(0.0, 100.0) as f32
                    };
                    let dr = p.read_transfer_bytes.saturating_sub(prev.read_bytes) as f64
                        / elapsed_secs;
                    let dw = p.write_transfer_bytes.saturating_sub(prev.write_bytes) as f64
                        / elapsed_secs;
                    (cpu_pct, dr as u64, dw as u64)
                } else {
                    (0.0, 0, 0)
                }
            } else {
                (0.0, 0, 0)
            };

            next_map.insert(
                p.pid,
                PrevProc {
                    cpu_time_100ns: p.cpu_time_100ns,
                    read_bytes: p.read_transfer_bytes,
                    write_bytes: p.write_transfer_bytes,
                },
            );

            // Skip System Idle Process from user-facing table
            if p.pid == 0 {
                continue;
            }

            entries.push(ProcessEntry {
                pid: p.pid,
                parent_pid: p.parent_pid,
                name: p.name,
                cpu_percent,
                working_set_bytes: p.working_set_bytes,
                private_commit_bytes: p.private_commit_bytes,
                io_read_bytes_per_sec: io_r_bps,
                io_write_bytes_per_sec: io_w_bps,
                thread_count: p.thread_count,
                handle_count: p.handle_count,
                eco_qos: false,
            });
        }

        // Default rank by CPU desc, then Working Set desc, and trim before querying EcoQoS
        // so we only issue lightweight OpenProcess queries for visible top processes.
        entries.sort_by(|a, b| {
            b.cpu_percent
                .partial_cmp(&a.cpu_percent)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.working_set_bytes.cmp(&a.working_set_bytes))
        });
        entries.truncate(self.max_rows);

        if self.detect_eco_qos {
            for e in &mut entries {
                e.eco_qos = is_process_eco_qos(e.pid);
            }
        }

        self.prev_map = next_map;
        self.prev_time = Some(ctx.now);

        Ok(CollectorPayload::Process(ProcessTableFrame {
            total_processes,
            total_threads,
            total_handles,
            compressed_memory_bytes,
            entries,
        }))
    }
}
