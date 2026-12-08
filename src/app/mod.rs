//! The alpha window. Immediate-mode: every event rebuilds the frame from `(Snapshot, ViewState,
//! Theme)`. The UI thread never queries the OS for process data — it only draws from the last
//! snapshot delivered by the sampler thread over a channel, polled on the platform heartbeat.

use crate::act::{self, KillOptions};
use crate::error::Result;
use crate::gfx::canvas::{Canvas, TextSpec};
use crate::gfx::color::Color;
use crate::gfx::font::{FontStyle, FontSystem};
use crate::gfx::geom::Rect;
use crate::io::{self, AuditLog};
use crate::layout::theme::Theme;
use crate::model::{Capability, Metric, ProcessId, ProcessRecord, Snapshot, Unavailable};
use crate::platform::{self, Handler, Host};
use crate::query;
use crate::sampler::Sampler;
use crate::settings::{CpuConvention, Settings};
use crate::sys::actions::Signal;
use crate::sys::make_source;
use crate::time::{Clock, FakeClock, SystemClock};
use crate::ui::event::{Event, Key, Modifiers, MouseButton, WindowGeometry};
use crate::ui::keymap;
use crate::ui::titlebar::{self, TitleHit};
use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

const ROW_H: f32 = 28.0;
const TITLE_H: f32 = 34.0;
// Leave a quiet gap below the title bar so the header text does not touch its rule.
const HEADER_Y: f32 = TITLE_H + 13.0;
const ROW_Y: f32 = HEADER_Y + 26.0; // 172
const COLUMN_WIDTHS: [f32; 8] = [60.0, 240.0, 105.0, 70.0, 110.0, 70.0, 80.0, 60.0];
const FOOTER_H: f32 = 26.0;
const MIN_WIDTH: f32 = 640.0;

fn key_label(key: Key, mods: Modifiers) -> String {
    let base = match key {
        Key::Char(c) => c.to_string(),
        Key::Enter => "Enter".into(),
        Key::Backspace => "Backspace".into(),
        Key::Delete => "Delete".into(),
        Key::Tab => "Tab".into(),
        Key::Escape => "Esc".into(),
        Key::Left => "Left".into(),
        Key::Right => "Right".into(),
        Key::Up => "Up".into(),
        Key::Down => "Down".into(),
        Key::Home => "Home".into(),
        Key::End => "End".into(),
        Key::PageUp => "PageUp".into(),
        Key::PageDown => "PageDown".into(),
        Key::F(n) => format!("F{n}"),
        Key::ModifierCtrl => "Ctrl".into(),
        Key::ModifierAlt => "Alt".into(),
        Key::ModifierShift => "Shift".into(),
    };
    if mods.ctrl {
        format!("Ctrl+{base}")
    } else if mods.alt {
        format!("Alt+{base}")
    } else {
        base
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Processes,
    Performance,
    Connections,
    Users,
    Startup,
    Services,
}

impl Tab {
    fn name(self) -> &'static str {
        match self {
            Self::Processes => "Processes",
            Self::Performance => "Performance",
            Self::Connections => "Connections",
            Self::Users => "Users",
            Self::Startup => "Startup",
            Self::Services => "Services",
        }
    }

    fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Performance,
            2 => Self::Connections,
            3 => Self::Users,
            4 => Self::Startup,
            5 => Self::Services,
            _ => Self::Processes,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Processes => 0,
            Self::Performance => 1,
            Self::Connections => 2,
            Self::Users => 3,
            Self::Startup => 4,
            Self::Services => 5,
        }
    }
}

