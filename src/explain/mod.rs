//! Pure explanation functions over a `Snapshot`. No OS calls, no guesses presented as facts.
//! Every answer carries a confidence label.

use crate::model::{
    sanitize, CpuLedger, Metric, ProcessId, ProcessRecord, ProcessState, Snapshot, Unavailable,
};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Confidence {
    Confirmed,
    Likely,
    Unknown,
}

impl fmt::Display for Confidence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}",
            match self {
                Self::Confirmed => "confirmed",
                Self::Likely => "likely",
                Self::Unknown => "unknown",
            }
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExplainLine {
    pub text: String,
    pub confidence: Confidence,
}

impl ExplainLine {
    fn new(confidence: Confidence, text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            confidence,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AncestryStep {
    pub id: ProcessId,
    pub name: String,
    pub relation: String,
    pub confidence: Confidence,
}

/// Walk parent links, accepting a parent only when its start time is earlier than the child's.
/// A PID can be recycled: a parent PID with a younger start time is not the real parent.
pub fn ancestry(snapshot: &Snapshot, id: ProcessId) -> Vec<AncestryStep> {
    let mut out = Vec::new();
    let mut current = id;
    let mut seen = vec![id];
    while let Some(process) = snapshot.find(&current) {
        let Some(parent_pid) = process.parent_pid else {
            out.push(AncestryStep {
                id: current,
                name: process.display_name(),
                relation: "root of the known tree".into(),
                confidence: Confidence::Confirmed,
            });
            break;
        };
        let Some(parent) = snapshot.find_pid(parent_pid) else {
            out.push(AncestryStep {
                id: current,
                name: process.display_name(),
                relation: format!("parent pid {parent_pid} has exited or is hidden"),
                confidence: Confidence::Unknown,
            });
            break;
        };
        // A start time of 0 means the OS refused to tell us. Never claim a recycled PID
        // from an unknown start time: that would be a false verdict.
        if parent.start <= 0 || process.start <= 0 {
            out.push(AncestryStep {
                id: current,
                name: process.display_name(),
                relation: format!(
                    "reported parent pid {parent_pid} — start time unavailable, ancestry unverified"
                ),
                confidence: Confidence::Unknown,
            });
            break;
        }
        if parent.start >= process.start || seen.contains(&parent.id) {
            out.push(AncestryStep {
                id: current,
                name: process.display_name(),
                relation: format!("reported parent pid {parent_pid} was recycled or forms a cycle"),
                confidence: Confidence::Confirmed,
            });
            break;
        }
        out.push(AncestryStep {
            id: current,
            name: process.display_name(),
            relation: format!("child of {}", sanitize(&parent.name, 128)),
            confidence: Confidence::Confirmed,
        });
        seen.push(parent.id);
        current = parent.id;
    }
    out
}

/// "Why is this running?" — facts from the snapshot, never a verdict.
pub fn why_running(snapshot: &Snapshot, id: ProcessId) -> Vec<ExplainLine> {
    let Some(process) = snapshot.find(&id) else {
        return vec![ExplainLine::new(
            Confidence::Unknown,
            "that process is no longer in the snapshot",
        )];
    };
    let mut lines = Vec::new();
    for step in ancestry(snapshot, id) {
        lines.push(ExplainLine::new(
            step.confidence,
            format!("{} — {}", step.name, step.relation),
        ));
    }
    match &process.path {
        Metric::Value(path) => lines.push(ExplainLine::new(
            Confidence::Confirmed,
            format!("image path: {}", sanitize(path, 200)),
        )),
        Metric::Unavailable(reason) => lines.push(ExplainLine::new(
            Confidence::Unknown,
            format!("image path unavailable ({reason})"),
        )),
    }
    if let Some(family) = &process.app_family {
        lines.push(ExplainLine::new(
            Confidence::Likely,
            format!(
                "grouped with app family '{}' by a path/name heuristic",
                sanitize(family, 64)
            ),
        ));
    }
    if let Metric::Value(user) = &process.user {
        lines.push(ExplainLine::new(
            Confidence::Confirmed,
            format!("running as {}", sanitize(user, 64)),
        ));
    }
    for flag in [
        (process.is_protected, "protected by the OS"),
        (process.is_critical, "critical to the system"),
        (process.is_elevated, "elevated"),
    ] {
        if flag.0 == Metric::Value(true) {
            lines.push(ExplainLine::new(Confidence::Confirmed, flag.1));
        }
    }
    lines
}

/// Rule-driven "Why can't I kill this?" answers. Table-driven and tested on the fake source.
pub fn kill_diagnosis(snapshot: &Snapshot, id: ProcessId) -> Vec<ExplainLine> {
    let Some(p) = snapshot.find(&id) else {
        return vec![ExplainLine::new(
            Confidence::Confirmed,
            "already gone — nothing to end",
        )];
    };
    let mut lines = Vec::new();
    if p.state == ProcessState::Zombie {
        lines.push(ExplainLine::new(
            Confidence::Confirmed,
            format!(
                "already dead; parent pid {:?} has not collected its exit status",
                p.parent_pid
            ),
        ));
    }
    if p.state == ProcessState::DiskWait {
        lines.push(ExplainLine::new(
            Confidence::Likely,
            "uninterruptible I/O wait: signals take effect when the I/O returns",
        ));
    }
    if p.is_protected == Metric::Value(true) {
        lines.push(ExplainLine::new(
            Confidence::Confirmed,
            "protected by the OS: user mode cannot end it, and we ship no kernel driver",
        ));
    }
    if p.is_critical == Metric::Value(true) {
        lines.push(ExplainLine::new(
            Confidence::Confirmed,
            "critical process: ending it would crash or log out the machine; blocked",
        ));
    }
    if p.is_elevated == Metric::Value(true) {
        lines.push(ExplainLine::new(
            Confidence::Likely,
            "elevated process: an elevated relaunch may be needed for access",
        ));
    }
    if lines.is_empty() {
        lines.push(ExplainLine::new(
            Confidence::Unknown,
            "no known blocker in the snapshot; End task asks the process to close first",
        ));
    }
    lines
}

/// Deterministic rules over the current snapshot. No model, no scoring, no scolding: plain
/// statements labelled with how sure we are. An empty or inconclusive snapshot says so.
pub fn why_slow(snapshot: &Snapshot) -> Vec<ExplainLine> {
    let mut lines = Vec::new();
    if let Some(cpu) = snapshot.system.cpu_total.value() {
        if cpu > 80.0 {
            let mut top: Vec<(&ProcessRecord, f32)> = snapshot
                .processes
                .iter()
                .filter_map(|p| p.cpu_pct.value().map(|v| (p, v)))
                .collect();
            top.sort_by(|a, b| b.1.total_cmp(&a.1));
            let names: Vec<String> = top
                .iter()
                .take(3)
                .map(|(p, v)| format!("{} ({v:.0}%)", p.display_name()))
                .collect();
            lines.push(ExplainLine::new(
                Confidence::Confirmed,
                format!(
                    "CPU is near saturation ({cpu:.0}%); busiest: {}",
                    names.join(", ")
                ),
            ));
        }
    }
    match snapshot.system.memory_health {
        crate::model::MemoryHealth::Warning | crate::model::MemoryHealth::Critical => {
            lines.push(ExplainLine::new(
                Confidence::Confirmed,
                format!(
                    "memory pressure is {} by {}; available {}",
                    snapshot.system.memory_health.as_str(),
                    snapshot.system.memory_health_source,
                    snapshot.system.mem_available
                ),
            ));
        }
        _ => {}
    }
    if let Some(swap) = snapshot.system.swap_used.value() {
        if swap > 0 {
            lines.push(ExplainLine::new(
                Confidence::Likely,
                format!("that much swap ({swap} bytes) can make the machine feel slow"),
            ));
        }
    }
    if let Some(ledger) = snapshot.ledger.unattributed.value() {
        if ledger > 10.0 {
            lines.push(ExplainLine::new(
                Confidence::Likely,
                format!("{ledger:.0}% of CPU is not attributed to a visible process (kernel, interrupts or short-lived work)"),
            ));
        }
    }
    if lines.is_empty() {
        lines.push(ExplainLine::new(
            Confidence::Unknown,
            "no single cause is visible in this snapshot; try a longer history window",
        ));
    }
    lines
}

/// Load `known.txt`: `name | expected path hint | one-line description | source note`.
pub fn load_glossary(text: &str) -> Vec<(String, String, String, String)> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let mut fields = line.split('|').map(str::trim);
            let name = fields.next()?;
            let _path_hint = fields.next()?;
            let description = fields.next()?;
            let source = fields.next().unwrap_or("unknown source");
            Some((
                name.to_owned(),
                _path_hint.to_owned(),
                description.to_owned(),
                source.to_owned(),
            ))
        })
        .collect()
}

