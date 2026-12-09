//! Non-GUI commands sharing the exact same sampler and model as the GUI will.
//! Hand-rolled argument parsing: no dependencies, meaningful exit codes, safe output escaping.

use crate::act::{self, KillOptions};
use crate::alert;
use crate::explain;
use crate::io::{self, AuditLog};
use crate::model::{Capability, Metric, Snapshot, Unavailable};
use crate::platform;
use crate::query;
use crate::sampler::Sampler;
use crate::settings::Settings;
use crate::sys::actions::{ActionError as Action, Signal};
use crate::sys::fake::SCENARIOS;
use crate::sys::make_source;
use crate::time::{format_utc, Clock, FakeClock, SystemClock};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::thread;
use std::time::Duration;

fn jstring(value: impl Into<String>) -> io::json::Value {
    io::json::string(value)
}

fn jnum(value: f64) -> io::json::Value {
    io::json::num(value)
}

fn jbool(value: bool) -> io::json::Value {
    io::json::Value::Bool(value)
}

fn print_json(value: &io::json::Value) {
    println!("{}", io::json::stringify(value));
}

fn lines_json(lines: &[explain::ExplainLine]) -> io::json::Value {
    io::json::Value::Arr(
        lines
            .iter()
            .map(|line| {
                io::json::object(vec![
                    ("confidence", jstring(line.confidence.to_string())),
                    ("text", jstring(crate::model::sanitize(&line.text, 512))),
                ])
            })
            .collect(),
    )
}

/// Render a process-supplied string for an agent: bounded and escape-safe, and
/// redacted unless the caller explicitly opted in with --no-redact.
fn private_json(value: &crate::model::Metric<String>, redact: bool, max: usize) -> io::json::Value {
    use crate::model::Metric;
    match value {
        Metric::Unavailable(reason) => io::json::object(vec![("u", jstring(reason.to_string()))]),
        Metric::Value(_) if redact => io::json::object(vec![("u", jstring("redacted"))]),
        Metric::Value(text) => jstring(crate::model::sanitize(text, max)),
    }
}

fn private_text(value: &crate::model::Metric<String>, redact: bool, max: usize) -> String {
    use crate::model::Metric;
    if redact {
        match value {
            Metric::Unavailable(reason) => format!("— ({reason})"),
            Metric::Value(_) => "[redacted]".into(),
        }
    } else {
        match value {
            Metric::Unavailable(reason) => format!("— ({reason})"),
            Metric::Value(text) => crate::model::sanitize(text, max),
        }
    }
}

/// A clock whose values can be advanced while the sampler owns a copy of it.
#[derive(Clone)]
struct SteppedClock {
    wall: Rc<Cell<i64>>,
    mono: Rc<Cell<u64>>,
}

impl Clock for SteppedClock {
    fn now_wall(&self) -> i64 {
        self.wall.get()
    }

    fn now_mono(&self) -> u64 {
        self.mono.get()
    }
}

const HELP: &str = "\
manager — a small, native, dependency-free system monitor and process manager.
Called with no arguments, manager opens the GUI. Agents should use a command.

Usage: manager [global options] <command> [arguments]
Global options work before or after the command. `--` ends option parsing.

Global options:
  --source fake[:scenario]   scripted deterministic machine instead of the OS
  --config-dir <path>        alternate config/audit folder (all commands)
  --top N                    limit list/show rows
  --sort cpu|mem|name|pid    list sort (default: cpu)
  --filter <text>            match name, path or command line; pid:, user: also work
  --json | --csv             machine-readable output (mutually exclusive)
  --no-redact                include paths/command lines in info and snapshots
  --fake-clock <unix secs>   deterministic clock for two-tick sampling

Commands (all read commands support --json; list also supports --csv):
  list                       list processes with rates from two samples
  info <pid|name>            full detail for one process (redacted by default)
  stats [--ledger] [--history N]   system summary, capabilities, own sampler path
  why <pid|name>             ancestry and context (the explain engine)
  export <csv|json|md|tree> [file]  export the filtered process list
  slow                       deterministic slow-down rules
  port <n>                   who owns this local port (with ancestry)
  alerts [check]             list alert rules / evaluate them once
  snapshot save [file]       save a redacted snapshot (default: config/snapshot-<time>.json)
  snapshot open <file>       open a snapshot read-only and print its summary
  snapshot list              list saved snapshots in the config folder
  snapshot show <file>       list processes from a saved snapshot
  kill <pid|name> [--force] [--tree] [--all] [--dry-run]
  suspend <pid> [--dry-run] | resume <pid> [--dry-run]
  priority <pid> <level> [--dry-run]     nice-like -20..19 (mapped to OS classes)
  tame <pid> <level> <secs> [--dry-run] time-boxed priority change that restores itself
  audit [--tail N]           print the capped audit log (--json wraps NDJSON in an array)
  settings [key=value]       view or change manager.cfg (launch_at_login, start_minimized,
                              refresh_ms, cpu_convention, theme, ...)
  scenarios [--json]         list fake scenarios
  capabilities [--json]      capabilities reported by the current source
  schema                     emit the machine-readable command/error contract
  --diagnose [--json]        print OS/build info without listing processes
  --version | -h | --help

Output and errors:
  Machine output is on stdout. Errors are on stderr as JSON when --json is set.
  Exit codes: 0 ok, 1 internal, 2 usage, 3 not found, 4 unsupported/denied,
  5 action refused, 6 config/audit I/O.
  Control actions with --json emit one structured object including a stable
  audit_id that matches the id in the audit log. --dry-run never changes the OS.
  Untrusted process strings are sanitized; paths and command lines are redacted
  unless --no-redact is given.

One-shot commands sample twice ~300 ms apart so CPU percentages have a delta.
";

#[derive(Debug)]
struct Options {
    source: String,
    config_dir: Option<PathBuf>,
    top: Option<usize>,
    sort: String,
    filter: Option<String>,
    json: bool,
    csv: bool,
    no_redact: bool,
    fake_clock: Option<i64>,
    command: Vec<String>,
}

/// A CLI failure with a stable exit code and machine-readable kind.
#[derive(Debug)]
struct CliError {
    code: i32,
    kind: &'static str,
    message: String,
}

impl CliError {
    fn new(code: i32, kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            kind,
            message: message.into(),
        }
    }
    fn usage(message: impl Into<String>) -> Self {
        Self::new(2, "usage", message)
    }
    fn not_found(message: impl Into<String>) -> Self {
        Self::new(3, "not_found", message)
    }
    fn unavailable(message: impl Into<String>) -> Self {
        Self::new(4, "unavailable", message)
    }
    fn refused(message: impl Into<String>) -> Self {
        Self::new(5, "refused", message)
    }
    fn io(message: impl Into<String>) -> Self {
        Self::new(6, "io", message)
    }
}

impl From<String> for CliError {
    fn from(message: String) -> Self {
        Self::new(1, "error", message)
    }
}

impl From<&str> for CliError {
    fn from(message: &str) -> Self {
        Self::new(1, "error", message.to_owned())
    }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            source: "auto".into(),
            config_dir: None,
            top: None,
            sort: "cpu".into(),
            filter: None,
            json: false,
            csv: false,
            no_redact: false,
            fake_clock: None,
            command: Vec::new(),
        }
    }
}

