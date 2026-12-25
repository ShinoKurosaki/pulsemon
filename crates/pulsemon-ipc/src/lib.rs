pub mod client;
pub mod protocol;
pub mod security;
pub mod server;

pub use client::{fetch_snapshot_once, NamedPipeProvider};
pub use protocol::{IpcRequest, IpcResponse, DEFAULT_PIPE_NAME};
pub use server::run_named_pipe_server;

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    use pulsemon_core::{
        AdaptiveScheduler, AppConfig, CollectorId, DataProvider, PlatformEnv,
    };

    use crate::{fetch_snapshot_once, run_named_pipe_server, NamedPipeProvider};

    #[test]
    fn named_pipe_roundtrip_and_provider_sync() {
        let pipe_name = format!(r"\\.\pipe\PulseMon.Test.{}", std::process::id());
        let env = PlatformEnv {
            os_label: "Windows 11 Test".into(),
            hostname: "IPC-HOST".into(),
            build_number: 26100,
            is_win11: true,
            is_elevated: false,
            logical_processor_count: 8,
        };
        let cfg = AppConfig::default();
        let sched = AdaptiveScheduler::new(env, &cfg, vec![], HashSet::new());
        let engine = Arc::new(sched.spawn());

        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let pipe_srv = pipe_name.clone();
        let eng_srv = Arc::clone(&engine);

        thread::spawn(move || {
            let _ = run_named_pipe_server(&pipe_srv, eng_srv, HashSet::new(), stop_srv);
        });

        thread::sleep(Duration::from_millis(80));

        // 1. Synchronous one-shot query
        let snap = fetch_snapshot_once(&pipe_name, HashSet::new(), Duration::ZERO)
            .expect("one-shot IPC snapshot should succeed");
        assert_eq!(snap.hostname, "IPC-HOST");

        // 2. Persistent NamedPipeProvider (DataProvider trait)
        let provider = NamedPipeProvider::connect(pipe_name.clone(), 200)
            .expect("NamedPipeProvider connect should succeed");
        let mut subs = HashSet::new();
        subs.insert(CollectorId::Cpu);
        subs.insert(CollectorId::Plugin("demo_plugin".into()));
        provider.set_subscriptions(subs);
        provider.set_paused(true);
        provider.set_paused(false);
        provider.force_refresh();
        assert_eq!(provider.snapshot().hostname, "IPC-HOST");

        // 3. Second concurrent client shares the same daemon pipe cleanly
        let provider2 = NamedPipeProvider::connect(pipe_name.clone(), 200)
            .expect("Second concurrent client should connect");
        assert_eq!(provider2.snapshot().hostname, "IPC-HOST");
        drop(provider2);
        drop(provider);

        stop.store(true, Ordering::Relaxed);
    }
}
