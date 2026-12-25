use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use arc_swap::ArcSwap;

use crate::alert::AlertEngine;
use crate::collector::{
    Collector, CollectorPayload, PlatformEnv, ProbeOutcome, SampleContext,
};
use crate::config::AppConfig;
use crate::model::{
    CollectorId, CollectorStatus, DynamicMetric, HistorySnapshot, SystemSnapshot,
};
use crate::ring_buffer::RingBuffer;

const HISTORY_POINTS: usize = 120;
const MAX_BACKOFF_FAILURES: u32 = 8;

pub enum SchedulerCommand {
    SetSubscriptions(HashSet<CollectorId>),
    SetGlobalRefresh(Duration),
    ApplyConfig(AppConfig),
    ForceRefreshAll,
    Pause(bool),
    Shutdown,
}

struct ManagedCollector {
    collector: Box<dyn Collector>,
    interval: Duration,
    next_due: Instant,
    status: CollectorStatus,
    consecutive_failures: u32,
    subscribed: bool,
    was_suspended: bool,
}

#[derive(Default)]
struct HistoryStore {
    cpu_total: RingBuffer<f32, HISTORY_POINTS>,
    memory_percent: RingBuffer<f32, HISTORY_POINTS>,
    gpu_total: RingBuffer<f32, HISTORY_POINTS>,
    disk_read_mbps: RingBuffer<f32, HISTORY_POINTS>,
    disk_write_mbps: RingBuffer<f32, HISTORY_POINTS>,
    net_rx_kbps: RingBuffer<f32, HISTORY_POINTS>,
    net_tx_kbps: RingBuffer<f32, HISTORY_POINTS>,
}

impl HistoryStore {
    fn snapshot(&self) -> HistorySnapshot {
        HistorySnapshot {
            cpu_total: self.cpu_total.to_vec(),
            memory_percent: self.memory_percent.to_vec(),
            gpu_total: self.gpu_total.to_vec(),
            disk_read_mbps: self.disk_read_mbps.to_vec(),
            disk_write_mbps: self.disk_write_mbps.to_vec(),
            net_rx_kbps: self.net_rx_kbps.to_vec(),
            net_tx_kbps: self.net_tx_kbps.to_vec(),
        }
    }
}

pub struct AdaptiveScheduler {
    env: PlatformEnv,
    collectors: Vec<ManagedCollector>,
    snapshot_bus: Arc<ArcSwap<SystemSnapshot>>,
    current: SystemSnapshot,
    history: HistoryStore,
    alert_engine: AlertEngine,
    paused: bool,
    global_scale: f64,
    sequence_id: u64,
}

impl AdaptiveScheduler {
    pub fn new(
        env: PlatformEnv,
        config: &AppConfig,
        raw_collectors: Vec<Box<dyn Collector>>,
        initial_subscriptions: HashSet<CollectorId>,
    ) -> Self {
        let now = Instant::now();
        let mut health = BTreeMap::new();
        let mut managed = Vec::with_capacity(raw_collectors.len());

        for mut c in raw_collectors {
            let id = c.id();
            let meta = c.metadata();
            let key = id.display_name().to_ascii_lowercase();
            let interval_ms = config.interval_for(&key, meta.default_interval.as_millis() as u64);
            let subscribed = initial_subscriptions.contains(&id);

            let status = match c.probe(&env) {
                Ok(ProbeOutcome::Ready) => {
                    if subscribed {
                        CollectorStatus::Active
                    } else {
                        c.on_suspend();
                        CollectorStatus::Suspended
                    }
                }
                Ok(ProbeOutcome::Degraded(msg)) => {
                    if subscribed {
                        CollectorStatus::Degraded(msg)
                    } else {
                        c.on_suspend();
                        CollectorStatus::Suspended
                    }
                }
                Ok(ProbeOutcome::Unsupported(msg)) => CollectorStatus::Unsupported(msg),
                Err(e) => CollectorStatus::Unsupported(e.to_string()),
            };

            health.insert(id.clone(), status.clone());
            let was_suspended = matches!(status, CollectorStatus::Suspended);

            managed.push(ManagedCollector {
                collector: c,
                interval: Duration::from_millis(interval_ms),
                next_due: now,
                status,
                consecutive_failures: 0,
                subscribed,
                was_suspended,
            });
        }

        let current = SystemSnapshot {
            timestamp_ms: now_unix_ms(),
            sequence_id: 0,
            os_label: env.os_label.clone(),
            hostname: env.hostname.clone(),
            is_elevated: env.is_elevated,
            collector_health: Arc::new(health),
            ..SystemSnapshot::default()
        };

        let snapshot_bus = Arc::new(ArcSwap::from_pointee(current.clone()));

        Self {
            env,
            collectors: managed,
            snapshot_bus,
            current,
            history: HistoryStore::default(),
            alert_engine: AlertEngine::new(config.alerts.clone()),
            paused: false,
            global_scale: 1.0,
            sequence_id: 0,
        }
    }

