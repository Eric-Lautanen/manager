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
use crate::sys::actions::Signal;
use crate::sys::fake::SCENARIOS;
use crate::sys::make_source;
use crate::time::{format_utc, Clock, FakeClock, SystemClock};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::thread;
use std::time::Duration;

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

Usage: manager [global options] <command> [arguments]

Global options:
  --source fake[:scenario]   scripted deterministic machine instead of the OS
  --config-dir <path>        alternate config/audit folder
  --top N                    limit list rows
  --sort cpu|mem|name|pid    list sort (default: cpu)
  --filter <text>            match name, path or command line; pid:, user: also work
  --json | --csv             machine-readable output
  --no-redact                include command lines in a saved snapshot (warning printed)
  --fake-clock <unix secs>   deterministic clock for two-tick sampling

Commands:
  list                       list processes with rates from two samples
  info <pid|name>            full detail for one process
  stats [--ledger] [--history N]   system summary, capability list, own sampler path
  why <pid|name>             ancestry and context (the explain engine)
  export <csv|json|md|tree> [file]  export the filtered process list
  slow                       deterministic slow-down rules
  port <n>                   who owns this local port (with ancestry)
  alerts [check]             list alert rules / evaluate them once
  snapshot save [file]       save a redacted snapshot (default: config/snapshot-<time>.json)
  snapshot open <file>       open a snapshot read-only and print its summary
  kill <pid|name> [--force] [--tree] [--all] [--dry-run]
  suspend <pid> | resume <pid>
  priority <pid> <level>     nice-like -20..19 (mapped to OS classes)
  tame <pid> <level> <secs>  time-boxed priority change that restores itself
  audit                      print the capped audit log
  settings [key=value]       view or change manager.cfg (launch_at_login, start_minimized,
                             refresh_ms, cpu_convention)
  scenarios                  list fake scenarios
  --diagnose                 print OS/build info without listing processes
  --version | --help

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

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut opts = Options::default();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" | "--version" => {
                opts.command = vec![arg.to_owned()];
                return Ok(opts);
            }
            "--json" => opts.json = true,
            "--csv" => opts.csv = true,
            "--no-redact" => opts.no_redact = true,
            "--source" | "--config-dir" | "--top" | "--sort" | "--filter" | "--fake-clock" => {
                i += 1;
                let value = args.get(i).ok_or_else(|| format!("{arg} needs a value"))?;
                match arg {
                    "--source" => opts.source = value.clone(),
                    "--config-dir" => opts.config_dir = Some(PathBuf::from(value)),
                    "--top" => opts.top = Some(value.parse().map_err(|_| "bad --top")?),
                    "--sort" => opts.sort = value.clone(),
                    "--filter" => opts.filter = Some(value.clone()),
                    "--fake-clock" => {
                        opts.fake_clock = Some(value.parse().map_err(|_| "bad --fake-clock")?)
                    }
                    _ => return Err(format!("unhandled option: {arg}")),
                }
            }
            _ => {
                opts.command.extend_from_slice(&args[i..]);
                break;
            }
        }
        i += 1;
    }
    if opts.command.is_empty() {
        return Err("no command given (try --help)".into());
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
    match execute(args) {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("manager: {message}");
            1
        }
    }
}