fn parse_args(args: &[String]) -> Result<Options, CliError> {
    let mut opts = Options::default();
    let mut i = 0;
    let mut literal = false;
    const VALUE_FLAGS: &[&str] = &[
        "--source",
        "--config-dir",
        "--top",
        "--sort",
        "--filter",
        "--fake-clock",
    ];
    const BOOL_FLAGS: &[&str] = &["--json", "--csv", "--no-redact"];
    // Command-specific flags stay in `opts.command` for their handler, but are
    // validated here so a typo cannot be silently ignored after the command.
    const ACTION_FLAGS: &[&str] = &[
        "--force",
        "--tree",
        "--all",
        "--dry-run",
        "--ledger",
        "--tail",
    ];
    while i < args.len() {
        let arg = args[i].as_str();
        if !literal && arg == "--" {
            literal = true;
            i += 1;
            continue;
        }
        if !literal && (arg == "-h" || arg == "--help" || arg == "--version") {
            opts.command = vec![if arg == "-h" { "--help" } else { arg }.to_owned()];
            return Ok(opts);
        }
        // Agents often build `--flag=value` argument lists, so accept both forms.
        let (flag, inline) = if !literal && arg.starts_with("--") {
            match arg.split_once('=') {
                Some((name, value)) if VALUE_FLAGS.contains(&name) => (name, Some(value)),
                _ => (arg, None),
            }
        } else {
            (arg, None)
        };
        if !literal && VALUE_FLAGS.contains(&flag) {
            let value = if let Some(value) = inline {
                value.to_owned()
            } else {
                i += 1;
                args.get(i)
                    .ok_or_else(|| CliError::usage(format!("{flag} needs a value")))?
                    .clone()
            };
            match flag {
                "--source" => opts.source = value,
                "--config-dir" => opts.config_dir = Some(PathBuf::from(value)),
                "--top" => {
                    opts.top = Some(
                        value
                            .parse()
                            .map_err(|_| CliError::usage(format!("bad --top '{value}'")))?,
                    )
                }
                "--sort" => {
                    if !matches!(value.as_str(), "cpu" | "mem" | "name" | "pid") {
                        return Err(CliError::usage(format!(
                            "bad --sort '{value}' (expected cpu, mem, name or pid)"
                        )));
                    }
                    opts.sort = value;
                }
                "--filter" => opts.filter = Some(value),
                "--fake-clock" => {
                    opts.fake_clock = Some(
                        value
                            .parse()
                            .map_err(|_| CliError::usage(format!("bad --fake-clock '{value}'")))?,
                    )
                }
                _ => return Err(CliError::usage(format!("unhandled option '{flag}'"))),
            }
        } else if !literal && BOOL_FLAGS.contains(&flag) {
            if inline.is_some() {
                return Err(CliError::usage(format!("{flag} does not take a value")));
            }
            match flag {
                "--json" => opts.json = true,
                "--csv" => opts.csv = true,
                "--no-redact" => opts.no_redact = true,
                _ => {}
            }
        } else if !literal && opts.command.first().map(String::as_str) == Some("notify") {
            // A notification message may legitimately begin with '-'.
            opts.command.push(arg.to_owned());
        } else if !literal
            && arg.starts_with('-')
            && arg != "--diagnose"
            && arg != "--show-notification"
            && arg != "--restore-priority"
        {
            let name = arg.split('=').next().unwrap_or(arg);
            if !ACTION_FLAGS.contains(&name) && !name.starts_with("--history") {
                return Err(CliError::usage(format!(
                    "unknown option '{arg}' (try --help)"
                )));
            }
            if opts.command.is_empty() {
                return Err(CliError::usage(format!("'{arg}' must follow a command")));
            }
            opts.command.push(arg.to_owned());
        } else {
            opts.command.push(arg.to_owned());
        }
        i += 1;
    }
    if opts.json && opts.csv {
        return Err(CliError::usage("use either --json or --csv, not both"));
    }
    if opts.command.is_empty() {
        return Err(CliError::usage("no command given (try --help)"));
    }
    Ok(opts)
}

/// Two ticks, so rates exist. A fake clock advances deterministically instead of sleeping.
fn sample_twice(
    spec: &str,
    fake: Option<i64>,
) -> Result<(Snapshot, Vec<Capability>, String), String> {
    match fake {
        Some(wall) => {
            let clock = SteppedClock {
                wall: Rc::new(Cell::new(wall)),
                mono: Rc::new(Cell::new(0)),
            };
            let mut sampler =
                Sampler::new(make_source(spec).map_err(|e| e.to_string())?, clock.clone());
            sampler.tick().map_err(|e| e.to_string())?;
            clock.wall.set(wall + 1);
            clock.mono.set(1000);
            let snap = sampler.tick().map_err(|e| e.to_string())?;
            Ok((snap, sampler.capabilities(), sampler.source_name()))
        }
        None => {
            let mut sampler =
                Sampler::new(make_source(spec).map_err(|e| e.to_string())?, SystemClock);
            sampler.tick().map_err(|e| e.to_string())?;
            thread::sleep(Duration::from_millis(300));
            let snap = sampler.tick().map_err(|e| e.to_string())?;
            Ok((snap, sampler.capabilities(), sampler.source_name()))
        }
    }
}

pub fn run(args: Vec<String>) -> i32 {
    let json = args.iter().any(|arg| arg == "--json");
    match execute(args) {
        Ok(()) => 0,
        Err(error) => {
            if json {
                eprintln!(
                    "{{\"ok\":false,\"error\":{{\"code\":{},\"kind\":{},\"message\":{}}}}}",
                    error.code,
                    io::json_string(error.kind),
                    io::json_string(&error.message)
                );
            } else {
                eprintln!("manager: {}", error.message);
            }
            error.code
        }
    }
}

