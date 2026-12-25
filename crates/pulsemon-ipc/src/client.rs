use std::collections::HashSet;
use std::fs::File;
use std::io;
use std::os::windows::io::FromRawHandle;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use arc_swap::ArcSwap;
use pulsemon_core::{AppConfig, CollectorId, DataProvider, SystemSnapshot};
use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, OPEN_EXISTING};
use windows_sys::Win32::System::Pipes::WaitNamedPipeW;

use crate::protocol::{read_frame, write_frame, IpcRequest, IpcResponse};

fn connect_pipe(pipe_name: &str, timeout_ms: u32) -> io::Result<File> {
    let wide: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = WaitNamedPipeW(wide.as_ptr(), timeout_ms);
        let handle = CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(File::from_raw_handle(handle as *mut std::ffi::c_void))
    }
}

/// One-shot synchronous query against a running `pulsemon-svc` daemon (for CLI `--daemon --dump`/`--json`).
pub fn fetch_snapshot_once(
    pipe_name: &str,
    subs: HashSet<CollectorId>,
    wait_delta: Duration,
) -> io::Result<SystemSnapshot> {
    let mut pipe = connect_pipe(pipe_name, 1500)?;
    write_frame(&mut pipe, &IpcRequest::SetSubscriptions { collectors: subs })?;
    let _: IpcResponse = read_frame(&mut pipe)?;

    if !wait_delta.is_zero() {
        write_frame(&mut pipe, &IpcRequest::ForceRefresh)?;
        let _: IpcResponse = read_frame(&mut pipe)?;
        thread::sleep(wait_delta);
    }

    write_frame(&mut pipe, &IpcRequest::GetSnapshot)?;
    match read_frame::<_, IpcResponse>(&mut pipe)? {
        IpcResponse::Snapshot { snapshot } => Ok(*snapshot),
        IpcResponse::Error { message } => Err(io::Error::new(io::ErrorKind::Other, message)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected IPC response",
        )),
    }
}

enum ClientCmd {
    SetSubscriptions(HashSet<CollectorId>),
    SetPaused(bool),
    ForceRefresh,
    SetGlobalRefresh(Duration),
    ApplyConfig(AppConfig),
    Shutdown,
}

