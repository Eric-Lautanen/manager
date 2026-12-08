//! Read-only startup and service lists. Text parsing is pure; OS collection uses fixed
//! command arguments only, never process-controlled text as a command string.

use crate::model::{ServiceItem, StartupItem, SystemLists};
use std::path::PathBuf;
use std::process::Command;

/// `sc query` reports "4 RUNNING" / "1 STOPPED". Keep only the word and title-case
/// it so the Services tab reads like a status, not a raw Win32 constant.
fn service_state(raw: &str) -> String {
    let word = raw
        .split_whitespace()
        .last()
        .unwrap_or(raw)
        .replace('_', " ");
    let lower = word.to_ascii_lowercase();
    let mut chars = lower.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => lower,
    }
}

/// Pair `SERVICE_NAME:` and `STATE:` lines from `sc query`.
pub fn parse_sc_query(text: &str) -> Vec<ServiceItem> {
    let mut out = Vec::new();
    let mut name = String::new();
    for line in text.lines() {
        let line = line.trim();
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match key.trim() {
            "SERVICE_NAME" => name = value.trim().to_owned(),
            "STATE" if !name.is_empty() => {
                out.push(ServiceItem {
                    name: name.clone(),
                    state: service_state(value.trim()),
                });
                name.clear();
            }
            "STATE" => {}
            _ => {}
        }
    }
    out
}

/// Parse `systemctl list-units --type=service --plain` lines: unit, load, active, sub, description.
pub fn parse_systemctl(text: &str) -> Vec<ServiceItem> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 4 || !fields[0].ends_with(".service") {
                return None;
            }
            let state = if fields[2] == "active" {
                fields[3]
            } else {
                fields[2]
            };
            Some(ServiceItem {
                name: fields[0].to_owned(),
                state: state.to_owned(),
            })
        })
        .collect()
}

/// Parse `launchctl list`: status/pid/label columns.
pub fn parse_launchctl(text: &str) -> Vec<ServiceItem> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 3 || fields[0] == "-" || fields[1] == "-" {
                return None;
            }
            Some(ServiceItem {
                name: fields[2].to_owned(),
                state: format!("exit {}", fields[0]),
            })
        })
        .collect()
}

fn startup_dir() -> PathBuf {
    if cfg!(windows) {
        let appdata = std::env::var("APPDATA").unwrap_or_default();
        PathBuf::from(appdata).join("Microsoft/Windows/Start Menu/Programs/Startup")
    } else if cfg!(target_os = "macos") {
        let home = std::env::var("HOME").unwrap_or_default();
        PathBuf::from(home).join("Library/LaunchAgents")
    } else {
        let home = std::env::var("HOME").unwrap_or_default();
        PathBuf::from(home).join(".config/autostart")
    }
}

fn folder_items(dir: PathBuf, source: &str) -> Vec<StartupItem> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                return None;
            }
            let label = name.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(&name);
            Some(StartupItem {
                name: label.to_owned(),
                enabled: true,
                source: source.to_owned(),
            })
        })
        .collect()
}

/// Windows Run/RunOnce values. `reg query` is already the pattern used for
/// services (`run_fixed`), so this stays consistent and needs no new FFI.
#[cfg(windows)]
fn registry_items() -> Vec<StartupItem> {
    let mut out = Vec::new();
    let keys = [
        (
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            "HKCU Run",
        ),
        (
            r"HKLM\Software\Microsoft\Windows\CurrentVersion\Run",
            "HKLM Run",
        ),
    ];
    for (key, source) in keys {
        let Ok(output) = Command::new("reg").args(["query", key]).output() else {
            continue;
        };
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with("HKEY_") {
                continue;
            }
            let upper = trimmed.to_ascii_uppercase();
            let marker = [
                "REG_SZ",
                "REG_EXPAND_SZ",
                "REG_DWORD",
                "REG_QWORD",
                "REG_BINARY",
                "REG_MULTI_SZ",
            ]
            .iter()
            .find_map(|kind| upper.find(kind));
            if let Some(pos) = marker {
                let name = trimmed[..pos].trim();
                if !name.is_empty() {
                    out.push(StartupItem {
                        name: name.to_owned(),
                        enabled: true,
                        source: source.to_owned(),
                    });
                }
            }
        }
    }
    out
}

#[cfg(not(windows))]
fn registry_items() -> Vec<StartupItem> {
    Vec::new()
}

fn startup_items() -> Vec<StartupItem> {
    let mut out = folder_items(startup_dir(), "autostart folder");
    if cfg!(windows) {
        let programdata = std::env::var("PROGRAMDATA").unwrap_or_default();
        if !programdata.is_empty() {
            out.extend(folder_items(
                PathBuf::from(programdata).join("Microsoft/Windows/Start Menu/Programs/Startup"),
                "all users startup",
            ));
        }
    }
    out.extend(registry_items());
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn run_fixed(program: &str, args: &[&str]) -> Vec<ServiceItem> {
    let Ok(output) = Command::new(program).args(args).output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    if cfg!(target_os = "macos") {
        parse_launchctl(&text)
    } else if cfg!(windows) {
        parse_sc_query(&text)
    } else {
        parse_systemctl(&text)
    }
}

pub fn collect() -> SystemLists {
    let services = if cfg!(windows) {
        run_fixed("sc", &["query", "type=", "service", "state=", "all"])
    } else if cfg!(target_os = "macos") {
        run_fixed("launchctl", &["list"])
    } else {
        run_fixed(
            "systemctl",
            &["list-units", "--type=service", "--no-pager", "--plain"],
        )
    };
    SystemLists {
        startup: startup_items(),
        services,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsers_handle_real_shapes() {
        let sc = "SERVICE_NAME: RpcSs\n        STATE              : 4 RUNNING\nSERVICE_NAME: Dhcp\n        STATE              : 1 STOPPED\n";
        let parsed = parse_sc_query(sc);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].state, "Running");
        let systemctl = "  ssh.service  loaded active running OpenSSH Server\n  x.service    loaded inactive dead X\n";
        let parsed = parse_systemctl(systemctl);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].state, "running");
        let launch = "Status/PID Label\n0\t123\tcom.apple.foo\n- -\tcom.apple.bar\n";
        assert_eq!(parse_launchctl(launch).len(), 1);
    }
}
