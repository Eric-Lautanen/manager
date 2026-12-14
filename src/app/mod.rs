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
use crate::ui::panel::{self, Painter};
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
// One normal row of rhythm below the header text (baseline HEADER_Y):
// HEADER_Y + 10 puts the first row's text 29 px below the header's, matching
// the 28 px between process rows. The old +26 left a whole empty line.
const ROW_Y: f32 = HEADER_Y + 10.0;
const COLUMN_WIDTHS: [f32; 8] = [54.0, 210.0, 28.0, 60.0, 96.0, 48.0, 54.0, 50.0];
const FOOTER_H: f32 = 26.0;
const MIN_WIDTH: f32 = 480.0;
/// Shared geometry for Connections / Users / Startup / Services list tabs.
const LIST_TOP: f32 = TITLE_H + 12.0;
const LIST_HEADER_Y: f32 = LIST_TOP + 34.0;
const LIST_ROW_Y: f32 = LIST_HEADER_Y + 12.0;
const LIST_ROW_H: f32 = 22.0;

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
    Alerts,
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
            Self::Alerts => "Alerts",
        }
    }

    fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Performance,
            2 => Self::Connections,
            3 => Self::Users,
            4 => Self::Startup,
            5 => Self::Services,
            6 => Self::Alerts,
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
            Self::Alerts => 6,
        }
    }
}

fn tab_names() -> Vec<(String, bool)> {
    // Short labels keep all seven tabs visible on a tall, narrow window.
    ["Proc", "Perf", "Conn", "Users", "Startup", "Svcs", "Alerts"]
        .iter()
        .map(|name| ((*name).to_owned(), false))
        .collect()
}

fn tab_full_name(index: usize) -> &'static str {
    Tab::from_index(index).name()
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
    /// The displayed total omits unavailable members; label it as a lower bound.
    partial: bool,
    /// Unscaled px to shift the NAME column for a tree/expanded-group child.
    indent: f32,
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

/// A short-lived alert card in the lower-right of the window. `ticks` counts
/// heartbeats so it survives a paused sampler and needs no wall-clock calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AlertRowAction {
    Toggle,
    Delete,
}

#[derive(Clone, Debug)]
struct AlertToast {
    message: String,
    ticks: u32,
    pid: Option<u32>,
    start: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AlertScope {
    ThisProcess,
    AllNamed,
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AlertField {
    Name,
    Scope,
    Metric,
    Op,
    Threshold,
    Sustain,
    Cooldown,
}

struct AlertMetricOption {
    label: &'static str,
    subject: &'static str,
    default: &'static str,
    unit: &'static str,
}

/// Everything the samplers can actually produce today. Per-process network and
/// GPU are deliberately absent — the rule parser rejects them too.
const PROCESS_ALERT_METRICS: [AlertMetricOption; 9] = [
    AlertMetricOption {
        label: "CPU %",
        subject: "cpu",
        default: "80",
        unit: "%",
    },
    AlertMetricOption {
        label: "Memory",
        subject: "mem",
        default: "500m",
        unit: "B",
    },
    AlertMetricOption {
        label: "Virtual memory",
        subject: "mem.virtual",
        default: "2g",
        unit: "B",
    },
    AlertMetricOption {
        label: "CPU time",
        subject: "cpu.time",
        default: "60",
        unit: "s",
    },
    AlertMetricOption {
        label: "Disk read",
        subject: "disk.read",
        default: "10m",
        unit: "B/s",
    },
    AlertMetricOption {
        label: "Disk write",
        subject: "disk.write",
        default: "10m",
        unit: "B/s",
    },
    AlertMetricOption {
        label: "Threads",
        subject: "threads",
        default: "1000",
        unit: "",
    },
    AlertMetricOption {
        label: "Handles",
        subject: "handles",
        default: "10000",
        unit: "",
    },
    AlertMetricOption {
        label: "Age",
        subject: "age",
        default: "3600",
        unit: "s",
    },
];

const SYSTEM_ALERT_METRICS: [AlertMetricOption; 8] = [
    AlertMetricOption {
        label: "CPU total %",
        subject: "cpu.total",
        default: "90",
        unit: "%",
    },
    AlertMetricOption {
        label: "Memory used",
        subject: "mem.used",
        default: "12g",
        unit: "B",
    },
    AlertMetricOption {
        label: "Memory free",
        subject: "mem.available",
        default: "1g",
        unit: "B",
    },
    AlertMetricOption {
        label: "Swap used",
        subject: "swap.used",
        default: "1g",
        unit: "B",
    },
    AlertMetricOption {
        label: "Disk read",
        subject: "disk.read",
        default: "10m",
        unit: "B/s",
    },
    AlertMetricOption {
        label: "Disk write",
        subject: "disk.write",
        default: "10m",
        unit: "B/s",
    },
    AlertMetricOption {
        label: "Net receive",
        subject: "net.rx",
        default: "10m",
        unit: "B/s",
    },
    AlertMetricOption {
        label: "Net send",
        subject: "net.tx",
        default: "10m",
        unit: "B/s",
    },
];

const ALERT_DURATIONS: [&str; 7] = ["off", "10s", "30s", "1m", "2m", "5m", "15m"];

/// One shared layout for the alert editor. Painting and hit-testing both read
/// it, so section captions can never drift from the rows they label.
#[derive(Clone, Debug)]
struct AlertEditLayout {
    panel: Rect,
    name: Rect,
    scopes: Vec<Rect>,
    metrics: Vec<Rect>,
    ops: Vec<Rect>,
    threshold: Rect,
    durations: Vec<Rect>,
    caption_target: f32,
    caption_metrics: f32,
    caption_condition: f32,
    caption_timing: f32,
    preview_y: f32,
    error_y: f32,
    hint_y: f32,
    show_hint: bool,
    buttons: Vec<(Rect, usize)>,
}

#[derive(Clone, Debug)]
struct AlertEditor {
    name: String,
    scope: AlertScope,
    pid: u32,
    start: i64,
    process_name: String,
    metric: usize,
    op: crate::alert::Op,
    threshold: String,
    sustain: usize,
    cooldown: usize,
    focus: AlertField,
    error: Option<String>,
}

impl AlertEditor {
    fn metrics(&self) -> &'static [AlertMetricOption] {
        if self.scope == AlertScope::System {
            &SYSTEM_ALERT_METRICS
        } else {
            &PROCESS_ALERT_METRICS
        }
    }

    fn subject(&self) -> String {
        let metric = self.metrics()[self.metric].subject;
        match self.scope {
            AlertScope::System => metric.to_owned(),
            AlertScope::ThisProcess => format!("pid:{}@{} {metric}", self.pid, self.start),
            AlertScope::AllNamed => format!("proc:{} {metric}", self.process_name),
        }
    }

    fn duration(&self) -> &'static str {
        ALERT_DURATIONS[self.sustain]
    }

    fn cooldown(&self) -> &'static str {
        ALERT_DURATIONS[self.cooldown]
    }

    fn rule(&self) -> String {
        let mut line = format!(
            "{}: {} {} {}",
            crate::model::sanitize(&self.name, 64),
            self.subject(),
            self.op,
            self.threshold.trim()
        );
        if self.sustain > 0 {
            line.push_str(&format!(" for {}", self.duration()));
        }
        if self.cooldown > 0 {
            line.push_str(&format!(" every {}", self.cooldown()));
        }
        line
    }

    fn set_metric(&mut self, index: usize) {
        let metrics = self.metrics();
        self.metric = index.min(metrics.len() - 1);
        self.threshold = metrics[self.metric].default.to_owned();
    }
}

const MENU_ITEM_H: f32 = 28.0;
const FOOTER_LABELS: [&str; 4] = ["Help", "About", "Theme", "Settings"];

/// `caption -> (key, description)`. Two columns: the first two sections on
/// the left, ACTIONS on the right.
const HELP_SECTIONS: [(&str, &[(&str, &str)]); 3] = [
    (
        "NAVIGATION",
        &[
            ("/", "Filter processes"),
            ("↑ / ↓", "Move selection"),
            ("Enter", "Process details"),
            ("Space", "Pause / resume"),
            ("] / [", "Sort columns"),
            ("r", "Reverse sort"),
            ("Ctrl+1..7", "Switch tab"),
            ("F5", "Refresh now"),
        ],
    ),
    (
        "DISPLAY",
        &[
            ("Ctrl+T", "Cycle theme"),
            ("F1", "Help"),
            ("F2", "About"),
            ("Esc", "Close popup"),
        ],
    ),
    (
        "ACTIONS",
        &[
            ("Delete", "End task"),
            ("Shift+Delete", "Force kill"),
            ("s", "Suspend / resume"),
            ("p", "Lower / restore priority"),
            ("w", "Why is this running?"),
            ("Ctrl+G", "Go to PID or port"),
            ("Ctrl+K", "Command palette"),
            ("Ctrl+Q", "Quit"),
        ],
    ),
];
const MENU_ITEMS: [&str; 7] = [
    "End task",
    "Force kill",
    "Suspend / resume",
    "Lower / restore priority",
    "Why is this running?",
    "Copy PID",
    "Alert on this process...",
];

