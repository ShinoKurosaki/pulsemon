use pulsemon_core::{
    CollectorId, CollectorStatus, CoreKind, ProcessEntry, SystemSnapshot,
};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Cell, Gauge, Paragraph, Row, Sparkline, Table, Tabs, Wrap,
};
use ratatui::Frame;

use crate::format::{format_bytes, format_link_speed, format_metric_value, format_rate};
use crate::{ActiveTab, ProcessSort, TuiState};

pub fn draw(frame: &mut Frame, state: &TuiState, snap: &SystemSnapshot) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Header + Tabs
            Constraint::Min(10),   // Body
            Constraint::Length(2), // Footer + Module Health
        ])
        .split(frame.area());

    draw_header(frame, chunks[0], state, snap);

    match state.active_tab {
        ActiveTab::Overview => draw_overview(frame, chunks[1], state, snap),
        ActiveTab::Cpu => draw_cpu_detail(frame, chunks[1], state, snap),
        ActiveTab::MemoryDisk => draw_memory_disk(frame, chunks[1], state, snap),
        ActiveTab::Network => draw_network(frame, chunks[1], state, snap),
        ActiveTab::Processes => draw_processes(frame, chunks[1], state, snap),
        ActiveTab::Sensors => draw_sensors(frame, chunks[1], state, snap),
    }

    draw_footer(frame, chunks[2], state, snap);
}

fn block_style(title: &str, ascii: bool) -> Block<'_> {
    let b = Block::default()
        .title(format!(" {} ", title))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::DarkGray));
    if ascii {
        b.border_set(border::PLAIN)
    } else {
        b.border_set(border::ROUNDED)
    }
}

fn draw_header(frame: &mut Frame, area: Rect, state: &TuiState, snap: &SystemSnapshot) {
    let titles = ActiveTab::ALL
        .iter()
        .enumerate()
        .map(|(i, t)| Line::from(format!("[{}] {}", i + 1, t.title())))
        .collect::<Vec<_>>();

    let elev_badge = if snap.is_elevated { "Admin" } else { "User" };
    let pause_badge = if state.paused { " [PAUSED]" } else { "" };
    let replay_badge = match state.replay_progress {
        Some(p) if p.finished => format!(
            " [REPLAY DONE {}/{} — r:Restart q:Quit]",
            p.current_frame + 1,
            p.total_frames
        ),
        Some(p) => format!(" [REPLAY {}/{}]", p.current_frame + 1, p.total_frames),
        None => String::new(),
    };
    let alert_badge = if !snap.active_alerts.is_empty() {
        format!(" [{} ALERT!]", snap.active_alerts.len())
    } else {
        String::new()
    };
    let header_title = format!(
        " PulseMon | {} | {} ({}){}{}{} ",
        snap.hostname, snap.os_label, elev_badge, pause_badge, replay_badge, alert_badge
    );

    let tabs = Tabs::new(titles)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(header_title)
                .border_style(Style::default().fg(Color::Cyan)),
        )
        .select(state.active_tab.index())
        .style(Style::default().fg(Color::Gray))
        .highlight_style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        );

    frame.render_widget(tabs, area);
}

fn draw_overview(frame: &mut Frame, area: Rect, state: &TuiState, snap: &SystemSnapshot) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(9),
            Constraint::Length(8),
            Constraint::Min(6),
        ])
        .split(area);

    // Top row: CPU + Memory side by side
    let top_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(rows[0]);

    draw_cpu_summary_card(frame, top_cols[0], state, snap);
    draw_memory_summary_card(frame, top_cols[1], state, snap);

    // Middle row: Disk + Network
    let mid_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(rows[1]);

    draw_disk_summary_card(frame, mid_cols[0], state, snap);
    draw_net_summary_card(frame, mid_cols[1], state, snap);

    // Bottom row: Top processes preview
    draw_top_processes_card(frame, rows[2], state, snap);
}

