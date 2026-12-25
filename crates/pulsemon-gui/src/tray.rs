use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    PostMessageW, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW, SW_SHOWNA, WM_CLOSE,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrayAction {
    ShowDashboard,
    ToggleMiniHud,
    TogglePause,
    Quit,
}

pub struct TrayController {
    _tray: TrayIcon,
    queue: Arc<Mutex<VecDeque<TrayAction>>>,
}

impl TrayController {
    /// Initialize the native Windows tray icon and wire synchronous OS-thread event handlers
    /// so Show / Mini HUD / Quit wake up a hidden eframe window instantaneously.
    pub fn try_new(
        egui_ctx: egui::Context,
        hwnd_raw: Option<isize>,
        force_quit: Arc<AtomicBool>,
    ) -> Option<Self> {
        let menu = Menu::new();
        let item_show = MenuItem::new("Show Dashboard", true, None);
        let item_hud = MenuItem::new("Toggle Mini HUD", true, None);
        let item_pause = MenuItem::new("Pause / Resume Sampling", true, None);
        let item_quit = MenuItem::new("Quit PulseMon", true, None);

        let id_show = item_show.id().clone();
        let id_hud = item_hud.id().clone();
        let id_pause = item_pause.id().clone();
        let id_quit = item_quit.id().clone();

        let _ = menu.append(&item_show);
        let _ = menu.append(&item_hud);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_pause);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_quit);

        let icon = build_pulse_icon()?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("PulseMon — Windows 11 Performance Monitor")
            .with_icon(icon)
            .build()
            .ok()?;

        let queue = Arc::new(Mutex::new(VecDeque::new()));

        // Synchronous Windows message-loop handler for tray right-click menu items
        {
            let q = Arc::clone(&queue);
            let ctx = egui_ctx.clone();
            let fq = Arc::clone(&force_quit);
            MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
                let action = if event.id == id_show {
                    Some(TrayAction::ShowDashboard)
                } else if event.id == id_hud {
                    Some(TrayAction::ToggleMiniHud)
                } else if event.id == id_pause {
                    Some(TrayAction::TogglePause)
                } else if event.id == id_quit {
                    Some(TrayAction::Quit)
                } else {
                    None
                };

                if let Some(act) = action {
                    if let Ok(mut guard) = q.lock() {
                        guard.push_back(act);
                    }
                    wake_win32_window(&ctx, hwnd_raw, &fq, act);
                }
            }));
        }

        // Synchronous Windows message-loop handler for tray icon left-click / double-click
        {
            let q = Arc::clone(&queue);
            let ctx = egui_ctx;
            let fq = force_quit;
            TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
                let should_show = matches!(
                    event,
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } | TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    }
                );
                if should_show {
                    if let Ok(mut guard) = q.lock() {
                        guard.push_back(TrayAction::ShowDashboard);
                    }
                    wake_win32_window(&ctx, hwnd_raw, &fq, TrayAction::ShowDashboard);
                }
            }));
        }

        Some(Self { _tray: tray, queue })
    }

    pub fn drain_actions(&self) -> Vec<TrayAction> {
        let mut out = Vec::new();
        if let Ok(mut guard) = self.queue.lock() {
            while let Some(act) = guard.pop_front() {
                out.push(act);
            }
        }
        out
    }
}

/// Immediately wake the Win32 HWND when eframe's update() loop is dormant while hidden in tray.
fn wake_win32_window(
    ctx: &egui::Context,
    hwnd_raw: Option<isize>,
    force_quit: &AtomicBool,
    action: TrayAction,
) {
    match action {
        TrayAction::ShowDashboard | TrayAction::ToggleMiniHud => {
            if let Some(raw) = hwnd_raw {
                let hwnd = raw as HWND;
                unsafe {
                    ShowWindow(hwnd, SW_SHOW);
                    ShowWindow(hwnd, SW_RESTORE);
                    SetForegroundWindow(hwnd);
                }
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            ctx.request_repaint();
        }
        TrayAction::TogglePause => {
            ctx.request_repaint();
        }
        TrayAction::Quit => {
            force_quit.store(true, Ordering::SeqCst);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            if let Some(raw) = hwnd_raw {
                let hwnd = raw as HWND;
                unsafe {
                    // Ensure window receives WM_CLOSE even if currently hidden
                    ShowWindow(hwnd, SW_SHOWNA);
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
            }
            ctx.request_repaint();
        }
    }
}

/// Procedurally generate a crisp 32x32 RGBA pulse icon (zero external image-decoding crate).
fn build_pulse_icon() -> Option<Icon> {
    const W: usize = 32;
    const H: usize = 32;
    let mut rgba = vec![0u8; W * H * 4];

    for y in 0..H {
        for x in 0..W {
            let idx = (y * W + x) * 4;
            let dx = x as f32 - 15.5;
            let dy = y as f32 - 15.5;
            let in_box = dx.abs() <= 13.5 && dy.abs() <= 13.5 && (dx.abs() + dy.abs() <= 23.0);
            if in_box {
                rgba[idx] = 24;
                rgba[idx + 1] = 34;
                rgba[idx + 2] = 48;
                rgba[idx + 3] = 255;
            }
        }
    }

    let pts: [(i32, i32); 7] = [
        (4, 17),
        (10, 17),
        (13, 8),
        (17, 24),
        (21, 13),
        (24, 17),
        (28, 17),
    ];
    for seg in pts.windows(2) {
        draw_thick_line(&mut rgba, W, H, seg[0], seg[1], [56, 214, 198, 255]);
    }

    Icon::from_rgba(rgba, W as u32, H as u32).ok()
}

fn draw_thick_line(
    rgba: &mut [u8],
    w: usize,
    h: usize,
    p0: (i32, i32),
    p1: (i32, i32),
    color: [u8; 4],
) {
    let steps = (p1.0 - p0.0).abs().max((p1.1 - p0.1).abs()).max(1);
    for s in 0..=steps {
        let t = s as f32 / steps as f32;
        let cx = (p0.0 as f32 + (p1.0 - p0.0) as f32 * t).round() as i32;
        let cy = (p0.1 as f32 + (p1.1 - p0.1) as f32 * t).round() as i32;
        for oy in -1..=1 {
            for ox in -1..=1 {
                let x = cx + ox;
                let y = cy + oy;
                if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h {
                    let idx = ((y as usize) * w + (x as usize)) * 4;
                    rgba[idx..idx + 4].copy_from_slice(&color);
                }
            }
        }
    }
}