fn tab_names() -> Vec<(String, bool)> {
    [
        Tab::Processes,
        Tab::Performance,
        Tab::Connections,
        Tab::Users,
        Tab::Startup,
        Tab::Services,
    ]
    .iter()
    .map(|tab| (tab.name().to_owned(), false))
    .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewMode {
    Flat,
    Tree,
    Apps,
}

impl ViewMode {
    fn next(self) -> Self {
        match self {
            Self::Flat => Self::Tree,
            Self::Tree => Self::Apps,
            Self::Apps => Self::Flat,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Flat => "flat",
            Self::Tree => "tree",
            Self::Apps => "apps",
        }
    }
}

struct RowView<'a> {
    process: &'a ProcessRecord,
    label: String,
    memory: Metric<u64>,
    cpu: Metric<f32>,
    group: Option<String>,
    is_group: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SortKey {
    Cpu,
    Memory,
    Name,
    Pid,
}

impl SortKey {
    fn next(self) -> Self {
        match self {
            Self::Cpu => Self::Memory,
            Self::Memory => Self::Name,
            Self::Name => Self::Pid,
            Self::Pid => Self::Cpu,
        }
    }

    fn prev(self) -> Self {
        match self {
            Self::Cpu => Self::Pid,
            Self::Memory => Self::Cpu,
            Self::Name => Self::Memory,
            Self::Pid => Self::Name,
        }
    }

    fn from_column(column: usize) -> Option<Self> {
        match column {
            0 => Some(Self::Pid),
            1 => Some(Self::Name),
            3 => Some(Self::Cpu),
            4 => Some(Self::Memory),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
struct PendingKill {
    id: ProcessId,
    force: bool,
}

const MENU_ITEM_H: f32 = 28.0;
const FOOTER_LABELS: [&str; 4] = ["? Help", "i About", "◐ Theme", "⚙ Settings"];
const MENU_ITEMS: [&str; 6] = [
    "End task",
    "Force kill",
    "Suspend / resume",
    "Lower / restore priority",
    "Why is this running?",
    "Copy PID",
];

struct MenuState {
    id: ProcessId,
    x: f32,
    y: f32,
}

#[derive(Clone, Copy)]
enum PaletteAction {
    Theme,
    Flat,
    Tree,
    Apps,
    Processes,
    Performance,
    Refresh,
    Pause,
    Help,
    NextSort,
    Quit,
    WhySlow,
    ToggleLazySort,
    ConnectionsTab,
    UsersTab,
    StartupTab,
    ServicesTab,
    ToggleOnlyMine,
    ToggleHideSystem,
}

const PALETTE: &[(&str, PaletteAction)] = &[
    ("toggle theme", PaletteAction::Theme),
    ("flat process list", PaletteAction::Flat),
    ("tree process list", PaletteAction::Tree),
    ("group processes by app", PaletteAction::Apps),
    ("processes tab", PaletteAction::Processes),
    ("performance tab", PaletteAction::Performance),
    ("connections tab", PaletteAction::ConnectionsTab),
    ("users tab", PaletteAction::UsersTab),
    ("startup items tab", PaletteAction::StartupTab),
    ("services tab", PaletteAction::ServicesTab),
    ("show only my processes", PaletteAction::ToggleOnlyMine),
    ("hide system processes", PaletteAction::ToggleHideSystem),
    ("refresh now", PaletteAction::Refresh),
    ("pause / resume updates", PaletteAction::Pause),
    ("next sort column", PaletteAction::NextSort),
    ("help", PaletteAction::Help),
    ("why is the machine slow?", PaletteAction::WhySlow),
    (
        "toggle lazy / responsive sort",
        PaletteAction::ToggleLazySort,
    ),
    ("quit", PaletteAction::Quit),
];

#[derive(Clone, Debug, Default)]
struct Session {
    geometry: Option<WindowGeometry>,
    tab: usize,
    sort: usize,
}

fn session_path() -> PathBuf {
    io::config_dir(None).join("session.txt")
}

fn load_session() -> Session {
    let Ok(text) = fs::read_to_string(session_path()) else {
        return Session::default();
    };
    let mut s = Session::default();
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("x=") {
            if let Ok(n) = v.parse() {
                s.geometry.as_mut().map(|g| g.x = n).unwrap_or_else(|| {
                    s.geometry = Some(WindowGeometry {
                        x: n,
                        y: 0,
                        width: 1280,
                        height: 720,
                        maximized: false,
                    });
                });
            }
        }
        if let Some(v) = line.strip_prefix("tab=") {
            s.tab = v.parse().unwrap_or(0);
        }
        if let Some(v) = line.strip_prefix("sort=") {
            s.sort = v.parse().unwrap_or(0);
        }
    }
    s
}

fn save_session(s: &Session) {
    let path = session_path();
    let dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let mut text = format!("tab={}\nsort={}\n", s.tab, s.sort);
    if let Some(g) = s.geometry {
        text.push_str(&format!(
            "x={}\ny={}\nwidth={}\nheight={}\nmaximized={}\n",
            g.x, g.y, g.width, g.height, g.maximized
        ));
    }
    let _ = fs::write(session_path(), text);
}

pub struct App {
    fonts: FontSystem,
    last_font_trim: i64,
    theme: Theme,
    theme_auto: bool,
    snapshot: Snapshot,
    capabilities: Vec<Capability>,
    tab: Tab,
    sort: SortKey,
    sort_ascending: bool,
    sort_mode: crate::settings::SortMode,
    only_my_processes: bool,
    hide_system: bool,
    leader: Option<ProcessId>,
    challenger: Option<(ProcessId, i64)>,
    view_mode: ViewMode,
    expanded: std::collections::HashSet<String>,
    smooth_cpu: std::collections::HashMap<ProcessId, f32>,
    smooth_system_cpu: Option<f32>,
    pending_snapshot: Option<Snapshot>,
    selection: Option<ProcessId>,
    search: String,
    search_focus: bool,
    paused: bool,
    ctrl_held: bool,
    hover_list: bool,
    scroll: crate::ui::scroll::ScrollState,
    scroll_drag: bool,
    width: f32,
    height: f32,
    scale: f32,
    hover_title: Option<TitleHit>,
    hover_row: Option<ProcessId>,
    hover_menu: Option<usize>,
    mouse_idle_ticks: u64,
    menu: Option<MenuState>,
    pending: Option<PendingKill>,
    show_help: bool,
    show_detail: bool,
    show_why: bool,
    show_slow: bool,
    show_about: bool,
    show_settings: bool,
    footer_hover: Option<usize>,
    settings_hover: Option<usize>,
    settings: crate::settings::Settings,
    palette_open: bool,
    palette_query: String,
    palette_index: usize,
    goto: Option<String>,
    overrides: std::collections::BTreeMap<String, String>,
    source_name: String,
    glossary: Vec<(String, String, String, String)>,
    alert_rules: Vec<crate::alert::Rule>,
    alert_state: crate::alert::AlertState,
    alerts_fired: Vec<String>,
    session: Session,
    start_minimized: bool,
    minimized_once: bool,
    cpu_convention: CpuConvention,
    receiver: Receiver<Snapshot>,
    refresh: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl App {
    pub fn new(
        snapshot: Snapshot,
        capabilities: Vec<Capability>,
        receiver: Receiver<Snapshot>,
        source_name: String,
    ) -> Self {
        let settings = Settings::load();
        let dark = platform::system_prefers_dark();
        let config = io::config_dir(None);
        let overrides = fs::read_to_string(config.join("keys.cfg"))
            .ok()
            .and_then(|text| keymap::parse_keys_cfg(&text).ok())
            .unwrap_or_default();
        let glossary_path = config.join("known.txt");
        if !glossary_path.exists() {
            let _ = fs::create_dir_all(&config);
            let _ = fs::write(&glossary_path, include_str!("../../samples/known.txt"));
        }
        let glossary = fs::read_to_string(&glossary_path)
            .map(|text| crate::explain::load_glossary(&text))
            .unwrap_or_default();
        let alert_rules = fs::read_to_string(config.join("alerts.cfg"))
            .ok()
            .and_then(|text| crate::alert::parse(&text).ok())
            .unwrap_or_default();
        let session = load_session();
        let tab = Tab::from_index(session.tab);
        let sort = match session.sort {
            1 => SortKey::Memory,
            2 => SortKey::Name,
            3 => SortKey::Pid,
            _ => SortKey::Cpu,
        };
        Self {
            fonts: FontSystem::load_embedded(),
            last_font_trim: 0,
            theme: match settings.theme {
                crate::settings::ThemeChoice::Light => Theme::light(),
                crate::settings::ThemeChoice::Medium => Theme::medium(),
                crate::settings::ThemeChoice::Dark => Theme::dark(),
                crate::settings::ThemeChoice::Auto => {
                    if dark {
                        Theme::dark()
                    } else {
                        Theme::light()
                    }
                }
            },
            theme_auto: settings.theme == crate::settings::ThemeChoice::Auto,
            snapshot,
            capabilities,
            tab,
            sort,
            sort_ascending: false,
            sort_mode: settings.sort_mode,
            only_my_processes: settings.only_my_processes,
            hide_system: settings.hide_system,
            leader: None,
            challenger: None,
            view_mode: ViewMode::Apps,
            expanded: std::collections::HashSet::new(),
            smooth_cpu: std::collections::HashMap::new(),
            smooth_system_cpu: None,
            pending_snapshot: None,
            selection: None,
            search: String::new(),
            search_focus: false,
            paused: false,
            ctrl_held: false,
            hover_list: false,
            scroll: crate::ui::scroll::ScrollState::default(),
            scroll_drag: false,
            width: 1280.0,
            height: 720.0,
            scale: 1.0,
            hover_title: None,
            hover_row: None,
            hover_menu: None,
            mouse_idle_ticks: 0,
            menu: None,
            pending: None,
            show_help: false,
            show_detail: false,
            show_why: false,
            show_slow: false,
            show_about: false,
            show_settings: false,
            footer_hover: None,
            settings_hover: None,
            settings: settings.clone(),
            palette_open: false,
            palette_query: String::new(),
            palette_index: 0,
            goto: None,
            overrides,
            source_name,
            glossary,
            alert_rules,
            alert_state: crate::alert::AlertState::default(),
            alerts_fired: Vec::new(),
            session,
            start_minimized: settings.start_minimized,
            minimized_once: false,
            cpu_convention: settings.cpu_convention,
            receiver,
            refresh: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    pub fn refresh_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        self.refresh.clone()
    }

    fn rows(&self) -> Vec<RowView<'_>> {
        let me = crate::settings::current_user();
        let filtered: Vec<_> = query::filter(&self.snapshot, &self.search)
            .into_iter()
            .filter(|p| {
                if self.hide_system && crate::act::is_protected(p) {
                    return false;
                }
                if self.only_my_processes {
                    return matches!(&p.user, Metric::Value(user) if user.eq_ignore_ascii_case(&me));
                }
                true
            })
            .collect();
        let ids: std::collections::HashSet<ProcessId> = filtered.iter().map(|p| p.id).collect();
        let mut rows = Vec::new();
        match self.view_mode {
            ViewMode::Flat => {
                let mut processes = filtered;
                self.sort_processes(&mut processes);
                if self.sort_mode == crate::settings::SortMode::Lazy {
                    if let Some(leader) = self.leader {
                        if let Some(pos) = processes.iter().position(|p| p.id == leader) {
                            if pos > 0 {
                                let pinned = processes.remove(pos);
                                processes.insert(0, pinned);
                            }
                        }
                    }
                }
                for p in processes {
                    rows.push(RowView {
                        process: p,
                        label: p.display_name(),
                        memory: p.mem,
                        cpu: Metric::Value(
                            self.smooth_cpu
                                .get(&p.id)
                                .copied()
                                .unwrap_or_else(|| p.cpu_pct.value().unwrap_or(0.0)),
                        ),
                        group: None,
                        is_group: false,
                    });
                }
            }
            ViewMode::Tree => {
                for root in query::tree(&self.snapshot) {
                    self.walk_tree(&root, &ids, &mut rows);
                }
            }
            ViewMode::Apps => {
                let mut groups: Vec<_> = query::app_groups(&self.snapshot)
                    .into_iter()
                    .filter(|g| g.members.iter().any(|p| ids.contains(&p.id)))
                    .collect();
                let down = !self.sort_ascending;
                groups.sort_by(|a, b| match self.sort {
                    SortKey::Cpu => {
                        let x = a.members[0].cpu_pct.value().unwrap_or(-1.0);
                        let y = b.members[0].cpu_pct.value().unwrap_or(-1.0);
                        if down {
                            y.total_cmp(&x)
                        } else {
                            x.total_cmp(&y)
                        }
                    }
                    SortKey::Memory => {
                        if down {
                            b.memory.cmp(&a.memory)
                        } else {
                            a.memory.cmp(&b.memory)
                        }
                    }
                    SortKey::Name => {
                        if down {
                            b.name.cmp(&a.name)
                        } else {
                            a.name.cmp(&b.name)
                        }
                    }
                    SortKey::Pid => {
                        let (x, y) = (a.members[0].id.pid, b.members[0].id.pid);
                        if down {
                            y.cmp(&x)
                        } else {
                            x.cmp(&y)
                        }
                    }
                });
                for group in groups {
                    if group.members.len() == 1 {
                        let p = group.members[0];
                        rows.push(RowView {
                            process: p,
                            label: p.display_name(),
                            memory: p.mem,
                            cpu: Metric::Value(self.smooth_for(p.id, p.cpu_pct.value())),
                            group: None,
                            is_group: false,
                        });
                        continue;
                    }
                    let key = group.name.clone();
                    let open = self.expanded.contains(&key);
                    let arrow = if open { "▾" } else { "▸" };
                    let hint = if group.heuristic { " ~" } else { "" };
                    rows.push(RowView {
                        process: group.members[0],
                        label: format!("{arrow} {}{hint}  ×{}", group.name, group.members.len()),
                        memory: Metric::Value(group.memory),
                        cpu: Metric::Value(
                            group
                                .members
                                .iter()
                                .map(|p| self.smooth_for(p.id, p.cpu_pct.value()))
                                .sum(),
                        ),
                        group: Some(key.clone()),
                        is_group: true,
                    });
                    if open {
                        for member in group.members {
                            rows.push(RowView {
                                process: member,
                                label: format!("    {}", member.display_name()),
                                memory: member.mem,
                                cpu: Metric::Value(
                                    self.smooth_for(member.id, member.cpu_pct.value()),
                                ),
                                group: Some(key.clone()),
                                is_group: false,
                            });
                        }
                    }
                }
            }
        }
        rows
    }

    /// Lazy sort keeps the current leader pinned until a challenger has led for two seconds.
    /// Exponential display smoothing: 65% of the previous value, 35% of the new sample.
    /// The file/CLI keep raw values; this only calms the painted number.
    fn smooth_for(&self, id: ProcessId, raw: Option<f32>) -> f32 {
        self.smooth_cpu
            .get(&id)
            .copied()
            .unwrap_or_else(|| raw.unwrap_or(0.0))
    }

    fn update_smoothing(&mut self) {
        const ALPHA: f32 = 0.35;
        let samples: Vec<(ProcessId, f32)> = self
            .snapshot
            .processes
            .iter()
            .filter_map(|p| p.cpu_pct.value().map(|v| (p.id, v)))
            .collect();
        for (id, value) in samples {
            let previous = self.smooth_cpu.get(&id).copied().unwrap_or(value);
            self.smooth_cpu
                .insert(id, previous * (1.0 - ALPHA) + value * ALPHA);
        }
        let ids: std::collections::HashSet<ProcessId> =
            self.snapshot.processes.iter().map(|p| p.id).collect();
        self.smooth_cpu.retain(|id, _| ids.contains(id));
        if let Some(value) = self.snapshot.system.cpu_total.value() {
            let previous = self.smooth_system_cpu.unwrap_or(value);
            self.smooth_system_cpu = Some(previous * (1.0 - ALPHA) + value * ALPHA);
        }
    }

    fn update_leader(&mut self) {
        if self.sort_mode != crate::settings::SortMode::Lazy {
            return;
        }
        let top = self.rows().first().map(|r| r.process.id);
        let Some(top) = top else {
            self.leader = None;
            self.challenger = None;
            return;
        };
        if self.leader == Some(top) {
            self.challenger = None;
            return;
        }
        match self.challenger {
            Some((id, since)) if id == top => {
                if self.snapshot.taken_at_wall - since >= 2 {
                    self.leader = Some(top);
                    self.challenger = None;
                }
            }
            _ => self.challenger = Some((top, self.snapshot.taken_at_wall)),
        }
    }

    fn sort_processes(&self, processes: &mut [&ProcessRecord]) {
        let down = !self.sort_ascending;
        match self.sort {
            SortKey::Cpu => processes.sort_by(|a, b| {
                let (x, y) = (
                    a.cpu_pct.value().unwrap_or(-1.0),
                    b.cpu_pct.value().unwrap_or(-1.0),
                );
                if down {
                    y.total_cmp(&x)
                } else {
                    x.total_cmp(&y)
                }
            }),
            SortKey::Memory => processes.sort_by(|a, b| {
                let (x, y) = (a.mem.value().unwrap_or(0), b.mem.value().unwrap_or(0));
                if down {
                    y.cmp(&x)
                } else {
                    x.cmp(&y)
                }
            }),
            SortKey::Name => processes.sort_by(|a, b| {
                if down {
                    b.name.cmp(&a.name)
                } else {
                    a.name.cmp(&b.name)
                }
            }),
            SortKey::Pid => processes.sort_by(|a, b| {
                if down {
                    b.id.pid.cmp(&a.id.pid)
                } else {
                    a.id.pid.cmp(&b.id.pid)
                }
            }),
        }
    }

    fn walk_tree<'a>(
        &self,
        node: &query::Node<'a>,
        ids: &std::collections::HashSet<ProcessId>,
        rows: &mut Vec<RowView<'a>>,
    ) {
        if ids.contains(&node.process.id) {
            let indent = "  ".repeat(node.depth);
            rows.push(RowView {
                process: node.process,
                label: format!("{indent}{}", node.process.display_name()),
                memory: node.process.mem,
                cpu: Metric::Value(self.smooth_for(node.process.id, node.process.cpu_pct.value())),
                group: None,
                is_group: false,
            });
        }
        for child in &node.children {
            self.walk_tree(child, ids, rows);
        }
    }

    fn move_selection(&mut self, delta: i32) {
        let rows = self.rows();
        if rows.is_empty() {
            return;
        }
        let current = self
            .selection
            .and_then(|id| rows.iter().position(|r| r.process.id == id))
            .unwrap_or(0);
        let next = (current as i32 + delta).clamp(0, rows.len() as i32 - 1) as usize;
        let next_id = rows[next].process.id;
        let count = rows.len();
        drop(rows);
        self.selection = Some(next_id);
        let view_h = (self.height - FOOTER_H * self.scale - ROW_Y * self.scale).max(80.0);
        self.scroll.content_height = count as f32 * ROW_H * self.scale;
        self.scroll.viewport_height = view_h;
        let row_y = next as f32 * ROW_H * self.scale;
        if row_y < self.scroll.offset {
            self.scroll.scroll_by(row_y - self.scroll.offset);
        } else if row_y + ROW_H * self.scale > self.scroll.offset + view_h {
            self.scroll
                .scroll_by(row_y + ROW_H * self.scale - self.scroll.offset - view_h);
        }
    }

    fn selected(&self) -> Option<&ProcessRecord> {
        self.selection.and_then(|id| self.snapshot.find(&id))
    }

    fn on_tick(&mut self, host: &mut dyn Host) {
        let mut changed = false;
        self.mouse_idle_ticks += 1;
        // No MouseMove arrives once the pointer leaves the window; clear the hover freeze
        // after a few heartbeats so live updates resume.
        let content = self.rows().len() as f32 * ROW_H * self.scale;
        self.scroll.content_height = content;
        self.scroll.viewport_height =
            (self.height - FOOTER_H * self.scale - ROW_Y * self.scale).max(80.0);
        if self.scroll.step(40.0) {
            // A glide/coast moved the view: a redraw is needed on this tick.
            changed = true;
        }
        if self.mouse_idle_ticks > 8 && self.hover_list {
            self.hover_list = false;
            self.hover_row = None;
        }
        if self.start_minimized && !self.minimized_once {
            host.minimize();
            self.minimized_once = true;
        }
        if self
            .refresh
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            // The sampler worker checks this flag; nothing to do on this thread.
        }
        let mut latest = None;
        while let Ok(snap) = self.receiver.try_recv() {
            latest = Some(snap);
        }
        // Freeze while the pointer is over the list, while Ctrl is held (the familiar
        // Task Manager gesture), or while explicitly paused.
        if let Some(snap) = latest {
            self.pending_snapshot = Some(snap);
        }
        if !self.paused && !self.hover_list && !self.ctrl_held && self.menu.is_none() {
            if let Some(snap) = self.pending_snapshot.take() {
                self.snapshot = snap;
                changed = true;
            }
        }
        if self
            .snapshot
            .taken_at_wall
            .saturating_sub(self.last_font_trim)
            > 10
        {
            self.fonts.trim();
            self.last_font_trim = self.snapshot.taken_at_wall;
        }
        self.update_smoothing();
        self.update_leader();
        if !self.alert_rules.is_empty() {
            let fired =
                crate::alert::evaluate(&self.snapshot, &self.alert_rules, &mut self.alert_state);
            self.alerts_fired = fired.into_iter().map(|f| f.message).collect();
            changed |= !self.alerts_fired.is_empty();
        }
        if self.theme_auto && platform::system_prefers_dark() != (self.theme.bg == Theme::dark().bg)
        {
            self.theme = if platform::system_prefers_dark() {
                Theme::dark()
            } else {
                Theme::light()
            };
            changed = true;
        }
        if changed {
            host.request_redraw();
        }
    }

    fn apply_confirmation(&mut self, yes: bool) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        if !yes {
            return;
        }
        let snapshot = self.snapshot.clone();
        let dir = io::config_dir(None);
        thread::spawn(move || {
            let mut audit = AuditLog::new(&dir);
            let clock = FakeClock {
                wall: snapshot.taken_at_wall,
                mono: snapshot.taken_at_mono,
            };
            let options = KillOptions {
                force: pending.force,
                dry_run: false,
                ..KillOptions::default()
            };
            let _ = act::kill(
                &snapshot,
                &pending.id.pid.to_string(),
                options,
                &mut audit,
                &clock,
            );
        });
    }

    fn palette_matches(&self) -> Vec<usize> {
        let needle = self.palette_query.to_ascii_lowercase();
        PALETTE
            .iter()
            .enumerate()
            .filter(|(_, (name, _))| name.contains(&needle))
            .map(|(i, _)| i)
            .collect()
    }

    fn override_action(&self, label: &str) -> Option<&str> {
        self.overrides
            .iter()
            .find(|(_, key)| *key == label)
            .map(|(action, _)| action.as_str())
    }

    fn run_palette(&mut self, host: &mut dyn Host) {
        let Some(index) = self.palette_matches().get(self.palette_index).copied() else {
            return;
        };
        match PALETTE[index].1 {
            PaletteAction::Theme => self.cycle_theme(),
            PaletteAction::Flat => self.view_mode = ViewMode::Flat,
            PaletteAction::Tree => self.view_mode = ViewMode::Tree,
            PaletteAction::Apps => self.view_mode = ViewMode::Apps,
            PaletteAction::Processes => self.set_tab(Tab::Processes),
            PaletteAction::Performance => self.set_tab(Tab::Performance),
            PaletteAction::ConnectionsTab => self.set_tab(Tab::Connections),
            PaletteAction::UsersTab => self.set_tab(Tab::Users),
            PaletteAction::StartupTab => self.set_tab(Tab::Startup),
            PaletteAction::ServicesTab => self.set_tab(Tab::Services),
            PaletteAction::ToggleOnlyMine => self.only_my_processes = !self.only_my_processes,
            PaletteAction::ToggleHideSystem => self.hide_system = !self.hide_system,
            PaletteAction::Refresh => self
                .refresh
                .store(true, std::sync::atomic::Ordering::Relaxed),
            PaletteAction::Pause => self.paused = !self.paused,
            PaletteAction::Help => self.show_help = !self.show_help,
            PaletteAction::WhySlow => self.show_slow = !self.show_slow,
            PaletteAction::ToggleLazySort => {
                self.sort_mode = match self.sort_mode {
                    crate::settings::SortMode::Lazy => crate::settings::SortMode::Responsive,
                    crate::settings::SortMode::Responsive => crate::settings::SortMode::Lazy,
                };
                self.leader = None;
                self.challenger = None;
            }
            PaletteAction::NextSort => self.sort = self.sort.next(),
            PaletteAction::Quit => host.quit(),
        }
    }

    fn run_signal(&self, signal: Signal) {
        let Some(process) = self.selected() else {
            return;
        };
        let pid = process.id.pid;
        let snapshot = self.snapshot.clone();
        let dir = io::config_dir(None);
        thread::spawn(move || {
            let mut audit = AuditLog::new(&dir);
            let clock = FakeClock {
                wall: snapshot.taken_at_wall,
                mono: snapshot.taken_at_mono,
            };
            let _ = act::control(&snapshot, pid, signal, &mut audit, &clock);
        });
    }

    fn toggle_priority(&self) {
        let Some(process) = self.selected() else {
            return;
        };
        let pid = process.id.pid;
        let lower = process.priority.value().unwrap_or(0) >= 0;
        let level = if lower { 10 } else { 0 };
        let snapshot = self.snapshot.clone();
        let dir = io::config_dir(None);
        thread::spawn(move || {
            let mut audit = AuditLog::new(&dir);
            let clock = FakeClock {
                wall: snapshot.taken_at_wall,
                mono: snapshot.taken_at_mono,
            };
            let _ = act::priority(&snapshot, pid, level, &mut audit, &clock);
        });
    }

    fn menu_rects(&self) -> Vec<(Rect, usize)> {
        let Some(menu) = &self.menu else {
            return Vec::new();
        };
        let w = 210.0 * self.scale;
        let item_h = MENU_ITEM_H * self.scale;
        let h = MENU_ITEMS.len() as f32 * item_h;
        let x = menu.x.min(self.width - w - 4.0).max(4.0);
        let y = menu.y.min(self.height - h - 4.0).max(4.0);
        (0..MENU_ITEMS.len())
            .map(|i| (Rect::new(x, y + i as f32 * item_h, w, item_h), i))
            .collect()
    }

    fn run_menu_action(&mut self, index: usize, host: &mut dyn Host) {
        let Some(menu) = self.menu.take() else { return };
        self.hover_menu = None;
        self.selection = Some(menu.id);
        match index {
            0 => {
                self.pending = Some(PendingKill {
                    id: menu.id,
                    force: false,
                })
            }
            1 => {
                self.pending = Some(PendingKill {
                    id: menu.id,
                    force: true,
                })
            }
            2 => {
                let suspended = self
                    .snapshot
                    .find(&menu.id)
                    .is_some_and(|p| p.state == crate::model::ProcessState::Stopped);
                self.run_signal(if suspended {
                    crate::sys::actions::Signal::Resume
                } else {
                    crate::sys::actions::Signal::Suspend
                });
            }
            3 => self.toggle_priority(),
            4 => self.show_why = true,
            5 => {
                if let Some(p) = self.snapshot.find(&menu.id) {
                    host.clipboard_set(&p.id.pid.to_string());
                }
            }
            _ => {}
        }
    }

    fn run_goto(&mut self, text: &str) {
        let trimmed = text.trim();
        let pid = if let Ok(port) = trimmed.parse::<u16>() {
            self.snapshot
                .connections
                .iter()
                .find(|c| c.local_port == port)
                .and_then(|c| c.pid)
        } else {
            trimmed.parse::<u32>().ok()
        };
        if let Some(pid) = pid {
            if let Some(p) = self.snapshot.find_pid(pid) {
                self.selection = Some(p.id);
            }
        }
        self.goto = None;
    }

    fn on_key(&mut self, key: Key, mods: Modifiers, host: &mut dyn Host) {
        if self.menu.is_some() {
            match key {
                Key::Escape => {
                    self.menu = None;
                    self.hover_menu = None;
                }
                Key::Up => {
                    let index = self.hover_menu.unwrap_or(0).saturating_sub(1);
                    self.hover_menu = Some(index);
                }
                Key::Down => {
                    let index = (self.hover_menu.unwrap_or(0) + 1).min(MENU_ITEMS.len() - 1);
                    self.hover_menu = Some(index);
                }
                Key::Enter => {
                    if let Some(index) = self.hover_menu {
                        self.run_menu_action(index, host);
                    }
                }
                Key::Char(c) if ('1'..='6').contains(&c) => {
                    let index = c as usize - '1' as usize;
                    if index < MENU_ITEMS.len() {
                        self.run_menu_action(index, host);
                    }
                }
                _ => {}
            }
            return;
        }
        if self.goto.is_some() {
            match key {
                Key::Escape => self.goto = None,
                Key::Backspace => {
                    if let Some(text) = self.goto.as_mut() {
                        text.pop();
                    }
                }
                Key::Enter => {
                    let text = self.goto.take().unwrap_or_default();
                    self.run_goto(&text);
                }
                _ => {}
            }
            return;
        }
        if self.palette_open {
            match key {
                Key::Escape => {
                    self.palette_open = false;
                    self.palette_query.clear();
                }
                Key::Up => self.palette_index = self.palette_index.saturating_sub(1),
                Key::Down => {
                    let n = self.palette_matches().len();
                    if n > 0 {
                        self.palette_index = (self.palette_index + 1).min(n - 1);
                    }
                }
                Key::Backspace => {
                    self.palette_query.pop();
                    self.palette_index = 0;
                }
                Key::Enter => {
                    self.run_palette(host);
                    self.palette_open = false;
                    self.palette_query.clear();
                }
                _ => {}
            }
            return;
        }
        let label = key_label(key, mods);
        if let Some(action) = self.override_action(&label) {
            match action {
                "theme" => self.cycle_theme(),
                "palette" => self.palette_open = true,
                "help" => self.show_help = !self.show_help,
                "quit" => host.quit(),
                "pause" => self.paused = !self.paused,
                "next_sort" => self.sort = self.sort.next(),
                "view_flat" => self.view_mode = ViewMode::Flat,
                "view_tree" => self.view_mode = ViewMode::Tree,
                "view_apps" => self.view_mode = ViewMode::Apps,
                "refresh" => self
                    .refresh
                    .store(true, std::sync::atomic::Ordering::Relaxed),
                _ => {}
            }
            return;
        }
        if self.pending.is_some() {
            match key {
                Key::Char('y') | Key::Char('Y') | Key::Enter => self.apply_confirmation(true),
                Key::Char('n') | Key::Char('N') | Key::Escape => self.apply_confirmation(false),
                _ => {}
            }
            return;
        }
        if self.search_focus {
            match key {
                Key::Escape => self.search_focus = false,
                Key::Enter => self.search_focus = false,
                Key::Backspace => {
                    self.search.pop();
                }
                _ => {}
            }
            return;
        }
        match key {
            Key::Char('g') if mods.ctrl => self.goto = Some(String::new()),
            Key::Char('k') | Key::Char('p') if mods.ctrl => self.palette_open = true,
            Key::Char('/') | Key::Char('f') if mods.ctrl => self.search_focus = true,
            Key::Char('/') => self.search_focus = true,
            Key::Up => self.move_selection(-1),
            Key::Down => self.move_selection(1),
            Key::Right => {
                let group = self.selection.and_then(|id| {
                    self.rows()
                        .iter()
                        .find(|r| r.process.id == id)
                        .and_then(|r| r.group.clone())
                });
                if let Some(key) = group {
                    self.expanded.insert(key);
                }
            }
            Key::Left => {
                let group = self.selection.and_then(|id| {
                    self.rows()
                        .iter()
                        .find(|r| r.process.id == id)
                        .and_then(|r| r.group.clone())
                });
                if let Some(key) = group {
                    self.expanded.remove(&key);
                }
            }
            Key::Char(' ') => self.paused = !self.paused,
            Key::Char('t') if mods.ctrl => self.cycle_theme(),
            Key::Char('1') if mods.ctrl => self.set_tab(Tab::Processes),
            Key::Char('2') if mods.ctrl => self.set_tab(Tab::Performance),
            Key::Char('3') if mods.ctrl => self.set_tab(Tab::Connections),
            Key::Char('4') if mods.ctrl => self.set_tab(Tab::Users),
            Key::Char('5') if mods.ctrl => self.set_tab(Tab::Startup),
            Key::Char('6') if mods.ctrl => self.set_tab(Tab::Services),
            Key::Char(']') => {
                self.sort = self.sort.next();
                self.sort_ascending = false;
            }
            Key::Char('[') => {
                self.sort = self.sort.prev();
                self.sort_ascending = false;
            }
            Key::Char('r') => self.sort_ascending = !self.sort_ascending,
            Key::Char('t') => self.view_mode = self.view_mode.next(),
            Key::Char('i') | Key::Enter => self.show_detail = !self.show_detail,
            Key::Char('w') => self.show_why = !self.show_why,
            Key::Char('s') => {
                let suspended = self
                    .selected()
                    .is_some_and(|p| p.state == crate::model::ProcessState::Stopped);
                self.run_signal(if suspended {
                    Signal::Resume
                } else {
                    Signal::Suspend
                });
            }
            Key::Char('p') => self.toggle_priority(),
            Key::Delete => {
                if let Some(id) = self.selection {
                    self.pending = Some(PendingKill {
                        id,
                        force: mods.shift,
                    });
                }
            }
            Key::Escape => {
                self.show_help = false;
                self.show_detail = false;
                self.show_why = false;
                self.show_slow = false;
                self.selection = None;
                self.menu = None;
                self.hover_menu = None;
            }
            Key::F(1) => self.show_help = !self.show_help,
            Key::F(2) => self.show_about = !self.show_about,
            Key::Char('q') if mods.ctrl => host.quit(),
            Key::F(5) => self
                .refresh
                .store(true, std::sync::atomic::Ordering::Relaxed),
            _ => {}
        }
    }

    fn persist_settings(&mut self) {
        let _ = self.settings.save();
    }

    fn persist_theme(&mut self) {
        self.settings.theme = if self.theme.bg == Theme::light().bg {
            crate::settings::ThemeChoice::Light
        } else if self.theme.bg == Theme::medium().bg {
            crate::settings::ThemeChoice::Medium
        } else {
            crate::settings::ThemeChoice::Dark
        };
        self.persist_settings();
    }

    fn footer_rects(&self) -> Vec<(Rect, usize)> {
        let widths = [68.0, 76.0, 84.0, 104.0];
        let gap = 6.0 * self.scale;
        let total: f32 =
            widths.iter().sum::<f32>() * self.scale + gap * (FOOTER_LABELS.len() - 1) as f32;
        let mut x = self.width - 10.0 * self.scale - total;
        let y = self.height - FOOTER_H * self.scale + 2.0 * self.scale;
        let h = FOOTER_H * self.scale - 4.0 * self.scale;
        let mut out = Vec::new();
        for (i, w) in widths.iter().enumerate() {
            let width = *w * self.scale;
            out.push((Rect::new(x, y, width, h), i));
            x += width + gap;
        }
        out
    }

    fn settings_labels(&self) -> Vec<String> {
        let on = |value: bool| if value { "on" } else { "off" };
        vec![
            format!("Theme: {:?}", self.settings.theme),
            format!("Launch at login: {}", on(self.settings.launch_at_login)),
            format!("Auto update: {}", on(self.settings.auto_update)),
            format!("Start minimized: {}", on(self.settings.start_minimized)),
            format!(
                "Lazy sort: {}",
                on(self.sort_mode == crate::settings::SortMode::Lazy)
            ),
            format!("Only my processes: {}", on(self.only_my_processes)),
            format!("Hide system: {}", on(self.hide_system)),
        ]
    }

    fn settings_rects(&self) -> Vec<(Rect, usize)> {
        let w = 250.0 * self.scale;
        let item_h = 26.0 * self.scale;
        let x = self.width - w - 12.0 * self.scale;
        let y = self.height - FOOTER_H * self.scale - 7.0 * item_h - 8.0 * self.scale;
        (0..7)
            .map(|i| (Rect::new(x, y + i as f32 * item_h, w, item_h), i))
            .collect()
    }

    fn run_settings_action(&mut self, index: usize) {
        match index {
            0 => self.cycle_theme(),
            1 => self.settings.launch_at_login = !self.settings.launch_at_login,
            2 => self.settings.auto_update = !self.settings.auto_update,
            3 => self.settings.start_minimized = !self.settings.start_minimized,
            4 => {
                self.sort_mode = if self.sort_mode == crate::settings::SortMode::Lazy {
                    crate::settings::SortMode::Responsive
                } else {
                    crate::settings::SortMode::Lazy
                }
            }
            5 => self.only_my_processes = !self.only_my_processes,
            6 => self.hide_system = !self.hide_system,
            _ => {}
        }
        self.persist_settings();
    }

    fn run_footer_action(&mut self, index: usize) {
        match index {
            0 => self.show_help = !self.show_help,
            1 => self.show_about = !self.show_about,
            2 => self.cycle_theme(),
            3 => self.show_settings = !self.show_settings,
            _ => {}
        }
    }

    fn cycle_theme(&mut self) {
        self.theme_auto = false;
        self.theme = if self.theme.bg == Theme::light().bg {
            Theme::medium()
        } else if self.theme.bg == Theme::medium().bg {
            Theme::dark()
        } else {
            Theme::light()
        };
        self.persist_theme();
    }

    fn set_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.session.tab = tab.index();
        save_session(&self.session);
    }

    fn paint_header(&self, canvas: &mut Canvas) {
        let y = HEADER_Y * self.scale;
        let spec = TextSpec {
            size: 11.0 * self.scale,
            style: FontStyle::Bold,
            color: self.theme.muted,
        };
        let headers = [
            "PID".to_owned(),
            "NAME".to_owned(),
            "STATE".to_owned(),
            format_cpu(Metric::Value(self.smooth_system_cpu.unwrap_or_else(|| {
                self.snapshot.system.cpu_total.value().unwrap_or(0.0)
            }))),
            format_bytes(self.snapshot.system.mem_used),
            "THREADS".to_owned(),
            "CPU TIME".to_owned(),
            "AGE".to_owned(),
        ];
        let mut x = 12.0 * self.scale;
        for (text, w) in headers.iter().zip(COLUMN_WIDTHS) {
            canvas.draw_text(&self.fonts, text, x, y, spec);
            x += w * self.scale;
        }
        let cmd_x = 12.0 * self.scale + COLUMN_WIDTHS.iter().sum::<f32>() * self.scale;
        canvas.draw_text(&self.fonts, "COMMAND LINE", cmd_x, y, spec);
        canvas.fill_rect(
            Rect::new(0.0, y + 6.0 * self.scale, self.width, 1.0 * self.scale),
            self.theme.rule,
        );
    }

    fn paint_rows(&self, canvas: &mut Canvas) {
        let rows = self.rows();
        let top = ROW_Y * self.scale;
        let visible = ((self.height - FOOTER_H * self.scale - top) / (ROW_H * self.scale)).ceil()
            as usize
            + 1;
        let first = (self.scroll.offset / (ROW_H * self.scale)) as usize;
        let spec = TextSpec {
            size: 13.0 * self.scale,
            style: FontStyle::Regular,
            color: self.theme.fg,
        };
        for (i, row) in rows.iter().skip(first).take(visible).enumerate() {
            let p = row.process;
            let y = top + (first + i) as f32 * ROW_H * self.scale;
            if y + ROW_H * self.scale > self.height - FOOTER_H * self.scale {
                break;
            }
            if self.selection == Some(p.id) {
                canvas.fill_rect(
                    Rect::new(0.0, y, self.width, ROW_H * self.scale),
                    self.theme.sel,
                );
            } else if self.hover_row == Some(p.id) {
                let accent = self.theme.accent;
                canvas.fill_rect(
                    Rect::new(0.0, y, self.width, ROW_H * self.scale),
                    crate::gfx::color::Color::rgba(accent.r, accent.g, accent.b, 42),
                );
            }
            let cols = [
                p.id.pid.to_string(),
                truncate(&row.label, 32),
                p.state.as_str().to_owned(),
                format_cpu(row.cpu),
                format_bytes(row.memory),
                format_metric(p.threads, 0),
                format_duration(p.cpu_time),
                format_duration(p.age_secs),
            ];
            let mut x = 12.0 * self.scale;
            for (j, text) in cols.iter().enumerate() {
                let w = COLUMN_WIDTHS[j] * self.scale;
                if j == 3 {
                    if let Some(cpu) = p.cpu_pct.value() {
                        let accent = self.theme.accent;
                        let alpha = (cpu.clamp(0.0, 100.0) / 100.0 * 46.0) as u8;
                        canvas.fill_rect(
                            Rect::new(
                                x - 2.0 * self.scale,
                                y + 2.0 * self.scale,
                                w - 4.0 * self.scale,
                                ROW_H * self.scale - 4.0 * self.scale,
                            ),
                            crate::gfx::color::Color::rgba(accent.r, accent.g, accent.b, alpha),
                        );
                    }
                }
                let row_spec = if row.is_group {
                    TextSpec {
                        style: FontStyle::Bold,
                        color: self.theme.fg,
                        ..spec
                    }
                } else {
                    spec
                };
                canvas.draw_text(&self.fonts, text, x, y + 19.0 * self.scale, row_spec);
                x += w;
            }
            let text = match &p.cmdline {
                Metric::Value(line) => line.clone(),
                Metric::Unavailable(_) => match &p.path {
                    Metric::Value(path) => format!("{path} (command line unavailable)"),
                    Metric::Unavailable(_) => "—".into(),
                },
            };
            let chars = ((self.width - x - 12.0 * self.scale) / (7.0 * self.scale)) as usize;
            canvas.draw_text(
                &self.fonts,
                &truncate(&text, chars.max(8)),
                x,
                y + 19.0 * self.scale,
                spec,
            );
        }
        for (i, exited) in self.snapshot.exited.iter().take(visible).enumerate() {
            let y = top + (first + rows.len() + i) as f32 * ROW_H * self.scale;
            if y + ROW_H * self.scale > self.height {
                break;
            }
            let ghost = TextSpec {
                color: self.theme.muted,
                ..spec
            };
            canvas.draw_text(
                &self.fonts,
                &format!("{} (exited)", exited.name),
                82.0 * self.scale,
                y + 18.0 * self.scale,
                ghost,
            );
        }
        let track_x = self.width - 7.0 * self.scale;
        let track_top = ROW_Y * self.scale;
        let track_h = (self.height - FOOTER_H * self.scale - track_top).max(0.0);
        canvas.fill_rect(
            Rect::new(track_x, track_top, 4.0 * self.scale, track_h),
            self.theme.rule,
        );
        let viewport = self.scroll.viewport_height.max(1.0);
        let content = self.scroll.content_height.max(viewport);
        let thumb_h = (track_h * viewport / content)
            .max(18.0 * self.scale)
            .min(track_h);
        let thumb_y = track_top
            + (self.scroll.offset / (content - viewport).max(1.0)) * (track_h - thumb_h).max(0.0);
        let accent = self.theme.accent;
        canvas.fill_rect(
            Rect::new(track_x, thumb_y, 4.0 * self.scale, thumb_h),
            Color::rgba(accent.r, accent.g, accent.b, 150),
        );
    }

    fn paint_status(&self, canvas: &mut Canvas) {
        let footer_y = self.height - FOOTER_H * self.scale;
        canvas.fill_rect(
            Rect::new(0.0, footer_y, self.width, FOOTER_H * self.scale),
            self.theme.code_bg,
        );
        canvas.fill_rect(
            Rect::new(0.0, footer_y, self.width, self.scale.max(1.0)),
            self.theme.rule,
        );
        let stream = if self.paused {
            "paused"
        } else if self.hover_list {
            "frozen (hover)"
        } else if self.ctrl_held {
            "frozen (Ctrl)"
        } else if self.menu.is_some() {
            "frozen (menu)"
        } else {
            "live"
        };
        let sort_name = match self.sort {
            SortKey::Cpu => "cpu",
            SortKey::Memory => "mem",
            SortKey::Name => "name",
            SortKey::Pid => "pid",
        };
        let sort_order = if self.sort_ascending { "↑" } else { "↓" };
        let limited = if self.capabilities.contains(&Capability::CommandLine)
            && self.capabilities.contains(&Capability::Owner)
        {
            ""
        } else {
            " · limited view"
        };
        let sort_mode = match self.sort_mode {
            crate::settings::SortMode::Lazy => "lazy",
            crate::settings::SortMode::Responsive => "responsive",
        };
        let status = format!(
            "{stream} · {} processes · CPU {} · {} · {}{sort_order} ({sort_mode}){limited} · F1 help · {} µs/tick",
            self.snapshot.processes.len(),
            format_cpu(Metric::Value(
                self.smooth_system_cpu
                    .unwrap_or_else(|| self.snapshot.system.cpu_total.value().unwrap_or(0.0)),
            )),
            self.view_mode.name(),
            sort_name,
            self.snapshot.own_tick_us,
        );
        if let Some(message) = self.alerts_fired.first() {
            canvas.draw_text(
                &self.fonts,
                &format!("alert: {}", truncate(message, 90)),
                12.0 * self.scale,
                self.height - FOOTER_H * self.scale - 12.0 * self.scale,
                TextSpec {
                    size: 11.0 * self.scale,
                    style: FontStyle::Bold,
                    color: self.theme.accent,
                },
            );
        }
        canvas.draw_text(
            &self.fonts,
            &status,
            12.0 * self.scale,
            self.height - 10.0 * self.scale,
            TextSpec {
                size: 11.0 * self.scale,
                style: FontStyle::Regular,
                color: self.theme.muted,
            },
        );
        for ((r, index), label) in self.footer_rects().iter().zip(FOOTER_LABELS.iter()) {
            let hovered = self.footer_hover == Some(*index);
            canvas.fill_rounded_rect(*r, 4.0 * self.scale, self.theme.sel);
            if hovered {
                canvas.fill_rounded_rect(
                    *r,
                    4.0 * self.scale,
                    Color::rgba(
                        self.theme.accent.r,
                        self.theme.accent.g,
                        self.theme.accent.b,
                        46,
                    ),
                );
            }
            canvas.draw_text(
                &self.fonts,
                label,
                r.x + 8.0 * self.scale,
                r.y + 16.0 * self.scale,
                TextSpec {
                    size: 11.0 * self.scale,
                    style: FontStyle::Regular,
                    color: if hovered {
                        self.theme.fg
                    } else {
                        self.theme.muted
                    },
                },
            );
        }
    }

    fn paint_overlay(&self, canvas: &mut Canvas) {
        if self.menu.is_some() {
            let rects = self.menu_rects();
            if let Some((r, _)) = rects.first() {
                let h = rects.len() as f32 * MENU_ITEM_H * self.scale;
                canvas.fill_rect(Rect::new(r.x, r.y, r.w, h), self.theme.code_bg);
                canvas.fill_rect(
                    Rect::new(r.x, r.y, r.w, 2.0 * self.scale),
                    self.theme.accent,
                );
            }
            for ((r, index), label) in rects.iter().zip(MENU_ITEMS.iter()) {
                if self.hover_menu == Some(*index) {
                    canvas.fill_rect(*r, self.theme.sel);
                }
                canvas.draw_text(
                    &self.fonts,
                    label,
                    r.x + 12.0 * self.scale,
                    r.y + 16.0 * self.scale,
                    TextSpec {
                        size: 12.0 * self.scale,
                        style: FontStyle::Regular,
                        color: self.theme.fg,
                    },
                );
            }
            return;
        }
        if self.show_settings {
            let rects = self.settings_rects();
            let labels = self.settings_labels();
            if let Some((r, _)) = rects.first() {
                canvas.fill_rect(
                    Rect::new(r.x, r.y, r.w, rects.len() as f32 * r.h),
                    self.theme.code_bg,
                );
                canvas.fill_rect(
                    Rect::new(r.x, r.y, r.w, 2.0 * self.scale),
                    self.theme.accent,
                );
            }
            for ((r, index), label) in rects.iter().zip(labels.iter()) {
                if self.settings_hover == Some(*index) {
                    canvas.fill_rect(*r, self.theme.sel);
                }
                canvas.draw_text(
                    &self.fonts,
                    label,
                    r.x + 10.0 * self.scale,
                    r.y + 17.0 * self.scale,
                    TextSpec {
                        size: 11.0 * self.scale,
                        style: FontStyle::Regular,
                        color: self.theme.fg,
                    },
                );
            }
        }
        if let Some(text) = &self.goto {
            let w = 320.0 * self.scale;
            let h = 44.0 * self.scale;
            let x = (self.width - w) / 2.0;
            let y = 60.0 * self.scale;
            canvas.fill_rect(Rect::new(x, y, w, h), self.theme.bg);
            canvas.fill_rect(Rect::new(x, y, w, 2.0 * self.scale), self.theme.accent);
            canvas.draw_text(
                &self.fonts,
                &format!("go to PID or port: {text}▌"),
                x + 12.0 * self.scale,
                y + 28.0 * self.scale,
                TextSpec {
                    size: 13.0 * self.scale,
                    style: FontStyle::Regular,
                    color: self.theme.fg,
                },
            );
            return;
        }
        if self.palette_open {
            let w = 420.0 * self.scale;
            let matches = self.palette_matches();
            let shown = matches.len().min(9);
            let h = (60.0 + shown as f32 * 22.0) * self.scale;
            let x = (self.width - w) / 2.0;
            let y = (self.height - h) / 2.0;
            canvas.fill_rect(Rect::new(x, y, w, h), self.theme.bg);
            canvas.fill_rect(Rect::new(x, y, w, 2.0 * self.scale), self.theme.accent);
            canvas.draw_text(
                &self.fonts,
                &format!("command: {}▌", self.palette_query),
                x + 12.0 * self.scale,
                y + 26.0 * self.scale,
                TextSpec {
                    size: 13.0 * self.scale,
                    style: FontStyle::Regular,
                    color: self.theme.fg,
                },
            );
            for (row, index) in matches.iter().take(9).enumerate() {
                let selected = row == self.palette_index;
                if selected {
                    canvas.fill_rect(
                        Rect::new(
                            x + 4.0 * self.scale,
                            y + (40.0 + row as f32 * 22.0) * self.scale,
                            w - 8.0 * self.scale,
                            20.0 * self.scale,
                        ),
                        self.theme.sel,
                    );
                }
                canvas.draw_text(
                    &self.fonts,
                    PALETTE[*index].0,
                    x + 12.0 * self.scale,
                    y + (55.0 + row as f32 * 22.0) * self.scale,
                    TextSpec {
                        size: 12.0 * self.scale,
                        style: FontStyle::Regular,
                        color: self.theme.fg,
                    },
                );
            }
            return;
        }
        if self.show_about {
            let w = 460.0 * self.scale;
            let h = 190.0 * self.scale;
            let x = (self.width - w) / 2.0;
            let y = (self.height - h) / 2.0;
            canvas.fill_rect(Rect::new(x, y, w, h), self.theme.bg);
            canvas.fill_rect(Rect::new(x, y, w, 2.0 * self.scale), self.theme.accent);
            let lines = [
                format!("manager {}", env!("CARGO_PKG_VERSION")),
                format!("source: {}", self.source_name),
                format!("last sampler read: {} µs", self.snapshot.own_tick_us),
                format!("capabilities: {}", self.capabilities.len()),
                "every number is defined in docs/METRICS.md".to_owned(),
                "no dependencies · no telemetry · MIT".to_owned(),
                "F2 to close".to_owned(),
            ];
            for (i, line) in lines.iter().enumerate() {
                canvas.draw_text(
                    &self.fonts,
                    line,
                    x + 16.0 * self.scale,
                    y + (28.0 + i as f32 * 22.0) * self.scale,
                    TextSpec {
                        size: 12.0 * self.scale,
                        style: FontStyle::Regular,
                        color: self.theme.fg,
                    },
                );
            }
            return;
        }
        if let Some(pending) = &self.pending {
            let w = 460.0 * self.scale;
            let h = 180.0 * self.scale;
            let x = (self.width - w) / 2.0;
            let y = (self.height - h) / 2.0;
            let r = Rect::new(x, y, w, h);
            canvas.fill_rect(r, self.theme.bg);
            canvas.fill_rect(Rect::new(x, y, w, 2.0 * self.scale), self.theme.accent);
            let mode = if pending.force {
                "Force kill"
            } else {
                "End task"
            };
            canvas.draw_text(
                &self.fonts,
                &format!("{mode} pid {}?", pending.id.pid),
                x + 16.0 * self.scale,
                y + 40.0 * self.scale,
                TextSpec {
                    size: 16.0 * self.scale,
                    style: FontStyle::Bold,
                    color: self.theme.fg,
                },
            );
            let affected = act::tree_ids(&self.snapshot, pending.id).len();
            let preview = format!(
                "affects {affected} process{}",
                if affected == 1 { "" } else { "es" }
            );
            canvas.draw_text(
                &self.fonts,
                &preview,
                x + 16.0 * self.scale,
                y + 66.0 * self.scale,
                TextSpec {
                    size: 12.0 * self.scale,
                    style: FontStyle::Regular,
                    color: self.theme.fg,
                },
            );
            let mut line_y = y + 90.0 * self.scale;
            for diagnosis in crate::explain::kill_diagnosis(&self.snapshot, pending.id)
                .iter()
                .take(3)
            {
                canvas.draw_text(
                    &self.fonts,
                    &truncate(&diagnosis.text, 64),
                    x + 16.0 * self.scale,
                    line_y,
                    TextSpec {
                        size: 11.0 * self.scale,
                        style: FontStyle::Regular,
                        color: self.theme.muted,
                    },
                );
                line_y += 16.0 * self.scale;
            }
            canvas.draw_text(
                &self.fonts,
                "Enter/Y confirm · N/Esc cancel",
                x + 16.0 * self.scale,
                y + h - 20.0 * self.scale,
                TextSpec {
                    size: 12.0 * self.scale,
                    style: FontStyle::Regular,
                    color: self.theme.muted,
                },
            );
        } else if self.show_slow {
            let x = 24.0 * self.scale;
            let mut y = ROW_Y * self.scale;
            for line in crate::explain::why_slow(&self.snapshot) {
                canvas.draw_text(
                    &self.fonts,
                    &format!("[{}] {}", line.confidence, truncate(&line.text, 100)),
                    x,
                    y,
                    TextSpec {
                        size: 12.0 * self.scale,
                        style: FontStyle::Regular,
                        color: self.theme.fg,
                    },
                );
                y += 18.0 * self.scale;
            }
        } else if self.show_why {
            let x = 24.0 * self.scale;
            let mut y = ROW_Y * self.scale;
            if let Some(p) = self.selected() {
                for line in crate::explain::why_running(&self.snapshot, p.id) {
                    canvas.draw_text(
                        &self.fonts,
                        &format!("[{}] {}", line.confidence, truncate(&line.text, 96)),
                        x,
                        y,
                        TextSpec {
                            size: 12.0 * self.scale,
                            style: FontStyle::Regular,
                            color: self.theme.fg,
                        },
                    );
                    y += 18.0 * self.scale;
                }
            }
        } else if self.show_help {
            let x = 24.0 * self.scale;
            let mut y = ROW_Y * self.scale;
            for line in [
                "/ search",
                "↑/↓ move",
                "Space pause",
                "Enter details",
                "w why is this running?",
                "s suspend / resume",
                "p lower / restore priority",
                "Delete end task",
                "Shift+Delete force kill",
                "]/[ sort columns",
                "r reverse sort",
                "Ctrl+T theme",
                "Ctrl+1/2 tab",
                "F5 refresh",
                "F1 close help",
                "Ctrl+Q quit",
            ] {
                canvas.draw_text(
                    &self.fonts,
                    line,
                    x,
                    y,
                    TextSpec {
                        size: 12.0 * self.scale,
                        style: FontStyle::Regular,
                        color: self.theme.fg,
                    },
                );
                y += 18.0 * self.scale;
            }
        } else if self.show_detail {
            if let Some(p) = self.selected() {
                let x = self.width - 320.0 * self.scale;
                let mut y = ROW_Y * self.scale;
                let mut lines = vec![
                    format!("PID {}  {}", p.id.pid, p.display_name()),
                    format!("state: {}", p.state.as_str()),
                    format!("path: {}", p.path),
                    format!("cmd: {}", p.cmdline),
                    format!("cpu: {}  total {}", p.cpu_pct, p.cpu_time),
                    format!("mem: {}", format_bytes(p.mem)),
                    format!("age: {}", p.age_secs),
                ];
                if let Some(note) = crate::explain::glossary_note(p, &self.glossary) {
                    lines.push(format!("note: {}", truncate(&note, 60)));
                }
                for line in lines {
                    canvas.draw_text(
                        &self.fonts,
                        &truncate(&line, 44),
                        x,
                        y,
                        TextSpec {
                            size: 11.0 * self.scale,
                            style: FontStyle::Regular,
                            color: self.theme.fg,
                        },
                    );
                    y += 17.0 * self.scale;
                }
            }
        }
    }
}