fn draw_cpu_summary_card(frame: &mut Frame, area: Rect, state: &TuiState, snap: &SystemSnapshot) {
    let block = block_style("CPU", state.ascii_mode);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(cpu) = &snap.cpu else {
        frame.render_widget(Paragraph::new("Sampling CPU..."), inner);
        return;
    };

    let split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(2),
            Constraint::Min(2),
        ])
        .split(inner);

    let gauge = Gauge::default()
        .gauge_style(Style::default().fg(usage_color(cpu.total_usage_percent)))
        .percent(cpu.total_usage_percent.round().clamp(0.0, 100.0) as u16)
        .label(format!(
            "{:.1}%  (User {:.1}% | Kernel {:.1}%)  {} MHz",
            cpu.total_usage_percent, cpu.user_usage_percent, cpu.kernel_usage_percent, cpu.avg_mhz
        ));
    frame.render_widget(gauge, split[0]);

    let hybrid_line = if cpu.is_hybrid {
        format!(
            "Hybrid Win11 Topology | P-Core: {:.1}% | E-Core: {:.1}% | Threads: {}",
            cpu.p_core_usage_percent.unwrap_or(0.0),
            cpu.e_core_usage_percent.unwrap_or(0.0),
            cpu.logical_cores.len()
        )
    } else {
        format!(
            "Uniform Topology | Logical Cores: {} | Max Freq: {} MHz",
            cpu.logical_cores.len(),
            cpu.max_mhz
        )
    };
    frame.render_widget(
        Paragraph::new(hybrid_line).style(Style::default().fg(Color::Gray)),
        split[1],
    );

    let data: Vec<u64> = snap
        .history
        .cpu_total
        .iter()
        .map(|v| v.round().clamp(0.0, 100.0) as u64)
        .collect();
    let spark = Sparkline::default()
        .data(&data)
        .max(100)
        .style(Style::default().fg(Color::Cyan));
    frame.render_widget(spark, split[2]);
}

fn draw_memory_summary_card(frame: &mut Frame, area: Rect, state: &TuiState, snap: &SystemSnapshot) {
    let block = block_style("Memory", state.ascii_mode);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(mem) = &snap.memory else {
        frame.render_widget(Paragraph::new("Sampling Memory..."), inner);
        return;
    };

    let split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(3),
            Constraint::Min(2),
        ])
        .split(inner);

    let gauge = Gauge::default()
        .gauge_style(Style::default().fg(usage_color(mem.used_percent)))
        .percent(mem.used_percent.round().clamp(0.0, 100.0) as u16)
        .label(format!(
            "{:.1}%  {} / {}",
            mem.used_percent,
            format_bytes(mem.used_phys_bytes),
            format_bytes(mem.total_phys_bytes)
        ));
    frame.render_widget(gauge, split[0]);

    let comp = mem
        .compressed_bytes
        .map(format_bytes)
        .unwrap_or_else(|| "N/A".to_string());
    let details = vec![
        Line::from(format!(
            "Commit: {} / {}  |  Compressed: {}",
            format_bytes(mem.commit_total_bytes),
            format_bytes(mem.commit_limit_bytes),
            comp
        )),
        Line::from(format!(
            "Paged Pool: {}  |  NonPaged: {}  |  Cache: {}",
            format_bytes(mem.kernel_paged_bytes),
            format_bytes(mem.kernel_nonpaged_bytes),
            format_bytes(mem.system_cache_bytes)
        )),
    ];
    frame.render_widget(
        Paragraph::new(details).style(Style::default().fg(Color::Gray)),
        split[1],
    );

    let data: Vec<u64> = snap
        .history
        .memory_percent
        .iter()
        .map(|v| v.round().clamp(0.0, 100.0) as u64)
        .collect();
    let spark = Sparkline::default()
        .data(&data)
        .max(100)
        .style(Style::default().fg(Color::Magenta));
    frame.render_widget(spark, split[2]);
}

