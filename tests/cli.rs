//! Contract tests for the agent-facing CLI. These exercise the real binary so
//! exit codes, stdout/stderr separation and JSON validity are covered too.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(test: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "manager-cli-{}-{}-{}",
            test,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("create sandbox");
        Self { dir }
    }

    fn arg(&self) -> String {
        format!("--config-dir={}", self.dir.display())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn invoke(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_manager"))
        .args(args)
        .output()
        .expect("run manager binary")
}

fn fake(args: &[&str]) -> Vec<String> {
    let mut all = vec!["--source", "fake:steady"];
    all.extend_from_slice(args);
    let out = invoke(&all);
    assert!(
        out.status.success(),
        "fake command failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn help_and_version_are_stable_with_zero_exit() {
    for flag in ["--help", "-h", "--version"] {
        let out = invoke(&[flag]);
        assert_eq!(out.status.code(), Some(0), "{flag} failed");
        assert!(!out.stdout.is_empty(), "{flag} printed nothing");
    }
    assert!(String::from_utf8_lossy(&invoke(&["-h"]).stdout).contains("Usage: manager"));
    assert!(String::from_utf8_lossy(&invoke(&["--version"]).stdout).contains("manager "));
}

#[test]
fn global_flags_work_after_the_command() {
    let out = invoke(&["list", "--json", "--source", "fake:steady", "--top", "2"]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.trim_start().starts_with('{'), "not JSON: {text}");
    let value = manager::io::json::parse(&text).expect("valid JSON");
    let rows = value.get("processes").and_then(|v| v.as_array()).unwrap();
    assert!(rows.len() <= 2, "top was ignored");
}

#[test]
fn unknown_flags_and_missing_values_are_usage_errors() {
    for args in [
        vec!["--json", "list", "--jsonx"],
        vec!["--json", "list", "--top"],
        vec!["--json", "--csv", "list"],
        vec!["--json", "info", "--bogus"],
    ] {
        let out = invoke(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?} should be usage error");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("\"kind\":\"usage\""), "not JSON error: {err}");
    }
}

#[test]
fn errors_are_structured_and_get_distinct_exit_codes() {
    let sandbox = Sandbox::new("errors");
    let config = sandbox.arg();
    let cases = [
        (
            "info",
            "3",
            vec!["--source", "fake:steady", "info", "no-such-process"],
        ),
        (
            "kill",
            "3",
            vec![
                "--source",
                "fake:steady",
                "kill",
                "no-such-process",
                "--dry-run",
            ],
        ),
        (
            "empty target",
            "3",
            vec!["--source", "fake:steady", "kill", "", "--all", "--dry-run"],
        ),
        (
            "bad command",
            "2",
            vec!["--source", "fake:steady", "frobnicate"],
        ),
    ];
    for (name, code, args) in cases {
        let mut args = args;
        let mut full = vec![config.as_str()];
        full.append(&mut args);
        let out = invoke(&full);
        assert_eq!(
            out.status.code().map(|c| c.to_string()).as_deref(),
            Some(code),
            "{name} exit code"
        );
        assert!(out.stdout.is_empty(), "{name} wrote to stdout");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !err.contains("\"code\":"),
            "{name} error was not JSON (plain mode)"
        );
    }
}

#[test]
fn json_errors_are_machine_readable() {
    // macOS has no live process source, so use the scripted one to test the
    // not-found contract itself rather than the OS's capability set.
    let out = invoke(&["--json", "--source=fake:steady", "info", "no-such-process"]);
    assert_eq!(out.status.code(), Some(3));
    let err = String::from_utf8_lossy(&out.stderr);
    let value = manager::io::json::parse(err.trim()).expect("JSON error object");
    assert_eq!(value.get("ok").and_then(|v| v.as_bool()), Some(false));
    let error = value.get("error").expect("error field");
    assert_eq!(error.get("code").and_then(|v| v.as_f64()), Some(3.0));
    assert_eq!(
        error.get("kind").and_then(|v| v.as_str()),
        Some("not_found")
    );
}

#[test]
fn separator_treats_leading_dash_as_literal() {
    let out = invoke(&["--source", "fake:steady", "--", "info", "-7"]);
    assert_eq!(
        out.status.code(),
        Some(3),
        "should be not_found, not a flag error"
    );
}

