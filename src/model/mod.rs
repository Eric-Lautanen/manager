//! OS-neutral model of "the machine right now". See docs/METRICS.md for definitions.
//!
//! Every value that an OS may refuse to provide is a `Metric<T>`: either a real value or an
//! explicit `Unavailable(Reason)`. Zero is never used as a stand-in for "unknown".

use std::collections::BTreeSet;
use std::fmt;

pub type Pid = u32;
/// Milliseconds since the Unix epoch where available; otherwise a monotonic tick count.
pub type StartTime = i64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProcessId {
    pub pid: Pid,
    pub start: StartTime,
}

impl ProcessId {
    pub fn new(pid: Pid, start: StartTime) -> Self {
        Self { pid, start }
    }
}

impl fmt::Display for ProcessId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.pid, self.start)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    NotYetSampled,
    AccessDenied,
    NotSupported,
    Exited,
    TimedOut,
    Unknown,
}

impl Unavailable {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotYetSampled => "not yet sampled",
            Self::AccessDenied => "access denied",
            Self::NotSupported => "not supported by this OS",
            Self::Exited => "process exited",
            Self::TimedOut => "query timed out",
            Self::Unknown => "unavailable",
        }
    }
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metric<T> {
    Value(T),
    Unavailable(Unavailable),
}

impl<T> Metric<T> {
    pub fn value(self) -> Option<T> {
        match self {
            Self::Value(v) => Some(v),
            Self::Unavailable(_) => None,
        }
    }

    pub fn reason(self) -> Option<Unavailable> {
        match self {
            Self::Value(_) => None,
            Self::Unavailable(r) => Some(r),
        }
    }

    pub fn or(self, fallback: T) -> T {
        self.value().unwrap_or(fallback)
    }
}

impl<T: Copy> Metric<T> {
    pub fn map<U: Copy>(self, f: impl FnOnce(T) -> U) -> Metric<U> {
        match self {
            Self::Value(v) => Metric::Value(f(v)),
            Self::Unavailable(r) => Metric::Unavailable(r),
        }
    }
}

impl<T: fmt::Display> fmt::Display for Metric<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Value(v) => write!(f, "{v}"),
            Self::Unavailable(r) => write!(f, "— ({r})"),
        }
    }
}