fn execute(args: Vec<String>) -> Result<(), CliError> {
    let opts = parse_args(&args)?;
    match opts.command[0].as_str() {
        "--help" => {
            print!("{HELP}");
            return Ok(());
        }
        "--version" => {
            println!("manager {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        "--diagnose" => {
            if opts.json {
                print_json(&io::json::object(vec![
                    ("version", jstring(env!("CARGO_PKG_VERSION"))),
                    ("os", jstring(std::env::consts::OS)),
                    ("arch", jstring(std::env::consts::ARCH)),
                    (
                        "logical_cpus",
                        jnum(
                            std::thread::available_parallelism()
                                .map(|n| n.get() as f64)
                                .unwrap_or(-1.0),
                        ),
                    ),
                    (
                        "config",
                        jstring(
                            io::config_dir(opts.config_dir.clone())
                                .display()
                                .to_string(),
                        ),
                    ),
                    (
                        "sources",
                        io::json::Value::Arr(vec![jstring("real"), jstring("fake")]),
                    ),
                ]));
                return Ok(());
            }
            println!("manager {}", env!("CARGO_PKG_VERSION"));
            println!("os: {} {}", std::env::consts::OS, std::env::consts::ARCH);
            println!(
                "logical CPUs: {:?}",
                std::thread::available_parallelism().map(|n| n.get())
            );
            println!(
                "config: {}",
                io::config_dir(opts.config_dir.clone()).display()
            );
            println!("sources: real (OS), fake (scripted)");
            println!("this command never lists processes or command lines");
            return Ok(());
        }
        "schema" => {
            let commands: Vec<_> = [
                ("list", vec!["--top", "--sort", "--filter", "--csv"]),
                ("info", vec!["<pid|name>"]),
                ("stats", vec!["--ledger", "--history N"]),
                ("why", vec!["<pid|name>"]),
                (
                    "export",
                    vec!["<csv|json|md|tree>", "[file]", "--top", "--filter"],
                ),
                ("slow", vec![]),
                ("port", vec!["<port>"]),
                (
                    "alerts",
                    vec!["[list|add|remove|pause|resume|explain|check]"],
                ),
                ("notify", vec!["<message>"]),
                ("--show-notification", vec!["<message> (internal helper)"]),
                ("snapshot", vec!["<save|open|list|show>", "[file]"]),
                (
                    "kill",
                    vec!["<pid|name>", "[--force] [--tree] [--all] [--dry-run]"],
                ),
                ("suspend", vec!["<pid>", "[--dry-run]"]),
                ("resume", vec!["<pid>", "[--dry-run]"]),
                ("priority", vec!["<pid>", "<level>", "[--dry-run]"]),
                ("tame", vec!["<pid>", "<level>", "<secs>", "[--dry-run]"]),
                ("audit", vec!["[--tail N]"]),
                (
                    "settings",
                    vec![
                        "[key=value]",
                        "launch_at_login",
                        "start_minimized",
                        "refresh_ms",
                        "cpu_convention",
                        "sort_mode",
                        "only_my_processes",
                        "hide_system",
                        "theme",
                        "auto_update",
                        "notifications",
                        "native_notifications",
                    ],
                ),
                ("scenarios", vec![]),
                ("capabilities", vec![]),
                ("schema", vec![]),
                ("--diagnose", vec![]),
                ("--help | -h | --version | --render", vec![]),
            ]
            .into_iter()
            .map(|(name, args)| {
                io::json::object(vec![
                    ("name", jstring(name)),
                    (
                        "args",
                        io::json::Value::Arr(args.into_iter().map(jstring).collect()),
                    ),
                    (
                        "formats",
                        io::json::Value::Arr(vec![jstring("text"), jstring("json")]),
                    ),
                ])
            })
            .collect();
            let errors: Vec<_> = [
                (1, "error"),
                (2, "usage"),
                (3, "not_found"),
                (4, "unavailable"),
                (5, "refused"),
                (6, "io"),
            ]
            .into_iter()
            .map(|(code, kind)| {
                io::json::object(vec![("code", jnum(code as f64)), ("kind", jstring(kind))])
            })
            .collect();
            print_json(&io::json::object(vec![
                ("schema_version", jnum(1.0)),
                ("global_options", io::json::Value::Arr(vec![
                    jstring("--source"), jstring("--config-dir"), jstring("--top"),
                    jstring("--sort"), jstring("--filter"), jstring("--json"),
                    jstring("--csv"), jstring("--no-redact"), jstring("--fake-clock"),
                ])),
                ("commands", io::json::Value::Arr(commands)),
                ("errors", io::json::Value::Arr(errors)),
                (
                    "unavailable",
                    io::json::object(vec![
                        ("json", io::json::object(vec![("u", jstring("Reason"))])),
                        ("csv", jstring("unavailable")),
                    ]),
                ),
                (
                    "note",
                    jstring("Machine output goes to stdout; errors go to stderr as JSON when --json is set."),
                ),
            ]));
            return Ok(());
        }
        "audit" => return audit_command(&opts),
        "snapshot"
            if !matches!(
                opts.command.get(1).map(String::as_str),
                Some("open") | Some("list") | Some("show") | Some("save") | None
            ) =>
        {
            // `save` needs a snapshot; every other subcommand is handled above.
            return Err(CliError::usage(format!(
                "unknown snapshot command '{}'",
                opts.command.get(1).map(String::as_str).unwrap_or("save")
            )));
        }
        "alerts" if !opts.command.get(1).is_some_and(|s| s == "check") => {
            return alerts_command(&opts);
        }
        "--restore-priority" => {
            let values = &opts.command[1..];
            if values.len() < 6 {
                return Err(CliError::usage("--restore-priority needs 6 arguments"));
            }
            let pid: u32 = values[0].parse().map_err(|_| CliError::usage("bad pid"))?;
            let level: i32 = values[1]
                .parse()
                .map_err(|_| CliError::usage("bad level"))?;
            let seconds: u64 = values[2]
                .parse()
                .map_err(|_| CliError::usage("bad seconds"))?;
            let start: i64 = values[3]
                .parse()
                .map_err(|_| CliError::usage("bad start"))?;
            let wall: i64 = values[4].parse().map_err(|_| CliError::usage("bad wall"))?;
            let dir = std::path::PathBuf::from(&values[5]);
            std::thread::sleep(std::time::Duration::from_secs(seconds.min(3600)));
            let mut log = AuditLog::new(&dir);
            let (result, detail) = match crate::sys::actions::set_priority(pid, level) {
                Ok(()) => ("ok", "priority restored".to_owned()),
                Err(e) => ("failed", format!("restore failed: {e}")),
            };
            let _ = log.record(wall, "tame:end", pid, start, result, &detail);
            return Ok(());
        }
        "--show-notification" => {
            #[cfg(any(target_os = "windows", manager_check_win))]
            {
                let message = opts.command[1..].join(" ");
                crate::platform::show_notification_window(&message);
                return Ok(());
            }
            #[cfg(not(any(target_os = "windows", manager_check_win)))]
            {
                return Err(CliError::unavailable(
                    "custom notification window is Windows-only",
                ));
            }
        }
        "notify" => {
            let message = opts.command[1..].join(" ").trim().to_owned();
            if message.is_empty() {
                return Err(CliError::usage("notify needs a message"));
            }
            let delivery = alert::notify(&message);
            if opts.json {
                print_json(&io::json::object(vec![
                    ("ok", jbool(delivery != "unavailable")),
                    ("message", jstring(crate::model::sanitize(&message, 512))),
                    ("delivery", jstring(delivery)),
                ]));
            } else {
                println!("{}", crate::model::sanitize(&message, 512));
            }
            return Ok(());
        }
        "snapshot" if opts.command.get(1).is_some_and(|s| s == "list") => {
            let dir = io::config_dir(opts.config_dir.clone());
            let mut files: Vec<String> = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
                .filter_map(|entry| {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    name.ends_with(".manager.json").then_some(name)
                })
                .collect();
            files.sort();
            if opts.json {
                print_json(&io::json::object(vec![(
                    "snapshots",
                    io::json::Value::Arr(files.into_iter().map(jstring).collect()),
                )]));
            } else {
                for file in files {
                    println!("{file}");
                }
            }
            return Ok(());
        }
        "snapshot" if opts.command.get(1).is_some_and(|s| s == "show") => {
            let file = opts
                .command
                .get(2)
                .ok_or_else(|| CliError::usage("snapshot show needs a file"))?;
            let path = snapshot_path(&opts, file);
            let snap = io::snapshot::load(&path).map_err(CliError::io)?;
            return list(&opts, &snap).map_err(CliError::from);
        }
        "scenarios" => {
            if opts.json {
                print_json(&io::json::object(vec![(
                    "scenarios",
                    io::json::Value::Arr(SCENARIOS.iter().map(|name| jstring(*name)).collect()),
                )]));
            } else {
                for name in SCENARIOS {
                    println!("{name}");
                }
            }
            return Ok(());
        }
        "settings" => {
            let dir = opts.config_dir.clone();
            let mut settings =
                Settings::load_in_checked(dir.clone()).map_err(|e| CliError::io(e.to_string()))?;
            if let Some(assignment) = opts.command.get(1) {
                let launch_changed = assignment
                    .split_once('=')
                    .is_some_and(|(key, _)| key.trim() == "launch_at_login");
                let message = settings.set(assignment).map_err(CliError::usage)?;
                settings
                    .save_in(dir)
                    .map_err(|e| CliError::io(e.to_string()))?;
                // With an explicit config dir we never touch the real OS
                // autostart entry: agent scripts must stay hermetic.
                let autostart_skipped = launch_changed && opts.config_dir.is_some();
                if launch_changed && !autostart_skipped {
                    platform::set_launch_at_login(settings.launch_at_login)
                        .map_err(|e| CliError::io(e.to_string()))?;
                }
                if opts.json {
                    print_json(&io::json::object(vec![
                        ("ok", jbool(true)),
                        ("message", jstring(message)),
                        ("autostart_skipped", jbool(autostart_skipped)),
                    ]));
                } else {
                    println!("{message}");
                }
            } else if opts.json {
                print_json(&io::json::object(vec![
                    ("launch_at_login", jbool(settings.launch_at_login)),
                    ("start_minimized", jbool(settings.start_minimized)),
                    ("refresh_ms", jnum(settings.refresh_ms as f64)),
                    (
                        "cpu_convention",
                        jstring(match settings.cpu_convention {
                            crate::settings::CpuConvention::Machine => "machine",
                            crate::settings::CpuConvention::Core => "core",
                        }),
                    ),
                    (
                        "sort_mode",
                        jstring(match settings.sort_mode {
                            crate::settings::SortMode::Responsive => "responsive",
                            crate::settings::SortMode::Lazy => "lazy",
                        }),
                    ),
                    ("only_my_processes", jbool(settings.only_my_processes)),
                    ("hide_system", jbool(settings.hide_system)),
                    (
                        "theme",
                        jstring(match settings.theme {
                            crate::settings::ThemeChoice::Auto => "auto",
                            crate::settings::ThemeChoice::Light => "light",
                            crate::settings::ThemeChoice::Medium => "medium",
                            crate::settings::ThemeChoice::Dark => "dark",
                        }),
                    ),
                    ("auto_update", jbool(settings.auto_update)),
                    ("notifications", jbool(settings.notifications)),
                    ("native_notifications", jbool(settings.native_notifications)),
                ]));
            } else {
                println!("launch_at_login = {}", settings.launch_at_login);
                println!("start_minimized = {}", settings.start_minimized);
                println!("refresh_ms = {}", settings.refresh_ms);
                println!("cpu_convention = {:?}", settings.cpu_convention);
                println!("sort_mode = {:?}", settings.sort_mode);
                println!("only_my_processes = {}", settings.only_my_processes);
                println!("hide_system = {}", settings.hide_system);
                println!("theme = {:?}", settings.theme);
                println!("auto_update = {}", settings.auto_update);
                println!("notifications = {}", settings.notifications);
                println!("native_notifications = {}", settings.native_notifications);
            }
            return Ok(());
        }
        "snapshot" if opts.command.get(1).is_some_and(|s| s == "open") => {
            let file = opts
                .command
                .get(2)
                .ok_or_else(|| CliError::usage("snapshot open needs a file"))?;
            let path = snapshot_path(&opts, file);
            let snap = io::snapshot::load(&path).map_err(CliError::io)?;
            let caps: Vec<_> = snap.capabilities.iter().copied().collect();
            return stats(&opts, &snap, &caps, "snapshot").map_err(CliError::from);
        }
        _ => {}
    }

    const KNOWN: &[&str] = &[
        "list",
        "info",
        "stats",
        "why",
        "alerts",
        "export",
        "snapshot",
        "port",
        "slow",
        "kill",
        "suspend",
        "resume",
        "priority",
        "tame",
        "capabilities",
        "--show-notification",
    ];
    if !KNOWN.contains(&opts.command[0].as_str()) {
        return Err(CliError::usage(format!(
            "unknown command '{}' (try --help)",
            opts.command[0]
        )));
    }
    let (snap, capabilities, source_name) =
        sample_twice(&opts.source, opts.fake_clock).map_err(CliError::usage)?;
    ACTION_CLOCK.with(|clock| clock.set(snap.taken_at_wall));
    if source_name == "unsupported" {
        return Err(CliError::unavailable(
            "this OS has no live process source; use --source fake:<scenario> for scripted data",
        ));
    }
    match opts.command[0].as_str() {
        "capabilities" => {
            let caps: Vec<_> = capabilities
                .iter()
                .map(|c| jstring(format!("{c:?}")))
                .collect();
            if opts.json {
                print_json(&io::json::object(vec![
                    ("source", jstring(source_name)),
                    ("capabilities", io::json::Value::Arr(caps)),
                ]));
            } else {
                for cap in capabilities {
                    println!("{cap:?}");
                }
            }
            Ok(())
        }
        "list" => list(&opts, &snap).map_err(CliError::from),
        "info" => {
            let target = opts.command.get(1).ok_or("info needs a pid or name")?;
            let p = resolve(&snap, target)?;
            info(&opts, p);
            Ok(())
        }
        "stats" => stats(&opts, &snap, &capabilities, &source_name).map_err(CliError::from),
        "why" => {
            let target = opts
                .command
                .get(1)
                .ok_or_else(|| CliError::usage("why needs a pid or name"))?;
            let p = resolve(&snap, target)?;
            let lines: Vec<_> = explain::why_running(&snap, p.id);
            if opts.json {
                print_json(&io::json::object(vec![
                    ("pid", jnum(p.id.pid as f64)),
                    ("start", jnum(p.id.start as f64)),
                    ("lines", lines_json(&lines)),
                ]));
            } else {
                for line in &lines {
                    println!("[{}] {}", line.confidence, line.text);
                }
            }
            Ok(())
        }
        "alerts" if opts.command.get(1).is_some_and(|s| s == "check") => {
            let rules = alert::load_in(opts.config_dir.clone()).map_err(CliError::from)?;
            let mut state = alert::AlertState::default();
            // A one-shot check has no history: treat the condition as already
            // sustained so a rule with `for 30s` can still be tested now.
            state.prime(&rules, snap.taken_at_wall);
            let cancelled = alert::expire(&snap, &rules, &mut state);
            let fired = alert::evaluate(&snap, &rules, &mut state);
            if opts.json {
                print_json(&io::json::object(vec![
                    (
                        "cancelled",
                        io::json::Value::Arr(
                            cancelled.iter().map(|name| jstring(name.clone())).collect(),
                        ),
                    ),
                    (
                        "fired",
                        io::json::Value::Arr(
                            fired
                                .iter()
                                .map(|item| {
                                    io::json::object(vec![
                                        ("name", jstring(crate::model::sanitize(&item.name, 128))),
                                        ("subject", jstring(item.subject.clone())),
                                        ("op", jstring(item.op.to_string())),
                                        ("value", jnum(item.value)),
                                        ("threshold", jnum(item.threshold)),
                                        (
                                            "pid",
                                            match item.pid {
                                                Some(pid) => jnum(pid as f64),
                                                None => io::json::Value::Null,
                                            },
                                        ),
                                        (
                                            "message",
                                            jstring(crate::model::sanitize(&item.message, 512)),
                                        ),
                                    ])
                                })
                                .collect(),
                        ),
                    ),
                ]));
            } else if fired.is_empty() {
                println!("no alerts fired");
            }
            for item in &fired {
                if !opts.json {
                    println!("{}", item.message);
                    alert::notify(&item.message);
                }
            }
            Ok(())
        }
        "export" => export(&opts, &snap),
        "snapshot" => {
            let sub = opts.command.get(1).map(String::as_str).unwrap_or("save");
            if sub != "save" {
                return Err(CliError::usage(format!("unknown snapshot command '{sub}'")));
            }
            let path = match opts.command.get(2) {
                Some(p) => std::path::PathBuf::from(p),
                None => io::config_dir(opts.config_dir.clone())
                    .join(format!("snapshot-{}.manager.json", snap.taken_at_wall)),
            };
            if opts.no_redact {
                eprintln!("manager: warning — this snapshot contains command lines and may include secrets");
            }
            io::snapshot::save(&path, &snap, !opts.no_redact)?;
            println!("{}", path.display());
            Ok(())
        }
        "port" => {
            let port: u16 = opts
                .command
                .get(1)
                .ok_or_else(|| CliError::usage("port needs a number"))?
                .parse()
                .map_err(|_| CliError::usage("port must be 0-65535"))?;
            let found: Vec<_> = snap
                .connections
                .iter()
                .filter(|c| c.local_port == port)
                .collect();
            if opts.json {
                let connections: Vec<_> = found
                    .iter()
                    .map(|conn| {
                        let why = conn
                            .pid
                            .and_then(|pid| snap.find_pid(pid))
                            .map(|p| explain::why_running(&snap, p.id))
                            .unwrap_or_default();
                        io::json::object(vec![
                            ("protocol", jstring(conn.protocol.clone())),
                            ("local_port", jnum(conn.local_port as f64)),
                            ("state", jstring(conn.state.clone())),
                            (
                                "pid",
                                match conn.pid {
                                    Some(pid) => jnum(pid as f64),
                                    None => io::json::Value::Null,
                                },
                            ),
                            ("remote", jstring(crate::model::sanitize(&conn.remote, 256))),
                            ("why", lines_json(&why)),
                        ])
                    })
                    .collect();
                print_json(&io::json::object(vec![
                    ("port", jnum(port as f64)),
                    ("connections", io::json::Value::Arr(connections)),
                ]));
                return Ok(());
            }
            if found.is_empty() {
                println!("no connection on port {port} in this snapshot");
            }
            for conn in found {
                println!(
                    "{} {} {} pid {:?} {}",
                    conn.protocol,
                    conn.local_port,
                    conn.state,
                    conn.pid,
                    crate::model::sanitize(&conn.remote, 256)
                );
                if let Some(pid) = conn.pid {
                    if let Some(p) = snap.find_pid(pid) {
                        for line in explain::why_running(&snap, p.id) {
                            println!("[{}] {}", line.confidence, line.text);
                        }
                    }
                }
            }
            Ok(())
        }
        "slow" => {
            let lines: Vec<_> = explain::why_slow(&snap);
            if opts.json {
                print_json(&io::json::object(vec![("lines", lines_json(&lines))]));
            } else {
                for line in &lines {
                    println!("[{}] {}", line.confidence, line.text);
                }
            }
            Ok(())
        }
        "kill" => {
            let target = opts.command.get(1).ok_or("kill needs a pid or name")?;
            let mut options = KillOptions::default();
            let mut saw_flag = false;
            for flag in &opts.command[2..] {
                saw_flag = true;
                match flag.as_str() {
                    "--force" => options.force = true,
                    "--tree" => options.tree = true,
                    "--all" => options.all = true,
                    "--dry-run" => options.dry_run = true,
                    other => return Err(CliError::usage(format!("unknown kill option '{other}'"))),
                }
            }
            let _ = saw_flag;
            let dir = io::config_dir(opts.config_dir.clone());
            let mut audit = AuditLog::new(&dir);
            let clock = FakeClock {
                wall: snap.taken_at_wall,
                mono: snap.taken_at_mono,
            };
            let ids =
                act::kill(&snap, target, options, &mut audit, &clock).map_err(action_error)?;
            if opts.json {
                let targets: Vec<_> = ids
                    .iter()
                    .map(|id| {
                        let action = if options.dry_run {
                            "kill:dry-run"
                        } else {
                            "kill"
                        };
                        io::json::object(vec![
                            ("pid", jnum(id.pid as f64)),
                            ("start", jnum(id.start as f64)),
                            (
                                "audit_id",
                                jstring(io::audit_id(snap_wall(), action, id.pid, id.start)),
                            ),
                        ])
                    })
                    .collect();
                let mut fields = vec![
                    ("action", jstring("kill")),
                    ("force", jbool(options.force)),
                    ("tree", jbool(options.tree)),
                    ("dry_run", jbool(options.dry_run)),
                    (
                        "result",
                        jstring(if options.dry_run { "dry_run" } else { "ok" }),
                    ),
                    ("count", jnum(targets.len() as f64)),
                ];
                if targets.len() == 1 {
                    fields.push((
                        "audit_id",
                        targets[0]
                            .get("audit_id")
                            .and_then(|v| v.as_str())
                            .map(jstring)
                            .unwrap_or(io::json::Value::Null),
                    ));
                }
                fields.push(("targets", io::json::Value::Arr(targets)));
                print_json(&io::json::object(fields));
            } else {
                for id in ids {
                    println!("{}@{}", id.pid, id.start);
                }
            }
            Ok(())
        }
        "suspend" | "resume" => {
            let pid: u32 = opts
                .command
                .get(1)
                .ok_or_else(|| CliError::usage("command needs a pid"))?
                .parse()
                .map_err(|_| CliError::usage("pid must be a number"))?;
            let dry = action_flags(&opts.command[2..])?;
            let signal = if opts.command[0] == "suspend" {
                Signal::Suspend
            } else {
                Signal::Resume
            };
            let start = snap
                .find_pid(pid)
                .map(|p| p.id.start)
                .unwrap_or(snap.taken_at_wall);
            let dir = io::config_dir(opts.config_dir.clone());
            let mut audit = AuditLog::new(&dir);
            if dry {
                let detail = format!("would {}", signal_name(signal));
                let _ = audit.record(
                    snap.taken_at_wall,
                    "control:dry-run",
                    pid,
                    start,
                    "dry-run",
                    &detail,
                );
                control_result(&opts, "control", pid, start, true, vec![]);
                if !opts.json {
                    println!("would {} pid {pid} (dry run)", opts.command[0]);
                }
                return Ok(());
            }
            let clock = FakeClock {
                wall: snap.taken_at_wall,
                mono: snap.taken_at_mono,
            };
            act::control(&snap, pid, signal, &mut audit, &clock).map_err(action_error)?;
            control_result(&opts, "control", pid, start, false, vec![]);
            if !opts.json {
                println!("{} pid {pid}", opts.command[0]);
            }
            Ok(())
        }
        "priority" | "tame" => {
            let is_tame = opts.command[0] == "tame";
            let pid: u32 = opts
                .command
                .get(1)
                .ok_or_else(|| CliError::usage("command needs a pid"))?
                .parse()
                .map_err(|_| CliError::usage("pid must be a number"))?;
            let level: i32 = opts
                .command
                .get(2)
                .ok_or_else(|| CliError::usage("command needs a priority level"))?
                .parse()
                .map_err(|_| CliError::usage("level must be -20..19"))?;
            let seconds: u64 = if is_tame {
                opts.command
                    .get(3)
                    .ok_or_else(|| CliError::usage("tame needs a duration in seconds"))?
                    .parse()
                    .map_err(|_| CliError::usage("duration must be a number"))?
            } else {
                0
            };
            let dry = action_flags(&opts.command[if is_tame { 4 } else { 3 }..])?;
            let start = snap
                .find_pid(pid)
                .map(|p| p.id.start)
                .unwrap_or(snap.taken_at_wall);
            let extra = if is_tame {
                vec![
                    ("level", jnum(level as f64)),
                    ("seconds", jnum(seconds as f64)),
                ]
            } else {
                vec![("level", jnum(level as f64))]
            };
            let dir = io::config_dir(opts.config_dir.clone());
            let mut audit = AuditLog::new(&dir);
            if dry {
                let action = if is_tame { "tame" } else { "priority" };
                let detail = if is_tame {
                    format!("would set level {level} for {seconds}s")
                } else {
                    format!("would set level {level}")
                };
                let _ = audit.record(
                    snap.taken_at_wall,
                    &format!("{action}:dry-run"),
                    pid,
                    start,
                    "dry-run",
                    &detail,
                );
                control_result(&opts, action, pid, start, true, extra);
                if !opts.json {
                    if is_tame {
                        println!("would tame pid {pid} for {seconds}s (dry run)");
                    } else {
                        println!("would set priority {level} for pid {pid} (dry run)");
                    }
                }
                return Ok(());
            }
            let clock = FakeClock {
                wall: snap.taken_at_wall,
                mono: snap.taken_at_mono,
            };
            if is_tame {
                let (current, actual_start, wall) =
                    act::tame_begin(&snap, pid, level, seconds, &mut audit, &clock)
                        .map_err(action_error)?;
                let helper = vec![
                    "--restore-priority".to_owned(),
                    pid.to_string(),
                    current.to_string(),
                    seconds.min(3600).to_string(),
                    actual_start.to_string(),
                    wall.to_string(),
                    dir.display().to_string(),
                ];
                if !crate::platform::spawn_detached(&helper) {
                    // Fail safe: never leave a process at the wrong priority.
                    let _ = crate::sys::actions::set_priority(pid, current);
                    return Err(CliError::io(
                        "could not start the restore helper; priority was restored immediately",
                    ));
                }
                control_result(&opts, "tame:start", pid, actual_start, false, extra);
            } else {
                act::priority(&snap, pid, level, &mut audit, &clock).map_err(action_error)?;
                control_result(&opts, "priority", pid, start, false, extra);
            }
            if !opts.json {
                println!("{} set for pid {pid}", opts.command[0]);
            }
            Ok(())
        }
        other => Err(CliError::usage(format!(
            "unknown command '{other}' (try --help)"
        ))),
    }
}

fn parse_tail(opts: &Options) -> Result<Option<usize>, CliError> {
    for (index, arg) in opts.command.iter().enumerate() {
        if let Some(value) = arg.strip_prefix("--tail=") {
            return Ok(Some(
                value
                    .parse()
                    .map_err(|_| CliError::usage("--tail needs a number"))?,
            ));
        }
        if arg == "--tail" {
            let value = opts
                .command
                .get(index + 1)
                .ok_or_else(|| CliError::usage("--tail needs a number"))?;
            return Ok(Some(
                value
                    .parse()
                    .map_err(|_| CliError::usage("--tail needs a number"))?,
            ));
        }
    }
    Ok(None)
}

fn audit_command(opts: &Options) -> Result<(), CliError> {
    let dir = io::config_dir(opts.config_dir.clone());
    let text = AuditLog::new(&dir)
        .read_all()
        .map_err(|e| CliError::io(e.to_string()))?;
    let tail = parse_tail(opts)?;
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let (entries, invalid): (Vec<_>, usize) = if opts.json {
        let mut entries = Vec::new();
        let mut invalid = 0;
        for line in &lines {
            match io::json::parse(line) {
                Ok(value) => entries.push(value),
                Err(_) => invalid += 1,
            }
        }
        (entries, invalid)
    } else {
        (Vec::new(), 0)
    };
    if opts.json {
        let mut entries = entries;
        if let Some(n) = tail {
            let skip = entries.len().saturating_sub(n);
            entries = entries.into_iter().skip(skip).collect();
        }
        print_json(&io::json::object(vec![
            ("entries", io::json::Value::Arr(entries)),
            ("invalid_lines", jnum(invalid as f64)),
            ("sources", jstring("audit.1.log + audit.log")),
        ]));
    } else {
        let mut lines = lines;
        if let Some(n) = tail {
            let skip = lines.len().saturating_sub(n);
            lines = lines.into_iter().skip(skip).collect();
        }
        for line in lines {
            println!("{line}");
        }
    }
    Ok(())
}

fn signal_name(signal: Signal) -> &'static str {
    match signal {
        Signal::Terminate => "terminate",
        Signal::ForceKill => "force kill",
        Signal::Suspend => "suspend",
        Signal::Resume => "resume",
    }
}

