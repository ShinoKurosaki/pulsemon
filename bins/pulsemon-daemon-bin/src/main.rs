use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use pulsemon_collectors::build_builtin_collectors;
use pulsemon_core::{AdaptiveScheduler, AppConfig, CollectorId, SensorMode};
use pulsemon_ipc::{run_named_pipe_server, DEFAULT_PIPE_NAME};
use pulsemon_pal_win11::detect_platform_env;
use pulsemon_plugin_host::discover_plugin_collectors;

struct DaemonArgs {
    pipe_name: String,
    config_path: Option<PathBuf>,
    sensor_mode: Option<SensorMode>,
    bridge_url: Option<String>,
    log_csv: Option<PathBuf>,
    log_interval_sec: u64,
}

fn parse_args() -> Result<Option<DaemonArgs>, String> {
    let mut args = DaemonArgs {
        pipe_name: DEFAULT_PIPE_NAME.to_string(),
        config_path: None,
        sensor_mode: None,
        bridge_url: None,
        log_csv: None,
        log_interval_sec: 5,
    };

    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!(
                    "PulseMon Local Collector Daemon (pulsemon-svc)\n\
                     \n\
                     USAGE:\n\
                       pulsemon-svc [OPTIONS]\n\
                     \n\
                     OPTIONS:\n\
                       --pipe <NAME>               Named Pipe path (default: {})\n\
                       --config <PATH>             Custom config.toml path\n\
                       --sensor-mode <MODE>        user | auto | bridge\n\
                       --bridge-url <URL>          External sensor bridge URL\n\
                       --log-csv <PATH>            Optional background CSV telemetry log file\n\
                       --log-interval <SEC>        CSV log interval in seconds (default: 5)\n\
                       -h, --help                  Show this help",
                    DEFAULT_PIPE_NAME
                );
                return Ok(None);
            }
            "--pipe" => {
                args.pipe_name = it
                    .next()
                    .ok_or_else(|| "--pipe requires a pipe name".to_string())?;
            }
            "--config" => {
                args.config_path = Some(PathBuf::from(
                    it.next()
                        .ok_or_else(|| "--config requires a path".to_string())?,
                ));
            }
            "--sensor-mode" => {
                let v = it
                    .next()
                    .ok_or_else(|| "--sensor-mode requires user|auto|bridge".to_string())?;
                args.sensor_mode = Some(match v.to_ascii_lowercase().as_str() {
                    "user" | "user_mode" => SensorMode::UserMode,
                    "auto" => SensorMode::Auto,
                    "bridge" | "external_bridge" => SensorMode::ExternalBridge,
                    _ => return Err(format!("unknown --sensor-mode '{}'", v)),
                });
            }
            "--bridge-url" => {
                args.bridge_url = Some(
                    it.next()
                        .ok_or_else(|| "--bridge-url requires a URL".to_string())?,
                );
            }
            "--log-csv" => {
                args.log_csv = Some(PathBuf::from(
                    it.next()
                        .ok_or_else(|| "--log-csv requires a file path".to_string())?,
                ));
            }
            "--log-interval" => {
                let v = it
                    .next()
                    .ok_or_else(|| "--log-interval requires seconds".to_string())?;
                args.log_interval_sec = v
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --log-interval '{}'", v))?
                    .max(1);
            }
            other => return Err(format!("unknown argument: {} (use --help)", other)),
        }
    }

    Ok(Some(args))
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

    let mut config = AppConfig::load_or_default(args.config_path.as_deref());
    if let Some(mode) = args.sensor_mode {
        config.sensors.mode = mode;
    }
    if let Some(url) = args.bridge_url {
        config.sensors.bridge_url = url;
    }

    let env = detect_platform_env();
    let mut collectors = build_builtin_collectors(&config);
    let plugins = discover_plugin_collectors();
    let plugin_count = plugins.len();
    collectors.extend(plugins);

    // If CSV background logging is enabled, keep core metrics subscribed even with 0 UI clients.
    let mut baseline_subs = HashSet::new();
    if args.log_csv.is_some() {
        baseline_subs.insert(CollectorId::Cpu);
        baseline_subs.insert(CollectorId::Memory);
        baseline_subs.insert(CollectorId::Gpu);
        baseline_subs.insert(CollectorId::Disk);
        baseline_subs.insert(CollectorId::Network);
    }

    let scheduler = AdaptiveScheduler::new(env.clone(), &config, collectors, baseline_subs.clone());
    let engine = Arc::new(scheduler.spawn());
    let stop_flag = Arc::new(AtomicBool::new(false));

    if let Some(csv_path) = args.log_csv {
        let eng = Arc::clone(&engine);
        let stop = Arc::clone(&stop_flag);
        let interval = Duration::from_secs(args.log_interval_sec);
        let _ = thread::Builder::new()
            .name("pulsemon-csv-logger".to_string())
            .spawn(move || run_csv_logger(csv_path, eng, stop, interval));
    }

    println!(
        "PulseMon Daemon listening on {} | {} ({}) | Plugins loaded: {}",
        args.pipe_name,
        env.os_label,
        if env.is_elevated { "Admin" } else { "User" },
        plugin_count
    );

    if let Err(err) = run_named_pipe_server(&args.pipe_name, engine, baseline_subs, stop_flag) {
        eprintln!("Named Pipe server error: {}", err);
        std::process::exit(1);
    }
}

fn run_csv_logger(
    path: PathBuf,
    engine: Arc<pulsemon_core::EngineHandle>,
    stop: Arc<AtomicBool>,
    interval: Duration,
) {
    let needs_header = !path.exists() || path.metadata().map(|m| m.len() == 0).unwrap_or(true);
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) else {
        return;
    };
    if needs_header {
        let _ = writeln!(
            file,
            "timestamp_ms,cpu_pct,mem_pct,gpu_max_pct,disk_read_bps,disk_write_bps,net_rx_bps,net_tx_bps"
        );
    }

    while !stop.load(Ordering::Relaxed) {
        thread::sleep(interval);
        let snap = engine.snapshot();
        let cpu = snap.cpu.as_ref().map(|c| c.total_usage_percent).unwrap_or(0.0);
        let mem = snap.memory.as_ref().map(|m| m.used_percent).unwrap_or(0.0);
        let gpu = snap
            .gpus
            .as_ref()
            .and_then(|gs| gs.iter().map(|g| g.utilization_percent).reduce(f32::max))
            .unwrap_or(0.0);
        let (dr, dw) = snap
            .disk
            .as_ref()
            .map(|d| (d.total_read_bytes_per_sec, d.total_write_bytes_per_sec))
            .unwrap_or((0, 0));
        let (nr, nt) = snap
            .network
            .as_ref()
            .map(|n| (n.total_rx_bytes_per_sec, n.total_tx_bytes_per_sec))
            .unwrap_or((0, 0));

        let _ = writeln!(
            file,
            "{},{:.2},{:.2},{:.2},{},{},{},{}",
            snap.timestamp_ms, cpu, mem, gpu, dr, dw, nr, nt
        );
        let _ = file.flush();
    }
}