fn draw_disk_summary_card(frame: &mut Frame, area: Rect, state: &TuiState, snap: &SystemSnapshot) {
    let block = block_style("Disk & Volumes", state.ascii_mode);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(disk) = &snap.disk else {
        frame.render_widget(Paragraph::new("Sampling Disks..."), inner);
        return;
    };

    let mut lines = vec![Line::from(vec![
        Span::styled("Total R: ", Style::default().fg(Color::Green)),
        Span::raw(format_rate(disk.total_read_bytes_per_sec)),
        Span::raw("   "),
        Span::styled("Total W: ", Style::default().fg(Color::Yellow)),
        Span::raw(format_rate(disk.total_write_bytes_per_sec)),
    ])];

    for d in disk.physical_disks.iter().take(2) {
        let temp = d
            .temperature_celsius
            .map(|t| format!(" {}C", t))
            .unwrap_or_default();
        lines.push(Line::from(format!(
            "Disk {}: {} | R:{} W:{}{}",
            d.index,
            truncate(&d.name, 22),
            format_rate(d.read_bytes_per_sec),
            format_rate(d.write_bytes_per_sec),
            temp
        )));
    }
    if let Some(gpus) = &snap.gpus {
        for g in gpus.iter().take(2) {
            let tag = if g.sleeping_guarded {
                " [D3cold]"
            } else {
                ""
            };
            lines.push(Line::from(format!(
                "GPU {}: {} {:4.1}% | VRAM {}/{}{}",
                g.index,
                truncate(&g.name, 20),
                g.utilization_percent,
                format_bytes(g.vram_used_bytes),
                format_bytes(g.vram_total_bytes),
                tag
            )));
        }
    }
    for v in disk.volumes.iter().take(2) {
        lines.push(Line::from(format!(
            "Vol {} {:.1}% used ({} free / {})",
            v.mount_point,
            v.used_percent,
            format_bytes(v.free_bytes),
            format_bytes(v.total_bytes)
        )));
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

fn draw_net_summary_card(frame: &mut Frame, area: Rect, state: &TuiState, snap: &SystemSnapshot) {
    let block = block_style("Network", state.ascii_mode);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(net) = &snap.network else {
        frame.render_widget(Paragraph::new("Sampling Network..."), inner);
        return;
    };

    let mut lines = vec![Line::from(vec![
        Span::styled("RX: ", Style::default().fg(Color::Green)),
        Span::raw(format_rate(net.total_rx_bytes_per_sec)),
        Span::raw("   "),
        Span::styled("TX: ", Style::default().fg(Color::Cyan)),
        Span::raw(format_rate(net.total_tx_bytes_per_sec)),
    ])];

    for iface in net.interfaces.iter().take(4) {
        let up = if iface.is_up { "UP" } else { "DOWN" };
        lines.push(Line::from(format!(
            "{} [{}] {} | RX:{} TX:{}",
            truncate(&iface.alias, 16),
            up,
            format_link_speed(iface.link_speed_bps),
            format_rate(iface.rx_bytes_per_sec),
            format_rate(iface.tx_bytes_per_sec),
        )));
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

fn draw_top_processes_card(frame: &mut Frame, area: Rect, state: &TuiState, snap: &SystemSnapshot) {
    let block = block_style("Top Processes (Press [5] for full interactive table)", state.ascii_mode);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(procs) = &snap.processes else {
        frame.render_widget(
            Paragraph::new("Process collector suspended or warming up..."),
            inner,
        );
        return;
    };

    let header = Row::new(["PID", "Name", "CPU %", "Working Set", "Commit", "Win11 Mode"])
        .style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD));

    let rows: Vec<Row> = procs
        .entries
        .iter()
        .take(inner.height.saturating_sub(1) as usize)
        .map(|p| {
            let mode = if p.eco_qos { "EcoQoS" } else { "-" };
            Row::new(vec![
                Cell::from(p.pid.to_string()),
                Cell::from(truncate(&p.name, 28)),
                Cell::from(format!("{:.1}%", p.cpu_percent)),
                Cell::from(format_bytes(p.working_set_bytes)),
                Cell::from(format_bytes(p.private_commit_bytes)),
                Cell::from(mode).style(if p.eco_qos {
                    Style::default().fg(Color::Green)
                } else {
                    Style::default().fg(Color::DarkGray)
                }),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(8),
            Constraint::Min(20),
            Constraint::Length(8),
            Constraint::Length(13),
            Constraint::Length(13),
            Constraint::Length(10),
        ],
    )
    .header(header);

    frame.render_widget(table, inner);
}

fn draw_cpu_detail(frame: &mut Frame, area: Rect, state: &TuiState, snap: &SystemSnapshot) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(9), Constraint::Min(8)])
        .split(area);

    draw_cpu_summary_card(frame, chunks[0], state, snap);

    let block = block_style("Logical Cores (P = Performance Core, E = Efficiency Core)", state.ascii_mode);
    let inner = block.inner(chunks[1]);
    frame.render_widget(block, chunks[1]);

    let Some(cpu) = &snap.cpu else {
        return;
    };

    let rows: Vec<Row> = cpu
        .logical_cores
        .iter()
        .map(|c| {
            let kind_str = match c.kind {
                CoreKind::Performance => "P-Core",
                CoreKind::Efficiency => "E-Core",
                CoreKind::Standard => "Std",
            };
            let kind_color = match c.kind {
                CoreKind::Performance => Color::Yellow,
                CoreKind::Efficiency => Color::Green,
                CoreKind::Standard => Color::Gray,
            };
            let bar = render_inline_bar(c.usage_percent, 24, state.ascii_mode);
            Row::new(vec![
                Cell::from(format!("CPU {:02}", c.index)),
                Cell::from(kind_str).style(Style::default().fg(kind_color)),
                Cell::from(format!("G{}/C{}", c.group, c.core_index)),
                Cell::from(format!("{:5.1}%", c.usage_percent))
                    .style(Style::default().fg(usage_color(c.usage_percent))),
                Cell::from(bar).style(Style::default().fg(usage_color(c.usage_percent))),
                Cell::from(format!("{} / {} MHz", c.current_mhz, c.max_mhz)),
            ])
        })
        .collect();

    let header = Row::new(["Core", "Class", "Grp/Phys", "Load", "Utilization", "Clock"])
        .style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD));

    let table = Table::new(
        rows,
        [
            Constraint::Length(8),
            Constraint::Length(8),
            Constraint::Length(9),
            Constraint::Length(8),
            Constraint::Length(26),
            Constraint::Min(14),
        ],
    )
    .header(header);

    frame.render_widget(table, inner);
}

