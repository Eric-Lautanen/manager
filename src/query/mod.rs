//! Pure views over a snapshot: process tree, app rollup and the filter language.
//! Nothing here touches the OS, so every rule is testable on a scripted machine.

use crate::model::{Metric, ProcessId, ProcessRecord, Snapshot};
use std::collections::{BTreeMap, HashSet};

#[derive(Debug)]
pub struct Node<'a> {
    pub process: &'a ProcessRecord,
    pub children: Vec<Node<'a>>,
    pub depth: usize,
}

/// Classify OS/background processes for the "hide system" view toggle. This is
/// deliberately broader than `act::is_protected` (a kill-safety denylist): it
/// uses the owner account, image path, OS critical flags and a list of known
/// background host names. Never used for a safety decision.
pub fn is_system_process(p: &ProcessRecord) -> bool {
    if p.is_protected == Metric::Value(true) || p.is_critical == Metric::Value(true) {
        return true;
    }
    if p.id.pid <= 4 {
        return true;
    }
    if let Metric::Value(user) = &p.user {
        let upper = user.to_ascii_uppercase();
        if matches!(
            upper.as_str(),
            "SYSTEM" | "LOCAL SERVICE" | "NETWORK SERVICE" | "SYSTEM$"
        ) {
            return true;
        }
    }
    if let Metric::Value(path) = &p.path {
        let lower = path.to_ascii_lowercase();
        if lower.contains("\\windows\\system32\\")
            || lower.contains("\\windows\\syswow64\\")
            || lower.contains("\\windows\\winsxs\\")
            || lower.contains("/usr/lib/systemd/")
            || lower.contains("/system/library/")
        {
            return true;
        }
    }
    const NAMES: &[&str] = &[
        "system",
        "system idle process",
        "registry",
        "memory compression",
        "smss.exe",
        "csrss.exe",
        "wininit.exe",
        "winlogon.exe",
        "services.exe",
        "lsass.exe",
        "svchost.exe",
        "dwm.exe",
        "runtimebroker.exe",
        "fontdrvhost.exe",
        "wmiprvse.exe",
        "dllhost.exe",
        "taskhostw.exe",
        "conhost.exe",
        "searchindexer.exe",
        "msmpeng.exe",
        "sihost.exe",
        "shellexperiencehost.exe",
        "startmenuexperiencehost.exe",
        "ctfmon.exe",
        "audiodg.exe",
        "spoolsv.exe",
        "securityhealthservice.exe",
        "securityhealthsystray.exe",
        "wudfhost.exe",
        "unsecapp.exe",
        "backgroundtaskhost.exe",
        "applicationframehost.exe",
        "init",
        "systemd",
        "launchd",
        "kernel_task",
        "windowserver",
        "kthreadd",
        "dbus-daemon",
    ];
    NAMES.contains(&p.name.to_ascii_lowercase().as_str())
}

impl<'a> Node<'a> {
    pub fn subtree_size(&self) -> usize {
        1 + self.children.iter().map(Node::subtree_size).sum::<usize>()
    }

    pub fn walk(&self, out: &mut Vec<(&'a ProcessRecord, usize)>) {
        out.push((self.process, self.depth));
        for child in &self.children {
            child.walk(out);
        }
    }
}

/// Build a tree, rejecting a reported parent whose start time is not earlier than the child's.
/// A recycled PID or a cycle makes the process a root instead of naming a false parent.
pub fn tree(snapshot: &Snapshot) -> Vec<Node<'_>> {
    let by_pid: BTreeMap<u32, &ProcessRecord> =
        snapshot.processes.iter().map(|p| (p.id.pid, p)).collect();
    // A parent link is only accepted when the parent's start time is earlier. A PID can be
    // recycled, and a broken link must not make a process disappear from the tree.
    let valid_parent = |p: &ProcessRecord| -> Option<u32> {
        p.parent_pid.filter(|pid| {
            by_pid.get(pid).is_some_and(|parent| {
                parent.id != p.id && (parent.start <= 0 || p.start <= 0 || parent.start < p.start)
            })
        })
    };
    let mut children: BTreeMap<u32, Vec<&ProcessRecord>> = BTreeMap::new();
    for p in &snapshot.processes {
        if let Some(pid) = valid_parent(p) {
            children.entry(pid).or_default().push(p);
        }
    }
    fn reaches_root<'a>(
        mut p: &'a ProcessRecord,
        by_pid: &BTreeMap<u32, &'a ProcessRecord>,
    ) -> bool {
        let mut seen = HashSet::new();
        loop {
            let Some(pid) = p.parent_pid else { return true };
            let Some(parent) = by_pid.get(&pid) else {
                return true;
            };
            // A self-parent or an unknown start time is a root marker, not a cycle.
            if parent.start <= 0 || p.start <= 0 || parent.start >= p.start || parent.id == p.id {
                return true;
            }
            if !seen.insert(pid) {
                return false; // genuine cycle
            }
            p = parent;
        }
    }
    fn build<'a>(
        p: &'a ProcessRecord,
        children: &BTreeMap<u32, Vec<&'a ProcessRecord>>,
        depth: usize,
        seen: &mut HashSet<ProcessId>,
    ) -> Node<'a> {
        let mut kids = Vec::new();
        if let Some(list) = children.get(&p.id.pid) {
            for child in list {
                if child.id != p.id && seen.insert(child.id) {
                    kids.push(build(child, children, depth + 1, seen));
                }
            }
        }
        Node {
            process: p,
            children: kids,
            depth,
        }
    }
    let mut roots: Vec<&ProcessRecord> = snapshot
        .processes
        .iter()
        .filter(|p| valid_parent(p).is_none() || !reaches_root(p, &by_pid))
        .collect();
    roots.sort_by(|a, b| a.name.cmp(&b.name));
    let mut seen: HashSet<ProcessId> = roots.iter().map(|p| p.id).collect();
    roots
        .into_iter()
        .map(|p| build(p, &children, 0, &mut seen))
        .collect()
}