fn control_result(
    opts: &Options,
    action: &str,
    pid: u32,
    start: i64,
    dry: bool,
    extra: Vec<(&str, io::json::Value)>,
) {
    if !opts.json {
        return;
    }
    let audit_action = if dry {
        format!("{action}:dry-run")
    } else {
        action.to_owned()
    };
    let mut fields = vec![
        ("action", jstring(action)),
        ("pid", jnum(pid as f64)),
        ("start", jnum(start as f64)),
        ("result", jstring(if dry { "dry_run" } else { "ok" })),
        ("dry_run", jbool(dry)),
        (
            "audit_id",
            jstring(io::audit_id(snap_wall(), &audit_action, pid, start)),
        ),
    ];
    fields.extend(extra);
    print_json(&io::json::object(fields));
}

thread_local! {
    static ACTION_CLOCK: Cell<i64> = const { Cell::new(0) };
}

fn snap_wall() -> i64 {
    ACTION_CLOCK.with(Cell::get)
}

fn action_error(error: act::ActError) -> CliError {
    use act::ActError;
    match error {
        ActError::NotFound(_) => CliError::not_found(error.to_string()),
        ActError::MultipleMatches(_) => CliError::refused(error.to_string()),
        ActError::Protected(_) => CliError::refused(error.to_string()),
        ActError::Os(Action::Unsupported(_)) => CliError::unavailable(error.to_string()),
        ActError::Os(Action::Os(5 | 13 | 1)) => CliError::unavailable(error.to_string()),
        ActError::Os(Action::Os(_)) => CliError::from(error.to_string()),
        ActError::Io(_) => CliError::io(error.to_string()),
    }
}