    pub fn snapshot_bus(&self) -> Arc<ArcSwap<SystemSnapshot>> {
        Arc::clone(&self.snapshot_bus)
    }

    /// Execute one synchronous tick for all due & subscribed collectors.
    pub fn tick_once(&mut self, ctx: &mut SampleContext, force: bool) -> bool {
        if self.paused && !force {
            return false;
        }

        let now = ctx.now;
        let mut changed = false;
        let mut health_map = (*self.current.collector_health).clone();
        let mut custom_map: BTreeMap<String, Vec<DynamicMetric>> =
            (*self.current.custom_metrics).clone();

        for mc in &mut self.collectors {
            let id = mc.collector.id();
            if matches!(
                mc.status,
                CollectorStatus::Unsupported(_) | CollectorStatus::Faulted(_)
            ) {
                continue;
            }
            if !mc.subscribed {
                continue;
            }
            if !force && now < mc.next_due {
                continue;
            }

            let effective_interval = Duration::from_millis(
                ((mc.interval.as_millis() as f64) * self.global_scale).max(200.0) as u64,
            );

            match mc.collector.sample(ctx) {
                Ok(payload) => {
                    mc.consecutive_failures = 0;
                    if !matches!(mc.status, CollectorStatus::Degraded(_)) {
                        mc.status = CollectorStatus::Active;
                    }
                    mc.next_due = now + effective_interval;
                    health_map.insert(id, mc.status.clone());

                    match payload {
                        CollectorPayload::Cpu(frame) => {
                            self.history.cpu_total.push(frame.total_usage_percent);
                            self.current.cpu = Some(Arc::new(frame));
                        }
                        CollectorPayload::Memory(mut frame) => {
                            if frame.compressed_bytes.is_none() {
                                frame.compressed_bytes = self
                                    .current
                                    .processes
                                    .as_ref()
                                    .and_then(|p| p.compressed_memory_bytes);
                            }
                            self.history.memory_percent.push(frame.used_percent);
                            self.current.memory = Some(Arc::new(frame));
                        }
                        CollectorPayload::Gpu(frames) => {
                            let max_gpu = frames
                                .iter()
                                .map(|g| g.utilization_percent)
                                .fold(0.0f32, f32::max);
                            self.history.gpu_total.push(max_gpu);
                            self.current.gpus = Some(Arc::new(frames));
                        }
                        CollectorPayload::Disk(frame) => {
                            self.history
                                .disk_read_mbps
                                .push(frame.total_read_bytes_per_sec as f32 / (1024.0 * 1024.0));
                            self.history
                                .disk_write_mbps
                                .push(frame.total_write_bytes_per_sec as f32 / (1024.0 * 1024.0));
                            self.current.disk = Some(Arc::new(frame));
                        }
                        CollectorPayload::Network(frame) => {
                            self.history
                                .net_rx_kbps
                                .push(frame.total_rx_bytes_per_sec as f32 / 1024.0);
                            self.history
                                .net_tx_kbps
                                .push(frame.total_tx_bytes_per_sec as f32 / 1024.0);
                            self.current.network = Some(Arc::new(frame));
                        }
                        CollectorPayload::Process(frame) => {
                            let compressed = frame.compressed_memory_bytes;
                            self.current.processes = Some(Arc::new(frame));
                            if let (Some(comp), Some(mem_arc)) = (compressed, &self.current.memory) {
                                if mem_arc.compressed_bytes != Some(comp) {
                                    let mut mem_copy = (**mem_arc).clone();
                                    mem_copy.compressed_bytes = Some(comp);
                                    self.current.memory = Some(Arc::new(mem_copy));
                                }
                            }
                        }
                        CollectorPayload::Sensor(frame) => {
                            self.current.sensors = Some(Arc::new(frame));
                        }
                        CollectorPayload::Custom { namespace, metrics } => {
                            custom_map.insert(namespace, metrics);
                        }
                    }
                    changed = true;
                }
                Err(err) => {
                    mc.consecutive_failures += 1;
                    if mc.consecutive_failures >= MAX_BACKOFF_FAILURES {
                        mc.status = CollectorStatus::Faulted(err.to_string());
                    } else {
                        let backoff_secs = (1u64 << mc.consecutive_failures.min(6)).min(60);
                        mc.status = CollectorStatus::Backoff {
                            failures: mc.consecutive_failures,
                            reason: err.to_string(),
                        };
                        mc.next_due = now + Duration::from_secs(backoff_secs);
                    }
                    health_map.insert(id, mc.status.clone());
                    changed = true;
                }
            }
        }

        if changed {
            self.sequence_id += 1;
            self.current.sequence_id = self.sequence_id;
            self.current.timestamp_ms = ctx.timestamp_ms;
            self.current.collector_health = Arc::new(health_map);
            self.current.custom_metrics = Arc::new(custom_map);
            self.current.history = Arc::new(self.history.snapshot());
            let alerts = self.alert_engine.evaluate(&self.current, now);
            self.current.active_alerts = Arc::new(alerts);
            self.snapshot_bus.store(Arc::new(self.current.clone()));
        }

        changed
    }

