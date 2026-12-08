//! Read-only startup and service lists. Text parsing is pure; OS collection uses fixed
//! command arguments only, never process-controlled text as a command string.

use crate::model::{ServiceItem, StartupItem, SystemLists};
use std::path::PathBuf;
use std::process::Command;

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
                    state: value.trim().to_owned(),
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

fn startup_items() -> Vec<StartupItem> {
    let dir = startup_dir();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<StartupItem> = entries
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
                source: "autostart folder".into(),
            })
        })
        .collect();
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
        assert!(parsed[0].state.contains("RUNNING"));
        let systemctl = "  ssh.service  loaded active running OpenSSH Server\n  x.service    loaded inactive dead X\n";
        let parsed = parse_systemctl(systemctl);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].state, "running");
        let launch = "Status/PID Label\n0\t123\tcom.apple.foo\n- -\tcom.apple.bar\n";
        assert_eq!(parse_launchctl(launch).len(), 1);
    }
}
