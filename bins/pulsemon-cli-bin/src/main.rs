use std::collections::HashSet;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use pulsemon_collectors::build_builtin_collectors;
use pulsemon_core::scheduler::now_unix_ms;
use pulsemon_core::{
    AdaptiveScheduler, AppConfig, CollectorId, DataProvider, InProcessProvider, ReplayProvider,
    SampleContext, SensorMode, SnapshotRecorder, SystemSnapshot,
};
use pulsemon_ipc::{fetch_snapshot_once, NamedPipeProvider, DEFAULT_PIPE_NAME};
use pulsemon_pal_win11::detect_platform_env;
use pulsemon_plugin_host::discover_plugin_collectors;
use pulsemon_tui::format::{format_bytes, format_metric_value, format_rate};

struct CliArgs {
    gui: bool,
    hud: bool,
    tray: bool,
    daemon: bool,
    pipe_name: String,
    record_path: Option<PathBuf>,
    record_frames: u32,
    replay_path: Option<PathBuf>,
    dump: bool,
    json: bool,
    ascii: bool,
    refresh_ms: Option<u64>,
    sensor_mode: Option<SensorMode>,
    bridge_url: Option<String>,
    config_path: Option<PathBuf>,
}

fn parse_args() -> Result<Option<CliArgs>, String> {
    let mut args = CliArgs {
        gui: false,
        hud: false,
        tray: false,
        daemon: false,
        pipe_name: DEFAULT_PIPE_NAME.to_string(),
        record_path: None,
        record_frames: 10,
        replay_path: None,
        dump: false,
        json: false,
        ascii: false,
        refresh_ms: None,
        sensor_mode: None,
        bridge_url: None,
        config_path: None,
    };

    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_help();
                return Ok(None);
            }
            "--gui" => args.gui = true,
            "--hud" => {
                args.gui = true;
                args.hud = true;
            }
            "--tray" => {
                args.gui = true;
                args.tray = true;
            }
            "--daemon" => args.daemon = true,
            "--pipe" => {
                let v = it
                    .next()
                    .ok_or_else(|| "--pipe requires a Named Pipe path".to_string())?;
                args.pipe_name = v;
            }
            "--record" => {
                let v = it
                    .next()
                    .ok_or_else(|| "--record requires an output .pmrec path".to_string())?;
                args.record_path = Some(PathBuf::from(v));
            }
            "--frames" => {
                let v = it
                    .next()
                    .ok_or_else(|| "--frames requires a positive count".to_string())?;
                args.record_frames = v
                    .parse::<u32>()
                    .map_err(|_| format!("invalid --frames value: {}", v))?
                    .max(1);
            }
            "--replay" => {
                let v = it
                    .next()
                    .ok_or_else(|| "--replay requires a .pmrec file path".to_string())?;
                args.replay_path = Some(PathBuf::from(v));
            }
            "--dump" => args.dump = true,
            "--json" => args.json = true,
            "--ascii" => args.ascii = true,
            "--refresh" => {
                let v = it
                    .next()
                    .ok_or_else(|| "--refresh requires milliseconds value".to_string())?;
                let ms: u64 = v
                    .parse()
                    .map_err(|_| format!("invalid --refresh value: {}", v))?;
                args.refresh_ms = Some(ms.max(200));
            }
            "--sensor-mode" => {
                let v = it
                    .next()
                    .ok_or_else(|| "--sensor-mode requires user|auto|bridge".to_string())?;
                args.sensor_mode = Some(match v.to_ascii_lowercase().as_str() {
                    "user" | "user_mode" => SensorMode::UserMode,
                    "auto" => SensorMode::Auto,
                    "bridge" | "external_bridge" => SensorMode::ExternalBridge,
                    _ => {
                        return Err(format!(
                            "unknown --sensor-mode '{}'; use user|auto|bridge",
                            v
                        ))
                    }
                });
            }
            "--bridge-url" => {
                let v = it
                    .next()
                    .ok_or_else(|| "--bridge-url requires an http:// URL".to_string())?;
                args.bridge_url = Some(v);
            }
            "--config" => {
                let v = it
                    .next()
                    .ok_or_else(|| "--config requires a file path".to_string())?;
                args.config_path = Some(PathBuf::from(v));
            }
            other => return Err(format!("unknown argument: {} (use --help)", other)),
        }
    }

    Ok(Some(args))
}

