use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{
    Align, Color32, FontData, FontDefinitions, FontFamily, Frame, Layout, RichText, Rounding,
    ScrollArea, Stroke, Vec2, ViewportCommand, Visuals,
};
use pulsemon_core::{
    AlertSeverity, AppConfig, CollectorId, CollectorStatus, CoreKind, DataProvider, ProcessEntry,
    SensorMode, SystemSnapshot,
};
use pulsemon_pal_win11::theme::is_system_dark_mode;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::charts::{draw_area_chart, draw_usage_bar, usage_color};
use crate::format::{format_bytes, format_link_speed, format_metric_value, format_rate};
use crate::tray::{TrayAction, TrayController};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GuiStartMode {
    Dashboard,
    MiniHud,
    TrayHidden,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DisplayMode {
    Dashboard,
    MiniHud,
    TrayHidden,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NavPage {
    Overview,
    Cpu,
    Gpu,
    MemoryDisk,
    Network,
    Processes,
    Sensors,
    Plugins,
    Settings,
}

impl NavPage {
    const ALL: [NavPage; 9] = [
        NavPage::Overview,
        NavPage::Cpu,
        NavPage::Gpu,
        NavPage::MemoryDisk,
        NavPage::Network,
        NavPage::Processes,
        NavPage::Sensors,
        NavPage::Plugins,
        NavPage::Settings,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Cpu => "CPU",
            Self::Gpu => "GPU",
            Self::MemoryDisk => "Memory & Disk",
            Self::Network => "Network",
            Self::Processes => "Processes",
            Self::Sensors => "Sensors",
            Self::Plugins => "Plugins",
            Self::Settings => "Settings",
        }
    }

    fn required_collectors(self, snap: &SystemSnapshot) -> HashSet<CollectorId> {
        let mut s = HashSet::new();
        match self {
            Self::Overview => {
                s.insert(CollectorId::Cpu);
                s.insert(CollectorId::Memory);
                s.insert(CollectorId::Gpu);
                s.insert(CollectorId::Disk);
                s.insert(CollectorId::Network);
                s.insert(CollectorId::Process);
            }
            Self::Cpu => {
                s.insert(CollectorId::Cpu);
            }
            Self::Gpu => {
                s.insert(CollectorId::Gpu);
            }
            Self::MemoryDisk => {
                s.insert(CollectorId::Memory);
                s.insert(CollectorId::Disk);
            }
            Self::Network => {
                s.insert(CollectorId::Network);
            }
            Self::Processes => {
                s.insert(CollectorId::Process);
            }
            Self::Sensors => {
                s.insert(CollectorId::Sensor);
            }
            Self::Plugins => {
                for id in snap.collector_health.keys() {
                    if matches!(id, CollectorId::Plugin(_)) {
                        s.insert(id.clone());
                    }
                }
            }
            Self::Settings => {
                // Keep minimal CPU/Mem alive while editing settings
                s.insert(CollectorId::Cpu);
                s.insert(CollectorId::Memory);
            }
        }
        s
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProcSort {
    Cpu,
    Memory,
    Io,
    Pid,
}

pub struct PulseMonGuiApp<P: DataProvider + 'static> {
    provider: P,
    config: AppConfig,
    config_path: Option<PathBuf>,
    display_mode: DisplayMode,
    nav: NavPage,
    paused: bool,
    minimize_to_tray: bool,
    force_quit: Arc<AtomicBool>,
    proc_filter: String,
    proc_sort: ProcSort,
    save_feedback: Option<(String, Instant)>,
    last_theme_check: Instant,
    applied_dark: Option<bool>,
    tray: Option<TrayController>,
    first_frame_configured: bool,
}

impl<P: DataProvider + 'static> PulseMonGuiApp<P> {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        provider: P,
        config: AppConfig,
        config_path: Option<PathBuf>,
        start_mode: GuiStartMode,
    ) -> Self {
        install_windows_cjk_fallback_font(&cc.egui_ctx);

        let display_mode = match start_mode {
            GuiStartMode::Dashboard => DisplayMode::Dashboard,
            GuiStartMode::MiniHud => DisplayMode::MiniHud,
            GuiStartMode::TrayHidden => DisplayMode::TrayHidden,
        };

        let nav = NavPage::Overview;
        let is_replay = provider.replay_progress().is_some();
        let force_quit = Arc::new(AtomicBool::new(false));
        let hwnd_raw = cc.window_handle().ok().and_then(|wh| match wh.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
            _ => None,
        });
        // Replay windows are standalone offline viewers: never create a duplicate tray icon
        // and never intercept the window close button to linger in background.
        let tray = if is_replay {
            None
        } else {
            TrayController::try_new(cc.egui_ctx.clone(), hwnd_raw, Arc::clone(&force_quit))
        };
        let minimize_to_tray = tray.is_some();

        let mut app = Self {
            provider,
            config,
            config_path,
            display_mode,
            nav,
            paused: false,
            minimize_to_tray,
            force_quit,
            proc_filter: String::new(),
            proc_sort: ProcSort::Cpu,
            save_feedback: None,
            last_theme_check: Instant::now() - Duration::from_secs(10),
            applied_dark: None,
            tray,
            first_frame_configured: false,
        };

        app.sync_subscriptions();
        app.sync_theme(&cc.egui_ctx);
        app
    }

    fn sync_subscriptions(&self) {
        let snap = self.provider.snapshot();
        let subs = match self.display_mode {
            DisplayMode::Dashboard => self.nav.required_collectors(&snap),
            DisplayMode::MiniHud => {
                let mut s = HashSet::new();
                s.insert(CollectorId::Cpu);
                s.insert(CollectorId::Memory);
                s.insert(CollectorId::Gpu);
                s.insert(CollectorId::Network);
                s
            }
            DisplayMode::TrayHidden => {
                // Suspend all collectors while hidden in tray for near-0% idle overhead
                HashSet::new()
            }
        };
        self.provider.set_subscriptions(subs);
    }

    fn sync_theme(&mut self, ctx: &egui::Context) {
        let want_dark = match self.config.general.theme.as_str() {
            "dark" => true,
            "light" => false,
            _ => is_system_dark_mode(),
        };

        if self.applied_dark != Some(want_dark) {
            let mut visuals = if want_dark {
                Visuals::dark()
            } else {
                Visuals::light()
            };
            visuals.window_rounding = Rounding::same(8.0);
            visuals.widgets.noninteractive.rounding = Rounding::same(6.0);
            visuals.widgets.inactive.rounding = Rounding::same(6.0);
            visuals.widgets.hovered.rounding = Rounding::same(6.0);
            visuals.widgets.active.rounding = Rounding::same(6.0);
            if want_dark {
                visuals.panel_fill = Color32::from_rgb(20, 23, 28);
                visuals.faint_bg_color = Color32::from_rgb(28, 32, 39);
            } else {
                visuals.panel_fill = Color32::from_rgb(245, 247, 250);
                visuals.faint_bg_color = Color32::from_rgb(255, 255, 255);
            }
            ctx.set_visuals(visuals);
            self.applied_dark = Some(want_dark);
        }
    }

    fn switch_mode(&mut self, ctx: &egui::Context, next: DisplayMode) {
        self.display_mode = next;
        match next {
            DisplayMode::Dashboard => {
                ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Decorations(true));
                ctx.send_viewport_cmd(ViewportCommand::WindowLevel(egui::WindowLevel::Normal));
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(1080.0, 680.0)));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
            DisplayMode::MiniHud => {
                ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Decorations(false));
                ctx.send_viewport_cmd(ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(520.0, 56.0)));
            }
            DisplayMode::TrayHidden => {
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            }
        }
        self.sync_subscriptions();
        ctx.request_repaint();
    }

    fn poll_tray_events(&mut self, ctx: &egui::Context) {
        let actions = self
            .tray
            .as_ref()
            .map(|t| t.drain_actions())
            .unwrap_or_default();
        for action in actions {
            match action {
                TrayAction::ShowDashboard => self.switch_mode(ctx, DisplayMode::Dashboard),
                TrayAction::ToggleMiniHud => {
                    let next = if self.display_mode == DisplayMode::MiniHud {
                        DisplayMode::Dashboard
                    } else {
                        DisplayMode::MiniHud
                    };
                    self.switch_mode(ctx, next);
                }
                TrayAction::TogglePause => {
                    self.paused = !self.paused;
                    self.provider.set_paused(self.paused);
                    ctx.request_repaint();
                }
                TrayAction::Quit => {
                    self.force_quit.store(true, Ordering::SeqCst);
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
        }
    }
}

impl<P: DataProvider + 'static> eframe::App for PulseMonGuiApp<P> {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.first_frame_configured {
            self.first_frame_configured = true;
            if self.display_mode != DisplayMode::Dashboard {
                self.switch_mode(ctx, self.display_mode);
            }
        }

        self.poll_tray_events(ctx);

        // Intercept close button to hide to system tray if tray is active & user didn't explicitly Quit
        if ctx.input(|i| i.viewport().close_requested())
            && self.minimize_to_tray
            && !self.force_quit.load(Ordering::SeqCst)
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.switch_mode(ctx, DisplayMode::TrayHidden);
        }

        if self.last_theme_check.elapsed() >= Duration::from_secs(4) {
            self.sync_theme(ctx);
            self.last_theme_check = Instant::now();
        }

        // Event-driven lazy repaint cadence:
        // Zero 60FPS spin loop; when an offline replay finishes or is paused, stop timer repaints completely (0% GPU/CPU).
        let replay_prog = self.provider.replay_progress();
        let should_schedule_repaint = match replay_prog {
            Some(p) => !p.finished && !p.paused,
            None => !self.paused || self.display_mode == DisplayMode::TrayHidden,
        };
        if should_schedule_repaint {
            let repaint_wait = match self.display_mode {
                DisplayMode::TrayHidden => Duration::from_millis(400),
                DisplayMode::Dashboard | DisplayMode::MiniHud => {
                    Duration::from_millis(self.config.general.refresh_ms.clamp(250, 2000))
                }
            };
            ctx.request_repaint_after(repaint_wait);
        }

        if self.display_mode == DisplayMode::TrayHidden {
            return;
        }

        let snap = self.provider.snapshot();

        match self.display_mode {
            DisplayMode::MiniHud => self.render_mini_hud(ctx, &snap),
            DisplayMode::Dashboard => self.render_dashboard(ctx, &snap),
            DisplayMode::TrayHidden => {}
        }
    }
}