#[derive(Debug)]
pub struct UserGroup<'a> {
    pub user: String,
    pub processes: Vec<&'a ProcessRecord>,
    pub memory: u64,
    pub cpu: f32,
    /// Some members' memory or CPU was unavailable, so these totals are lower bounds.
    pub partial: bool,
    pub unknown_user: bool,
}

fn is_partial(processes: &[&ProcessRecord]) -> bool {
    processes
        .iter()
        .any(|p| p.mem.reason().is_some() || p.cpu_pct.reason().is_some())
}

/// Group the live process list by OS user. An unavailable owner is shown as a separate
/// "unknown" row rather than being silently folded into one real user.
pub fn users(snapshot: &Snapshot) -> Vec<UserGroup<'_>> {
    let mut groups: BTreeMap<String, Vec<&ProcessRecord>> = BTreeMap::new();
    let mut unknown = Vec::new();
    for p in &snapshot.processes {
        match &p.user {
            Metric::Value(user) => groups.entry(user.clone()).or_default().push(p),
            Metric::Unavailable(_) => unknown.push(p),
        }
    }
    let mut out: Vec<UserGroup<'_>> = groups
        .into_iter()
        .map(|(user, processes)| {
            let memory = processes.iter().filter_map(|p| p.mem.value()).sum();
            let cpu = processes.iter().filter_map(|p| p.cpu_pct.value()).sum();
            let partial = is_partial(&processes);
            UserGroup {
                user,
                processes,
                memory,
                cpu,
                partial,
                unknown_user: false,
            }
        })
        .collect();
    if !unknown.is_empty() {
        let memory = unknown.iter().filter_map(|p| p.mem.value()).sum();
        let cpu = unknown.iter().filter_map(|p| p.cpu_pct.value()).sum();
        let partial = is_partial(&unknown);
        out.push(UserGroup {
            user: "unknown owner".into(),
            processes: unknown,
            memory,
            cpu,
            partial,
            unknown_user: true,
        });
    }
    out.sort_by_key(|g| std::cmp::Reverse(g.memory));
    out
}

#[derive(Debug)]
pub struct AppGroup<'a> {
    pub name: String,
    pub members: Vec<&'a ProcessRecord>,
    pub memory: u64,
    /// Some members' memory was unavailable, so the group total is a lower bound.
    pub partial: bool,
    pub heuristic: bool,
}

