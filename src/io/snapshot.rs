//! Versioned snapshot files (`*.manager.json`). Redaction is on by default: command lines are
//! replaced with an explicit Unavailable reason. Unknown fields are ignored on load so a newer
//! snapshot can still be opened; the format is documented in docs/FORMAT.md.

use super::json::{self, Value};
use crate::model::{
    Capability, ConnectionRecord, CpuKind, CpuLedger, ExitedRecord, HistoryPoint, MemoryHealth,
    Metric, ProcessId, ProcessRecord, ProcessState, Snapshot, Unavailable,
};
use crate::time::{format_utc, parse_utc};
use std::fs;
use std::path::Path;

const VERSION: f64 = 1.0;
const MAX_HISTORY_IN_FILE: usize = 240;

fn reason_from(text: &str) -> Unavailable {
    match text {
        "not yet sampled" | "NotYetSampled" => Unavailable::NotYetSampled,
        "access denied" | "AccessDenied" => Unavailable::AccessDenied,
        "not supported by this OS" | "NotSupported" => Unavailable::NotSupported,
        "process exited" | "Exited" => Unavailable::Exited,
        "query timed out" | "TimedOut" => Unavailable::TimedOut,
        _ => Unavailable::Unknown,
    }
}

fn metric_value(m: Metric<f64>) -> Value {
    match m {
        Metric::Value(v) if v.is_finite() => json::object(vec![("v", json::num(v))]),
        Metric::Value(_) => json::object(vec![("u", json::string("Unknown"))]),
        Metric::Unavailable(r) => json::object(vec![("u", json::string(r.as_str()))]),
    }
}

fn read_metric(v: Option<&Value>) -> Metric<f64> {
    match v {
        Some(Value::Obj(fields)) => {
            if let Some(n) = fields
                .iter()
                .find(|(k, _)| k == "v")
                .and_then(|(_, v)| v.as_f64())
            {
                Metric::Value(n)
            } else if let Some(r) = fields
                .iter()
                .find(|(k, _)| k == "u")
                .and_then(|(_, v)| v.as_str())
            {
                Metric::Unavailable(reason_from(r))
            } else {
                Metric::Unavailable(Unavailable::Unknown)
            }
        }
        _ => Metric::Unavailable(Unavailable::Unknown),
    }
}

fn str_metric(m: Metric<String>) -> Value {
    match m {
        Metric::Value(s) => json::object(vec![("v", json::string(s))]),
        Metric::Unavailable(r) => json::object(vec![("u", json::string(r.as_str()))]),
    }
}

fn read_str_metric(v: Option<&Value>) -> Metric<String> {
    match v {
        Some(Value::Obj(fields)) => {
            if let Some(s) = fields
                .iter()
                .find(|(k, _)| k == "v")
                .and_then(|(_, v)| v.as_str())
            {
                Metric::Value(s.to_owned())
            } else if let Some(r) = fields
                .iter()
                .find(|(k, _)| k == "u")
                .and_then(|(_, v)| v.as_str())
            {
                Metric::Unavailable(reason_from(r))
            } else {
                Metric::Unavailable(Unavailable::Unknown)
            }
        }
        _ => Metric::Unavailable(Unavailable::Unknown),
    }
}

fn bool_metric(m: Metric<bool>) -> Value {
    match m {
        Metric::Value(b) => json::object(vec![("v", Value::Bool(b))]),
        Metric::Unavailable(r) => json::object(vec![("u", json::string(r.as_str()))]),
    }
}

fn read_bool_metric(v: Option<&Value>) -> Metric<bool> {
    match v {
        Some(Value::Obj(fields)) => {
            if let Some(b) = fields
                .iter()
                .find(|(k, _)| k == "v")
                .and_then(|(_, v)| v.as_bool())
            {
                Metric::Value(b)
            } else if let Some(r) = fields
                .iter()
                .find(|(k, _)| k == "u")
                .and_then(|(_, v)| v.as_str())
            {
                Metric::Unavailable(reason_from(r))
            } else {
                Metric::Unavailable(Unavailable::Unknown)
            }
        }
        _ => Metric::Unavailable(Unavailable::Unknown),
    }
}