impl Handler for App {
    fn on_event(&mut self, ev: Event, host: &mut dyn Host) {
        #[cfg(any(target_os = "windows", all(unix, not(target_os = "macos")), test))]
        let redraw = !matches!(ev, Event::Tick | Event::Frame);
        #[cfg(not(any(target_os = "windows", all(unix, not(target_os = "macos")), test)))]
        let redraw = !matches!(ev, Event::Tick);
        match ev {
            Event::Resized {
                width,
                height,
                scale,
            } => {
                self.width = width.max(MIN_WIDTH as usize) as f32;
                self.height = height as f32;
                self.scale = scale.max(0.5);
            }
            Event::KeyDown { key, mods } => {
                if key == Key::ModifierCtrl {
                    self.ctrl_held = true;
                }
                self.on_key(key, mods, host);
            }
            Event::KeyUp { key, .. } => {
                if key == Key::ModifierCtrl {
                    self.ctrl_held = false;
                }
            }
            Event::Text(text) => {
                if let Some(goto) = self.goto.as_mut() {
                    for c in text.chars() {
                        if c.is_ascii_digit() {
                            goto.push(c);
                        }
                    }
                } else if self.palette_open {
                    for c in text.chars() {
                        if !c.is_control() {
                            self.palette_query.push(c);
                        }
                    }
                    self.palette_index = 0;
                } else if self.search_focus {
                    for c in text.chars() {
                        if !c.is_control() {
                            self.search.push(c);
                        }
                    }
                }
            }
            Event::MouseDown { x, y, button } => {
                if self.show_settings {
                    self.selection = None;
                    self.hover_menu = None;
                    if let Some((_, index)) = self
                        .settings_rects()
                        .into_iter()
                        .find(|(r, _)| r.contains(crate::gfx::geom::Point { x, y }))
                    {
                        self.run_settings_action(index);
                    } else {
                        self.show_settings = false;
                    }
                } else if self.menu.is_some() {
                    if button == MouseButton::Left {
                        if let Some((_, index)) = self
                            .menu_rects()
                            .into_iter()
                            .find(|(r, _)| r.contains(crate::gfx::geom::Point { x, y }))
                        {
                            self.run_menu_action(index, host);
                        } else {
                            self.menu = None;
                            self.hover_menu = None;
                        }
                    }
                } else if y <= titlebar::HEIGHT * self.scale {
                    // Any click on the title bar drops the row highlight and the menu.
                    self.selection = None;
                    self.menu = None;
                    let names = tab_names();
                    let lay = titlebar::layout(&self.fonts, &names, self.width, self.scale);
                    match titlebar::hit_test(&lay, x, y) {
                        TitleHit::Tab(i) => self.set_tab(Tab::from_index(i)),
                        TitleHit::Search => self.search_focus = true,
                        TitleHit::Drag => {}
                        TitleHit::Minimize => host.minimize(),
                        TitleHit::Maximize => host.toggle_maximize(),
                        TitleHit::Close => host.quit(),
                        _ => {}
                    }
                } else if y >= self.height - FOOTER_H * self.scale {
                    self.selection = None;
                    self.menu = None;
                    self.hover_menu = None;
                    if button == MouseButton::Left {
                        if let Some((_, index)) = self
                            .footer_rects()
                            .into_iter()
                            .find(|(r, _)| r.contains(crate::gfx::geom::Point { x, y }))
                        {
                            self.run_footer_action(index);
                        }
                    }
                } else if self.tab != Tab::Processes {
                    // Clicking any other tab's content is outside the process table.
                    self.selection = None;
                    self.menu = None;
                    self.hover_menu = None;
                } else if y < ROW_Y * self.scale {
                    // A header click also clears any selection made by a previous row click.
                    self.selection = None;
                    self.menu = None;
                    // Click-to-sort: the header columns are hit regions, like Task Manager.
                    let mut edge = 12.0 * self.scale;
                    for (column, width) in COLUMN_WIDTHS.iter().enumerate() {
                        let right = edge + *width * self.scale;
                        if x >= edge && x < right {
                            if let Some(key) = SortKey::from_column(column) {
                                if key == self.sort {
                                    self.sort_ascending = !self.sort_ascending;
                                } else {
                                    self.sort = key;
                                    self.sort_ascending = false;
                                }
                            }
                            break;
                        }
                        edge = right;
                    }
                } else if x >= self.width - 14.0 * self.scale
                    && y >= ROW_Y * self.scale
                    && y <= self.height - FOOTER_H * self.scale
                {
                    self.selection = None;
                    self.menu = None;
                    let viewport = self.scroll.viewport_height.max(1.0);
                    let content = self.scroll.content_height.max(viewport);
                    let track_h =
                        (self.height - FOOTER_H * self.scale - ROW_Y * self.scale).max(0.0);
                    let thumb_h = (track_h * viewport / content)
                        .max(18.0 * self.scale)
                        .min(track_h);
                    let thumb_y = ROW_Y * self.scale
                        + (self.scroll.offset / (content - viewport).max(1.0))
                            * (track_h - thumb_h).max(0.0);
                    if y >= thumb_y && y <= thumb_y + thumb_h {
                        self.scroll_drag = true;
                    } else {
                        self.scroll.scroll_smooth(if y < thumb_y {
                            -viewport * 0.8
                        } else {
                            viewport * 0.8
                        });
                    }
                } else if button == MouseButton::Left {
                    let row = ((y - ROW_Y * self.scale) / (ROW_H * self.scale)) as usize;
                    let first = (self.scroll.offset / (ROW_H * self.scale)) as usize;
                    let clicked = self
                        .rows()
                        .get(first + row)
                        .map(|r| (r.process.id, r.group.clone(), r.is_group));
                    if let Some((id, group, is_group)) = clicked {
                        if is_group {
                            if let Some(key) = group {
                                if !self.expanded.remove(&key) {
                                    self.expanded.insert(key);
                                }
                            }
                        } else {
                            self.selection = Some(id);
                            self.menu = Some(MenuState { id, x, y });
                            self.hover_menu = None;
                        }
                    } else {
                        // Blank space below the last row is outside the table.
                        self.selection = None;
                        self.menu = None;
                    }
                } else {
                    self.selection = None;
                    self.menu = None;
                }
            }
            Event::MouseMove { x, y } => {
                self.mouse_idle_ticks = 0;
                if self.menu.is_some() {
                    self.hover_menu = self
                        .menu_rects()
                        .iter()
                        .position(|(r, _)| r.contains(crate::gfx::geom::Point { x, y }));
                }
                self.settings_hover = if self.show_settings {
                    self.settings_rects()
                        .iter()
                        .position(|(r, _)| r.contains(crate::gfx::geom::Point { x, y }))
                } else {
                    None
                };
                self.footer_hover = if y >= self.height - FOOTER_H * self.scale {
                    self.footer_rects()
                        .iter()
                        .position(|(r, _)| r.contains(crate::gfx::geom::Point { x, y }))
                } else {
                    None
                };
                if self.scroll_drag {
                    let viewport = self.scroll.viewport_height.max(1.0);
                    let content = self.scroll.content_height.max(viewport);
                    let track_h =
                        (self.height - FOOTER_H * self.scale - ROW_Y * self.scale).max(0.0);
                    let thumb_h = (track_h * viewport / content)
                        .max(18.0 * self.scale)
                        .min(track_h);
                    let span = (track_h - thumb_h).max(1.0);
                    let fraction =
                        ((y - ROW_Y * self.scale - thumb_h / 2.0) / span).clamp(0.0, 1.0);
                    let wanted = fraction * (content - viewport).max(0.0);
                    self.scroll.coast = 0.0;
                    self.scroll.offset = wanted;
                    self.scroll.target = wanted;
                } else {
                    self.hover_list = y > HEADER_Y * self.scale;
                    let first = (self.scroll.offset / (ROW_H * self.scale)) as usize;
                    let row = ((y - ROW_Y * self.scale) / (ROW_H * self.scale)) as usize;
                    self.hover_row =
                        if y >= ROW_Y * self.scale && y < self.height - FOOTER_H * self.scale {
                            self.rows().get(first + row).map(|r| r.process.id)
                        } else {
                            None
                        };
                    if y <= titlebar::HEIGHT * self.scale {
                        let names = tab_names();
                        let lay = titlebar::layout(&self.fonts, &names, self.width, self.scale);
                        self.hover_title = Some(titlebar::hit_test(&lay, x, y));
                    } else {
                        self.hover_title = None;
                    }
                }
            }
            Event::Scroll { dy, precise, .. } => {
                self.scroll.content_height = self.rows().len() as f32 * ROW_H * self.scale;
                self.scroll.viewport_height =
                    (self.height - FOOTER_H * self.scale - ROW_Y * self.scale).max(80.0);
                if precise {
                    self.scroll.scroll_by(dy);
                } else {
                    self.scroll.scroll_smooth(dy * 3.0);
                }
            }
            #[cfg(any(target_os = "windows", test))]
            Event::Pan { dx, dy, x, y } => {
                let _ = (dx, x, y);
                self.scroll.scroll_by(-dy);
            }
            #[cfg(any(target_os = "windows", test))]
            Event::PanEnd { vx, vy, .. } => {
                let _ = vx;
                self.scroll.coast_from(-vy);
            }
            Event::Tick => self.on_tick(host),
            #[cfg(any(target_os = "windows", all(unix, not(target_os = "macos")), test))]
            Event::Frame => self.on_tick(host),
            #[cfg(any(target_os = "windows", test))]
            Event::ThemeChanged { dark } => {
                if self.theme_auto {
                    self.theme = if dark { Theme::dark() } else { Theme::light() };
                }
            }
            Event::WindowGeometry(g) => {
                self.session.geometry = Some(g);
                self.session.tab = self.tab.index();
                save_session(&self.session);
            }
            Event::MouseLeave => {
                self.hover_list = false;
                self.hover_row = None;
                self.mouse_idle_ticks = 0;
            }
            Event::MouseUp { .. } => self.scroll_drag = false,
            Event::CloseRequested => host.quit(),
            #[cfg(any(target_os = "windows", target_os = "macos", test))]
            _ => {}
        }
        if redraw {
            host.request_redraw();
        }
    }

