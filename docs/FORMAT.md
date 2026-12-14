# Files and formats (v0.1)

All files are plain text with LF endings. Config and snapshot writes use a direct write;
the append-only audit log is flushed and fsynced on every record.

## Config folder

Resolution order: `--config-dir` override, `MANAGER_CONFIG_DIR`, a `manager.portable` marker
beside the executable (config beside exe), then the OS default: `%APPDATA%\manager`,
`$XDG_CONFIG_HOME/manager` (or `~/.config/manager`), `~/Library/Application Support/manager`.
Every CLI command honours `--config-dir`, including `settings` and the `tame` restore record.

| File | Purpose |
|------|---------|
| `manager.cfg` | `key = value` lines: `launch_at_login`, `start_minimized`, `refresh_ms`, `cpu_convention`, `sort_mode`, `only_my_processes`, `hide_system`, `theme`, `auto_update`, `notifications`, `native_notifications`. |
| `alerts.cfg` | Threshold rules: `name: subject > value [for 30s] [every 2m]`. Off by default. |
| `session.txt` | Window geometry, active tab, sort column, filter text and selection identity. |
| `audit.log` | Append-only action log (see below). |
| `*.manager.json` | Saved snapshots (see below). |

## Snapshot format, version 1

A hand-written, versioned JSON subset: objects, arrays, strings, numbers, booleans and `null`.
Strings are UTF-8 with JSON escapes; numbers are finite decimals or integers. A metric is
`{"v": <number|string|bool>}` or `{"u": "<Reason>"}`; `v` and `u` are mutually exclusive.
Reason strings match `docs/METRICS.md` (`unavailable`, `not yet sampled`, `access denied`, ...).

```json
{
  "version": 1,
  "taken_at": "2026-12-08T15:48:46Z",
  "host": "local",
  "capabilities": ["CpuTotal", "CpuPerCore", "Memory", "Disk", "Network", "Connections", "CommandLine", "Owner"],
  "cpu_total": {"v": 23.5},
  "cpu_user": {"v": 10.2},
  "cpu_kernel": {"v": 4.1},
  "cpu_idle": {"v": 85.0},
  "cpu_irq": {"v": 0.5},
  "cores": [{"usage": {"v": 10.0}, "frequency": {"v": 2400}, "kind": "performance"}],
  "mem_total": {"v": 17179869184},
  "mem_used": {"v": 8589935616},
  "mem_available": {"v": 8589934592},
  "mem_cached": {"v": 2147483648},
  "swap_used": {"v": 0},
  "health": "normal",
  "health_source": "fake:mem_available",
  "disk_read": {"u": "not yet sampled"},
  "disk_write": {"u": "not yet sampled"},
  "net_rx": {"u": "not yet sampled"},
  "net_tx": {"u": "not yet sampled"},
  "process_count": {"v": 4},
  "thread_count": {"v": 32},
  "uptime": {"v": 86400},
  "load_avg": [0.5, 0.6, 0.7],
  "processes": [
    {
      "pid": 1234,
      "start": 1765123200000,
      "name": "chrome.exe",
      "state": "running",
      "parent_pid": 1,
      "path": {"v": "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"},
      "cmdline": {"u": "unavailable"},
      "user": {"u": "access denied"},
      "cpu_pct": {"v": 4.2},
      "cpu_time": {"v": 123.45},
      "threads": {"v": 17},
      "handles": {"v": 240},
      "priority": {"v": 8},
      "mem": {"v": 54321920},
      "mem_virtual": {"v": 201326592},
      "disk_read": {"u": "not yet sampled"},
      "disk_write": {"u": "not yet sampled"},
      "age_secs": {"v": 3600},
      "app_family": "Chrome",
      "is_protected": {"v": false},
      "is_critical": {"v": false},
      "is_elevated": {"v": false}
    }
  ],
  "exited": [],
  "churn": 0,
  "own_tick_us": 73,
  "ledger_busy": {"v": 35.0},
  "ledger_attributed": {"v": 31.0},
  "ledger_unattributed": {"v": 4.0},
  "history": [{"cpu": {"v": 30.0}, "mem": {"v": 8589934592}, "disk": {"u": "not yet sampled"}, "net": {"u": "not yet sampled"}}],
  "startup": [],
  "services": [],
  "connections": [{"pid": 1234, "port": 443, "remote": "93.184.216.34:443", "state": "established", "protocol": "tcp"}]
}
```

Rules:

- `pid` and `start` live directly on each process; `start` is a Windows-style start tick.
- A metric is `{"v": ...}` or `{"u": "Reason"}`; agents should treat `u` as "no value", not a string value.
- Command lines and paths are redacted by default on `snapshot save` and `info`; `--no-redact`
  is an explicit opt-in and prints a warning. Unless redacted, all process strings are sanitized
  (no control characters, bidi overrides or terminal escapes) and length-bounded.
- `version` must be checked on open. Unknown fields in a snapshot are ignored on load and are
  not re-emitted; a round trip through this version is lossy for newer fields.
