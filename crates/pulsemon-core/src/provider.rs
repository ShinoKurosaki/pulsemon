use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use crate::config::AppConfig;
use crate::model::{CollectorId, SystemSnapshot};
use crate::scheduler::EngineHandle;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReplayProgress {
    pub current_frame: usize,
    pub total_frames: usize,
    pub paused: bool,
    pub finished: bool,
    pub looping: bool,
}

/// Presentation-facing data provider abstraction.
/// Phase 1/2 uses `InProcessProvider`; Phase 3 adds `NamedPipeProvider`; Phase 4 adds `ReplayProvider`.
pub trait DataProvider {
    fn snapshot(&self) -> Arc<SystemSnapshot>;
    fn set_subscriptions(&self, subs: HashSet<CollectorId>);
    fn set_paused(&self, paused: bool);
    fn force_refresh(&self);
    fn set_global_refresh(&self, dur: Duration);
    fn apply_config(&self, config: AppConfig);

    /// Returns Some(ReplayProgress) when backed by an offline `.pmrec` ReplayProvider.
    fn replay_progress(&self) -> Option<ReplayProgress> {
        None
    }
    fn replay_seek(&self, _frame_index: usize) {}
    fn replay_restart(&self) {}
    fn replay_set_loop(&self, _looping: bool) {}
}

pub struct InProcessProvider {
    engine: EngineHandle,
}

impl InProcessProvider {
    pub fn new(engine: EngineHandle) -> Self {
        Self { engine }
    }
}

impl DataProvider for InProcessProvider {
    fn snapshot(&self) -> Arc<SystemSnapshot> {
        self.engine.snapshot()
    }

    fn set_subscriptions(&self, subs: HashSet<CollectorId>) {
        self.engine.set_subscriptions(subs);
    }

    fn set_paused(&self, paused: bool) {
        self.engine.set_paused(paused);
    }

    fn force_refresh(&self) {
        self.engine.force_refresh();
    }

    fn set_global_refresh(&self, dur: Duration) {
        self.engine.set_global_refresh(dur);
    }

    fn apply_config(&self, config: AppConfig) {
        self.engine.apply_config(config);
    }
}