    pub fn update_subscriptions(&mut self, subs: HashSet<CollectorId>) {
        let now = Instant::now();
        let mut health_map = (*self.current.collector_health).clone();

        for mc in &mut self.collectors {
            let id = mc.collector.id();
            let now_sub = subs.contains(&id);
            mc.subscribed = now_sub;

            if matches!(
                mc.status,
                CollectorStatus::Unsupported(_) | CollectorStatus::Faulted(_)
            ) {
                continue;
            }

            if now_sub && mc.was_suspended {
                mc.collector.on_resume();
                mc.was_suspended = false;
                mc.next_due = now;
                mc.status = CollectorStatus::Active;
                health_map.insert(id, mc.status.clone());
            } else if !now_sub && !mc.was_suspended {
                mc.collector.on_suspend();
                mc.was_suspended = true;
                mc.status = CollectorStatus::Suspended;
                health_map.insert(id, mc.status.clone());
            }
        }

        self.current.collector_health = Arc::new(health_map);
        self.snapshot_bus.store(Arc::new(self.current.clone()));
    }

    fn next_wakeup_delay(&self, now: Instant) -> Duration {
        let mut min_delay = Duration::from_millis(250);
        for mc in &self.collectors {
            if !mc.subscribed {
                continue;
            }
            if matches!(
                mc.status,
                CollectorStatus::Unsupported(_) | CollectorStatus::Faulted(_)
            ) {
                continue;
            }
            if mc.next_due <= now {
                return Duration::from_millis(10);
            }
            let delta = mc.next_due.saturating_duration_since(now);
            if delta < min_delay {
                min_delay = delta;
            }
        }
        min_delay.max(Duration::from_millis(25))
    }

