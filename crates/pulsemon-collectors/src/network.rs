use std::collections::HashMap;
use std::time::{Duration, Instant};

use pulsemon_core::{
    CapabilityFlags, Collector, CollectorError, CollectorId, CollectorMeta, CollectorPayload,
    NetIfFrame, NetworkFrame, PlatformEnv, ProbeOutcome, SampleContext,
};
use pulsemon_pal_win11::network::query_network_interfaces;

pub struct NetworkCollector {
    prev_octets: HashMap<u64, (u64, u64)>,
    prev_time: Option<Instant>,
}

impl NetworkCollector {
    pub fn new() -> Self {
        Self {
            prev_octets: HashMap::new(),
            prev_time: None,
        }
    }
}

impl Default for NetworkCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl Collector for NetworkCollector {
    fn id(&self) -> CollectorId {
        CollectorId::Network
    }

    fn metadata(&self) -> CollectorMeta {
        CollectorMeta {
            id: CollectorId::Network,
            description: "Hardware network adapters throughput, link speed & error counters",
            default_interval: Duration::from_millis(1000),
            capabilities: CapabilityFlags::empty(),
        }
    }

    fn probe(&mut self, _env: &PlatformEnv) -> Result<ProbeOutcome, CollectorError> {
        let ifs = query_network_interfaces()?;
        for iface in ifs {
            self.prev_octets
                .insert(iface.luid, (iface.in_octets, iface.out_octets));
        }
        self.prev_time = Some(Instant::now());
        Ok(ProbeOutcome::Ready)
    }

    fn sample(&mut self, ctx: &mut SampleContext) -> Result<CollectorPayload, CollectorError> {
        let raw_ifs = query_network_interfaces()?;
        let elapsed = self
            .prev_time
            .map(|t| ctx.now.saturating_duration_since(t).as_secs_f64())
            .unwrap_or(0.0);

        let mut interfaces = Vec::with_capacity(raw_ifs.len());
        let mut total_rx = 0u64;
        let mut total_tx = 0u64;

        for iface in &raw_ifs {
            let (rx_bps, tx_bps) = if elapsed > 0.05 {
                if let Some(&(prev_in, prev_out)) = self.prev_octets.get(&iface.luid) {
                    let drx = iface.in_octets.saturating_sub(prev_in) as f64 / elapsed;
                    let dtx = iface.out_octets.saturating_sub(prev_out) as f64 / elapsed;
                    (drx as u64, dtx as u64)
                } else {
                    (0, 0)
                }
            } else {
                (0, 0)
            };

            total_rx = total_rx.saturating_add(rx_bps);
            total_tx = total_tx.saturating_add(tx_bps);

            interfaces.push(NetIfFrame {
                luid: iface.luid,
                alias: iface.alias.clone(),
                description: iface.description.clone(),
                is_up: iface.is_up,
                link_speed_bps: iface.link_speed_bps,
                rx_bytes_per_sec: rx_bps,
                tx_bytes_per_sec: tx_bps,
                total_rx_bytes: iface.in_octets,
                total_tx_bytes: iface.out_octets,
                errors: iface.errors,
            });
        }

        // Prioritize active interfaces with highest throughput first.
        interfaces.sort_by(|a, b| {
            b.is_up
                .cmp(&a.is_up)
                .then_with(|| {
                    (b.rx_bytes_per_sec + b.tx_bytes_per_sec)
                        .cmp(&(a.rx_bytes_per_sec + a.tx_bytes_per_sec))
                })
                .then_with(|| b.link_speed_bps.cmp(&a.link_speed_bps))
        });

        self.prev_octets.clear();
        for iface in raw_ifs {
            self.prev_octets
                .insert(iface.luid, (iface.in_octets, iface.out_octets));
        }
        self.prev_time = Some(ctx.now);

        Ok(CollectorPayload::Network(NetworkFrame {
            interfaces,
            total_rx_bytes_per_sec: total_rx,
            total_tx_bytes_per_sec: total_tx,
        }))
    }
}