fn print_help() {
    println!(
        "PulseMon (Phase 3 - Modular Windows 11 Monitor: GUI + TUI + Plugins + Daemon)\n\
         \n\
         USAGE:\n\
           pulsemon [OPTIONS]\n\
         \n\
         OPTIONS:\n\
           --gui                       Launch native GUI dashboard (pulsemon.exe) and detach terminal\n\
           --hud                       Launch native GUI directly in Mini HUD floating bar mode\n\
           --tray                      Launch native GUI hidden in System Tray\n\
           --daemon                    Attach via Named Pipe to running pulsemon-svc daemon\n\
           --pipe <NAME>               Custom Named Pipe path (default: {})\n\
           --record <FILE.pmrec>       Record live snapshots to a .pmrec replay file\n\
           --frames <N>                Number of frames to record with --record (default: 10)\n\
           --replay <FILE.pmrec>       Offline replay a .pmrec session in TUI (or GUI with --gui)\n\
           --dump                      Capture a live sample and print formatted report to stdout\n\
           --json                      Capture a live sample and print full SystemSnapshot JSON\n\
           --sensor-mode <MODE>        Sensor strategy: user (default, HVCI-safe) | auto | bridge\n\
           --bridge-url <URL>          External sensor bridge URL (default: http://127.0.0.1:8085/data.json)\n\
           --refresh <MS>              Global refresh interval in ms (default: 1000)\n\
           --ascii                     Use pure ASCII borders/bars for legacy consoles or SSH\n\
           --config <PATH>             Custom config.toml path\n\
           -h, --help                  Show this help",
        DEFAULT_PIPE_NAME
    );
}

fn launch_sibling_gui(args: &CliArgs) -> Result<(), String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS, PROCESS_INFORMATION,
        STARTUPINFOW,
    };

    let cur = std::env::current_exe().map_err(|e| format!("current_exe failed: {}", e))?;
    let gui_exe = cur
        .parent()
        .map(|dir| dir.join("pulsemon.exe"))
        .ok_or_else(|| "cannot locate sibling pulsemon.exe".to_string())?;

    if !gui_exe.exists() {
        return Err(format!(
            "GUI executable not found at {} (build pulsemon-gui-bin first)",
            gui_exe.display()
        ));
    }

    let mut cmdline = quote_win_arg(&gui_exe.to_string_lossy());
    let mut push_arg = |s: &str| {
        cmdline.push(' ');
        cmdline.push_str(&quote_win_arg(s));
    };

    if args.hud {
        push_arg("--hud");
    }
    if args.tray {
        push_arg("--tray");
    }
    if args.daemon {
        push_arg("--daemon");
        push_arg("--pipe");
        push_arg(&args.pipe_name);
    }
    if let Some(replay) = &args.replay_path {
        push_arg("--replay");
        push_arg(&replay.to_string_lossy());
    }
    if let Some(ms) = args.refresh_ms {
        push_arg("--refresh");
        push_arg(&ms.to_string());
    }
    if let Some(mode) = args.sensor_mode {
        let m = match mode {
            SensorMode::UserMode => "user",
            SensorMode::Auto => "auto",
            SensorMode::ExternalBridge => "bridge",
        };
        push_arg("--sensor-mode");
        push_arg(m);
    }
    if let Some(url) = &args.bridge_url {
        push_arg("--bridge-url");
        push_arg(url);
    }
    if let Some(cfg) = &args.config_path {
        push_arg("--config");
        push_arg(&cfg.to_string_lossy());
    }

    let mut wide_cmd: Vec<u16> = cmdline.encode_utf16().chain(std::iter::once(0)).collect();
    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    // Use CreateProcessW with bInheritHandles = FALSE (0) so ZERO stdout/stderr pipe handles
    // are inherited by the detached GUI process — parent PowerShell/scripts return instantaneously.
    let ok = unsafe {
        CreateProcessW(
            std::ptr::null(),
            wide_cmd.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0, // bInheritHandles = FALSE
            DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP,
            std::ptr::null(),
            std::ptr::null(),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        return Err(format!(
            "CreateProcessW failed for {}: {}",
            gui_exe.display(),
            std::io::Error::last_os_error()
        ));
    }
    unsafe {
        if !pi.hThread.is_null() {
            CloseHandle(pi.hThread);
        }
        if !pi.hProcess.is_null() {
            CloseHandle(pi.hProcess);
        }
    }
    Ok(())
}

