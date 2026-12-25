use std::collections::HashMap;
use std::time::{Duration, Instant};

use pulsemon_core::{
    CapabilityFlags, Collector, CollectorError, CollectorId, CollectorMeta, CollectorPayload,
    DiskFrame, PhysicalDiskFrame, PlatformEnv, ProbeOutcome, SampleContext,
};
use pulsemon_pal_win11::disk::{query_physical_disks, query_volumes, RawPhysicalDiskSample};

pub struct DiskCollector {
    prev_samples: HashMap<u32, RawPhysicalDiskSample>,
    prev_time: Option<Instant>,
}

impl DiskCollector {
    pub fn new() -> Self {
        Self {
            prev_samples: HashMap::new(),
            prev_time: None,
        }
    }
}

impl Default for DiskCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl Collector for DiskCollector {
    fn id(&self) -> CollectorId {
        CollectorId::Disk
    }

    fn metadata(&self) -> CollectorMeta {
        CollectorMeta {
            id: CollectorId::Disk,
            description: "Physical drive throughput, IOPS, queue depth, volumes & NVMe temperature",
            default_interval: Duration::from_millis(2000),
            capabilities: CapabilityFlags::MAY_BLOCK_IO | CapabilityFlags::SUPPORTS_DEGRADED,
        }
    }

    fn probe(&mut self, _env: &PlatformEnv) -> Result<ProbeOutcome, CollectorError> {
        let raw = query_physical_disks();
        let any_perf = raw.iter().any(|d| d.perf_available);
        for d in raw {
            self.prev_samples.insert(d.index, d);
        }
        self.prev_time = Some(Instant::now());
        if any_perf {
            Ok(ProbeOutcome::Ready)
        } else {
            Ok(ProbeOutcome::Degraded(
                "Volume space & NVMe temp active; disk IOCTL counters require diskperf/elevation"
                    .to_string(),
            ))
        }
    }

    fn sample(&mut self, ctx: &mut SampleContext) -> Result<CollectorPayload, CollectorError> {
        let volumes = query_volumes();
        let current = query_physical_disks();
        let elapsed = self
            .prev_time
            .map(|t| ctx.now.saturating_duration_since(t).as_secs_f64())
            .unwrap_or(0.0);

        let mut physical_disks = Vec::with_capacity(current.len());
        let mut total_read = 0u64;
        let mut total_write = 0u64;

        for cur in &current {
            let (read_bps, write_bps, read_iops, write_iops) =
                if cur.perf_available && elapsed > 0.05 {
                    if let Some(prev) = self.prev_samples.get(&cur.index) {
                        let dr = cur.bytes_read.saturating_sub(prev.bytes_read) as f64 / elapsed;
                        let dw =
                            cur.bytes_written.saturating_sub(prev.bytes_written) as f64 / elapsed;
                        let dri = cur.read_count.saturating_sub(prev.read_count) as f64 / elapsed;
                        let dwi = cur.write_count.saturating_sub(prev.write_count) as f64 / elapsed;
                        (dr as u64, dw as u64, dri as u32, dwi as u32)
                    } else {
                        (0, 0, 0, 0)
                    }
                } else {
                    (0, 0, 0, 0)
                };

            total_read = total_read.saturating_add(read_bps);
            total_write = total_write.saturating_add(write_bps);

            physical_disks.push(PhysicalDiskFrame {
                index: cur.index,
                name: cur.name.clone(),
                read_bytes_per_sec: read_bps,
                write_bytes_per_sec: write_bps,
                read_iops,
                write_iops,
                queue_depth: cur.queue_depth,
                temperature_celsius: cur.temperature_celsius,
                perf_available: cur.perf_available,
            });
        }

        self.prev_samples.clear();
        for d in current {
            self.prev_samples.insert(d.index, d);
        }
        self.prev_time = Some(ctx.now);

        Ok(CollectorPayload::Disk(DiskFrame {
            physical_disks,
            volumes,
            total_read_bytes_per_sec: total_read,
            total_write_bytes_per_sec: total_write,
        }))
    }
}
