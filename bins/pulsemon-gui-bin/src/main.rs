#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use pulsemon_collectors::build_builtin_collectors;
use pulsemon_core::{
    AdaptiveScheduler, AppConfig, CollectorId, InProcessProvider, ReplayProvider, SensorMode,
};
use pulsemon_gui::GuiStartMode;
use pulsemon_ipc::{NamedPipeProvider, DEFAULT_PIPE_NAME};
use pulsemon_pal_win11::detect_platform_env;
use pulsemon_plugin_host::discover_plugin_collectors;

struct GuiArgs {
    start_mode: GuiStartMode,
    daemon: bool,
    pipe_name: String,
    replay_path: Option<PathBuf>,
    refresh_ms: Option<u64>,
    sensor_mode: Option<SensorMode>,
    bridge_url: Option<String>,
    config_path: Option<PathBuf>,
}

fn parse_args() -> GuiArgs {
    let mut args = GuiArgs {
        start_mode: GuiStartMode::Dashboard,
        daemon: false,
        pipe_name: DEFAULT_PIPE_NAME.to_string(),
        replay_path: None,
        refresh_ms: None,
        sensor_mode: None,
        bridge_url: None,
        config_path: None,
    };

    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--hud" => args.start_mode = GuiStartMode::MiniHud,
            "--tray" => args.start_mode = GuiStartMode::TrayHidden,
            "--daemon" => args.daemon = true,
            "--pipe" => {
                if let Some(v) = it.next() {
                    args.pipe_name = v;
                }
            }
            "--replay" => {
                args.replay_path = it.next().map(PathBuf::from);
            }
            "--refresh" => {
                if let Some(v) = it.next() {
                    if let Ok(ms) = v.parse::<u64>() {
                        args.refresh_ms = Some(ms.max(200));
                    }
                }
            }
            "--sensor-mode" => {
                if let Some(v) = it.next() {
                    args.sensor_mode = match v.to_ascii_lowercase().as_str() {
                        "user" | "user_mode" => Some(SensorMode::UserMode),
                        "auto" => Some(SensorMode::Auto),
                        "bridge" | "external_bridge" => Some(SensorMode::ExternalBridge),
                        _ => None,
                    };
                }
            }
            "--bridge-url" => {
                args.bridge_url = it.next();
            }
            "--config" => {
                args.config_path = it.next().map(PathBuf::from);
            }
            _ => {}
        }
    }
    args
}

fn main() {
    let args = parse_args();
    let mut config = AppConfig::load_or_default(args.config_path.as_deref());
    if let Some(ms) = args.refresh_ms {
        config.general.refresh_ms = ms;
    }
    if let Some(mode) = args.sensor_mode {
        config.sensors.mode = mode;
    }
    if let Some(url) = args.bridge_url {
        config.sensors.bridge_url = url;
    }

    if let Some(replay_file) = args.replay_path {
        match ReplayProvider::from_file(&replay_file, config.general.refresh_ms) {
            Ok(provider) => {
                let _ = pulsemon_gui::run_gui(provider, config, args.config_path, args.start_mode);
            }
            Err(err) => {
                show_error_dialog(
                    "PulseMon Replay Error",
                    &format!(
                        "Failed to open replay file:\n{}\n\n{}",
                        replay_file.display(),
                        err
                    ),
                );
            }
        }
        return;
    }

    let use_daemon = args.daemon || config.general.daemon_mode;
    if use_daemon {
        if let Ok(provider) =
            NamedPipeProvider::connect(args.pipe_name.clone(), config.general.refresh_ms)
        {
            let _ = pulsemon_gui::run_gui(provider, config, args.config_path, args.start_mode);
            return;
        }
    }

    let env = detect_platform_env();
    let mut collectors = build_builtin_collectors(&config);
    collectors.extend(discover_plugin_collectors());

    let mut initial_subs = HashSet::new();
    if args.start_mode != GuiStartMode::TrayHidden {
        initial_subs.insert(CollectorId::Cpu);
        initial_subs.insert(CollectorId::Memory);
        initial_subs.insert(CollectorId::Gpu);
        initial_subs.insert(CollectorId::Network);
        if args.start_mode == GuiStartMode::Dashboard {
            initial_subs.insert(CollectorId::Disk);
            initial_subs.insert(CollectorId::Process);
        }
    }

    let scheduler = AdaptiveScheduler::new(env, &config, collectors, initial_subs);
    let handle = scheduler.spawn();
    if config.general.refresh_ms != 1000 {
        handle.set_global_refresh(Duration::from_millis(config.general.refresh_ms));
    }
    let provider = InProcessProvider::new(handle);

    let _ = pulsemon_gui::run_gui(provider, config, args.config_path, args.start_mode);
}

fn show_error_dialog(title: &str, message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    let w_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let w_msg: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            w_msg.as_ptr(),
            w_title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}