impl<P: DataProvider + 'static> PulseMonGuiApp<P> {
    fn render_mini_hud(&mut self, ctx: &egui::Context, snap: &Arc<SystemSnapshot>) {
        let frame = Frame::none()
            .fill(ctx.style().visuals.panel_fill)
            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(56, 214, 198)))
            .inner_margin(egui::Margin::symmetric(12.0, 8.0));

        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            // Allow dragging the borderless HUD bar from any background area
            let drag = ui.interact(ui.max_rect(), ui.id().with("hud_drag"), egui::Sense::drag());
            if drag.drag_started() {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }

            ui.horizontal_centered(|ui| {
                ui.label(
                    RichText::new("PulseMon")
                        .strong()
                        .color(Color32::from_rgb(56, 214, 198)),
                );
                ui.separator();

                let cpu_pct = snap.cpu.as_ref().map(|c| c.total_usage_percent).unwrap_or(0.0);
                ui.label(
                    RichText::new(format!("CPU {:4.1}%", cpu_pct))
                        .monospace()
                        .strong()
                        .color(usage_color(cpu_pct)),
                );
                ui.separator();

                let mem_pct = snap.memory.as_ref().map(|m| m.used_percent).unwrap_or(0.0);
                ui.label(
                    RichText::new(format!("MEM {:4.1}%", mem_pct))
                        .monospace()
                        .strong()
                        .color(usage_color(mem_pct)),
                );
                ui.separator();

                let gpu_pct = snap
                    .gpus
                    .as_ref()
                    .and_then(|gs| gs.iter().map(|g| g.utilization_percent).reduce(f32::max))
                    .unwrap_or(0.0);
                ui.label(
                    RichText::new(format!("GPU {:4.1}%", gpu_pct))
                        .monospace()
                        .strong()
                        .color(usage_color(gpu_pct)),
                );
                ui.separator();

                let (rx, tx) = snap
                    .network
                    .as_ref()
                    .map(|n| (n.total_rx_bytes_per_sec, n.total_tx_bytes_per_sec))
                    .unwrap_or((0, 0));
                ui.label(
                    RichText::new(format!("↓{} ↑{}", format_rate(rx), format_rate(tx)))
                        .monospace()
                        .small(),
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("✕").on_hover_text("Hide to Tray / Quit").clicked() {
                        if self.minimize_to_tray {
                            self.switch_mode(ctx, DisplayMode::TrayHidden);
                        } else {
                            self.force_quit.store(true, Ordering::SeqCst);
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                        }
                    }
                    if ui
                        .small_button("Expand")
                        .on_hover_text("Return to Main Dashboard Window")
                        .clicked()
                    {
                        self.switch_mode(ctx, DisplayMode::Dashboard);
                    }
                });
            });
        });
    }

    fn render_dashboard(&mut self, ctx: &egui::Context, snap: &Arc<SystemSnapshot>) {
        // Top toolbar
        egui::TopBottomPanel::top("top_bar")
            .exact_height(40.0)
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(
                        RichText::new("PulseMon")
                            .size(16.0)
                            .strong()
                            .color(Color32::from_rgb(56, 214, 198)),
                    );
                    ui.separator();
                    let elev = if snap.is_elevated { "Admin" } else { "User" };
                    ui.label(
                        RichText::new(format!("{}  •  {} ({})", snap.hostname, snap.os_label, elev))
                            .weak(),
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.provider.replay_progress().is_some() {
                            if ui.button("Close Replay").clicked() {
                                self.force_quit.store(true, Ordering::SeqCst);
                                ctx.send_viewport_cmd(ViewportCommand::Close);
                            }
                        } else {
                            if ui
                                .button("Mini HUD")
                                .on_hover_text("Switch to always-on-top compact floating HUD bar")
                                .clicked()
                            {
                                self.switch_mode(ctx, DisplayMode::MiniHud);
                            }
                            if self.minimize_to_tray
                                && ui
                                    .button("Tray")
                                    .on_hover_text("Hide window to System Tray (0% GPU)")
                                    .clicked()
                            {
                                self.switch_mode(ctx, DisplayMode::TrayHidden);
                            }
                            let pause_lbl = if self.paused { "Resume" } else { "Pause" };
                            if ui.button(pause_lbl).clicked() {
                                self.paused = !self.paused;
                                self.provider.set_paused(self.paused);
                            }
                            if ui.button("Refresh").clicked() {
                                self.provider.force_refresh();
                            }
                        }
                    });
                });
            });

        // Dedicated Offline Replay Control Bar (visible only in --replay mode)
        if let Some(prog) = self.provider.replay_progress() {
            egui::TopBottomPanel::top("replay_bar")
                .exact_height(34.0)
                .show(ctx, |ui| {
                    ui.horizontal_centered(|ui| {
                        let status_text = if prog.finished {
                            "REPLAY DONE"
                        } else if prog.paused {
                            "REPLAY PAUSED"
                        } else {
                            "REPLAYING"
                        };
                        let status_col = if prog.finished {
                            Color32::from_rgb(64, 196, 148)
                        } else if prog.paused {
                            Color32::from_rgb(242, 185, 75)
                        } else {
                            Color32::from_rgb(56, 214, 198)
                        };
                        ui.label(RichText::new(format!("[{}]", status_text)).strong().color(status_col));

                        let play_lbl = if prog.finished {
                            "Replay Again"
                        } else if prog.paused {
                            "Play"
                        } else {
                            "Pause"
                        };
                        if ui.button(play_lbl).clicked() {
                            if prog.finished {
                                self.provider.replay_restart();
                                self.paused = false;
                            } else {
                                self.paused = !prog.paused;
                                self.provider.set_paused(self.paused);
                            }
                            ctx.request_repaint();
                        }

                        if ui.button("Restart").clicked() {
                            self.provider.replay_restart();
                            self.paused = false;
                            ctx.request_repaint();
                        }

                        let mut looping = prog.looping;
                        if ui.checkbox(&mut looping, "Loop").changed() {
                            self.provider.replay_set_loop(looping);
                            ctx.request_repaint();
                        }

                        ui.separator();
                        let max_idx = prog.total_frames.saturating_sub(1);
                        let mut frame_num = prog.current_frame + 1;
                        if max_idx > 0
                            && ui
                                .add(
                                    egui::Slider::new(&mut frame_num, 1..=prog.total_frames)
                                        .text(format!("/ {} frames", prog.total_frames)),
                                )
                                .changed()
                        {
                            self.provider.replay_seek(frame_num.saturating_sub(1));
                            ctx.request_repaint();
                        } else if max_idx == 0 {
                            ui.label("Frame 1 / 1");
                        }
                    });
                });
        }

        // Bottom status bar with demand-driven module health pills
        egui::TopBottomPanel::bottom("status_bar")
            .exact_height(26.0)
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(RichText::new("Modules:").small().strong());
                    for id in [
                        CollectorId::Cpu,
                        CollectorId::Memory,
                        CollectorId::Gpu,
                        CollectorId::Disk,
                        CollectorId::Network,
                        CollectorId::Process,
                        CollectorId::Sensor,
                    ] {
                        if let Some(st) = snap.collector_health.get(&id) {
                            let (tag, col) = match st {
                                CollectorStatus::Active => ("ON", Color32::from_rgb(64, 196, 148)),
                                CollectorStatus::Suspended => ("IDLE", Color32::GRAY),
                                CollectorStatus::Degraded(_) => {
                                    ("DEG", Color32::from_rgb(242, 185, 75))
                                }
                                CollectorStatus::Unsupported(_) => ("N/A", Color32::DARK_GRAY),
                                CollectorStatus::Backoff { .. } => {
                                    ("RETRY", Color32::from_rgb(242, 185, 75))
                                }
                                CollectorStatus::Faulted(_) => {
                                    ("ERR", Color32::from_rgb(235, 87, 87))
                                }
                            };
                            ui.label(
                                RichText::new(format!("{}:{}", id.display_name(), tag))
                                    .small()
                                    .color(col),
                            );
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!(
                                "Refresh: {}ms  |  Sensor: {}",
                                self.config.general.refresh_ms,
                                self.config.sensors.mode.label()
                            ))
                            .small()
                            .weak(),
                        );
                    });
                });
            });

        // Left navigation sidebar
        egui::SidePanel::left("sidebar")
            .exact_width(156.0)
            .resizable(false)
            .show(ctx, |ui| {
                ui.add_space(6.0);
                for page in NavPage::ALL {
                    let selected = self.nav == page;
                    let btn = egui::SelectableLabel::new(
                        selected,
                        RichText::new(page.label()).size(14.0),
                    );
                    if ui.add_sized([140.0, 30.0], btn).clicked() && !selected {
                        self.nav = page;
                        self.sync_subscriptions();
                    }
                }
            });

        // Main content area
        egui::CentralPanel::default().show(ctx, |ui| {
            // Render active threshold alerts as a crisp top banner when triggered
            if !snap.active_alerts.is_empty() {
                for alert in snap.active_alerts.iter() {
                    let accent = match alert.severity {
                        AlertSeverity::Critical => Color32::from_rgb(235, 87, 87),
                        AlertSeverity::Warning => Color32::from_rgb(242, 185, 75),
                    };
                    Frame::none()
                        .fill(if ui.visuals().dark_mode {
                            Color32::from_rgb(56, 28, 28)
                        } else {
                            Color32::from_rgb(255, 240, 236)
                        })
                        .stroke(Stroke::new(1.0_f32, accent))
                        .rounding(Rounding::same(6.0))
                        .inner_margin(egui::Margin::symmetric(10.0, 6.0))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.label(RichText::new(format!("ALERT — {}", alert.message)).strong().color(accent));
                        });
                    ui.add_space(4.0);
                }
            }

            ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| match self.nav {
                NavPage::Overview => self.page_overview(ui, snap),
                NavPage::Cpu => self.page_cpu(ui, snap),
                NavPage::Gpu => self.page_gpu(ui, snap),
                NavPage::MemoryDisk => self.page_memory_disk(ui, snap),
                NavPage::Network => self.page_network(ui, snap),
                NavPage::Processes => self.page_processes(ui, snap),
                NavPage::Sensors => self.page_sensors(ui, snap),
                NavPage::Plugins => self.page_plugins(ui, snap),
                NavPage::Settings => self.page_settings(ui, ctx),
            });
        });
    }

    fn page_overview(&mut self, ui: &mut egui::Ui, snap: &SystemSnapshot) {
        // Row 1: CPU + Memory
        ui.columns(2, |cols| {
            ui_card(&mut cols[0], "CPU", |ui| {
                if let Some(cpu) = &snap.cpu {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{:.1}%", cpu.total_usage_percent))
                                .size(22.0)
                                .strong()
                                .color(usage_color(cpu.total_usage_percent)),
                        );
                        ui.label(
                            RichText::new(format!(
                                "User {:.1}% | Kernel {:.1}% | {} MHz",
                                cpu.user_usage_percent, cpu.kernel_usage_percent, cpu.avg_mhz
                            ))
                            .weak(),
                        );
                    });
                    if cpu.is_hybrid {
                        ui.label(
                            RichText::new(format!(
                                "Win11 Hybrid: P-Core {:.1}%  •  E-Core {:.1}%  ({} threads)",
                                cpu.p_core_usage_percent.unwrap_or(0.0),
                                cpu.e_core_usage_percent.unwrap_or(0.0),
                                cpu.logical_cores.len()
                            ))
                            .small()
                            .color(Color32::from_rgb(100, 190, 255)),
                        );
                    }
                    ui.add_space(4.0);
                    draw_area_chart(
                        ui,
                        &snap.history.cpu_total,
                        100.0,
                        72.0,
                        Color32::from_rgb(56, 214, 198),
                    );
                } else {
                    ui.label("Sampling CPU...");
                }
            });

            ui_card(&mut cols[1], "Memory", |ui| {
                if let Some(mem) = &snap.memory {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{:.1}%", mem.used_percent))
                                .size(22.0)
                                .strong()
                                .color(usage_color(mem.used_percent)),
                        );
                        ui.label(
                            RichText::new(format!(
                                "{} / {}",
                                format_bytes(mem.used_phys_bytes),
                                format_bytes(mem.total_phys_bytes)
                            ))
                            .weak(),
                        );
                    });
                    let comp = mem
                        .compressed_bytes
                        .map(format_bytes)
                        .unwrap_or_else(|| "N/A".to_string());
                    ui.label(
                        RichText::new(format!(
                            "Commit: {} / {}  •  Compressed: {}",
                            format_bytes(mem.commit_total_bytes),
                            format_bytes(mem.commit_limit_bytes),
                            comp
                        ))
                        .small()
                        .weak(),
                    );
                    ui.add_space(4.0);
                    draw_area_chart(
                        ui,
                        &snap.history.memory_percent,
                        100.0,
                        72.0,
                        Color32::from_rgb(186, 130, 255),
                    );
                } else {
                    ui.label("Sampling Memory...");
                }
            });
        });

        ui.add_space(8.0);

        // Row 2: GPU + Disk + Network
        ui.columns(3, |cols| {
            ui_card(&mut cols[0], "GPU (DXGI + D3DKMT)", |ui| {
                if let Some(gpus) = &snap.gpus {
                    for g in gpus.iter().take(2) {
                        ui.label(RichText::new(&g.name).strong().small());
                        draw_usage_bar(ui, g.utilization_percent, 8.0, None);
                        let vram = if g.vram_total_bytes > 0 {
                            format!(
                                "VRAM {} / {}",
                                format_bytes(g.vram_used_bytes),
                                format_bytes(g.vram_total_bytes)
                            )
                        } else {
                            format!("Shared {}", format_bytes(g.shared_used_bytes))
                        };
                        let extra = if g.sleeping_guarded {
                            " [D3cold Guard]".to_string()
                        } else if let Some(t) = g.temperature_celsius {
                            format!(" • {}°C", t)
                        } else {
                            String::new()
                        };
                        ui.label(
                            RichText::new(format!(
                                "{:.1}% (3D {:.0}% VDec {:.0}%) | {}{}",
                                g.utilization_percent,
                                g.engine_3d_percent,
                                g.engine_video_decode_percent,
                                vram,
                                extra
                            ))
                            .small()
                            .weak(),
                        );
                        ui.add_space(4.0);
                    }
                    draw_area_chart(
                        ui,
                        &snap.history.gpu_total,
                        100.0,
                        48.0,
                        Color32::from_rgb(245, 166, 35),
                    );
                } else {
                    ui.label("Sampling GPU...");
                }
            });

            ui_card(&mut cols[1], "Disk I/O", |ui| {
                if let Some(disk) = &snap.disk {
                    ui.label(
                        RichText::new(format!(
                            "R: {}   W: {}",
                            format_rate(disk.total_read_bytes_per_sec),
                            format_rate(disk.total_write_bytes_per_sec)
                        ))
                        .strong(),
                    );
                    ui.add_space(4.0);
                    for v in disk.volumes.iter().take(3) {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&v.mount_point).monospace().strong());
                            ui.label(
                                RichText::new(format!(
                                    "{:.0}% ({} free)",
                                    v.used_percent,
                                    format_bytes(v.free_bytes)
                                ))
                                .small()
                                .weak(),
                            );
                        });
                        draw_usage_bar(ui, v.used_percent, 6.0, None);
                    }
                } else {
                    ui.label("Sampling Disk...");
                }
            });

            ui_card(&mut cols[2], "Network", |ui| {
                if let Some(net) = &snap.network {
                    ui.label(
                        RichText::new(format!(
                            "↓ {}   ↑ {}",
                            format_rate(net.total_rx_bytes_per_sec),
                            format_rate(net.total_tx_bytes_per_sec)
                        ))
                        .strong(),
                    );
                    ui.add_space(4.0);
                    for iface in net.interfaces.iter().take(3) {
                        let st = if iface.is_up { "UP" } else { "DOWN" };
                        ui.label(
                            RichText::new(format!(
                                "{} [{}] {}",
                                iface.alias,
                                st,
                                format_link_speed(iface.link_speed_bps)
                            ))
                            .small(),
                        );
                        ui.label(
                            RichText::new(format!(
                                "  RX {}  •  TX {}",
                                format_rate(iface.rx_bytes_per_sec),
                                format_rate(iface.tx_bytes_per_sec)
                            ))
                            .small()
                            .weak(),
                        );
                    }
                } else {
                    ui.label("Sampling Network...");
                }
            });
        });

        ui.add_space(8.0);

        // Row 3: Top Processes preview
        ui_card(ui, "Top Processes", |ui| {
            if let Some(procs) = &snap.processes {
                egui::Grid::new("overview_procs")
                    .num_columns(6)
                    .striped(true)
                    .spacing([14.0, 4.0])
                    .show(ui, |ui| {
                        for h in ["PID", "Process", "CPU %", "Working Set", "Commit", "Win11 Mode"] {
                            ui.label(RichText::new(h).strong().small());
                        }
                        ui.end_row();
                        for p in procs.entries.iter().take(8) {
                            ui.label(RichText::new(p.pid.to_string()).monospace().small());
                            ui.label(RichText::new(&p.name).small());
                            ui.label(
                                RichText::new(format!("{:5.1}%", p.cpu_percent))
                                    .monospace()
                                    .small()
                                    .color(usage_color(p.cpu_percent)),
                            );
                            ui.label(RichText::new(format_bytes(p.working_set_bytes)).small());
                            ui.label(RichText::new(format_bytes(p.private_commit_bytes)).small());
                            if p.eco_qos {
                                ui.label(
                                    RichText::new("EcoQoS")
                                        .small()
                                        .color(Color32::from_rgb(64, 196, 148)),
                                );
                            } else {
                                ui.label(RichText::new("-").small().weak());
                            }
                            ui.end_row();
                        }
                    });
            }
        });
    }

    fn page_cpu(&mut self, ui: &mut egui::Ui, snap: &SystemSnapshot) {
        ui_card(ui, "CPU Overview & History", |ui| {
            if let Some(cpu) = &snap.cpu {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{:.1}%", cpu.total_usage_percent))
                            .size(26.0)
                            .strong()
                            .color(usage_color(cpu.total_usage_percent)),
                    );
                    ui.label(format!(
                        "User {:.1}%  |  Kernel {:.1}%  |  Avg {} MHz  |  Max {} MHz",
                        cpu.user_usage_percent, cpu.kernel_usage_percent, cpu.avg_mhz, cpu.max_mhz
                    ));
                });
                ui.add_space(6.0);
                draw_area_chart(
                    ui,
                    &snap.history.cpu_total,
                    100.0,
                    110.0,
                    Color32::from_rgb(56, 214, 198),
                );
            }
        });

        ui.add_space(8.0);

        ui_card(ui, "Logical Cores (Windows 11 Hybrid P-Core / E-Core Topology)", |ui| {
            if let Some(cpu) = &snap.cpu {
                let cols = if cpu.logical_cores.len() >= 16 { 4 } else { 2 };
                egui::Grid::new("cpu_core_grid")
                    .num_columns(cols)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        for (idx, c) in cpu.logical_cores.iter().enumerate() {
                            ui.vertical(|ui| {
                                ui.set_min_width(180.0);
                                let (badge, col) = match c.kind {
                                    CoreKind::Performance => {
                                        ("P", Color32::from_rgb(245, 185, 66))
                                    }
                                    CoreKind::Efficiency => {
                                        ("E", Color32::from_rgb(64, 196, 148))
                                    }
                                    CoreKind::Standard => ("S", Color32::GRAY),
                                };
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!("CPU {:02}", c.index))
                                            .monospace()
                                            .strong()
                                            .small(),
                                    );
                                    ui.label(RichText::new(format!("[{}]", badge)).small().color(col));
                                    ui.label(
                                        RichText::new(format!("{:4.1}%  {}MHz", c.usage_percent, c.current_mhz))
                                            .monospace()
                                            .small(),
                                    );
                                });
                                draw_usage_bar(ui, c.usage_percent, 7.0, None);
                            });
                            if (idx + 1) % cols == 0 {
                                ui.end_row();
                            }
                        }
                    });
            }
        });
    }

    fn page_gpu(&mut self, ui: &mut egui::Ui, snap: &SystemSnapshot) {
        let Some(gpus) = &snap.gpus else {
            ui.label("Sampling GPU adapters...");
            return;
        };

        for g in gpus.iter() {
            let title = format!("GPU {} — {} ({})", g.index, g.name, g.vendor);
            ui_card(ui, &title, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{:.1}%", g.utilization_percent))
                            .size(24.0)
                            .strong()
                            .color(usage_color(g.utilization_percent)),
                    );
                    if g.sleeping_guarded {
                        ui.label(
                            RichText::new("D3cold Anti-Wake Guard Active (NVML Paused)")
                                .color(Color32::from_rgb(100, 190, 255)),
                        );
                    } else if g.vendor_enhanced {
                        let mut parts = Vec::new();
                        if let Some(t) = g.temperature_celsius {
                            parts.push(format!("{} °C", t));
                        }
                        if let Some(w) = g.power_watts {
                            parts.push(format!("{:.1} W", w));
                        }
                        if let Some(mhz) = g.core_clock_mhz {
                            parts.push(format!("{} MHz", mhz));
                        }
                        if let Some(fan) = g.fan_percent {
                            parts.push(format!("Fan {}%", fan));
                        }
                        ui.label(RichText::new(parts.join("  •  ")).strong());
                    }
                });

                ui.add_space(6.0);
                ui.columns(4, |cols| {
                    for (idx, (lbl, val)) in [
                        ("3D Engine", g.engine_3d_percent),
                        ("Copy Engine", g.engine_copy_percent),
                        ("Video Decode", g.engine_video_decode_percent),
                        ("Video Encode", g.engine_video_encode_percent),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        cols[idx].label(RichText::new(format!("{}: {:.1}%", lbl, val)).small());
                        draw_usage_bar(&mut cols[idx], val, 8.0, None);
                    }
                });

                ui.add_space(8.0);
                if g.vram_total_bytes > 0 {
                    let vram_pct = (g.vram_used_bytes as f64 / g.vram_total_bytes as f64 * 100.0)
                        .clamp(0.0, 100.0) as f32;
                    ui.label(format!(
                        "Dedicated VRAM: {} / {} (Budget: {})",
                        format_bytes(g.vram_used_bytes),
                        format_bytes(g.vram_total_bytes),
                        format_bytes(g.vram_budget_bytes)
                    ));
                    draw_usage_bar(ui, vram_pct, 8.0, Some(Color32::from_rgb(100, 170, 255)));
                }
                if g.shared_total_bytes > 0 {
                    ui.add_space(4.0);
                    let sh_pct = (g.shared_used_bytes as f64 / g.shared_total_bytes as f64 * 100.0)
                        .clamp(0.0, 100.0) as f32;
                    ui.label(format!(
                        "Shared GPU Memory: {} / {}",
                        format_bytes(g.shared_used_bytes),
                        format_bytes(g.shared_total_bytes)
                    ));
                    draw_usage_bar(ui, sh_pct, 6.0, Some(Color32::from_rgb(170, 140, 255)));
                }
            });
            ui.add_space(8.0);
        }
    }

    fn page_memory_disk(&mut self, ui: &mut egui::Ui, snap: &SystemSnapshot) {
        ui_card(ui, "Physical & Virtual Memory", |ui| {
            if let Some(mem) = &snap.memory {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{:.1}%", mem.used_percent))
                            .size(22.0)
                            .strong()
                            .color(usage_color(mem.used_percent)),
                    );
                    ui.label(format!(
                        "{} used / {} total ({} available)",
                        format_bytes(mem.used_phys_bytes),
                        format_bytes(mem.total_phys_bytes),
                        format_bytes(mem.avail_phys_bytes)
                    ));
                });
                draw_usage_bar(ui, mem.used_percent, 10.0, None);
                ui.add_space(6.0);
                let comp = mem
                    .compressed_bytes
                    .map(format_bytes)
                    .unwrap_or_else(|| "N/A".to_string());
                ui.label(format!(
                    "Commit Charge: {} / {}  •  Win11 Compressed: {}",
                    format_bytes(mem.commit_total_bytes),
                    format_bytes(mem.commit_limit_bytes),
                    comp
                ));
                ui.label(
                    RichText::new(format!(
                        "Kernel Paged: {}  •  Non-Paged: {}  •  System Cache: {}",
                        format_bytes(mem.kernel_paged_bytes),
                        format_bytes(mem.kernel_nonpaged_bytes),
                        format_bytes(mem.system_cache_bytes)
                    ))
                    .weak(),
                );
            }
        });

        ui.add_space(8.0);

        ui_card(ui, "Physical Drives & Logical Volumes", |ui| {
            if let Some(disk) = &snap.disk {
                egui::Grid::new("disk_phys_grid")
                    .num_columns(7)
                    .striped(true)
                    .spacing([12.0, 5.0])
                    .show(ui, |ui| {
                        for h in ["#", "Model", "Read/s", "Write/s", "IOPS (R/W)", "Queue", "Temp"] {
                            ui.label(RichText::new(h).strong().small());
                        }
                        ui.end_row();
                        for d in &disk.physical_disks {
                            ui.label(d.index.to_string());
                            ui.label(&d.name);
                            ui.label(format_rate(d.read_bytes_per_sec));
                            ui.label(format_rate(d.write_bytes_per_sec));
                            ui.label(format!("{}/{}", d.read_iops, d.write_iops));
                            ui.label(d.queue_depth.to_string());
                            ui.label(
                                d.temperature_celsius
                                    .map(|t| format!("{} °C", t))
                                    .unwrap_or_else(|| "-".to_string()),
                            );
                            ui.end_row();
                        }
                    });

                ui.add_space(10.0);
                for v in &disk.volumes {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&v.mount_point).monospace().strong());
                        ui.label(format!(
                            "{:.1}% used  ({} free of {})",
                            v.used_percent,
                            format_bytes(v.free_bytes),
                            format_bytes(v.total_bytes)
                        ));
                    });
                    draw_usage_bar(ui, v.used_percent, 7.0, None);
                    ui.add_space(4.0);
                }
            }
        });
    }

    fn page_network(&mut self, ui: &mut egui::Ui, snap: &SystemSnapshot) {
        ui_card(ui, "Network Interfaces", |ui| {
            if let Some(net) = &snap.network {
                egui::Grid::new("net_grid")
                    .num_columns(8)
                    .striped(true)
                    .spacing([12.0, 5.0])
                    .show(ui, |ui| {
                        for h in [
                            "Adapter", "State", "Link Speed", "RX / s", "TX / s", "Total RX",
                            "Total TX", "Errors",
                        ] {
                            ui.label(RichText::new(h).strong().small());
                        }
                        ui.end_row();
                        for i in &net.interfaces {
                            ui.label(&i.alias);
                            ui.label(RichText::new(if i.is_up { "UP" } else { "DOWN" }).color(
                                if i.is_up {
                                    Color32::from_rgb(64, 196, 148)
                                } else {
                                    Color32::GRAY
                                },
                            ));
                            ui.label(format_link_speed(i.link_speed_bps));
                            ui.label(format_rate(i.rx_bytes_per_sec));
                            ui.label(format_rate(i.tx_bytes_per_sec));
                            ui.label(format_bytes(i.total_rx_bytes));
                            ui.label(format_bytes(i.total_tx_bytes));
                            ui.label(i.errors.to_string());
                            ui.end_row();
                        }
                    });
            }
        });
    }

    fn page_processes(&mut self, ui: &mut egui::Ui, snap: &SystemSnapshot) {
        ui_card(ui, "Processes (Single-Syscall NT + Win11 EcoQoS)", |ui| {
            ui.horizontal(|ui| {
                ui.label("Filter:");
                ui.text_edit_singleline(&mut self.proc_filter);
                ui.separator();
                ui.label("Sort:");
                ui.selectable_value(&mut self.proc_sort, ProcSort::Cpu, "CPU %");
                ui.selectable_value(&mut self.proc_sort, ProcSort::Memory, "Working Set");
                ui.selectable_value(&mut self.proc_sort, ProcSort::Io, "I/O");
                ui.selectable_value(&mut self.proc_sort, ProcSort::Pid, "PID");
            });
            ui.add_space(6.0);

            if let Some(procs) = &snap.processes {
                let q = self.proc_filter.to_ascii_lowercase();
                let mut rows: Vec<&ProcessEntry> = procs
                    .entries
                    .iter()
                    .filter(|p| q.is_empty() || p.name.to_ascii_lowercase().contains(&q))
                    .collect();

                match self.proc_sort {
                    ProcSort::Cpu => rows.sort_by(|a, b| {
                        b.cpu_percent
                            .partial_cmp(&a.cpu_percent)
                            .unwrap_or(std::cmp::Ordering::Equal)
                            .then_with(|| b.working_set_bytes.cmp(&a.working_set_bytes))
                    }),
                    ProcSort::Memory => {
                        rows.sort_by(|a, b| b.working_set_bytes.cmp(&a.working_set_bytes))
                    }
                    ProcSort::Io => rows.sort_by(|a, b| {
                        (b.io_read_bytes_per_sec + b.io_write_bytes_per_sec)
                            .cmp(&(a.io_read_bytes_per_sec + a.io_write_bytes_per_sec))
                    }),
                    ProcSort::Pid => rows.sort_by_key(|p| p.pid),
                }

                egui::Grid::new("proc_table_grid")
                    .num_columns(8)
                    .striped(true)
                    .spacing([12.0, 4.0])
                    .show(ui, |ui| {
                        for h in [
                            "PID",
                            "Name",
                            "CPU %",
                            "Working Set",
                            "Commit",
                            "I/O R/s",
                            "I/O W/s",
                            "Win11 Mode",
                        ] {
                            ui.label(RichText::new(h).strong().small());
                        }
                        ui.end_row();
                        for p in rows.into_iter().take(80) {
                            ui.label(RichText::new(p.pid.to_string()).monospace().small());
                            ui.label(RichText::new(&p.name).small());
                            ui.label(
                                RichText::new(format!("{:5.1}%", p.cpu_percent))
                                    .monospace()
                                    .small()
                                    .color(usage_color(p.cpu_percent)),
                            );
                            ui.label(RichText::new(format_bytes(p.working_set_bytes)).small());
                            ui.label(RichText::new(format_bytes(p.private_commit_bytes)).small());
                            ui.label(RichText::new(format_rate(p.io_read_bytes_per_sec)).small());
                            ui.label(RichText::new(format_rate(p.io_write_bytes_per_sec)).small());
                            if p.eco_qos {
                                ui.label(
                                    RichText::new("EcoQoS")
                                        .small()
                                        .color(Color32::from_rgb(64, 196, 148)),
                                );
                            } else {
                                ui.label(RichText::new("-").small().weak());
                            }
                            ui.end_row();
                        }
                    });
            }
        });
    }

    fn page_sensors(&mut self, ui: &mut egui::Ui, snap: &SystemSnapshot) {
        ui_card(ui, "Hardware Sensors (Runtime Mode Switchable)", |ui| {
            let mut mode_changed = false;
            ui.horizontal(|ui| {
                ui.label("Sensor Backend:");
                if ui
                    .selectable_value(
                        &mut self.config.sensors.mode,
                        SensorMode::UserMode,
                        "User-Mode (HVCI-Safe)",
                    )
                    .changed()
                {
                    mode_changed = true;
                }
                if ui
                    .selectable_value(
                        &mut self.config.sensors.mode,
                        SensorMode::Auto,
                        "Auto (User + Bridge)",
                    )
                    .changed()
                {
                    mode_changed = true;
                }
                if ui
                    .selectable_value(
                        &mut self.config.sensors.mode,
                        SensorMode::ExternalBridge,
                        "External Bridge",
                    )
                    .changed()
                {
                    mode_changed = true;
                }
            });
            if mode_changed {
                self.provider.apply_config(self.config.clone());
            }

            ui.add_space(6.0);
            if let Some(s) = &snap.sensors {
                if let Some(ep) = &s.bridge_endpoint {
                    ui.label(
                        RichText::new(format!(
                            "Bridge Endpoint: {} ({})",
                            ep,
                            if s.bridge_connected {
                                "Connected"
                            } else {
                                "Offline — User-Mode Fallback Active"
                            }
                        ))
                        .small()
                        .color(if s.bridge_connected {
                            Color32::from_rgb(64, 196, 148)
                        } else {
                            Color32::from_rgb(242, 185, 75)
                        }),
                    );
                }

                ui.add_space(6.0);
                egui::Grid::new("sensor_grid")
                    .num_columns(4)
                    .striped(true)
                    .spacing([16.0, 5.0])
                    .show(ui, |ui| {
                        for h in ["Category", "Sensor", "Value", "Source"] {
                            ui.label(RichText::new(h).strong().small());
                        }
                        ui.end_row();
                        for m in &s.metrics {
                            ui.label(&m.category);
                            ui.label(&m.label);
                            ui.label(
                                RichText::new(format_metric_value(&m.value, &m.unit))
                                    .strong()
                                    .color(Color32::from_rgb(64, 196, 148)),
                            );
                            ui.label(RichText::new(&m.source).weak());
                            ui.end_row();
                        }
                    });
            }
        });
    }

    fn page_plugins(&mut self, ui: &mut egui::Ui, snap: &SystemSnapshot) {
        ui_card(ui, "External Process Plugins (Job-Object Isolated NDJSON)", |ui| {
            ui.label(
                RichText::new(
                    "Discovery paths: <exe_dir>\\plugins\\*\\plugin.toml  and  %APPDATA%\\PulseMon\\plugins\\*\\plugin.toml",
                )
                .small()
                .weak(),
            );
            ui.add_space(6.0);

            let plugin_statuses: Vec<(&String, &CollectorStatus)> = snap
                .collector_health
                .iter()
                .filter_map(|(id, st)| match id {
                    CollectorId::Plugin(name) => Some((name, st)),
                    _ => None,
                })
                .collect();

            if plugin_statuses.is_empty() {
                ui.label("No external plugins detected. Place a plugin folder with plugin.toml into the plugins directory and restart.");
                return;
            }

            for (plugin_id, status) in plugin_statuses {
                let (badge, col) = match status {
                    CollectorStatus::Active => ("ACTIVE", Color32::from_rgb(64, 196, 148)),
                    CollectorStatus::Suspended => ("IDLE", Color32::GRAY),
                    CollectorStatus::Degraded(_) => ("DEGRADED", Color32::from_rgb(242, 185, 75)),
                    CollectorStatus::Backoff { .. } => ("BACKOFF", Color32::from_rgb(242, 185, 75)),
                    CollectorStatus::Unsupported(_) => ("UNSUPPORTED", Color32::DARK_GRAY),
                    CollectorStatus::Faulted(_) => ("FAULTED", Color32::from_rgb(235, 87, 87)),
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Plugin: {}", plugin_id)).strong());
                    ui.label(RichText::new(format!("[{}]", badge)).small().color(col));
                });

                if let Some(metrics) = snap.custom_metrics.get(plugin_id) {
                    egui::Grid::new(format!("plugin_grid_{}", plugin_id))
                        .num_columns(4)
                        .striped(true)
                        .spacing([14.0, 4.0])
                        .show(ui, |ui| {
                            for h in ["Category", "Metric", "Value", "Source"] {
                                ui.label(RichText::new(h).strong().small());
                            }
                            ui.end_row();
                            for m in metrics {
                                ui.label(&m.category);
                                ui.label(&m.label);
                                ui.label(
                                    RichText::new(format_metric_value(&m.value, &m.unit))
                                        .strong()
                                        .color(Color32::from_rgb(56, 214, 198)),
                                );
                                ui.label(RichText::new(&m.source).weak());
                                ui.end_row();
                            }
                        });
                } else {
                    ui.label(RichText::new("Waiting for first plugin sample...").small().weak());
                }
                ui.add_space(8.0);
            }
        });
    }

    fn page_settings(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui_card(ui, "Unified Configuration (Shared with TUI config.toml)", |ui| {
            let mut apply_now = false;

            ui.horizontal(|ui| {
                ui.label("Theme:");
                for (val, lbl) in [("auto", "Auto (Win11)"), ("dark", "Dark"), ("light", "Light")] {
                    if ui
                        .selectable_label(self.config.general.theme == val, lbl)
                        .clicked()
                    {
                        self.config.general.theme = val.to_string();
                        self.sync_theme(ctx);
                    }
                }
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Refresh Cadence:");
                for ms in [250u64, 500, 1000, 2000] {
                    if ui
                        .selectable_label(
                            self.config.general.refresh_ms == ms,
                            format!("{} ms", ms),
                        )
                        .clicked()
                    {
                        self.config.general.refresh_ms = ms;
                        apply_now = true;
                    }
                }
            });

            ui.add_space(6.0);
            if ui
                .checkbox(
                    &mut self.config.modules.gpu_d3cold_anti_wake,
                    "Laptop GPU D3cold Anti-Wake Guard (skip NVML when dGPU is idle)",
                )
                .changed()
            {
                apply_now = true;
            }

            if self.tray.is_some() {
                ui.checkbox(
                    &mut self.minimize_to_tray,
                    "Hide to System Tray when closing main window",
                );
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("External Sensor Bridge URL:");
                ui.text_edit_singleline(&mut self.config.sensors.bridge_url);
                if ui.button("Apply").clicked() {
                    apply_now = true;
                }
            });

            ui.add_space(10.0);
            ui.separator();
            ui.label(RichText::new("Threshold Alerts (Sustained Breach)").strong());
            if ui
                .checkbox(&mut self.config.alerts.enabled, "Enable sustained threshold alerts")
                .changed()
            {
                apply_now = true;
            }
            if self.config.alerts.enabled {
                ui.horizontal(|ui| {
                    ui.label("CPU >= ");
                    if ui
                        .add(
                            egui::DragValue::new(&mut self.config.alerts.cpu_high_percent)
                                .range(10.0..=100.0)
                                .suffix("%"),
                        )
                        .changed()
                    {
                        apply_now = true;
                    }
                    ui.label("Memory >= ");
                    if ui
                        .add(
                            egui::DragValue::new(&mut self.config.alerts.mem_high_percent)
                                .range(10.0..=100.0)
                                .suffix("%"),
                        )
                        .changed()
                    {
                        apply_now = true;
                    }
                    ui.label("GPU Temp >= ");
                    if ui
                        .add(
                            egui::DragValue::new(&mut self.config.alerts.gpu_temp_high_c)
                                .range(40..=110)
                                .suffix(" °C"),
                        )
                        .changed()
                    {
                        apply_now = true;
                    }
                });
            }

            if apply_now {
                self.provider.apply_config(self.config.clone());
            }

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Save to config.toml").clicked() {
                    match self.config.save(self.config_path.as_deref()) {
                        Ok(path) => {
                            self.save_feedback =
                                Some((format!("Saved to {}", path.display()), Instant::now()));
                        }
                        Err(err) => {
                            self.save_feedback = Some((format!("Error: {}", err), Instant::now()));
                        }
                    }
                }
                if let Some((msg, at)) = &self.save_feedback {
                    if at.elapsed() < Duration::from_secs(5) {
                        ui.label(RichText::new(msg).color(Color32::from_rgb(64, 196, 148)));
                    }
                }
            });
        });
    }
}

