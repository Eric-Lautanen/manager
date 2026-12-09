//! Control actions with safety rules. Destructive actions are explicit, confirmed by the
//! caller, logged to the capped audit log, and never inferred from a display name alone.

use crate::io::{self, AuditLog};
use crate::model::{Metric, ProcessId, ProcessRecord, Snapshot};
use crate::sys::actions::{self, ActionError, Signal};
use crate::time::Clock;
use std::fmt;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default)]
pub struct KillOptions {
    pub force: bool,
    pub tree: bool,
    pub all: bool,
    pub dry_run: bool,
}

#[derive(Debug)]
pub enum ActError {
    NotFound(String),
    MultipleMatches(usize),
    Protected(String),
    Os(ActionError),
    Io(std::io::Error),
}

impl fmt::Display for ActError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(t) => write!(f, "no process matches '{t}'"),
            Self::MultipleMatches(n) => {
                write!(f, "{n} processes match; pass --all to act on all of them")
            }
            Self::Protected(reason) => write!(f, "refusing to act: {reason}"),
            Self::Os(e) => write!(f, "{e}"),
            Self::Io(e) => write!(f, "audit log error: {e}"),
        }
    }
}

impl From<ActionError> for ActError {
    fn from(e: ActionError) -> Self {
        Self::Os(e)
    }
}

impl From<std::io::Error> for ActError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

const PROTECTED: &[(&str, &str)] = &[
    ("system", "windows\\system32"),
    ("smss.exe", "windows\\system32"),
    ("csrss.exe", "windows\\system32"),
    ("wininit.exe", "windows\\system32"),
    ("winlogon.exe", "windows\\system32"),
    ("services.exe", "windows\\system32"),
    ("lsass.exe", "windows\\system32"),
    ("init", "sbin"),
    ("systemd", "systemd"),
    ("launchd", "sbin"),
    ("kernel_task", ""),
    ("windowserver", "systemlibrary"),
];

/// OS flag first; otherwise a small path-and-identity list. A display name alone is never
/// enough for a safety decision, but a name match with an unavailable path is treated as
/// protected because we cannot prove otherwise.
pub fn is_protected(p: &ProcessRecord) -> bool {
    if p.is_protected == Metric::Value(true) || p.is_critical == Metric::Value(true) {
        return true;
    }
    let name = p.name.to_ascii_lowercase();
    PROTECTED.iter().any(|(known, path_hint)| {
        if name != *known {
            return false;
        }
        match &p.path {
            Metric::Value(path) => path.to_ascii_lowercase().contains(path_hint),
            Metric::Unavailable(_) => true,
        }
    })
}

pub fn resolve(snapshot: &Snapshot, target: &str) -> Result<Vec<ProcessId>, ActError> {
    // `contains("")` matches every process; with --all/--tree that turned a
    // blank CLI argument into a mass kill. Never treat it as a name.
    if target.trim().is_empty() {
        return Err(ActError::NotFound("empty target".into()));
    }
    if let Ok(pid) = target.parse::<u32>() {
        let found: Vec<_> = snapshot
            .processes
            .iter()
            .filter(|p| p.id.pid == pid)
            .collect();
        if found.is_empty() {
            return Err(ActError::NotFound(target.into()));
        }
        if found.len() > 1 {
            return Err(ActError::MultipleMatches(found.len()));
        }
        return Ok(vec![found[0].id]);
    }
    let needle = target.to_ascii_lowercase();
    let found: Vec<_> = snapshot
        .processes
        .iter()
        .filter(|p| p.name.to_ascii_lowercase().contains(&needle))
        .collect();
    if found.is_empty() {
        return Err(ActError::NotFound(target.into()));
    }
    Ok(found.into_iter().map(|p| p.id).collect())
}

/// Include descendants, validating that a reported parent is older than the child so a
/// recycled PID cannot pull an unrelated process into a tree kill.
pub fn tree_ids(snapshot: &Snapshot, root: ProcessId) -> Vec<ProcessId> {
    let mut out = vec![root];
    let mut changed = true;
    while changed {
        changed = false;
        for child in &snapshot.processes {
            if out.contains(&child.id) {
                continue;
            }
            if let Some(parent) = child.parent_pid.and_then(|pid| snapshot.find_pid(pid)) {
                if parent.start <= child.start && out.contains(&parent.id) {
                    out.push(child.id);
                    changed = true;
                }
            }
        }
    }
    out
}