fn resolve<'a>(
    snap: &'a Snapshot,
    target: &str,
) -> Result<&'a crate::model::ProcessRecord, CliError> {
    if target.trim().is_empty() {
        return Err(CliError::usage("target must not be empty"));
    }
    if let Ok(pid) = target.parse::<u32>() {
        snap.find_pid(pid)
            .ok_or_else(|| CliError::not_found(format!("no process with pid {pid}")))
    } else {
        let needle = target.to_ascii_lowercase();
        snap.processes
            .iter()
            .find(|p| p.name.to_ascii_lowercase().contains(&needle))
            .ok_or_else(|| CliError::not_found(format!("no process matching '{target}'")))
    }
}

/// Validate trailing flags on actions and report whether this is a dry run.
fn action_flags(args: &[String]) -> Result<bool, CliError> {
    let mut dry = false;
    for flag in args {
        match flag.as_str() {
            "--dry-run" => dry = true,
            other => return Err(CliError::usage(format!("unknown action option '{other}'"))),
        }
    }
    Ok(dry)
}

fn history_arg(opts: &Options) -> Result<Option<usize>, CliError> {
    for (index, arg) in opts.command.iter().enumerate() {
        if let Some(value) = arg.strip_prefix("--history=") {
            return Ok(Some(
                value
                    .parse()
                    .map_err(|_| CliError::usage("bad --history"))?,
            ));
        }
        if arg == "--history" {
            let value = opts
                .command
                .get(index + 1)
                .ok_or_else(|| CliError::usage("--history needs N"))?;
            return Ok(Some(
                value
                    .parse()
                    .map_err(|_| CliError::usage("bad --history"))?,
            ));
        }
    }
    Ok(None)
}