fn state_name(state: ProcessState) -> &'static str {
    match state {
        ProcessState::Running => "running",
        ProcessState::Sleeping => "sleeping",
        ProcessState::DiskWait => "waiting for I/O",
        ProcessState::Stopped => "suspended",
        ProcessState::Zombie => "zombie",
        ProcessState::NotResponding => "not responding",
        ProcessState::Unknown => "unknown",
    }
}

fn state_from(text: Option<&str>) -> ProcessState {
    match text.unwrap_or("") {
        "running" => ProcessState::Running,
        "sleeping" => ProcessState::Sleeping,
        "waiting for I/O" => ProcessState::DiskWait,
        "suspended" => ProcessState::Stopped,
        "zombie" => ProcessState::Zombie,
        "not responding" => ProcessState::NotResponding,
        _ => ProcessState::Unknown,
    }
}

fn process_value(p: &ProcessRecord, redact: bool) -> Value {
    let sensitive = || Metric::Unavailable(Unavailable::Unknown);
    let cmdline = if redact {
        sensitive()
    } else {
        p.cmdline.clone()
    };
    // Paths can contain home-directory and project names: `docs/FORMAT.md` promises the
    // same default redaction for paths and command lines.
    let path = if redact { sensitive() } else { p.path.clone() };
    json::object(vec![
        ("pid", json::num(p.id.pid as f64)),
        ("start", json::num(p.id.start as f64)),
        ("name", json::string(crate::model::sanitize(&p.name, 256))),
        ("state", json::string(state_name(p.state))),
        (
            "parent_pid",
            p.parent_pid
                .map(|v| json::num(v as f64))
                .unwrap_or(Value::Null),
        ),
        ("path", str_metric(path)),
        ("cmdline", str_metric(cmdline)),
        ("user", str_metric(p.user.clone())),
        ("cpu_pct", metric_value(p.cpu_pct.map(|v| v as f64))),
        ("cpu_time", metric_value(p.cpu_time)),
        ("threads", metric_value(p.threads.map(|v| v as f64))),
        ("handles", metric_value(p.handles.map(|v| v as f64))),
        ("priority", metric_value(p.priority.map(|v| v as f64))),
        ("mem", metric_value(p.mem.map(|v| v as f64))),
        ("mem_virtual", metric_value(p.mem_virtual.map(|v| v as f64))),
        ("disk_read", metric_value(p.disk_read_bps)),
        ("disk_write", metric_value(p.disk_write_bps)),
        ("age_secs", metric_value(p.age_secs)),
        (
            "app_family",
            p.app_family
                .clone()
                .map(json::string)
                .unwrap_or(Value::Null),
        ),
        ("is_protected", bool_metric(p.is_protected)),
        ("is_critical", bool_metric(p.is_critical)),
        ("is_elevated", bool_metric(p.is_elevated)),
    ])
}

fn read_process(v: &Value) -> Option<ProcessRecord> {
    let pid = v.get("pid")?.as_f64()? as u32;
    let start = v.get("start")?.as_f64()? as i64;
    let name = v.get("name")?.as_str()?.to_owned();
    let mut p = ProcessRecord::new(pid, start, name);
    p.state = state_from(v.get("state").and_then(Value::as_str));
    p.parent_pid = v
        .get("parent_pid")
        .and_then(Value::as_f64)
        .map(|n| n as u32);
    p.path = read_str_metric(v.get("path"));
    p.cmdline = read_str_metric(v.get("cmdline"));
    p.user = read_str_metric(v.get("user"));
    p.cpu_pct = read_metric(v.get("cpu_pct")).map(|v| v as f32);
    p.cpu_time = read_metric(v.get("cpu_time"));
    p.threads = read_metric(v.get("threads")).map(|v| v as u32);
    p.handles = read_metric(v.get("handles")).map(|v| v as u64);
    p.priority = read_metric(v.get("priority")).map(|v| v as i32);
    p.mem = read_metric(v.get("mem")).map(|v| v as u64);
    p.mem_virtual = read_metric(v.get("mem_virtual")).map(|v| v as u64);
    p.disk_read_bps = read_metric(v.get("disk_read"));
    p.disk_write_bps = read_metric(v.get("disk_write"));
    p.age_secs = read_metric(v.get("age_secs"));
    p.app_family = v
        .get("app_family")
        .and_then(Value::as_str)
        .map(str::to_owned);
    p.is_protected = read_bool_metric(v.get("is_protected"));
    p.is_critical = read_bool_metric(v.get("is_critical"));
    p.is_elevated = read_bool_metric(v.get("is_elevated"));
    Some(p)
}