/// Group helper processes into one row. This is explicitly a heuristic: the result is labelled
/// as such in the UI and never used for a safety decision.
pub fn app_groups(snapshot: &Snapshot) -> Vec<AppGroup<'_>> {
    let mut groups: BTreeMap<String, Vec<&ProcessRecord>> = BTreeMap::new();
    for p in &snapshot.processes {
        let key = p
            .app_family
            .clone()
            .or_else(|| {
                let name = p.name.to_ascii_lowercase();
                let stem = name.split(['-', '_', '.']).next().unwrap_or(&name);
                if stem.len() >= 3 {
                    Some(stem.to_owned())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| p.name.clone());
        groups.entry(key).or_default().push(p);
    }
    groups
        .into_iter()
        .map(|(name, members)| {
            let memory = members.iter().filter_map(|p| p.mem.value()).sum();
            let heuristic = members.iter().all(|p| p.app_family.is_none());
            let partial = members.iter().any(|p| p.mem.reason().is_some());
            AppGroup {
                name,
                members,
                memory,
                partial,
                heuristic,
            }
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Gt,
    Lt,
    Eq,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Term<'a> {
    Cpu(f32, Op),
    Memory(u64, Op),
    Pid(u32),
    User(&'a str),
    Path(&'a str),
    Text(&'a str),
    Not(Box<Term<'a>>),
    And(Box<Term<'a>>, Box<Term<'a>>),
    Or(Box<Term<'a>>, Box<Term<'a>>),
}

fn parse_size(text: &str) -> Option<u64> {
    let (digits, scale) = match text.as_bytes().last()? {
        b'g' | b'G' => (&text[..text.len() - 1], 1024 * 1024 * 1024),
        b'm' | b'M' => (&text[..text.len() - 1], 1024 * 1024),
        b'k' | b'K' => (&text[..text.len() - 1], 1024),
        _ => (text, 1),
    };
    digits.parse::<u64>().ok()?.checked_mul(scale)
}

fn parse_term(raw: &str) -> Term<'_> {
    let raw = raw.trim();
    // Conventional precedence: `or` < `and` < `not`. Checking `not` first made
    // `not cpu>50 or mem>1g` negate both atoms instead of only the first.
    if let Some((a, b)) = raw.split_once(" or ") {
        return Term::Or(Box::new(parse_term(a)), Box::new(parse_term(b)));
    }
    if let Some((a, b)) = raw.split_once(" and ") {
        return Term::And(Box::new(parse_term(a)), Box::new(parse_term(b)));
    }
    if let Some(rest) = raw.strip_prefix("not ") {
        return Term::Not(Box::new(parse_term(rest)));
    }
    for (prefix, op) in [("cpu>", Op::Gt), ("cpu<", Op::Lt), ("cpu=", Op::Eq)] {
        if let Some(v) = raw.strip_prefix(prefix) {
            return Term::Cpu(v.parse().unwrap_or(0.0), op);
        }
    }
    for (prefix, op) in [("mem>", Op::Gt), ("mem<", Op::Lt), ("mem=", Op::Eq)] {
        if let Some(v) = raw.strip_prefix(prefix) {
            return Term::Memory(parse_size(v).unwrap_or(0), op);
        }
    }
    if let Some(v) = raw.strip_prefix("pid:") {
        return Term::Pid(v.parse().unwrap_or(0));
    }
    if let Some(v) = raw.strip_prefix("user:") {
        return Term::User(v);
    }
    if let Some(v) = raw.strip_prefix("path:") {
        return Term::Path(v);
    }
    Term::Text(raw)
}

fn compare<T: PartialOrd>(a: T, b: T, op: Op) -> bool {
    match op {
        Op::Gt => a > b,
        Op::Lt => a < b,
        Op::Eq => a == b,
    }
}

fn matches(term: &Term<'_>, p: &ProcessRecord) -> bool {
    match term {
        Term::Cpu(n, op) => p.cpu_pct.value().is_some_and(|v| compare(v, *n, *op)),
        Term::Memory(n, op) => p.mem.value().is_some_and(|v| compare(v, *n, *op)),
        Term::Pid(pid) => p.id.pid == *pid,
        Term::User(u) => matches!(&p.user, Metric::Value(v) if v.eq_ignore_ascii_case(u)),
        Term::Path(x) => {
            matches!(&p.path, Metric::Value(v) if v.to_ascii_lowercase().contains(&x.to_ascii_lowercase()))
        }
        Term::Text(t) => {
            let needle = t.to_ascii_lowercase();
            p.name.to_ascii_lowercase().contains(&needle)
                || matches!(&p.cmdline, Metric::Value(v) if v.to_ascii_lowercase().contains(&needle))
        }
        Term::Not(t) => !matches(t, p),
        Term::And(a, b) => matches(a, p) && matches(b, p),
        Term::Or(a, b) => matches(a, p) || matches(b, p),
    }
}

/// Parse saved filters from `filters.cfg`: `name = expression` lines.
pub fn parse_saved_filters(text: &str) -> std::result::Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for (line_no, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, expression)) = line.split_once('=') else {
            return Err(format!(
                "filters.cfg line {}: expected name = expression",
                line_no + 1
            ));
        };
        let (name, expression) = (name.trim(), expression.trim());
        if name.is_empty() || expression.is_empty() {
            return Err(format!(
                "filters.cfg line {}: empty name or expression",
                line_no + 1
            ));
        }
        out.insert(name.to_owned(), expression.to_owned());
    }
    Ok(out)
}

pub fn filter<'a>(snapshot: &'a Snapshot, expression: &str) -> Vec<&'a ProcessRecord> {
    if expression.trim().is_empty() {
        return snapshot.processes.iter().collect();
    }
    let term = parse_term(expression);
    snapshot
        .processes
        .iter()
        .filter(|p| matches(&term, p))
        .collect()
}

#[cfg(test)]
mod classification_tests {
    use super::*;

    #[test]
    fn system_processes_are_classified_broadly() {
        assert!(is_system_process(&ProcessRecord::new(
            100,
            0,
            "svchost.exe"
        )));
        assert!(is_system_process(&ProcessRecord::new(4, 0, "System")));
        assert!(!is_system_process(&ProcessRecord::new(
            100,
            0,
            "explorer.exe"
        )));

        let mut owned = ProcessRecord::new(100, 0, "helper.exe");
        owned.user = Metric::Value("SYSTEM".to_owned());
        assert!(is_system_process(&owned));

        let mut path = ProcessRecord::new(100, 0, "tool.exe");
        path.path = Metric::Value(r"C:\Windows\System32\tool.exe".to_owned());
        assert!(is_system_process(&path));

        let mut critical = ProcessRecord::new(100, 0, "app.exe");
        critical.is_critical = Metric::Value(true);
        assert!(is_system_process(&critical));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Snapshot;
    use crate::sys::make_source;
    use crate::time::{Clock, FakeClock};

    fn snapshot() -> Snapshot {
        let mut source = make_source("fake:steady").unwrap();
        source.sample().unwrap()
    }

    #[test]
    fn tree_rejects_recycled_parents_and_keeps_everyone() {
        let s = snapshot();
        let tree = tree(&s);
        let mut flat = Vec::new();
        for n in &tree {
            n.walk(&mut flat);
        }
        assert_eq!(flat.len(), s.processes.len());
        assert_eq!(
            flat.iter()
                .find(|(p, _)| p.name == "browser-helper")
                .unwrap()
                .1,
            2
        );
    }

    #[test]
    fn app_groups_are_labelled_as_heuristics() {
        let s = snapshot();
        let groups = app_groups(&s);
        assert!(groups
            .iter()
            .any(|g| g.name == "browser" && g.members.len() == 2));
        assert!(groups.iter().all(|g| !g.heuristic)); // fake source supplies app families
    }

    #[test]
    fn users_group_by_owner_and_keep_unknown_separate() {
        let mut s = snapshot();
        assert_eq!(users(&s).len(), 1);
        s.processes[1].user = Metric::Unavailable(crate::model::Unavailable::AccessDenied);
        let groups = users(&s);
        assert_eq!(groups.len(), 2);
        assert!(groups
            .iter()
            .any(|g| g.unknown_user && g.processes.len() == 1));
    }

    #[test]
    fn group_totals_with_unavailable_members_are_marked_partial() {
        let mut s = snapshot();
        // The first sample has no CPU rate at all; give every process one so only the
        // injected memory gap makes a group partial.
        for p in &mut s.processes {
            p.cpu_pct = Metric::Value(1.0);
        }
        assert!(users(&s).iter().all(|g| !g.partial));
        assert!(app_groups(&s).iter().all(|g| !g.partial));
        s.processes[0].mem = Metric::Unavailable(crate::model::Unavailable::AccessDenied);
        assert!(users(&s).iter().any(|g| g.partial));
        assert!(app_groups(&s).iter().any(|g| g.partial));
    }

    #[test]
    fn saved_filters_parse() {
        let filters = parse_saved_filters("# saved\nhungry = cpu>50 and mem>100m\n").unwrap();
        assert_eq!(filters["hungry"], "cpu>50 and mem>100m");
        assert!(parse_saved_filters("broken line\n").is_err());
    }

    #[test]
    fn filter_language_handles_comparisons_and_booleans() {
        let mut s = snapshot();
        for p in &mut s.processes {
            p.cpu_pct = Metric::Value(if p.name == "browser" { 60.0 } else { 1.0 });
        }
        assert_eq!(filter(&s, "cpu>50").len(), 1);
        assert_eq!(filter(&s, "cpu>50 and user:user").len(), 1);
        assert_eq!(filter(&s, "not cpu>50").len(), 3);
        // `not` binds to the next atom, not to the whole boolean expression.
        assert_eq!(filter(&s, "not cpu>50 or mem>400m").len(), 4);
        assert_eq!(filter(&s, "not cpu>50 and pid:100").len(), 0);
        assert_eq!(filter(&s, "mem>400m").len(), 1);
        assert_eq!(filter(&s, "pid:100").len(), 1);
        assert_eq!(filter(&s, "browser").len(), 2);
        let _ = FakeClock { wall: 0, mono: 0 }.now_wall();
    }
}