fn sort_value(p: &crate::model::ProcessRecord, key: &str) -> f64 {
    match key {
        "cpu" => p.cpu_pct.value().unwrap_or(-1.0) as f64,
        "mem" => p.mem.value().unwrap_or(0) as f64,
        "pid" => p.id.pid as f64,
        "name" => 0.0,
        _ => 0.0,
    }
}

fn rows_json(rows: &[&crate::model::ProcessRecord]) -> String {
    let values: Vec<_> = rows
        .iter()
        .map(|p| {
            io::json::object(vec![
                ("pid", jnum(p.id.pid as f64)),
                ("start", jnum(p.id.start as f64)),
                ("name", jstring(p.display_name())),
                ("state", jstring(p.state.as_str())),
                ("cpu_pct", metric_json(p.cpu_pct.map(|v| v as f64))),
                ("mem", metric_json(p.mem.map(|v| v as f64))),
            ])
        })
        .collect();
    io::json::stringify(&io::json::object(vec![(
        "processes",
        io::json::Value::Arr(values),
    )]))
}

fn export(opts: &Options, snap: &Snapshot) -> Result<(), CliError> {
    let format = opts
        .command
        .get(1)
        .ok_or_else(|| CliError::usage("export needs a format"))?
        .as_str();
    let expression = match opts.filter.as_deref() {
        Some(spec) if spec.starts_with('@') => {
            let path = io::config_dir(opts.config_dir.clone()).join("filters.cfg");
            let text = std::fs::read_to_string(path).map_err(|e| CliError::io(e.to_string()))?;
            let saved = query::parse_saved_filters(&text).map_err(CliError::usage)?;
            Some(
                saved
                    .get(&spec[1..])
                    .ok_or_else(|| CliError::usage("unknown saved filter"))?
                    .clone(),
            )
        }
        other => other.map(str::to_owned),
    };
    let mut rows = query::filter(snap, expression.as_deref().unwrap_or(""));
    if opts.sort == "name" {
        rows.sort_by(|a, b| a.name.cmp(&b.name));
    } else {
        rows.sort_by(|a, b| sort_value(b, &opts.sort).total_cmp(&sort_value(a, &opts.sort)));
    }
    if let Some(top) = opts.top {
        rows.truncate(top);
    }
    let text = match format {
        "csv" => {
            let mut out = String::from("pid,start,name,state,cpu_pct,mem_bytes,threads,cpu_time\n");
            for p in &rows {
                out.push_str(&format!(
                    "{},{},{},{},{},{},{},{}\n",
                    p.id.pid,
                    p.id.start,
                    io::csv_cell(&p.display_name()),
                    io::csv_cell(p.state.as_str()),
                    p.cpu_pct.value().unwrap_or(-1.0),
                    p.mem.value().unwrap_or(0),
                    p.threads.value().unwrap_or(0),
                    p.cpu_time.value().unwrap_or(-1.0),
                ));
            }
            out
        }
        "json" => format!("{}\n", rows_json(&rows)),
        "md" => {
            let mut out =
                String::from("| PID | Name | State | CPU% | Memory |\n|---|---|---|---|---|\n");
            for p in &rows {
                out.push_str(&format!(
                    "| {} | {} | {} | {} | {} |\n",
                    p.id.pid,
                    io::csv_cell(&p.display_name()),
                    p.state.as_str(),
                    format_metric(p.cpu_pct, 1),
                    format_bytes(p.mem),
                ));
            }
            out
        }
        "tree" => {
            let mut out = String::new();
            let tree = query::tree(snap);
            let visible: std::collections::HashSet<_> = rows.iter().map(|p| p.id).collect();
            fn render(
                nodes: &[query::Node<'_>],
                visible: &std::collections::HashSet<crate::model::ProcessId>,
                out: &mut String,
            ) {
                for node in nodes {
                    if visible.contains(&node.process.id) {
                        out.push_str(&format!(
                            "{}{} ({})\n",
                            "  ".repeat(node.depth),
                            node.process.display_name(),
                            node.process.id.pid
                        ));
                    }
                    render(&node.children, visible, out);
                }
            }
            render(&tree, &visible, &mut out);
            out
        }
        other => return Err(CliError::usage(format!("unknown export format '{other}'"))),
    };
    if let Some(path) = opts.command.get(2) {
        std::fs::write(path, text).map_err(|e| CliError::io(e.to_string()))?;
    } else {
        print!("{text}");
    }
    Ok(())
}

fn list(opts: &Options, snap: &Snapshot) -> Result<(), String> {
    let expression = match opts.filter.as_deref() {
        Some(spec) if spec.starts_with('@') => {
            let name = &spec[1..];
            let path = io::config_dir(opts.config_dir.clone()).join("filters.cfg");
            let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
            let saved = query::parse_saved_filters(&text)?;
            Some(
                saved
                    .get(name)
                    .ok_or_else(|| format!("no saved filter '{name}'"))?
                    .clone(),
            )
        }
        other => other.map(str::to_owned),
    };
    let mut rows = query::filter(snap, expression.as_deref().unwrap_or(""));
    if opts.sort == "name" {
        rows.sort_by(|a, b| a.name.cmp(&b.name));
    } else {
        rows.sort_by(|a, b| sort_value(b, &opts.sort).total_cmp(&sort_value(a, &opts.sort)));
    }
    if let Some(top) = opts.top {
        rows.truncate(top);
    }
    if opts.json {
        list_json(&rows);
    } else if opts.csv {
        println!("pid,start,name,state,cpu_pct,mem_bytes,threads,cpu_time");
        for p in &rows {
            println!(
                "{},{},{},{},{},{},{},{}",
                p.id.pid,
                p.id.start,
                io::csv_cell(&p.display_name()),
                io::csv_cell(p.state.as_str()),
                p.cpu_pct
                    .value()
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "unavailable".into()),
                p.mem.value().unwrap_or(0),
                p.threads.value().unwrap_or(0),
                p.cpu_time
                    .value()
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "unavailable".into()),
            );
        }
    } else {
        println!(
            "{:>7}  {:<22} {:<16} {:>7} {:>10} {:>6}",
            "PID", "NAME", "STATE", "CPU%", "MEM", "THREADS"
        );
        for p in &rows {
            println!(
                "{:>7}  {:<22} {:<16} {:>7} {:>10} {:>6}",
                p.id.pid,
                truncate(&p.display_name(), 22),
                truncate(p.state.as_str(), 16),
                format_metric(p.cpu_pct, 1),
                format_bytes(p.mem),
                format_metric(p.threads, 0),
            );
        }
        for exited in &snap.exited {
            println!(
                "{:>7}  {:<22} {:<16} {:>7} {:>10} {:>6}",
                exited.id.pid,
                truncate(&exited.name, 22),
                "exited",
                "—",
                format_bytes(exited.peak_mem),
                "—",
            );
        }
        if rows.is_empty() && snap.exited.is_empty() {
            println!("No processes in this snapshot.");
        }
    }
    Ok(())
}

