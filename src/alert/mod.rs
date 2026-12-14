//! Optional threshold alerts. Rules live in a plain text file, are off by default, and are
//! evaluated from snapshots only. No scoring, no nagging: each rule has a sustain and a cooldown.
//!
//! Grammar (`alerts.cfg`, one rule per line):
//!
//! ```text
//! name: subject > value [for 30s] [every 2m]
//! hot: cpu.total > 90 for 30s
//! low: mem.available < 1g
//! chrome: proc:chrome.exe mem > 4g for 60s every 5m
//! exact: pid:1234@1765123200000 disk.read > 10m
//! ```
//!
//! A process rule may target a PID (optionally pinned to its start tick so PID reuse cannot
//! retarget it) or a name. Supported process metrics: `cpu`, `mem`, `mem.virtual`, `cpu.time`,
//! `disk.read`, `disk.write`, `threads`, `handles`, `net.rx`, `net.tx` and `gpu`. The last three
//! are often unavailable; an unavailable metric never fires, which is deliberate — we do not
//! invent zeros for capabilities the OS did not report.

use crate::io;
use crate::model::{ProcessRecord, Snapshot};
use std::collections::{HashMap, HashSet};
use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub name: String,
    pub subject: String,
    pub parsed: Subject,
    pub op: Op,
    pub threshold: f64,
    pub sustain_secs: u64,
    pub cooldown_secs: u64,
    /// Persisted in `alerts.cfg` as a trailing ` paused` token. A paused rule
    /// is kept (and can be resumed) but never fires or expires.
    pub paused: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Greater,
    Less,
}

impl fmt::Display for Op {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}",
            match self {
                Self::Greater => ">",
                Self::Less => "<",
            }
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Percent,
    Bytes,
    Rate,
    Count,
    Seconds,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metric {
    CpuPct,
    CpuTime,
    Mem,
    MemAvailable,
    SwapUsed,
    MemVirtual,
    DiskRead,
    DiskWrite,
    NetRx,
    NetTx,
    Gpu,
    Threads,
    Handles,
    Age,
}

impl Metric {
    fn unit(self) -> Unit {
        match self {
            Self::CpuPct => Unit::Percent,
            Self::CpuTime | Self::Age => Unit::Seconds,
            Self::Mem | Self::MemAvailable | Self::SwapUsed | Self::MemVirtual => Unit::Bytes,
            Self::DiskRead | Self::DiskWrite | Self::NetRx | Self::NetTx => Unit::Rate,
            Self::Gpu => Unit::Percent,
            Self::Threads | Self::Handles => Unit::Count,
        }
    }