fn unavailable<T>() -> Metric<T> {
    Metric::Unavailable(Unavailable::NotYetSampled)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessState {
    Running,
    Sleeping,
    DiskWait,
    Stopped,
    Zombie,
    NotResponding,
    Unknown,
}

impl ProcessState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Sleeping => "sleeping",
            Self::DiskWait => "waiting for I/O",
            Self::Stopped => "suspended",
            Self::Zombie => "zombie",
            Self::NotResponding => "not responding",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuKind {
    Performance,
    Efficiency,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capability {
    CpuTotal,
    CpuPerCore,
    CpuFrequency,
    Memory,
    MemoryPressure,
    Disk,
    Network,
    Connections,
    Gpu,
    Sensors,
    Affinity,
    Suspend,
    CommandLine,
    Owner,
    Windows,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CoreRecord {
    pub usage: Metric<f32>,
    pub frequency_mhz: Metric<u32>,
    pub kind: CpuKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryHealth {
    Normal,
    Warning,
    Critical,
    Unknown,
}

impl MemoryHealth {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Warning => "tight",
            Self::Critical => "critical",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SystemRecord {
    pub cpu_total: Metric<f32>,
    /// Cumulative seconds: f64 keeps a 1 s delta representable even after months of uptime.
    pub cpu_user: Metric<f64>,
    pub cpu_kernel: Metric<f64>,
    pub cpu_idle: Metric<f64>,
    pub cpu_irq: Metric<f64>,
    pub cores: Vec<CoreRecord>,
    pub mem_total: Metric<u64>,
    pub mem_used: Metric<u64>,
    pub mem_available: Metric<u64>,
    pub mem_cached: Metric<u64>,
    pub swap_used: Metric<u64>,
    pub memory_health: MemoryHealth,
    pub memory_health_source: String,
    pub disk_read_bps: Metric<f64>,
    pub disk_write_bps: Metric<f64>,
    pub net_rx_bps: Metric<f64>,
    pub net_tx_bps: Metric<f64>,
    pub process_count: Metric<usize>,
    pub thread_count: Metric<usize>,
    pub uptime_secs: Metric<u64>,
    pub load_avg: Option<[f32; 3]>,
}

impl Default for SystemRecord {
    fn default() -> Self {
        Self {
            cpu_total: unavailable(),
            cpu_user: unavailable(),
            cpu_kernel: unavailable(),
            cpu_idle: unavailable(),
            cpu_irq: unavailable(),
            cores: Vec::new(),
            mem_total: unavailable(),
            mem_used: unavailable(),
            mem_available: unavailable(),
            mem_cached: unavailable(),
            swap_used: unavailable(),
            memory_health: MemoryHealth::Unknown,
            memory_health_source: "unknown".into(),
            disk_read_bps: unavailable(),
            disk_write_bps: unavailable(),
            net_rx_bps: unavailable(),
            net_tx_bps: unavailable(),
            process_count: unavailable(),
            thread_count: unavailable(),
            uptime_secs: unavailable(),
            load_avg: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProcessRecord {
    pub id: ProcessId,
    pub parent_pid: Option<Pid>,
    pub name: String,
    pub path: Metric<String>,
    pub cmdline: Metric<String>,
    pub user: Metric<String>,
    pub state: ProcessState,
    pub cpu_pct: Metric<f32>,
    pub cpu_time: Metric<f64>,
    pub threads: Metric<u32>,
    pub handles: Metric<u64>,
    pub priority: Metric<i32>,
    pub mem: Metric<u64>,
    pub mem_virtual: Metric<u64>,
    pub disk_read_bps: Metric<f64>,
    pub disk_write_bps: Metric<f64>,
    pub start: StartTime,
    pub age_secs: Metric<f64>,
    pub app_family: Option<String>,
    pub is_protected: Metric<bool>,
    pub is_critical: Metric<bool>,
    pub is_elevated: Metric<bool>,
}

impl ProcessRecord {
    pub fn new(pid: Pid, start: StartTime, name: impl Into<String>) -> Self {
        Self {
            id: ProcessId::new(pid, start),
            parent_pid: None,
            name: name.into(),
            path: unavailable(),
            cmdline: unavailable(),
            user: unavailable(),
            state: ProcessState::Unknown,
            cpu_pct: unavailable(),
            cpu_time: unavailable(),
            threads: unavailable(),
            handles: unavailable(),
            priority: unavailable(),
            mem: unavailable(),
            mem_virtual: unavailable(),
            disk_read_bps: unavailable(),
            disk_write_bps: unavailable(),
            start,
            age_secs: unavailable(),
            app_family: None,
            is_protected: unavailable(),
            is_critical: unavailable(),
            is_elevated: unavailable(),
        }
    }

    /// Sanitise untrusted process text for display/CLI: no control characters, bidi overrides
    /// or terminal escape sequences, and a hard length cap (docs/METRICS.md).
    pub fn display_name(&self) -> String {
        sanitize(&self.name, 128)
    }
}

/// Sanitise text that came from a process. Keep it visible and grep-able, but never let it
/// inject escapes into a terminal or a bidi spoof into the UI.
pub fn sanitize(input: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(input.len().min(max_chars));
    for c in input.chars() {
        if out.chars().count() >= max_chars {
            out.push('…');
            break;
        }
        if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            out.push('?');
        } else {
            out.push(c);
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExitedRecord {
    pub id: ProcessId,
    pub name: String,
    pub last_cpu_time: Metric<f64>,
    pub peak_mem: Metric<u64>,
    pub exited_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CpuLedger {
    pub busy: Metric<f32>,
    pub attributed: Metric<f32>,
    pub unattributed: Metric<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StartupItem {
    pub name: String,
    pub enabled: bool,
    pub source: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ServiceItem {
    pub name: String,
    pub state: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SystemLists {
    pub startup: Vec<StartupItem>,
    pub services: Vec<ServiceItem>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ConnectionRecord {
    pub pid: Option<u32>,
    pub local_port: u16,
    pub remote: String,
    pub state: String,
    pub protocol: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HistoryPoint {
    pub cpu: Metric<f32>,
    pub mem_used: Metric<u64>,
    pub disk_read: Metric<f64>,
    pub net_rx: Metric<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub taken_at_wall: i64,
    pub taken_at_mono: u64,
    pub system: SystemRecord,
    pub processes: Vec<ProcessRecord>,
    pub exited: Vec<ExitedRecord>,
    pub churn: u64,
    pub capabilities: BTreeSet<Capability>,
    pub ledger: CpuLedger,
    pub history: Vec<HistoryPoint>,
    pub connections: Vec<ConnectionRecord>,
    pub lists: SystemLists,
    /// Wall time spent in the sampler's last OS read, in microseconds.
    pub own_tick_us: u64,
}

impl Snapshot {
    pub fn empty() -> Self {
        Self {
            taken_at_wall: 0,
            taken_at_mono: 0,
            system: SystemRecord::default(),
            processes: Vec::new(),
            exited: Vec::new(),
            churn: 0,
            capabilities: BTreeSet::new(),
            ledger: CpuLedger {
                busy: Metric::Unavailable(Unavailable::NotYetSampled),
                attributed: Metric::Unavailable(Unavailable::NotYetSampled),
                unattributed: Metric::Unavailable(Unavailable::NotYetSampled),
            },
            history: Vec::new(),
            connections: Vec::new(),
            lists: SystemLists::default(),
            own_tick_us: 0,
        }
    }

    pub fn find(&self, id: &ProcessId) -> Option<&ProcessRecord> {
        self.processes.iter().find(|p| &p.id == id)
    }

    pub fn find_pid(&self, pid: Pid) -> Option<&ProcessRecord> {
        self.processes.iter().find(|p| p.id.pid == pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_identity_includes_start_time() {
        let a = ProcessId::new(42, 1000);
        let b = ProcessId::new(42, 2000);
        assert_ne!(a, b);
        assert_eq!(a.to_string(), "42@1000");
    }

    #[test]
    fn unavailable_is_never_zero() {
        let m: Metric<f32> = Metric::Unavailable(Unavailable::AccessDenied);
        assert_eq!(m.value(), None);
        assert_eq!(m.reason(), Some(Unavailable::AccessDenied));
        assert_eq!(m.to_string(), "— (access denied)");
        assert_eq!(Metric::Value(0.0).to_string(), "0");
    }

    #[test]
    fn sanitize_strips_control_and_bidi_characters_and_caps_length() {
        let evil = "abc\u{1b}[31m\u{202e}def";
        assert_eq!(sanitize(evil, 100), "abc?[31m?def");
        let long = "a".repeat(200);
        assert_eq!(sanitize(&long, 10).chars().count(), 11);
        assert!(!sanitize(&long, 10).contains('\n'));
    }

    #[test]
    fn a_snapshot_can_be_queried_by_full_identity() {
        let mut s = Snapshot::empty();
        let mut p = ProcessRecord::new(7, 123, "test");
        p.cpu_pct = Metric::Value(3.5);
        s.processes.push(p);
        assert_eq!(s.find(&ProcessId::new(7, 123)).unwrap().name, "test");
        assert!(s.find(&ProcessId::new(7, 999)).is_none());
        assert_eq!(s.find_pid(7).unwrap().cpu_pct, Metric::Value(3.5));
    }
}