/// Presentation-facing DataProvider that connects over Windows Named Pipe to `pulsemon-svc`.
/// Maintains a lock-free `ArcSwap<SystemSnapshot>` cache so GUI/TUI never block on IPC I/O.
pub struct NamedPipeProvider {
    bus: Arc<ArcSwap<SystemSnapshot>>,
    tx: Sender<ClientCmd>,
    running: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl NamedPipeProvider {
    pub fn connect(pipe_name: String, initial_refresh_ms: u64) -> io::Result<Self> {
        // Verify daemon reachability upfront so callers get immediate actionable errors.
        let mut initial_pipe = connect_pipe(&pipe_name, 1200)?;
        write_frame(&mut initial_pipe, &IpcRequest::Ping)?;
        let _: IpcResponse = read_frame(&mut initial_pipe)?;
        write_frame(&mut initial_pipe, &IpcRequest::GetSnapshot)?;
        let initial_snap = match read_frame::<_, IpcResponse>(&mut initial_pipe)? {
            IpcResponse::Snapshot { snapshot } => *snapshot,
            _ => SystemSnapshot::default(),
        };

        let bus = Arc::new(ArcSwap::from_pointee(initial_snap));
        let bus_bg = Arc::clone(&bus);
        let (tx, rx): (Sender<ClientCmd>, Receiver<ClientCmd>) = mpsc::channel();
        let running = Arc::new(AtomicBool::new(true));
        let running_bg = Arc::clone(&running);

        let worker = thread::Builder::new()
            .name("pulsemon-ipc-client".to_string())
            .spawn(move || {
                let mut pipe_opt = Some(initial_pipe);
                let mut poll_ms = initial_refresh_ms.clamp(200, 3000);
                let mut last_subs: Option<HashSet<CollectorId>> = None;

                while running_bg.load(Ordering::Relaxed) {
                    // Reconnect transparently if daemon restarted
                    if pipe_opt.is_none() {
                        if let Ok(mut p) = connect_pipe(&pipe_name, 500) {
                            if let Some(subs) = &last_subs {
                                let _ = write_frame(
                                    &mut p,
                                    &IpcRequest::SetSubscriptions {
                                        collectors: subs.clone(),
                                    },
                                );
                                let _ = read_frame::<_, IpcResponse>(&mut p);
                            }
                            pipe_opt = Some(p);
                        } else {
                            thread::sleep(Duration::from_millis(500));
                            continue;
                        }
                    }

                    // Drain pending control commands
                    let mut disconnected = false;
                    match rx.recv_timeout(Duration::from_millis(poll_ms)) {
                        Ok(cmd) => {
                            if !dispatch_cmd(
                                cmd,
                                &mut pipe_opt,
                                &mut poll_ms,
                                &mut last_subs,
                                &mut disconnected,
                            ) {
                                break;
                            }
                            while let Ok(extra) = rx.try_recv() {
                                if !dispatch_cmd(
                                    extra,
                                    &mut pipe_opt,
                                    &mut poll_ms,
                                    &mut last_subs,
                                    &mut disconnected,
                                ) {
                                    return;
                                }
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }

                    if disconnected {
                        pipe_opt = None;
                        continue;
                    }

                    // Fetch fresh snapshot from daemon
                    if let Some(pipe) = pipe_opt.as_mut() {
                        if write_frame(pipe, &IpcRequest::GetSnapshot).is_ok() {
                            match read_frame::<_, IpcResponse>(pipe) {
                                Ok(IpcResponse::Snapshot { snapshot }) => {
                                    bus_bg.store(Arc::new(*snapshot));
                                }
                                Ok(_) => {}
                                Err(_) => {
                                    pipe_opt = None;
                                }
                            }
                        } else {
                            pipe_opt = None;
                        }
                    }
                }
            })
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;

        Ok(Self {
            bus,
            tx,
            running,
            worker: Some(worker),
        })
    }
}

fn dispatch_cmd(
    cmd: ClientCmd,
    pipe_opt: &mut Option<File>,
    poll_ms: &mut u64,
    last_subs: &mut Option<HashSet<CollectorId>>,
    disconnected: &mut bool,
) -> bool {
    let req = match cmd {
        ClientCmd::SetSubscriptions(subs) => {
            *last_subs = Some(subs.clone());
            IpcRequest::SetSubscriptions { collectors: subs }
        }
        ClientCmd::SetPaused(paused) => IpcRequest::SetPaused { paused },
        ClientCmd::ForceRefresh => IpcRequest::ForceRefresh,
        ClientCmd::SetGlobalRefresh(dur) => {
            *poll_ms = (dur.as_millis() as u64).clamp(200, 3000);
            IpcRequest::SetGlobalRefresh { ms: *poll_ms }
        }
        ClientCmd::ApplyConfig(config) => {
            *poll_ms = config.general.refresh_ms.clamp(200, 3000);
            IpcRequest::ApplyConfig { config }
        }
        ClientCmd::Shutdown => return false,
    };

    if let Some(pipe) = pipe_opt.as_mut() {
        if write_frame(pipe, &req).is_err() || read_frame::<_, IpcResponse>(pipe).is_err() {
            *disconnected = true;
        }
    }
    true
}

impl DataProvider for NamedPipeProvider {
    fn snapshot(&self) -> Arc<SystemSnapshot> {
        self.bus.load_full()
    }

    fn set_subscriptions(&self, subs: HashSet<CollectorId>) {
        let _ = self.tx.send(ClientCmd::SetSubscriptions(subs));
    }

    fn set_paused(&self, paused: bool) {
        let _ = self.tx.send(ClientCmd::SetPaused(paused));
    }

    fn force_refresh(&self) {
        let _ = self.tx.send(ClientCmd::ForceRefresh);
    }

    fn set_global_refresh(&self, dur: Duration) {
        let _ = self.tx.send(ClientCmd::SetGlobalRefresh(dur));
    }

    fn apply_config(&self, config: AppConfig) {
        let _ = self.tx.send(ClientCmd::ApplyConfig(config));
    }
}

impl Drop for NamedPipeProvider {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        let _ = self.tx.send(ClientCmd::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}