    fn system_name(self) -> &'static str {
        match self {
            Self::CpuPct => "cpu.total",
            Self::Mem => "mem.used",
            Self::MemAvailable => "mem.available",
            Self::SwapUsed => "swap.used",
            Self::DiskRead => "disk.read",
            Self::DiskWrite => "disk.write",
            Self::NetRx => "net.rx",
            Self::NetTx => "net.tx",
            Self::Gpu => "gpu.busy",
            Self::MemVirtual => "mem.virtual",
            Self::CpuTime => "cpu.time",
            Self::Threads => "threads",
            Self::Handles => "handles",
            Self::Age => "age",
        }
    }

    fn process_name(self) -> &'static str {
        match self {
            Self::CpuPct => "cpu",
            Self::CpuTime => "cpu.time",
            Self::Mem => "mem",
            Self::MemAvailable | Self::SwapUsed => "mem",
            Self::MemVirtual => "mem.virtual",
            Self::DiskRead => "disk.read",
            Self::DiskWrite => "disk.write",
            Self::NetRx => "net.rx",
            Self::NetTx => "net.tx",
            Self::Gpu => "gpu",
            Self::Threads => "threads",
            Self::Handles => "handles",
            Self::Age => "age",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Some(match text.trim() {
            "cpu" | "cpu.total" => Self::CpuPct,
            "cpu.time" => Self::CpuTime,
            "mem" | "mem.used" => Self::Mem,
            "mem.available" => Self::MemAvailable,
            "mem.virtual" => Self::MemVirtual,
            "swap.used" => Self::SwapUsed,
            "disk.read" => Self::DiskRead,
            "disk.write" => Self::DiskWrite,
            "net.rx" => Self::NetRx,
            "net.tx" => Self::NetTx,
            "gpu" | "gpu.busy" => Self::Gpu,
            "threads" => Self::Threads,
            "handles" => Self::Handles,
            "age" => Self::Age,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    System,
    Pid(u32, Option<i64>),
    Name(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Subject {
    pub target: Target,
    pub metric: Metric,
    /// Canonical text, kept for display and as the state key.
    pub text: String,
}

impl fmt::Display for Subject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

#[derive(Debug)]
pub struct Fired {
    pub name: String,
    pub subject: String,
    pub value: f64,
    pub op: Op,
    pub threshold: f64,
    pub pid: Option<u32>,
    pub start: Option<i64>,
    pub message: String,
}

/// Names must be unique in `alerts.cfg`, so the name alone identifies a rule's
/// state. Keying by name|subject used to merge two same-named rules.
#[derive(Default)]
pub struct AlertState {
    since: HashMap<String, i64>,
    last_fired: HashMap<String, i64>,
    /// Pinned identities we have observed at least once.
    seen: HashSet<String>,
    /// Start tick observed for an unpinned pid rule (PID reuse guard).
    seen_starts: HashMap<String, i64>,
    /// Pinned identities that exited; these never fire again.
    cancelled: HashSet<String>,
}

fn rule_key(rule: &Rule) -> String {
    rule.name.clone()
}

fn parse_size(text: &str) -> Option<f64> {
    // Percent thresholds are written with a `%` in the UI and in hand-written
    // rules; accept both `90` and `90%` without changing the stored number.
    let text = text.trim().trim_end_matches('%').trim();
    let (digits, scale) = match text.as_bytes().last()? {
        b'g' | b'G' => (&text[..text.len() - 1], 1_073_741_824.0),
        b'm' | b'M' => (&text[..text.len() - 1], 1_048_576.0),
        b'k' | b'K' => (&text[..text.len() - 1], 1024.0),
        _ => (text, 1.0),
    };
    let value = digits.parse::<f64>().ok()?;
    value.is_finite().then_some(value * scale)
}

fn parse_duration(text: &str) -> Option<u64> {
    let text = text.trim();
    let (digits, scale) = match text.as_bytes().last()? {
        b's' | b'S' => (&text[..text.len() - 1], 1),
        b'm' | b'M' => (&text[..text.len() - 1], 60),
        b'h' | b'H' => (&text[..text.len() - 1], 3600),
        _ => (text, 1),
    };
    digits.parse::<u64>().ok().map(|n| n.saturating_mul(scale))
}

/// Split off the last `mark` clause, e.g. `... for 30s` or `... every 2m`.
fn split_clause<'a>(text: &'a str, mark: &str) -> (&'a str, Option<&'a str>) {
    match text.rfind(mark) {
        Some(index) => (
            text[..index].trim(),
            Some(text[index + mark.len()..].trim()),
        ),
        None => (text.trim(), None),
    }
}

fn parse_target(text: &str) -> Option<Target> {
    let text = text.trim();
    let body = text
        .strip_prefix("proc:")
        .or_else(|| text.strip_prefix("pid:"))?;
    if let Some((pid, start)) = body.split_once('@') {
        let start: i64 = start.parse().ok()?;
        // `start = 0` means the OS could not report a start time; pinning to it
        // would silently degrade to "any process at this PID" on PID reuse.
        if start <= 0 {
            return None;
        }
        return Some(Target::Pid(pid.parse().ok()?, Some(start)));
    }
    if let Ok(pid) = body.parse::<u32>() {
        return Some(Target::Pid(pid, None));
    }
    (!body.is_empty()).then(|| Target::Name(body.to_owned()))
}

fn parse_subject(text: &str) -> Option<Subject> {
    let text = text.trim();
    // System metrics are single words with dots, never a target plus a metric.
    if !text.contains(' ') {
        // Reject gauges we cannot resolve rather than accepting a rule that
        // silently never fires. This is especially important for GPU/network
        // per-process numbers the OS does not give us yet.
        if !matches!(
            text,
            "cpu.total"
                | "mem.used"
                | "mem.available"
                | "swap.used"
                | "disk.read"
                | "disk.write"
                | "net.rx"
                | "net.tx"
        ) {
            return None;
        }
        let metric = Metric::parse(text)?;
        // `mem.available` and `swap.used` are distinct system gauges; the
        // stored metric only carries the unit, so keep their canonical name.
        let canonical = match text {
            "mem.available" | "swap.used" | "mem.used" => text.to_owned(),
            _ => metric.system_name().to_owned(),
        };
        return Some(Subject {
            target: Target::System,
            metric,
            text: canonical,
        });
    }
    let (raw_target, raw_metric) = text.rsplit_once(' ')?;
    // Per-process network and GPU are not sampled anywhere yet; say so at load
    // time instead of leaving a rule that can never fire.
    if !matches!(
        raw_metric.trim(),
        "cpu"
            | "cpu.time"
            | "mem"
            | "mem.virtual"
            | "disk.read"
            | "disk.write"
            | "threads"
            | "handles"
            | "age"
    ) {
        return None;
    }
    let target = parse_target(raw_target)?;
    let metric = Metric::parse(raw_metric)?;
    let prefix = match &target {
        Target::Pid(pid, Some(start)) => format!("pid:{pid}@{start}"),
        Target::Pid(pid, None) => format!("pid:{pid}"),
        Target::Name(name) => format!("proc:{name}"),
        Target::System => return None,
    };
    Some(Subject {
        target,
        metric,
        text: format!("{prefix} {}", metric.process_name()),
    })
}

/// Parse `alerts.cfg`: `name: subject > value [for 30s] [every 2m]`.
/// One year is enough for any sane sustain/cooldown; rejecting larger values
/// keeps `u64 -> i64` casts in `evaluate` from overflowing into negatives.
const MAX_DURATION_SECS: u64 = 24 * 3600;

pub fn parse(text: &str) -> Result<Vec<Rule>, String> {
    let mut rules = Vec::new();
    let mut names = HashSet::new();
    for (line_no, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let error = |msg: &str| format!("alerts.cfg line {}: {msg}", line_no + 1);
        let (name, rest) = line
            .split_once(':')
            .ok_or_else(|| error("expected name: rule"))?;
        let raw_name = name.trim();
        if raw_name.contains(':') || raw_name.contains('|') {
            return Err(error("rule name must not contain ':' or '|'"));
        }
        let name = crate::model::sanitize(raw_name, 64);
        if name.is_empty() {
            return Err(error("empty rule name"));
        }
        if !names.insert(name.clone()) {
            return Err(error("duplicate rule name"));
        }
        let (rest, paused) = match rest.trim().strip_suffix(" paused") {
            Some(stripped) => (stripped.trim_end(), true),
            None => (rest.trim(), false),
        };
        let (condition, cooldown) = split_clause(rest, " every ");
        let (condition, sustain) = split_clause(condition, " for ");
        let cooldown_secs = match cooldown {
            Some(text) => {
                parse_duration(text).ok_or_else(|| error("bad cooldown (use 30s, 2m or 1h)"))?
            }
            None => 60,
        };
        let cooldown_secs = if cooldown_secs == 0 || cooldown_secs > MAX_DURATION_SECS {
            return Err(error("cooldown must be between 1s and 24h"));
        } else {
            cooldown_secs
        };
        let sustain_secs = match sustain {
            Some(text) => {
                parse_duration(text).ok_or_else(|| error("bad duration (use 30s, 2m or 1h)"))?
            }
            None => 0,
        };
        if sustain_secs > MAX_DURATION_SECS {
            return Err(error("sustain must be at most 24h"));
        }
        let (op, value) = if let Some((left, right)) = condition.split_once(" > ") {
            (Op::Greater, (left.trim(), right.trim()))
        } else if let Some((left, right)) = condition.split_once(" < ") {
            (Op::Less, (left.trim(), right.trim()))
        } else {
            return Err(error("expected > or <"));
        };
        let parsed = parse_subject(value.0).ok_or_else(|| error("unknown subject"))?;
        if matches!(parsed.target, Target::Pid(_, Some(start)) if start <= 0) {
            return Err(error(
                "start tick must be positive (start time unavailable)",
            ));
        }
        let threshold = parse_size(value.1).ok_or_else(|| error("bad threshold"))?;
        if threshold < 0.0 {
            return Err(error("threshold must not be negative"));
        }
        rules.push(Rule {
            name,
            subject: parsed.text.clone(),
            parsed,
            op,
            threshold,
            sustain_secs,
            cooldown_secs,
            paused,
        });
    }
    Ok(rules)
}

/// A value that `parse_size` can read back exactly.
fn compact_value(metric: Metric, value: f64) -> String {
    match metric.unit() {
        Unit::Bytes | Unit::Rate => {
            // `parse_size` reads k/m/g suffixes only; a `/s` suffix here would
            // make the rewritten rule unloadable. Rates use the same suffixes.
            let (scale, unit) = if value >= 1_073_741_824.0 {
                (1_073_741_824.0, "g")
            } else if value >= 1_048_576.0 {
                (1_048_576.0, "m")
            } else if value >= 1024.0 {
                (1024.0, "k")
            } else {
                (1.0, "")
            };
            if unit.is_empty() {
                // `as u64` silently truncated sub-unit thresholds such as `1.5` to `1`.
                if value.fract() == 0.0 {
                    format!("{}", value as u64)
                } else {
                    format!("{value}")
                }
            } else if (value / scale).fract() == 0.0 {
                format!("{}{}", (value / scale) as u64, unit)
            } else {
                // Keep the exact byte/rate value; a suffix would round the threshold.
                format!("{value}")
            }
        }
        _ if value.fract() == 0.0 => format!("{}", value as u64),
        _ => format!("{value}"),
    }
}

/// Serialise one rule back into the `alerts.cfg` grammar.
pub fn format_rule(rule: &Rule) -> String {
    let mut line = format!(
        "{}: {} {} {}",
        rule.name,
        rule.subject,
        rule.op,
        compact_value(rule.parsed.metric, rule.threshold)
    );
    if rule.sustain_secs > 0 {
        line.push_str(&format!(" for {}s", rule.sustain_secs));
    }
    if rule.cooldown_secs != 60 {
        line.push_str(&format!(" every {}s", rule.cooldown_secs));
    }
    if rule.paused {
        line.push_str(" paused");
    }
    line
}

/// Format a number in the unit its metric uses, for messages and config files.
pub fn format_value(metric: Metric, value: f64) -> String {
    match metric.unit() {
        Unit::Percent => format!("{value:.1}%"),
        Unit::Bytes => {
            if value >= 1_073_741_824.0 {
                format!("{:.1} GiB", value / 1_073_741_824.0)
            } else if value >= 1_048_576.0 {
                format!("{:.1} MiB", value / 1_048_576.0)
            } else if value >= 1024.0 {
                format!("{:.1} KiB", value / 1024.0)
            } else {
                format!("{value:.0} B")
            }
        }
        Unit::Rate => {
            if value >= 1_048_576.0 {
                format!("{:.1} MiB/s", value / 1_048_576.0)
            } else if value >= 1024.0 {
                format!("{:.1} KiB/s", value / 1024.0)
            } else {
                format!("{value:.0} B/s")
            }
        }
        Unit::Seconds => format!("{value:.1}s"),
        Unit::Count => format!("{value:.0}"),
    }
}

fn system_value(snapshot: &Snapshot, metric: Metric) -> Option<(f64, Option<u32>, Option<i64>)> {
    let value = match metric {
        Metric::CpuPct => snapshot.system.cpu_total.value().map(f64::from),
        Metric::Mem => snapshot.system.mem_used.value().map(|v| v as f64),
        Metric::MemAvailable => snapshot.system.mem_available.value().map(|v| v as f64),
        Metric::SwapUsed => snapshot.system.swap_used.value().map(|v| v as f64),
        Metric::DiskRead => snapshot.system.disk_read_bps.value(),
        Metric::DiskWrite => snapshot.system.disk_write_bps.value(),
        Metric::NetRx => snapshot.system.net_rx_bps.value(),
        Metric::NetTx => snapshot.system.net_tx_bps.value(),
        // These gauges exist in the model but have no system-level slot; never
        // pretend a zero when the capability was not sampled.
        Metric::MemVirtual | Metric::CpuTime | Metric::Threads | Metric::Handles | Metric::Age => {
            None
        }
        Metric::Gpu => None,
    }?;
    Some((value, None, None))
}

fn process_metric(p: &ProcessRecord, metric: Metric) -> Option<f64> {
    Some(match metric {
        Metric::CpuPct => p.cpu_pct.value()? as f64,
        Metric::CpuTime => p.cpu_time.value()?,
        Metric::Mem => p.mem.value()? as f64,
        Metric::MemVirtual => p.mem_virtual.value()? as f64,
        Metric::DiskRead => p.disk_read_bps.value()?,
        Metric::DiskWrite => p.disk_write_bps.value()?,
        Metric::Threads => p.threads.value()? as f64,
        Metric::Handles => p.handles.value()? as f64,
        Metric::Age => p.age_secs.value()?,
        // Per-process network and GPU are not sampled anywhere yet.
        Metric::NetRx | Metric::NetTx | Metric::Gpu | Metric::MemAvailable | Metric::SwapUsed => {
            return None
        }
    })
}

fn process_value(
    snapshot: &Snapshot,
    target: &Target,
    metric: Metric,
) -> Option<(f64, Option<u32>, Option<i64>)> {
    let process = match target {
        Target::System => return system_value(snapshot, metric),
        Target::Pid(pid, start) => snapshot
            .processes
            .iter()
            .find(|p| p.id.pid == *pid && start.is_none_or(|expected| p.id.start == expected))?,
        Target::Name(name) => {
            // Prefer an exact name, then an extension-less match, then a stable
            // substring match with the lowest PID so the choice is deterministic.
            let needle = name.to_ascii_lowercase();
            let strip = |s: &str| {
                s.to_ascii_lowercase()
                    .strip_suffix(".exe")
                    .unwrap_or(&s.to_ascii_lowercase())
                    .to_owned()
            };
            snapshot
                .processes
                .iter()
                .find(|p| strip(&p.name) == strip(name))
                .or_else(|| {
                    snapshot
                        .processes
                        .iter()
                        .filter(|p| strip(&p.name).contains(&strip(&needle)))
                        .min_by_key(|p| p.id.pid)
                })?
        }
    };
    Some((
        process_metric(process, metric)?,
        Some(process.id.pid),
        Some(process.id.start),
    ))
}

fn holds(rule: &Rule, value: f64) -> bool {
    match rule.op {
        Op::Greater => value > rule.threshold,
        Op::Less => value < rule.threshold,
    }
}

/// One-shot checks (`manager alerts check`) have only a single snapshot. Prime the
/// sustain timers so they evaluate as though the condition has already held long
/// enough. Live GUI evaluation must not call this.
impl AlertState {
    pub fn prime(&mut self, rules: &[Rule], wall: i64) {
        for rule in rules {
            self.since.insert(
                rule_key(rule),
                wall.saturating_sub(rule.sustain_secs as i64 + 1),
            );
        }
    }
}

impl AlertState {
    /// Drop state for rules that no longer exist, and forget timing for one
    /// rule that was just edited so other rules keep their cooldowns.
    pub fn forget(&mut self, names: &[String]) {
        for name in names {
            self.since.remove(name);
            self.last_fired.remove(name);
            self.seen.remove(name);
            self.seen_starts.remove(name);
            self.cancelled.remove(name);
        }
    }
}

/// A pinned rule whose process was seen and then disappeared is cancelled: a
/// (pid, start) pair cannot legitimately return. Never-seen rules stay dormant
/// (the process may simply not have started yet). Returns names to retire.
pub fn expire(snapshot: &Snapshot, rules: &[Rule], state: &mut AlertState) -> Vec<String> {
    let mut retired = Vec::new();
    for rule in rules {
        let key = rule_key(rule);
        if rule.paused || state.cancelled.contains(&key) {
            state.since.remove(&key);
            continue;
        }
        match rule.parsed.target {
            Target::Pid(pid, Some(start)) => {
                let present = snapshot
                    .processes
                    .iter()
                    .any(|p| p.id.pid == pid && p.id.start == start);
                if present {
                    state.seen.insert(key);
                } else if state.seen.remove(&key) {
                    state.cancelled.insert(key.clone());
                    state.since.remove(&key);
                    state.last_fired.remove(&key);
                    retired.push(rule.name.clone());
                }
            }
            Target::Pid(pid, None) => {
                // An unpinned rule must not silently retarget when the OS
                // reuses the PID for a different process.
                if let Some(process) = snapshot.processes.iter().find(|p| p.id.pid == pid) {
                    match state.seen_starts.get(&key) {
                        Some(seen) if *seen != process.id.start => {
                            state.cancelled.insert(key.clone());
                            state.since.remove(&key);
                            state.last_fired.remove(&key);
                            retired.push(rule.name.clone());
                        }
                        None => {
                            state.seen_starts.insert(key.clone(), process.id.start);
                        }
                        _ => {}
                    }
                }
            }
            Target::Name(_) | Target::System => {}
        }
    }
    retired
}

/// True when this rule targets a PID without a start-time pin. Such rules can
/// retarget after PID reuse; the CLI refuses to create them.
pub fn is_unpinned(rule: &Rule) -> bool {
    matches!(rule.parsed.target, Target::Pid(_, None))
}

/// Evaluate rules. A rule must hold for `sustain_secs` before firing and then rests for
/// `cooldown_secs`. Missing data never fires. Only call this when a new snapshot is adopted.
pub fn evaluate(snapshot: &Snapshot, rules: &[Rule], state: &mut AlertState) -> Vec<Fired> {
    let now = snapshot.taken_at_wall;
    let active: HashSet<String> = rules.iter().map(rule_key).collect();
    state.since.retain(|key, _| active.contains(key));
    state.last_fired.retain(|key, _| active.contains(key));
    state.seen.retain(|key| active.contains(key));
    state.seen_starts.retain(|key, _| active.contains(key));
    state.cancelled.retain(|key| active.contains(key));
    let mut fired = Vec::new();
    for rule in rules {
        let key = rule_key(rule);
        if rule.paused || state.cancelled.contains(&key) {
            continue;
        }
        let Some((value, pid, start)) =
            process_value(snapshot, &rule.parsed.target, rule.parsed.metric)
        else {
            state.since.remove(&key);
            continue;
        };
        if !holds(rule, value) {
            state.since.remove(&key);
            continue;
        }
        let mut since = *state.since.entry(key.clone()).or_insert(now);
        // A backwards wall-clock step must not freeze alerts until time catches up.
        if now < since {
            since = now;
            state.since.insert(key.clone(), now);
        }
        if now.saturating_sub(since) < rule.sustain_secs as i64 {
            continue;
        }
        let cooldown_ok = match state.last_fired.get(&key) {
            Some(last) if now < *last => {
                state.last_fired.remove(&key);
                true
            }
            Some(last) => now.saturating_sub(*last) >= rule.cooldown_secs as i64,
            None => true,
        };
        if !cooldown_ok {
            continue;
        }
        state.last_fired.insert(key, now);
        let shown = format_value(rule.parsed.metric, value);
        let limit = format_value(rule.parsed.metric, rule.threshold);
        fired.push(Fired {
            name: rule.name.clone(),
            subject: rule.subject.clone(),
            value,
            op: rule.op,
            threshold: rule.threshold,
            pid,
            start,
            message: format!(
                "{}: {} {} {} (now {})",
                rule.name, rule.subject, rule.op, limit, shown
            ),
        });
    }
    fired
}

/// Best-effort native notification. Windows draws our own custom-rendered popup;
/// the text is sanitized and bounded before it leaves this function. Returns a
/// short delivery label so callers can report the truth to agents.
pub fn notify(message: &str) -> &'static str {
    crate::platform::notify(message)
}

/// Load `alerts.cfg` from a config folder. An absent file means no rules; an
/// invalid file is an error so the GUI can show it rather than silently ignoring it.
pub fn load_in(dir: Option<std::path::PathBuf>) -> Result<Vec<Rule>, String> {
    let path = io::config_dir(dir).join("alerts.cfg");
    match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn alerts_path(dir: Option<std::path::PathBuf>) -> std::path::PathBuf {
    io::config_dir(dir).join("alerts.cfg")
}

fn rule_name_of(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    trimmed.split_once(':').map(|(name, _)| name.trim())
}

fn write_rules(path: &std::path::Path, lines: Vec<String>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut text = lines.join("\n");
    if !text.ends_with('\n') {
        text.push('\n');
    }
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Add or replace one rule while preserving every comment and hand-written line.
pub fn upsert_in(dir: Option<std::path::PathBuf>, rule: &Rule) -> Result<(), String> {
    let path = alerts_path(dir);
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|line| rule_name_of(line) != Some(rule.name.as_str()))
        .map(str::to_owned)
        .collect();
    if lines.is_empty() {
        lines.push("# manager threshold rules".to_owned());
        lines.push("# name: subject > value [for 30s] [every 2m]".to_owned());
    }
    lines.push(format_rule(rule));
    write_rules(&path, lines)
}

/// Remove rules by name without touching comments or other lines.
pub fn remove_in(dir: Option<std::path::PathBuf>, names: &[String]) -> Result<(), String> {
    let path = alerts_path(dir);
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let lines: Vec<String> = existing
        .lines()
        .filter(|line| {
            rule_name_of(line).is_none_or(|name| !names.iter().any(|wanted| wanted == name))
        })
        .map(str::to_owned)
        .collect();
    write_rules(&path, lines)
}

/// Full rewrite, kept for tests and for callers that intentionally canonicalise.
pub fn save_in(dir: Option<std::path::PathBuf>, rules: &[Rule]) -> Result<(), String> {
    let path = alerts_path(dir);
    let mut lines = vec![
        "# manager threshold rules".to_owned(),
        "# name: subject > value [for 30s] [every 2m]".to_owned(),
    ];
    lines.extend(rules.iter().map(format_rule));
    write_rules(&path, lines)
}

/// True when this subject can produce a value today. Used by the CLI to explain
/// why a rule will not fire rather than accepting it silently.
pub fn supported(subject: &str) -> bool {
    parse_subject(subject).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Metric as ModelMetric, Unavailable};
    use crate::sys::make_source;

    fn snapshot() -> Snapshot {
        make_source("fake:steady").unwrap().sample().unwrap()
    }

    #[test]
    fn rules_parse_and_reject_garbage() {
        let rules =
            parse("# optional\ncpu_high: cpu.total > 90 for 30s\nmem_low: mem.available < 1g\n")
                .unwrap();
        assert_eq!(rules[0].sustain_secs, 30);
        assert_eq!(rules[0].cooldown_secs, 60);
        assert_eq!(rules[1].threshold, 1_073_741_824.0);
        assert_eq!(rules[1].parsed.metric, Metric::MemAvailable);
        assert!(parse("no colon here\n").is_err());
        assert!(parse("x: cpu.total = 5\n").is_err());
        assert!(parse("x: bogus > 5\n").is_err());
        assert!(parse("x: proc:chrome gpu > 50\n").is_err());
        assert!(parse("x: proc:chrome net.rx > 1m\n").is_err());
        assert!(parse("x: mem.virtual > 1g\n").is_err());
        assert!(parse("x: cpu.total > nope\n").is_err());
        assert_eq!(parse("x: cpu.total > 90%\n").unwrap()[0].threshold, 90.0);
        assert!(parse("x: cpu.total > 5 for someday\n").is_err());
    }

    #[test]
    fn sustained_and_cooldown_are_honoured() {
        let mut snap = snapshot();
        snap.system.cpu_total = ModelMetric::Value(95.0);
        snap.taken_at_wall = 100;
        let rules = parse("hot: cpu.total > 90 for 10s every 60s\n").unwrap();
        let mut state = AlertState::default();
        assert!(evaluate(&snap, &rules, &mut state).is_empty());
        snap.taken_at_wall = 111;
        assert_eq!(evaluate(&snap, &rules, &mut state).len(), 1);
        snap.taken_at_wall = 120;
        assert!(evaluate(&snap, &rules, &mut state).is_empty());
        snap.taken_at_wall = 172;
        assert_eq!(evaluate(&snap, &rules, &mut state).len(), 1);
    }

    #[test]
    fn prime_lets_a_one_shot_check_fire_a_sustained_rule() {
        let mut snap = snapshot();
        snap.system.cpu_total = ModelMetric::Value(95.0);
        let rules = parse("hot: cpu.total > 90 for 30s\n").unwrap();
        let mut state = AlertState::default();
        assert!(evaluate(&snap, &rules, &mut state).is_empty());
        state.prime(&rules, snap.taken_at_wall);
        assert_eq!(evaluate(&snap, &rules, &mut state).len(), 1);
    }

    #[test]
    fn configurable_cooldown_and_under_operator() {
        let mut snap = snapshot();
        snap.system.mem_available = ModelMetric::Value(512);
        snap.taken_at_wall = 100;
        let rules = parse("low: mem.available < 1k every 5s\n").unwrap();
        let mut state = AlertState::default();
        assert_eq!(evaluate(&snap, &rules, &mut state).len(), 1);
        snap.taken_at_wall = 104;
        assert!(evaluate(&snap, &rules, &mut state).is_empty());
        snap.taken_at_wall = 106;
        assert_eq!(evaluate(&snap, &rules, &mut state).len(), 1);
    }

    #[test]
    fn unavailable_metrics_never_fire() {
        let mut snap = snapshot();
        snap.system.mem_available = ModelMetric::Unavailable(Unavailable::AccessDenied);
        let rules = parse("low: mem.available < 1g\n").unwrap();
        let mut state = AlertState::default();
        assert!(evaluate(&snap, &rules, &mut state).is_empty());
    }

    #[test]
    fn per_process_rules_fire_with_identity_and_real_value() {
        let mut snap = snapshot();
        let p = snap.processes.iter_mut().find(|p| p.id.pid == 100).unwrap();
        p.mem = ModelMetric::Value(6 * 1024 * 1024 * 1024);
        p.disk_read_bps = ModelMetric::Value(20.0 * 1024.0 * 1024.0);
        let rules =
            parse("browser_mem: proc:browser mem > 4g\nbrowser_io: pid:100 disk.read > 10m\n")
                .unwrap();
        let fired = evaluate(&snap, &rules, &mut AlertState::default());
        eprintln!(
            "DEBUG fired: {:?}",
            fired.iter().map(|f| &f.message).collect::<Vec<_>>()
        );
        assert_eq!(fired.len(), 2);
        assert_eq!(fired[0].pid, Some(100));
        assert_eq!(fired[0].start, Some(2000));
        assert!(fired[0].message.contains("6.0 GiB"), "{}", fired[0].message);
        assert!(fired[1].message.contains("MiB/s"), "{}", fired[1].message);
    }

    #[test]
    fn pid_rules_pinned_to_start_survive_reuse() {
        let mut snap = snapshot();
        let p = snap.processes.iter_mut().find(|p| p.id.pid == 100).unwrap();
        p.mem = ModelMetric::Value(6 * 1024 * 1024 * 1024);
        let rules = parse("old: pid:100@1 mem > 4g\n").unwrap();
        assert!(evaluate(&snap, &rules, &mut AlertState::default()).is_empty());
        let rules = parse("new: pid:100@2000 mem > 4g\n").unwrap();
        assert_eq!(evaluate(&snap, &rules, &mut AlertState::default()).len(), 1);
    }

    #[test]
    fn missing_process_does_not_fire() {
        let snap = snapshot();
        let rules = parse("gone: proc:not-installed cpu > 1\n").unwrap();
        assert!(evaluate(&snap, &rules, &mut AlertState::default()).is_empty());
    }

    #[test]
    fn format_rule_keeps_fractional_thresholds() {
        let rules =
            parse("fine: cpu.total > 1.5\nrate: disk.read > 2048.5\nscaled: mem.used > 1.5k\n")
                .unwrap();
        let text: String = rules.iter().map(format_rule).collect::<Vec<_>>().join("\n");
        let reparsed = parse(&text).unwrap();
        assert_eq!(
            reparsed, rules,
            "rewriting alerts.cfg changed a threshold: {text}"
        );
    }

    #[test]
    fn rules_round_trip_through_the_config_grammar() {
        let rules =
            parse("hot: cpu.total > 90 for 30s every 5m\nmem: proc:browser.exe mem < 500m\n")
                .unwrap();
        let text: String = rules.iter().map(format_rule).collect::<Vec<_>>().join("\n");
        let reparsed = parse(&text).unwrap();
        assert_eq!(reparsed, rules);
    }

    #[test]
    fn format_rule_round_trips_every_supported_metric() {
        // A rewritten alerts.cfg must still load. Rate metrics used to gain a
        // "/s" suffix that parse_size could not read back.
        let subjects = [
            ("cpu.total", "90"),
            ("mem.used", "12g"),
            ("mem.available", "1g"),
            ("swap.used", "1g"),
            ("disk.read", "10m"),
            ("disk.write", "10m"),
            ("net.rx", "10m"),
            ("net.tx", "10m"),
            ("pid:100@2000 cpu", "80"),
            ("pid:100@2000 mem", "500m"),
            ("pid:100@2000 disk.read", "10m"),
            ("proc:browser threads", "1000"),
            ("proc:browser age", "3600"),
        ];
        for (subject, value) in subjects {
            let line = format!("probe: {subject} > {value}");
            let rules = parse(&line).unwrap_or_else(|e| panic!("{line}: {e}"));
            let rewritten = format_rule(&rules[0]);
            let reparsed = parse(&rewritten).unwrap_or_else(|e| panic!("{rewritten}: {e}"));
            assert_eq!(reparsed[0].threshold, rules[0].threshold, "{rewritten}");
            assert_eq!(reparsed[0].subject, rules[0].subject, "{rewritten}");
        }
    }

    #[test]
    fn invalid_rules_are_rejected_with_clear_errors() {
        assert!(parse("x: cpu.total > -5\n").is_err());
        assert!(parse("x: cpu.total > 1 for 999999999h\n").is_err());
        assert!(parse("x: cpu.total > 1 every 0s\n").is_err());
        assert!(parse("dup: cpu.total > 1\ndup: mem.used > 1\n").is_err());
        assert!(parse("a:b: cpu.total > 1\n").is_err());
        assert!(parse("x: pid:100@0 cpu > 1\n").is_err());
        assert!(parse("x: pid:100@99999999999999999999 cpu > 1\n").is_err());
    }

    #[test]
    fn paused_rules_never_fire_and_round_trip() {
        let mut snap = snapshot();
        snap.system.cpu_total = ModelMetric::Value(95.0);
        let rules = parse("off: cpu.total > 90 paused\n").unwrap();
        assert!(rules[0].paused);
        let mut state = AlertState::default();
        state.prime(&rules, snap.taken_at_wall);
        assert!(evaluate(&snap, &rules, &mut state).is_empty());
        let line = format_rule(&rules[0]);
        assert!(line.ends_with(" paused"), "{line}");
        assert!(parse(&line).unwrap()[0].paused);
        // Resuming makes it fire again.
        let mut resumed = rules[0].clone();
        resumed.paused = false;
        assert_eq!(
            evaluate(&snap, &[resumed], &mut AlertState::default()).len(),
            1
        );
    }

    #[test]
    fn paused_rules_are_not_retired_on_process_exit() {
        let mut snap = snapshot();
        let rules = parse("off: pid:100@2000 cpu > 1 paused\n").unwrap();
        let mut state = AlertState::default();
        assert!(expire(&snap, &rules, &mut state).is_empty());
        snap.processes.retain(|p| p.id.pid != 100);
        assert!(expire(&snap, &rules, &mut state).is_empty());
    }

    #[test]
    fn pinned_rules_are_cancelled_when_the_process_exits() {
        let mut snap = snapshot();
        let p = snap.processes.iter_mut().find(|p| p.id.pid == 100).unwrap();
        p.cpu_pct = ModelMetric::Value(95.0);
        let rules = parse("pinned: pid:100@2000 cpu > 1\n").unwrap();
        let mut state = AlertState::default();
        state.prime(&rules, snap.taken_at_wall);
        assert!(expire(&snap, &rules, &mut state).is_empty());
        assert_eq!(evaluate(&snap, &rules, &mut state).len(), 1);
        snap.processes.retain(|p| p.id.pid != 100);
        assert_eq!(expire(&snap, &rules, &mut state), vec!["pinned"]);
        // Even if the identical identity reappears (fake clocks can do this),
        // a cancelled rule stays retired.
        snap.processes.push({
            let mut p = crate::model::ProcessRecord::new(100, 2000, "browser");
            p.cpu_pct = ModelMetric::Value(95.0);
            p
        });
        assert!(evaluate(&snap, &rules, &mut state).is_empty());
    }

    #[test]
    fn unpinned_rules_cancel_on_pid_reuse() {
        let mut snap = snapshot();
        let p = snap.processes.iter_mut().find(|p| p.id.pid == 100).unwrap();
        p.cpu_pct = ModelMetric::Value(95.0);
        let rules = parse("loose: pid:100 cpu > 1\n").unwrap();
        let mut state = AlertState::default();
        state.prime(&rules, snap.taken_at_wall);
        assert!(expire(&snap, &rules, &mut state).is_empty());
        snap.processes
            .iter_mut()
            .find(|p| p.id.pid == 100)
            .unwrap()
            .id
            .start = 9999;
        assert_eq!(expire(&snap, &rules, &mut state), vec!["loose"]);
        assert!(evaluate(&snap, &rules, &mut state).is_empty());
    }

    #[test]
    fn a_backwards_clock_does_not_freeze_alerts() {
        let mut snap = snapshot();
        snap.system.cpu_total = ModelMetric::Value(95.0);
        snap.taken_at_wall = 100;
        let rules = parse("hot: cpu.total > 90\n").unwrap();
        let mut state = AlertState::default();
        assert_eq!(evaluate(&snap, &rules, &mut state).len(), 1);
        snap.taken_at_wall = 50;
        assert_eq!(evaluate(&snap, &rules, &mut state).len(), 1);
    }

    #[test]
    fn name_rules_are_dormant_then_rearm() {
        let mut snap = snapshot();
        snap.processes.retain(|p| p.id.pid != 100);
        let rules = parse("named: proc:not-installed mem > 1\n").unwrap();
        let mut state = AlertState::default();
        state.prime(&rules, snap.taken_at_wall);
        assert!(evaluate(&snap, &rules, &mut state).is_empty());
        snap.processes.push({
            let mut p = crate::model::ProcessRecord::new(100, 2000, "not-installed");
            p.mem = ModelMetric::Value(500 * 1024 * 1024);
            p
        });
        assert_eq!(evaluate(&snap, &rules, &mut state).len(), 1);
    }

    #[test]
    fn message_text_is_bounded_and_plain() {
        let text = "\u{202e}hi\u{1b}[31m";
        assert_eq!(crate::model::sanitize(text, 512), "?hi?[31m");
    }
}