fn quote_win_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    for ch in arg.chars() {
        if ch == '"' {
            out.push_str("\\\"");
        } else {
            out.push(ch);
        }
    }
    out.push('"');
    out
}

fn main() {
    let args = match parse_args() {
        Ok(Some(a)) => a,
        Ok(None) => return,
        Err(e) => {
            eprintln!("Error: {}", e);
            std::process::exit(2);
        }
    };

    if args.gui {
        if let Err(e) = launch_sibling_gui(&args) {
            eprintln!("Error: {}", e);
            std::process::exit(1);
        }
        return;
    }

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
    let ascii_mode = args.ascii || config.general.ascii_mode;

    // Offline replay mode (TUI or --dump/--json)
    if let Some(replay_file) = &args.replay_path {
        match ReplayProvider::from_file(replay_file, config.general.refresh_ms) {
            Ok(provider) => {
                if args.dump || args.json {
                    let snap = provider.snapshot();
                    output_snapshot(&snap, args.json);
                } else if let Err(err) = pulsemon_tui::run_tui(&provider, ascii_mode) {
                    eprintln!("TUI replay error: {}", err);
                    std::process::exit(1);
                }
            }
            Err(e) => {
                eprintln!("Failed to open replay file {}: {}", replay_file.display(), e);
                std::process::exit(1);
            }
        }
        return;
    }

    // Snapshot session recorder mode (--record <file.pmrec> --frames N)
    if let Some(rec_path) = &args.record_path {
        let env = detect_platform_env();
        let mut collectors = build_builtin_collectors(&config);
        let plugins = discover_plugin_collectors();
        let plugin_ids: Vec<CollectorId> = plugins.iter().map(|p| p.id()).collect();
        collectors.extend(plugins);

        let mut all_subs = HashSet::new();
        for id in [
            CollectorId::Cpu,
            CollectorId::Memory,
            CollectorId::Gpu,
            CollectorId::Disk,
            CollectorId::Network,
            CollectorId::Process,
            CollectorId::Sensor,
        ] {
            all_subs.insert(id);
        }
        for id in plugin_ids {
            all_subs.insert(id);
        }

        let mut recorder = match SnapshotRecorder::create(rec_path) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("Failed to create recording {}: {}", rec_path.display(), e);
                std::process::exit(1);
            }
        };

        let mut scheduler = AdaptiveScheduler::new(env, &config, collectors, all_subs);
        let mut ctx = SampleContext::new(Instant::now(), now_unix_ms());
        scheduler.tick_once(&mut ctx, true);

        let step = Duration::from_millis(config.general.refresh_ms.max(200));
        for _ in 0..args.record_frames {
            thread::sleep(step);
            ctx.now = Instant::now();
            ctx.timestamp_ms = now_unix_ms();
            scheduler.tick_once(&mut ctx, true);
            let snap = scheduler.snapshot_bus().load_full();
            if let Err(e) = recorder.append(&snap) {
                eprintln!("Recording write error: {}", e);
                std::process::exit(1);
            }
        }
        println!(
            "Recorded {} frames to {}",
            recorder.frames_written(),
            rec_path.display()
        );
        return;
    }

    let use_daemon = args.daemon || config.general.daemon_mode;

    if use_daemon {
        if args.dump || args.json {
            let mut all_subs = HashSet::new();
            for id in [
                CollectorId::Cpu,
                CollectorId::Memory,
                CollectorId::Gpu,
                CollectorId::Disk,
                CollectorId::Network,
                CollectorId::Process,
                CollectorId::Sensor,
            ] {
                all_subs.insert(id);
            }
            // Fetch initial snapshot to discover daemon-hosted plugins too
            if let Ok(peek) = fetch_snapshot_once(&args.pipe_name, HashSet::new(), Duration::ZERO) {
                for id in peek.collector_health.keys() {
                    if matches!(id, CollectorId::Plugin(_)) {
                        all_subs.insert(id.clone());
                    }
                }
            }
            match fetch_snapshot_once(&args.pipe_name, all_subs, Duration::from_millis(300)) {
                Ok(snap) => output_snapshot(&snap, args.json),
                Err(e) => {
                    eprintln!(
                        "Failed to connect to PulseMon daemon at {}: {}",
                        args.pipe_name, e
                    );
                    std::process::exit(1);
                }
            }
            return;
        }

        match NamedPipeProvider::connect(args.pipe_name.clone(), config.general.refresh_ms) {
            Ok(provider) => {
                if let Err(err) = pulsemon_tui::run_tui(&provider, ascii_mode) {
                    eprintln!("TUI runtime error: {}", err);
                    std::process::exit(1);
                }
            }
            Err(e) => {
                eprintln!(
                    "Failed to connect to PulseMon daemon at {}: {} (start pulsemon-svc.exe first)",
                    args.pipe_name, e
                );
                std::process::exit(1);
            }
        }
        return;
    }

    let env = detect_platform_env();
    let mut collectors = build_builtin_collectors(&config);
    let plugins = discover_plugin_collectors();
    let plugin_ids: Vec<CollectorId> = plugins.iter().map(|p| p.id()).collect();
    collectors.extend(plugins);

    if args.dump || args.json {
        let mut all_subs = HashSet::new();
        for id in [
            CollectorId::Cpu,
            CollectorId::Memory,
            CollectorId::Gpu,
            CollectorId::Disk,
            CollectorId::Network,
            CollectorId::Process,
            CollectorId::Sensor,
        ] {
            all_subs.insert(id);
        }
        for id in plugin_ids {
            all_subs.insert(id);
        }

        let mut scheduler = AdaptiveScheduler::new(env, &config, collectors, all_subs);
        let mut ctx = SampleContext::new(Instant::now(), now_unix_ms());
        scheduler.tick_once(&mut ctx, true);
        thread::sleep(Duration::from_millis(300));
        ctx.now = Instant::now();
        ctx.timestamp_ms = now_unix_ms();
        scheduler.tick_once(&mut ctx, true);

        let snap = scheduler.snapshot_bus().load_full();
        output_snapshot(&snap, args.json);
        return;
    }

    let initial_subs = pulsemon_tui::ActiveTab::Overview.required_collectors();
    let scheduler = AdaptiveScheduler::new(env, &config, collectors, initial_subs);
    let handle = scheduler.spawn();
    if config.general.refresh_ms != 1000 {
        handle.set_global_refresh(Duration::from_millis(config.general.refresh_ms));
    }
    let provider = InProcessProvider::new(handle);

    if let Err(err) = pulsemon_tui::run_tui(&provider, ascii_mode) {
        eprintln!("TUI runtime error: {}", err);
        std::process::exit(1);
    }
}