fn cap_name(cap: Capability) -> &'static str {
    match cap {
        Capability::CpuTotal => "CpuTotal",
        Capability::CpuPerCore => "CpuPerCore",
        Capability::CpuFrequency => "CpuFrequency",
        Capability::Memory => "Memory",
        Capability::MemoryPressure => "MemoryPressure",
        Capability::Disk => "Disk",
        Capability::Network => "Network",
        Capability::Connections => "Connections",
        Capability::Gpu => "Gpu",
        Capability::Sensors => "Sensors",
        Capability::Affinity => "Affinity",
        Capability::Suspend => "Suspend",
        Capability::CommandLine => "CommandLine",
        Capability::Owner => "Owner",
        Capability::Windows => "Windows",
    }
}

fn cap_from(text: &str) -> Option<Capability> {
    [
        Capability::CpuTotal,
        Capability::CpuPerCore,
        Capability::CpuFrequency,
        Capability::Memory,
        Capability::MemoryPressure,
        Capability::Disk,
        Capability::Network,
        Capability::Connections,
        Capability::Gpu,
        Capability::Sensors,
        Capability::Affinity,
        Capability::Suspend,
        Capability::CommandLine,
        Capability::Owner,
        Capability::Windows,
    ]
    .into_iter()
    .find(|c| cap_name(*c) == text)
}

