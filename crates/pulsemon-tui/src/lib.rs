pub mod format;
pub mod ui;

use std::collections::HashSet;
use std::io;
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use pulsemon_core::{CollectorId, DataProvider};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActiveTab {
    Overview,
    Cpu,
    MemoryDisk,
    Network,
    Processes,
    Sensors,
}

impl ActiveTab {
    pub const ALL: [ActiveTab; 6] = [
        ActiveTab::Overview,
        ActiveTab::Cpu,
        ActiveTab::MemoryDisk,
        ActiveTab::Network,
        ActiveTab::Processes,
        ActiveTab::Sensors,
    ];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&t| t == self).unwrap_or(0)
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Cpu => "CPU",
            Self::MemoryDisk => "Mem/Disk",
            Self::Network => "Network",
            Self::Processes => "Processes",
            Self::Sensors => "Sensors",
        }
    }

    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        let idx = self.index();
        Self::ALL[if idx == 0 { Self::ALL.len() - 1 } else { idx - 1 }]
    }

    pub fn required_collectors_with_plugins(
        self,
        snap: &pulsemon_core::SystemSnapshot,
    ) -> HashSet<CollectorId> {
        let mut set = self.required_collectors();
        if self == Self::Sensors {
            for id in snap.collector_health.keys() {
                if matches!(id, CollectorId::Plugin(_)) {
                    set.insert(id.clone());
                }
            }
        }
        set
    }

    /// Demand-driven subscription set: only collectors needed by the active tab remain active!
    pub fn required_collectors(self) -> HashSet<CollectorId> {
        let mut set = HashSet::new();
        match self {
            Self::Overview => {
                set.insert(CollectorId::Cpu);
                set.insert(CollectorId::Memory);
                set.insert(CollectorId::Gpu);
                set.insert(CollectorId::Disk);
                set.insert(CollectorId::Network);
                set.insert(CollectorId::Process);
            }
            Self::Cpu => {
                set.insert(CollectorId::Cpu);
            }
            Self::MemoryDisk => {
                set.insert(CollectorId::Memory);
                set.insert(CollectorId::Gpu);
                set.insert(CollectorId::Disk);
            }
            Self::Network => {
                set.insert(CollectorId::Network);
            }
            Self::Processes => {
                set.insert(CollectorId::Process);
            }
            Self::Sensors => {
                set.insert(CollectorId::Sensor);
            }
        }
        set
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessSort {
    Cpu,
    Memory,
    Io,
    Pid,
}

impl ProcessSort {
    pub fn next(self) -> Self {
        match self {
            Self::Cpu => Self::Memory,
            Self::Memory => Self::Io,
            Self::Io => Self::Pid,
            Self::Pid => Self::Cpu,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU%",
            Self::Memory => "WorkingSet",
            Self::Io => "I/O",
            Self::Pid => "PID",
        }
    }
}

pub struct TuiState {
    pub active_tab: ActiveTab,
    pub ascii_mode: bool,
    pub paused: bool,
    pub replay_progress: Option<pulsemon_core::ReplayProgress>,
    pub process_sort: ProcessSort,
    pub process_scroll: usize,
    pub process_filter: String,
    pub filtering: bool,
}

impl TuiState {
    pub fn new(ascii_mode: bool) -> Self {
        Self {
            active_tab: ActiveTab::Overview,
            ascii_mode,
            paused: false,
            replay_progress: None,
            process_sort: ProcessSort::Cpu,
            process_scroll: 0,
            process_filter: String::new(),
            filtering: false,
        }
    }
}

pub fn run_tui<P: DataProvider>(provider: &P, ascii_mode: bool) -> io::Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let result = run_event_loop(&mut terminal, provider, ascii_mode);

    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let _ = terminal.show_cursor();
    result
}