    /// Spawn the background scheduler thread and return an EngineHandle for frontends.
    pub fn spawn(mut self) -> EngineHandle {
        let bus = self.snapshot_bus();
        let (cmd_tx, cmd_rx): (Sender<SchedulerCommand>, Receiver<SchedulerCommand>) =
            mpsc::channel();
        let running = Arc::new(AtomicBool::new(true));
        let running_flag = Arc::clone(&running);

        let join_handle = thread::Builder::new()
            .name("pulsemon-scheduler".to_string())
            .spawn(move || {
                let mut ctx = SampleContext::new(Instant::now(), now_unix_ms());
                // Initial warm-up tick immediately so frontends have baseline data fast.
                self.tick_once(&mut ctx, true);

                while running_flag.load(Ordering::Relaxed) {
                    let wait = self.next_wakeup_delay(Instant::now());
                    match cmd_rx.recv_timeout(wait) {
                        Ok(cmd) => {
                            if !self.handle_command(cmd, &mut ctx) {
                                break;
                            }
                            while let Ok(extra) = cmd_rx.try_recv() {
                                if !self.handle_command(extra, &mut ctx) {
                                    return;
                                }
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }

                    ctx.now = Instant::now();
                    ctx.timestamp_ms = now_unix_ms();
                    self.tick_once(&mut ctx, false);
                }
            })
            .expect("failed to spawn pulsemon-scheduler thread");

        EngineHandle {
            bus,
            cmd_tx,
            running,
            join_handle: Some(join_handle),
        }
    }

    fn handle_command(&mut self, cmd: SchedulerCommand, ctx: &mut SampleContext) -> bool {
        match cmd {
            SchedulerCommand::SetSubscriptions(subs) => {
                self.update_subscriptions(subs);
                ctx.now = Instant::now();
                ctx.timestamp_ms = now_unix_ms();
                self.tick_once(ctx, false);
                true
            }
            SchedulerCommand::SetGlobalRefresh(dur) => {
                let base = 1000.0;
                self.global_scale = (dur.as_millis() as f64 / base).clamp(0.2, 10.0);
                true
            }
            SchedulerCommand::ApplyConfig(cfg) => {
                self.global_scale = (cfg.general.refresh_ms as f64 / 1000.0).clamp(0.2, 10.0);
                self.alert_engine.update_config(cfg.alerts.clone());
                for mc in &mut self.collectors {
                    let key = mc.collector.id().display_name().to_ascii_lowercase();
                    let default_ms = mc.collector.metadata().default_interval.as_millis() as u64;
                    mc.interval = Duration::from_millis(cfg.interval_for(&key, default_ms));
                    mc.collector.apply_config(&cfg);
                    if matches!(mc.status, CollectorStatus::Degraded(_)) {
                        mc.status = if mc.subscribed {
                            CollectorStatus::Active
                        } else {
                            CollectorStatus::Suspended
                        };
                    }
                    mc.next_due = Instant::now();
                }
                ctx.now = Instant::now();
                ctx.timestamp_ms = now_unix_ms();
                self.tick_once(ctx, true);
                true
            }
            SchedulerCommand::ForceRefreshAll => {
                for mc in &mut self.collectors {
                    if matches!(mc.status, CollectorStatus::Faulted(_)) {
                        mc.consecutive_failures = 0;
                        if let Ok(ProbeOutcome::Ready) = mc.collector.probe(&self.env) {
                            mc.status = if mc.subscribed {
                                CollectorStatus::Active
                            } else {
                                CollectorStatus::Suspended
                            };
                        }
                    }
                }
                ctx.now = Instant::now();
                ctx.timestamp_ms = now_unix_ms();
                self.tick_once(ctx, true);
                true
            }
            SchedulerCommand::Pause(p) => {
                self.paused = p;
                true
            }
            SchedulerCommand::Shutdown => false,
        }
    }
}

pub struct EngineHandle {
    bus: Arc<ArcSwap<SystemSnapshot>>,
    cmd_tx: Sender<SchedulerCommand>,
    running: Arc<AtomicBool>,
    join_handle: Option<JoinHandle<()>>,
}

impl EngineHandle {
    pub fn snapshot(&self) -> Arc<SystemSnapshot> {
        self.bus.load_full()
    }

    pub fn set_subscriptions(&self, subs: HashSet<CollectorId>) {
        let _ = self.cmd_tx.send(SchedulerCommand::SetSubscriptions(subs));
    }

    pub fn set_paused(&self, paused: bool) {
        let _ = self.cmd_tx.send(SchedulerCommand::Pause(paused));
    }

    pub fn force_refresh(&self) {
        let _ = self.cmd_tx.send(SchedulerCommand::ForceRefreshAll);
    }

    pub fn set_global_refresh(&self, dur: Duration) {
        let _ = self.cmd_tx.send(SchedulerCommand::SetGlobalRefresh(dur));
    }

    pub fn apply_config(&self, config: AppConfig) {
        let _ = self.cmd_tx.send(SchedulerCommand::ApplyConfig(config));
    }

    pub fn shutdown(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        let _ = self.cmd_tx.send(SchedulerCommand::Shutdown);
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::{CapabilityFlags, CollectorError, CollectorMeta};
    use crate::model::CpuFrame;
    use std::sync::atomic::{AtomicUsize, Ordering as AOrd};

    struct MockCpuCollector {
        calls: Arc<AtomicUsize>,
        fail_next: bool,
    }

    impl Collector for MockCpuCollector {
        fn id(&self) -> CollectorId {
            CollectorId::Cpu
        }

        fn metadata(&self) -> CollectorMeta {
            CollectorMeta {
                id: CollectorId::Cpu,
                description: "mock cpu",
                default_interval: Duration::from_millis(200),
                capabilities: CapabilityFlags::empty(),
            }
        }

        fn probe(&mut self, _env: &PlatformEnv) -> Result<ProbeOutcome, CollectorError> {
            Ok(ProbeOutcome::Ready)
        }

        fn sample(&mut self, _ctx: &mut SampleContext) -> Result<CollectorPayload, CollectorError> {
            self.calls.fetch_add(1, AOrd::SeqCst);
            if self.fail_next {
                return Err(CollectorError::Transient("injected failure".into()));
            }
            Ok(CollectorPayload::Cpu(CpuFrame {
                total_usage_percent: 42.5,
                kernel_usage_percent: 10.0,
                user_usage_percent: 32.5,
                is_hybrid: true,
                p_core_usage_percent: Some(50.0),
                e_core_usage_percent: Some(20.0),
                avg_mhz: 3600,
                max_mhz: 5000,
                logical_cores: vec![],
            }))
        }
    }

    #[test]
    fn demand_driven_subscription_suspends_unsubscribed_collectors() {
        let env = PlatformEnv {
            os_label: "Windows 11 Test".into(),
            hostname: "TEST-PC".into(),
            build_number: 26100,
            is_win11: true,
            is_elevated: false,
            logical_processor_count: 16,
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let mock = MockCpuCollector {
            calls: Arc::clone(&calls),
            fail_next: false,
        };
        let cfg = AppConfig::default();

        // Start with NO subscriptions
        let mut sched = AdaptiveScheduler::new(env, &cfg, vec![Box::new(mock)], HashSet::new());
        let mut ctx = SampleContext::new(Instant::now(), 1000);
        assert!(!sched.tick_once(&mut ctx, true));
        assert_eq!(calls.load(AOrd::SeqCst), 0);

        // Subscribe to CPU -> collector wakes up and publishes snapshot
        let mut subs = HashSet::new();
        subs.insert(CollectorId::Cpu);
        sched.update_subscriptions(subs);
        assert!(sched.tick_once(&mut ctx, true));
        assert_eq!(calls.load(AOrd::SeqCst), 1);

        let snap = sched.snapshot_bus().load_full();
        assert_eq!(snap.cpu.as_ref().unwrap().total_usage_percent, 42.5);
        assert_eq!(
            snap.collector_health.get(&CollectorId::Cpu),
            Some(&CollectorStatus::Active)
        );
    }

    #[test]
    fn collector_fault_triggers_backoff_and_faulted_isolation() {
        let env = PlatformEnv {
            os_label: "Windows 11 Test".into(),
            hostname: "TEST-PC".into(),
            build_number: 26100,
            is_win11: true,
            is_elevated: false,
            logical_processor_count: 8,
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let mock = MockCpuCollector {
            calls: Arc::clone(&calls),
            fail_next: true,
        };
        let cfg = AppConfig::default();
        let mut subs = HashSet::new();
        subs.insert(CollectorId::Cpu);

        let mut sched = AdaptiveScheduler::new(env, &cfg, vec![Box::new(mock)], subs);
        let mut ctx = SampleContext::new(Instant::now(), 1000);

        // First failure -> Backoff { failures: 1 }
        sched.tick_once(&mut ctx, true);
        let snap1 = sched.snapshot_bus().load_full();
        assert!(matches!(
            snap1.collector_health.get(&CollectorId::Cpu),
            Some(CollectorStatus::Backoff { failures: 1, .. })
        ));

        // Exceeding MAX_BACKOFF_FAILURES transitions cleanly into Faulted
        for _ in 1..MAX_BACKOFF_FAILURES {
            sched.tick_once(&mut ctx, true);
        }
        let snap_final = sched.snapshot_bus().load_full();
        assert!(matches!(
            snap_final.collector_health.get(&CollectorId::Cpu),
            Some(CollectorStatus::Faulted(_))
        ));

        // Subsequent ticks skip the faulted collector without panicking
        let before = calls.load(AOrd::SeqCst);
        sched.tick_once(&mut ctx, true);
        assert_eq!(calls.load(AOrd::SeqCst), before);
    }
}