/// Suspend, resume, terminate or force-kill a single process, with protection rules and an
/// audit entry. Reversible alternatives are logged so an agent can see what to undo.
pub fn control<C: Clock>(
    snapshot: &Snapshot,
    pid: u32,
    signal: Signal,
    audit: &mut AuditLog,
    clock: &C,
) -> Result<(), ActError> {
    let process = snapshot
        .processes
        .iter()
        .find(|p| p.id.pid == pid)
        .ok_or_else(|| ActError::NotFound(pid.to_string()))?;
    if is_protected(process) {
        return Err(ActError::Protected(format!(
            "{} is protected or critical",
            process.display_name()
        )));
    }
    actions::signal(pid, signal)?;
    audit.record(
        clock.now_wall(),
        "control",
        pid,
        process.id.start,
        "ok",
        &format!("{signal:?}"),
    )?;
    Ok(())
}

pub fn priority<C: Clock>(
    snapshot: &Snapshot,
    pid: u32,
    level: i32,
    audit: &mut AuditLog,
    clock: &C,
) -> Result<(), ActError> {
    let process = snapshot
        .processes
        .iter()
        .find(|p| p.id.pid == pid)
        .ok_or_else(|| ActError::NotFound(pid.to_string()))?;
    if is_protected(process) {
        return Err(ActError::Protected(format!(
            "{} is protected or critical",
            process.display_name()
        )));
    }
    actions::set_priority(pid, level)?;
    audit.record(
        clock.now_wall(),
        "priority",
        pid,
        process.id.start,
        "ok",
        &format!("level {level}"),
    )?;
    Ok(())
}

/// Time-boxed, auto-reverting priority change. The timer lives in a short-lived thread; no
/// resident helper is installed. A failure to restore is logged as such.
/// Apply a tame and record it, without starting the revert timer. Returns the
/// values a caller needs to restore the priority later. The GUI uses a thread;
/// the one-shot CLI spawns a detached helper because its own thread would die
/// with the process.
pub fn tame_begin<C: Clock>(
    snapshot: &Snapshot,
    pid: u32,
    level: i32,
    seconds: u64,
    audit: &mut AuditLog,
    clock: &C,
) -> Result<(i32, i64, i64), ActError> {
    let process = snapshot
        .find_pid(pid)
        .ok_or_else(|| ActError::NotFound(pid.to_string()))?;
    let current = process.priority.value().unwrap_or(0);
    let start = process.id.start;
    let wall = clock.now_wall();
    priority(snapshot, pid, level, audit, clock)?;
    audit.record(
        wall,
        "tame:start",
        pid,
        start,
        "ok",
        &format!("level {level} for {seconds}s, was {current}"),
    )?;
    Ok((current, start, wall))
}

pub fn tame<C: Clock>(
    snapshot: &Snapshot,
    pid: u32,
    level: i32,
    seconds: u64,
    audit: &mut AuditLog,
    clock: &C,
    config_dir: Option<PathBuf>,
) -> Result<(), ActError> {
    let (current, start, wall) = tame_begin(snapshot, pid, level, seconds, audit, clock)?;
    let dir = io::config_dir(config_dir);
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(seconds.min(3600)));
        let mut log = AuditLog::new(&dir);
        match actions::set_priority(pid, current) {
            Ok(()) => {
                let _ = log.record(wall, "tame:end", pid, start, "ok", "priority restored");
            }
            Err(e) => {
                let _ = log.record(
                    wall,
                    "tame:end",
                    pid,
                    start,
                    "failed",
                    &format!("priority could not be restored: {e}"),
                );
            }
        }
    });
    Ok(())
}

