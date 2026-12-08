# Code audit — 2026-12-08

Scope: whole crate, including the vendored editor code under `src/gfx`, `src/ui`, `src/layout`
and `src/platform` (each copied file carries upstream commit `ea6672b78ebdf168c55c42338df7cebbd4a6a6ae`).

## Policy checks (passing)

- `cargo fmt --check`
- `cargo clippy --all-targets -- -D warnings`
- `cargo clippy --target x86_64-unknown-linux-gnu --all-targets -- -D warnings`
- `cargo clippy --target x86_64-apple-darwin --all-targets -- -D warnings`
- `cargo test` (unit, golden, live sanity, ignored soak)
- `cargo build --release`
- `[dependencies]` empty; no `#[allow(...)]` or `#[expect(...)]` anywhere in `src/` or `tests/`.
- `unsafe` appears only in `sys/` and `platform/`, and every block has a `SAFETY` note.

## Clippy pedantic

A pedantic run (`-W clippy::pedantic`) reports ~1084 warnings, overwhelmingly in the vendored
editor renderer/platform code. The project policy is strict `-D warnings` (which passes), not
pedantic; rewriting 20k lines of vendored code to satisfy style lints would create churn without
functional benefit. Our own modules (`model`, `fmt` histories, `query`, `sampler`, `explain`,
`act`, `alert`, `io`, `settings`, `cli`, `app`) were reviewed individually for the issues below.

## Findings and fixes

- **Startup panics:** `run_gui` used `expect()` for source creation and the first sample. It now
  prints an actionable error and exits with status 1. Remaining `unwrap()` calls are in tests,
  or on trusted build-time embedded font data (`FontSystem::load_embedded`).
- **Race:** `audit.log` appends and rotation now take an advisory `audit.lock` shared by the GUI
  worker and separate CLI processes. Sampler → UI communication is a single `mpsc` channel; the
  refresh flag is an `Arc<AtomicBool>`; no `unsafe` shared mutable state crosses threads.
- **Lost updates:** snapshots arriving while the list is frozen (menu, hover, Ctrl, pause) are
  held in one pending slot and applied when unfrozen, rather than dropped.
- **Memory:** the sampler ring stored 512 whole snapshots (including nested history, connections
  and system lists). It now stores only scalar `HistoryPoint`s. The glyph cache is bounded to 4096
  entries and `FontSystem::trim` drops cached rasters and mapped fallback fonts every ~10 s of
  sample time. Measured idle working set on Windows fell from **54.9 MB to ~21 MB** with a
  200-process list.
- **Sampler CPU:** slow-changing per-process fields are cached by `(pid, start time)` and
  refreshed every 5 ticks; only CPU time is read every tick. A ~200-process sample fell from
  ~23 ms to ~10-12 ms (`manager stats` prints the last read cost).
- **Untrusted text:** process names, paths and command lines are sanitised; no CLI string is
  built from process text; exports neutralise spreadsheet formula prefixes; snapshots redact
  command lines by default.
- **Error handling:** OS-specific errors are typed (`SourceError`, `ActError`, `AlertState`,
  `StoreError` equivalents) and surfaced with reasons rather than zero/false. Unknown metrics
  stay `Unavailable(Reason)`.

## Known remaining gaps

- macOS needs an `NSTrackingArea` installed for `mouseExited` to fire; the short idle fallback
  still clears hover freeze there.
- Auto-updater is deferred; `auto_update` is persisted but no network code exists yet.
- Accessibility tree, elevation, CPU affinity/efficiency mode and deep per-process detail are
  deferred per `docs/DECISIONS.md`.
- Hardware-dependent features (GPU, sensors, >64 CPUs, hybrid topologies) are unverified on CI
  runners.