    fn paint(&mut self, canvas: &mut Canvas) {
        canvas.set_clip(None);
        canvas.fill_rect(Rect::new(0.0, 0.0, self.width, self.height), self.theme.bg);
        let names = tab_names();
        let lay = titlebar::layout(&self.fonts, &names, self.width, self.scale);
        titlebar::paint(
            canvas,
            &self.fonts,
            &self.theme,
            &lay,
            &titlebar::TabsSpec {
                names: &names,
                active: self.tab as usize,
            },
            self.hover_title,
            &titlebar::SearchSpec {
                text: &self.search,
                focused: self.search_focus,
            },
        );
        self.paint_status(canvas);
        match self.tab {
            Tab::Processes => {
                self.paint_header(canvas);
                self.paint_rows(canvas);
            }
            Tab::Performance => self.paint_performance(canvas),
            Tab::Connections => self.paint_connections(canvas),
            Tab::Users => self.paint_users(canvas),
            Tab::Startup => self.paint_startup(canvas),
            Tab::Services => self.paint_services(canvas),
        }
        self.paint_overlay(canvas);
    }

    fn title(&self) -> String {
        "manager".into()
    }

    fn title_hit(&self, x: f32, y: f32) -> TitleHit {
        let names = tab_names();
        let lay = titlebar::layout(&self.fonts, &names, self.width, self.scale);
        titlebar::hit_test(&lay, x, y)
    }