struct MenuState {
    id: ProcessId,
    x: f32,
    y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Overlay {
    Menu,
    Settings,
    Goto,
    AlertRule,
    Palette,
    About,
    Confirm,
    Why,
    Slow,
    Help,
    Detail,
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
    AlertSelected,
    AlertsTab,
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
    ("alerts tab", PaletteAction::AlertsTab),
    ("alert on selected process", PaletteAction::AlertSelected),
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

/// Bump when default window sizing changes: saved geometry from an older
/// version is ignored so the new screen-derived default actually takes effect.
const GEOMETRY_VERSION: u32 = 3;

#[derive(Clone, Debug, Default)]
struct Session {
    geometry: Option<WindowGeometry>,
    tab: usize,
    sort: usize,
}

fn session_path() -> PathBuf {
    io::config_dir(None).join("session.txt")
}

fn parse_session(text: &str) -> Session {
    let mut s = Session::default();
    let mut version = 0;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("geometry_version=") {
            version = v.parse().unwrap_or(0);
        }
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
        if let Some(v) = line.strip_prefix("y=") {
            if let Ok(n) = v.parse() {
                if let Some(g) = s.geometry.as_mut() {
                    g.y = n;
                }
            }
        }
        if let Some(v) = line.strip_prefix("width=") {
            if let Ok(n) = v.parse() {
                if let Some(g) = s.geometry.as_mut() {
                    g.width = n;
                }
            }
        }
        if let Some(v) = line.strip_prefix("height=") {
            if let Ok(n) = v.parse() {
                if let Some(g) = s.geometry.as_mut() {
                    g.height = n;
                }
            }
        }
        if let Some(v) = line.strip_prefix("maximized=") {
            if let Some(g) = s.geometry.as_mut() {
                g.maximized = v.eq_ignore_ascii_case("true") || v == "1";
            }
        }
        if let Some(v) = line.strip_prefix("tab=") {
            s.tab = v.parse().unwrap_or(0);
        }
        if let Some(v) = line.strip_prefix("sort=") {
            s.sort = v.parse().unwrap_or(0);
        }
    }
    // Tab/sort survive an upgrade; geometry from an older sizing scheme does not.
    if version != GEOMETRY_VERSION {
        s.geometry = None;
    }
    s
}

#[cfg(not(test))]
fn load_session() -> Session {
    match fs::read_to_string(session_path()) {
        Ok(text) => parse_session(&text),
        Err(_) => Session::default(),
    }
}

fn save_session(s: &Session) {
    let path = session_path();
    let dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let mut text = format!(
        "geometry_version={}\ntab={}\nsort={}\n",
        GEOMETRY_VERSION, s.tab, s.sort
    );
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
    hover_close: bool,
    hover_confirm: Option<usize>,
    /// Short-lived message (text, heartbeats left) shown as a toast.
    notice: Option<(String, u32)>,
    /// Row count from the last `rows()` build. `sync_scroll_metrics` runs on
    /// every heartbeat; rebuilding the whole row model 25x/sec just to read a
    /// length was the largest avoidable cost on the UI thread.
    row_count: std::cell::Cell<usize>,
    /// Wall-clock second of the last auto-theme OS check. Polling the registry
    /// on every 40 ms heartbeat was ~50 OS calls/sec for a value that changes
    /// only when the user flips the OS theme (also delivered as an event).
    last_theme_check: i64,
    /// Cap on cached program icons; a long-running monitor sees process churn.
    icon_cache_max: usize,
    /// Headless renders must not consult OS emoji fonts (golden determinism).
    headless: bool,
    /// Headless README renders opt in to the live emoji shield.
    native_shield: bool,
    /// Real Windows program icons, keyed by image path. `None` means "looked
    /// up, no icon" so a missing icon is not re-queried every frame.
    icon_cache:
        std::cell::RefCell<std::collections::HashMap<String, Option<crate::platform::IconBitmap>>>,
    mouse_x: f32,
    mouse_y: f32,
    /// Hover tooltip target, delay in heartbeats, and the visible text.
    tip_target: Option<String>,
    tip_delay: u32,
    tip_text: Option<String>,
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
    alerts_fired: Vec<crate::alert::Fired>,
    toasts: Vec<AlertToast>,
    /// Text of the per-process alert rule being edited, plus an inline error.
    alert_edit: Option<AlertEditor>,
    /// Selected / hovered row in the Alerts tab, keyed by rule index.
    alert_selection: Option<usize>,
    alert_hover_row: Option<usize>,
    /// Optional override so tests (and future ` --config-dir` GUI launches)
    /// can keep alert files hermetic.
    alert_dir: Option<std::path::PathBuf>,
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
        // Unit tests share one private config dir; a saved session from another
        // test must not change which tab a freshly constructed App starts on.
        #[cfg(test)]
        let session = Session::default();
        #[cfg(not(test))]
        let session = load_session();
        let tab = Tab::from_index(session.tab);
        let sort = match session.sort {
            1 => SortKey::Memory,
            2 => SortKey::Name,
            3 => SortKey::Pid,
            _ => SortKey::Cpu,
        };
        // Read before `snapshot` is moved into the struct.
        let initial_row_count = snapshot.processes.len();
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
            scroll: crate::ui::scroll::ScrollState {
                reduce_motion: platform::prefers_reduced_motion(),
                ..crate::ui::scroll::ScrollState::default()
            },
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
            hover_close: false,
            hover_confirm: None,
            notice: None,
            row_count: std::cell::Cell::new(initial_row_count),
            last_theme_check: 0,
            icon_cache_max: 256,
            headless: false,
            native_shield: false,
            icon_cache: std::cell::RefCell::new(std::collections::HashMap::new()),
            mouse_x: 0.0,
            mouse_y: 0.0,
            tip_target: None,
            tip_delay: 0,
            tip_text: None,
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
            toasts: Vec::new(),
            alert_edit: None,
            alert_selection: None,
            alert_hover_row: None,
            alert_dir: None,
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
        // Compare against OUR OWN process's account, not an env var: Windows
        // resolves token SIDs to account names, which need not match `%USERNAME%`.
        let me = self
            .snapshot
            .processes
            .iter()
            .find(|p| p.id.pid == std::process::id())
            .and_then(|p| match &p.user {
                Metric::Value(user) => Some(user.clone()),
                Metric::Unavailable(_) => None,
            })
            .unwrap_or_else(crate::settings::current_user);
        let filtered: Vec<_> = query::filter(&self.snapshot, &self.search)
            .into_iter()
            .filter(|p| {
                if self.hide_system && query::is_system_process(p) {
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
                        partial: p.mem.reason().is_some(),
                        indent: 0.0,
                    });
                }
            }
            ViewMode::Tree => {
                for root in query::tree(&self.snapshot) {
                    self.walk_tree(&root, &ids, &mut rows);
                }
            }
            ViewMode::Apps => {
                // Group totals and expanded children must respect the active
                // filter too — otherwise "only my processes"/"hide system"
                // silently re-add excluded processes inside an open group.
                let mut groups: Vec<_> = query::app_groups(&self.snapshot)
                    .into_iter()
                    .filter_map(|mut group| {
                        group.members.retain(|p| ids.contains(&p.id));
                        if group.members.is_empty() {
                            return None;
                        }
                        group.memory = group.members.iter().filter_map(|p| p.mem.value()).sum();
                        group.partial = group.members.iter().any(|p| p.mem.reason().is_some());
                        Some(group)
                    })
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
                            partial: p.mem.reason().is_some(),
                            indent: 0.0,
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
                        partial: group.partial,
                        indent: 0.0,
                    });
                    if open {
                        for member in group.members {
                            rows.push(RowView {
                                process: member,
                                label: member.display_name(),
                                memory: member.mem,
                                cpu: Metric::Value(
                                    self.smooth_for(member.id, member.cpu_pct.value()),
                                ),
                                group: Some(key.clone()),
                                is_group: false,
                                partial: member.mem.reason().is_some(),
                                indent: 20.0,
                            });
                        }
                    }
                }
            }
        }
        self.row_count.set(rows.len());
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
            rows.push(RowView {
                process: node.process,
                label: node.process.display_name(),
                memory: node.process.mem,
                cpu: Metric::Value(self.smooth_for(node.process.id, node.process.cpu_pct.value())),
                group: None,
                is_group: false,
                partial: node.process.mem.reason().is_some(),
                indent: node.depth as f32 * 16.0,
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
        drop(rows);
        self.selection = Some(next_id);
        self.sync_scroll_metrics();
        let view_h = self.scroll.viewport_height;
        let row_y = next as f32 * ROW_H * self.scale;
        if row_y < self.scroll.offset {
            self.scroll.scroll_by(row_y - self.scroll.offset);
        } else if row_y + ROW_H * self.scale > self.scroll.offset + view_h {
            self.scroll
                .scroll_by(row_y + ROW_H * self.scale - self.scroll.offset - view_h);
        }
    }

    fn scroll_to_selection(&mut self) {
        self.sync_scroll_metrics();
        let rows = self.rows();
        let index = self
            .selection
            .and_then(|id| rows.iter().position(|r| r.process.id == id));
        drop(rows);
        let Some(index) = index else { return };
        let row_h = ROW_H * self.scale;
        let row_y = index as f32 * row_h;
        let bottom = self.scroll.offset + self.scroll.viewport_height;
        if row_y < self.scroll.offset {
            self.scroll.scroll_by(row_y - self.scroll.offset);
        } else if row_y + row_h > bottom {
            self.scroll.scroll_by(row_y + row_h - bottom);
        }
    }

    fn selected(&self) -> Option<&ProcessRecord> {
        self.selection.and_then(|id| self.snapshot.find(&id))
    }

    /// (y of the first row, row height, number of rows) for the active tab.
    /// One ScrollState serves whichever list is on screen; set_tab resets it.
    fn list_geometry(&self) -> (f32, f32, usize) {
        let s = self.scale;
        match self.tab {
            Tab::Processes => (ROW_Y * s, ROW_H * s, self.row_count.get()),
            Tab::Connections => (
                LIST_ROW_Y * s,
                LIST_ROW_H * s,
                self.snapshot.connections.len(),
            ),
            Tab::Users => (
                LIST_ROW_Y * s,
                LIST_ROW_H * s,
                crate::query::users(&self.snapshot).len(),
            ),
            Tab::Startup => (
                LIST_ROW_Y * s,
                LIST_ROW_H * s,
                self.snapshot.lists.startup.len(),
            ),
            Tab::Services => (
                LIST_ROW_Y * s,
                LIST_ROW_H * s,
                self.snapshot.lists.services.len(),
            ),
            Tab::Alerts => (LIST_ROW_Y * s, LIST_ROW_H * s, self.alert_rules.len()),
            Tab::Performance => (LIST_ROW_Y * s, LIST_ROW_H * s, 0),
        }
    }

    fn sync_scroll_metrics(&mut self) {
        let (top, row_h, len) = self.list_geometry();
        self.scroll.content_height = len as f32 * row_h;
        self.scroll.viewport_height = (self.height - FOOTER_H * self.scale - top).max(80.0);
        self.scroll.reconcile();
    }

    fn scrollbar_thumb(&self, top: f32) -> (f32, f32) {
        let s = self.scale;
        let track_h = (self.height - FOOTER_H * s - top).max(0.0);
        let viewport = self.scroll.viewport_height.max(1.0);
        let content = self.scroll.content_height.max(viewport);
        let thumb_h = (track_h * viewport / content).max(18.0 * s).min(track_h);
        let span = (content - viewport).max(1.0);
        let thumb_y = top + (self.scroll.offset / span) * (track_h - thumb_h).max(0.0);
        (thumb_y, thumb_h)
    }

    fn paint_scrollbar(&self, canvas: &mut Canvas, top: f32) {
        if self.scroll.max() <= 0.0 {
            return;
        }
        let s = self.scale;
        let track_x = self.width - 7.0 * s;
        let track_h = (self.height - FOOTER_H * s - top).max(0.0);
        canvas.fill_rect(Rect::new(track_x, top, 4.0 * s, track_h), self.theme.rule);
        let (thumb_y, thumb_h) = self.scrollbar_thumb(top);
        let accent = self.theme.accent;
        canvas.fill_rect(
            Rect::new(track_x, thumb_y, 4.0 * s, thumb_h),
            Color::rgba(accent.r, accent.g, accent.b, 150),
        );
    }

    /// The window close button hides to the tray on Windows (the tray menu's
    /// "Quit Manager" is the only way out); platforms without a tray quit.
    fn close_window(&self, host: &mut dyn Host) {
        #[cfg(target_os = "windows")]
        {
            host.hide();
        }
        #[cfg(not(target_os = "windows"))]
        {
            host.quit();
        }
    }

    fn on_tick(&mut self, host: &mut dyn Host) {
        let mut changed = false;
        if let Some((text, ticks)) = self.notice.take() {
            let next = ticks.saturating_sub(1);
            if next > 0 {
                self.notice = Some((text, next));
            }
            changed = true;
        }
        if self.tip_delay > 0 {
            self.tip_delay -= 1;
            if self.tip_delay == 0 {
                self.tip_text = self.tip_target.clone();
                changed = true;
            }
        }
        self.mouse_idle_ticks += 1;
        // No MouseMove arrives once the pointer leaves the window; clear the hover freeze
        // after a few heartbeats so live updates resume.
        self.sync_scroll_metrics();
        if self.scroll.step(40.0) {
            // A glide/coast moved the view: a redraw is needed on this tick.
            changed = true;
        }
        if self.mouse_idle_ticks > 8 && self.hover_list {
            self.hover_list = false;
            self.hover_row = None;
            self.alert_hover_row = None;
        }
        if self.start_minimized && !self.minimized_once {
            host.minimize();
            self.minimized_once = true;
        }
        // `refresh` belongs to the sampler worker. Draining it here (as the old
        // code did) meant F5 was always cleared before the worker woke up.
        let mut latest = None;
        while let Ok(snap) = self.receiver.try_recv() {
            latest = Some(snap);
        }
        // Freeze while the pointer is over the list, while Ctrl is held (the familiar
        // Task Manager gesture), or while explicitly paused.
        if let Some(snap) = latest {
            self.pending_snapshot = Some(snap);
        }
        let mut adopted = false;
        if !self.paused && !self.hover_list && !self.ctrl_held && self.menu.is_none() {
            if let Some(snap) = self.pending_snapshot.take() {
                self.snapshot = snap;
                changed = true;
                adopted = true;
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
        // Smoothing is a per-sample EMA (65/35), not a per-frame one. Running
        // it on every 40 ms heartbeat converged ~12x too fast and rebuilt two
        // O(N) collections each time. update_leader() also rebuilds rows().
        if adopted {
            self.update_smoothing();
            self.update_leader();
        }
        if adopted && !self.alert_rules.is_empty() {
            let cancelled =
                crate::alert::expire(&self.snapshot, &self.alert_rules, &mut self.alert_state);
            if !cancelled.is_empty() {
                changed = true;
                for name in &cancelled {
                    self.toasts.push(AlertToast {
                        message: crate::model::sanitize(
                            &format!("alert '{name}' cancelled: process exited"),
                            180,
                        ),
                        ticks: 180,
                        pid: None,
                        start: None,
                    });
                }
                self.toasts.truncate(4);
                let _ = crate::alert::remove_in(self.alert_dir.clone(), &cancelled);
                self.alert_rules
                    .retain(|rule| !cancelled.contains(&rule.name));
                self.alert_state.forget(&cancelled);
            }
            self.alerts_fired =
                crate::alert::evaluate(&self.snapshot, &self.alert_rules, &mut self.alert_state);
            if !self.alerts_fired.is_empty() {
                changed = true;
                let hidden = !host.is_visible();
                let mut native_sent = false;
                for item in &self.alerts_fired {
                    if self.settings.notifications {
                        self.toasts.push(AlertToast {
                            message: crate::model::sanitize(&item.message, 180),
                            ticks: 180,
                            pid: item.pid,
                            start: item.start,
                        });
                        if self.toasts.len() > 4 {
                            self.toasts.remove(0);
                        }
                    }
                    // One custom popup per burst, also when the main window is
                    // hidden (tray-only) so alerts are never invisible.
                    if (self.settings.native_notifications || hidden) && !native_sent {
                        let _ = crate::platform::notify(&item.message);
                        native_sent = true;
                    }
                }
            }
        }
        // Age toasts on heartbeats, not on sampler ticks, so they disappear while paused too.
        let before = self.toasts.len();
        for toast in &mut self.toasts {
            toast.ticks = toast.ticks.saturating_sub(1);
        }
        self.toasts.retain(|toast| toast.ticks > 0);
        changed |= self.toasts.len() != before;
        if self.theme_auto
            && self
                .snapshot
                .taken_at_wall
                .saturating_sub(self.last_theme_check)
                >= 1
        {
            self.last_theme_check = self.snapshot.taken_at_wall;
            let dark = platform::system_prefers_dark();
            if dark != (self.theme.bg == Theme::dark().bg) {
                self.theme = if dark { Theme::dark() } else { Theme::light() };
                changed = true;
            }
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
            PaletteAction::ToggleOnlyMine => {
                self.only_my_processes = !self.only_my_processes;
                self.persist_settings();
            }
            PaletteAction::ToggleHideSystem => {
                self.hide_system = !self.hide_system;
                self.persist_settings();
            }
            PaletteAction::AlertsTab => self.set_tab(Tab::Alerts),
            PaletteAction::Refresh => self
                .refresh
                .store(true, std::sync::atomic::Ordering::Relaxed),
            PaletteAction::AlertSelected => {
                let id = self
                    .selection
                    .or_else(|| self.rows().first().map(|r| r.process.id));
                if let Some(id) = id {
                    self.open_alert_editor(id);
                } else {
                    self.set_notice("select a process first");
                }
            }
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
        let w = 230.0 * self.scale;
        let item_h = MENU_ITEM_H * self.scale;
        let header = panel::HEADER_H * self.scale;
        let h = MENU_ITEMS.len() as f32 * item_h + header;
        let x = menu.x.min(self.width - w - 4.0).max(4.0);
        let y = menu.y.min(self.height - h - 4.0).max(4.0);
        (0..MENU_ITEMS.len())
            .map(|i| (Rect::new(x, y + header + i as f32 * item_h, w, item_h), i))
            .collect()
    }

    fn menu_panel_rect(&self) -> Option<Rect> {
        let rects = self.menu_rects();
        let r = rects.first()?.0;
        Some(Rect::new(
            r.x,
            r.y - panel::HEADER_H * self.scale,
            r.w,
            rects.len() as f32 * MENU_ITEM_H * self.scale + panel::HEADER_H * self.scale,
        ))
    }

    fn toast_rects(&self) -> Vec<Rect> {
        let s = self.scale;
        let w = 360.0 * s;
        let h = 46.0 * s;
        let x = self.width - w - 14.0 * s;
        let base = self.height - FOOTER_H * s - h;
        (0..self.toasts.len())
            .map(|i| Rect::new(x, base - i as f32 * (h + 8.0 * s), w, h))
            .collect()
    }

    fn open_alert_editor(&mut self, id: crate::model::ProcessId) {
        let p = self.snapshot.find(&id);
        let (pid, start, name) = match p {
            Some(p) => (p.id.pid, p.id.start, p.display_name()),
            None => (0, self.snapshot.taken_at_wall, "process".to_owned()),
        };
        let base = crate::model::sanitize(&name, 24)
            .to_ascii_lowercase()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>();
        // Include the PID so two processes with the same name do not silently
        // overwrite each other's rule.
        self.alert_edit = Some(AlertEditor {
            name: format!(
                "{}-{}-cpu",
                if base.is_empty() { "process" } else { &base },
                pid
            ),
            scope: AlertScope::ThisProcess,
            pid,
            start,
            process_name: crate::model::sanitize(&name, 64),
            metric: 0,
            op: crate::alert::Op::Greater,
            threshold: PROCESS_ALERT_METRICS[0].default.to_owned(),
            sustain: 0,
            cooldown: 3, // 1 m
            focus: AlertField::Metric,
            error: if p.is_none() {
                Some("process exited; select a live process".to_owned())
            } else {
                None
            },
        });
    }

    fn alert_edit_rect(&self) -> Rect {
        let s = self.scale;
        let w = (600.0 * s).min(self.width - 24.0 * s).max(260.0 * s);
        let h = (520.0 * s).min((self.height - 40.0 * s).max(120.0 * s));
        Rect::new((self.width - w) / 2.0, (self.height - h) / 2.0, w, h)
    }

    /// Generous, fixed row positions: every section caption gets a clear gap
    /// above its rows, and the preview / hint / buttons never collide.
    fn alert_layout(&self) -> Option<AlertEditLayout> {
        let editor = self.alert_edit.as_ref()?;
        let s = self.scale;
        let panel = self.alert_edit_rect();
        let x = panel.x + 14.0 * s;
        let inner = panel.w - 28.0 * s;
        let row_h = 26.0 * s;
        let gap = 6.0 * s;
        let choice_w = (inner - 2.0 * gap) / 3.0;
        let top = panel.y + panel::HEADER_H * s + 8.0 * s;

        let name = Rect::new(x, top, inner, row_h);
        let scopes_y = top + 66.0 * s;
        let scopes = (0..3)
            .map(|i| Rect::new(x + i as f32 * (choice_w + gap), scopes_y, choice_w, row_h))
            .collect();
        let metrics_y = top + 130.0 * s;
        let metrics = (0..editor.metrics().len())
            .map(|i| {
                Rect::new(
                    x + (i % 3) as f32 * (choice_w + gap),
                    metrics_y + (i / 3) as f32 * (row_h + gap),
                    choice_w,
                    row_h,
                )
            })
            .collect();
        let condition_y = top + 258.0 * s;
        let op_w = 104.0 * s;
        let ops = vec![
            Rect::new(x, condition_y, op_w, row_h),
            Rect::new(x + op_w + gap, condition_y, op_w, row_h),
        ];
        let threshold = Rect::new(
            x + 2.0 * (op_w + gap),
            condition_y,
            inner - 2.0 * (op_w + gap) - 56.0 * s,
            row_h,
        );
        let duration_y = top + 322.0 * s;
        let duration_w = (inner - gap) / 2.0;
        let durations = vec![
            Rect::new(x, duration_y, duration_w, row_h),
            Rect::new(x + duration_w + gap, duration_y, duration_w, row_h),
        ];
        let button_w = 96.0 * s;
        let button_h = 28.0 * s;
        let button_y = panel.bottom() - button_h - 12.0 * s;
        let buttons = vec![
            (
                Rect::new(panel.x + 16.0 * s, button_y, button_w, button_h),
                0,
            ),
            (
                Rect::new(
                    panel.x + 16.0 * s + button_w + 8.0 * s,
                    button_y,
                    button_w,
                    button_h,
                ),
                1,
            ),
        ];
        Some(AlertEditLayout {
            panel,
            name,
            scopes,
            metrics,
            ops,
            threshold,
            durations,
            caption_target: top + 42.0 * s,
            caption_metrics: top + 110.0 * s,
            caption_condition: top + 238.0 * s,
            caption_timing: top + 302.0 * s,
            preview_y: top + 368.0 * s,
            error_y: top + 388.0 * s,
            hint_y: top + 410.0 * s,
            show_hint: panel.h >= 520.0 * s,
            buttons,
        })
    }

    /// Hit rects for every editable field, in the same order the panel paints
    /// them. `usize` is the option index for choice fields, otherwise zero.
    fn alert_edit_fields(&self) -> Vec<(Rect, AlertField, usize)> {
        let Some(layout) = self.alert_layout() else {
            return Vec::new();
        };
        let mut out = vec![(layout.name, AlertField::Name, 0)];
        for (index, rect) in layout.scopes.iter().enumerate() {
            out.push((*rect, AlertField::Scope, index));
        }
        for (index, rect) in layout.metrics.iter().enumerate() {
            out.push((*rect, AlertField::Metric, index));
        }
        for (index, rect) in layout.ops.iter().enumerate() {
            out.push((*rect, AlertField::Op, index));
        }
        out.push((layout.threshold, AlertField::Threshold, 0));
        out.push((layout.durations[0], AlertField::Sustain, 0));
        out.push((layout.durations[1], AlertField::Cooldown, 0));
        out
    }

    fn alert_click_field(&mut self, field: AlertField, index: usize) {
        let Some(editor) = self.alert_edit.as_mut() else {
            return;
        };
        editor.focus = field;
        editor.error = None;
        match field {
            AlertField::Scope => {
                editor.scope = match index {
                    0 => AlertScope::ThisProcess,
                    1 => AlertScope::AllNamed,
                    _ => AlertScope::System,
                };
                let index = editor.metric.min(editor.metrics().len() - 1);
                editor.set_metric(index);
            }
            AlertField::Metric => editor.set_metric(index),
            AlertField::Op => {
                editor.op = if index == 0 {
                    crate::alert::Op::Greater
                } else {
                    crate::alert::Op::Less
                }
            }
            AlertField::Sustain => editor.sustain = (editor.sustain + 1) % ALERT_DURATIONS.len(),
            AlertField::Cooldown => editor.cooldown = (editor.cooldown + 1) % ALERT_DURATIONS.len(),
            AlertField::Name | AlertField::Threshold => {}
        }
    }

    fn alert_edit_buttons(&self) -> Vec<(Rect, usize)> {
        self.alert_layout()
            .map(|layout| layout.buttons)
            .unwrap_or_default()
    }

    fn apply_alert_edit(&mut self) {
        let Some(mut editor) = self.alert_edit.take() else {
            return;
        };
        if editor.threshold.trim().is_empty() {
            editor.error = Some("enter a threshold, e.g. 80 or 500m".to_owned());
            self.alert_edit = Some(editor);
            return;
        }
        if editor.scope == AlertScope::ThisProcess
            && self
                .snapshot
                .find(&crate::model::ProcessId::new(editor.pid, editor.start))
                .is_none()
        {
            editor.error = Some("process exited; rule not saved".to_owned());
            self.alert_edit = Some(editor);
            return;
        }
        let line = editor.rule();
        let parsed = match crate::alert::parse(&line) {
            Ok(rules) if rules.len() == 1 => rules,
            Ok(_) => {
                editor.error = Some("rule did not parse as a single condition".to_owned());
                self.alert_edit = Some(editor);
                return;
            }
            Err(error) => {
                editor.error = Some(error);
                self.alert_edit = Some(editor);
                return;
            }
        };
        if let Err(error) = crate::alert::upsert_in(self.alert_dir.clone(), &parsed[0]) {
            editor.error = Some(error);
            self.alert_edit = Some(editor);
            return;
        }
        let rules = crate::alert::load_in(self.alert_dir.clone()).unwrap_or_default();
        self.alert_state.forget(&[parsed[0].name.clone()]);
        self.alert_rules = rules;
        self.set_notice(&format!("alert '{}' saved", parsed[0].name));
    }

    fn goto_rect(&self) -> Rect {
        let s = self.scale;
        let w = 360.0 * s;
        let h = 96.0 * s;
        Rect::new((self.width - w) / 2.0, 60.0 * s, w, h)
    }

    fn palette_rect(&self) -> Rect {
        let s = self.scale;
        let w = 440.0 * s;
        let shown = self.palette_matches().len().min(9);
        let h = (34.0 + 34.0 + shown as f32 * 24.0 + 28.0) * s;
        Rect::new((self.width - w) / 2.0, (self.height - h) / 2.0, w, h)
    }

    fn about_rect(&self) -> Rect {
        let s = self.scale;
        let w = 480.0 * s;
        let h = 244.0 * s;
        Rect::new((self.width - w) / 2.0, (self.height - h) / 2.0, w, h)
    }

    fn confirm_rect(&self) -> Rect {
        let s = self.scale;
        let w = 480.0 * s;
        let h = 216.0 * s;
        Rect::new((self.width - w) / 2.0, (self.height - h) / 2.0, w, h)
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
            6 => self.open_alert_editor(menu.id),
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
        if self.alert_edit.is_some() {
            const FIELDS: [AlertField; 7] = [
                AlertField::Name,
                AlertField::Scope,
                AlertField::Metric,
                AlertField::Op,
                AlertField::Threshold,
                AlertField::Sustain,
                AlertField::Cooldown,
            ];
            match key {
                Key::Escape => self.close_overlay(),
                Key::Enter => self.apply_alert_edit(),
                Key::Tab => {
                    if let Some(editor) = self.alert_edit.as_mut() {
                        let at = FIELDS
                            .iter()
                            .position(|field| *field == editor.focus)
                            .unwrap_or(0);
                        let next = if mods.shift {
                            (at + FIELDS.len() - 1) % FIELDS.len()
                        } else {
                            (at + 1) % FIELDS.len()
                        };
                        editor.focus = FIELDS[next];
                    }
                }
                Key::Backspace | Key::Delete => {
                    if let Some(editor) = self.alert_edit.as_mut() {
                        match editor.focus {
                            AlertField::Name => {
                                if key == Key::Delete {
                                    editor.name.clear();
                                } else {
                                    editor.name.pop();
                                }
                            }
                            AlertField::Threshold => {
                                if key == Key::Delete {
                                    editor.threshold.clear();
                                } else {
                                    editor.threshold.pop();
                                }
                            }
                            _ => {}
                        }
                        editor.error = None;
                    }
                }
                Key::Left | Key::Right | Key::Up | Key::Down => {
                    let backwards = matches!(key, Key::Left | Key::Up);
                    if let Some(editor) = self.alert_edit.as_mut() {
                        match editor.focus {
                            AlertField::Scope => {
                                let current = match editor.scope {
                                    AlertScope::ThisProcess => 0,
                                    AlertScope::AllNamed => 1,
                                    AlertScope::System => 2,
                                };
                                let next = (current + if backwards { 2 } else { 1 }) % 3;
                                let scope = match next {
                                    0 => AlertScope::ThisProcess,
                                    1 => AlertScope::AllNamed,
                                    _ => AlertScope::System,
                                };
                                editor.scope = scope;
                                let index = editor.metric.min(editor.metrics().len() - 1);
                                editor.set_metric(index);
                            }
                            AlertField::Metric => {
                                let n = editor.metrics().len();
                                editor.set_metric(
                                    (editor.metric + if backwards { n - 1 } else { 1 }) % n,
                                );
                            }
                            AlertField::Op => {
                                editor.op = match editor.op {
                                    crate::alert::Op::Greater => crate::alert::Op::Less,
                                    crate::alert::Op::Less => crate::alert::Op::Greater,
                                };
                            }
                            AlertField::Sustain => {
                                let n = ALERT_DURATIONS.len();
                                editor.sustain =
                                    (editor.sustain + if backwards { n - 1 } else { 1 }) % n;
                            }
                            AlertField::Cooldown => {
                                let n = ALERT_DURATIONS.len();
                                editor.cooldown =
                                    (editor.cooldown + if backwards { n - 1 } else { 1 }) % n;
                            }
                            AlertField::Name | AlertField::Threshold => {}
                        }
                        editor.error = None;
                    }
                }
                Key::Char(c) if c.is_ascii_digit() && c != '0' => {
                    if let Some(editor) = self.alert_edit.as_mut() {
                        if editor.focus == AlertField::Metric {
                            let index = c.to_digit(10).unwrap_or(1) as usize - 1;
                            if index < editor.metrics().len() {
                                editor.set_metric(index);
                            }
                        }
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
        if self.tab == Tab::Alerts && self.active_overlay().is_none() && !mods.ctrl {
            match key {
                Key::Up => {
                    if !self.alert_rules.is_empty() {
                        self.alert_selection = Some(
                            self.alert_selection
                                .map(|i| i.saturating_sub(1))
                                .unwrap_or(0),
                        );
                    }
                }
                Key::Down => {
                    let n = self.alert_rules.len();
                    if n > 0 {
                        self.alert_selection =
                            Some((self.alert_selection.map(|i| i + 1).unwrap_or(0)).min(n - 1));
                    }
                }
                Key::Char(' ') | Key::Enter => {
                    if let Some(index) = self.alert_selection {
                        self.apply_alert_action(index, AlertRowAction::Toggle);
                    }
                }
                Key::Delete => {
                    if let Some(index) = self.alert_selection {
                        self.apply_alert_action(index, AlertRowAction::Delete);
                    }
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
            Key::Char('7') if mods.ctrl => self.set_tab(Tab::Alerts),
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
                self.show_about = false;
                self.show_settings = false;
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
        // The GUI toggles the direct view fields; mirror them into `settings`
        // before saving or a restart (or a later theme save) silently reverts
        // them. This keeps one source of truth on disk.
        self.settings.only_my_processes = self.only_my_processes;
        self.settings.hide_system = self.hide_system;
        self.settings.sort_mode = self.sort_mode;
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
        [
            "Theme",
            "Launch at login",
            "Auto update",
            "Start minimized",
            "Lazy sort",
            "Only my processes",
            "Hide system",
            "In-app alerts",
            "Native toasts (opt-in)",
        ]
        .iter()
        .map(|label| (*label).to_owned())
        .collect()
    }

    /// Full settings panel (including its title strip) plus the seven hit
    /// rectangles below the header. Section captions sit in the gaps.
    fn settings_layout(&self) -> (Rect, Vec<(Rect, usize)>) {
        let s = self.scale;
        let w = 300.0 * s;
        let row_h = 28.0 * s;
        let section_h = 20.0 * s;
        let header = panel::HEADER_H * s;
        let pad = 8.0 * s;
        let h = header + pad + 4.0 * section_h + 9.0 * row_h + pad;
        let x = self.width - w - 12.0 * s;
        let y = (self.height - FOOTER_H * s - h - 8.0 * s).max(TITLE_H * s + 4.0 * s);
        let mut rects = Vec::with_capacity(9);
        let mut cy = y + header + pad + section_h;
        rects.push((Rect::new(x, cy, w, row_h), 0));
        cy += row_h + section_h;
        for i in 1..=3 {
            rects.push((Rect::new(x, cy, w, row_h), i));
            cy += row_h;
        }
        cy += section_h;
        for i in 4..=6 {
            rects.push((Rect::new(x, cy, w, row_h), i));
            cy += row_h;
        }
        cy += section_h;
        for i in 7..=8 {
            rects.push((Rect::new(x, cy, w, row_h), i));
            cy += row_h;
        }
        (Rect::new(x, y, w, h), rects)
    }

    fn settings_rects(&self) -> Vec<(Rect, usize)> {
        self.settings_layout().1
    }

    fn settings_panel_rect(&self) -> Rect {
        self.settings_layout().0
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
            7 => self.settings.notifications = !self.settings.notifications,
            8 => self.settings.native_notifications = !self.settings.native_notifications,
            _ => {}
        }
        self.persist_settings();
    }

    fn run_footer_action(&mut self, index: usize) {
        if index == 2 {
            self.cycle_theme();
            return;
        }
        let was_open = match index {
            0 => self.show_help,
            1 => self.show_about,
            3 => self.show_settings,
            _ => false,
        };
        self.show_help = false;
        self.show_about = false;
        self.show_settings = false;
        self.show_why = false;
        self.show_slow = false;
        self.show_detail = false;
        self.menu = None;
        self.hover_menu = None;
        match index {
            0 => self.show_help = !was_open,
            1 => self.show_about = !was_open,
            3 => self.show_settings = !was_open,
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
        if tab != self.tab {
            self.scroll.offset = 0.0;
            self.scroll.target = 0.0;
            self.scroll.coast = 0.0;
            self.scroll_drag = false;
        }
        self.tab = tab;
        self.session.tab = tab.index();
        save_session(&self.session);
        self.sync_scroll_metrics();
    }

    fn alert_columns(&self) -> [(&'static str, f32); 4] {
        let s = self.scale;
        let factor = ((self.width - 48.0 * s) / (680.0 * s)).clamp(0.5, 1.0);
        [
            ("NAME", 180.0 * s * factor),
            ("CONDITION", 260.0 * s * factor),
            ("STATUS", 90.0 * s * factor),
            ("ACTIONS", 150.0 * s * factor),
        ]
    }

    /// One shared source of truth for the Alerts tab's action buttons: painting
    /// and hit-testing both read these rects (in viewport space).
    fn alert_row_rects(&self) -> Vec<(Rect, usize, AlertRowAction)> {
        let s = self.scale;
        let x = 24.0 * s;
        let columns = self.alert_columns();
        let actions_x = x + columns[..3].iter().map(|(_, w)| w).sum::<f32>();
        let list_top = LIST_ROW_Y * s;
        let row_h = LIST_ROW_H * s;
        let button_w = 62.0 * s;
        let button_h = 18.0 * s;
        let gap = 8.0 * s;
        let mut out = Vec::new();
        for index in 0..self.alert_rules.len() {
            let y = list_top + index as f32 * row_h - self.scroll.offset;
            out.push((
                Rect::new(actions_x, y + 2.0 * s, button_w, button_h),
                index,
                AlertRowAction::Toggle,
            ));
            out.push((
                Rect::new(actions_x + button_w + gap, y + 2.0 * s, button_w, button_h),
                index,
                AlertRowAction::Delete,
            ));
        }
        out
    }

    fn apply_alert_action(&mut self, index: usize, action: AlertRowAction) {
        let Some(rule) = self.alert_rules.get(index).cloned() else {
            return;
        };
        let name = rule.name.clone();
        match action {
            AlertRowAction::Toggle => {
                let mut updated = rule;
                updated.paused = !updated.paused;
                if crate::alert::upsert_in(self.alert_dir.clone(), &updated).is_err() {
                    self.set_notice("could not save the alert");
                    return;
                }
                self.set_notice(&format!(
                    "alert '{}' {}",
                    name,
                    if updated.paused { "paused" } else { "resumed" }
                ));
            }
            AlertRowAction::Delete => {
                if crate::alert::remove_in(self.alert_dir.clone(), std::slice::from_ref(&name))
                    .is_err()
                {
                    self.set_notice("could not delete the alert");
                    return;
                }
                self.set_notice(&format!("alert '{}' deleted", name));
            }
        }
        self.alert_rules = crate::alert::load_in(self.alert_dir.clone()).unwrap_or_default();
        self.alert_state.forget(std::slice::from_ref(&name));
        self.alert_selection = None;
        self.alerts_fired.retain(|item| item.name != name);
    }

    /// Column widths scaled down on narrow windows so the command line keeps
    /// a readable slice instead of being pushed off-screen.
    fn columns(&self) -> [f32; 8] {
        let s = self.scale;
        let available = self.width - 12.0 * s - 120.0 * s;
        let base: f32 = COLUMN_WIDTHS.iter().sum();
        let factor = (available / base).clamp(0.35, 1.0);
        let mut out = [0.0f32; 8];
        for (i, width) in COLUMN_WIDTHS.iter().enumerate() {
            out[i] = width * factor;
        }
        out
    }

    /// A small greyscale state glyph instead of the words "running"/"sleeping".
    fn paint_state_glyph(
        &self,
        canvas: &mut Canvas,
        x: f32,
        y: f32,
        state: crate::model::ProcessState,
    ) {
        use crate::model::ProcessState;
        let s = self.scale;
        let d = 10.0 * s;
        let gx = x + 2.0 * s;
        let gy = y + 9.0 * s;
        let base = self.theme.fg;
        let grey = |alpha: u8| crate::gfx::color::Color::rgba(base.r, base.g, base.b, alpha);
        let disc = |canvas: &mut Canvas, colour: crate::gfx::color::Color, pad: f32| {
            canvas.fill_rounded_rect(
                Rect::new(gx + pad, gy + pad, d - 2.0 * pad, d - 2.0 * pad),
                (d - 2.0 * pad) / 2.0,
                colour,
            );
        };
        let cross = |canvas: &mut Canvas, colour: crate::gfx::color::Color| {
            let thick = 1.5 * s;
            canvas.fill_rect(
                Rect::new(gx + 1.0 * s, gy + d / 2.0 - thick / 2.0, d - 2.0 * s, thick),
                colour,
            );
            canvas.fill_rect(
                Rect::new(gx + d / 2.0 - thick / 2.0, gy + 1.0 * s, thick, d - 2.0 * s),
                colour,
            );
        };
        match state {
            ProcessState::Running => disc(canvas, grey(230), 0.0),
            ProcessState::Sleeping => disc(canvas, grey(120), 0.0),
            ProcessState::DiskWait => disc(canvas, grey(170), 0.0),
            ProcessState::Stopped => {
                disc(canvas, grey(90), 0.0);
                disc(canvas, self.theme.bg, 2.0 * s);
            }
            ProcessState::Zombie => {
                disc(canvas, grey(70), 0.0);
                disc(canvas, self.theme.bg, 2.0 * s);
                cross(canvas, grey(150));
            }
            ProcessState::NotResponding => {
                disc(canvas, grey(230), 0.0);
                cross(canvas, self.theme.bg);
            }
            ProcessState::Unknown => {
                disc(canvas, grey(60), 0.0);
                disc(canvas, self.theme.bg, 2.0 * s);
            }
        }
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
            "ST".to_owned(),
            "CPU%".to_owned(),
            format_bytes(self.snapshot.system.mem_used),
            "THDS".to_owned(),
            "CPU T".to_owned(),
            "AGE".to_owned(),
        ];
        let mut x = 12.0 * self.scale;
        let widths = self.columns();
        for (text, w) in headers.iter().zip(widths) {
            canvas.draw_text(&self.fonts, text, x, y, spec);
            x += w * self.scale;
        }
        let cmd_x = 12.0 * self.scale + widths.iter().sum::<f32>() * self.scale;
        canvas.draw_text(&self.fonts, "COMMAND LINE", cmd_x, y, spec);
        canvas.fill_rect(
            Rect::new(0.0, y + 6.0 * self.scale, self.width, 1.0 * self.scale),
            self.theme.rule,
        );
    }

    fn avatar_tone(&self, index: usize) -> Color {
        match index {
            1 => self.theme.json_string,
            2 => self.theme.json_number,
            3 => self.theme.muted,
            4 => self.theme.json_literal,
            5 => self.theme.error,
            6 => self.theme.json_key,
            _ => self.theme.accent,
        }
    }

    /// (colour emoji, deterministic letter stand-in, tone index). Emoji come
    /// from the OS colour font via the editor's fallback chain; the letter is
    /// used in headless renders and on OSes without colour emoji so goldens and
    /// non-Windows builds stay byte-identical / legible.
    fn process_avatar(p: &ProcessRecord) -> (&'static str, char, usize) {
        let name = p.name.to_ascii_lowercase();
        let path = match &p.path {
            Metric::Value(value) => value.to_ascii_lowercase(),
            Metric::Unavailable(_) => String::new(),
        };
        let initial = p
            .display_name()
            .chars()
            .next()
            .unwrap_or('?')
            .to_ascii_uppercase();
        let category = if name.contains("chrome")
            || name.contains("firefox")
            || name.contains("msedge")
            || name.contains("opera")
            || name.contains("brave")
        {
            ("🌐", 'B', 0)
        } else if name.contains("code")
            || name.contains("vim")
            || name.contains("idea")
            || name.contains("notepad")
        {
            ("📝", 'C', 2)
        } else if name.contains("powershell")
            || name.contains("cmd.exe")
            || name.contains("terminal")
            || name.contains("bash")
            || name.contains("conhost")
        {
            ("⌨️", 'T', 1)
        } else if name.contains("spotify")
            || name.contains("vlc")
            || name.contains("music")
            || name.contains("video")
        {
            ("🎵", 'M', 5)
        } else if name.contains("svchost")
            || name.contains("system")
            || name.contains("service")
            || name.contains("windows")
            || path.contains("\\windows\\system32")
        {
            ("⚙️", 'S', 3)
        } else if name.contains("manager") {
            ("📊", 'M', 4)
        } else {
            ("📦", initial, 0)
        };
        (category.0, category.1, category.2)
    }

    /// Exited ghost rows are informational, not filter results. Showing them
    /// under a short filtered list looked like random junk.
    fn show_exited_rows(&self) -> bool {
        self.search.trim().is_empty() && !self.only_my_processes && !self.hide_system
    }

    fn paint_rows(&self, canvas: &mut Canvas) {
        let rows = self.rows();
        // Painting decides from state, not from an event having fired: no row
        // behind an open menu/dialog is ever highlighted.
        let overlays_open = self.active_overlay().is_some();
        // paint_rows is Processes-only, so its geometry is constant. Calling
        // list_geometry() here rebuilt the whole row model a second time per frame.
        let top = ROW_Y * self.scale;
        let row_h = ROW_H * self.scale;
        let len = rows.len();
        let visible = ((self.height - FOOTER_H * self.scale - top) / row_h).ceil() as usize + 1;
        let first = (self.scroll.offset / row_h) as usize;
        let clip_h = (self.height - FOOTER_H * self.scale - top).max(0.0);
        canvas.set_clip(Some(Rect::new(0.0, top, self.width, clip_h)));
        if rows.is_empty() {
            let message = if self.search.trim().is_empty() {
                "No processes to show."
            } else {
                "No processes match this filter."
            };
            canvas.draw_text(
                &self.fonts,
                message,
                24.0 * self.scale,
                top + 26.0 * self.scale,
                TextSpec {
                    size: 12.0 * self.scale,
                    style: FontStyle::Regular,
                    color: self.theme.muted,
                },
            );
            canvas.set_clip(None);
            self.paint_scrollbar(canvas, top);
            return;
        }
        let spec = TextSpec {
            size: 13.0 * self.scale,
            style: FontStyle::Regular,
            color: self.theme.fg,
        };
        for (i, row) in rows.iter().skip(first).take(visible).enumerate() {
            let p = row.process;
            // Document row minus the scroll offset: row `first` lands at `top`.
            // The old code used the absolute document Y, so scrolling pushed
            // rows off the bottom and blanked the list after a few notches.
            let y = top + (first + i) as f32 * row_h - self.scroll.offset;
            if y + row_h < top || y > self.height - FOOTER_H * self.scale {
                continue;
            }
            if !overlays_open && self.selection == Some(p.id) {
                canvas.fill_rect(
                    Rect::new(0.0, y, self.width, ROW_H * self.scale),
                    self.theme.sel,
                );
            } else if !overlays_open && self.hover_row == Some(p.id) {
                let accent = self.theme.accent;
                canvas.fill_rect(
                    Rect::new(0.0, y, self.width, ROW_H * self.scale),
                    crate::gfx::color::Color::rgba(accent.r, accent.g, accent.b, 42),
                );
            }
            let badge_d = 18.0 * self.scale;
            let widths = self.columns();
            let name_x = 12.0 * self.scale + widths[0] * self.scale;
            let indent = row.indent * self.scale;
            if indent > 0.0 {
                // Quiet tree guide: a vertical spine plus a short elbow into
                // the child's icon, instead of leading spaces in the label.
                let guide_x = name_x + 10.0 * self.scale;
                let guide = self.theme.rule;
                canvas.fill_rect(Rect::new(guide_x, y, self.scale.max(1.0), row_h), guide);
                canvas.fill_rect(
                    Rect::new(
                        guide_x,
                        y + row_h / 2.0,
                        (indent - 8.0 * self.scale).max(2.0 * self.scale),
                        self.scale.max(1.0),
                    ),
                    guide,
                );
            }
            let badge_x = name_x + 2.0 * self.scale + indent;
            let badge_y = y + (row_h - badge_d) / 2.0;
            let icon_path: Option<&str> = match &p.path {
                Metric::Value(path) => Some(path.as_str()),
                Metric::Unavailable(_) => None,
            };
            if !self.headless {
                if let Some(path) = icon_path {
                    let mut cache = self.icon_cache.borrow_mut();
                    if !cache.contains_key(path) {
                        if cache.len() >= self.icon_cache_max {
                            cache.clear();
                        }
                        cache.insert(path.to_owned(), crate::platform::process_icon(path));
                    }
                }
            }
            let cache = self.icon_cache.borrow();
            let icon = if self.headless {
                None
            } else {
                icon_path.and_then(|path| cache.get(path).and_then(|entry| entry.as_ref()))
            };
            if let Some((iw, ih, pixels)) = icon {
                let size = 16.0 * self.scale;
                canvas.blit_rgba(
                    Rect::new(
                        badge_x + (badge_d - size) / 2.0,
                        y + (row_h - size) / 2.0,
                        size,
                        size,
                    ),
                    *iw,
                    *ih,
                    pixels,
                );
            } else {
                let (emoji, initial, tone_index) = Self::process_avatar(p);
                let tone = self.avatar_tone(tone_index);
                canvas.fill_rounded_rect(
                    Rect::new(badge_x, badge_y, badge_d, badge_d),
                    5.0 * self.scale,
                    Color::rgba(tone.r, tone.g, tone.b, 70),
                );
                let glyph = if self.headless || !cfg!(target_os = "windows") {
                    initial.to_string()
                } else {
                    emoji.to_owned()
                };
                let glyph_w = self
                    .fonts
                    .measure(FontStyle::Bold, &glyph, 11.0 * self.scale);
                canvas.draw_text(
                    &self.fonts,
                    &glyph,
                    badge_x + (badge_d - glyph_w) / 2.0,
                    badge_y + 13.0 * self.scale,
                    TextSpec {
                        size: 11.0 * self.scale,
                        style: FontStyle::Bold,
                        color: self.theme.fg,
                    },
                );
            }
            if !self.headless && cfg!(target_os = "windows") && p.is_elevated == Metric::Value(true)
            {
                // Small shield over the bottom-right corner of the program
                // icon — the shield now means "admin" and nothing else.
                canvas.draw_text(
                    &self.fonts,
                    "🛡️",
                    badge_x + badge_d - 7.0 * self.scale,
                    badge_y + badge_d - 1.0 * self.scale,
                    TextSpec {
                        size: 10.0 * self.scale,
                        style: FontStyle::Regular,
                        color: self.theme.fg,
                    },
                );
            }
            let name_chars = ((widths[1] * self.scale - badge_d - 8.0 * self.scale - indent)
                / (7.0 * self.scale))
                .max(8.0) as usize;
            let cols = [
                p.id.pid.to_string(),
                truncate(&row.label, name_chars),
                String::new(), // state is a greyscale glyph, not text
                format_cpu(row.cpu),
                if row.partial {
                    format!(">={}", format_bytes(row.memory))
                } else {
                    format_bytes(row.memory)
                },
                format_short_count(p.threads),
                format_compact_duration(p.cpu_time),
                format_compact_duration(p.age_secs),
            ];
            let mut x = 12.0 * self.scale;
            for (j, text) in cols.iter().enumerate() {
                let w = widths[j] * self.scale;
                if j == 2 {
                    self.paint_state_glyph(canvas, x, y, p.state);
                    x += w;
                    continue;
                }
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
                let text_x = if j == 1 {
                    x + badge_d + 6.0 * self.scale + indent
                } else {
                    x
                };
                canvas.draw_text(&self.fonts, text, text_x, y + 19.0 * self.scale, row_spec);
                x += w;
            }
            let text = match &p.cmdline {
                Metric::Value(line) => crate::model::sanitize(line, 4096),
                Metric::Unavailable(_) => match &p.path {
                    Metric::Value(path) => format!(
                        "{} (command line unavailable)",
                        crate::model::sanitize(path, 4096)
                    ),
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
        if self.show_exited_rows() {
            for (i, exited) in self.snapshot.exited.iter().take(visible).enumerate() {
                let y = top + (first + len + i) as f32 * row_h - self.scroll.offset;
                if y + row_h > self.height {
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
        }
        canvas.set_clip(None);
        self.paint_scrollbar(canvas, top);
    }

    fn painter<'a>(&'a self, canvas: &'a mut Canvas) -> Painter<'a> {
        Painter {
            canvas,
            fonts: &self.fonts,
            theme: &self.theme,
            scale: self.scale,
        }
    }

    fn active_overlay(&self) -> Option<Overlay> {
        if self.menu.is_some() {
            Some(Overlay::Menu)
        } else if self.show_settings {
            Some(Overlay::Settings)
        } else if self.goto.is_some() {
            Some(Overlay::Goto)
        } else if self.alert_edit.is_some() {
            Some(Overlay::AlertRule)
        } else if self.palette_open {
            Some(Overlay::Palette)
        } else if self.show_about {
            Some(Overlay::About)
        } else if self.pending.is_some() {
            Some(Overlay::Confirm)
        } else if self.show_slow {
            Some(Overlay::Slow)
        } else if self.show_why {
            Some(Overlay::Why)
        } else if self.show_help {
            Some(Overlay::Help)
        } else if self.show_detail {
            Some(Overlay::Detail)
        } else {
            None
        }
    }

    fn overlay_rect(&self) -> Option<(Rect, Overlay)> {
        let overlay = self.active_overlay()?;
        let rect = match overlay {
            Overlay::Menu => self.menu_panel_rect()?,
            Overlay::Settings => self.settings_panel_rect(),
            Overlay::Goto => self.goto_rect(),
            Overlay::AlertRule => self.alert_edit_rect(),
            Overlay::Palette => self.palette_rect(),
            Overlay::About => self.about_rect(),
            Overlay::Confirm => self.confirm_rect(),
            Overlay::Why | Overlay::Slow | Overlay::Help | Overlay::Detail => {
                self.text_panel_rect()
            }
        };
        Some((rect, overlay))
    }

    fn text_panel_rect(&self) -> Rect {
        let s = self.scale;
        let w = (640.0 * s).min(self.width - 24.0 * s).max(240.0 * s);
        let h = (390.0 * s).min(self.height - 60.0 * s).max(200.0 * s);
        Rect::new((self.width - w) / 2.0, (self.height - h) / 2.0, w, h)
    }

    fn overlay_close_rect(&self) -> Option<Rect> {
        let (rect, _) = self.overlay_rect()?;
        let size = 22.0 * self.scale;
        Some(Rect::new(
            rect.right() - size - 6.0 * self.scale,
            rect.y + 6.0 * self.scale,
            size,
            size,
        ))
    }

    fn confirm_rects(&self) -> Vec<(Rect, usize)> {
        let Some((r, Overlay::Confirm)) = self.overlay_rect() else {
            return Vec::new();
        };
        let w = 110.0 * self.scale;
        let h = 28.0 * self.scale;
        let y = r.bottom() - h - 12.0 * self.scale;
        vec![
            (Rect::new(r.x + 16.0 * self.scale, y, w, h), 0),
            (
                Rect::new(r.x + 16.0 * self.scale + w + 8.0 * self.scale, y, w, h),
                1,
            ),
        ]
    }

    fn text_panel_content(&self) -> (&'static str, Vec<String>) {
        if self.show_slow {
            (
                "Why is the system slow?",
                crate::explain::why_slow(&self.snapshot)
                    .iter()
                    .map(|line| format!("[{}] {}", line.confidence, truncate(&line.text, 72)))
                    .collect(),
            )
        } else if self.show_why {
            (
                "Why is this running?",
                self.selected()
                    .map(|p| {
                        crate::explain::why_running(&self.snapshot, p.id)
                            .iter()
                            .map(|line| {
                                format!("[{}] {}", line.confidence, truncate(&line.text, 72))
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_else(|| vec!["Select a process first.".to_owned()]),
            )
        } else {
            (
                "Process details",
                self.selected()
                    .map(|p| {
                        let path = p.path.to_string();
                        let cmdline = p.cmdline.to_string();
                        let mut lines = vec![
                            format!("PID {}  {}", p.id.pid, p.display_name()),
                            format!("state: {}", p.state.as_str()),
                            format!("path: {}", truncate(&path, 60)),
                            format!("cmd: {}", truncate(&cmdline, 60)),
                            format!("cpu: {}  total {}", p.cpu_pct, p.cpu_time),
                            format!("mem: {}", format_bytes(p.mem)),
                            format!("age: {}", p.age_secs),
                        ];
                        if let Some(note) = crate::explain::glossary_note(p, &self.glossary) {
                            lines.push(format!("note: {}", truncate(&note, 60)));
                        }
                        lines
                    })
                    .unwrap_or_else(|| vec!["Select a process first.".to_owned()]),
            )
        }
    }

    fn paint_text_panel(&self, canvas: &mut Canvas) {
        if self.show_help {
            self.paint_help_panel(canvas);
            return;
        }
        let s = self.scale;
        let (title, lines) = self.text_panel_content();
        let r = self.text_panel_rect();
        let mut p = self.painter(&mut *canvas);
        let mut y = p.panel(r, title) + 10.0 * s;
        for line in lines.iter().take(16) {
            p.text(line.as_str(), r.x + 16.0 * s, y, 12.0, false, self.theme.fg);
            y += 20.0 * s;
        }
    }

    fn paint_help_panel(&self, canvas: &mut Canvas) {
        let s = self.scale;
        let r = self.text_panel_rect();
        let mut p = self.painter(&mut *canvas);
        let y = p.panel(r, "Keyboard shortcuts") + 6.0 * s;
        let col_w = (r.w - 44.0 * s) / 2.0;
        let left = r.x + 14.0 * s;
        let right = left + col_w + 16.0 * s;
        let draw_column = |p: &mut Painter<'_>, x: f32, y0: f32, sections: &[usize]| -> f32 {
            let mut y = y0;
            for index in sections {
                let (caption, rows) = HELP_SECTIONS[*index];
                y = p.section(x, x + col_w, y, caption);
                for (key, desc) in rows.iter().copied() {
                    let kw = p.measure(key, 10.0, true) + 14.0 * s;
                    p.key_badge(key, x + (104.0 * s - kw).max(0.0), y);
                    p.text(desc, x + 112.0 * s, y + 13.0 * s, 11.0, false, p.theme.fg);
                    y += 22.0 * s;
                }
                y += 8.0 * s;
            }
            y
        };
        draw_column(&mut p, left, y, &[0, 1]);
        draw_column(&mut p, right, y, &[2]);
    }

    fn close_overlay(&mut self) {
        match self.active_overlay() {
            Some(Overlay::Menu) => {
                self.menu = None;
                self.hover_menu = None;
            }
            Some(Overlay::Settings) => self.show_settings = false,
            Some(Overlay::Goto) => self.goto = None,
            Some(Overlay::AlertRule) => self.alert_edit = None,
            Some(Overlay::Palette) => self.palette_open = false,
            Some(Overlay::About) => self.show_about = false,
            Some(Overlay::Confirm) => self.pending = None,
            Some(Overlay::Why) => self.show_why = false,
            Some(Overlay::Slow) => self.show_slow = false,
            Some(Overlay::Help) => self.show_help = false,
            Some(Overlay::Detail) => self.show_detail = false,
            None => {}
        }
        self.hover_close = false;
    }

    fn set_notice(&mut self, text: &str) {
        self.notice = Some((truncate(text, 90), 180));
    }

    /// The shield button. Windows cannot elevate a running process in place,
    /// so a successful `elevate` starts a second, elevated instance and this
    /// one quits; a decline (or an unsupported OS) leaves us running and says
    /// why. Nothing here silently spawns `sudo` or keeps an always-on service.
    fn request_elevation(&mut self, host: &mut dyn Host) {
        if host.is_elevated() {
            self.set_notice("Already running with administrator rights.");
            return;
        }
        match host.elevate() {
            Ok(()) => host.quit(),
            Err(reason) => self.set_notice(&reason),
        }
    }

    fn paint_close_button(&self, canvas: &mut Canvas) {
        let Some(r) = self.overlay_close_rect() else {
            return;
        };
        canvas.fill_rounded_rect(
            r,
            4.0 * self.scale,
            if self.hover_close {
                self.theme.accent
            } else {
                self.theme.rule
            },
        );
        let s = self.scale;
        let cross = 8.0 * s;
        let t = (1.5 * s).max(1.0);
        let (x0, y0) = (
            (r.x + (r.w - cross) / 2.0).round(),
            (r.y + (r.h - cross) / 2.0).round(),
        );
        let color = if self.hover_close {
            self.theme.bg
        } else {
            self.theme.fg
        };
        for (ax, ay, bx, by) in [
            (x0, y0, x0 + cross, y0 + cross),
            (x0, y0 + cross, x0 + cross, y0),
        ] {
            let steps = (cross / t).ceil().max(1.0) as i32;
            for k in 0..=steps {
                let f = k as f32 / steps as f32;
                let px = (ax + (bx - ax) * f).round();
                let py = (ay + (by - ay) * f).round();
                canvas.fill_rect(Rect::new(px, py, t, t), color);
            }
        }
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
            "{stream} · {} processes · CPU {} · {} · {}{sort_order} ({sort_mode}){limited} · {} µs/tick",
            self.snapshot.processes.len(),
            format_cpu(Metric::Value(
                self.smooth_system_cpu
                    .unwrap_or_else(|| self.snapshot.system.cpu_total.value().unwrap_or(0.0)),
            )),
            self.view_mode.name(),
            sort_name,
            self.snapshot.own_tick_us,
        );
        if let Some(alert) = self.alerts_fired.first() {
            let text = format!("! {}", truncate(&alert.message, 90));
            let w = self
                .fonts
                .measure(FontStyle::Bold, &text, 11.0 * self.scale)
                + 18.0 * self.scale;
            let y = self.height - FOOTER_H * self.scale - 24.0 * self.scale;
            canvas.fill_rounded_rect(
                Rect::new(8.0 * self.scale, y, w, 20.0 * self.scale),
                5.0 * self.scale,
                self.theme.bg,
            );
            canvas.draw_text(
                &self.fonts,
                &text,
                17.0 * self.scale,
                y + 14.0 * self.scale,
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
            let active = match index {
                0 => self.show_help,
                1 => self.show_about,
                3 => self.show_settings,
                _ => false,
            };
            let s = self.scale;
            // Match the title-bar tabs exactly: no box at rest, a quiet fill on
            // hover, and the active tab's raised fill + accent underline while
            // its popup is open. No borders, no accent dots.
            if active {
                canvas.fill_rounded_rect(*r, 6.0 * s, self.theme.bg);
                canvas.fill_rect(
                    Rect::new(r.x, r.bottom() - 2.0 * s, r.w, 2.0 * s),
                    self.theme.accent,
                );
            } else if hovered {
                let rule = self.theme.rule;
                canvas.fill_rounded_rect(*r, 6.0 * s, Color::rgba(rule.r, rule.g, rule.b, 90));
            }
            let label_text;
            let label = if *index == 2 {
                label_text = format!("Theme: {:?}", self.settings.theme);
                label_text.as_str()
            } else {
                *label
            };
            let size = 11.0 * s;
            let text_w = self.fonts.measure(FontStyle::Regular, label, size);
            canvas.draw_text(
                &self.fonts,
                label,
                r.x + (r.w - text_w) / 2.0,
                r.y + 16.0 * s,
                TextSpec {
                    size,
                    style: FontStyle::Regular,
                    color: if active || hovered {
                        self.theme.fg
                    } else {
                        self.theme.muted
                    },
                },
            );
        }
    }

    fn tooltip_at(&self, x: f32, y: f32) -> Option<String> {
        let s = self.scale;
        if y <= titlebar::HEIGHT * s {
            let names = tab_names();
            let lay = titlebar::layout(&self.fonts, &names, self.width, s);
            return Some(match titlebar::hit_test(&lay, x, y) {
                TitleHit::Shield => {
                    "🛡️ Request administrator rights · restarts elevated (UAC)".to_owned()
                }
                TitleHit::Minimize => "Minimize window".to_owned(),
                TitleHit::Maximize => "Maximize / restore window".to_owned(),
                TitleHit::Close => "Close manager".to_owned(),
                TitleHit::Search => "Filter processes · press / to focus".to_owned(),
                TitleHit::Tab(i) => format!("{} tab · Ctrl+{}", tab_full_name(i), i + 1),
                _ => return None,
            });
        }
        // Deliberately no footer-button tooltips: those buttons already have
        // visible labels, so a tooltip there is noise.
        if y >= self.height - FOOTER_H * s {
            return None;
        }
        if self.tab == Tab::Processes && y > HEADER_Y * s && y < ROW_Y * s {
            let mut edge = 12.0 * s;
            let widths = self.columns();
            for (i, width) in widths.iter().enumerate() {
                let right = edge + *width * s;
                if x >= edge && x < right {
                    return Some(
                        [
                            "Process ID (pid)",
                            "Process name — click to select, double-click for actions",
                            "Run state",
                            "CPU % — share of total CPU time",
                            "Memory — working set",
                            "Thread count",
                            "Accumulated CPU time",
                            "Time since start",
                        ]
                        .get(i)
                        .map(|text| (*text).to_owned())
                        .unwrap_or_else(|| "Column".to_owned()),
                    );
                }
                edge = right;
            }
            return Some("Command line (falls back to image path when denied)".to_owned());
        }
        None
    }

    fn paint_tooltip(&self, canvas: &mut Canvas) {
        let Some(text) = &self.tip_text else {
            return;
        };
        let s = self.scale;
        let mut p = self.painter(&mut *canvas);
        let w = p.measure(text, 11.0, false) + 24.0 * s;
        let h = 26.0 * s;
        let x = (self.mouse_x + 14.0 * s)
            .min(self.width - w - 8.0 * s)
            .max(8.0 * s);
        let y = (self.mouse_y + 18.0 * s)
            .min(self.height - FOOTER_H * s - h - 6.0 * s)
            .max(TITLE_H * s + 4.0 * s);
        p.canvas
            .fill_rounded_rect(Rect::new(x, y, w, h), 6.0 * s, p.theme.bg);
        // A thin theme-coloured border instead of the old blue top strip:
        // crisper, and it follows light / medium / dark automatically.
        let border = 1.0 * s;
        let edge = p.theme.rule;
        p.canvas.fill_rect(Rect::new(x, y, w, border), edge);
        p.canvas
            .fill_rect(Rect::new(x, y + h - border, w, border), edge);
        p.canvas.fill_rect(Rect::new(x, y, border, h), edge);
        p.canvas
            .fill_rect(Rect::new(x + w - border, y, border, h), edge);
        p.text(text, x + 12.0 * s, y + 18.0 * s, 11.0, false, p.theme.fg);
    }

    fn paint_overlay(&self, canvas: &mut Canvas) {
        self.paint_overlay_body(canvas);
        if self.active_overlay().is_some() {
            self.paint_close_button(canvas);
        }
        self.paint_notice(canvas);
        self.paint_alert_toasts(canvas);
        self.paint_tooltip(canvas);
    }

    fn paint_notice(&self, canvas: &mut Canvas) {
        let Some((message, _)) = &self.notice else {
            return;
        };
        let s = self.scale;
        let mut p = self.painter(&mut *canvas);
        let w = p.measure(message, 11.0, false) + 28.0 * s;
        let h = 30.0 * s;
        let r = Rect::new(
            (self.width - w) / 2.0,
            self.height - FOOTER_H * s - h - 12.0 * s,
            w,
            h,
        );
        p.canvas.fill_rounded_rect(r, 8.0 * s, p.theme.code_bg);
        p.canvas.fill_rect(
            Rect::new(r.x + 8.0 * s, r.y, r.w - 16.0 * s, 2.0 * s),
            p.theme.accent,
        );
        p.text(
            message,
            r.x + 14.0 * s,
            r.y + 20.0 * s,
            11.0,
            false,
            p.theme.fg,
        );
    }

    fn paint_alert_toasts(&self, canvas: &mut Canvas) {
        if self.toasts.is_empty() {
            return;
        }
        let s = self.scale;
        for (toast, rect) in self.toasts.iter().zip(self.toast_rects()) {
            let mut p = self.painter(&mut *canvas);
            p.canvas.fill_rounded_rect(rect, 8.0 * s, p.theme.code_bg);
            p.canvas.fill_rect(
                Rect::new(rect.x, rect.y + 6.0 * s, 3.0 * s, rect.h - 12.0 * s),
                p.theme.accent,
            );
            let room = if toast.pid.is_some() {
                rect.w - 86.0 * s
            } else {
                rect.w - 24.0 * s
            };
            let max_chars = ((room / (5.6 * s)).max(8.0)) as usize;
            p.text(
                &truncate(&toast.message, max_chars),
                rect.x + 12.0 * s,
                rect.y + 18.0 * s,
                10.5,
                false,
                p.theme.fg,
            );
            if let Some(pid) = toast.pid {
                let label = format!("pid {pid}");
                p.text(
                    &label,
                    rect.x + rect.w - 62.0 * s,
                    rect.y + 18.0 * s,
                    9.0,
                    false,
                    p.theme.muted,
                );
            }
        }
    }

    fn paint_overlay_body(&self, canvas: &mut Canvas) {
        if self.menu.is_some() {
            let s = self.scale;
            let rects = self.menu_rects();
            let Some(panel_r) = self.menu_panel_rect() else {
                return;
            };
            let title = self
                .menu
                .as_ref()
                .and_then(|menu| {
                    self.snapshot
                        .processes
                        .iter()
                        .find(|p| p.id == menu.id)
                        .map(|p| p.display_name())
                })
                .unwrap_or_else(|| "Process".to_owned());
            let mut p = self.painter(&mut *canvas);
            p.panel(panel_r, &truncate(&title, 26));
            for ((r, index), label) in rects.iter().zip(MENU_ITEMS.iter()) {
                p.row(*r, self.hover_menu == Some(*index), false);
                p.text(
                    label,
                    r.x + 12.0 * s,
                    r.y + 18.0 * s,
                    12.0,
                    false,
                    self.theme.fg,
                );
                let key = (index + 1).to_string();
                let kw = p.measure(&key, 10.0, true) + 14.0 * s;
                p.key_badge(&key, r.right() - 12.0 * s - kw, r.y + 4.0 * s);
            }
            return;
        }
        if self.show_settings {
            let s = self.scale;
            let (panel_r, rects) = self.settings_layout();
            let labels = self.settings_labels();
            let toggles = [
                false,
                self.settings.launch_at_login,
                self.settings.auto_update,
                self.settings.start_minimized,
                self.sort_mode == crate::settings::SortMode::Lazy,
                self.only_my_processes,
                self.hide_system,
                self.settings.notifications,
                self.settings.native_notifications,
            ];
            let mut p = self.painter(&mut *canvas);
            p.panel(panel_r, "Settings");
            for (caption, first) in [
                ("APPEARANCE", 0),
                ("STARTUP & UPDATES", 1),
                ("BEHAVIOUR", 4),
                ("NOTIFICATIONS", 7),
            ] {
                let r = rects[first].0;
                p.section(
                    r.x + 12.0 * s,
                    panel_r.right() - 12.0 * s,
                    r.y - 5.0 * s,
                    caption,
                );
            }
            for ((r, index), label) in rects.iter().zip(labels.iter()) {
                p.row(*r, self.settings_hover == Some(*index), false);
                p.text(
                    label,
                    r.x + 12.0 * s,
                    r.y + 18.0 * s,
                    11.0,
                    false,
                    self.theme.fg,
                );
                if *index == 0 {
                    let value = format!("{:?}", self.settings.theme);
                    let pw = p.measure(&value, 10.0, true) + 14.0 * s;
                    let tint = Color::rgba(
                        self.theme.accent.r,
                        self.theme.accent.g,
                        self.theme.accent.b,
                        70,
                    );
                    p.pill(
                        &value,
                        r.right() - 12.0 * s - pw,
                        r.y + 5.0 * s,
                        tint,
                        self.theme.fg,
                    );
                } else {
                    p.toggle(r.right() - 44.0 * s, r.y + 5.0 * s, toggles[*index]);
                }
            }
            return;
        }
        if let Some(editor) = self.alert_edit.clone() {
            let s = self.scale;
            let Some(layout) = self.alert_layout() else {
                return;
            };
            let r = layout.panel;
            let x = r.x + 14.0 * s;
            let right = r.right() - 14.0 * s;
            let mut p = self.painter(&mut *canvas);
            p.panel(r, "New alert rule");
            let fields = self.alert_edit_fields();
            let choice = |p: &mut Painter<'_>, rect: Rect, label: &str, on: bool, focus: bool| {
                let tint = Color::rgba(
                    p.theme.accent.r,
                    p.theme.accent.g,
                    p.theme.accent.b,
                    if on { 70 } else { 0 },
                );
                p.canvas
                    .fill_rounded_rect(rect, 5.0 * s, if on { tint } else { p.theme.sel });
                if focus {
                    p.canvas.fill_rect(
                        Rect::new(rect.x, rect.bottom() - 2.0 * s, rect.w, 2.0 * s),
                        p.theme.accent,
                    );
                }
                p.text(
                    label,
                    rect.x + 9.0 * s,
                    rect.y + 18.0 * s,
                    10.0,
                    on,
                    if on { p.theme.fg } else { p.theme.muted },
                );
            };
            let text_field = |p: &mut Painter<'_>, rect: Rect, text: &str, focus: bool| {
                p.canvas.fill_rounded_rect(rect, 5.0 * s, p.theme.bg);
                let shown = if focus {
                    format!("{text}▌")
                } else {
                    text.to_owned()
                };
                p.text(
                    &truncate(&shown, 48),
                    rect.x + 8.0 * s,
                    rect.y + 18.0 * s,
                    11.0,
                    false,
                    p.theme.fg,
                );
            };

            // Name
            text_field(
                &mut p,
                fields[0].0,
                &editor.name,
                editor.focus == AlertField::Name,
            );
            p.section(x, right, layout.caption_target, "TARGET");
            let target_labels = ["This process", "All with this name", "Whole system"];
            for ((rect, field, index), label) in fields[1..4].iter().zip(target_labels) {
                let selected = matches!(
                    index,
                    0 if editor.scope == AlertScope::ThisProcess
                ) || matches!(
                    index,
                    1 if editor.scope == AlertScope::AllNamed
                ) || matches!(
                    index,
                    2 if editor.scope == AlertScope::System
                );
                choice(&mut p, *rect, label, selected, editor.focus == *field);
            }
            p.section(x, right, layout.caption_metrics, "WHAT TO WATCH");
            let metric_count = editor.metrics().len();
            for (rect, _, index) in fields[4..4 + metric_count].iter() {
                let option = &editor.metrics()[*index];
                choice(
                    &mut p,
                    *rect,
                    option.label,
                    *index == editor.metric,
                    editor.focus == AlertField::Metric && *index == editor.metric,
                );
            }
            p.section(x, right, layout.caption_condition, "CONDITION");
            let op_base = 4 + metric_count;
            choice(
                &mut p,
                fields[op_base].0,
                "Above >",
                editor.op == crate::alert::Op::Greater,
                editor.focus == AlertField::Op,
            );
            choice(
                &mut p,
                fields[op_base + 1].0,
                "Below <",
                editor.op == crate::alert::Op::Less,
                editor.focus == AlertField::Op,
            );
            let threshold_rect = fields[op_base + 2].0;
            text_field(
                &mut p,
                threshold_rect,
                &editor.threshold,
                editor.focus == AlertField::Threshold,
            );
            let unit = editor.metrics()[editor.metric].unit;
            if !unit.is_empty() {
                p.text(
                    unit,
                    threshold_rect.right() + 6.0 * s,
                    threshold_rect.y + 18.0 * s,
                    9.5,
                    false,
                    p.theme.muted,
                );
            }
            p.section(x, right, layout.caption_timing, "TIMING");
            let timing = &fields[op_base + 3..];
            choice(
                &mut p,
                timing[0].0,
                &format!("Hold: {}", editor.duration()),
                editor.sustain > 0,
                editor.focus == AlertField::Sustain,
            );
            choice(
                &mut p,
                timing[1].0,
                &format!("Repeat: {}", editor.cooldown()),
                editor.cooldown > 0,
                editor.focus == AlertField::Cooldown,
            );
            let preview = editor.rule();
            p.text(
                &truncate(&preview, 76),
                x,
                layout.preview_y,
                10.0,
                false,
                p.theme.muted,
            );
            if let Some(error) = &editor.error {
                p.text(
                    &truncate(error, 76),
                    x,
                    layout.error_y,
                    10.0,
                    false,
                    p.theme.error,
                );
            }
            // On short windows the hint would collide with the action buttons;
            // the same keys are in F1 help and the README.
            if layout.show_hint {
                p.text(
                    "Tab field  ·  Left/Right choose  ·  type to enter a value  ·  Enter save  ·  Esc cancel",
                    x,
                    layout.hint_y,
                    9.0,
                    false,
                    p.theme.muted,
                );
            }
            for ((rect, _), label) in self
                .alert_edit_buttons()
                .into_iter()
                .zip(["Save alert", "Cancel"])
            {
                p.row(rect, false, false);
                p.text(
                    label,
                    rect.x + 12.0 * s,
                    rect.y + 18.0 * s,
                    10.5,
                    true,
                    p.theme.fg,
                );
            }
            return;
        }
        if let Some(text) = &self.goto {
            let s = self.scale;
            let r = self.goto_rect();
            let mut p = self.painter(&mut *canvas);
            let y = p.panel(r, "Go to") + 8.0 * s;
            p.canvas.fill_rounded_rect(
                Rect::new(r.x + 12.0 * s, y, r.w - 24.0 * s, 28.0 * s),
                5.0 * s,
                p.theme.bg,
            );
            p.text(
                &format!("{text}▌"),
                r.x + 22.0 * s,
                y + 20.0 * s,
                14.0,
                false,
                p.theme.fg,
            );
            p.text(
                "PID or port number",
                r.x + 14.0 * s,
                y + 48.0 * s,
                10.0,
                false,
                p.theme.muted,
            );
            let mut bx = r.right() - 118.0 * s;
            let by = y + 34.0 * s;
            bx += p.key_badge("Enter", bx, by) + 5.0 * s;
            p.key_badge("Esc", bx, by);
            return;
        }
        if self.palette_open {
            let s = self.scale;
            let r = self.palette_rect();
            let matches = self.palette_matches();
            let shown = matches.len().min(9);
            let mut p = self.painter(&mut *canvas);
            let mut y = p.panel(r, "Command palette") + 8.0 * s;
            p.canvas.fill_rounded_rect(
                Rect::new(r.x + 12.0 * s, y, r.w - 24.0 * s, 26.0 * s),
                5.0 * s,
                p.theme.bg,
            );
            p.text(
                &format!("{}▌", self.palette_query),
                r.x + 20.0 * s,
                y + 19.0 * s,
                13.0,
                false,
                p.theme.fg,
            );
            y += 34.0 * s;
            for (row, index) in matches.iter().take(shown).enumerate() {
                let rr = Rect::new(r.x + 8.0 * s, y, r.w - 16.0 * s, 22.0 * s);
                p.row(rr, row == self.palette_index, false);
                p.text(
                    PALETTE[*index].0,
                    r.x + 18.0 * s,
                    y + 16.0 * s,
                    12.0,
                    row == self.palette_index,
                    p.theme.fg,
                );
                y += 24.0 * s;
            }
            let mut bx = r.x + 12.0 * s;
            let by = r.bottom() - 26.0 * s;
            bx += p.key_badge("↑↓", bx, by) + 5.0 * s;
            bx += p.key_badge("Enter", bx, by) + 5.0 * s;
            p.key_badge("Esc", bx, by);
            return;
        }
        if self.show_about {
            let s = self.scale;
            let r = self.about_rect();
            let mut p = self.painter(&mut *canvas);
            let mut y = p.panel(r, "About manager") + 10.0 * s;
            let name_w = p.measure("manager", 26.0, true);
            p.text(
                "manager",
                r.x + 18.0 * s,
                y + 30.0 * s,
                26.0,
                true,
                p.theme.fg,
            );
            let version = format!("v{}", env!("CARGO_PKG_VERSION"));
            let tint = Color::rgba(
                self.theme.accent.r,
                self.theme.accent.g,
                self.theme.accent.b,
                70,
            );
            p.pill(
                &version,
                r.x + 28.0 * s + name_w,
                y + 16.0 * s,
                tint,
                self.theme.fg,
            );
            y += 52.0 * s;
            let info = [
                format!("source         {}", self.source_name),
                format!("sampler read   {} µs", self.snapshot.own_tick_us),
                format!("capabilities   {}", self.capabilities.len()),
                "every number is defined in docs/METRICS.md".to_owned(),
                "no dependencies · no telemetry · MIT".to_owned(),
            ];
            for line in &info {
                p.text(line, r.x + 18.0 * s, y, 12.0, false, self.theme.fg);
                y += 22.0 * s;
            }
            let mut bx = r.x + 18.0 * s;
            let by = r.bottom() - 30.0 * s;
            bx += p.key_badge("F2", bx, by) + 5.0 * s;
            bx += p.key_badge("Esc", bx, by) + 5.0 * s;
            p.text(
                "or × to close",
                bx,
                by + 13.0 * s,
                10.0,
                false,
                self.theme.muted,
            );
            return;
        }
        if let Some(pending) = &self.pending {
            let s = self.scale;
            let r = self.confirm_rect();
            let mut p = self.painter(&mut *canvas);
            let title = if pending.force {
                "Force kill"
            } else {
                "End task"
            };
            let y0 = p.panel(r, title) + 12.0 * s;
            let warning = Color::rgba(
                self.theme.error.r,
                self.theme.error.g,
                self.theme.error.b,
                60,
            );
            p.pill(
                "IRREVERSIBLE",
                r.x + 16.0 * s,
                y0,
                warning,
                self.theme.error,
            );
            // Generous, explicit offsets: an 18 px pid line used to sit only
            // 30 px below the pill and overlapped its 18 px badge.
            p.text(
                &format!("pid {}", pending.id.pid),
                r.x + 16.0 * s,
                y0 + 42.0 * s,
                18.0,
                true,
                self.theme.fg,
            );
            let affected = act::tree_ids(&self.snapshot, pending.id).len();
            p.text(
                &format!(
                    "affects {affected} process{}",
                    if affected == 1 { "" } else { "es" }
                ),
                r.x + 16.0 * s,
                y0 + 66.0 * s,
                12.0,
                false,
                self.theme.fg,
            );
            for (i, diagnosis) in crate::explain::kill_diagnosis(&self.snapshot, pending.id)
                .iter()
                .take(2)
                .enumerate()
            {
                p.text(
                    &truncate(&diagnosis.text, 58),
                    r.x + 16.0 * s,
                    y0 + (86.0 + i as f32 * 16.0) * s,
                    11.0,
                    false,
                    self.theme.muted,
                );
            }
            for ((br, index), label) in self
                .confirm_rects()
                .iter()
                .zip(["Confirm", "Cancel"].iter())
            {
                let hovered = self.hover_confirm == Some(*index);
                p.canvas.fill_rounded_rect(
                    *br,
                    6.0 * s,
                    if *index == 0 {
                        self.theme.accent
                    } else if hovered {
                        self.theme.sel
                    } else {
                        self.theme.rule
                    },
                );
                let lw = p.measure(label, 12.0, true);
                p.text(
                    label,
                    br.x + (br.w - lw) / 2.0,
                    br.y + 19.0 * s,
                    12.0,
                    true,
                    if *index == 0 {
                        self.theme.bg
                    } else {
                        self.theme.fg
                    },
                );
            }
        } else if self.show_slow || self.show_why || self.show_help || self.show_detail {
            self.paint_text_panel(canvas);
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
                if let Some(editor) = self.alert_edit.as_mut() {
                    for c in text.chars() {
                        if c.is_control() || c == '\n' {
                            continue;
                        }
                        match editor.focus {
                            AlertField::Name => {
                                if editor.name.chars().count() < 48
                                    && c != ':'
                                    && c != '|'
                                    && !c.is_control()
                                {
                                    editor.name.push(c);
                                }
                            }
                            AlertField::Threshold if editor.threshold.chars().count() < 24 => {
                                editor.threshold.push(c);
                            }
                            _ => {}
                        }
                    }
                    editor.error = None;
                } else if let Some(goto) = self.goto.as_mut() {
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
                let point = crate::gfx::geom::Point { x, y };
                let (list_top, list_row_h, _) = self.list_geometry();
                let overlay = self.overlay_rect();
                let inside = overlay.is_some_and(|(r, _)| r.contains(point));
                let close_clicked = self.overlay_close_rect().is_some_and(|r| r.contains(point));
                let confirm_clicked = self
                    .confirm_rects()
                    .into_iter()
                    .find(|(r, _)| r.contains(point))
                    .map(|(_, index)| index);
                let toast_clicked = overlay.is_none().then(|| {
                    self.toast_rects()
                        .into_iter()
                        .position(|r| r.contains(point))
                });
                if self.menu.is_some() {
                    // A process context menu is modal. While it is open the
                    // pointer cannot reach rows, the footer, the title bar or
                    // another popup behind it; only menu items and the close
                    // button act, and any click outside dismisses it.
                    if close_clicked {
                        self.close_overlay();
                    } else if button == MouseButton::Left {
                        if let Some((_, index)) = self
                            .menu_rects()
                            .into_iter()
                            .find(|(r, _)| r.contains(point))
                        {
                            self.run_menu_action(index, host);
                        } else if !self.menu_panel_rect().is_some_and(|r| r.contains(point)) {
                            self.menu = None;
                            self.hover_menu = None;
                        }
                    } else if !self.menu_panel_rect().is_some_and(|r| r.contains(point)) {
                        self.menu = None;
                        self.hover_menu = None;
                    }
                } else if let Some(Some(index)) = toast_clicked {
                    let toast = self.toasts.remove(index);
                    // Clicking a toast reveals the process that caused it, using
                    // pid + start time so a reused PID cannot select the wrong one.
                    if let (Some(pid), Some(start)) = (toast.pid, toast.start) {
                        let id = crate::model::ProcessId::new(pid, start);
                        if self.snapshot.find(&id).is_some() {
                            self.selection = Some(id);
                            self.scroll_to_selection();
                        }
                    }
                } else if close_clicked {
                    self.close_overlay();
                } else if let Some(index) = confirm_clicked {
                    self.apply_confirmation(index == 0);
                } else if let Some((_, field, index)) = self
                    .alert_edit_fields()
                    .into_iter()
                    .find(|(r, _, _)| r.contains(point))
                {
                    self.alert_click_field(field, index);
                } else if let Some((_, index)) = self
                    .alert_edit_buttons()
                    .into_iter()
                    .find(|(r, _)| r.contains(point))
                {
                    if index == 0 {
                        self.apply_alert_edit();
                    } else {
                        self.close_overlay();
                    }
                } else if overlay.is_some() && !inside {
                    // Clicking outside an open popup dismisses it instead of
                    // reaching rows, the title bar or the footer underneath.
                    self.close_overlay();
                } else if self.show_settings {
                    self.selection = None;
                    self.hover_menu = None;
                    if let Some((_, index)) = self
                        .settings_rects()
                        .into_iter()
                        .find(|(r, _)| r.contains(crate::gfx::geom::Point { x, y }))
                    {
                        self.run_settings_action(index);
                    } else if !self.settings_panel_rect().contains(point) {
                        self.show_settings = false;
                    }
                } else if overlay.is_some() && inside {
                    // A popup with no mouse controls absorbs clicks on its body.
                } else if y <= titlebar::HEIGHT * self.scale {
                    // Any click on the title bar drops the row highlight and the menu.
                    self.selection = None;
                    self.menu = None;
                    let names = tab_names();
                    let lay = titlebar::layout(&self.fonts, &names, self.width, self.scale);
                    let hit = titlebar::hit_test(&lay, x, y);
                    let _ = (x, y, hit);
                    match hit {
                        TitleHit::Tab(i) => self.set_tab(Tab::from_index(i)),
                        TitleHit::Search => self.search_focus = true,
                        TitleHit::Drag => {}
                        TitleHit::Minimize => host.minimize(),
                        TitleHit::Maximize => host.toggle_maximize(),
                        TitleHit::Close => self.close_window(host),
                        TitleHit::Shield => self.request_elevation(host),
                        _ => {}
                    }
                } else if y >= self.height - FOOTER_H * self.scale {
                    let _ = (x, y);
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
                } else if self.tab != Tab::Performance
                    && x >= self.width - 14.0 * self.scale
                    && y >= list_top
                    && y <= self.height - FOOTER_H * self.scale
                {
                    self.selection = None;
                    self.menu = None;
                    let (thumb_y, thumb_h) = self.scrollbar_thumb(list_top);
                    if y >= thumb_y && y <= thumb_y + thumb_h {
                        self.scroll_drag = true;
                    } else {
                        let page = self.scroll.viewport_height * 0.8;
                        self.scroll
                            .scroll_smooth(if y < thumb_y { -page } else { page });
                    }
                } else if self.tab == Tab::Alerts {
                    self.alert_selection = None;
                    if button == MouseButton::Left {
                        if let Some((_, index, action)) = self
                            .alert_row_rects()
                            .into_iter()
                            .find(|(r, _, _)| r.contains(point))
                        {
                            self.apply_alert_action(index, action);
                        } else {
                            let (list_top, alert_row_h, _) = self.list_geometry();
                            let row = ((y - list_top + self.scroll.offset) / alert_row_h) as usize;
                            if row < self.alert_rules.len() {
                                self.alert_selection = Some(row);
                            }
                        }
                    }
                } else if self.tab != Tab::Processes {
                    // Clicking any other tab's content is outside the process table.
                    self.selection = None;
                    self.menu = None;
                    self.hover_menu = None;
                } else if y < list_top {
                    // A header click also clears any selection made by a previous row click.
                    self.selection = None;
                    self.menu = None;
                    // Click-to-sort: the header columns are hit regions, like Task Manager.
                    let widths = self.columns();
                    let mut edge = 12.0 * self.scale;
                    for (column, width) in widths.iter().enumerate() {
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
                } else if button == MouseButton::Left {
                    let row = ((y - list_top + self.scroll.offset) / list_row_h) as usize;
                    let clicked = self
                        .rows()
                        .get(row)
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
                            self.hover_row = None;
                            self.hover_list = false;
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
                self.mouse_x = x;
                self.mouse_y = y;
                if self.active_overlay().is_some() {
                    // Any open popup (menu, alert editor, settings, palette,
                    // confirm...) is modal: rows, title bar and footer behind
                    // it must not highlight or react to the pointer.
                    let point = crate::gfx::geom::Point { x, y };
                    self.hover_menu = self
                        .menu_rects()
                        .iter()
                        .position(|(r, _)| r.contains(point));
                    self.settings_hover = if self.show_settings {
                        self.settings_rects()
                            .iter()
                            .position(|(r, _)| r.contains(point))
                    } else {
                        None
                    };
                    self.hover_close = self.overlay_close_rect().is_some_and(|r| r.contains(point));
                    self.hover_confirm = self
                        .confirm_rects()
                        .iter()
                        .position(|(r, _)| r.contains(point));
                    self.tip_target = None;
                    self.tip_text = None;
                    self.footer_hover = None;
                    self.hover_title = None;
                    self.hover_list = false;
                    self.hover_row = None;
                    self.alert_hover_row = None;
                    self.scroll_drag = false;
                } else {
                    self.tip_target = self.tooltip_at(x, y);
                    self.tip_delay = 10;
                    self.tip_text = None;
                    self.settings_hover = if self.show_settings {
                        self.settings_rects()
                            .iter()
                            .position(|(r, _)| r.contains(crate::gfx::geom::Point { x, y }))
                    } else {
                        None
                    };
                    self.hover_close = self
                        .overlay_close_rect()
                        .is_some_and(|r| r.contains(crate::gfx::geom::Point { x, y }));
                    self.hover_confirm = self
                        .confirm_rects()
                        .iter()
                        .position(|(r, _)| r.contains(crate::gfx::geom::Point { x, y }));
                    self.footer_hover = if y >= self.height - FOOTER_H * self.scale {
                        self.footer_rects()
                            .iter()
                            .position(|(r, _)| r.contains(crate::gfx::geom::Point { x, y }))
                    } else {
                        None
                    };
                    let (list_top, list_row_h, _) = self.list_geometry();
                    if self.scroll_drag {
                        let track_h = (self.height - FOOTER_H * self.scale - list_top).max(0.0);
                        let (_, thumb_h) = self.scrollbar_thumb(list_top);
                        let span = (track_h - thumb_h).max(1.0);
                        let fraction = ((y - list_top - thumb_h / 2.0) / span).clamp(0.0, 1.0);
                        let wanted = fraction * self.scroll.max();
                        self.scroll.coast = 0.0;
                        self.scroll.offset = wanted;
                        self.scroll.target = wanted;
                    } else {
                        self.hover_list = y > HEADER_Y * self.scale;
                        let row = ((y - list_top + self.scroll.offset) / list_row_h) as usize;
                        self.hover_row = if self.tab == Tab::Processes
                            && y >= list_top
                            && y < self.height - FOOTER_H * self.scale
                        {
                            self.rows().get(row).map(|r| r.process.id)
                        } else {
                            None
                        };
                        self.alert_hover_row = if self.tab == Tab::Alerts
                            && y >= list_top
                            && y < self.height - FOOTER_H * self.scale
                        {
                            let row = ((y - list_top + self.scroll.offset) / list_row_h) as usize;
                            (row < self.alert_rules.len()).then_some(row)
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
            }
            Event::Scroll { dy, precise, .. } => {
                // A menu is modal: the wheel must not scroll the list behind it.
                if self.menu.is_none() && self.tab != Tab::Performance {
                    self.sync_scroll_metrics();
                    if precise {
                        self.scroll.scroll_by(dy);
                    } else {
                        // One notch is already three lines (63 px); the old
                        // extra x3 made a single notch jump ~7 rows.
                        self.scroll.scroll_smooth(dy);
                    }
                }
            }
            #[cfg(any(target_os = "windows", test))]
            Event::Pan { dx, dy, x, y } => {
                let _ = (dx, x, y);
                if self.menu.is_none() && self.tab != Tab::Performance {
                    self.sync_scroll_metrics();
                    self.scroll.scroll_by(-dy);
                }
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
                self.alert_hover_row = None;
                self.mouse_idle_ticks = 0;
                self.tip_target = None;
                self.tip_delay = 0;
                self.tip_text = None;
            }
            Event::MouseUp { .. } => self.scroll_drag = false,
            #[cfg(any(target_os = "windows", test))]
            Event::TrayAction(action) => match action {
                crate::ui::event::TrayAction::Open => {
                    host.show();
                    host.request_redraw();
                }
                crate::ui::event::TrayAction::Pause => {
                    self.paused = !self.paused;
                    self.set_notice(if self.paused {
                        "Updates paused (tray)"
                    } else {
                        "Updates resumed (tray)"
                    });
                }
                crate::ui::event::TrayAction::Quit => host.quit(),
            },
            Event::QuitRequested => host.quit(),
            Event::CloseRequested => self.close_window(host),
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
                headless: self.headless,
                native_shield: self.native_shield,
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
            Tab::Alerts => self.paint_alerts(canvas),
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
        // The whole band below the bar is the sortable column header. The old
        // split at HEADER_Y left the upper half showing an I-beam, which felt
        // vertically off and was wrong for a click-to-sort affordance.
        if y < ROW_Y * self.scale {
            return CursorShape::Hand;
        }
        CursorShape::Arrow
    }

    fn line_step_px(&self) -> f32 {
        21.0 * self.scale
    }

    fn initial_window(&self) -> Option<WindowGeometry> {
        self.session.geometry
    }

    fn is_paused(&self) -> bool {
        self.paused
    }

    fn start_hidden(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            self.start_minimized
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    fn grip_at(&self, _x: f32, _y: f32, band: f32) -> f32 {
        band
    }
}

impl App {
    fn paint_performance(&self, canvas: &mut Canvas) {
        let s = self.scale;
        let sys = &self.snapshot.system;
        let x = 16.0 * s;
        let w = (self.width - 2.0 * x).max(200.0 * s);
        let top = TITLE_H * s + 12.0 * s;
        let bottom = self.height - FOOTER_H * s - 10.0 * s;
        let avail = (bottom - top).max(140.0 * s);
        let gap = 10.0 * s;
        let card_h = (avail * 0.22).clamp(60.0 * s, 110.0 * s);
        let graph_h = (avail * 0.42).clamp(80.0 * s, 250.0 * s);
        let core_h = (avail * 0.22).clamp(50.0 * s, 130.0 * s);

        let cpu = self
            .smooth_system_cpu
            .unwrap_or_else(|| sys.cpu_total.value().unwrap_or(0.0));
        let mem_used = sys.mem_used.value().unwrap_or(0);
        let mem_total = sys.mem_total.value().unwrap_or(1).max(1);
        let disk_read = sys.disk_read_bps.value().unwrap_or(0.0);
        let net_rx = sys.net_rx_bps.value().unwrap_or(0.0);

        let cpu_hist: Vec<f32> = self
            .snapshot
            .history
            .iter()
            .filter_map(|point| point.cpu.value())
            .collect();
        let mem_hist: Vec<f32> = self
            .snapshot
            .history
            .iter()
            .filter_map(|point| point.mem_used.value().map(|v| v as f32))
            .collect();
        let disk_hist: Vec<f32> = self
            .snapshot
            .history
            .iter()
            .filter_map(|point| point.disk_read.value().map(|v| v as f32))
            .collect();
        let net_hist: Vec<f32> = self
            .snapshot
            .history
            .iter()
            .filter_map(|point| point.net_rx.value().map(|v| v as f32))
            .collect();
        let disk_peak = disk_hist
            .iter()
            .copied()
            .fold((disk_read as f32).max(1.0), f32::max);
        let net_peak = net_hist
            .iter()
            .copied()
            .fold((net_rx as f32).max(1.0), f32::max);

        let disk_ok = sys.disk_read_bps.value().is_some() || sys.disk_write_bps.value().is_some();
        let net_ok = sys.net_rx_bps.value().is_some() || sys.net_tx_bps.value().is_some();
        let disk_value = if disk_ok {
            format_bps(sys.disk_read_bps)
        } else {
            "no data".to_owned()
        };
        let net_value = if net_ok {
            format_bps(sys.net_rx_bps)
        } else {
            "no data".to_owned()
        };
        let disk_sub = if disk_ok {
            format!("read/s · {} write/s", format_bps(sys.disk_write_bps))
        } else {
            "read / write rate not reported".to_owned()
        };
        let net_sub = if net_ok {
            format!("rx/s · {} tx/s", format_bps(sys.net_tx_bps))
        } else {
            "receive / send rate not reported".to_owned()
        };

        let mut p = self.painter(&mut *canvas);
        let cw = (w - 3.0 * gap) / 4.0;
        let cards = [
            (
                "CPU",
                format_cpu(Metric::Value(cpu)),
                format!(
                    "{:?} convention · {} cores",
                    self.cpu_convention,
                    sys.cores.len()
                ),
                cpu / 100.0,
                self.theme.accent,
            ),
            (
                "MEMORY",
                format_bytes(sys.mem_used),
                format!(
                    "of {} · {}",
                    format_bytes(sys.mem_total),
                    sys.memory_health.as_str()
                ),
                mem_used as f32 / mem_total as f32,
                self.theme.json_string,
            ),
            (
                "DISK",
                disk_value,
                disk_sub,
                disk_read as f32 / disk_peak,
                self.theme.json_number,
            ),
            (
                "NETWORK",
                net_value,
                net_sub,
                net_rx as f32 / net_peak,
                self.theme.json_literal,
            ),
        ];
        for (i, (label, value, sub, fraction, color)) in cards.iter().enumerate() {
            p.metric_card(
                Rect::new(x + i as f32 * (cw + gap), top, cw, card_h),
                label,
                value,
                sub,
                *fraction,
                *color,
            );
        }

        let gy = top + card_h + gap;
        let gw = (w - gap) / 2.0;
        let mem_top = format_bytes(sys.mem_total);
        p.graph(
            Rect::new(x, gy, gw, graph_h),
            "CPU · RECENT SAMPLES",
            &format_cpu(Metric::Value(cpu)),
            &panel::Series {
                values: &cpu_hist,
                ceiling: 100.0,
                color: self.theme.accent,
                top_label: "100%",
            },
        );
        p.graph(
            Rect::new(x + gw + gap, gy, gw, graph_h),
            "MEMORY USED",
            &format_bytes(sys.mem_used),
            &panel::Series {
                values: &mem_hist,
                ceiling: mem_total as f32,
                color: self.theme.json_string,
                top_label: &mem_top,
            },
        );

        let cy = gy + graph_h + gap;
        let cr = Rect::new(x, cy, w, core_h);
        p.canvas.fill_rounded_rect(cr, 8.0 * s, self.theme.code_bg);
        p.text(
            &format!("CPU CORES · {}", sys.cores.len()),
            x + 12.0 * s,
            cy + 20.0 * s,
            11.0,
            true,
            self.theme.muted,
        );
        let cols = 8usize;
        let rows = sys.cores.len().div_ceil(cols).clamp(1, 4);
        let cell_w = (w - 24.0 * s) / cols as f32;
        let row_h = ((core_h - 34.0 * s) / rows as f32).min(22.0 * s);
        for (i, core) in sys.cores.iter().take(cols * rows).enumerate() {
            let cell = Rect::new(
                x + 12.0 * s + (i % cols) as f32 * cell_w,
                cy + 30.0 * s + (i / cols) as f32 * row_h,
                cell_w - 4.0 * s,
                row_h,
            );
            p.core_bar(cell, i, core.usage.value(), self.theme.accent);
        }

        let mut iy = cy + core_h + gap;
        let info = format!(
            "uptime {} · processes {} · threads {} · memory {} · {} capabilities · sampler {} µs/tick",
            sys.uptime_secs,
            sys.process_count,
            sys.thread_count,
            sys.memory_health.as_str(),
            self.capabilities.len(),
            self.snapshot.own_tick_us,
        );
        p.text(
            &truncate(&info, 150),
            x,
            iy + 12.0 * s,
            10.0,
            false,
            self.theme.muted,
        );
        iy += 26.0 * s;
        for line in crate::explain::ledger_lines(&self.snapshot.ledger) {
            if iy + 12.0 * s > bottom {
                break;
            }
            p.text(&line, x, iy, 10.0, false, self.theme.muted);
            iy += 14.0 * s;
        }
    }

    fn paint_connections(&self, canvas: &mut Canvas) {
        let s = self.scale;
        let x = 24.0 * s;
        let w = (self.width - 2.0 * x).max(200.0 * s);
        let top = LIST_TOP * s;
        let list_top = LIST_ROW_Y * s;
        let list_row_h = LIST_ROW_H * s;
        let connections = &self.snapshot.connections;
        let mut p = self.painter(&mut *canvas);
        if connections.is_empty() {
            p.section(x, x + w, top + 10.0 * s, "CONNECTIONS");
            p.text(
                "No connection data from this OS or permission level.",
                x,
                top + 40.0 * s,
                12.0,
                false,
                self.theme.muted,
            );
            return;
        }
        // One pass instead of four full scans of the connection list per frame.
        let mut tcp = 0usize;
        let mut udp = 0usize;
        let mut established = 0usize;
        let mut listening = 0usize;
        for c in connections {
            if c.protocol.eq_ignore_ascii_case("TCP") {
                tcp += 1;
            } else if c.protocol.eq_ignore_ascii_case("UDP") {
                udp += 1;
            }
            if c.state.eq_ignore_ascii_case("ESTABLISHED") {
                established += 1;
            } else if c.state.eq_ignore_ascii_case("LISTEN")
                || c.state.eq_ignore_ascii_case("LISTENING")
            {
                listening += 1;
            }
        }
        let tint = Color::rgba(
            self.theme.accent.r,
            self.theme.accent.g,
            self.theme.accent.b,
            46,
        );
        let mut sx = x;
        sx += p.pill(
            &format!("{} total", connections.len()),
            sx,
            top,
            tint,
            self.theme.fg,
        ) + 8.0 * s;
        sx += p.pill(&format!("{tcp} TCP"), sx, top, tint, self.theme.fg) + 8.0 * s;
        sx += p.pill(&format!("{udp} UDP"), sx, top, tint, self.theme.fg) + 8.0 * s;
        sx += p.pill(
            &format!("{established} established"),
            sx,
            top,
            tint,
            self.theme.fg,
        ) + 8.0 * s;
        p.pill(
            &format!("{listening} listening"),
            sx,
            top,
            tint,
            self.theme.fg,
        );

        let header_y = LIST_HEADER_Y * s;
        let cols = [70.0 * s, 110.0 * s, 150.0 * s, 90.0 * s];
        let headers = ["PROTOCOL", "LOCAL PORT", "STATE", "PID", "REMOTE ADDRESS"];
        let mut hx = x;
        for (i, label) in headers.iter().enumerate() {
            p.text(label, hx, header_y, 10.0, true, self.theme.muted);
            if i < cols.len() {
                hx += cols[i];
            }
        }
        p.canvas.fill_rect(
            Rect::new(x, header_y + 6.0 * s, w, 1.0 * s),
            self.theme.rule,
        );

        let first = (self.scroll.offset / list_row_h) as usize;
        let visible = ((self.height - FOOTER_H * s - list_top) / list_row_h).ceil() as usize + 1;
        let clip_h = (self.height - FOOTER_H * s - list_top).max(0.0);
        p.canvas
            .set_clip(Some(Rect::new(0.0, list_top, self.width, clip_h)));
        let state_x = x + cols[0] + cols[1];
        let pid_x = state_x + cols[2];
        let remote_x = pid_x + cols[3];
        for (i, c) in connections.iter().skip(first).take(visible).enumerate() {
            let index = first + i;
            let y = list_top + index as f32 * list_row_h - self.scroll.offset;
            if y + list_row_h < list_top {
                continue;
            }
            p.row(Rect::new(x, y, w, list_row_h), false, index % 2 == 1);
            p.text(&c.protocol, x, y + 15.0 * s, 11.0, false, self.theme.fg);
            p.text(
                &c.local_port.to_string(),
                x + cols[0],
                y + 15.0 * s,
                11.0,
                false,
                self.theme.fg,
            );
            let state_color = if c.state.eq_ignore_ascii_case("ESTABLISHED") {
                tint
            } else if c.state.eq_ignore_ascii_case("LISTEN")
                || c.state.eq_ignore_ascii_case("LISTENING")
            {
                Color::rgba(
                    self.theme.json_number.r,
                    self.theme.json_number.g,
                    self.theme.json_number.b,
                    60,
                )
            } else {
                Color::rgba(
                    self.theme.muted.r,
                    self.theme.muted.g,
                    self.theme.muted.b,
                    40,
                )
            };
            p.pill(
                &truncate(&c.state, 16),
                state_x,
                y + 2.0 * s,
                state_color,
                self.theme.fg,
            );
            p.text(
                &c.pid
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "—".to_owned()),
                pid_x,
                y + 15.0 * s,
                11.0,
                false,
                self.theme.fg,
            );
            p.text(
                &truncate(&c.remote, 60),
                remote_x,
                y + 15.0 * s,
                11.0,
                false,
                self.theme.fg,
            );
        }
        p.canvas.set_clip(None);
        self.paint_scrollbar(&mut *p.canvas, list_top);
    }

    /// Shared list table for the small system tabs. Rows are drawn in viewport
    /// space (`document row - scroll offset`), clipped to the list area, and a
    /// scrollbar is drawn for every tab so all entries are reachable.
    fn paint_list_table<F>(
        &self,
        canvas: &mut Canvas,
        title: &str,
        columns: &[(&str, f32)],
        total: usize,
        empty: &str,
        mut row: F,
    ) where
        F: FnMut(usize) -> Vec<String>,
    {
        let s = self.scale;
        let x = 24.0 * s;
        let w = (self.width - 2.0 * x).max(200.0 * s);
        let top = LIST_TOP * s;
        let list_top = LIST_ROW_Y * s;
        let row_h = LIST_ROW_H * s;
        let mut p = self.painter(&mut *canvas);
        p.section(
            x,
            x + w,
            top + 10.0 * s,
            &format!("{title} · {total} entries"),
        );
        let header_y = LIST_HEADER_Y * s;
        let mut hx = x;
        for (label, width) in columns {
            p.text(label, hx, header_y, 10.0, true, self.theme.muted);
            hx += width;
        }
        p.canvas.fill_rect(
            Rect::new(x, header_y + 6.0 * s, w, 1.0 * s),
            self.theme.rule,
        );
        if total == 0 {
            p.text(empty, x, list_top + 14.0 * s, 12.0, false, self.theme.muted);
            return;
        }
        let first = (self.scroll.offset / row_h) as usize;
        let visible = ((self.height - FOOTER_H * s - list_top) / row_h).ceil() as usize + 1;
        let clip_h = (self.height - FOOTER_H * s - list_top).max(0.0);
        p.canvas
            .set_clip(Some(Rect::new(0.0, list_top, self.width, clip_h)));
        for i in 0..visible {
            let index = first + i;
            if index >= total {
                break;
            }
            let y = list_top + index as f32 * row_h - self.scroll.offset;
            if y + row_h < list_top {
                continue;
            }
            p.row(Rect::new(x, y, w, row_h), false, index % 2 == 1);
            let cells = row(index);
            let mut cx = x;
            for (j, cell) in cells.iter().enumerate() {
                p.text(cell, cx, y + 15.0 * s, 11.0, false, self.theme.fg);
                if let Some((_, width)) = columns.get(j) {
                    cx += width;
                }
            }
        }
        p.canvas.set_clip(None);
        self.paint_scrollbar(&mut *p.canvas, list_top);
    }

    fn paint_users(&self, canvas: &mut Canvas) {
        let s = self.scale;
        let groups = crate::query::users(&self.snapshot);
        self.paint_list_table(
            canvas,
            "USERS",
            &[
                ("USER", 260.0 * s),
                ("PROCESSES", 120.0 * s),
                ("MEMORY", 140.0 * s),
                ("CPU", 100.0 * s),
            ],
            groups.len(),
            "No user data from this OS or permission level.",
            |i| {
                let group = &groups[i];
                vec![
                    truncate(&group.user, 32),
                    group.processes.len().to_string(),
                    if group.partial {
                        format!(">={}", format_bytes(Metric::Value(group.memory)))
                    } else {
                        format_bytes(Metric::Value(group.memory))
                    },
                    format!("{:.1}% CPU", group.cpu),
                ]
            },
        );
    }

    fn paint_startup(&self, canvas: &mut Canvas) {
        let s = self.scale;
        let items = &self.snapshot.lists.startup;
        self.paint_list_table(
            canvas,
            "STARTUP",
            &[
                ("STATUS", 100.0 * s),
                ("NAME", 360.0 * s),
                ("SOURCE", 320.0 * s),
            ],
            items.len(),
            "No startup entries found or permission denied.",
            |i| {
                let item = &items[i];
                vec![
                    if item.enabled {
                        "enabled".to_owned()
                    } else {
                        "disabled".to_owned()
                    },
                    truncate(&item.name, 44),
                    truncate(&item.source, 40),
                ]
            },
        );
    }

    fn paint_services(&self, canvas: &mut Canvas) {
        let s = self.scale;
        let services = &self.snapshot.lists.services;
        self.paint_list_table(
            canvas,
            "SERVICES",
            &[("SERVICE", 460.0 * s), ("STATE", 220.0 * s)],
            services.len(),
            "No service data from this OS or permission level.",
            |i| {
                let service = &services[i];
                vec![truncate(&service.name, 56), truncate(&service.state, 24)]
            },
        );
    }

    /// All configured rules, with a pause/resume and delete button on each row.
    fn paint_alerts(&self, canvas: &mut Canvas) {
        let s = self.scale;
        let x = 24.0 * s;
        let w = (self.width - 2.0 * x).max(200.0 * s);
        let columns = self.alert_columns();
        let top = LIST_TOP * s;
        let list_top = LIST_ROW_Y * s;
        let row_h = LIST_ROW_H * s;
        let rules = &self.alert_rules;
        let mut p = self.painter(canvas);
        p.section(
            x,
            x + w,
            top + 10.0 * s,
            &format!("ALERTS · {} rules", rules.len()),
        );
        let header_y = LIST_HEADER_Y * s;
        let mut hx = x;
        for (label, width) in &columns {
            p.text(label, hx, header_y, 10.0, true, self.theme.muted);
            hx += width;
        }
        p.canvas.fill_rect(
            Rect::new(x, header_y + 6.0 * s, w, 1.0 * s),
            self.theme.rule,
        );
        if rules.is_empty() {
            p.text(
                "No alerts yet. Right-click a process and choose 'Alert on this process...'.",
                x,
                list_top + 14.0 * s,
                12.0,
                false,
                self.theme.muted,
            );
            return;
        }
        let first = (self.scroll.offset / row_h) as usize;
        let visible = ((self.height - FOOTER_H * s - list_top) / row_h).ceil() as usize + 1;
        let clip_h = (self.height - FOOTER_H * s - list_top).max(0.0);
        p.canvas
            .set_clip(Some(Rect::new(0.0, list_top, self.width, clip_h)));
        let buttons = self.alert_row_rects();
        for i in 0..visible {
            let index = first + i;
            if index >= rules.len() {
                break;
            }
            let y = list_top + index as f32 * row_h - self.scroll.offset;
            if y + row_h < list_top {
                continue;
            }
            p.row(Rect::new(x, y, w, row_h), false, index % 2 == 1);
            if self.alert_selection == Some(index) || self.alert_hover_row == Some(index) {
                p.canvas
                    .fill_rect(Rect::new(x, y, w, row_h), self.theme.sel);
            }
            let rule = &rules[index];
            let condition = format!(
                "{} {} {}",
                rule.subject,
                rule.op,
                crate::alert::format_value(rule.parsed.metric, rule.threshold)
            );
            let cells = [
                truncate(&rule.name, 28),
                truncate(&condition, 46),
                if rule.paused { "Paused" } else { "Active" }.to_owned(),
                String::new(),
            ];
            let mut cx = x;
            for (j, cell) in cells.iter().enumerate() {
                if j < 3 {
                    p.text(cell, cx, y + 15.0 * s, 11.0, false, self.theme.fg);
                }
                cx += columns[j].1;
            }
            for (rect, row_index, action) in &buttons {
                if *row_index != index {
                    continue;
                }
                let label = match action {
                    AlertRowAction::Toggle => {
                        if rule.paused {
                            "Resume"
                        } else {
                            "Pause"
                        }
                    }
                    AlertRowAction::Delete => "Delete",
                };
                p.canvas.fill_rounded_rect(*rect, 5.0 * s, self.theme.sel);
                p.text(
                    label,
                    rect.x + 8.0 * s,
                    rect.y + 13.0 * s,
                    9.5,
                    true,
                    self.theme.fg,
                );
            }
        }
        p.canvas.set_clip(None);
        self.paint_scrollbar(&mut *p.canvas, list_top);
    }
}

fn format_cpu(m: Metric<f32>) -> String {
    match m {
        Metric::Value(v) => format!("{v:.1}%"),
        Metric::Unavailable(Unavailable::NotYetSampled) => "—".into(),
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

fn format_short_count(m: Metric<u32>) -> String {
    match m {
        Metric::Value(v) => v.to_string(),
        Metric::Unavailable(_) => "—".into(),
    }
}

/// One unit only (`2d`, `3h`, `15m`, `39s`): compact enough for a narrow
/// column, with hover tooltips carrying the exact meaning.
fn format_compact_duration(m: Metric<f64>) -> String {
    match m {
        Metric::Value(secs) if secs >= 86_400.0 => format!("{}d", (secs / 86_400.0) as u64),
        Metric::Value(secs) if secs >= 3_600.0 => format!("{}h", (secs / 3_600.0) as u64),
        Metric::Value(secs) if secs >= 60.0 => format!("{}m", (secs / 60.0) as u64),
        Metric::Value(secs) => format!("{}s", secs as u64),
        Metric::Unavailable(_) => "—".into(),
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
        // F5 asks for a sample now. Produce exactly one, then keep the normal
        // cadence: the old code ticked twice on a refresh, and the UI thread
        // also drained the flag, so the request never reliably arrived.
        if flag.swap(false, std::sync::atomic::Ordering::Relaxed) {
            if let Ok(snap) = sampler.tick() {
                let _ = tx.send(snap);
            }
            thread::sleep(Duration::from_millis(interval));
            continue;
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
    // Match the window the app actually opens at on a normal desktop, so README
    // screenshots are the same shape as the real thing rather than a wide canvas.
    let (default_w, default_h) = crate::platform::default_size(1920, 1080);
    let mut width = default_w as usize;
    let mut height = default_h as usize;
    let mut alert_count = 0usize;
    let mut alert_editor = false;
    let mut view = "processes";
    let mut detail = false;
    let mut ticks = 2usize;
    let mut native_shield = false;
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
        if let Some(v) = item.strip_prefix("alerts=") {
            alert_count = v.parse().unwrap_or(0);
        }
        if item == "alertedit" {
            alert_editor = true;
        }
        if let Some(v) = item.strip_prefix("view=") {
            view = v;
        }
        if item == "detail" {
            detail = true;
        }
        if let Some(v) = item.strip_prefix("ticks=") {
            ticks = v.parse().unwrap_or(2).max(2);
        }
        if item == "shield=emoji" {
            native_shield = true;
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
    let mut snap = sampler
        .tick()
        .map_err(|e| crate::error::Error::Usage(e.to_string()))?;
    for n in 1..ticks {
        clock.wall.set(1_765_123_200 + n as i64);
        clock.mono.set(n as u64 * 1000);
        snap = sampler
            .tick()
            .map_err(|e| crate::error::Error::Usage(e.to_string()))?;
    }
    // Golden renders must be deterministic: the real sampler timing is measured with Instant.
    snap.own_tick_us = 0;
    let capabilities = sampler.capabilities();
    let (tx, rx) = mpsc::channel();
    let _ = tx.send(snap);
    let first = rx
        .recv()
        .map_err(|e| crate::error::Error::Usage(e.to_string()))?;
    let mut app = App::new(first, capabilities, rx, source_name);
    app.headless = true;
    app.native_shield = native_shield;
    if !native_shield {
        // Without the emoji shield there is no reason to consult OS fonts: the
        // committed golden must be byte-identical on every OS.
        app.fonts = FontSystem::load_embedded_headless();
    }
    // Golden renders must not depend on the user's config or last session:
    // every byte comes from the scripted source and this explicit spec. This
    // also keeps `--render` and the in-process golden test byte-identical even
    // though unit tests redirect `config_dir` to a private temp directory.
    app.settings = crate::settings::Settings::default();
    app.sort_mode = app.settings.sort_mode;
    app.only_my_processes = false;
    app.hide_system = false;
    app.tab = Tab::Processes;
    app.sort = SortKey::Cpu;
    app.sort_ascending = false;
    app.selection = None;
    app.tab = match view {
        "performance" => Tab::Performance,
        "connections" => Tab::Connections,
        "users" => Tab::Users,
        "startup" => Tab::Startup,
        "services" => Tab::Services,
        "alerts" => Tab::Alerts,
        _ => Tab::Processes,
    };
    if app.tab == Tab::Alerts {
        app.alert_rules = crate::alert::parse(
            "cpu hot: cpu.total > 90 for 30s\n\
             browser mem: pid:100@2000 mem > 500m paused\n\
             disk io: pid:100@2000 disk.read > 10m\n",
        )
        .unwrap_or_default();
        app.sync_scroll_metrics();
    }
    if alert_editor {
        app.open_alert_editor(crate::model::ProcessId::new(100, 2000));
    }
    if detail {
        app.selection = app.snapshot.processes.first().map(|p| p.id);
        app.show_detail = true;
    }
    for _ in 0..alert_count.min(4) {
        app.toasts.push(AlertToast {
            message: "browser: cpu > 80% (now 95.0%)".to_owned(),
            ticks: 180,
            pid: Some(100),
            start: Some(2000),
        });
    }
    let (render_theme, choice) = match theme.as_str() {
        "light" => (Theme::light(), crate::settings::ThemeChoice::Light),
        "medium" => (Theme::medium(), crate::settings::ThemeChoice::Medium),
        _ => (Theme::dark(), crate::settings::ThemeChoice::Dark),
    };
    app.theme = render_theme;
    app.theme_auto = false;
    app.settings.theme = choice;
    app.width = width as f32;
    app.height = height as f32;
    app.scale = 1.0;
    app.sync_scroll_metrics();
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
        app.tab = Tab::Processes;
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
    fn clicking_the_title_bar_filter_focuses_it() {
        let mut app = app();
        let mut host = NullHost::default();
        let names = tab_names();
        let lay = titlebar::layout(&app.fonts, &names, app.width, app.scale);
        let r = lay.search;
        app.on_event(
            Event::MouseDown {
                x: r.x + r.w / 2.0,
                y: r.y + r.h / 2.0,
                button: crate::ui::event::MouseButton::Left,
            },
            &mut host,
        );
        assert!(app.search_focus, "search box click did not focus");
    }

    #[test]
    fn typing_into_the_focused_filter_accumulates_text() {
        let mut app = app();
        let mut host = NullHost::default();
        app.search_focus = true;
        app.on_event(Event::Text("q".into()), &mut host);
        app.on_event(Event::Text("w".into()), &mut host);
        assert_eq!(app.search, "qw");
    }

    #[test]
    fn help_button_and_close_button_work() {
        let mut app = app();
        app.run_footer_action(0);
        assert!(app.show_help);
        assert_eq!(app.active_overlay(), Some(Overlay::Help));
        assert!(app.overlay_close_rect().is_some());
        app.close_overlay();
        assert!(!app.show_help);
    }

    #[test]
    fn confirm_modal_buttons_and_close_exist() {
        let mut app = app();
        app.pending = Some(PendingKill {
            id: app.snapshot.processes[0].id,
            force: false,
        });
        assert_eq!(app.confirm_rects().len(), 2);
        assert!(app.overlay_close_rect().is_some());
        app.close_overlay();
        assert!(app.pending.is_none());
    }

    #[test]
    fn menu_close_button_dismisses_the_menu() {
        let mut app = app();
        let mut host = NullHost::default();
        app.menu = Some(MenuState {
            id: app.snapshot.processes[0].id,
            x: 400.0,
            y: 120.0,
        });
        let r = app.overlay_close_rect().expect("a menu has a close button");
        app.on_event(
            Event::MouseDown {
                x: r.x + r.w / 2.0,
                y: r.y + r.h / 2.0,
                button: crate::ui::event::MouseButton::Left,
            },
            &mut host,
        );
        assert!(app.menu.is_none());
        assert_eq!(app.active_overlay(), None);
    }

    #[test]
    fn escape_closes_about_and_settings() {
        let mut app = app();
        app.show_about = true;
        app.show_settings = true;
        app.on_event(
            Event::KeyDown {
                key: Key::Escape,
                mods: Modifiers::default(),
            },
            &mut NullHost::default(),
        );
        assert!(!app.show_about);
        assert!(!app.show_settings);
    }

    #[test]
    fn clicking_outside_a_popup_dismisses_it() {
        let mut app = app();
        app.show_help = true;
        app.on_event(
            Event::MouseDown {
                x: 100.0,
                y: 300.0,
                button: crate::ui::event::MouseButton::Left,
            },
            &mut NullHost::default(),
        );
        assert!(!app.show_help);
        assert!(app.menu.is_none());
    }

    #[test]
    fn clicking_a_popup_body_does_not_open_the_context_menu() {
        let mut app = app();
        app.tab = Tab::Processes;
        app.show_help = true;
        let r = app.text_panel_rect();
        app.on_event(
            Event::MouseDown {
                x: r.x + 20.0,
                y: r.y + 100.0,
                button: crate::ui::event::MouseButton::Left,
            },
            &mut NullHost::default(),
        );
        assert!(app.show_help);
        assert!(app.menu.is_none());
    }

    #[test]
    fn help_panel_geometry_matches_the_drawn_panel() {
        let mut app = app();
        app.show_help = true;
        let panel = app.text_panel_rect();
        let (overlay, kind) = app.overlay_rect().expect("help is an overlay");
        assert_eq!(kind, Overlay::Help);
        assert_eq!(panel, overlay);
        let close = app.overlay_close_rect().expect("help has a close button");
        assert!(panel.contains(crate::gfx::geom::Point {
            x: close.x + close.w / 2.0,
            y: close.y + close.h / 2.0,
        }));
    }

    #[test]
    fn a_click_outside_a_popup_only_dismisses_it() {
        let mut app = app();
        app.show_help = true;
        let (r, _) = app.footer_rects()[1];
        app.on_event(
            Event::MouseDown {
                x: r.x + r.w / 2.0,
                y: r.y + r.h / 2.0,
                button: crate::ui::event::MouseButton::Left,
            },
            &mut NullHost::default(),
        );
        assert!(!app.show_help, "outside click dismisses the popup");
        assert!(
            !app.show_about,
            "outside click must not activate the footer behind it"
        );
    }

    #[test]
    fn hovering_a_dialog_does_not_highlight_rows_behind_it() {
        let mut app = app();
        let mut host = NullHost::default();
        app.open_alert_editor(app.snapshot.processes[0].id);
        // A point that would normally hover a process row.
        app.on_event(Event::MouseMove { x: 200.0, y: 200.0 }, &mut host);
        assert!(app.hover_row.is_none());
        assert!(!app.hover_list);
    }

    #[test]
    fn hover_tooltip_appears_after_a_short_delay() {
        let mut app = app();
        let mut host = NullHost::default();
        let names = tab_names();
        let lay = titlebar::layout(&app.fonts, &names, app.width, app.scale);
        let r = lay.shield;
        app.on_event(
            Event::MouseMove {
                x: r.x + r.w / 2.0,
                y: r.y + r.h / 2.0,
            },
            &mut host,
        );
        assert!(app.tip_target.is_some());
        for _ in 0..12 {
            app.on_tick(&mut host);
        }
        assert!(app.tip_text.is_some());
    }

    #[test]
    fn refresh_flag_is_not_drained_by_the_ui_thread() {
        let mut app = app();
        let mut host = NullHost::default();
        app.refresh
            .store(true, std::sync::atomic::Ordering::Relaxed);
        app.on_tick(&mut host);
        assert!(
            app.refresh.load(std::sync::atomic::Ordering::Relaxed),
            "on_tick must leave the F5 flag for the sampler worker"
        );
    }

    #[test]
    fn row_count_cache_tracks_the_last_row_build() {
        let mut app = app();
        app.view_mode = ViewMode::Flat;
        let rows = app.rows();
        assert_eq!(app.row_count.get(), rows.len());
        assert_eq!(app.list_geometry().2, rows.len());
    }

    #[test]
    fn smoothing_only_runs_when_a_snapshot_is_adopted() {
        let mut app = app();
        let id = app.snapshot.processes[0].id;
        app.smooth_cpu.insert(id, 1.0);
        let mut host = NullHost::default();
        app.on_tick(&mut host);
        assert_eq!(
            app.smooth_cpu.get(&id),
            Some(&1.0),
            "an EMA must not be advanced on a heartbeat with no new sample"
        );
    }

    #[test]
    fn footer_labels_use_only_bundled_font_glyphs() {
        // OS fallback fonts are not bundled; a decorative glyph here would make
        // golden renders depend on which fonts the CI machine has installed.
        assert!(FOOTER_LABELS.iter().all(|label| label.is_ascii()));
    }

    #[test]
    fn expanded_group_children_are_indented() {
        let mut app = app();
        app.view_mode = ViewMode::Apps;
        let groups: Vec<String> = app
            .rows()
            .iter()
            .filter(|row| row.is_group)
            .filter_map(|row| row.group.clone())
            .collect();
        assert!(
            !groups.is_empty(),
            "fake:steady should have a multi-process group"
        );
        assert!(app.rows().iter().all(|row| row.indent == 0.0));
        app.expanded.insert(groups[0].clone());
        let rows = app.rows();
        let children: Vec<&RowView<'_>> = rows
            .iter()
            .filter(|row| row.group.as_deref() == Some(groups[0].as_str()) && !row.is_group)
            .collect();
        assert!(!children.is_empty());
        assert!(children.iter().all(|row| row.indent > 0.0));
        assert!(children.iter().all(|row| !row.label.starts_with(' ')));
    }

    #[test]
    fn exited_ghost_rows_are_hidden_while_filtering() {
        let mut app = app();
        assert!(app.show_exited_rows());
        app.search = "manage".to_owned();
        assert!(!app.show_exited_rows());
        app.search.clear();
        app.only_my_processes = true;
        assert!(!app.show_exited_rows());
        app.only_my_processes = false;
        app.hide_system = true;
        assert!(!app.show_exited_rows());
    }

    #[test]
    fn list_geometry_uses_the_active_tab() {
        let mut app = app();
        app.tab = Tab::Processes;
        let (_, process_row_h, _) = app.list_geometry();
        app.tab = Tab::Connections;
        let (_, conn_row_h, conn_len) = app.list_geometry();
        assert!(process_row_h > conn_row_h);
        assert_eq!(conn_len, app.snapshot.connections.len());
    }

    #[test]
    fn settings_toggles_are_mirrored_into_persisted_settings() {
        let mut app = app();
        app.run_settings_action(5);
        assert_eq!(app.settings.only_my_processes, app.only_my_processes);
        app.run_settings_action(6);
        assert_eq!(app.settings.hide_system, app.hide_system);
    }

    fn editor(name: &str, metric: usize) -> AlertEditor {
        AlertEditor {
            name: name.to_owned(),
            scope: AlertScope::ThisProcess,
            pid: 100,
            start: 2000,
            process_name: "browser".to_owned(),
            metric,
            op: crate::alert::Op::Greater,
            threshold: PROCESS_ALERT_METRICS[metric].default.to_owned(),
            sustain: 0,
            cooldown: 3,
            focus: AlertField::Metric,
            error: None,
        }
    }

    #[test]
    fn alert_editor_persists_a_rule_and_reloads_it() {
        let mut app = app();
        let mut edit = editor("unit", 0);
        edit.threshold = "1".to_owned();
        app.alert_edit = Some(edit);
        app.apply_alert_edit();
        assert!(app.alert_edit.is_none());
        let rules = crate::alert::load_in(None).unwrap();
        assert!(rules.iter().any(|rule| rule.name == "unit"));
        assert!(app.alert_rules.iter().any(|rule| rule.name == "unit"));
        // The same name is replaced, not duplicated.
        app.alert_edit = Some(editor("unit", 0));
        app.apply_alert_edit();
        let rules = crate::alert::load_in(None).unwrap();
        assert_eq!(rules.iter().filter(|rule| rule.name == "unit").count(), 1);
    }

    #[test]
    fn alert_editor_shows_inline_errors() {
        let mut app = app();
        let mut edit = editor("bad", 0);
        edit.threshold.clear();
        app.alert_edit = Some(edit);
        app.apply_alert_edit();
        assert!(app.alert_edit.is_some_and(|e| e.error.is_some()));
        let mut edit = editor("bad", 0);
        edit.threshold = "not-a-number".to_owned();
        app.alert_edit = Some(edit);
        app.apply_alert_edit();
        assert!(app.alert_edit.is_some_and(|e| e.error.is_some()));
    }

    #[test]
    fn context_menu_presets_an_alert_for_the_clicked_process() {
        let mut app = app();
        let id = app.snapshot.processes[0].id;
        app.menu = Some(MenuState {
            id,
            x: 100.0,
            y: 100.0,
        });
        let mut host = NullHost::default();
        app.run_menu_action(6, &mut host);
        let edit = app.alert_edit.as_ref().unwrap();
        let rule = edit.rule();
        assert!(rule.contains(&format!("pid:{}@{}", id.pid, id.start)));
        assert!(rule.contains("cpu > 80"));
    }

    #[test]
    fn alert_editor_layout_leaves_clear_vertical_gaps() {
        let mut app = app();
        app.width = 1280.0;
        app.height = 720.0;
        app.scale = 1.0;
        app.open_alert_editor(app.snapshot.processes[0].id);
        let l = app.alert_layout().expect("editor layout");
        assert!(
            l.caption_target > l.name.bottom() + 8.0,
            "TARGET caption crunched"
        );
        assert!(
            l.scopes[0].y > l.caption_target + 12.0,
            "scope row crunched"
        );
        assert!(
            l.caption_metrics > l.scopes[0].bottom() + 8.0,
            "WHAT TO WATCH crunched"
        );
        assert!(
            l.metrics[0].y > l.caption_metrics + 12.0,
            "metric rows crunched"
        );
        assert!(
            l.caption_condition > l.metrics.last().unwrap().bottom() + 8.0,
            "CONDITION caption crunched"
        );
        assert!(
            l.ops[0].y > l.caption_condition + 12.0,
            "condition row crunched"
        );
        assert!(
            l.caption_timing > l.ops[0].bottom() + 8.0,
            "TIMING caption crunched"
        );
        assert!(
            l.durations[0].y > l.caption_timing + 12.0,
            "timing row crunched"
        );
        assert!(
            l.preview_y > l.durations[0].bottom() + 8.0,
            "preview crunched"
        );
        assert!(l.error_y > l.preview_y + 8.0, "error line crunched");
        assert!(l.hint_y > l.error_y + 8.0, "hint crunched");
        assert!(l.buttons[0].0.y > l.hint_y + 12.0, "buttons crunched");
        assert!(l.show_hint);
    }

    #[test]
    fn alert_editor_covers_more_than_cpu_and_all_fields_round_trip() {
        let mut edit = editor("io", 4);
        edit.op = crate::alert::Op::Less;
        edit.sustain = 2; // 30s
        edit.cooldown = 5; // 5m
        let line = edit.rule();
        assert!(
            line.contains("disk.read < 10m for 30s every 5m"),
            "unexpected rule: {line}"
        );
        assert!(crate::alert::parse(&line).is_ok());
        edit.scope = AlertScope::System;
        assert!(edit.rule().contains("disk.read <"));
        edit.scope = AlertScope::AllNamed;
        assert!(edit.rule().contains("proc:browser disk.read <"));
        // The metric catalogue is what the panel offers; every entry must parse.
        for (index, _) in PROCESS_ALERT_METRICS.iter().enumerate() {
            let line = editor("all", index).rule();
            assert!(crate::alert::parse(&line).is_ok(), "bad metric: {line}");
        }
        for metric in SYSTEM_ALERT_METRICS {
            let mut edit = editor("all", 0);
            edit.scope = AlertScope::System;
            edit.metric = 0;
            let line = format!("all: {} > {}", metric.subject, metric.default);
            assert!(crate::alert::parse(&line).is_ok(), "bad subject: {line}");
        }
    }

    #[test]
    fn alert_toasts_age_and_click_selects_the_process() {
        let mut app = app();
        let id = app.snapshot.processes[0].id;
        app.toasts.push(AlertToast {
            message: "hot: cpu > 80".to_owned(),
            ticks: 2,
            pid: Some(id.pid),
            start: Some(id.start),
        });
        let mut host = NullHost::default();
        app.on_event(Event::Tick, &mut host);
        assert_eq!(app.toasts[0].ticks, 1);
        let rect = app.toast_rects()[0];
        let point = crate::gfx::geom::Point {
            x: rect.x + rect.w / 2.0,
            y: rect.y + rect.h / 2.0,
        };
        app.on_event(
            Event::MouseDown {
                x: point.x,
                y: point.y,
                button: MouseButton::Left,
            },
            &mut host,
        );
        assert!(app.toasts.is_empty());
        assert_eq!(app.selection, Some(id));
    }

    #[test]
    fn notification_settings_toggle() {
        let mut app = app();
        let before = app.settings.notifications;
        app.run_settings_action(7);
        assert_eq!(app.settings.notifications, !before);
        let before_native = app.settings.native_notifications;
        app.run_settings_action(8);
        assert_eq!(app.settings.native_notifications, !before_native);
    }

    #[test]
    fn scroll_view_is_clamped_when_the_list_shrinks() {
        let mut app = app();
        let mut host = NullHost::default();
        app.scroll.content_height = 10_000.0;
        app.scroll.viewport_height = 500.0;
        app.scroll.offset = 5_000.0;
        app.scroll.target = 5_000.0;
        app.on_tick(&mut host);
        assert!(app.scroll.offset <= app.scroll.max());
        assert!(app.scroll.target <= app.scroll.max());
    }

    #[test]
    fn only_my_processes_keeps_processes_with_our_account() {
        let mut app = app();
        let me = "tester".to_owned();
        let mut ours = crate::model::ProcessRecord::new(std::process::id(), 0, "manager.exe");
        ours.user = Metric::Value(me.clone());
        app.snapshot.processes.push(ours);
        let mut other = crate::model::ProcessRecord::new(91_234, 0, "other.exe");
        other.user = Metric::Value("SYSTEM".to_owned());
        app.snapshot.processes.push(other);
        app.only_my_processes = true;
        app.view_mode = ViewMode::Flat;
        let rows = app.rows();
        assert!(!rows.is_empty());
        assert!(rows
            .iter()
            .all(|row| matches!(&row.process.user, Metric::Value(user) if user == &me)));
    }

    #[test]
    fn column_header_uses_hand_cursor() {
        let app = app();
        let shape = app.cursor_at(100.0, HEADER_Y * app.scale - 2.0);
        assert!(matches!(shape, crate::ui::event::CursorShape::Hand));
    }

    #[test]
    fn footer_buttons_do_not_show_tooltips() {
        let app = app();
        let (r, _) = app.footer_rects()[0];
        assert!(app.tooltip_at(r.x + 2.0, r.y + 2.0).is_none());
    }

    fn click_shield(app: &mut App, host: &mut NullHost) {
        let names = tab_names();
        let lay = titlebar::layout(&app.fonts, &names, app.width, app.scale);
        let r = lay.shield;
        app.on_event(
            Event::MouseDown {
                x: r.x + r.w / 2.0,
                y: r.y + r.h / 2.0,
                button: crate::ui::event::MouseButton::Left,
            },
            host,
        );
    }

    #[test]
    fn shield_button_relaunches_elevated_and_quits() {
        let mut app = app();
        let mut host = NullHost::default();
        click_shield(&mut app, &mut host);
        assert_eq!(host.elevate_calls, 1);
        assert!(host.quit_requested);
    }

    #[test]
    fn shield_button_reports_a_declined_prompt_without_quitting() {
        let mut app = app();
        let mut host = NullHost {
            elevate_error: Some("elevation declined".into()),
            ..NullHost::default()
        };
        click_shield(&mut app, &mut host);
        assert_eq!(host.elevate_calls, 1);
        assert!(!host.quit_requested);
        assert!(app.notice.is_some());
    }

    #[test]
    fn shield_button_does_nothing_when_already_elevated() {
        let mut app = app();
        let mut host = NullHost {
            elevated: true,
            ..NullHost::default()
        };
        click_shield(&mut app, &mut host);
        assert_eq!(host.elevate_calls, 0);
        assert!(!host.quit_requested);
        assert!(app.notice.is_some());
    }

    #[test]
    fn clicking_a_menu_item_runs_it() {
        let mut app = app();
        let mut host = NullHost::default();
        let id = app.snapshot.processes[0].id;
        app.menu = Some(MenuState {
            id,
            x: 300.0,
            y: 200.0,
        });
        let rect = app.menu_rects()[0].0;
        app.on_event(
            Event::MouseDown {
                x: rect.x + rect.w / 2.0,
                y: rect.y + rect.h / 2.0,
                button: crate::ui::event::MouseButton::Left,
            },
            &mut host,
        );
        assert!(
            app.pending.is_some(),
            "menu item 0 should open the confirm dialog"
        );
        assert!(app.menu.is_none());
    }

    #[test]
    fn menu_items_over_the_footer_are_still_clickable() {
        let mut app = app();
        let mut host = NullHost::default();
        let id = app.snapshot.processes[0].id;
        app.menu = Some(MenuState {
            id,
            x: 300.0,
            y: app.height - 120.0,
        });
        // The last item lands in the footer band; the menu is modal so it must
        // still receive the click instead of the footer behind it.
        let rect = app.menu_rects()[MENU_ITEMS.len() - 1].0;
        app.on_event(
            Event::MouseDown {
                x: rect.x + rect.w / 2.0,
                y: rect.y + rect.h / 2.0,
                button: crate::ui::event::MouseButton::Left,
            },
            &mut host,
        );
        assert!(app.alert_edit.is_some());
    }

    #[test]
    fn a_menu_absorbs_clicks_and_hover_behind_it() {
        let mut app = app();
        let mut host = NullHost::default();
        let id = app.snapshot.processes[0].id;
        app.menu = Some(MenuState {
            id,
            x: 300.0,
            y: 200.0,
        });
        let outside_x = 20.0;
        let outside_y = 200.0;
        app.on_event(
            Event::MouseMove {
                x: outside_x,
                y: outside_y,
            },
            &mut host,
        );
        assert!(
            app.hover_row.is_none(),
            "rows behind the menu must not hover"
        );
        assert!(app.hover_menu.is_none());
        app.on_event(
            Event::MouseDown {
                x: outside_x,
                y: outside_y,
                button: crate::ui::event::MouseButton::Left,
            },
            &mut host,
        );
        assert!(app.menu.is_none(), "outside click dismisses the menu");
        assert!(
            app.selection.is_none(),
            "outside click must not select a row behind it"
        );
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
    fn all_seven_tabs_fit_at_the_default_width() {
        let app = app();
        let names = tab_names();
        let lay = crate::ui::titlebar::layout(&app.fonts, &names, 740.0, 1.0);
        assert_eq!(
            lay.tabs.len(),
            7,
            "the Alerts tab must be visible by default"
        );
        assert!(lay.search.w >= 56.0, "filter box must stay usable");
    }

    #[test]
    fn stale_session_geometry_is_ignored() {
        let old = "geometry_version=1\ntab=2\nsort=1\nx=729\ny=0\nwidth=1280\nheight=720\nmaximized=false\n";
        let s = parse_session(old);
        assert!(
            s.geometry.is_none(),
            "old 1280x720 must not override the dynamic default"
        );
        assert_eq!(s.tab, 2);
        assert_eq!(s.sort, 1);
        let current =
            "geometry_version=3\ntab=6\nx=100\ny=80\nwidth=740\nheight=800\nmaximized=false\n";
        let s = parse_session(current);
        let g = s.geometry.expect("current geometry is kept");
        assert_eq!((g.width, g.height), (740, 800));
        assert_eq!(s.tab, 6);
    }

    #[test]
    fn close_button_hides_to_tray_on_windows() {
        let app = app();
        let mut host = NullHost::default();
        app.close_window(&mut host);
        #[cfg(target_os = "windows")]
        {
            assert_eq!(host.hide_calls, 1);
            assert!(!host.quit_requested);
        }
        #[cfg(not(target_os = "windows"))]
        {
            assert!(host.quit_requested, "no tray: closing must quit");
        }
    }

    #[test]
    fn shutdown_and_tray_quit_really_exit() {
        let mut app = app();
        let mut host = NullHost::default();
        app.on_event(Event::QuitRequested, &mut host);
        assert!(host.quit_requested);
        let mut host = NullHost::default();
        app.on_event(
            Event::TrayAction(crate::ui::event::TrayAction::Quit),
            &mut host,
        );
        assert!(host.quit_requested);
    }

    #[test]
    fn alerts_tab_can_pause_and_delete_a_rule() {
        let mut app = app();
        let mut host = NullHost::default();
        let dir = std::env::temp_dir().join(format!(
            "manager-alerts-tab-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let rules =
            crate::alert::parse("cpu: cpu.total > 90\nmem: pid:100@2000 mem > 500m\n").unwrap();
        crate::alert::save_in(Some(dir.clone()), &rules).unwrap();
        app.alert_dir = Some(dir.clone());
        app.alert_rules = rules;
        app.tab = Tab::Alerts;
        app.sync_scroll_metrics();
        let buttons = app.alert_row_rects();
        let (rect, _index, _action) = buttons
            .iter()
            .find(|(_, i, a)| *i == 0 && *a == AlertRowAction::Toggle)
            .map(|(r, i, a)| (*r, *i, *a))
            .unwrap();
        app.on_event(
            Event::MouseDown {
                x: rect.x + rect.w / 2.0,
                y: rect.y + rect.h / 2.0,
                button: crate::ui::event::MouseButton::Left,
            },
            &mut host,
        );
        let paused = app
            .alert_rules
            .iter()
            .find(|rule| rule.name == "cpu")
            .expect("cpu rule should still exist");
        assert!(paused.paused, "pause should persist");
        let text = std::fs::read_to_string(dir.join("alerts.cfg")).unwrap();
        assert!(
            text.contains(" paused"),
            "paused flag missing from config: {text}"
        );
        // Delete the second row.
        let delete_index = app
            .alert_rules
            .iter()
            .position(|rule| rule.name == "mem")
            .expect("mem rule should still exist");
        let buttons = app.alert_row_rects();
        let (rect, _, _) = buttons
            .iter()
            .find(|(_, i, a)| *i == delete_index && *a == AlertRowAction::Delete)
            .map(|(r, i, a)| (*r, *i, *a))
            .unwrap();
        app.on_event(
            Event::MouseDown {
                x: rect.x + rect.w / 2.0,
                y: rect.y + rect.h / 2.0,
                button: crate::ui::event::MouseButton::Left,
            },
            &mut host,
        );
        assert_eq!(app.alert_rules.len(), 1);
        assert_eq!(app.alert_rules[0].name, "cpu");
    }

    #[test]
    fn compact_durations_are_single_unit() {
        assert_eq!(format_compact_duration(Metric::Value(39.0)), "39s");
        assert_eq!(format_compact_duration(Metric::Value(900.0)), "15m");
        assert_eq!(format_compact_duration(Metric::Value(7200.0)), "2h");
        assert_eq!(format_compact_duration(Metric::Value(172800.0)), "2d");
    }

    #[test]
    fn theme_cycles_through_three_choices() {
        let mut app = app();
        // Start from a known theme: the initial one otherwise follows the OS
        // preference, which is not something this unit test controls.
        app.theme = Theme::dark();
        app.theme_auto = false;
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
        for index in 0..7 {
            assert_eq!(Tab::from_index(index).index(), index);
        }
    }
}