fn output_snapshot(snap: &SystemSnapshot, as_json: bool) {
    if as_json {
        match serde_json::to_string_pretty(snap) {
            Ok(s) => println!("{}", s),
            Err(e) => {
                eprintln!("JSON serialization error: {}", e);
                std::process::exit(1);
            }
        }
    } else {
        print_dump(snap);
    }
}

fn print_dump(snap: &SystemSnapshot) {
    println!(
        "=== PulseMon Snapshot | {} | {} | Elevated: {} ===",
        snap.hostname, snap.os_label, snap.is_elevated
    );

    if let Some(cpu) = &snap.cpu {
        println!(
            "[CPU] Total: {:.1}% (User {:.1}%, Kernel {:.1}%) | Avg: {} MHz | Hybrid: {} | Logical: {}",
            cpu.total_usage_percent,
            cpu.user_usage_percent,
            cpu.kernel_usage_percent,
            cpu.avg_mhz,
            cpu.is_hybrid,
            cpu.logical_cores.len()
        );
        if cpu.is_hybrid {
            println!(
                "      P-Core Avg: {:.1}% | E-Core Avg: {:.1}%",
                cpu.p_core_usage_percent.unwrap_or(0.0),
                cpu.e_core_usage_percent.unwrap_or(0.0)
            );
        }
    }

    if let Some(mem) = &snap.memory {
        let comp = mem
            .compressed_bytes
            .map(format_bytes)
            .unwrap_or_else(|| "N/A".to_string());
        println!(
            "[MEM] Used: {:.1}% ({} / {}) | Commit: {} / {} | Compressed: {}",
            mem.used_percent,
            format_bytes(mem.used_phys_bytes),
            format_bytes(mem.total_phys_bytes),
            format_bytes(mem.commit_total_bytes),
            format_bytes(mem.commit_limit_bytes),
            comp
        );
    }

    if let Some(gpus) = &snap.gpus {
        println!("[GPU] Hardware Adapters: {}", gpus.len());
        for g in gpus.iter() {
            let extra = if g.sleeping_guarded {
                " [D3cold Anti-Wake Guard]".to_string()
            } else if g.vendor_enhanced {
                format!(
                    " | {}C {}W {}MHz",
                    g.temperature_celsius.unwrap_or(0),
                    g.power_watts
                        .map(|w| format!("{:.1}", w))
                        .unwrap_or_else(|| "-".into()),
                    g.core_clock_mhz.unwrap_or(0)
                )
            } else {
                String::new()
            };
            println!(
                "      GPU {}: {} ({}) | Load {:4.1}% (3D {:.1}%, Copy {:.1}%, VDec {:.1}%, VEnc {:.1}%) | VRAM {} / {}{}",
                g.index,
                g.name,
                g.vendor,
                g.utilization_percent,
                g.engine_3d_percent,
                g.engine_copy_percent,
                g.engine_video_decode_percent,
                g.engine_video_encode_percent,
                format_bytes(g.vram_used_bytes),
                format_bytes(g.vram_total_bytes),
                extra
            );
        }
    }

    if let Some(disk) = &snap.disk {
        println!(
            "[DSK] Total R: {} | W: {} | Physical Drives: {} | Fixed Volumes: {}",
            format_rate(disk.total_read_bytes_per_sec),
            format_rate(disk.total_write_bytes_per_sec),
            disk.physical_disks.len(),
            disk.volumes.len()
        );
        for d in &disk.physical_disks {
            let t = d
                .temperature_celsius
                .map(|v| format!("{} C", v))
                .unwrap_or_else(|| "-".to_string());
            println!(
                "      Disk {}: {} | R:{} W:{} | Temp: {}",
                d.index,
                d.name,
                format_rate(d.read_bytes_per_sec),
                format_rate(d.write_bytes_per_sec),
                t
            );
        }
    }

    if let Some(net) = &snap.network {
        println!(
            "[NET] Total RX: {} | TX: {} | Active/HW Interfaces: {}",
            format_rate(net.total_rx_bytes_per_sec),
            format_rate(net.total_tx_bytes_per_sec),
            net.interfaces.len()
        );
        for iface in net.interfaces.iter().take(3) {
            println!(
                "      {} [{}] RX:{} TX:{}",
                iface.alias,
                if iface.is_up { "UP" } else { "DOWN" },
                format_rate(iface.rx_bytes_per_sec),
                format_rate(iface.tx_bytes_per_sec)
            );
        }
    }

    if let Some(procs) = &snap.processes {
        let eco_cnt = procs.entries.iter().filter(|p| p.eco_qos).count();
        println!(
            "[PRC] Total: {} processes, {} threads, {} handles | EcoQoS in top {}: {}",
            procs.total_processes,
            procs.total_threads,
            procs.total_handles,
            procs.entries.len(),
            eco_cnt
        );
        for p in procs.entries.iter().take(5) {
            let tag = if p.eco_qos { " [EcoQoS]" } else { "" };
            println!(
                "      PID {:<6} {:<24} CPU {:5.1}%  WS {:>10}{}",
                p.pid,
                p.name,
                p.cpu_percent,
                format_bytes(p.working_set_bytes),
                tag
            );
        }
    }

    if let Some(sensors) = &snap.sensors {
        println!(
            "[SNS] Mode: {} | Bridge Connected: {} | Readings: {}",
            sensors.active_mode,
            sensors.bridge_connected,
            sensors.metrics.len()
        );
        for m in sensors.metrics.iter().take(6) {
            println!(
                "      [{}] {}: {} ({})",
                m.category,
                m.label,
                format_metric_value(&m.value, &m.unit),
                m.source
            );
        }
    }

    if !snap.custom_metrics.is_empty() {
        println!("[PLG] External Plugins: {}", snap.custom_metrics.len());
        for (ns, list) in snap.custom_metrics.iter() {
            for m in list {
                println!(
                    "      [{}] {}: {} ({})",
                    ns,
                    m.label,
                    format_metric_value(&m.value, &m.unit),
                    m.source
                );
            }
        }
    }
}