pub fn ledger_lines(ledger: &CpuLedger) -> Vec<String> {
    let line = |label: &str, value: Metric<f32>| match value {
        Metric::Value(v) => format!("{label}: {v:.1}%"),
        Metric::Unavailable(Unavailable::NotYetSampled) => format!("{label}: — (not yet sampled)"),
        Metric::Unavailable(r) => format!("{label}: — ({r})"),
    };
    vec![
        line("busy", ledger.busy),
        line("attributed to processes", ledger.attributed),
        line("unattributed (kernel, IRQ, churn)", ledger.unattributed),
    ]
}

/// A glossary entry is a hint to look, never a safety verdict: process names are spoofable.
pub fn glossary_note(
    process: &ProcessRecord,
    entries: &[(String, String, String, String)],
) -> Option<String> {
    let name = process.name.to_ascii_lowercase();
    entries
        .iter()
        .find(|(known, _, _, _)| known.to_ascii_lowercase() == name)
        .map(|(_, path_hint, description, source)| {
            let path_ok = match &process.path {
                Metric::Value(path) => path
                    .to_ascii_lowercase()
                    .contains(&path_hint.to_ascii_lowercase()),
                Metric::Unavailable(_) => true,
            };
            let caution = if path_ok {
                ""
            } else {
                " — image path differs from the usual location for this name"
            };
            format!("{description} [{source}]{caution}")
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ProcessRecord, Snapshot};

    fn snapshot() -> Snapshot {
        let mut s = Snapshot::empty();
        let mut root = ProcessRecord::new(1, 100, "init");
        root.parent_pid = None;
        let mut child = ProcessRecord::new(42, 200, "child");
        child.parent_pid = Some(1);
        child.path = Metric::Value("C:\\apps\\child.exe".into());
        s.processes = vec![root, child];
        s
    }

    #[test]
    fn ancestry_uses_start_times_and_reports_recycled_parents() {
        let mut s = snapshot();
        let steps = ancestry(&s, ProcessId::new(42, 200));
        assert_eq!(steps.len(), 2);
        assert!(steps[0].relation.contains("child of init"));
        // Same PID, younger start time: not the real parent.
        s.processes[0].start = 300;
        let steps = ancestry(&s, ProcessId::new(42, 200));
        assert!(steps[0].relation.contains("recycled"));
    }

    #[test]
    fn unknown_start_time_is_not_a_recycled_pid_verdict() {
        let mut s = snapshot();
        s.processes[0].start = 0;
        let steps = ancestry(&s, ProcessId::new(42, 200));
        assert!(steps[0].relation.contains("start time unavailable"));
        assert_eq!(steps[0].confidence, Confidence::Unknown);
    }

    #[test]
    fn kill_diagnosis_covers_zombie_protected_and_critical() {
        let mut s = snapshot();
        s.processes[1].state = ProcessState::Zombie;
        let lines = kill_diagnosis(&s, ProcessId::new(42, 200));
        assert!(lines[0].text.contains("already dead"));
        s.processes[1].state = ProcessState::Running;
        s.processes[1].is_protected = Metric::Value(true);
        assert!(kill_diagnosis(&s, ProcessId::new(42, 200))
            .iter()
            .any(|l| l.text.contains("protected")));
        s.processes[1].is_protected = Metric::Value(false);
        s.processes[1].is_critical = Metric::Value(true);
        assert!(kill_diagnosis(&s, ProcessId::new(42, 200))
            .iter()
            .any(|l| l.text.contains("critical")));
    }

    #[test]
    fn why_slow_uses_confidence_labels_and_says_when_unknown() {
        let mut s = Snapshot::empty();
        let lines = why_slow(&s);
        assert_eq!(lines[0].confidence, Confidence::Unknown);
        s.system.cpu_total = Metric::Value(91.0);
        let mut hot = ProcessRecord::new(9, 1, "busy");
        hot.cpu_pct = Metric::Value(80.0);
        s.processes.push(hot);
        let lines = why_slow(&s);
        assert!(lines[0].text.contains("busy"));
        assert_eq!(lines[0].confidence, Confidence::Confirmed);
    }

    #[test]
    fn glossary_lines_require_a_source_note() {
        let entries =
            load_glossary("system | windows\\system32 | OS process | local notes\n# comment\n");
        assert_eq!(entries[0].3, "local notes");
    }

    #[test]
    fn ledger_and_glossary_are_honest() {
        let ledger = CpuLedger {
            busy: Metric::Value(40.0),
            attributed: Metric::Value(30.0),
            unattributed: Metric::Value(10.0),
        };
        let lines = ledger_lines(&ledger);
        assert_eq!(lines[2], "unattributed (kernel, IRQ, churn): 10.0%");
        let s = snapshot();
        let note = glossary_note(
            &s.processes[1],
            &[(
                "child".into(),
                "system32".into(),
                "a test child".into(),
                "test fixture".into(),
            )],
        );
        assert!(note.unwrap().contains("image path differs"));
    }
}
