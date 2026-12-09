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
use std::collections::HashMap;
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

#[derive(Default)]
pub struct AlertState {
    since: HashMap<String, i64>,
    last_fired: HashMap<String, i64>,
}

fn rule_key(rule: &Rule) -> String {
    format!("{}|{}", rule.name, rule.subject)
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
        return Some(Target::Pid(pid.parse().ok()?, Some(start.parse().ok()?)));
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
pub fn parse(text: &str) -> Result<Vec<Rule>, String> {
    let mut rules = Vec::new();
    for (line_no, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let error = |msg: &str| format!("alerts.cfg line {}: {msg}", line_no + 1);
        let (name, rest) = line
            .split_once(':')
            .ok_or_else(|| error("expected name: rule"))?;
        let name = crate::model::sanitize(name.trim(), 64);
        if name.is_empty() {
            return Err(error("empty rule name"));
        }
        let (condition, cooldown) = split_clause(rest, " every ");
        let (condition, sustain) = split_clause(condition, " for ");
        let cooldown_secs = match cooldown {
            Some(text) => {
                parse_duration(text).ok_or_else(|| error("bad cooldown (use 30s, 2m or 1h)"))?
            }
            None => 60,
        };
        let sustain_secs = match sustain {
            Some(text) => {
                parse_duration(text).ok_or_else(|| error("bad duration (use 30s, 2m or 1h)"))?
            }
            None => 0,
        };
        let (op, value) = if let Some((left, right)) = condition.split_once(" > ") {
            (Op::Greater, (left.trim(), right.trim()))
        } else if let Some((left, right)) = condition.split_once(" < ") {
            (Op::Less, (left.trim(), right.trim()))
        } else {
            return Err(error("expected > or <"));
        };
        let parsed = parse_subject(value.0).ok_or_else(|| error("unknown subject"))?;
        let threshold = parse_size(value.1).ok_or_else(|| error("bad threshold"))?;
        rules.push(Rule {
            name,
            subject: parsed.text.clone(),
            parsed,
            op,
            threshold,
            sustain_secs,
            cooldown_secs,
        });
    }
    Ok(rules)
}

/// A value that `parse_size` can read back exactly.
fn compact_value(metric: Metric, value: f64) -> String {
    match metric.unit() {
        Unit::Bytes | Unit::Rate => {
            let suffix = if metric.unit() == Unit::Rate {
                "/s"
            } else {
                ""
            };
            let (scale, unit) = if value >= 1_073_741_824.0 {
                (1_073_741_824.0, "g")
            } else if value >= 1_048_576.0 {
                (1_048_576.0, "m")
            } else if value >= 1024.0 {
                (1024.0, "k")
            } else {
                (1.0, "")
            };
            if unit.is_empty() || (value / scale).fract() == 0.0 {
                format!("{}{}{}", (value / scale) as u64, unit, suffix)
            } else {
                format!("{value:.0}")
            }
        }
        _ => format!("{value:.0}"),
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

/// Evaluate rules. A rule must hold for `sustain_secs` before firing and then rests for
/// `cooldown_secs`. Missing data never fires. Only call this when a new snapshot is adopted.
pub fn evaluate(snapshot: &Snapshot, rules: &[Rule], state: &mut AlertState) -> Vec<Fired> {
    let now = snapshot.taken_at_wall;
    let mut fired = Vec::new();
    for rule in rules {
        let key = rule_key(rule);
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
        let since = *state.since.entry(key.clone()).or_insert(now);
        if now.saturating_sub(since) < rule.sustain_secs as i64 {
            continue;
        }
        if state
            .last_fired
            .get(&key)
            .is_some_and(|last| now.saturating_sub(*last) < rule.cooldown_secs as i64)
        {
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

/// Best-effort native notification. Text is always passed as a separate argument or on stdin,
/// never spliced into a script, and is sanitized before display. Unsupported platforms print
/// to stderr instead. Toast delivery from an unpackaged app is platform-dependent and remains
/// unverified on macOS and Linux (docs/DECISIONS.md).
pub fn notify(message: &str) {
    let safe = crate::model::sanitize(message, 512);
    #[cfg(target_os = "windows")]
    {
        if windows_toast(&safe) {
            return;
        }
    }
    #[cfg(target_os = "linux")]
    {
        if std::process::Command::new("notify-send")
            .arg("manager")
            .arg(&safe)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .is_ok()
        {
            return;
        }
    }
    #[cfg(target_os = "macos")]
    {
        let script =
            "on run argv\n  display notification (item 1 of argv) with title \"manager\"\nend run";
        if std::process::Command::new("osascript")
            .arg("-e")
            .arg(script)
            .arg(&safe)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .is_ok()
        {
            return;
        }
    }
    eprintln!("manager alert: {safe}");
}

#[cfg(target_os = "windows")]
fn windows_toast(message: &str) -> bool {
    use std::io::Write;
    use std::process::{Command, Stdio};

    // The script is a constant. The message arrives on stdin and is XML-escaped
    // inside PowerShell, so a process name can never inject script or XML.
    const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$text = [Console]::In.ReadToEnd()
$type = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]
$template = $type::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText01)
$node = $template.GetElementsByTagName('text').Item(0)
$node.AppendChild($template.CreateTextNode($text)) | Out-Null
$app = '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe'
$notifier = $type::CreateToastNotifier($app)
$notification = New-Object Windows.UI.Notifications.ToastNotification($template)
$notifier.Show($notification)
"#;
    let mut child = match Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            SCRIPT,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return false,
    };
    if let Some(stdin) = child.stdin.as_mut() {
        if stdin.write_all(message.as_bytes()).is_err() {
            return false;
        }
    }
    child.wait().is_ok_and(|status| status.success())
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

/// Replace `alerts.cfg` with the given rules, preserving comments only if the
/// caller includes them (the CLI round-trips through `format_rule`).
pub fn save_in(dir: Option<std::path::PathBuf>, rules: &[Rule]) -> Result<(), String> {
    let path = io::config_dir(dir).join("alerts.cfg");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut text =
        String::from("# manager threshold rules\n# name: subject > value [for 30s] [every 2m]\n");
    for rule in rules {
        text.push_str(&format_rule(rule));
        text.push('\n');
    }
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))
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
    fn rules_round_trip_through_the_config_grammar() {
        let rules =
            parse("hot: cpu.total > 90 for 30s every 5m\nmem: proc:browser.exe mem < 500m\n")
                .unwrap();
        let text: String = rules.iter().map(format_rule).collect::<Vec<_>>().join("\n");
        let reparsed = parse(&text).unwrap();
        assert_eq!(reparsed, rules);
    }

    #[test]
    fn message_text_is_bounded_and_plain() {
        let text = "\u{202e}hi\u{1b}[31m";
        assert_eq!(crate::model::sanitize(text, 512), "?hi?[31m");
    }
}