fn draw_memory_disk(frame: &mut Frame, area: Rect, state: &TuiState, snap: &SystemSnapshot) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(9), Constraint::Min(10)])
        .split(area);

    draw_memory_summary_card(frame, chunks[0], state, snap);

    let sub = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(chunks[1]);

    // Physical drives table
    let pblock = block_style("Physical Drives (IOCTL + NVMe Temp)", state.ascii_mode);
    let pinner = pblock.inner(sub[0]);
    frame.render_widget(pblock, sub[0]);

    if let Some(disk) = &snap.disk {
        let header = Row::new(["#", "Model", "Read/s", "Write/s", "IOPS", "Q", "Temp"])
            .style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD));
        let rows: Vec<Row> = disk
            .physical_disks
            .iter()
            .map(|d| {
                let temp = d
                    .temperature_celsius
                    .map(|t| format!("{} C", t))
                    .unwrap_or_else(|| "-".to_string());
                Row::new(vec![
                    Cell::from(d.index.to_string()),
                    Cell::from(truncate(&d.name, 22)),
                    Cell::from(format_rate(d.read_bytes_per_sec)),
                    Cell::from(format_rate(d.write_bytes_per_sec)),
                    Cell::from(format!("{}/{}", d.read_iops, d.write_iops)),
                    Cell::from(d.queue_depth.to_string()),
                    Cell::from(temp),
                ])
            })
            .collect();
        let table = Table::new(
            rows,
            [
                Constraint::Length(3),
                Constraint::Min(14),
                Constraint::Length(11),
                Constraint::Length(11),
                Constraint::Length(9),
                Constraint::Length(4),
                Constraint::Length(6),
            ],
        )
        .header(header);
        frame.render_widget(table, pinner);
    }

    // Logical volumes table
    let vblock = block_style("Fixed Volumes", state.ascii_mode);
    let vinner = vblock.inner(sub[1]);
    frame.render_widget(vblock, sub[1]);

    if let Some(disk) = &snap.disk {
        let header = Row::new(["Mount", "Used %", "Free", "Total"])
            .style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD));
        let rows: Vec<Row> = disk
            .volumes
            .iter()
            .map(|v| {
                Row::new(vec![
                    Cell::from(v.mount_point.clone()),
                    Cell::from(format!("{:.1}%", v.used_percent))
                        .style(Style::default().fg(usage_color(v.used_percent))),
                    Cell::from(format_bytes(v.free_bytes)),
                    Cell::from(format_bytes(v.total_bytes)),
                ])
            })
            .collect();
        let table = Table::new(
            rows,
            [
                Constraint::Length(7),
                Constraint::Length(8),
                Constraint::Length(11),
                Constraint::Length(11),
            ],
        )
        .header(header);
        frame.render_widget(table, vinner);
    }
}

