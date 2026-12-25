use std::time::Duration;

use pulsemon_core::{
    CapabilityFlags, Collector, CollectorError, CollectorId, CollectorMeta, CollectorPayload,
    PlatformEnv, ProbeOutcome, SampleContext,
};
use pulsemon_pal_win11::memory::query_memory;

pub struct MemoryCollector;

impl MemoryCollector {
    pub fn new() -> Self {
        Self
    }
}

impl Default for MemoryCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl Collector for MemoryCollector {
    fn id(&self) -> CollectorId {
        CollectorId::Memory
    }

    fn metadata(&self) -> CollectorMeta {
        CollectorMeta {
            id: CollectorId::Memory,
            description: "Physical RAM, commit charge, kernel pools, and Win11 compressed memory",
            default_interval: Duration::from_millis(1000),
            capabilities: CapabilityFlags::empty(),
        }
    }

    fn probe(&mut self, _env: &PlatformEnv) -> Result<ProbeOutcome, CollectorError> {
        let _ = query_memory()?;
        Ok(ProbeOutcome::Ready)
    }

    fn sample(&mut self, _ctx: &mut SampleContext) -> Result<CollectorPayload, CollectorError> {
        let frame = query_memory()?;
        Ok(CollectorPayload::Memory(frame))
    }
}