fn list_json(rows: &[&crate::model::ProcessRecord]) {
    println!("{}", rows_json(rows));
}

/// Resolve a snapshot argument: literal paths win, otherwise a name from
/// `snapshot list` is looked up in the config folder.
fn snapshot_path(opts: &Options, file: &str) -> std::path::PathBuf {
    let path = std::path::PathBuf::from(file);
    if path.is_absolute() || path.exists() {
        path
    } else {
        io::config_dir(opts.config_dir.clone()).join(path)
    }
}

fn alerts_path(opts: &Options) -> std::path::PathBuf {
    io::config_dir(opts.config_dir.clone()).join("alerts.cfg")
}

fn alerts_command(opts: &Options) -> Result<(), CliError> {
    let path = alerts_path(opts);
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let rules = alert::parse(&text).map_err(CliError::usage)?;
    match opts.command.get(1).map(String::as_str).unwrap_or("list") {
        "list" => {
            if opts.json {
                print_json(&io::json::object(vec![(
                    "rules",
                    io::json::Value::Arr(
                        rules
                            .iter()
                            .map(|rule| {
                                io::json::object(vec![
                                    ("name", jstring(rule.name.clone())),
                                    ("subject", jstring(rule.subject.clone())),
                                    ("op", jstring(rule.op.to_string())),
                                    ("threshold", jnum(rule.threshold)),
                                    ("sustain_secs", jnum(rule.sustain_secs as f64)),
                                    ("cooldown_secs", jnum(rule.cooldown_secs as f64)),
                                    ("paused", jbool(rule.paused)),
                                    ("rule", jstring(alert::format_rule(rule))),
                                ])
                            })
                            .collect(),
                    ),
                )]));
            } else {
                for rule in &rules {
                    println!("{}", alert::format_rule(rule));
                }
            }
            Ok(())
        }
        "add" => {
            let line = opts
                .command
                .get(2)
                .ok_or_else(|| CliError::usage("alerts add needs a rule line"))?;
            let mut next = alert::parse(line).map_err(CliError::usage)?;
            if next.len() != 1 {
                return Err(CliError::usage("alerts add accepts exactly one rule"));
            }
            if alert::is_unpinned(&next[0]) {
                return Err(CliError::usage(
                    "pid:N rules can retarget after PID reuse; use pid:N@start",
                ));
            }
            alert::upsert_in(opts.config_dir.clone(), &next[0]).map_err(CliError::io)?;
            if opts.json {
                print_json(&io::json::object(vec![
                    ("ok", jbool(true)),
                    ("added", jstring(next.remove(0).name)),
                ]));
            } else {
                println!("added");
            }
            Ok(())
        }
        "pause" | "resume" => {
            let wanted = opts.command.get(1).map(String::as_str).unwrap_or("pause");
            let name = opts
                .command
                .get(2)
                .ok_or_else(|| CliError::usage("alerts pause/resume needs a rule name"))?;
            let Some(rule) = rules.iter().find(|rule| rule.name == *name).cloned() else {
                return Err(CliError::not_found(format!("no rule named '{name}'")));
            };
            let mut updated = rule.clone();
            updated.paused = wanted == "pause";
            alert::upsert_in(opts.config_dir.clone(), &updated).map_err(CliError::io)?;
            if opts.json {
                print_json(&io::json::object(vec![
                    ("ok", jbool(true)),
                    ("name", jstring(name)),
                    ("paused", jbool(updated.paused)),
                ]));
            } else {
                println!("{}", if updated.paused { "paused" } else { "resumed" });
            }
            Ok(())
        }
        "remove" => {
            let name = opts
                .command
                .get(2)
                .ok_or_else(|| CliError::usage("alerts remove needs a rule name"))?;
            if !rules.iter().any(|rule| rule.name == *name) {
                return Err(CliError::not_found(format!("no rule named '{name}'")));
            }
            alert::remove_in(opts.config_dir.clone(), std::slice::from_ref(name))
                .map_err(CliError::io)?;
            if opts.json {
                print_json(&io::json::object(vec![
                    ("ok", jbool(true)),
                    ("removed", jstring(name)),
                ]));
            } else {
                println!("removed");
            }
            Ok(())
        }
        "explain" => {
            let subject = opts
                .command
                .get(2)
                .ok_or_else(|| CliError::usage("alerts explain needs a subject"))?;
            let supported = alert::supported(subject);
            let pinned = alert::parse(&format!("probe: {subject} > 1"))
                .ok()
                .and_then(|rules| rules.first().map(|rule| !alert::is_unpinned(rule)));
            let note = if pinned == Some(false) {
                "unpinned pid can retarget after PID reuse; use pid:N@start"
            } else if supported {
                "sampled on this platform"
            } else {
                "not sampled on this platform"
            };
            if opts.json {
                print_json(&io::json::object(vec![
                    ("subject", jstring(subject)),
                    ("supported", jbool(supported)),
                    ("pinned", pinned.map(jbool).unwrap_or(io::json::Value::Null)),
                    ("note", jstring(note)),
                ]));
            } else {
                println!("{subject}: {note}");
            }
            Ok(())
        }
        other => Err(CliError::usage(format!("unknown alerts command '{other}'"))),
    }
}

fn info(opts: &Options, p: &crate::model::ProcessRecord) {
    let redact = !opts.no_redact;
    if redact && !opts.json {
        eprintln!("manager: path and command line redacted; pass --no-redact to include them");
    }
    if opts.json {
        print_json(&io::json::object(vec![
            ("pid", jnum(p.id.pid as f64)),
            ("start", jnum(p.id.start as f64)),
            ("name", jstring(p.display_name())),
            ("state", jstring(p.state.as_str())),
            ("parent_pid", jnum(p.parent_pid.unwrap_or(0) as f64)),
            ("path", private_json(&p.path, redact, 1024)),
            ("cmdline", private_json(&p.cmdline, redact, 4096)),
            ("user", private_json(&p.user, false, 256)),
            ("cpu_pct", metric_json(p.cpu_pct.map(f64::from))),
            ("mem", metric_json(p.mem.map(|v| v as f64))),
        ]));
        return;
    }
    println!("PID         {}", p.id);
    println!("Name        {}", p.display_name());
    println!("State       {}", p.state.as_str());
    println!("Parent      {:?}", p.parent_pid);
    println!("Path        {}", private_text(&p.path, redact, 1024));
    let command = match &p.cmdline {
        Metric::Value(line) => line.clone(),
        Metric::Unavailable(_) => match &p.path {
            Metric::Value(path) => format!("{path} (command line unavailable)"),
            Metric::Unavailable(_) => "—".into(),
        },
    };
    println!(
        "Command     {}",
        if redact {
            private_text(&p.cmdline, true, 400)
        } else {
            truncate(&command, 400)
        }
    );
    println!("User        {}", private_text(&p.user, false, 256));
    println!("Started     {}", format_utc(p.start / 1000));
    println!("Age         {}", p.age_secs);
    println!("CPU         {} (total {})", p.cpu_pct, p.cpu_time);
    println!(
        "Memory      {} virtual {}",
        format_bytes(p.mem),
        format_bytes(p.mem_virtual)
    );
    println!(
        "Disk        {} read, {} write",
        p.disk_read_bps, p.disk_write_bps
    );
    println!("Threads     {}, handles {}", p.threads, p.handles);
    println!("Priority    {}", p.priority);
    println!("Protected   {}", p.is_protected);
    println!("Critical    {}", p.is_critical);
    println!("Elevated    {}", p.is_elevated);
    println!("App family  {:?}", p.app_family);
}