- Inputs are bounded: JSON nesting is limited to 64 levels and snapshot files to 16 MiB.
- Snapshot files may be opened on another OS: the capabilities list says what the writer knew.

## Alert rules (`alerts.cfg`)

One rule per line, blank lines and `#` comments ignored:

```text
name: subject > value [for 30s] [every 2m]
hot: cpu.total > 90 for 30s
low: mem.available < 1g
chrome: proc:chrome.exe mem > 4g for 60s
io: pid:1234@1765123200000 disk.read > 10m
```

- Operators: `>` (over) and `<` (under). Thresholds accept a trailing `%` (`90%`); sizes accept
  `k`, `m`, `g`; durations accept `s`,
  `m`, `h`. `for` defaults to 0 s, `every` to 60 s.
- System subjects: `cpu.total`, `mem.used`, `mem.available`, `swap.used`, `disk.read`,
  `disk.write`, `net.rx`, `net.tx`.
- Process subjects: `pid:N@start` (recommended), `pid:N`, `proc:name` followed by one of
  `cpu`, `cpu.time`, `mem`, `mem.virtual`, `disk.read`, `disk.write`, `threads`, `handles`,
  `age`.
- Unsupported subjects (per-process GPU/network, system GPU, etc.) are rejected with a
  line-numbered parse error. An unavailable sampled metric never fires.
- A trailing ` paused` token keeps a rule without deleting it: `hot: cpu.total > 90 paused`.
  Paused rules never fire, never expire, and can be resumed. `manager alerts pause|resume <name>`
  toggles it; `alerts list --json` reports `paused`.
- Rule names must be unique and cannot contain `:` or `|`. Negative thresholds, `every 0s`,
  durations over 24h and `pid:N@0` are rejected. Start ticks must be positive: `0` means the OS
  could not report one and cannot safely pin a PID.
- Prefer `pid:N@start`. When that exact identity disappears the rule is **cancelled**: it stops
  firing and is removed from `alerts.cfg`. An unpinned `pid:N` is cancelled if the PID reappears
  with a different start tick (PID reuse). Name rules are dormant when nothing matches and
  re-arm on a later match; system rules never expire.
- `manager alerts check --json` reports a `cancelled` array alongside `fired`. Live GUI
  evaluation obeys sustain/cooldown; the one-shot check primes sustain so a `for 30s` rule can
  be tested immediately.
- `manager notify <message>` shows a custom-rendered lower-right notification window on
  Windows (no shell, no console); `--json` reports the delivery label. On macOS/Linux it uses
  the desktop helper and says when delivery is unavailable.
- `manager alerts list|add|remove|pause|resume|explain|check --json` manages rules for agents. `check` is a
  one-shot test: it primes sustain timers as though the condition already held, so a rule with
  `for 30s` can be verified immediately. `manager notify <message>` sends a best-effort native
  toast.

## Exports

CSV (neutralise cells starting with `=`, `+`, `-`, `@`), JSON, Markdown table, and a
plain-text indented process tree. `export json` emits a reduced row schema —
`{"processes":[{"pid","start","name","state","cpu_pct","mem"}]}` — **not** a snapshot file;
use `snapshot save` for the full schema above. Every export honours `--top`, `--sort` and
`--filter` and the redaction defaults.

## Audit log

Newline-delimited JSON objects, one per action, appended atomically:

```json
{"id":"5f8d3f8214cb7ab4","t":"2026-12-08T15:48:46Z","action":"kill","pid":1234,"start":1765123200000,"result":"ok","detail":"SIGTERM"}
```

- `id` is a stable hash of `(t, action, pid, start)` so control results can be correlated
  without parsing `detail`.
- Capped at ~500 KiB; on rotation rename to `audit.1.log` (one backup), then start fresh.
- Contains **no command lines, environment blocks or full paths**.
- Readable by the CLI (`manager audit [--json] [--tail N] [--tail=N]`) so agents can see exactly
  what happened. The single rotated `audit.1.log` is included (oldest first), and `--json`
  reports `invalid_lines` for truncated or corrupt NDJSON.
- Dry runs are logged with actions like `kill:dry-run` and `result: "dry-run"`.
- Failed actions are logged too, with the OS error as `result`.

## CLI contract

`manager schema` emits the authoritative machine-readable command/error contract. In brief:

- All read commands support `--json`; `list` also supports `--csv`. Machine output goes to
  stdout; errors go to stderr and are JSON objects when `--json` is in effect.
- Global options work before or after the command; `--` ends option parsing; `--flag=value`
  is accepted for value flags.
- Exit codes: `0` ok, `1` internal, `2` usage, `3` not found, `4` unsupported/denied,
  `5` action refused, `6` config/audit I/O.
- Unavailable values are `{"u":"Reason"}` in JSON and `unavailable` in CSV.
- Every control action supports `--dry-run` and, with `--json`, returns an object with
  `action`, `pid`, `start`, `result`, `dry_run` and `audit_id`.