pub fn to_value(snapshot: &Snapshot, redact: bool) -> Value {
    let s = &snapshot.system;
    let capabilities = Value::Arr(
        snapshot
            .capabilities
            .iter()
            .copied()
            .map(|c| json::string(cap_name(c)))
            .collect(),
    );
    let cores = Value::Arr(
        s.cores
            .iter()
            .map(|c| {
                json::object(vec![
                    ("usage", metric_value(c.usage.map(|v| v as f64))),
                    ("frequency", metric_value(c.frequency_mhz.map(|v| v as f64))),
                    (
                        "kind",
                        json::string(match c.kind {
                            CpuKind::Performance => "performance",
                            CpuKind::Efficiency => "efficiency",
                            CpuKind::Unknown => "unknown",
                        }),
                    ),
                ])
            })
            .collect(),
    );
    let processes = Value::Arr(
        snapshot
            .processes
            .iter()
            .map(|p| process_value(p, redact))
            .collect(),
    );
    let exited = Value::Arr(
        snapshot
            .exited
            .iter()
            .map(|e| {
                json::object(vec![
                    ("pid", json::num(e.id.pid as f64)),
                    ("start", json::num(e.id.start as f64)),
                    ("name", json::string(crate::model::sanitize(&e.name, 256))),
                    ("cpu_time", metric_value(e.last_cpu_time)),
                    ("peak_mem", metric_value(e.peak_mem.map(|v| v as f64))),
                    ("exited_at", json::num(e.exited_at as f64)),
                ])
            })
            .collect(),
    );
    let history = Value::Arr(
        snapshot
            .history
            .iter()
            .rev()
            .take(MAX_HISTORY_IN_FILE)
            .map(|h| {
                json::object(vec![
                    ("cpu", metric_value(h.cpu.map(|v| v as f64))),
                    ("mem", metric_value(h.mem_used.map(|v| v as f64))),
                    ("disk", metric_value(h.disk_read)),
                    ("net", metric_value(h.net_rx)),
                ])
            })
            .collect(),
    );
    let load = s
        .load_avg
        .map(|v| Value::Arr(v.iter().map(|n| json::num(*n as f64)).collect()))
        .unwrap_or(Value::Null);
    json::object(vec![
        ("version", json::num(VERSION)),
        ("taken_at", json::string(format_utc(snapshot.taken_at_wall))),
        ("host", json::string("local")),
        ("capabilities", capabilities),
        ("cpu_total", metric_value(s.cpu_total.map(|v| v as f64))),
        ("cpu_user", metric_value(s.cpu_user)),
        ("cpu_kernel", metric_value(s.cpu_kernel)),
        ("cpu_idle", metric_value(s.cpu_idle)),
        ("cpu_irq", metric_value(s.cpu_irq)),
        ("cores", cores),
        ("mem_total", metric_value(s.mem_total.map(|v| v as f64))),
        ("mem_used", metric_value(s.mem_used.map(|v| v as f64))),
        (
            "mem_available",
            metric_value(s.mem_available.map(|v| v as f64)),
        ),
        ("mem_cached", metric_value(s.mem_cached.map(|v| v as f64))),
        ("swap_used", metric_value(s.swap_used.map(|v| v as f64))),
        ("health", json::string(s.memory_health.as_str())),
        (
            "health_source",
            json::string(s.memory_health_source.clone()),
        ),
        ("disk_read", metric_value(s.disk_read_bps)),
        ("disk_write", metric_value(s.disk_write_bps)),
        ("net_rx", metric_value(s.net_rx_bps)),
        ("net_tx", metric_value(s.net_tx_bps)),
        (
            "process_count",
            metric_value(s.process_count.map(|v| v as f64)),
        ),
        (
            "thread_count",
            metric_value(s.thread_count.map(|v| v as f64)),
        ),
        ("uptime", metric_value(s.uptime_secs.map(|v| v as f64))),
        ("load_avg", load),
        ("processes", processes),
        ("exited", exited),
        ("churn", json::num(snapshot.churn as f64)),
        ("own_tick_us", json::num(snapshot.own_tick_us as f64)),
        (
            "ledger_busy",
            metric_value(snapshot.ledger.busy.map(|v| v as f64)),
        ),
        (
            "ledger_attributed",
            metric_value(snapshot.ledger.attributed.map(|v| v as f64)),
        ),
        (
            "ledger_unattributed",
            metric_value(snapshot.ledger.unattributed.map(|v| v as f64)),
        ),
        ("history", history),
        (
            "startup",
            Value::Arr(
                snapshot
                    .lists
                    .startup
                    .iter()
                    .map(|s| {
                        json::object(vec![
                            ("name", json::string(s.name.clone())),
                            ("enabled", Value::Bool(s.enabled)),
                            ("source", json::string(s.source.clone())),
                        ])
                    })
                    .collect(),
            ),
        ),
        (
            "services",
            Value::Arr(
                snapshot
                    .lists
                    .services
                    .iter()
                    .map(|s| {
                        json::object(vec![
                            ("name", json::string(s.name.clone())),
                            ("state", json::string(s.state.clone())),
                        ])
                    })
                    .collect(),
            ),
        ),
        (
            "connections",
            Value::Arr(
                snapshot
                    .connections
                    .iter()
                    .map(|c| {
                        json::object(vec![
                            (
                                "pid",
                                c.pid.map(|p| json::num(p as f64)).unwrap_or(Value::Null),
                            ),
                            ("port", json::num(c.local_port as f64)),
                            ("remote", json::string(c.remote.clone())),
                            ("state", json::string(c.state.clone())),
                            ("protocol", json::string(c.protocol.clone())),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
}

fn health_from(text: Option<&str>) -> MemoryHealth {
    match text.unwrap_or("") {
        "tight" => MemoryHealth::Warning,
        "critical" => MemoryHealth::Critical,
        "normal" => MemoryHealth::Normal,
        _ => MemoryHealth::Unknown,
    }
}

pub fn from_value(v: &Value) -> Result<Snapshot, String> {
    let version = v.get("version").and_then(Value::as_f64).unwrap_or(0.0);
    if version < 1.0 || version >= 2.0 {
        return Err(format!("unsupported snapshot version {version}"));
    }
    let mut snap = Snapshot::empty();
    snap.taken_at_wall = v
        .get("taken_at")
        .and_then(Value::as_str)
        .and_then(parse_utc)
        .unwrap_or(0);
    snap.capabilities = v
        .get("capabilities")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str())
                .filter_map(cap_from)
                .collect()
        })
        .unwrap_or_default();
    let s = &mut snap.system;
    s.cpu_total = read_metric(v.get("cpu_total")).map(|v| v as f32);
    s.cpu_user = read_metric(v.get("cpu_user"));
    s.cpu_kernel = read_metric(v.get("cpu_kernel"));
    s.cpu_idle = read_metric(v.get("cpu_idle"));
    s.cpu_irq = read_metric(v.get("cpu_irq"));
    s.cores = v
        .get("cores")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|c| crate::model::CoreRecord {
                    usage: read_metric(c.get("usage")).map(|v| v as f32),
                    frequency_mhz: read_metric(c.get("frequency")).map(|v| v as u32),
                    kind: match c.get("kind").and_then(Value::as_str) {
                        Some("performance") => CpuKind::Performance,
                        Some("efficiency") => CpuKind::Efficiency,
                        _ => CpuKind::Unknown,
                    },
                })
                .collect()
        })
        .unwrap_or_default();
    s.mem_total = read_metric(v.get("mem_total")).map(|v| v as u64);
    s.mem_used = read_metric(v.get("mem_used")).map(|v| v as u64);
    s.mem_available = read_metric(v.get("mem_available")).map(|v| v as u64);
    s.mem_cached = read_metric(v.get("mem_cached")).map(|v| v as u64);
    s.swap_used = read_metric(v.get("swap_used")).map(|v| v as u64);
    s.memory_health = health_from(v.get("health").and_then(Value::as_str));
    s.memory_health_source = v
        .get("health_source")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    s.disk_read_bps = read_metric(v.get("disk_read"));
    s.disk_write_bps = read_metric(v.get("disk_write"));
    s.net_rx_bps = read_metric(v.get("net_rx"));
    s.net_tx_bps = read_metric(v.get("net_tx"));
    s.process_count = read_metric(v.get("process_count")).map(|v| v as usize);
    s.thread_count = read_metric(v.get("thread_count")).map(|v| v as usize);
    s.uptime_secs = read_metric(v.get("uptime")).map(|v| v as u64);
    s.load_avg = v.get("load_avg").and_then(Value::as_array).and_then(|a| {
        if a.len() == 3 {
            Some([
                a[0].as_f64()? as f32,
                a[1].as_f64()? as f32,
                a[2].as_f64()? as f32,
            ])
        } else {
            None
        }
    });
    snap.processes = v
        .get("processes")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(read_process).collect())
        .unwrap_or_default();
    snap.exited = v
        .get("exited")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    Some(ExitedRecord {
                        id: ProcessId::new(
                            e.get("pid")?.as_f64()? as u32,
                            e.get("start")?.as_f64()? as i64,
                        ),
                        name: e.get("name")?.as_str()?.to_owned(),
                        last_cpu_time: read_metric(e.get("cpu_time")),
                        peak_mem: read_metric(e.get("peak_mem")).map(|v| v as u64),
                        exited_at: e.get("exited_at")?.as_f64()? as i64,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    snap.churn = v.get("churn").and_then(Value::as_f64).unwrap_or(0.0) as u64;
    snap.own_tick_us = v.get("own_tick_us").and_then(Value::as_f64).unwrap_or(0.0) as u64;
    snap.ledger = CpuLedger {
        busy: read_metric(v.get("ledger_busy")).map(|v| v as f32),
        attributed: read_metric(v.get("ledger_attributed")).map(|v| v as f32),
        unattributed: read_metric(v.get("ledger_unattributed")).map(|v| v as f32),
    };
    snap.history = v
        .get("history")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .rev()
                .map(|h| HistoryPoint {
                    cpu: read_metric(h.get("cpu")).map(|v| v as f32),
                    mem_used: read_metric(h.get("mem")).map(|v| v as u64),
                    disk_read: read_metric(h.get("disk")),
                    net_rx: read_metric(h.get("net")),
                })
                .collect()
        })
        .unwrap_or_default();
    snap.lists.startup = v
        .get("startup")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    Some(crate::model::StartupItem {
                        name: s.get("name")?.as_str()?.to_owned(),
                        enabled: s.get("enabled").and_then(Value::as_bool).unwrap_or(false),
                        source: s
                            .get("source")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown")
                            .to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    snap.lists.services = v
        .get("services")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    Some(crate::model::ServiceItem {
                        name: s.get("name")?.as_str()?.to_owned(),
                        state: s
                            .get("state")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown")
                            .to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    snap.connections = v
        .get("connections")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|c| {
                    Some(ConnectionRecord {
                        pid: c.get("pid").and_then(Value::as_f64).map(|p| p as u32),
                        local_port: c.get("port")?.as_f64()? as u16,
                        remote: c.get("remote")?.as_str()?.to_owned(),
                        state: c.get("state")?.as_str()?.to_owned(),
                        protocol: c.get("protocol")?.as_str()?.to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(snap)
}

pub fn save(path: &Path, snapshot: &Snapshot, redact: bool) -> Result<(), String> {
    let text = json::stringify(&to_value(snapshot, redact));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(path, format!("{text}\n")).map_err(|e| e.to_string())
}

/// Snapshots are our own output, but may come from an untrusted path. Bound the
/// input before parsing so a hostile file cannot exhaust memory or the stack.
const MAX_SNAPSHOT_BYTES: u64 = 16 * 1024 * 1024;

pub fn load(path: &Path) -> Result<Snapshot, String> {
    let size = fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_SNAPSHOT_BYTES {
        return Err(format!(
            "snapshot is {size} bytes, larger than the {MAX_SNAPSHOT_BYTES}-byte limit"
        ));
    }
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let value = json::parse(&text)?;
    from_value(&value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::make_source;
    use crate::time::{Clock, FakeClock};

    fn snapshot() -> Snapshot {
        let mut source = make_source("fake:steady").unwrap();
        source.sample().unwrap()
    }

    #[test]
    fn snapshot_round_trips_and_redacts_command_lines() {
        let mut snap = snapshot();
        let clock = FakeClock { wall: 42, mono: 1 };
        snap.taken_at_wall = clock.now_wall();
        let value = to_value(&snap, false);
        let restored = from_value(&value).unwrap();
        assert_eq!(restored.processes.len(), snap.processes.len());
        assert_eq!(restored.taken_at_wall, snap.taken_at_wall);
        assert_eq!(restored.processes[0].name, snap.processes[0].name);
        assert_eq!(restored.processes[0].cpu_pct, snap.processes[0].cpu_pct);

        let redacted = to_value(&snap, true);
        let first = &redacted.get("processes").and_then(Value::as_array).unwrap()[0];
        for field in ["cmdline", "path"] {
            assert!(
                first.get(field).unwrap().get("u").is_some(),
                "{field} not redacted"
            );
        }
        let plain = to_value(&snap, false);
        let first_plain = &plain.get("processes").and_then(Value::as_array).unwrap()[0];
        assert!(first_plain.get("path").unwrap().get("v").is_some());
    }

    #[test]
    fn unknown_fields_are_ignored_and_bad_versions_rejected() {
        let mut snap = snapshot();
        snap.capabilities.insert(Capability::Gpu);
        let mut value = to_value(&snap, true);
        if let Value::Obj(fields) = &mut value {
            fields.push(("future_field".into(), json::string("x")));
        }
        assert!(from_value(&value).is_ok());
        let mut bad = json::object(vec![("version", json::num(99.0))]);
        if let Value::Obj(fields) = &mut bad {
            fields.push(("future".into(), Value::Null));
        }
        assert!(from_value(&bad).is_err());
    }
}
