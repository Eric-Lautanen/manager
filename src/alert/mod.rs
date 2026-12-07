//! Optional threshold alerts. Rules live in a plain text file, are off by default, and are
//! evaluated from snapshots only. No scoring, no nagging: each rule has a cooldown.

use crate::model::Snapshot;
use std::collections::HashMap;
use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub name: String,
    pub subject: String,
    pub op: Op,
    pub threshold: f64,
    pub sustain_secs: u64,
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

#[derive(Debug)]
pub struct Fired {
    pub name: String,
    pub message: String,
}

#[derive(Default)]
pub struct AlertState {
    since: HashMap<String, i64>,
    last_fired: HashMap<String, i64>,
}

fn parse_size(text: &str) -> Option<f64> {
    let (digits, scale) = match text.as_bytes().last()? {
        b'g' | b'G' => (&text[..text.len() - 1], 1_073_741_824.0),
        b'm' | b'M' => (&text[..text.len() - 1], 1_048_576.0),
        b'k' | b'K' => (&text[..text.len() - 1], 1024.0),
        _ => (text, 1.0),
    };
    digits.parse::<f64>().ok().map(|n| n * scale)
}

/// Parse `alerts.cfg`: `name: subject > value for Ns`.
pub fn parse(text: &str) -> Result<Vec<Rule>, String> {
    let mut rules = Vec::new();
    for (line_no, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, rest)) = line.split_once(':') else {
            return Err(format!(
                "alerts.cfg line {}: expected name: rule",
                line_no + 1
            ));
        };
        let rest = rest.trim();
        let (condition, sustain) = match rest.rsplit_once(" for ") {
            Some((condition, duration)) => {
                let secs = duration
                    .trim()
                    .strip_suffix('s')
                    .ok_or_else(|| {
                        format!("alerts.cfg line {}: duration must end in s", line_no + 1)
                    })?
                    .parse::<u64>()
                    .map_err(|_| format!("alerts.cfg line {}: bad duration", line_no + 1))?;
                (condition, secs)
            }
            None => (rest, 0),
        };
        let (op, value) = if let Some((_, right)) = condition.split_once(" > ") {
            (Op::Greater, right)
        } else if let Some((_, right)) = condition.split_once(" < ") {
            (Op::Less, right)
        } else {
            return Err(format!("alerts.cfg line {}: expected > or <", line_no + 1));
        };
        let subject = match condition.split_once(if op == Op::Greater { " > " } else { " < " }) {
            Some((s, _)) => s.trim().to_owned(),
            None => return Err(format!("alerts.cfg line {}: bad subject", line_no + 1)),
        };
        let threshold = parse_size(value.trim())
            .ok_or_else(|| format!("alerts.cfg line {}: bad threshold", line_no + 1))?;
        rules.push(Rule {
            name: name.trim().to_owned(),
            subject,
            op,
            threshold,
            sustain_secs: sustain,
        });
    }
    Ok(rules)
}

fn value_for(snapshot: &Snapshot, subject: &str) -> Option<f64> {
    match subject {
        "cpu.total" => snapshot.system.cpu_total.value().map(f64::from),
        "mem.available" => snapshot.system.mem_available.value().map(|v| v as f64),
        "mem.used" => snapshot.system.mem_used.value().map(|v| v as f64),
        "swap.used" => snapshot.system.swap_used.value().map(|v| v as f64),
        "net.rx" => snapshot.system.net_rx_bps.value(),
        "net.tx" => snapshot.system.net_tx_bps.value(),
        _ => {
            let name = subject.strip_prefix("proc:")?;
            let needle = name.split(' ').next()?;
            snapshot
                .processes
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(needle))
                .and_then(|p| p.cpu_pct.value().map(f64::from))
        }
    }
}

fn holds(rule: &Rule, value: f64) -> bool {
    match rule.op {
        Op::Greater => value > rule.threshold,
        Op::Less => value < rule.threshold,
    }
}

/// Evaluate rules. A rule must hold for `sustain_secs` before firing and then rests for one
/// minute. Missing data never fires.
pub fn evaluate(snapshot: &Snapshot, rules: &[Rule], state: &mut AlertState) -> Vec<Fired> {
    let now = snapshot.taken_at_wall;
    let mut fired = Vec::new();
    for rule in rules {
        let Some(value) = value_for(snapshot, &rule.subject) else {
            state.since.remove(&rule.name);
            continue;
        };
        if !holds(rule, value) {
            state.since.remove(&rule.name);
            continue;
        }
        let since = *state.since.entry(rule.name.clone()).or_insert(now);
        if now - since < rule.sustain_secs as i64 {
            continue;
        }
        if state
            .last_fired
            .get(&rule.name)
            .is_some_and(|last| now - *last < 60)
        {
            continue;
        }
        state.last_fired.insert(rule.name.clone(), now);
        fired.push(Fired {
            name: rule.name.clone(),
            message: format!(
                "{}: {} {} {} for {}s",
                rule.name, rule.subject, rule.op, rule.threshold, rule.sustain_secs
            ),
        });
    }
    fired
}

/// Best-effort native notification. Text is always passed as a separate argument, never
/// spliced into a script. Unsupported platforms simply print to stderr.
pub fn notify(message: &str) {
    #[cfg(target_os = "linux")]
    {
        if std::process::Command::new("notify-send")
            .arg("manager")
            .arg(message)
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
            .arg(message)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .is_ok()
        {
            return;
        }
    }
    eprintln!("manager alert: {message}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Metric;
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
        assert_eq!(rules[1].threshold, 1_073_741_824.0);
        assert!(parse("no colon here\n").is_err());
        assert!(parse("x: cpu.total = 5\n").is_err());
    }

    #[test]
    fn cooldown_and_sustain_are_honoured() {
        let mut snap = snapshot();
        snap.system.cpu_total = Metric::Value(95.0);
        snap.taken_at_wall = 100;
        let rules = parse("hot: cpu.total > 90 for 10s\n").unwrap();
        let mut state = AlertState::default();
        assert!(evaluate(&snap, &rules, &mut state).is_empty());
        snap.taken_at_wall = 111;
        assert_eq!(evaluate(&snap, &rules, &mut state).len(), 1);
        snap.taken_at_wall = 120;
        assert!(evaluate(&snap, &rules, &mut state).is_empty());
        snap.taken_at_wall = 180;
        assert_eq!(evaluate(&snap, &rules, &mut state).len(), 1);
    }

    #[test]
    fn unavailable_metrics_never_fire() {
        let mut snap = snapshot();
        snap.system.mem_available = Metric::Unavailable(crate::model::Unavailable::AccessDenied);
        let rules = parse("low: mem.available < 1g\n").unwrap();
        let mut state = AlertState::default();
        assert!(evaluate(&snap, &rules, &mut state).is_empty());
    }
}
