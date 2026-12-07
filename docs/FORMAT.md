# Files and formats (draft v0.1)

All files are plain text with LF endings. Writes are atomic (temp in the same directory →
flush/fsync → rename), with a brief retry on Windows if a scanner holds the target.

## Config folder

Resolution order: `--config-dir` override, `MANAGER_CONFIG_DIR`, a `manager.portable` marker
beside the executable (config beside exe), then the OS default: `%APPDATA%\manager`,
`$XDG_CONFIG_HOME/manager` (or `~/.config/manager`), `~/Library/Application Support/manager`.

| File | Purpose |
|------|---------|
| `manager.cfg` | `key = value` lines: refresh, cpu_convention, view, density, theme, columns, always_on_top, updater, redaction. Unknown keys are preserved. |
| `keys.cfg` | `action = key` overrides; conflict detection on load; reset-to-defaults command. |
| `alerts.cfg` | Threshold rules, one per line, e.g. `cpu.total > 90 for 30s`, `mem.available < 1g`. Off by default. |
| `session.txt` | Window geometry, active tab, sort column/direction, visible columns, filter text, selection identity (pid + start time). |
| `known.txt` | Glossary: common process name, expected path pattern, one-line description, source note. |
| `audit.log` | Append-only action log (see below). |
| `*.manager.json` | Saved snapshots (see below). |

## Snapshot format, version 1

A hand-written, versioned JSON subset: objects, arrays, strings, numbers, booleans and `null`.
Parsers ignore unknown fields so a newer snapshot opens in an older app with its extra columns
labelled. Strings are UTF-8 with JSON escapes; numbers are finite decimals or integers.

```json
{
  "version": 1,
  "taken_at": "2026-12-07T12:00:00Z",
  "host": "laptop",
  "os": "windows",
  "capabilities": ["cpu", "memory", "disk", "network"],
  "system": {
    "cpu_total": {"v": 23.5},
    "cpu_per_core": [{"v": 10.0}, {"u": "NotSupported"}],
    "mem_total": {"v": 17179869184},
    "mem_available": {"v": 6442450944},
    "memory_health": {"v": "normal", "source": "commit+available"}
  },
  "processes": [
    {
      "id": {"pid": 1234, "start": 1765123200000},
      "parent_pid": 1,
      "name": "chrome.exe",
      "path": {"v": "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"},
      "cmdline": {"u": "Redacted"},
      "user": {"u": "AccessDenied"},
      "cpu_pct": {"v": 4.2},
      "cpu_time": {"v": 123.45},
      "mem": {"v": 54321920},
      "threads": {"v": 17},
      "status": {"v": "running"},
      "start": {"v": 1765123200000},
      "app_family": {"v": "Chrome"}
    }
  ],
  "exited": [],
  "churn": 0,
  "ledger": {
    "busy": {"v": 35.0},
    "attributed": {"v": 31.0},
    "unattributed": {"v": 4.0}
  }
}
```

Rules:

- A metric is `{"v": <number|string|bool>}` or `{"u": "<Reason>"}`. `v` and `u` are mutually
  exclusive. Reason strings match `docs/METRICS.md`.
- `command_line`, environment blocks and other sensitive fields are **omitted or `{"u":"Redacted"}`**
  by default on save and export. `--no-redact` is an explicit opt-in and prints a warning.
- Boolean flags for protected/critical/elevated use `{"v": true|false}` or `{"u": ...}`.
- `version` must be checked on open; an unknown newer version is opened read-only with a warning.
- Unknown fields are kept in memory and re-emitted on save so a round trip does not destroy data
  written by a newer version.
- Snapshot files may be opened on another OS: columns the viewing OS lacks stay labelled with
  their stored values and are never silently converted.

## Exports

CSV (neutralise cells starting with `=`, `+`, `-`, `@`), JSON (same schema as a snapshot),
Markdown table, and a plain-text indented process tree. Every export honours redaction defaults.

## Audit log

Newline-delimited JSON objects, one per action, appended atomically:

```json
{"t":"2026-12-07T12:00:00Z","action":"kill","pid":1234,"start":1765123200000,"result":"ok","detail":"SIGTERM"}
```

- Capped at ~500 KiB; on rotation rename to `audit.1.log` (one backup), then start fresh.
- Contains **no command lines, environment blocks or full paths by default**.
- Readable by the CLI (`manager audit [--json]`) so agents can see exactly what happened.
- Failed actions are logged too, with the OS error as `result`.
