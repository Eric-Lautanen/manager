//! The alpha window. Immediate-mode: every event rebuilds the frame from `(Snapshot, ViewState,
//! Theme)`. The UI thread never queries the OS for process data — it only draws from the last
//! snapshot delivered by the sampler thread over a channel, polled on the platform heartbeat.

use crate::act::{self, KillOptions};
use crate::error::Result;
use crate::gfx::canvas::{Canvas, TextSpec};
use crate::gfx::font::{FontStyle, FontSystem};
use crate::gfx::geom::Rect;
use crate::io::{self, AuditLog};
use crate::layout::theme::Theme;
use crate::model::{Capability, Metric, ProcessId, ProcessRecord, Snapshot, Unavailable};
use crate::platform::{self, Handler, Host};
use crate::sampler::Sampler;
use crate::settings::{CpuConvention, Settings};
use crate::sys::make_source;
use crate::time::{Clock, FakeClock, SystemClock};
use crate::ui::event::{Event, Key, Modifiers, MouseButton, WindowGeometry};
use crate::ui::titlebar::{self, TitleHit};
use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

const ROW_H: f32 = 26.0;
const HEADER_Y: f32 = 118.0;
const ROW_Y: f32 = 146.0;
const SUMMARY_H: f32 = 78.0;
const MIN_WIDTH: f32 = 640.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Processes,
    Performance,
}

impl Tab {
    fn name(self) -> &'static str {
        match self {
            Self::Processes => "Processes",
            Self::Performance => "Performance",
        }
    }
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
}