#[test]
fn every_read_command_emits_valid_json() {
    let sandbox = Sandbox::new("json");
    let config = sandbox.arg();
    let source = "--source=fake:steady";
    let commands: Vec<Vec<&str>> = vec![
        vec![source, &config, "list", "--json", "--top", "2"],
        vec![source, &config, "stats", "--json"],
        vec![source, &config, "info", "--json", "1"],
        vec![source, &config, "why", "--json", "1"],
        vec![source, &config, "slow", "--json"],
        vec![source, &config, "port", "--json", "443"],
        vec![source, &config, "alerts", "--json"],
        vec![source, &config, "alerts", "check", "--json"],
        vec![source, &config, "capabilities", "--json"],
        vec![&config, "scenarios", "--json"],
        vec![&config, "settings", "--json"],
        vec![&config, "audit", "--json", "--tail", "2"],
        vec![&config, "schema"],
        vec![&config, "--diagnose", "--json"],
        vec![&config, "snapshot", "list", "--json"],
    ];
    for args in commands {
        let out = invoke(&args);
        assert!(
            out.status.success(),
            "{args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8_lossy(&out.stdout);
        manager::io::json::parse(text.trim())
            .unwrap_or_else(|e| panic!("{args:?} emitted invalid JSON: {e}\n{text}"));
    }
}

#[test]
fn info_redacts_process_secrets_by_default() {
    let plain = fake(&["info", "1"]);
    let joined = plain.join("\n");
    assert!(!joined.contains("cmd.exe"), "unexpected raw process detail");
    assert!(joined.contains("[redacted]") || joined.contains("— ("));

    let json = fake(&["info", "1", "--json"]).join("\n");
    let value = manager::io::json::parse(&json).expect("info JSON");
    let cmd = value.get("cmdline").expect("cmdline field");
    assert!(
        cmd.get("u").is_some(),
        "cmdline should be an unavailable/redacted object by default"
    );
}

#[test]
fn dry_run_actions_never_report_a_real_change() {
    let sandbox = Sandbox::new("dry");
    let config = sandbox.arg();
    let actions: Vec<Vec<&str>> = vec![
        vec!["kill", "1", "--dry-run", "--json"],
        vec!["suspend", "1", "--dry-run", "--json"],
        vec!["resume", "1", "--dry-run", "--json"],
        vec!["priority", "1", "5", "--dry-run", "--json"],
        vec!["tame", "1", "5", "1", "--dry-run", "--json"],
    ];
    for mut args in actions {
        let mut full = vec!["--source=fake:steady", &config];
        full.append(&mut args);
        let out = invoke(&full);
        assert!(
            out.status.success(),
            "{args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8_lossy(&out.stdout);
        let value = manager::io::json::parse(text.trim()).expect("action JSON");
        assert_eq!(value.get("dry_run").and_then(|v| v.as_bool()), Some(true));
        assert!(value.get("audit_id").and_then(|v| v.as_str()).is_some());
        let result = value.get("result").and_then(|v| v.as_str()).unwrap_or("");
        assert!(result.contains("dry"), "unexpected result {result}");
    }
}

#[test]
fn settings_honour_config_dir_and_audit_records_use_ids() {
    let sandbox = Sandbox::new("config");
    let config = sandbox.arg();
    let out = invoke(&[&config, "settings", "refresh_ms=999"]);
    assert!(
        out.status.success(),
        "settings failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let cfg = fs::read_to_string(sandbox.dir.join("manager.cfg")).expect("config written");
    assert!(cfg.contains("refresh_ms = 999"));

    let out = invoke(&["--source=fake:steady", &config, "kill", "1", "--dry-run"]);
    assert!(out.status.success());
    let audit = fs::read_to_string(sandbox.dir.join("audit.log")).expect("audit log written");
    let line = audit.lines().next().expect("audit record");
    let value = manager::io::json::parse(line).expect("audit JSON line");
    assert!(value.get("id").and_then(|v| v.as_str()).is_some());
    assert_eq!(
        value.get("result").and_then(|v| v.as_str()),
        Some("dry-run")
    );
}

#[test]
fn alert_rules_can_be_managed_by_an_agent() {
    let sandbox = Sandbox::new("alerts");
    let config = sandbox.arg();
    let add = invoke(&[
        &config,
        "alerts",
        "add",
        "hot: cpu.total > 90 for 1s every 5s",
        "--json",
    ]);
    assert!(
        add.status.success(),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );
    let list = invoke(&[&config, "alerts", "list", "--json"]);
    let value =
        manager::io::json::parse(&String::from_utf8_lossy(&list.stdout)).expect("alert list JSON");
    let rules = value.get("rules").and_then(|v| v.as_array()).unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].get("name").and_then(|v| v.as_str()), Some("hot"));
    assert_eq!(
        rules[0].get("cooldown_secs").and_then(|v| v.as_f64()),
        Some(5.0)
    );

    let explain = invoke(&[&config, "alerts", "explain", "proc:browser gpu", "--json"]);
    let value = manager::io::json::parse(&String::from_utf8_lossy(&explain.stdout)).unwrap();
    assert_eq!(
        value.get("supported").and_then(|v| v.as_bool()),
        Some(false)
    );

    let removed = invoke(&[&config, "alerts", "remove", "hot", "--json"]);
    assert!(removed.status.success());
    assert!(fs::read_to_string(sandbox.dir.join("alerts.cfg"))
        .unwrap()
        .lines()
        .all(|line| !line.starts_with("hot:")));
}

#[test]
fn alerts_can_be_paused_and_resumed_by_an_agent() {
    let sandbox = Sandbox::new("pause");
    let config = sandbox.arg();
    let add = invoke(&[&config, "alerts", "add", "hot: cpu.total > 90", "--json"]);
    assert!(add.status.success());
    let pause = invoke(&[&config, "--json", "alerts", "pause", "hot"]);
    assert!(pause.status.success());
    let value = manager::io::json::parse(&String::from_utf8_lossy(&pause.stdout)).unwrap();
    assert_eq!(value.get("paused").and_then(|v| v.as_bool()), Some(true));
    let list = invoke(&[&config, "--json", "alerts", "list"]);
    let value = manager::io::json::parse(&String::from_utf8_lossy(&list.stdout)).unwrap();
    assert_eq!(
        value.get("rules").and_then(|v| v.as_array()).unwrap()[0]
            .get("paused")
            .and_then(|v| v.as_bool()),
        Some(true)
    );
    let resume = invoke(&[&config, "--json", "alerts", "resume", "hot"]);
    assert!(resume.status.success());
    let text = std::fs::read_to_string(sandbox.dir.join("alerts.cfg")).unwrap();
    assert!(
        !text.contains(" paused"),
        "resume should clear the flag: {text}"
    );
}

#[test]
fn a_one_shot_check_can_fire_a_sustained_rule() {
    let sandbox = Sandbox::new("sustain");
    let config = sandbox.arg();
    let add = invoke(&[
        &config,
        "alerts",
        "add",
        "hot: cpu.total > 90 for 30s",
        "--json",
    ]);
    assert!(add.status.success());
    let out = invoke(&["--source=fake:alert", &config, "alerts", "check", "--json"]);
    assert!(out.status.success());
    let value = manager::io::json::parse(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let fired = value.get("fired").and_then(|v| v.as_array()).unwrap();
    assert_eq!(fired.len(), 1, "one-shot check should prime sustain");
}

#[test]
fn fake_alert_scenario_fires_a_structured_check() {
    let sandbox = Sandbox::new("fire");
    let config = sandbox.arg();
    let add = invoke(&[
        &config,
        "alerts",
        "add",
        "mem: proc:browser mem > 1g",
        "--json",
    ]);
    assert!(add.status.success());
    let out = invoke(&["--source=fake:alert", &config, "alerts", "check", "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value = manager::io::json::parse(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let fired = value.get("fired").and_then(|v| v.as_array()).unwrap();
    assert_eq!(fired.len(), 1);
    assert_eq!(fired[0].get("pid").and_then(|v| v.as_f64()), Some(100.0));
    assert_eq!(fired[0].get("op").and_then(|v| v.as_str()), Some(">"));
}

#[test]
fn alerts_add_rejects_unpinned_pid_and_upserts_by_name() {
    let sandbox = Sandbox::new("pin");
    let config = sandbox.arg();
    let bad = invoke(&[&config, "alerts", "add", "loose: pid:100 cpu > 1", "--json"]);
    assert_eq!(bad.status.code(), Some(2));
    let err = String::from_utf8_lossy(&bad.stderr);
    assert!(err.contains("pid:N@start"), "{err}");

    let add = invoke(&[&config, "alerts", "add", "hot: cpu.total > 90", "--json"]);
    assert!(add.status.success());
    // Same name replaces instead of refusing; comments survive.
    std::fs::write(
        sandbox.dir.join("alerts.cfg"),
        "# my rules\nhot: cpu.total > 10\n",
    )
    .unwrap();
    let replace = invoke(&[&config, "alerts", "add", "hot: mem.used > 1g", "--json"]);
    assert!(replace.status.success());
    let text = std::fs::read_to_string(sandbox.dir.join("alerts.cfg")).unwrap();
    assert!(text.contains("# my rules"), "comment lost: {text}");
    assert!(text.contains("hot: mem.used > 1g"));
    assert!(!text.contains("hot: cpu.total > 10"));
}

#[test]
fn alerts_remove_preserves_comments_and_other_rules() {
    let sandbox = Sandbox::new("remove");
    let config = sandbox.arg();
    std::fs::write(
        sandbox.dir.join("alerts.cfg"),
        "# keep me\nfirst: cpu.total > 90\nsecond: mem.used > 1g\n",
    )
    .unwrap();
    let out = invoke(&[&config, "alerts", "remove", "first", "--json"]);
    assert!(out.status.success());
    let text = std::fs::read_to_string(sandbox.dir.join("alerts.cfg")).unwrap();
    assert!(text.contains("# keep me"));
    assert!(text.contains("second: mem.used > 1g"));
    assert!(!text.contains("first:"));
}

#[test]
fn audit_needs_no_process_source() {
    let sandbox = Sandbox::new("audit-no-source");
    let config = sandbox.arg();
    let out = invoke(&["--source=bogus", &config, "--json", "audit"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    manager::io::json::parse(&String::from_utf8_lossy(&out.stdout)).unwrap();
}

#[test]
fn list_csv_quotes_cells_once() {
    let out = invoke(&["--source=fake:steady", "--csv", "list", "--top", "1"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!text.contains("\"\""), "double-quoted cell: {text}");
    assert!(text.contains("\"browser\""), "expected quoted name: {text}");
}

#[test]
fn list_json_unavailable_is_an_object() {
    let out = invoke(&["--source=fake:unavailable", "--json", "list", "--top", "1"]);
    assert!(out.status.success());
    let value = manager::io::json::parse(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let row = &value.get("processes").and_then(|v| v.as_array()).unwrap()[0];
    let mem = row.get("mem").unwrap();
    assert!(
        mem.get("u").is_some(),
        "unavailable should be an object: {mem:?}"
    );
}

#[test]
fn snapshot_list_name_can_be_opened_by_show() {
    let sandbox = Sandbox::new("snap-name");
    let config = sandbox.arg();
    let file = sandbox.dir.join("saved.manager.json");
    let save = invoke(&[
        "--source=fake:steady",
        &config,
        "snapshot",
        "save",
        file.to_str().unwrap(),
    ]);
    assert!(save.status.success());
    let list = invoke(&[&config, "--json", "snapshot", "list"]);
    let value = manager::io::json::parse(&String::from_utf8_lossy(&list.stdout)).unwrap();
    let names = value.get("snapshots").and_then(|v| v.as_array()).unwrap();
    assert!(names
        .iter()
        .any(|v| v.as_str() == Some("saved.manager.json")));
    let show = invoke(&[&config, "--json", "snapshot", "show", "saved.manager.json"]);
    assert!(
        show.status.success(),
        "{}",
        String::from_utf8_lossy(&show.stderr)
    );
}

#[test]
fn settings_json_values_can_be_fed_back_into_set() {
    let sandbox = Sandbox::new("settings-roundtrip");
    let config = sandbox.arg();
    let out = invoke(&[&config, "--json", "settings"]);
    let value = manager::io::json::parse(&String::from_utf8_lossy(&out.stdout)).unwrap();
    for key in ["cpu_convention", "sort_mode", "theme"] {
        let v = value.get(key).and_then(|v| v.as_str()).unwrap();
        assert_eq!(v, v.to_ascii_lowercase(), "{key} should be lowercase");
        let set = invoke(&[&config, "--json", "settings", &format!("{key}={v}")]);
        assert!(
            set.status.success(),
            "{key}={v}: {}",
            String::from_utf8_lossy(&set.stderr)
        );
    }
}

#[test]
fn unknown_command_is_usage_without_sampling() {
    let out = invoke(&["--source=bogus", "--json", "frobnicate"]);
    assert_eq!(out.status.code(), Some(2));
    let value = manager::io::json::parse(String::from_utf8_lossy(&out.stderr).trim()).unwrap();
    assert_eq!(
        value.get("error").unwrap().get("kind").unwrap().as_str(),
        Some("usage")
    );
}

#[test]
fn settings_save_preserves_comments_and_rejects_unknown_keys() {
    let sandbox = Sandbox::new("settings-comments");
    let config = sandbox.arg();
    std::fs::write(
        sandbox.dir.join("manager.cfg"),
        "# keep this comment\nrefresh_ms = 250\n",
    )
    .unwrap();
    let set = invoke(&[&config, "--json", "settings", "theme=dark"]);
    assert!(set.status.success());
    let text = std::fs::read_to_string(sandbox.dir.join("manager.cfg")).unwrap();
    assert!(text.contains("# keep this comment"), "comment lost: {text}");
    assert!(text.contains("refresh_ms = 250"));
    let bad = invoke(&[&config, "--json", "settings", "lauch_at_login=true"]);
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn audit_tail_inline_form_and_rotated_log() {
    let sandbox = Sandbox::new("audit-tail");
    let config = sandbox.arg();
    std::fs::write(
        sandbox.dir.join("audit.1.log"),
        "{\"id\":\"old\",\"action\":\"kill\",\"pid\":1,\"start\":1,\"result\":\"ok\",\"detail\":\"x\"}\n",
    )
    .unwrap();
    std::fs::write(
        sandbox.dir.join("audit.log"),
        "{\"id\":\"new\",\"action\":\"kill\",\"pid\":2,\"start\":2,\"result\":\"ok\",\"detail\":\"x\"}\nnot json\n",
    )
    .unwrap();
    let out = invoke(&[&config, "--json", "audit", "--tail=1"]);
    assert!(out.status.success());
    let value = manager::io::json::parse(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let entries = value.get("entries").and_then(|v| v.as_array()).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].get("id").and_then(|v| v.as_str()), Some("new"));
    assert_eq!(
        value.get("invalid_lines").and_then(|v| v.as_f64()),
        Some(1.0)
    );
    // The rotated record is visible when the tail is large enough.
    let all = invoke(&[&config, "--json", "audit"]);
    let value = manager::io::json::parse(&String::from_utf8_lossy(&all.stdout)).unwrap();
    let entries = value.get("entries").and_then(|v| v.as_array()).unwrap();
    assert!(entries
        .iter()
        .any(|v| v.get("id").and_then(|v| v.as_str()) == Some("old")));
}

#[test]
fn export_honours_top_and_filter() {
    let out = invoke(&[
        "--source=fake:steady",
        "--filter=browser",
        "--top=1",
        "export",
        "csv",
    ]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    let rows: Vec<&str> = text.lines().skip(1).collect();
    assert_eq!(rows.len(), 1, "expected one row: {text}");
    assert!(rows[0].contains("browser"));
}

#[test]
fn notify_reports_custom_window_delivery() {
    let out = invoke(&["--json", "notify", "agent check"]);
    assert!(out.status.success());
    let value = manager::io::json::parse(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let delivery = value
        .get("delivery")
        .and_then(|v| v.as_str())
        .expect("delivery label");
    let ok = value.get("ok").and_then(|v| v.as_bool()).expect("ok flag");
    // Only Windows draws its own topmost popup. Other platforms report their
    // native helper, or "unavailable" when no helper exists on the runner.
    assert_eq!(ok, delivery != "unavailable");
    if cfg!(target_os = "windows") {
        assert_eq!(delivery, "custom window");
        assert!(ok);
    }
}

#[test]
fn json_parser_rejects_excessive_nesting() {
    let nested = format!("{}[{}]", "[".repeat(65), "]".repeat(65));
    assert!(manager::io::json::parse(&nested).is_err());
    let ok = format!("{}[{}]", "[".repeat(16), "]".repeat(16));
    assert!(manager::io::json::parse(&ok).is_ok());
}

#[test]
fn process_supplied_strings_are_bounded_and_sanitized() {
    let value = fake(&["--json", "list", "--top", "10", "--filter", "system"]).join("\n");
    assert!(value.len() < 64 * 1024, "output should be bounded");
    assert!(!value.contains('\u{202e}'), "bidi override leaked");
}

#[test]
fn golden_render_still_works_after_cli_changes() {
    let dir = std::env::temp_dir().join(format!("manager-render-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("render dir");
    let path = dir.join("render.ppm");
    let out = invoke(&[
        "--render",
        "view=processes",
        "theme=dark",
        "source=fake:steady",
        "size=80x40",
        path.to_str().expect("path"),
    ]);
    assert!(
        out.status.success(),
        "render failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = fs::read(&path).expect("ppm");
    assert!(bytes.starts_with(b"P6"), "not a PPM");
    let _ = fs::remove_dir_all(Path::new(&dir));
}