    fn cursor_at(&self, x: f32, y: f32) -> crate::ui::event::CursorShape {
        use crate::ui::event::CursorShape;
        // The title bar wins first: a text I-beam over the close button is a real bug.
        if y <= TITLE_H * self.scale {
            return match self.title_hit(x, y) {
                TitleHit::Search => CursorShape::IBeam,
                TitleHit::Drag => CursorShape::Arrow,
                _ => CursorShape::Hand,
            };
        }
        if y < HEADER_Y * self.scale {
            return CursorShape::IBeam;
        }
        if y < ROW_Y * self.scale {
            return CursorShape::Hand; // sortable header
        }
        CursorShape::Arrow
    }

    fn line_step_px(&self) -> f32 {
        21.0 * self.scale
    }

    fn initial_window(&self) -> Option<WindowGeometry> {
        self.session.geometry
    }

    fn grip_at(&self, _x: f32, _y: f32, band: f32) -> f32 {
        band
    }
}

impl App {
    fn paint_performance(&self, canvas: &mut Canvas) {
        let x = 24.0 * self.scale;
        let mut y = ROW_Y * self.scale;
        let s = &self.snapshot.system;
        let lines = [
            format!(
                "CPU total: {} ({:?} convention)",
                s.cpu_total, self.cpu_convention
            ),
            format!(
                "user {} / kernel {} / idle {} / IRQ {}",
                s.cpu_user, s.cpu_kernel, s.cpu_idle, s.cpu_irq
            ),
            format!("cores: {}", s.cores.len()),
            format!(
                "memory used {} available {} cached {}",
                format_bytes(s.mem_used),
                format_bytes(s.mem_available),
                format_bytes(s.mem_cached)
            ),
            format!(
                "health: {} ({})",
                s.memory_health.as_str(),
                s.memory_health_source
            ),
            format!(
                "disk: {} read/s {} write/s",
                format_bps(s.disk_read_bps),
                format_bps(s.disk_write_bps)
            ),
            format!(
                "network: {} rx/s {} tx/s",
                format_bps(s.net_rx_bps),
                format_bps(s.net_tx_bps)
            ),
            format!("processes {} threads {}", s.process_count, s.thread_count),
            format!(
                "capabilities: {}",
                self.capabilities
                    .iter()
                    .map(|c| format!("{c:?}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ];
        for line in lines {
            canvas.draw_text(
                &self.fonts,
                &truncate(&line, 110),
                x,
                y,
                TextSpec {
                    size: 13.0 * self.scale,
                    style: FontStyle::Regular,
                    color: self.theme.fg,
                },
            );
            y += 24.0 * self.scale;
        }
        for line in crate::explain::ledger_lines(&self.snapshot.ledger) {
            canvas.draw_text(
                &self.fonts,
                &line,
                x,
                y,
                TextSpec {
                    size: 13.0 * self.scale,
                    style: FontStyle::Regular,
                    color: self.theme.muted,
                },
            );
            y += 24.0 * self.scale;
        }
        y += 8.0 * self.scale;
        let cpu: Vec<f32> = self
            .snapshot
            .history
            .iter()
            .filter_map(|p| p.cpu.value())
            .collect();
        let mem: Vec<f32> = self
            .snapshot
            .history
            .iter()
            .filter_map(|p| p.mem_used.value().map(|v| v as f64))
            .map(|v| v as f32)
            .collect();
        let disk: Vec<f32> = self
            .snapshot
            .history
            .iter()
            .filter_map(|p| p.disk_read.value().map(|v| v as f32))
            .collect();
        let net: Vec<f32> = self
            .snapshot
            .history
            .iter()
            .filter_map(|p| p.net_rx.value().map(|v| v as f32))
            .collect();
        let graph_w = (self.width - x - 32.0 * self.scale).max(80.0);
        for (label, values) in [
            ("CPU", &cpu),
            ("MEMORY", &mem),
            ("DISK", &disk),
            ("NETWORK", &net),
        ] {
            canvas.draw_text(
                &self.fonts,
                label,
                x,
                y,
                TextSpec {
                    size: 11.0 * self.scale,
                    style: FontStyle::Bold,
                    color: self.theme.muted,
                },
            );
            y += 14.0 * self.scale;
            self.sparkline(canvas, values, x, y, graph_w, 26.0 * self.scale);
            y += 40.0 * self.scale;
        }
    }

    fn paint_connections(&self, canvas: &mut Canvas) {
        let x = 24.0 * self.scale;
        let mut y = ROW_Y * self.scale;
        let spec = TextSpec {
            size: 12.0 * self.scale,
            style: FontStyle::Regular,
            color: self.theme.fg,
        };
        if self.snapshot.connections.is_empty() {
            canvas.draw_text(
                &self.fonts,
                "No connection data from this OS or permission level.",
                x,
                y,
                TextSpec {
                    color: self.theme.muted,
                    ..spec
                },
            );
            return;
        }
        for c in &self.snapshot.connections {
            let line = format!(
                "{:<5} {:>6}  {:<12} pid {:>7}  {}",
                c.protocol,
                c.local_port,
                c.state,
                c.pid.map(|p| p.to_string()).unwrap_or_else(|| "—".into()),
                truncate(&c.remote, 40)
            );
            canvas.draw_text(&self.fonts, &line, x, y, spec);
            y += 20.0 * self.scale;
        }
    }

    fn paint_users(&self, canvas: &mut Canvas) {
        let x = 24.0 * self.scale;
        let mut y = ROW_Y * self.scale;
        let spec = TextSpec {
            size: 12.0 * self.scale,
            style: FontStyle::Regular,
            color: self.theme.fg,
        };
        for group in crate::query::users(&self.snapshot) {
            let line = format!(
                "{:<24} {:>4} processes  {:>10}  {:>6.1}% CPU",
                truncate(&group.user, 24),
                group.processes.len(),
                format_bytes(Metric::Value(group.memory)),
                group.cpu
            );
            canvas.draw_text(&self.fonts, &line, x, y, spec);
            y += 20.0 * self.scale;
        }
    }

    fn paint_startup(&self, canvas: &mut Canvas) {
        let x = 24.0 * self.scale;
        let mut y = ROW_Y * self.scale;
        let spec = TextSpec {
            size: 12.0 * self.scale,
            style: FontStyle::Regular,
            color: self.theme.fg,
        };
        if self.snapshot.lists.startup.is_empty() {
            canvas.draw_text(
                &self.fonts,
                "No startup entries found or permission denied.",
                x,
                y,
                TextSpec {
                    color: self.theme.muted,
                    ..spec
                },
            );
            return;
        }
        for item in &self.snapshot.lists.startup {
            let mark = if item.enabled { "on " } else { "off" };
            let line = format!("{mark}  {:<32} {}", truncate(&item.name, 32), item.source);
            canvas.draw_text(&self.fonts, &line, x, y, spec);
            y += 20.0 * self.scale;
        }
    }

    fn paint_services(&self, canvas: &mut Canvas) {
        let x = 24.0 * self.scale;
        let mut y = ROW_Y * self.scale;
        let spec = TextSpec {
            size: 12.0 * self.scale,
            style: FontStyle::Regular,
            color: self.theme.fg,
        };
        if self.snapshot.lists.services.is_empty() {
            canvas.draw_text(
                &self.fonts,
                "No service data from this OS or permission level.",
                x,
                y,
                TextSpec {
                    color: self.theme.muted,
                    ..spec
                },
            );
            return;
        }
        for service in self.snapshot.lists.services.iter().take(200) {
            let line = format!("{:<40} {}", truncate(&service.name, 40), service.state);
            canvas.draw_text(&self.fonts, &line, x, y, spec);
            y += 20.0 * self.scale;
        }
    }

    fn sparkline(&self, canvas: &mut Canvas, values: &[f32], x: f32, y: f32, w: f32, h: f32) {
        if values.len() < 2 {
            return;
        }
        let min = values.iter().copied().fold(f32::MAX, f32::min);
        let max = values.iter().copied().fold(f32::MIN, f32::max);
        let range = (max - min).max(1e-6);
        let bar = (w / values.len() as f32).max(1.0);
        for (i, value) in values.iter().enumerate() {
            let height = ((*value - min) / range * h).max(1.0);
            canvas.fill_rect(
                Rect::new(x + i as f32 * bar, y + h - height, bar, height),
                self.theme.accent,
            );
        }
    }
}

fn format_cpu(m: Metric<f32>) -> String {
    match m {
        Metric::Value(v) => format!("{v:.1}%"),
        Metric::Unavailable(Unavailable::NotYetSampled) => "—".into(),
        Metric::Unavailable(r) => format!("— ({r})"),
    }
}

fn format_metric<T: std::fmt::Display>(m: Metric<T>, _decimals: usize) -> String {
    match m {
        Metric::Value(v) => v.to_string(),
        Metric::Unavailable(r) => format!("— ({r})"),
    }
}

fn format_bytes(m: Metric<u64>) -> String {
    match m {
        Metric::Value(v) if v >= 1024 * 1024 * 1024 => {
            format!("{:.1} GiB", v as f64 / 1_073_741_824.0)
        }
        Metric::Value(v) if v >= 1024 * 1024 => format!("{:.1} MiB", v as f64 / 1_048_576.0),
        Metric::Value(v) if v >= 1024 => format!("{:.1} KiB", v as f64 / 1024.0),
        Metric::Value(v) => format!("{v} B"),
        Metric::Unavailable(Unavailable::NotYetSampled) => "—".into(),
        Metric::Unavailable(r) => format!("— ({r})"),
    }
}

fn format_duration(m: Metric<f64>) -> String {
    match m {
        Metric::Value(secs) if secs >= 3600.0 => format!(
            "{}h{}m",
            (secs / 3600.0) as u64,
            ((secs % 3600.0) / 60.0) as u64
        ),
        Metric::Value(secs) if secs >= 60.0 => {
            format!("{}m{}s", (secs / 60.0) as u64, (secs % 60.0) as u64)
        }
        Metric::Value(secs) => format!("{secs:.0}s"),
        Metric::Unavailable(Unavailable::NotYetSampled) => "—".into(),
        Metric::Unavailable(r) => format!("— ({r})"),
    }
}

fn format_bps(m: Metric<f64>) -> String {
    match m {
        Metric::Value(v) => format!("{v:.0} B/s"),
        Metric::Unavailable(Unavailable::NotYetSampled) => "—".into(),
        Metric::Unavailable(r) => format!("— ({r})"),
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// Spawn the sampler worker and open the real window.
pub fn run_gui() -> ! {
    let source = match make_source("real") {
        Ok(source) => source,
        Err(e) => {
            eprintln!("manager: {e}");
            std::process::exit(1);
        }
    };
    let source_name = source.name();
    let mut sampler = Sampler::new(source, SystemClock);
    let first = match sampler.tick() {
        Ok(snap) => snap,
        Err(e) => {
            eprintln!("manager: first sample failed: {e}");
            std::process::exit(1);
        }
    };
    let capabilities = sampler.capabilities();
    let (tx, rx) = mpsc::channel::<Snapshot>();
    let interval = Settings::load().refresh_ms.max(100);
    let app = App::new(first, capabilities, rx, source_name);
    let flag = app.refresh_flag();
    thread::spawn(move || loop {
        if flag.swap(false, std::sync::atomic::Ordering::Relaxed) {
            if let Ok(snap) = sampler.tick() {
                let _ = tx.send(snap);
            }
        }
        if let Ok(snap) = sampler.tick() {
            let _ = tx.send(snap);
        }
        thread::sleep(Duration::from_millis(interval));
    });
    if let Err(e) = platform::run(app) {
        eprintln!("manager: {e}");
    }
    std::process::exit(0)
}

/// Headless deterministic render for golden tests and README screenshots.
pub fn render_headless(spec: &[String]) -> Result<()> {
    let mut source_name = "fake:steady".to_owned();
    let mut theme = "dark".to_owned();
    let mut out = "out.ppm".to_owned();
    let mut width = 1280usize;
    let mut height = 720usize;
    for item in spec {
        if let Some(v) = item.strip_prefix("source=") {
            source_name = v.into();
        }
        if let Some(v) = item.strip_prefix("size=") {
            let mut dims = v.split('x');
            width = dims.next().and_then(|s| s.parse().ok()).unwrap_or(width);
            height = dims.next().and_then(|s| s.parse().ok()).unwrap_or(height);
        }
        if let Some(v) = item.strip_prefix("theme=") {
            theme = v.into();
        }
        if !item.contains('=') {
            out = item.clone();
        }
    }
    #[derive(Clone)]
    struct RenderClock {
        wall: Rc<Cell<i64>>,
        mono: Rc<Cell<u64>>,
    }
    impl Clock for RenderClock {
        fn now_wall(&self) -> i64 {
            self.wall.get()
        }
        fn now_mono(&self) -> u64 {
            self.mono.get()
        }
    }
    let clock = RenderClock {
        wall: Rc::new(Cell::new(1_765_123_200)),
        mono: Rc::new(Cell::new(0)),
    };
    let source =
        make_source(&source_name).map_err(|e| crate::error::Error::Usage(e.to_string()))?;
    let mut sampler = Sampler::new(source, clock.clone());
    sampler
        .tick()
        .map_err(|e| crate::error::Error::Usage(e.to_string()))?;
    clock.wall.set(1_765_123_201);
    clock.mono.set(1000);
    let mut snap = sampler
        .tick()
        .map_err(|e| crate::error::Error::Usage(e.to_string()))?;
    // Golden renders must be deterministic: the real sampler timing is measured with Instant.
    snap.own_tick_us = 0;
    let capabilities = sampler.capabilities();
    let (tx, rx) = mpsc::channel();
    let _ = tx.send(snap);
    let first = rx
        .recv()
        .map_err(|e| crate::error::Error::Usage(e.to_string()))?;
    let mut app = App::new(first, capabilities, rx, source_name);
    if theme == "light" {
        app.theme = Theme::light();
        app.theme_auto = false;
    }
    app.width = width as f32;
    app.height = height as f32;
    app.scale = 1.0;
    let mut canvas = Canvas::new(width, height);
    app.paint(&mut canvas);
    fs::write(out, canvas.to_ppm())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::NullHost;
    use crate::ui::event::Modifiers;

    fn app() -> App {
        let snapshot = make_source("fake:steady").unwrap().sample().unwrap();
        let (tx, rx) = mpsc::channel();
        let _ = tx.send(snapshot.clone());
        App::new(snapshot, Vec::new(), rx, "fake:steady".into())
    }

    #[test]
    fn ctrl_hold_state_follows_key_down_and_key_up() {
        let mut app = app();
        let mut host = NullHost::default();
        assert!(!app.ctrl_held);
        app.on_event(
            Event::KeyDown {
                key: Key::ModifierCtrl,
                mods: Modifiers::default(),
            },
            &mut host,
        );
        assert!(app.ctrl_held);
        app.on_tick(&mut host);
        app.on_event(
            Event::KeyUp {
                key: Key::ModifierCtrl,
                mods: Modifiers::default(),
            },
            &mut host,
        );
        assert!(!app.ctrl_held);
    }

    #[test]
    fn an_open_menu_freezes_the_list_until_it_closes() {
        let snapshot = make_source("fake:steady").unwrap().sample().unwrap();
        let (tx, rx) = mpsc::channel();
        let mut app = App::new(snapshot.clone(), Vec::new(), rx, "fake:steady".into());
        let mut host = NullHost::default();
        let mut changed = snapshot.clone();
        changed.processes[0].cpu_pct = Metric::Value(99.0);
        tx.send(changed).unwrap();

        let id = snapshot.processes[0].id;
        app.menu = Some(MenuState {
            id,
            x: 100.0,
            y: 100.0,
        });
        app.on_tick(&mut host);
        assert_ne!(app.snapshot.processes[0].cpu_pct, Metric::Value(99.0));

        app.menu = None;
        app.on_tick(&mut host);
        assert_eq!(app.snapshot.processes[0].cpu_pct, Metric::Value(99.0));
    }

    #[test]
    fn mouse_leave_clears_hover_immediately() {
        let mut app = app();
        let mut host = NullHost::default();
        app.on_event(Event::MouseMove { x: 300.0, y: 300.0 }, &mut host);
        assert!(app.hover_list);
        app.on_event(Event::MouseLeave, &mut host);
        assert!(!app.hover_list);
        assert!(app.hover_row.is_none());
    }

    #[test]
    fn cpu_display_is_smoothed_not_jumpy() {
        let mut app = app();
        app.snapshot.processes[0].cpu_pct = Metric::Value(100.0);
        app.update_smoothing();
        app.snapshot.processes[0].cpu_pct = Metric::Value(0.0);
        app.update_smoothing();
        let id = app.snapshot.processes[0].id;
        let value = app.smooth_for(id, Some(0.0));
        assert!(value > 30.0 && value < 70.0, "smoothed value {value}");
    }

    #[test]
    fn clicks_outside_the_table_clear_the_highlight() {
        let mut app = app();
        let mut host = NullHost::default();
        app.selection = Some(app.snapshot.processes[0].id);
        app.on_event(
            Event::MouseDown {
                x: 10.0,
                y: 10.0,
                button: crate::ui::event::MouseButton::Left,
            },
            &mut host,
        );
        assert!(app.selection.is_none());
        app.selection = Some(app.snapshot.processes[0].id);
        app.on_event(
            Event::MouseDown {
                x: 300.0,
                y: app.height - 10.0,
                button: crate::ui::event::MouseButton::Left,
            },
            &mut host,
        );
        assert!(app.selection.is_none());
    }

    #[test]
    fn footer_and_settings_have_stable_hit_regions() {
        let app = app();
        assert_eq!(app.footer_rects().len(), FOOTER_LABELS.len());
        assert_eq!(app.settings_rects().len(), app.settings_labels().len());
        for (r, _) in app.footer_rects() {
            assert!(r.right() <= app.width + 0.5);
        }
    }

    #[test]
    fn wheel_scroll_moves_a_large_list() {
        let snapshot = make_source("fake:big").unwrap().sample().unwrap();
        let (tx, rx) = mpsc::channel();
        let mut app = App::new(snapshot, Vec::new(), rx, "fake:big".into());
        app.view_mode = ViewMode::Flat;
        let mut host = NullHost::default();
        app.on_event(
            Event::Scroll {
                dx: 0.0,
                dy: 60.0,
                precise: false,
            },
            &mut host,
        );
        assert!(app.scroll.target > 0.0);
        app.on_tick(&mut host);
        assert!(app.scroll.offset > 0.0);
        drop(tx);
    }

    #[test]
    fn context_menu_actions_are_bounded_and_copy_the_pid() {
        let mut app = app();
        let mut host = NullHost::default();
        let id = app.snapshot.processes[0].id;
        app.menu = Some(MenuState {
            id,
            x: 5000.0,
            y: 5000.0,
        });
        let rects = app.menu_rects();
        assert_eq!(rects.len(), MENU_ITEMS.len());
        for (r, _) in &rects {
            assert!(r.right() <= app.width + 0.5);
            assert!(r.bottom() <= app.height + 0.5);
        }
        app.run_menu_action(5, &mut host);
        assert!(app.menu.is_none());
        assert_eq!(host.clipboard.as_deref(), Some(id.pid.to_string().as_str()));
    }

    #[test]
    fn theme_cycles_through_three_choices() {
        let mut app = app();
        assert_eq!(app.theme.bg, Theme::dark().bg);
        app.cycle_theme();
        assert_eq!(app.theme.bg, Theme::light().bg);
        app.cycle_theme();
        assert_eq!(app.theme.bg, Theme::medium().bg);
        app.cycle_theme();
        assert_eq!(app.theme.bg, Theme::dark().bg);
    }

    #[test]
    fn tab_indices_round_trip() {
        for index in 0..6 {
            assert_eq!(Tab::from_index(index).index(), index);
        }
    }
}
