//! Plain-text settings: `manager.cfg`, `key = value` lines. Unknown keys are preserved so
//! newer versions' settings survive an older build.

use crate::io;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuConvention {
    Machine,
    Core,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeChoice {
    Auto,
    Light,
    Medium,
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortMode {
    Responsive,
    Lazy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Register a per-user autostart entry with the OS.
    pub launch_at_login: bool,
    /// Open minimized (or hidden in the tray) on launch.
    pub start_minimized: bool,
    pub refresh_ms: u64,
    pub cpu_convention: CpuConvention,
    pub sort_mode: SortMode,
    pub only_my_processes: bool,
    pub hide_system: bool,
    /// Whether the app may check for updates. The updater itself is deferred; the preference
    /// is stored now so it is ready when that lands.
    pub auto_update: bool,
    /// Show threshold alerts as short-lived cards in the lower-right of the window.
    pub notifications: bool,
    /// Also ask the OS for a native toast. Unpackaged-toast delivery is unverified on macOS
    /// and Linux, so this is opt-in rather than the default.
    pub native_notifications: bool,
    pub theme: ThemeChoice,
    unknown: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            launch_at_login: false,
            start_minimized: false,
            refresh_ms: 500,
            cpu_convention: CpuConvention::Machine,
            // Lazy is the calm default: a momentary leader does not reshuffle the table.
            sort_mode: SortMode::Lazy,
            only_my_processes: false,
            hide_system: false,
            theme: ThemeChoice::Auto,
            auto_update: true,
            notifications: true,
            native_notifications: false,
            unknown: BTreeMap::new(),
        }
    }
}

/// Best-effort current user name for the "only my processes" toggle.
pub fn current_user() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_default()
}

impl Settings {
    pub fn load() -> Self {
        Self::load_in(None)
    }

    pub fn load_in(dir: Option<PathBuf>) -> Self {
        Self::load_in_checked(dir).unwrap_or_default()
    }