/// Load Windows 11 system CJK font (Microsoft YaHei) lazily at startup so Chinese process names
/// render crisply without bundling multi-megabyte font assets into the executable.
fn ui_card(ui: &mut egui::Ui, title: &str, add_body: impl FnOnce(&mut egui::Ui)) {
    let dark = ui.visuals().dark_mode;
    let fill = if dark {
        Color32::from_rgb(28, 32, 39)
    } else {
        Color32::WHITE
    };
    let border = if dark {
        Color32::from_rgb(46, 52, 64)
    } else {
        Color32::from_rgb(220, 224, 232)
    };

    Frame::none()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .rounding(Rounding::same(8.0))
        .inner_margin(egui::Margin::same(12.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(title).strong().size(14.0));
            ui.add_space(6.0);
            add_body(ui);
        });
}

fn install_windows_cjk_fallback_font(ctx: &egui::Context) {
    let candidates = [
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\msyh.ttf",
        "C:\\Windows\\Fonts\\simhei.ttf",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = FontDefinitions::default();
            fonts
                .font_data
                .insert("win11_cjk".to_owned(), FontData::from_owned(bytes));
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .push("win11_cjk".to_owned());
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .push("win11_cjk".to_owned());
            ctx.set_fonts(fonts);
            return;
        }
    }
}
