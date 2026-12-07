# Decisions

Log of choices made while building `manager`. The roadmap's suggestions are defaults, not
commandments: when we deviate, we say why here.

## 2026-12-07 — carried over from the user's direction

| Topic | Decision | Reason |
|-------|----------|--------|
| Name | `manager` | User confirmed. Roadmap's `taskr` is a placeholder; all code, configs and asset names use `manager`. |
| Scope | Modern Windows-Task-Manager-like process/system manager, with a little flair | User direction. Roadmap section 1 is authoritative for specifics. |
| Local vs remote | Local machine only for v1 | User direction. SSH streaming/remote viewing stays a 💭 (section 8). |
| UI order | GUI first, CLI for agents second | User direction. No TUI in v1. |
| State | Purely live OS state; no persistent process database | User direction. Config, session, snapshots and the audit log are not process data. |
| Budgets | Dynamic: refresh rate, graph resolution and retention adapt to the manager's own cost and system load | User direction. Concrete floors/ceilings still need tuning; keep the roadmap's suggested numbers as starting points. |
| Platforms | Windows first, then macOS and Linux via CI | User direction. |
| Privileges | No elevation for now; report access-denied honestly | User direction ("beyond scope for now"). Limited-view notice and elevated relaunch stay deferred. |
| Tray | In-app mini mode in v1; full tray/menu-bar widget remains 💭 | User said a tray is likely; roadmap's mini mode is the std-only substitute and avoids per-desktop FFI risk. |
| Audit log | Append-only, capped around 500 KB with rotation, readable from the CLI | User direction. Exact cap is a suggested default until Phase 5. |
| Updater default | On with opt-out, editor-style | User's earlier choice, still applicable. Disclose the GitHub request in the README. |
| Editor reuse | Copy needed files from `tmp/editor` with upstream commit hash in each header, then delete the clone | User direction. Two independent crates cannot use `#[path]` once the clone is gone. |

## 2026-12-07 — defaults adopted from the roadmap (revisit before public beta)

- **CPU % default**: 100% = whole machine (`Δ process CPU / (Δ wall time × logical CPUs)`), with a
  labelled per-core switch and a separate, optional Windows "CPU Utility" figure. Matches the
  roadmap's suggested convention and current Windows Task Manager; `docs/METRICS.md` will state it
  precisely and avoid claiming parity with a specific Windows build.
- **Default process view**: flat list with the usual columns; tree and app rollup arrive as
  selectable modes. This is the calmest first-run experience and the smallest Phase 1.
- **Process identity**: `(pid, start_time)` everywhere; never a bare PID for selection or actions.
- **Unavailable values**: first-class `Unavailable(Reason)`, never zero.
- **Recorder**: opt-in, Phase 5; no on-disk history before then.
- **Snapshot privacy**: redact command lines by default on export and in `--diagnose`.
- **Elevation**: observe unelevated; an explicit "Show all processes (elevate)" action may relaunch
  through the OS, but no privileged helper or setuid service in v1.
- **GPU/NPU/sensors**: best-effort, hidden or greyed with a reason when unsupported.

## Verification notes

- Toolchain here: `rustc 1.99.1`, `cargo 1.99.1`. `std::fs::File::lock` is stable (1.89);
  `raw-dylib` linking on Windows is available for OS libraries without import libs.
- Editor upstream commit inventoried: `ea6672b78ebdf168c55c42338df7cebbd4a6a6ae`
  (2026-11-01, "Pass the cross-check cfg through the step env"). Clone lives in `tmp/editor`.
- Earlier inventory and fresh-eyes findings were recreated in `docs/EDITOR_INVENTORY.md` and
  `docs/EDITOR_FINDINGS.md` after the workspace reset.
- Roadmap's claim that the editor's updater uses OS tooling for HTTPS is **verified**: `net.rs`
  uses `urlmon` on Windows, then curl/wget/python; host allowlist and redirect pinning are in place.
- Roadmap's claim that the editor has `--selftest` / golden CI was **wrong** at that commit: neither
  exists. We implement both ourselves in Phase 1.