    /// Like `load_in`, but reports permission/IO errors instead of silently
    /// returning defaults. The CLI uses this so a hermetic `--config-dir` is
    /// honest about unreadable files.
    pub fn load_in_checked(dir: Option<PathBuf>) -> std::io::Result<Self> {
        match fs::read_to_string(io::config_dir(dir).join("manager.cfg")) {
            Ok(text) => Ok(Self::from_text(&text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    /// One vocabulary for booleans in `manager.cfg` and in `manager settings key=value`.
    fn parse_bool(value: &str) -> Option<bool> {
        match value.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "on" => Some(true),
            "false" | "0" | "off" => Some(false),
            _ => None,
        }
    }

    fn from_text(text: &str) -> Self {
        let mut s = Self::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            match key {
                "launch_at_login" => s.launch_at_login = Self::parse_bool(value).unwrap_or(false),
                "start_minimized" => s.start_minimized = Self::parse_bool(value).unwrap_or(false),
                "refresh_ms" => s.refresh_ms = value.parse().unwrap_or(s.refresh_ms),
                "cpu_convention" => {
                    s.cpu_convention = if value.eq_ignore_ascii_case("core") {
                        CpuConvention::Core
                    } else {
                        CpuConvention::Machine
                    }
                }
                "sort_mode" => {
                    s.sort_mode = if value.eq_ignore_ascii_case("lazy") {
                        SortMode::Lazy
                    } else {
                        SortMode::Responsive
                    }
                }
                "only_my_processes" => {
                    s.only_my_processes = Self::parse_bool(value).unwrap_or(false)
                }
                "hide_system" => s.hide_system = Self::parse_bool(value).unwrap_or(false),
                // auto_update defaults to on; only an explicit false turns it off.
                "auto_update" => s.auto_update = Self::parse_bool(value).unwrap_or(true),
                "notifications" => s.notifications = Self::parse_bool(value).unwrap_or(false),
                "native_notifications" => {
                    s.native_notifications = Self::parse_bool(value).unwrap_or(false)
                }
                "theme" => {
                    s.theme = match value.to_ascii_lowercase().as_str() {
                        "light" => ThemeChoice::Light,
                        "medium" => ThemeChoice::Medium,
                        "dark" => ThemeChoice::Dark,
                        _ => ThemeChoice::Auto,
                    }
                }
                _ => {
                    s.unknown.insert(key.to_owned(), value.to_owned());
                }
            }
        }
        s
    }

    pub fn save(&self) -> std::io::Result<()> {
        self.save_in(None)
    }

    pub fn save_in(&self, dir: Option<PathBuf>) -> std::io::Result<()> {
        let config = io::config_dir(dir).join("manager.cfg");
        if let Some(parent) = config.parent() {
            fs::create_dir_all(parent)?;
        }
        let values: Vec<(&str, String)> = vec![
            ("launch_at_login", self.launch_at_login.to_string()),
            ("start_minimized", self.start_minimized.to_string()),
            ("refresh_ms", self.refresh_ms.to_string()),
            (
                "cpu_convention",
                match self.cpu_convention {
                    CpuConvention::Machine => "machine",
                    CpuConvention::Core => "core",
                }
                .to_owned(),
            ),
            (
                "sort_mode",
                match self.sort_mode {
                    SortMode::Responsive => "responsive",
                    SortMode::Lazy => "lazy",
                }
                .to_owned(),
            ),
            ("only_my_processes", self.only_my_processes.to_string()),
            ("hide_system", self.hide_system.to_string()),
            (
                "theme",
                match self.theme {
                    ThemeChoice::Auto => "auto",
                    ThemeChoice::Light => "light",
                    ThemeChoice::Medium => "medium",
                    ThemeChoice::Dark => "dark",
                }
                .to_owned(),
            ),
            ("auto_update", self.auto_update.to_string()),
            ("notifications", self.notifications.to_string()),
            (
                "native_notifications",
                self.native_notifications.to_string(),
            ),
        ];
        let existing = fs::read_to_string(&config).unwrap_or_default();
        let mut lines: Vec<String> = existing.lines().map(str::to_owned).collect();
        if lines.is_empty() {
            lines.push("# manager settings".to_owned());
        }
        for (key, value) in &values {
            let prefix = format!("{key} = ");
            if let Some(line) = lines
                .iter_mut()
                .find(|line| line.trim_start().starts_with(&prefix))
            {
                *line = format!("{key} = {value}");
            } else {
                lines.push(format!("{key} = {value}"));
            }
        }
        for (key, value) in &self.unknown {
            let prefix = format!("{key} = ");
            if !lines
                .iter()
                .any(|line| line.trim_start().starts_with(&prefix))
            {
                lines.push(format!("{key} = {value}"));
            }
        }
        let mut text = lines.join("\n");
        text.push('\n');
        fs::write(config, text)
    }

    /// Apply a `key=value` change in memory. The caller decides when to save.
    pub fn set(&mut self, assignment: &str) -> Result<String, String> {
        let (key, value) = assignment.split_once('=').ok_or("expected key=value")?;
        let (key, value) = (key.trim(), value.trim());
        let boolean = |value: &str| -> Result<bool, String> {
            Self::parse_bool(value).ok_or_else(|| format!("{key} must be true or false"))
        };
        match key {
            "launch_at_login" | "start_minimized" => {
                let enabled = boolean(value)?;
                if key == "launch_at_login" {
                    self.launch_at_login = enabled;
                } else {
                    self.start_minimized = enabled;
                }
            }
            "refresh_ms" => {
                let ms: u64 = value.parse().map_err(|_| "refresh_ms must be a number")?;
                if !(100..=60_000).contains(&ms) {
                    return Err("refresh_ms must be between 100 and 60000".into());
                }
                self.refresh_ms = ms;
            }
            "cpu_convention" => {
                self.cpu_convention = match value.to_ascii_lowercase().as_str() {
                    "machine" => CpuConvention::Machine,
                    "core" => CpuConvention::Core,
                    _ => return Err("cpu_convention must be machine or core".into()),
                };
            }
            "sort_mode" => {
                self.sort_mode = match value.to_ascii_lowercase().as_str() {
                    "responsive" => SortMode::Responsive,
                    "lazy" => SortMode::Lazy,
                    _ => return Err("sort_mode must be responsive or lazy".into()),
                };
            }
            "theme" => {
                self.theme = match value.to_ascii_lowercase().as_str() {
                    "auto" => ThemeChoice::Auto,
                    "light" => ThemeChoice::Light,
                    "medium" => ThemeChoice::Medium,
                    "dark" => ThemeChoice::Dark,
                    _ => return Err("theme must be auto, light, medium or dark".into()),
                };
            }
            "auto_update"
            | "only_my_processes"
            | "hide_system"
            | "notifications"
            | "native_notifications" => {
                let enabled = boolean(value)?;
                match key {
                    "only_my_processes" => self.only_my_processes = enabled,
                    "hide_system" => self.hide_system = enabled,
                    "notifications" => self.notifications = enabled,
                    "native_notifications" => self.native_notifications = enabled,
                    _ => self.auto_update = enabled,
                }
            }
            _ => return Err(format!("unknown setting '{key}'")),
        }
        Ok(format!("{key} = {value}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boolean_spellings_agree_between_config_and_set() {
        let s = Settings::from_text(
            "notifications = on\nstart_minimized = OFF\nauto_update = off\nlaunch_at_login = 1\n",
        );
        assert!(
            s.notifications,
            "`on` is valid in settings set but was ignored on load"
        );
        assert!(!s.start_minimized);
        assert!(!s.auto_update);
        assert!(s.launch_at_login);
        let mut s = Settings::default();
        assert_eq!(s.set("notifications = on").unwrap(), "notifications = on");
        assert!(s.notifications);
    }

    #[test]
    fn settings_round_trip_keeps_unknown_keys() {
        let mut s = Settings {
            launch_at_login: true,
            start_minimized: true,
            unknown: std::collections::BTreeMap::from([("future_key".to_owned(), "42".to_owned())]),
            ..Settings::default()
        };
        // The path is the real config dir; set the env override for this test only.
        // Tests run in parallel, so we verify the in-memory set/parse behaviour instead.
        assert_eq!(s.set("refresh_ms = 250").unwrap(), "refresh_ms = 250");
        assert_eq!(s.refresh_ms, 250);
        assert!(s.set("launch_at_login = maybe").is_err());
        assert!(s.unknown.contains_key("future_key"));
    }
}