fn draw_network(frame: &mut Frame, area: Rect, state: &TuiState, snap: &SystemSnapshot) {
    let block = block_style("Network Adapters (IP Helper GetIfTable2)", state.ascii_mode);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(net) = &snap.network else {
        frame.render_widget(Paragraph::new("Sampling Network..."), inner);
        return;
    };

    let header = Row::new([
        "Adapter",
        "State",
        "Link",
        "RX / s",
        "TX / s",
        "Total RX",
        "Total TX",
        "Err",
    ])
    .style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD));

    let rows: Vec<Row> = net
        .interfaces
        .iter()
        .map(|i| {
            Row::new(vec![
                Cell::from(truncate(&i.alias, 20)),
                Cell::from(if i.is_up { "UP" } else { "DOWN" }).style(if i.is_up {
                    Style::default().fg(Color::Green)
                } else {
                    Style::default().fg(Color::DarkGray)
                }),
                Cell::from(format_link_speed(i.link_speed_bps)),
                Cell::from(format_rate(i.rx_bytes_per_sec)),
                Cell::from(format_rate(i.tx_bytes_per_sec)),
                Cell::from(format_bytes(i.total_rx_bytes)),
                Cell::from(format_bytes(i.total_tx_bytes)),
                Cell::from(i.errors.to_string()),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Min(18),
            Constraint::Length(6),
            Constraint::Length(11),
            Constraint::Length(12),
            Constraint::Length(12),
            Constraint::Length(11),
            Constraint::Length(11),
            Constraint::Length(6),
        ],
    )
    .header(header);

    frame.render_widget(table, inner);
}

fn draw_processes(frame: &mut Frame, area: Rect, state: &TuiState, snap: &SystemSnapshot) {
    let filter_label = if state.filtering {
        format!(" | Filter: {}_", state.process_filter)
    } else if !state.process_filter.is_empty() {
        format!(" | Filter: {} (Esc to clear)", state.process_filter)
    } else {
        String::new()
    };

    let title = format!(
        "Processes [Sort: {} (s)] [j/k scroll, / filter]{}",
        state.process_sort.label(),
        filter_label
    );
    let block = block_style(&title, state.ascii_mode);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(procs) = &snap.processes else {
        frame.render_widget(Paragraph::new("Sampling Processes..."), inner);
        return;
    };

    let query = state.process_filter.to_ascii_lowercase();
    let mut filtered: Vec<&ProcessEntry> = procs
        .entries
        .iter()
        .filter(|p| query.is_empty() || p.name.to_ascii_lowercase().contains(&query))
        .collect();

    match state.process_sort {
        ProcessSort::Cpu => filtered.sort_by(|a, b| {
            b.cpu_percent
                .partial_cmp(&a.cpu_percent)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.working_set_bytes.cmp(&a.working_set_bytes))
        }),
        ProcessSort::Memory => {
            filtered.sort_by(|a, b| b.working_set_bytes.cmp(&a.working_set_bytes))
        }
        ProcessSort::Io => filtered.sort_by(|a, b| {
            (b.io_read_bytes_per_sec + b.io_write_bytes_per_sec)
                .cmp(&(a.io_read_bytes_per_sec + a.io_write_bytes_per_sec))
        }),
        ProcessSort::Pid => filtered.sort_by_key(|p| p.pid),
    }

    let visible_rows = inner.height.saturating_sub(2) as usize;
    let max_offset = filtered.len().saturating_sub(visible_rows);
    let offset = state.process_scroll.min(max_offset);

    let header = Row::new([
        "PID",
        "Name",
        "CPU %",
        "Working Set",
        "Commit",
        "I/O R/s",
        "I/O W/s",
        "Thr",
        "Mode",
    ])
    .style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD));

    let rows: Vec<Row> = filtered
        .into_iter()
        .skip(offset)
        .take(visible_rows)
        .map(|p| {
            Row::new(vec![
                Cell::from(p.pid.to_string()),
                Cell::from(truncate(&p.name, 26)),
                Cell::from(format!("{:5.1}%", p.cpu_percent))
                    .style(Style::default().fg(usage_color(p.cpu_percent))),
                Cell::from(format_bytes(p.working_set_bytes)),
                Cell::from(format_bytes(p.private_commit_bytes)),
                Cell::from(format_rate(p.io_read_bytes_per_sec)),
                Cell::from(format_rate(p.io_write_bytes_per_sec)),
                Cell::from(p.thread_count.to_string()),
                Cell::from(if p.eco_qos { "EcoQoS" } else { "-" }).style(if p.eco_qos {
                    Style::default().fg(Color::Green)
                } else {
                    Style::default().fg(Color::DarkGray)
                }),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(7),
            Constraint::Min(18),
            Constraint::Length(7),
            Constraint::Length(11),
            Constraint::Length(11),
            Constraint::Length(11),
            Constraint::Length(11),
            Constraint::Length(5),
            Constraint::Length(7),
        ],
    )
    .header(header);

    frame.render_widget(table, inner);
}

fn draw_sensors(frame: &mut Frame, area: Rect, state: &TuiState, snap: &SystemSnapshot) {
    let block = block_style("Hardware Sensors (User-Mode + Optional Bridge)", state.ascii_mode);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(sensors) = &snap.sensors else {
        frame.render_widget(Paragraph::new("Sampling Sensors..."), inner);
        return;
    };

    let split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(5)])
        .split(inner);

    let bridge_info = match &sensors.bridge_endpoint {
        Some(url) => format!(
            "Mode: {} | Bridge: {} ({})",
            sensors.active_mode,
            url,
            if sensors.bridge_connected {
                "Connected"
            } else {
                "Offline - User-Mode Fallback Active"
            }
        ),
        None => format!(
            "Mode: {} | Tip: Launch with --sensor-mode auto or --sensor-mode bridge to attach LibreHardwareMonitor",
            sensors.active_mode
        ),
    };
    frame.render_widget(
        Paragraph::new(bridge_info)
            .style(Style::default().fg(Color::Yellow))
            .wrap(Wrap { trim: true }),
        split[0],
    );

    let header = Row::new(["Category", "Sensor", "Value", "Source"])
        .style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD));

    let mut rows: Vec<Row> = sensors
        .metrics
        .iter()
        .map(|m| {
            Row::new(vec![
                Cell::from(truncate(&m.category, 18)),
                Cell::from(truncate(&m.label, 34)),
                Cell::from(format_metric_value(&m.value, &m.unit))
                    .style(Style::default().fg(Color::Green)),
                Cell::from(m.source.clone()).style(Style::default().fg(Color::DarkGray)),
            ])
        })
        .collect();

    for metrics in snap.custom_metrics.values() {
        for m in metrics {
            rows.push(Row::new(vec![
                Cell::from(truncate(&m.category, 18)),
                Cell::from(truncate(&m.label, 34)),
                Cell::from(format_metric_value(&m.value, &m.unit))
                    .style(Style::default().fg(Color::Cyan)),
                Cell::from(m.source.clone()).style(Style::default().fg(Color::DarkGray)),
            ]));
        }
    }

    let table = Table::new(
        rows,
        [
            Constraint::Length(20),
            Constraint::Min(24),
            Constraint::Length(14),
            Constraint::Length(20),
        ],
    )
    .header(header);

    frame.render_widget(table, split[1]);
}