#[derive(Clone, Debug)]
struct PendingKill {
    id: ProcessId,
    force: bool,
}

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
    theme: Theme,
    theme_auto: bool,
    snapshot: Snapshot,
    capabilities: Vec<Capability>,
    tab: Tab,
    sort: SortKey,
    selection: Option<ProcessId>,
    search: String,
    search_focus: bool,
    paused: bool,
    hover_list: bool,
    scroll: f32,
    width: f32,
    height: f32,
    scale: f32,
    hover_title: Option<TitleHit>,
    pending: Option<PendingKill>,
    show_help: bool,
    show_detail: bool,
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
    ) -> Self {
        let dark = platform::system_prefers_dark();
        let settings = Settings::load();
        let session = load_session();
        let tab = if session.tab == 1 {
            Tab::Performance
        } else {
            Tab::Processes
        };
        let sort = match session.sort {
            1 => SortKey::Memory,
            2 => SortKey::Name,
            3 => SortKey::Pid,
            _ => SortKey::Cpu,
        };
        Self {
            fonts: FontSystem::load_embedded(),
            theme: if dark { Theme::dark() } else { Theme::light() },
            theme_auto: true,
            snapshot,
            capabilities,
            tab,
            sort,
            selection: None,
            search: String::new(),
            search_focus: false,
            paused: false,
            hover_list: false,
            scroll: 0.0,
            width: 1280.0,
            height: 720.0,
            scale: 1.0,
            hover_title: None,
            pending: None,
            show_help: false,
            show_detail: false,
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

    fn rows(&self) -> Vec<&ProcessRecord> {
        let needle = self.search.to_ascii_lowercase();
        let mut rows: Vec<&ProcessRecord> = self
            .snapshot
            .processes
            .iter()
            .filter(|p| {
                if needle.is_empty() {
                    return true;
                }
                p.name.to_ascii_lowercase().contains(&needle)
                    || p.display_name().to_ascii_lowercase().contains(&needle)
                    || matches!(&p.cmdline, Metric::Value(c) if c.to_ascii_lowercase().contains(&needle))
                    || matches!(&p.path, Metric::Value(c) if c.to_ascii_lowercase().contains(&needle))
            })
            .collect();
        match self.sort {
            SortKey::Cpu => rows.sort_by(|a, b| {
                b.cpu_pct
                    .value()
                    .unwrap_or(-1.0)
                    .total_cmp(&a.cpu_pct.value().unwrap_or(-1.0))
            }),
            SortKey::Memory => rows.sort_by_key(|p| std::cmp::Reverse(p.mem.value().unwrap_or(0))),
            SortKey::Name => rows.sort_by_key(|p| p.name.clone()),
            SortKey::Pid => rows.sort_by_key(|p| p.id.pid),
        }
        rows
    }

    fn move_selection(&mut self, delta: i32) {
        let rows = self.rows();
        if rows.is_empty() {
            return;
        }
        let current = self
            .selection
            .and_then(|id| rows.iter().position(|p| p.id == id))
            .unwrap_or(0);
        let next = (current as i32 + delta).clamp(0, rows.len() as i32 - 1) as usize;
        self.selection = Some(rows[next].id);
        let top = (self.scroll / ROW_H) as i32;
        if next as i32 <= top {
            self.scroll = (next as f32 * ROW_H).max(0.0);
        } else if (next as f32 * ROW_H) > self.scroll + (self.height - ROW_Y - 40.0).max(80.0) {
            self.scroll = next as f32 * ROW_H - (self.height - ROW_Y - 80.0).max(80.0);
        }
    }

    fn selected(&self) -> Option<&ProcessRecord> {
        self.selection.and_then(|id| self.snapshot.find(&id))
    }

    fn on_tick(&mut self, host: &mut dyn Host) {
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
        // Freeze while the pointer is over the list (and while paused) so rows never jump
        // under the cursor while the user is aiming at one. Ctrl-held freeze is deferred:
        // the copied event vocabulary has no KeyUp event (editor finding U1).
        if !self.paused && !self.hover_list {
            if let Some(snap) = latest {
                self.snapshot = snap;
            }
        }
        if self.theme_auto && platform::system_prefers_dark() != (self.theme.bg == Theme::dark().bg)
        {
            self.theme = if platform::system_prefers_dark() {
                Theme::dark()
            } else {
                Theme::light()
            };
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

    fn on_key(&mut self, key: Key, mods: Modifiers, host: &mut dyn Host) {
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
            Key::Char('/') | Key::Char('f') if mods.ctrl => self.search_focus = true,
            Key::Char('/') => self.search_focus = true,
            Key::Up => self.move_selection(-1),
            Key::Down => self.move_selection(1),
            Key::Char(' ') => self.paused = !self.paused,
            Key::Char('t') if mods.ctrl => {
                self.theme_auto = false;
                self.theme = if self.theme.bg == Theme::dark().bg {
                    Theme::light()
                } else {
                    Theme::dark()
                };
            }
            Key::Char('1') if mods.ctrl => self.set_tab(Tab::Processes),
            Key::Char('2') if mods.ctrl => self.set_tab(Tab::Performance),
            Key::Char(']') => self.sort = self.sort.next(),
            Key::Char('i') | Key::Enter => self.show_detail = !self.show_detail,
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
            }
            Key::F(1) => self.show_help = !self.show_help,
            Key::Char('q') if mods.ctrl => host.quit(),
            Key::F(5) => self
                .refresh
                .store(true, std::sync::atomic::Ordering::Relaxed),
            _ => {}
        }
    }

    fn set_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.session.tab = match tab {
            Tab::Processes => 0,
            Tab::Performance => 1,
        };
        save_session(&self.session);
    }

    fn paint_summary(&self, canvas: &mut Canvas) {
        let s = &self.snapshot.system;
        let y = (titlebar::HEIGHT * self.scale).round();
        let r = Rect::new(0.0, y, self.width, SUMMARY_H * self.scale);
        canvas.fill_rect(r, self.theme.code_bg);
        let label = |canvas: &mut Canvas, text: String, x: f32| {
            canvas.draw_text(
                &self.fonts,
                &text,
                x,
                y + 24.0 * self.scale,
                TextSpec {
                    size: 12.0 * self.scale,
                    style: FontStyle::Regular,
                    color: self.theme.muted,
                },
            );
        };
        let value = |canvas: &mut Canvas, text: String, x: f32| {
            canvas.draw_text(
                &self.fonts,
                &text,
                x,
                y + 50.0 * self.scale,
                TextSpec {
                    size: 18.0 * self.scale,
                    style: FontStyle::Regular,
                    color: self.theme.fg,
                },
            );
        };
        let cols = [24.0, 210.0, 396.0, 582.0];
        label(canvas, "CPU".into(), cols[0]);
        value(canvas, format!("{}", s.cpu_total), cols[0]);
        label(canvas, "MEMORY".into(), cols[1]);
        value(
            canvas,
            format!(
                "{} / {}",
                format_bytes(s.mem_used),
                format_bytes(s.mem_total)
            ),
            cols[1],
        );
        label(canvas, "DISK".into(), cols[2]);
        value(canvas, format_bps(s.disk_read_bps).to_string(), cols[2]);
        label(canvas, "NETWORK".into(), cols[3]);
        value(canvas, format_bps(s.net_rx_bps).to_string(), cols[3]);
        let health = format!("memory: {}", s.memory_health.as_str());
        canvas.draw_text(
            &self.fonts,
            &health,
            self.width - 160.0 * self.scale,
            y + 24.0 * self.scale,
            TextSpec {
                size: 11.0 * self.scale,
                style: FontStyle::Regular,
                color: self.theme.muted,
            },
        );
    }

    fn paint_header(&self, canvas: &mut Canvas) {
        let y = HEADER_Y * self.scale;
        let spec = TextSpec {
            size: 11.0 * self.scale,
            style: FontStyle::Bold,
            color: self.theme.muted,
        };
        let mut x = 12.0 * self.scale;
        for (text, w) in [
            ("PID", 70.0),
            ("NAME", 280.0),
            ("STATE", 120.0),
            ("CPU%", 80.0),
            ("MEMORY", 110.0),
            ("THREADS", 80.0),
            ("CPU TIME", 90.0),
            ("AGE", 70.0),
        ] {
            canvas.draw_text(&self.fonts, text, x, y, spec);
            x += w * self.scale;
        }
        canvas.fill_rect(
            Rect::new(0.0, y + 6.0 * self.scale, self.width, 1.0 * self.scale),
            self.theme.rule,
        );
    }

    fn paint_rows(&self, canvas: &mut Canvas) {
        let rows = self.rows();
        let top = ROW_Y * self.scale;
        let visible = ((self.height - top) / (ROW_H * self.scale)).ceil() as usize + 1;
        let first = (self.scroll / (ROW_H * self.scale)) as usize;
        let spec = TextSpec {
            size: 12.0 * self.scale,
            style: FontStyle::Regular,
            color: self.theme.fg,
        };
        for (i, p) in rows.iter().skip(first).take(visible).enumerate() {
            let y = top + (first + i) as f32 * ROW_H * self.scale;
            if self.selection == Some(p.id) {
                canvas.fill_rect(
                    Rect::new(0.0, y, self.width, ROW_H * self.scale),
                    self.theme.sel,
                );
            }
            let cols = [
                p.id.pid.to_string(),
                truncate(&p.display_name(), 32),
                p.state.as_str().to_owned(),
                format_metric(p.cpu_pct, 1),
                format_bytes(p.mem),
                format_metric(p.threads, 0),
                format_metric(p.cpu_time, 1),
                format_duration(p.age_secs),
            ];
            let mut x = 12.0 * self.scale;
            for (j, text) in cols.iter().enumerate() {
                let w = [70.0, 280.0, 120.0, 80.0, 110.0, 80.0, 90.0, 70.0][j] * self.scale;
                canvas.draw_text(&self.fonts, text, x, y + 18.0 * self.scale, spec);
                x += w;
            }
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
    }

    fn paint_search(&self, canvas: &mut Canvas) {
        let y = (titlebar::HEIGHT * self.scale + SUMMARY_H * self.scale).round();
        let r = Rect::new(0.0, y, self.width, 34.0 * self.scale);
        canvas.fill_rect(r, self.theme.bg);
        let prompt = if self.search_focus {
            format!("filter: {}▌", self.search)
        } else if self.search.is_empty() {
            "filter ( / )".into()
        } else {
            format!("filter: {}", self.search)
        };
        canvas.draw_text(
            &self.fonts,
            &truncate(&prompt, 80),
            12.0 * self.scale,
            y + 22.0 * self.scale,
            TextSpec {
                size: 12.0 * self.scale,
                style: FontStyle::Regular,
                color: self.theme.fg,
            },
        );
        let status = format!(
            "{} processes · {} | {} | {}{}",
            self.snapshot.processes.len(),
            format_metric(self.snapshot.system.cpu_total, 1),
            match self.sort {
                SortKey::Cpu => "cpu",
                SortKey::Memory => "mem",
                SortKey::Name => "name",
                SortKey::Pid => "pid",
            },
            if self.paused { "paused · " } else { "" },
            "F1 help",
        );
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
    }

    fn paint_overlay(&self, canvas: &mut Canvas) {
        if let Some(pending) = &self.pending {
            let w = 420.0 * self.scale;
            let h = 120.0 * self.scale;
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
            canvas.draw_text(
                &self.fonts,
                "Enter/Y confirm · N/Esc cancel",
                x + 16.0 * self.scale,
                y + 74.0 * self.scale,
                TextSpec {
                    size: 12.0 * self.scale,
                    style: FontStyle::Regular,
                    color: self.theme.muted,
                },
            );
        } else if self.show_help {
            let x = 24.0 * self.scale;
            let mut y = ROW_Y * self.scale;
            for line in [
                "/ search",
                "↑/↓ move",
                "Space pause",
                "Enter details",
                "Delete end task",
                "Shift+Delete force kill",
                "] next sort",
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
                for line in [
                    format!("PID {}  {}", p.id.pid, p.display_name()),
                    format!("state: {}", p.state.as_str()),
                    format!("path: {}", p.path),
                    format!("cmd: {}", p.cmdline),
                    format!("cpu: {}  total {}", p.cpu_pct, p.cpu_time),
                    format!("mem: {}", format_bytes(p.mem)),
                    format!("age: {}", p.age_secs),
                ] {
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
            Event::KeyDown { key, mods } => self.on_key(key, mods, host),
            Event::Text(text) => {
                if self.search_focus {
                    for c in text.chars() {
                        if !c.is_control() {
                            self.search.push(c);
                        }
                    }
                }
            }
            Event::MouseDown { x, y, button } => {
                if y <= titlebar::HEIGHT * self.scale {
                    let names: Vec<(String, bool)> = vec![
                        (Tab::Processes.name().into(), false),
                        (Tab::Performance.name().into(), false),
                    ];
                    let lay = titlebar::layout(&self.fonts, &names, self.width, self.scale);
                    match titlebar::hit_test(&lay, x, y) {
                        TitleHit::Tab(0) => self.set_tab(Tab::Processes),
                        TitleHit::Tab(1) => self.set_tab(Tab::Performance),
                        TitleHit::Minimize => host.minimize(),
                        TitleHit::Maximize => host.toggle_maximize(),
                        TitleHit::Close => host.quit(),
                        _ => {}
                    }
                } else if y < (HEADER_Y + 8.0) * self.scale {
                    self.search_focus = true;
                } else if button == MouseButton::Left {
                    let row = ((y - ROW_Y * self.scale) / (ROW_H * self.scale)) as usize;
                    let first = (self.scroll / (ROW_H * self.scale)) as usize;
                    let rows = self.rows();
                    if let Some(p) = rows.get(first + row) {
                        self.selection = Some(p.id);
                    }
                }
            }
            Event::MouseMove { x, y } => {
                self.hover_list = y > HEADER_Y * self.scale;
                if y <= titlebar::HEIGHT * self.scale {
                    let names = vec![
                        (Tab::Processes.name().to_owned(), false),
                        (Tab::Performance.name().to_owned(), false),
                    ];
                    let lay = titlebar::layout(&self.fonts, &names, self.width, self.scale);
                    self.hover_title = Some(titlebar::hit_test(&lay, x, y));
                } else {
                    self.hover_title = None;
                }
            }
            Event::Scroll { dy, .. } => {
                let max = (self.rows().len() as f32 * ROW_H * self.scale - self.height).max(0.0);
                self.scroll = (self.scroll + dy).clamp(0.0, max);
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
                self.session.tab = match self.tab {
                    Tab::Processes => 0,
                    Tab::Performance => 1,
                };
                save_session(&self.session);
            }
            Event::CloseRequested => host.quit(),
            _ => {}
        }
    }

    fn paint(&mut self, canvas: &mut Canvas) {
        canvas.set_clip(None);
        canvas.fill_rect(Rect::new(0.0, 0.0, self.width, self.height), self.theme.bg);
        let names: Vec<(String, bool)> = vec![
            (Tab::Processes.name().into(), false),
            (Tab::Performance.name().into(), false),
        ];
        let lay = titlebar::layout(&self.fonts, &names, self.width, self.scale);
        titlebar::paint(
            canvas,
            &self.fonts,
            &self.theme,
            &lay,
            &names,
            self.tab as usize,
            self.hover_title,
        );
        self.paint_summary(canvas);
        self.paint_search(canvas);
        if self.tab == Tab::Processes {
            self.paint_header(canvas);
            self.paint_rows(canvas);
        } else {
            self.paint_performance(canvas);
        }
        self.paint_overlay(canvas);
    }

    fn title(&self) -> String {
        "manager".into()
    }

    fn title_hit(&self, x: f32, y: f32) -> TitleHit {
        let names = vec![
            (Tab::Processes.name().to_owned(), false),
            (Tab::Performance.name().to_owned(), false),
        ];
        let lay = titlebar::layout(&self.fonts, &names, self.width, self.scale);
        titlebar::hit_test(&lay, x, y)
    }

    fn cursor_at(&self, x: f32, y: f32) -> crate::ui::event::CursorShape {
        if y < (HEADER_Y + 8.0) * self.scale {
            return crate::ui::event::CursorShape::IBeam;
        }
        if y <= titlebar::HEIGHT * self.scale && self.title_hit(x, y) != TitleHit::Drag {
            return crate::ui::event::CursorShape::Hand;
        }
        crate::ui::event::CursorShape::Arrow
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
    let source = make_source("real").expect("real source must be available");
    let mut sampler = Sampler::new(source, SystemClock);
    let first = sampler.tick().expect("first sample");
    let capabilities = sampler.capabilities();
    let (tx, rx) = mpsc::channel::<Snapshot>();
    let _: Sender<Snapshot> = tx;
    let interval = Settings::load().refresh_ms.max(100);
    let app = App::new(first, capabilities, rx);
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
    let snap = sampler
        .tick()
        .map_err(|e| crate::error::Error::Usage(e.to_string()))?;
    let capabilities = sampler.capabilities();
    let (tx, rx) = mpsc::channel();
    let _ = tx.send(snap);
    let first = rx
        .recv()
        .map_err(|e| crate::error::Error::Usage(e.to_string()))?;
    let mut app = App::new(first, capabilities, rx);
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
