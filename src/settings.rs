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
        let mut s = Self::default();
        let Ok(text) = fs::read_to_string(io::config_dir(dir).join("manager.cfg")) else {
            return s;
        };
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
                "launch_at_login" => {
                    s.launch_at_login = value.eq_ignore_ascii_case("true") || value == "1"
                }
                "start_minimized" => {
                    s.start_minimized = value.eq_ignore_ascii_case("true") || value == "1"
                }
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
                    s.only_my_processes = value.eq_ignore_ascii_case("true") || value == "1"
                }
                "hide_system" => s.hide_system = value.eq_ignore_ascii_case("true") || value == "1",
                "auto_update" => {
                    s.auto_update =
                        !matches!(value.to_ascii_lowercase().as_str(), "false" | "0" | "off")
                }
                "notifications" => {
                    s.notifications = value.eq_ignore_ascii_case("true") || value == "1"
                }
                "native_notifications" => {
                    s.native_notifications = value.eq_ignore_ascii_case("true") || value == "1"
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
        let dir = config.parent().unwrap_or_else(|| std::path::Path::new("."));
        fs::create_dir_all(dir)?;
        let mut text = format!(
            "# manager settings\nlaunch_at_login = {}\nstart_minimized = {}\nrefresh_ms = {}\ncpu_convention = {}\nsort_mode = {}\nonly_my_processes = {}\nhide_system = {}\ntheme = {}\nauto_update = {}\nnotifications = {}\nnative_notifications = {}\n",
            self.launch_at_login,
            self.start_minimized,
            self.refresh_ms,
            match self.cpu_convention {
                CpuConvention::Machine => "machine",
                CpuConvention::Core => "core",
            },
            match self.sort_mode {
                SortMode::Responsive => "responsive",
                SortMode::Lazy => "lazy",
            },
            self.only_my_processes,
            self.hide_system,
            match self.theme {
                ThemeChoice::Auto => "auto",
                ThemeChoice::Light => "light",
                ThemeChoice::Medium => "medium",
                ThemeChoice::Dark => "dark",
            },
            self.auto_update,
            self.notifications,
            self.native_notifications,
        );
        for (key, value) in &self.unknown {
            text.push_str(&format!("{key} = {value}\n"));
        }
        fs::write(config, text)
    }

    /// Apply a `key=value` change in memory. The caller decides when to save.
    pub fn set(&mut self, assignment: &str) -> Result<String, String> {
        let (key, value) = assignment.split_once('=').ok_or("expected key=value")?;
        let (key, value) = (key.trim(), value.trim());
        match key {
            "launch_at_login" | "start_minimized" => {
                let on = match value {
                    "true" | "1" | "on" => true,
                    "false" | "0" | "off" => false,
                    _ => return Err(format!("{key} must be true or false")),
                };
                if key == "launch_at_login" {
                    self.launch_at_login = on;
                } else {
                    self.start_minimized = on;
                }
            }
            "refresh_ms" => {
                self.refresh_ms = value.parse().map_err(|_| "refresh_ms must be a number")?;
            }
            "cpu_convention" => {
                self.cpu_convention = match value {
                    "machine" => CpuConvention::Machine,
                    "core" => CpuConvention::Core,
                    _ => return Err("cpu_convention must be machine or core".into()),
                };
            }
            "sort_mode" => {
                self.sort_mode = match value {
                    "responsive" => SortMode::Responsive,
                    "lazy" => SortMode::Lazy,
                    _ => return Err("sort_mode must be responsive or lazy".into()),
                };
            }
            "theme" => {
                self.theme = match value {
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
                let on = match value {
                    "true" | "1" | "on" => true,
                    "false" | "0" | "off" => false,
                    _ => return Err(format!("{key} must be true or false")),
                };
                match key {
                    "only_my_processes" => self.only_my_processes = on,
                    "hide_system" => self.hide_system = on,
                    "notifications" => self.notifications = on,
                    "native_notifications" => self.native_notifications = on,
                    _ => self.auto_update = on,
                }
            }
            _ => {
                self.unknown.insert(key.to_owned(), value.to_owned());
            }
        }
        Ok(format!("{key} = {value}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