fn execute(args: Vec<String>) -> Result<(), String> {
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
        "scenarios" => {
            for name in SCENARIOS {
                println!("{name}");
            }
            return Ok(());
        }
        "settings" => {
            let mut settings = Settings::load();
            if let Some(assignment) = opts.command.get(1) {
                let launch_changed = assignment.trim_start().starts_with("launch_at_login");
                let message = settings.set(assignment)?;
                settings.save().map_err(|e| e.to_string())?;
                if launch_changed {
                    platform::set_launch_at_login(settings.launch_at_login)
                        .map_err(|e| e.to_string())?;
                }
                println!("{message}");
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
            }
            return Ok(());
        }
        "snapshot" if opts.command.get(1).is_some_and(|s| s == "open") => {
            let file = opts.command.get(2).ok_or("snapshot open needs a file")?;
            let snap = io::snapshot::load(std::path::Path::new(file))?;
            let caps: Vec<_> = snap.capabilities.iter().copied().collect();
            return stats(&opts, &snap, &caps, "snapshot");
        }
        _ => {}
    }

    let (snap, capabilities, source_name) = sample_twice(&opts.source, opts.fake_clock)?;
    match opts.command[0].as_str() {
        "list" => list(&opts, &snap),
        "info" => {
            let target = opts.command.get(1).ok_or("info needs a pid or name")?;
            let p = resolve(&snap, target)?;
            info(&opts, p);
            Ok(())
        }
        "stats" => stats(&opts, &snap, &capabilities, &source_name),
        "why" => {
            let target = opts.command.get(1).ok_or("why needs a pid or name")?;
            let p = resolve(&snap, target)?;
            for line in explain::why_running(&snap, p.id) {
                println!("[{}] {}", line.confidence, io::json_string(&line.text));
            }
            Ok(())
        }
        "alerts" => {
            let path = io::config_dir(opts.config_dir.clone()).join("alerts.cfg");
            let text = std::fs::read_to_string(path).unwrap_or_default();
            let rules = alert::parse(&text)?;
            if opts.command.get(1).is_some_and(|s| s == "check") {
                let mut state = alert::AlertState::default();
                let fired = alert::evaluate(&snap, &rules, &mut state);
                if fired.is_empty() {
                    println!("no alerts fired");
                }
                for item in fired {
                    println!("{}", item.message);
                    alert::notify(&item.message);
                }
            } else {
                for rule in rules {
                    println!(
                        "{}: {} {} {} for {}s",
                        rule.name, rule.subject, rule.op, rule.threshold, rule.sustain_secs
                    );
                }
            }
            Ok(())
        }
        "export" => export(&opts, &snap),
        "snapshot" => {
            let sub = opts.command.get(1).map(String::as_str).unwrap_or("save");
            if sub != "save" {
                return Err(format!("unknown snapshot command '{sub}'"));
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
                .ok_or("port needs a number")?
                .parse()
                .map_err(|_| "port must be 0-65535")?;
            let found: Vec<_> = snap
                .connections
                .iter()
                .filter(|c| c.local_port == port)
                .collect();
            if found.is_empty() {
                println!("no connection on port {port} in this snapshot");
            }
            for conn in found {
                println!(
                    "{} {} {} pid {:?} {}",
                    conn.protocol, conn.local_port, conn.state, conn.pid, conn.remote
                );
                if let Some(pid) = conn.pid {
                    if let Some(p) = snap.find_pid(pid) {
                        for line in explain::why_running(&snap, p.id) {
                            println!("[{}] {}", line.confidence, io::json_string(&line.text));
                        }
                    }
                }
            }
            Ok(())
        }
        "slow" => {
            for line in explain::why_slow(&snap) {
                println!("[{}] {}", line.confidence, io::json_string(&line.text));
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
                    other => return Err(format!("unknown kill option '{other}'")),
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
                act::kill(&snap, target, options, &mut audit, &clock).map_err(|e| e.to_string())?;
            for id in ids {
                println!("{}@{}", id.pid, id.start);
            }
            Ok(())
        }
        "suspend" | "resume" => {
            let pid: u32 = opts
                .command
                .get(1)
                .ok_or("command needs a pid")?
                .parse()
                .map_err(|_| "pid must be a number")?;
            let signal = if opts.command[0] == "suspend" {
                Signal::Suspend
            } else {
                Signal::Resume
            };
            let dir = io::config_dir(opts.config_dir.clone());
            let mut audit = AuditLog::new(&dir);
            let clock = FakeClock {
                wall: snap.taken_at_wall,
                mono: snap.taken_at_mono,
            };
            act::control(&snap, pid, signal, &mut audit, &clock).map_err(|e| e.to_string())?;
            println!("{} pid {pid}", opts.command[0]);
            Ok(())
        }
        "priority" | "tame" => {
            let pid: u32 = opts
                .command
                .get(1)
                .ok_or("command needs a pid")?
                .parse()
                .map_err(|_| "pid must be a number")?;
            let level: i32 = opts
                .command
                .get(2)
                .ok_or("command needs a priority level")?
                .parse()
                .map_err(|_| "level must be -20..19")?;
            let dir = io::config_dir(opts.config_dir.clone());
            let mut audit = AuditLog::new(&dir);
            let clock = FakeClock {
                wall: snap.taken_at_wall,
                mono: snap.taken_at_mono,
            };
            if opts.command[0] == "priority" {
                act::priority(&snap, pid, level, &mut audit, &clock).map_err(|e| e.to_string())?;
            } else {
                let seconds: u64 = opts
                    .command
                    .get(3)
                    .ok_or("tame needs a duration in seconds")?
                    .parse()
                    .map_err(|_| "duration must be a number")?;
                act::tame(&snap, pid, level, seconds, &mut audit, &clock)
                    .map_err(|e| e.to_string())?;
            }
            println!("{} set for pid {pid}", opts.command[0]);
            Ok(())
        }
        "audit" => {
            let text = AuditLog::new(&io::config_dir(opts.config_dir.clone()))
                .read()
                .map_err(|e| e.to_string())?;
            print!("{text}");
            Ok(())
        }
        other => Err(format!("unknown command '{other}' (try --help)")),
    }
}

fn resolve<'a>(
    snap: &'a Snapshot,
    target: &str,
) -> Result<&'a crate::model::ProcessRecord, String> {
    if let Ok(pid) = target.parse::<u32>() {
        snap.find_pid(pid)
            .ok_or_else(|| format!("no process with pid {pid}"))
    } else {
        let needle = target.to_ascii_lowercase();
        snap.processes
            .iter()
            .find(|p| p.name.to_ascii_lowercase().contains(&needle))
            .ok_or_else(|| format!("no process matching '{target}'"))
    }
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