fn stats(
    opts: &Options,
    snap: &Snapshot,
    capabilities: &[Capability],
    source_name: &str,
) -> Result<(), String> {
    if opts.json {
        let caps: Vec<_> = capabilities
            .iter()
            .map(|c| jstring(format!("{c:?}")))
            .collect();
        let mut fields = vec![
            ("source", jstring(source_name)),
            ("cpu", metric_json(snap.system.cpu_total.map(f64::from))),
            (
                "mem_total",
                metric_json(snap.system.mem_total.map(|v| v as f64)),
            ),
            (
                "mem_available",
                metric_json(snap.system.mem_available.map(|v| v as f64)),
            ),
            (
                "processes",
                metric_json(snap.system.process_count.map(|v| v as f64)),
            ),
            ("capabilities", io::json::Value::Arr(caps)),
            ("own_tick_us", jnum(snap.own_tick_us as f64)),
        ];
        if let Some(n) = history_arg(opts).map_err(|e| e.message)? {
            let recent: Vec<_> = snap.history.iter().rev().take(n.max(1)).collect();
            let values: Vec<f64> = recent
                .iter()
                .filter_map(|p| p.cpu.value())
                .map(f64::from)
                .collect();
            let summary = if values.is_empty() {
                io::json::Value::Null
            } else {
                let avg = values.iter().sum::<f64>() / values.len() as f64;
                let max = values.iter().cloned().fold(f64::MIN, f64::max);
                io::json::object(vec![
                    ("samples", jnum(values.len() as f64)),
                    ("avg_cpu", jnum(avg)),
                    ("peak_cpu", jnum(max)),
                ])
            };
            fields.push(("history", summary));
        }
        print_json(&io::json::object(fields));
        return Ok(());
    }
    println!("Source      {source_name}");
    println!("Sample      {}", format_utc(snap.taken_at_wall));
    println!(
        "Capabilities: {}",
        capabilities
            .iter()
            .map(|c| format!("{c:?}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    println!(
        "CPU         {} (user {}, kernel {}, idle {}, IRQ {})",
        snap.system.cpu_total,
        snap.system.cpu_user,
        snap.system.cpu_kernel,
        snap.system.cpu_idle,
        snap.system.cpu_irq
    );
    for (i, core) in snap.system.cores.iter().enumerate() {
        println!(
            "  core {i:<3} {:>7}  {:?}  {} MHz",
            format_metric(core.usage, 1),
            core.kind,
            core.frequency_mhz
        );
    }
    println!(
        "Memory      used {} / total {}, available {}, cached {}",
        format_bytes(snap.system.mem_used),
        format_bytes(snap.system.mem_total),
        format_bytes(snap.system.mem_available),
        format_bytes(snap.system.mem_cached)
    );
    println!(
        "Health      {} ({})",
        snap.system.memory_health.as_str(),
        snap.system.memory_health_source
    );
    println!("Swap        {}", format_bytes(snap.system.swap_used));
    println!(
        "Disk        {} read/s, {} write/s",
        format_bps(snap.system.disk_read_bps),
        format_bps(snap.system.disk_write_bps)
    );
    println!(
        "Network     {} rx/s, {} tx/s",
        format_bps(snap.system.net_rx_bps),
        format_bps(snap.system.net_tx_bps)
    );
    println!(
        "Processes   {}, threads {}",
        snap.system.process_count, snap.system.thread_count
    );
    println!(
        "Uptime      {} s, load {:?}",
        snap.system.uptime_secs, snap.system.load_avg
    );
    println!("Own cost    {} µs last sampler read", snap.own_tick_us);
    if opts.command.iter().any(|a| a == "--ledger") {
        for line in explain::ledger_lines(&snap.ledger) {
            println!("{line}");
        }
    }
    if let Some(n) = history_arg(opts).map_err(|e| e.message)? {
        let recent: Vec<_> = snap.history.iter().rev().take(n.max(1)).collect();
        let values: Vec<f32> = recent.iter().filter_map(|p| p.cpu.value()).collect();
        if values.is_empty() {
            println!("history: no samples yet");
        } else {
            let avg = values.iter().sum::<f32>() / values.len() as f32;
            let max = values.iter().cloned().fold(f32::MIN, f32::max);
            println!(
                "history: {} samples, avg CPU {avg:.1}%, peak {max:.1}%",
                values.len()
            );
        }
    }
    Ok(())
}

fn format_metric<T: std::fmt::Display>(m: Metric<T>, _decimals: usize) -> String {
    match m {
        Metric::Value(v) => format!("{v}"),
        Metric::Unavailable(r) => format!("— ({r})"),
    }
}

fn format_bytes(m: Metric<u64>) -> String {
    match m {
        Metric::Value(v) => {
            if v >= 1024 * 1024 * 1024 {
                format!("{:.1} GiB", v as f64 / (1024.0 * 1024.0 * 1024.0))
            } else if v >= 1024 * 1024 {
                format!("{:.1} MiB", v as f64 / (1024.0 * 1024.0))
            } else if v >= 1024 {
                format!("{:.1} KiB", v as f64 / 1024.0)
            } else {
                format!("{v} B")
            }
        }
        Metric::Unavailable(r) => format!("— ({r})"),
    }
}

fn format_bps(m: Metric<f64>) -> String {
    match m {
        Metric::Value(v) => format!("{v:.1} B/s"),
        Metric::Unavailable(Unavailable::NotYetSampled) => "— (not yet sampled)".into(),
        Metric::Unavailable(r) => format!("— ({r})"),
    }
}

fn metric_json(m: Metric<f64>) -> io::json::Value {
    match m {
        Metric::Value(v) if v.is_finite() => jnum(v),
        Metric::Value(_) => io::json::Value::Null,
        Metric::Unavailable(reason) => io::json::object(vec![("u", jstring(reason.as_str()))]),
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explain::Confidence;
    use crate::model::ProcessState;

    #[test]
    fn help_requires_no_sampling() {
        let opts = parse_args(&["--help".to_string()]).unwrap();
        assert_eq!(opts.command, ["--help"]);
    }

    #[test]
    fn flags_are_parsed_without_dependencies() {
        let args: Vec<String> = [
            "--source",
            "fake:churn",
            "--top",
            "3",
            "--sort",
            "mem",
            "--filter",
            "pid:10",
            "--json",
            "--config-dir",
            "/tmp/x",
            "list",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let opts = parse_args(&args).unwrap();
        assert_eq!(opts.source, "fake:churn");
        assert_eq!(opts.top, Some(3));
        assert_eq!(opts.sort, "mem");
        assert_eq!(opts.filter.as_deref(), Some("pid:10"));
        assert!(opts.json);
        assert_eq!(opts.command, ["list"]);
    }

    #[test]
    fn fake_cli_commands_run_end_to_end() {
        let base = vec![
            "--source".to_string(),
            "fake:steady".to_string(),
            "--fake-clock".to_string(),
            "1".to_string(),
        ];
        for command in [
            vec!["list"],
            vec!["stats", "--ledger"],
            vec!["info", "100"],
            vec!["why", "101"],
            vec!["scenarios"],
        ] {
            let mut args = base.clone();
            args.extend(command.iter().map(|s| s.to_string()));
            assert!(execute(args).is_ok(), "{command:?}");
        }
    }

    #[test]
    fn snapshot_save_and_open_round_trip() {
        let dir = std::env::temp_dir().join(format!("manager-snapshot-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("snap.manager.json");
        let save: Vec<String> = [
            "--source",
            "fake:steady",
            "--fake-clock",
            "1",
            "snapshot",
            "save",
            file.to_str().unwrap(),
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let result = execute(save);
        assert!(result.is_ok(), "snapshot save failed: {result:?}");
        let open: Vec<String> = ["snapshot", "open", file.to_str().unwrap()]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(execute(open).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn confidence_and_unavailable_are_printable() {
        assert_eq!(Confidence::Likely.to_string(), "likely");
        assert_eq!(
            Metric::<u32>::Unavailable(Unavailable::AccessDenied).to_string(),
            "— (access denied)"
        );
        assert_eq!(ProcessState::DiskWait.as_str(), "waiting for I/O");
    }
}