pub fn kill<C: Clock>(
    snapshot: &Snapshot,
    target: &str,
    options: KillOptions,
    audit: &mut AuditLog,
    clock: &C,
) -> Result<Vec<ProcessId>, ActError> {
    let roots = resolve(snapshot, target)?;
    // `--tree` expands every matched root, so the multiple-root guard has to
    // look at the roots, not the expanded (and deduplicated) descendant list.
    if roots.len() > 1 && !options.all {
        return Err(ActError::MultipleMatches(roots.len()));
    }
    let mut ids = Vec::new();
    for root in &roots {
        if options.tree {
            ids.extend(tree_ids(snapshot, *root));
        } else {
            ids.push(*root);
        }
    }
    ids.sort();
    ids.dedup();
    if ids.len() > 1 && !options.all && !options.tree {
        return Err(ActError::MultipleMatches(ids.len()));
    }
    for id in &ids {
        let process = snapshot
            .find(id)
            .ok_or_else(|| ActError::NotFound(id.to_string()))?;
        if is_protected(process) {
            return Err(ActError::Protected(format!(
                "{} is protected, critical or unverified",
                process.display_name()
            )));
        }
    }
    let signal = if options.force {
        Signal::ForceKill
    } else {
        Signal::Terminate
    };
    for id in &ids {
        let detail = format!("{signal:?}{}", if options.tree { " tree" } else { "" });
        if options.dry_run {
            audit.record(
                clock.now_wall(),
                "kill:dry-run",
                id.pid,
                id.start,
                "dry-run",
                &detail,
            )?;
            continue;
        }
        match actions::signal(id.pid, signal) {
            Ok(()) => audit.record(clock.now_wall(), "kill", id.pid, id.start, "ok", &detail)?,
            Err(e) => {
                audit.record(
                    clock.now_wall(),
                    "kill",
                    id.pid,
                    id.start,
                    "failed",
                    &format!("{detail}: {e}"),
                )?;
                return Err(ActError::Os(e));
            }
        }
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ProcessRecord, Snapshot};
    use crate::time::FakeClock;
    use std::fs;

    fn snapshot() -> Snapshot {
        let mut s = Snapshot::empty();
        let mut root = ProcessRecord::new(1, 100, "init");
        root.path = Metric::Value("/sbin/init".into());
        let mut child = ProcessRecord::new(10, 200, "worker");
        child.parent_pid = Some(1);
        let mut grandchild = ProcessRecord::new(11, 300, "worker");
        grandchild.parent_pid = Some(10);
        s.processes = vec![root, child, grandchild];
        s
    }

    fn audit() -> AuditLog {
        let dir = std::env::temp_dir().join(format!("manager-act-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        AuditLog::new(&dir)
    }

    #[test]
    fn protection_uses_flags_and_path_not_just_name() {
        let s = snapshot();
        assert!(is_protected(&s.processes[0]));
        assert!(!is_protected(&s.processes[1]));
        let mut fake_system = ProcessRecord::new(99, 100, "system");
        fake_system.path = Metric::Value("C:\\apps\\system.exe".into());
        assert!(!is_protected(&fake_system));
    }

    #[test]
    fn tree_kill_still_requires_all_for_multiple_roots() {
        use crate::io::AuditLog;
        use crate::time::FakeClock;
        let snap = crate::sys::make_source("fake:steady")
            .unwrap()
            .sample()
            .unwrap();
        let dir = std::env::temp_dir().join("manager-tree-guard");
        let _ = std::fs::create_dir_all(&dir);
        let mut audit = AuditLog::new(&dir);
        let clock = FakeClock { wall: 1, mono: 0 };
        // "browser" matches both browser processes; --tree must not bypass --all.
        let result = kill(
            &snap,
            "browser",
            KillOptions {
                tree: true,
                ..KillOptions::default()
            },
            &mut audit,
            &clock,
        );
        assert!(matches!(result, Err(ActError::MultipleMatches(_))));
    }

    #[test]
    fn dry_run_logs_and_does_not_need_privileges() {
        let s = snapshot();
        let mut log = audit();
        let clock = FakeClock { wall: 1, mono: 1 };
        let ids = kill(
            &s,
            "10",
            KillOptions {
                dry_run: true,
                ..KillOptions::default()
            },
            &mut log,
            &clock,
        )
        .unwrap();
        assert_eq!(ids, [ProcessId::new(10, 200)]);
        let text = log.read().unwrap();
        assert!(text.contains("kill:dry-run"));
    }

    #[test]
    fn tree_kill_includes_descendants_and_multiple_matches_need_all() {
        let s = snapshot();
        let ids = tree_ids(&s, ProcessId::new(10, 200));
        assert_eq!(ids.len(), 2);
        let mut log = audit();
        let clock = FakeClock { wall: 1, mono: 1 };
        let opts = KillOptions {
            tree: true,
            dry_run: true,
            ..KillOptions::default()
        };
        assert_eq!(kill(&s, "10", opts, &mut log, &clock).unwrap().len(), 2);
        assert!(matches!(
            kill(
                &s,
                "worker",
                KillOptions {
                    dry_run: true,
                    ..KillOptions::default()
                },
                &mut log,
                &clock
            ),
            Err(ActError::MultipleMatches(2))
        ));
    }
}