fn draw_footer(frame: &mut Frame, area: Rect, _state: &TuiState, snap: &SystemSnapshot) {
    let mut spans = vec![Span::styled(
        "Modules: ",
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
    )];

    for id in [
        CollectorId::Cpu,
        CollectorId::Memory,
        CollectorId::Gpu,
        CollectorId::Disk,
        CollectorId::Network,
        CollectorId::Process,
        CollectorId::Sensor,
    ] {
        if let Some(status) = snap.collector_health.get(&id) {
            let (tag, color) = match status {
                CollectorStatus::Active => ("ON", Color::Green),
                CollectorStatus::Suspended => ("IDLE", Color::DarkGray),
                CollectorStatus::Degraded(_) => ("DEG", Color::Yellow),
                CollectorStatus::Unsupported(_) => ("N/A", Color::DarkGray),
                CollectorStatus::Backoff { .. } => ("RETRY", Color::Yellow),
                CollectorStatus::Faulted(_) => ("ERR", Color::Red),
            };
            spans.push(Span::styled(
                format!("{}:{} ", id.display_name(), tag),
                Style::default().fg(color),
            ));
        }
    }

    let help = Line::from(vec![
        Span::styled(
            "Keys: [1-6/Tab] Switch View (Demand-Driven Polling)  [p] Pause  [r] Force Refresh  [q] Quit",
            Style::default().fg(Color::Gray),
        ),
    ]);

    let paragraph = Paragraph::new(vec![Line::from(spans), help]);
    frame.render_widget(paragraph, area);
}

fn usage_color(pct: f32) -> Color {
    if pct >= 85.0 {
        Color::Red
    } else if pct >= 60.0 {
        Color::Yellow
    } else {
        Color::Green
    }
}

fn render_inline_bar(pct: f32, width: usize, ascii: bool) -> String {
    let filled = ((pct.clamp(0.0, 100.0) / 100.0) * width as f32).round() as usize;
    let empty = width.saturating_sub(filled);
    if ascii {
        format!("[{}{}]", "#".repeat(filled), "-".repeat(empty))
    } else {
        format!("{}{}", "█".repeat(filled), "░".repeat(empty))
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('~');
        out
    }
}