fn export(opts: &Options, snap: &Snapshot) -> Result<(), String> {
    let format = opts.command.get(1).ok_or("export needs a format")?.as_str();
    let expression = match opts.filter.as_deref() {
        Some(spec) if spec.starts_with('@') => {
            let path = io::config_dir(opts.config_dir.clone()).join("filters.cfg");
            let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
            let saved = query::parse_saved_filters(&text)?;
            Some(saved.get(&spec[1..]).ok_or("unknown saved filter")?.clone())
        }
        other => other.map(str::to_owned),
    };
    let rows = query::filter(snap, expression.as_deref().unwrap_or(""));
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
        "json" => format!(
            "{}\n",
            io::json::stringify(&io::snapshot::to_value(snap, !opts.no_redact))
        ),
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
            fn render(nodes: &[query::Node<'_>], out: &mut String) {
                for node in nodes {
                    out.push_str(&format!(
                        "{}{} ({})\n",
                        "  ".repeat(node.depth),
                        node.process.display_name(),
                        node.process.id.pid
                    ));
                    render(&node.children, out);
                }
            }
            render(&tree, &mut out);
            out
        }
        other => return Err(format!("unknown export format '{other}'")),
    };
    if let Some(path) = opts.command.get(2) {
        std::fs::write(path, text).map_err(|e| e.to_string())?;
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
                "{},{},\"{}\",\"{}\",{},{},{},{}",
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
    println!("{{\"processes\":[");
    for (i, p) in rows.iter().enumerate() {
        let comma = if i + 1 == rows.len() { "" } else { "," };
        println!(
            "{{\"pid\":{},\"start\":{},\"name\":{},\"state\":{},\"cpu_pct\":{},\"mem\":{}}}{comma}",
            p.id.pid,
            p.id.start,
            io::json_string(&p.display_name()),
            io::json_string(p.state.as_str()),
            json_metric(p.cpu_pct.map(|v| v as f64)),
            json_metric(p.mem.map(|v| v as f64)),
        );
    }
    println!("]}}");
}

fn info(opts: &Options, p: &crate::model::ProcessRecord) {
    if opts.json {
        println!(
            "{{\"pid\":{},\"start\":{},\"name\":{},\"path\":{},\"cmdline\":{},\"user\":{}}}",
            p.id.pid,
            p.id.start,
            io::json_string(&p.display_name()),
            io::json_string(&format!("{}", p.path)),
            io::json_string(&format!("{}", p.cmdline)),
            io::json_string(&format!("{}", p.user)),
        );
        return;
    }
    println!("PID         {}", p.id);
    println!("Name        {}", p.display_name());
    println!("State       {}", p.state.as_str());
    println!("Parent      {:?}", p.parent_pid);
    println!("Path        {}", p.path);
    let command = match &p.cmdline {
        Metric::Value(line) => line.clone(),
        Metric::Unavailable(_) => match &p.path {
            Metric::Value(path) => format!("{path} (command line unavailable)"),
            Metric::Unavailable(_) => "—".into(),
        },
    };
    println!("Command     {}", truncate(&command, 400));
    println!("User        {}", p.user);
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
        println!(
            "{{\"source\":{},\"cpu\":{},\"mem_total\":{},\"mem_available\":{},\"processes\":{}}}",
            io::json_string(source_name),
            json_metric(snap.system.cpu_total.map(f64::from)),
            json_metric(snap.system.mem_total.map(|v| v as f64)),
            json_metric(snap.system.mem_available.map(|v| v as f64)),
            json_metric(snap.system.process_count.map(|v| v as f64)),
        );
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
    if let Some(index) = opts.command.iter().position(|a| a == "--history") {
        let n: usize = opts
            .command
            .get(index + 1)
            .ok_or("--history needs N")?
            .parse()
            .map_err(|_| "bad --history")?;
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

fn json_metric(m: Metric<f64>) -> String {
    match m {
        Metric::Value(v) if v.is_finite() => v.to_string(),
        Metric::Value(_) => "null".into(),
        Metric::Unavailable(r) => io::json_string(r.as_str()),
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