fn run_event_loop<P: DataProvider>(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    provider: &P,
    ascii_mode: bool,
) -> io::Result<()> {
    let mut state = TuiState::new(ascii_mode);
    let init_snap = provider.snapshot();
    provider.set_subscriptions(state.active_tab.required_collectors_with_plugins(&init_snap));

    let mut last_seq = u64::MAX;
    let mut last_replay = None;
    let mut dirty = true;

    loop {
        let snap = provider.snapshot();
        let replay = provider.replay_progress();
        if snap.sequence_id != last_seq || replay != last_replay || dirty {
            state.replay_progress = replay;
            terminal.draw(|f| ui::draw(f, &state, &snap))?;
            last_seq = snap.sequence_id;
            last_replay = replay;
            dirty = false;
        }

        if event::poll(Duration::from_millis(120))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    if state.filtering {
                        match key.code {
                            KeyCode::Enter | KeyCode::Esc => {
                                state.filtering = false;
                                if key.code == KeyCode::Esc {
                                    state.process_filter.clear();
                                }
                                state.process_scroll = 0;
                                dirty = true;
                            }
                            KeyCode::Backspace => {
                                state.process_filter.pop();
                                state.process_scroll = 0;
                                dirty = true;
                            }
                            KeyCode::Char(c) => {
                                state.process_filter.push(c);
                                state.process_scroll = 0;
                                dirty = true;
                            }
                            _ => {}
                        }
                        continue;
                    }

                    if key.code == KeyCode::Char('c')
                        && key.modifiers.contains(KeyModifiers::CONTROL)
                    {
                        break;
                    }

                    let prev_tab = state.active_tab;
                    match key.code {
                        KeyCode::Char('q') => break,
                        KeyCode::Char('1') => state.active_tab = ActiveTab::Overview,
                        KeyCode::Char('2') => state.active_tab = ActiveTab::Cpu,
                        KeyCode::Char('3') => state.active_tab = ActiveTab::MemoryDisk,
                        KeyCode::Char('4') => state.active_tab = ActiveTab::Network,
                        KeyCode::Char('5') => state.active_tab = ActiveTab::Processes,
                        KeyCode::Char('6') => state.active_tab = ActiveTab::Sensors,
                        KeyCode::Tab | KeyCode::Right => state.active_tab = state.active_tab.next(),
                        KeyCode::BackTab | KeyCode::Left => {
                            state.active_tab = state.active_tab.prev()
                        }
                        KeyCode::Char('p') => {
                            state.paused = !state.paused;
                            provider.set_paused(state.paused);
                            dirty = true;
                        }
                        KeyCode::Char('r') => {
                            provider.force_refresh();
                            dirty = true;
                        }
                        KeyCode::Char('s') if state.active_tab == ActiveTab::Processes => {
                            state.process_sort = state.process_sort.next();
                            state.process_scroll = 0;
                            dirty = true;
                        }
                        KeyCode::Char('/') if state.active_tab == ActiveTab::Processes => {
                            state.filtering = true;
                            dirty = true;
                        }
                        KeyCode::Esc if !state.process_filter.is_empty() => {
                            state.process_filter.clear();
                            state.process_scroll = 0;
                            dirty = true;
                        }
                        KeyCode::Down | KeyCode::Char('j')
                            if state.active_tab == ActiveTab::Processes =>
                        {
                            state.process_scroll = state.process_scroll.saturating_add(1);
                            dirty = true;
                        }
                        KeyCode::Up | KeyCode::Char('k')
                            if state.active_tab == ActiveTab::Processes =>
                        {
                            state.process_scroll = state.process_scroll.saturating_sub(1);
                            dirty = true;
                        }
                        KeyCode::PageDown if state.active_tab == ActiveTab::Processes => {
                            state.process_scroll = state.process_scroll.saturating_add(10);
                            dirty = true;
                        }
                        KeyCode::PageUp if state.active_tab == ActiveTab::Processes => {
                            state.process_scroll = state.process_scroll.saturating_sub(10);
                            dirty = true;
                        }
                        _ => {}
                    }

                    if state.active_tab != prev_tab {
                        let cur_snap = provider.snapshot();
                        provider.set_subscriptions(
                            state.active_tab.required_collectors_with_plugins(&cur_snap),
                        );
                        dirty = true;
                    }
                }
                Event::Resize(_, _) => {
                    dirty = true;
                }
                _ => {}
            }
        }
    }

    Ok(())
}
