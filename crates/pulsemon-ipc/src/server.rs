use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::os::windows::io::FromRawHandle;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use pulsemon_core::{CollectorId, EngineHandle};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};

use crate::protocol::{read_frame, write_frame, IpcRequest, IpcResponse};
use crate::security::PipeSecurityAttributes;

/// Merges demand-driven subscriptions across all concurrently connected GUI/TUI clients
/// plus any daemon baseline subscriptions (e.g., background CSV logging).
struct SubscriptionHub {
    baseline: HashSet<CollectorId>,
    clients: Mutex<HashMap<u64, HashSet<CollectorId>>>,
    next_client_id: AtomicU64,
}

impl SubscriptionHub {
    fn new(baseline: HashSet<CollectorId>) -> Self {
        Self {
            baseline,
            clients: Mutex::new(HashMap::new()),
            next_client_id: AtomicU64::new(1),
        }
    }

    fn allocate_client(&self) -> u64 {
        self.next_client_id.fetch_add(1, Ordering::Relaxed)
    }

    fn update_client(&self, client_id: u64, subs: HashSet<CollectorId>, engine: &EngineHandle) {
        if let Ok(mut map) = self.clients.lock() {
            map.insert(client_id, subs);
            engine.set_subscriptions(self.compute_union(&map));
        }
    }

    fn remove_client(&self, client_id: u64, engine: &EngineHandle) {
        if let Ok(mut map) = self.clients.lock() {
            map.remove(&client_id);
            engine.set_subscriptions(self.compute_union(&map));
        }
    }

    fn compute_union(&self, map: &HashMap<u64, HashSet<CollectorId>>) -> HashSet<CollectorId> {
        let mut union = self.baseline.clone();
        for set in map.values() {
            for id in set {
                union.insert(id.clone());
            }
        }
        union
    }
}

/// Multi-client Windows Named Pipe IPC server backed by an EngineHandle.
pub fn run_named_pipe_server(
    pipe_name: &str,
    engine: Arc<EngineHandle>,
    baseline_subs: HashSet<CollectorId>,
    stop_flag: Arc<AtomicBool>,
) -> std::io::Result<()> {
    let hub = Arc::new(SubscriptionHub::new(baseline_subs));
    let wide_name: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();

    while !stop_flag.load(Ordering::Relaxed) {
        let sec = PipeSecurityAttributes::owner_and_admin_only();
        let sec_ptr = sec
            .as_ref()
            .map(|s| &s.attrs as *const _)
            .unwrap_or(std::ptr::null());

        let pipe_handle = unsafe {
            CreateNamedPipeW(
                wide_name.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                64 * 1024,
                64 * 1024,
                1000,
                sec_ptr,
            )
        };

        if pipe_handle.is_null() || pipe_handle == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }

        let connected = unsafe { ConnectNamedPipe(pipe_handle, std::ptr::null_mut()) };
        if connected == 0 {
            let err = unsafe { GetLastError() };
            if err != ERROR_PIPE_CONNECTED {
                unsafe {
                    CloseHandle(pipe_handle);
                }
                continue;
            }
        }

        if stop_flag.load(Ordering::Relaxed) {
            unsafe {
                DisconnectNamedPipe(pipe_handle);
                CloseHandle(pipe_handle);
            }
            break;
        }

        let client_id = hub.allocate_client();
        let eng = Arc::clone(&engine);
        let hub_ref = Arc::clone(&hub);
        let raw_addr = pipe_handle as usize;

        let _ = thread::Builder::new()
            .name(format!("pulsemon-ipc-c{}", client_id))
            .spawn(move || {
                let raw = raw_addr as windows_sys::Win32::Foundation::HANDLE;
                handle_client(raw, client_id, eng, hub_ref);
            });
    }

    Ok(())
}

fn handle_client(
    pipe_handle: windows_sys::Win32::Foundation::HANDLE,
    client_id: u64,
    engine: Arc<EngineHandle>,
    hub: Arc<SubscriptionHub>,
) {
    let mut file = unsafe { File::from_raw_handle(pipe_handle as *mut std::ffi::c_void) };

    while let Ok(req) = read_frame::<_, IpcRequest>(&mut file) {
        let resp = match req {
            IpcRequest::Ping => IpcResponse::Pong {
                version: env!("CARGO_PKG_VERSION").to_string(),
            },
            IpcRequest::GetSnapshot => {
                let snap = engine.snapshot();
                IpcResponse::Snapshot {
                    snapshot: Box::new((*snap).clone()),
                }
            }
            IpcRequest::SetSubscriptions { collectors } => {
                hub.update_client(client_id, collectors, &engine);
                IpcResponse::Ack
            }
            IpcRequest::SetPaused { paused } => {
                engine.set_paused(paused);
                IpcResponse::Ack
            }
            IpcRequest::ForceRefresh => {
                engine.force_refresh();
                IpcResponse::Ack
            }
            IpcRequest::SetGlobalRefresh { ms } => {
                engine.set_global_refresh(Duration::from_millis(ms.max(200)));
                IpcResponse::Ack
            }
            IpcRequest::ApplyConfig { config } => {
                engine.apply_config(config);
                IpcResponse::Ack
            }
        };

        if write_frame(&mut file, &resp).is_err() {
            break;
        }
    }

    hub.remove_client(client_id, &engine);
}
