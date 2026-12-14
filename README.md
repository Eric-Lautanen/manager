# manager

[![CI](https://github.com/Eric-Lautanen/manager/actions/workflows/ci.yml/badge.svg)](https://github.com/Eric-Lautanen/manager/actions/workflows/ci.yml)
[![Release](https://github.com/Eric-Lautanen/manager/actions/workflows/release.yml/badge.svg)](https://github.com/Eric-Lautanen/manager/actions/workflows/release.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-stable-orange.svg)](https://www.rust-lang.org/)
[![Dependencies](https://img.shields.io/badge/dependencies-none-brightgreen.svg)](Cargo.toml)
![Platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20Linux-lightgrey.svg)

A small, native, dependency-free system monitor and process manager. **Every process, every
resource, one calm window, the same on Windows, macOS and Linux.** It tells you what each number
means, and it is never the thing slowing your machine down.

The window has flat, tree and app-group process views, a live summary strip, bounded history
graphs, a filter/query box, a command palette (`Ctrl+K`), keyboard controls and a calm dark/light
theme. Process rows show the real program icon on Windows (emoji/letter badges where an icon is
unavailable), and every list scrolls. Destructive actions always confirm first and are recorded
in a capped audit log.

The shield button in the title bar requests administrator rights: on Windows it shows a UAC
prompt, starts a new elevated instance and closes this one (a process cannot be elevated in
place). A declined prompt is reported and the running window stays. On macOS and Linux the
button reports that an elevated relaunch is unsupported — start `manager` elevated manually
there; see [docs/DECISIONS.md](docs/DECISIONS.md) for the per-OS caveats.

Status: Phase 0 (foundations). The CLI works today; the custom-rendered GUI arrives in Phase 1.
See [ROADMAP.md](ROADMAP.md), [docs/METRICS.md](docs/METRICS.md) for metric definitions and
[docs/FORMAT.md](docs/FORMAT.md) for file formats.

```sh
cargo build --release
manager list --sort cpu --top 20
manager info <pid>
manager stats --ledger
manager why <pid>
manager kill <pid> --dry-run
manager suspend <pid>
manager priority <pid> 10
manager tame <pid> 10 60
manager port 5432
manager snapshot save
manager export tree
manager --source fake:churn --fake-clock 1765123200 list
manager settings launch_at_login=true
manager settings start_minimized=true
manager --render view=processes theme=dark source=fake:steady size=320x180 out.ppm
```

### CLI for agents

Every read command supports `--json` (`list` also `--csv`). Global options work before or
after the command, `--flag=value` is accepted, and `--` ends option parsing. Machine output
goes to stdout; errors go to stderr as JSON when `--json` is set, with distinct exit codes
(`0` ok, `1` internal, `2` usage, `3` not found, `4` unsupported/denied, `5` refused, `6` I/O).
`manager schema` prints the authoritative command and error contract.

```sh
manager list --json --top 20            # stable, escaped, bounded rows
manager info <pid> --json               # path/cmdline redacted; add --no-redact to opt in
manager stats --json --history 10
manager audit --json --tail 20          # NDJSON log as a JSON array
manager kill <pid> --dry-run --json     # no OS change; returns an audit_id
manager --source=fake:steady --fake-clock=1765123200 list --json
```

`--source fake:scenario` plus `--fake-clock` gives byte-stable scripted data for tests and
screenshots; `manager scenarios --json` lists the scenarios and `manager capabilities --json`
reports what the current source can see. All control actions support `--dry-run`. Unavailable
values are `{"u":"Reason"}` in JSON. Process-supplied text is sanitized and length-bounded, and
`--config-dir` makes scripts hermetic. Full details: [docs/FORMAT.md](docs/FORMAT.md).

### Threshold alerts and the tray

Right-click a process and choose **Alert on this process...** (or use the command palette's
"alert on selected process") to open the structured rule editor. Pick a scope (exact PID + start,
all processes with this name, or the whole system), one of nine process metrics — CPU, memory,
virtual memory, CPU time, disk read/write, threads, handles or age — plus eight system metrics,
an above/below threshold, and hold/repeat timing. The generated rule is previewed before saving:

```text
hot: cpu.total > 90 for 30s every 5m
low: mem.available < 1g
chrome: proc:chrome.exe mem > 4g for 60s
io: pid:1234@1765123200000 disk.read > 10m
```

Rules are stored in `alerts.cfg`. `for` is how long the condition must hold, `every` is the
cooldown. Over (`>`) and under (`<`)
both work; unsupported subjects are rejected at load time. `manager alerts explain <subject>`
tells an agent what can be sampled, and `manager --source=fake:alert alerts check --json`
fires a deterministic rule for tests. The **Alerts** tab (`Ctrl+7`) lists every rule with
pause/resume and delete buttons; `manager alerts pause|resume <name>` does the same for agents.
Closing the window leaves manager in the **system tray** on Windows — use the tray's
"Quit Manager" to exit. The window opens centered at a screen-derived size: as tall as fits,
always taller than wide. Alerts appear as short-lived cards in the lower-right of the window; clicking a card selects
the process. On Windows a native notification is a **custom-rendered topmost card** drawn by
manager itself — no PowerShell window — and is also shown automatically when the main window is
hidden in the tray. Rules pinned to a PID are cancelled when that process exits (or the PID is
reused). Native cards are opt-in with `manager settings native_notifications=true`; in-app cards
can be turned off with `notifications=false`. Windows has a tray icon with Open / Pause updates /
Quit and supports
`start_minimized = true` to launch hidden into the tray; macOS and Linux do not have a tray
backend yet and say so rather than pretending.

Note: one-shot commands sample twice ~300 ms apart so CPU percentages have a real delta.

![manager window](screenshots/manager-window.png)

Keyboard shortcuts (also shown with `F1` in the app):

<!-- keymap:start -->
| Keys | Action |
|---|---|
| `/` | focus the filter box |
| `arrows` | move the selection |
| `Space` | pause / resume updates |
| `hold Ctrl` | freeze updates while aiming at a row |
| `Enter / i` | toggle the detail pane |
| `w` | why is this running? |
| `s` | suspend / resume |
| `p` | lower / restore priority |
| `Delete` | end task (confirmation required) |
| `Shift+Delete` | force kill (confirmation required) |
| `click a column header` | sort by that column (click again to reverse) |
| `] / [` | next / previous sort column |
| `r` | reverse the current sort |
| `t` | cycle flat / tree / apps view |
| `Ctrl+1..7` | processes / performance / connections / users / startup / services / alerts |
| `Ctrl+T` | cycle light / medium / dark theme |
| `wheel` | scroll the process list |
| `Ctrl+K / Ctrl+P` | command palette |
| `Ctrl+G` | go to PID or listening port |
| `F1` | this help |
| `F2` | about: source, capabilities, sampler cost |
| `F5` | refresh now |
| `Esc` | close an overlay |
| `Ctrl+Q` | quit |
<!-- keymap:end -->

No account, no telemetry, no cloud. The process list is live OS state — nothing is stored as a
task database. Destructive actions are explicit, check protection rules, are recorded in a
500 KB capped audit log (`manager audit`), and support `--dry-run`.

`[dependencies]` is empty and CI fails if it stops being empty. `#[allow(...)]` suppressions are
banned: warnings get fixed, not hidden. Every change must pass `cargo fmt --check`,
`cargo clippy --all-targets -- -D warnings`, `cargo test` and `cargo build --release` on Windows,
macOS and Ubuntu. Unsafe FFI is isolated in `sys/` and `platform/` with `SAFETY` comments.

MIT licensed. Releases are per-user installs with `SHA256SUMS` (see `docs/PACKAGING.md`). The
auto-updater is not wired yet — upgrades are manual and checksum-verified until its consent and
staged-install path is ported from the editor. Early macOS and Linux builds are beta until a human
has tried them on real desktops; GPU, sensors, IME, high-DPI and accessibility limits are
documented honestly (`docs/ACCESSIBILITY.md`).
