pub mod app;
pub mod charts;
pub mod format;
pub mod tray;

use std::path::PathBuf;

use eframe::egui;
use pulsemon_core::{AppConfig, DataProvider};

pub use app::{GuiStartMode, PulseMonGuiApp};

pub fn run_gui<P: DataProvider + 'static>(
    provider: P,
    config: AppConfig,
    config_path: Option<PathBuf>,
    start_mode: GuiStartMode,
) -> Result<(), eframe::Error> {
    let initial_size = match start_mode {
        GuiStartMode::Dashboard => egui::vec2(1080.0, 680.0),
        GuiStartMode::MiniHud => egui::vec2(520.0, 56.0),
        GuiStartMode::TrayHidden => egui::vec2(1080.0, 680.0),
    };

    let is_replay = provider.replay_progress().is_some();
    let title = if is_replay {
        "PulseMon [REPLAY] — Offline Session Viewer"
    } else {
        "PulseMon — Windows 11 Performance Monitor"
    };

    let viewport = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(initial_size)
        .with_min_inner_size(egui::vec2(380.0, 48.0))
        .with_decorations(start_mode != GuiStartMode::MiniHud)
        .with_always_on_top()
        .with_visible(start_mode != GuiStartMode::TrayHidden);

    // Only keep always_on_top when launching directly in MiniHud mode
    let viewport = if start_mode == GuiStartMode::MiniHud {
        viewport
    } else {
        viewport.with_window_level(egui::WindowLevel::Normal)
    };

    let options = eframe::NativeOptions {
        viewport,
        vsync: true,
        ..Default::default()
    };

    eframe::run_native(
        "PulseMon",
        options,
        Box::new(move |cc| {
            Ok(Box::new(PulseMonGuiApp::new(
                cc,
                provider,
                config,
                config_path,
                start_mode,
            )))
        }),
    )
}
