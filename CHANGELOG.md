# Changelog

## Unreleased — narrower filter

- Title-bar filter box narrowed (180 → 140 px, with a tighter width cap) so all seven tabs —
  including **Alerts** — fit at the new 740 px default width. Added a regression test.
- Golden re-baselined for the narrower filter.

## Unreleased — shorter dynamic default

- Default dynamic height capped at **800 px** instead of 900 (width follows at `height - 60`, so
  the window stays taller than wide). On a 1920×1200 screen this opens at 740×800, centered.
- `geometry_version` bumped to **3** so the previous 800×900 rect is ignored on upgrade.

## Unreleased — session geometry version

- `session.txt` now carries a `geometry_version`. Geometry saved by the previous 1280×720
  default is ignored, so the screen-derived centered size actually takes effect on upgrade;
  tab/sort are preserved. Verified live: 1920×1200 screen → 800×900 window at x=560, y=150 (now superseded by the 740×800 default).
- State/CPU headers shortened to `ST` / `CPU%` so they no longer crowd each other.

## Unreleased — Alerts tab, tray lifecycle, dynamic size, tighter columns

- New **Alerts** tab (`Ctrl+7`, palette entry) lists every configured rule with its condition,
  status and per-row **Pause/Resume** and **Delete** buttons. Row hover/select, keyboard Up/Down/
  Space/Delete, scrolling and the empty state are all wired. Rules carry a persisted ` paused`
  token in `alerts.cfg`; paused rules never fire or expire. `manager alerts pause|resume <name>`
  and `paused` in `alerts list --json` give agents the same control.
- Window close now **hides to the system tray** on Windows; only tray **"Quit Manager"** (or OS
  shutdown) exits. Tray "Open Manager" and a second launch restore a hidden window. macOS/Linux
  still quit on close because they have no tray yet.
- Default window size is now **screen-derived**: as tall as fits (max 800), always taller than
  wide (max 800), centered, with a taskbar margin. Short displays get a smaller centered size.
- Processes table: narrower adaptive columns, a **greyscale state glyph** instead of words, and
  single-unit durations (`2d`, `3h`, `15m`, `39s`). Column widths scale down on narrow windows
  so the command line keeps a readable slice; tab labels are abbreviated to fit all seven.
- All open popups are now modal for hover, clicks, wheel and touch pan; rows behind a menu or
  dialog are no longer highlighted. Painting itself suppresses row highlights while an overlay
  is open. Editor spacing is driven by one shared layout with generous vertical gaps.
- Added regression tests for pause/delete, tab indices, close/quit lifecycle, dynamic default
  size, compact durations and modal hover. Golden re-baselined.

## Unreleased — modal menus and editor spacing

- Process context menus are now modal: while one is open, mouse hover, clicks, wheel and touch
  pan only affect the menu (or dismiss it). The last menu item used to be unclickable when the
  menu opened near the bottom of the window because it fell into the footer "chrome" band.
- Replaced the alert editor's duplicated hardcoded row offsets with one shared `AlertEditLayout`
  used by both painting and hit-testing. Section captions (TARGET, WHAT TO WATCH, CONDITION,
  TIMING), the preview, hint and buttons now have consistent, generous vertical gaps in all
  themes and at short window heights.
- Added regression tests for menu clicks over the footer, outside-click dismissal, inert hover
  behind an open menu, and every vertical gap in the editor layout.

## Unreleased — notification UI, cancellation and CLI correctness

- Replaced the PowerShell toast with a **custom-rendered Win32 notification window**: a topmost,
  borderless lower-right card drawn with our own Canvas and bundled fonts, spawned in a detached
  helper with `CREATE_NO_WINDOW`. No console flash, no shell script, no encoding mismatch.
  `manager notify` now reports a real delivery label (`custom window` / `unavailable`).
- Alerts are visible when the window is hidden/tray-only (one custom popup per burst), native
  delivery is bounded to one popup per tick, and toast clicks no longer steal clicks from open
  dialogs.
- **PID cancellation**: pinned `pid:N@start` rules are retired when the process exits (and stay
  retired), unpinned `pid:N` rules cancel on PID reuse, and cancelled rules are removed from
  `alerts.cfg`. CLI `alerts add` refuses unpinned PIDs; `explain` reports pinning.
- Alert rules now reject negative thresholds, zero/absurd cooldowns, duplicate names, `:`/`|` in
  names, `@0` start ticks and unparseable Rate serialisation. Comments and hand-written lines are
  preserved on save/remove. `AlertState` prunes stale entries and survives backwards clock steps.
- CLI correctness: `audit`, unknown commands and bad snapshot subcommands no longer sample twice;
  `audit` reads the rotated log, supports `--tail=N` in both modes and reports invalid NDJSON
  lines. `list --json` uses `{"u":"Reason"}`, `list --csv` quotes once, `export` honours
  `--top/--sort/--filter` (including tree), `snapshot` names resolve against `--config-dir`,
  settings JSON uses lowercase enums and `set` rejects unknown keys and out-of-range refresh.
- CLI `tame` now spawns a detached restore helper (so the priority really reverts) and reports an
  `audit_id` matching `tame:start`. `--tree` no longer bypasses the multiple-root kill guard.
- Added 12 unit and 12 CLI regression tests covering cancellation, PID reuse, rate round-trips,
  clock jumps, comment preservation, rotated audit, export filters and delivery labels.

## Unreleased — polish pass

- The editor now fits short windows without clipping (the keyboard hint is hidden when there is
  no room), toast text is truncated to its card, `Delete` clears a focused text field, and
  thresholds accept a trailing `%` (`cpu.total > 90%`).
- `manager alerts check` now primes sustain timers, so a one-shot agent check can fire a rule
  that uses `for 30s` instead of always returning empty.
- Verified the editor and toasts in all three themes plus a 640×480 window via deterministic
  `--render` captures.

## Unreleased — structured alert editor

- Replaced the raw rule line with a proper form: editable rule name, three target scopes
  (exact PID + start, all processes with this name, whole system), a 9-metric process grid
  (+8 system metrics), above/below toggle, threshold with unit hint, and hold/repeat presets.
- Keyboard-first: `Tab` cycles fields, `Left/Right` changes the focused choice, digits 1–9 pick
  a metric, typing edits the name/threshold, `Enter` saves, `Esc` cancels. Every field is also
  clickable. A live rule preview and inline validation errors show what will be saved.
- Added "alert on selected process" to the command palette. `--render ... alertedit` gives a
  deterministic headless render of the editor for visual checks.

## Unreleased — tray and threshold notifications

- Windows system tray icon with Open / Pause updates / Quit menu, left-click to reveal the
  window, and true hidden start when `start_minimized = true`. macOS and Linux keep the old
  behaviour and report the missing tray honestly.
- Threshold rules now support per-process targets (`pid:N@start`, `pid:N`, `proc:name`) and
  metrics (`cpu`, `mem`, `mem.virtual`, `cpu.time`, `disk.read`, `disk.write`, `threads`,
  `handles`, `age`), over/under operators, `for <duration>` sustain and `every <duration>`
  cooldown. Rules that reference unsampled data (per-process network/GPU) are rejected at
  load time with a clear error instead of silently never firing.
- Right-click a process → "Alert on this process..." opens a rule editor pre-filled with the
  process's PID + start time. In-app alert cards stack in the lower-right, can be clicked to
  select the offending process, and expire on heartbeats. Settings expose in-app alerts and
  opt-in native toasts; the Windows PowerShell toast script now passes text on stdin and
  builds its XML node safely (verified locally).
- Added `fake:alert` for deterministic threshold demos, `manager alerts add|remove|explain`,
  `manager notify <message>`, JSON rule/check payloads with observed values and PID/start,
  and `settings notifications/native_notifications` keys.
- Fixed alert evaluation running on every 40 ms heartbeat instead of only on adopted samples,
  and the status banner never requesting a redraw when it cleared.

## Unreleased — agent-facing CLI contract

- Global options (`--json`, `--csv`, `--source`, `--config-dir`, `--top`, `--sort`, `--filter`,
  `--fake-clock`, `--no-redact`) now work before or after the command; `--flag=value` and `--`
  are accepted. Unknown flags and missing values are usage errors instead of being ignored.
- Distinct exit codes: `0` ok, `1` internal, `2` usage, `3` not found, `4` unsupported/denied,
  `5` refused, `6` config/audit I/O. Errors are JSON objects on stderr with `--json`.
- Every read command now has a real JSON mode: `why`, `slow`, `port`, `alerts`, `settings`,
  `--diagnose`, `scenarios`, `capabilities`, `audit --tail` and `snapshot list`. Added
  `capabilities`, `schema` and `snapshot list/show` commands.
- `info` redacts path and command line by default (`--no-redact` opts in with a warning) and
  all process-supplied text is sanitized and length-bounded. JSON nesting is capped at 64 levels
  and snapshot files at 16 MiB.
- Control actions (`kill`, `suspend`, `resume`, `priority`, `tame`) now all support `--dry-run`
  and, with `--json`, emit structured results with a stable `audit_id` matching the audit log.
  Dry runs are logged as `*:dry-run` and never change the OS. An empty target can no longer
  match every process with `--all`/`--tree`.
- `--config-dir` is honoured by `settings` and by `tame`'s delayed restore. An unsupported OS
  source is now an explicit exit-4 error instead of a "success" with zero processes.
- Added `tests/cli.rs` contract tests (13 cases) covering flags, exit codes, JSON validity for
  every read command, redaction, dry runs, config isolation and parser bounds. Live tests skip
  live assertions where the source is unsupported (macOS).
- Documented the real CLI contract in `docs/FORMAT.md` and `README.md`.

## Unreleased — theme contrast

- Medium is now a standard GitHub Dark Dimmed palette (canvas `#22272E`, raised `#2D333B`,
  softened text `#CDD9E5`, accent `#6CB6FF`) instead of an off-spec blue-slate. Text was dimmed
  to reduce the halation ("blurry") effect of near-white on dark, and secondary text was lifted
  so it stays above WCAG AA on selected rows.
- Dark keeps GitHub Primer Dark but softens body text from `#E6EDF3` to `#C9D1D9` and lifts
  muted text to `#A0AAB5`; light uses GitHub's muted `#57606A`. All three selection tints are
  lighter so text on a selected row stays legible.
- Added `layout::theme::{contrast_ratio, over}` and a test asserting every theme's body and
  secondary text clears 4.5:1 on the window, raised surfaces and selection, plus a halation
  guard keeping dark body text in the 7–13:1 band.

## Unreleased — performance and code quality pass

- Footer buttons are now plain text like the title-bar tabs: no borders or boxes at rest,
  a quiet tab-style fill on hover, and the active tab's accent underline while a popup is open.
  Labels are ASCII-only so golden renders cannot depend on OS fallback fonts.
- Cached the process row count so the 25 Hz heartbeat no longer rebuilds every `RowView`
  (and its Strings); `paint_rows` no longer builds the row model twice per frame.
- Connections summary counts are computed in one pass; the shared list table and Connections
  painter no longer re-derive geometry (Users no longer groups the snapshot twice a frame).
- Smoothing and lazy-leader evaluation now run once per adopted sample, not every 40 ms —
  the 65/35 EMA finally means 65/35 per sample.
- Auto-theme OS polling throttled to at most once per second (was ~50 registry reads/sec).
- Fixed the F5 refresh race: the UI thread no longer drains the sampler's flag, and the worker
  produces exactly one sample per wake-up instead of two.
- Program icons are now borrowed from a bounded (256-entry) cache instead of cloning a 16 KB
  bitmap per visible row per frame; fixed a GDI bitmap leak on mask-only icons and added
  compile-time layout asserts for the Win32 GDI structs.
- `TOKEN_USER` is read through a typed `#[repr(C)]` struct (portable to 32-bit) with the
  returned length validated; CLI option parsing no longer has an `unreachable!()` panic.
- Untrusted command lines/paths are sanitised at the UI boundary; reduced-motion preference
  is now wired into `ScrollState`.
- Added a release-build 5,000-process frame-time test against the 60 fps budget, plus four
  regression tests (refresh flag, row-count cache, smoothing cadence, ASCII footer labels).
  Measured frame time improved from ~3.8 ms to ~2.7 ms in release.

## Unreleased — layout polish

- Confirm dialog: fixed the "IRREVERSIBLE" badge overlapping the pid line, corrected
  "affects 1 processes" grammar, and gave the diagnosis/button rows explicit spacing.
- Process table: removed the empty-line gap between the column header and the first row
  (`ROW_Y` now follows the header's text rhythm instead of `HEADER_Y + 26`).
- Expanded groups and tree children are now genuinely indented with quiet tree guide lines
  instead of leading spaces in the label; the name truncation accounts for the indent.
- Added a "No processes match this filter." empty state; alert messages now sit on an opaque
  pill instead of overlapping the last row.
- `sc query` states are normalised to "Running"/"Stopped" instead of "4 RUNNING".
- Verification scripts now hide their console and keep the app topmost, so captures and
  clicks are no longer disturbed by an overlapping terminal window.

## Unreleased — scrolling, real icons, ownership and system tabs

- Fixed process-tab scrolling: `paint_rows` used absolute document Y, so wheel input pushed rows
  off the bottom and blanked the list. Rows now paint in viewport space, the scroll offset is
  re-clamped when the list shrinks, and one shared `ScrollState` is sized per active tab.
- Every list tab (Connections, Users, Startup, Services) now scrolls with its own row geometry
  and a scrollbar; Connections no longer caps at the visible rows.
- Real Windows program icons via `ExtractIconExW`/`GetDIBits`, cached by image path; colour-emoji
  or letter badges for processes whose icon is unavailable. Headless renders use the deterministic
  letter badge so golden images stay OS-independent.
- Windows now resolves each process's account and elevation from its token, so "Only my
  processes", the Users tab and the admin shield badge work. `hide_system` uses a real
  classification (owner, path, critical flags, known hosts) instead of the kill-safety denylist.
- Settings toggles now mirror into the persisted settings (and palette toggles persist too).
- Services/Startup data is carried on every sampler tick instead of appearing on 1 of 20;
  Startup also reads HKCU/HKLM Run keys and both Startup folders.
- Hover tooltips (title bar + column headers) with a thin theme-coloured border; a shield emoji
  for the admin button and a shield corner badge for elevated processes.
- Footer buttons restyled with themed borders; removed the "F1 help" status text; column headers
  now use a hand cursor; exited ghost rows are hidden while filtering.
- 11 new regression tests (scroll clamp/reconcile, per-tab geometry, filters, classifier,
  sampler lists, tooltip/cursor behaviour).

## Unreleased — dashboard, polished popups and elevation shield

- New `ui::panel` widget module: shared panel headers, section captions, key badges, toggle
  switches, status pills, metric cards, time-series graphs and per-core bars.
- Settings is now a titled panel with grouped sections and real on/off switches; Help is a
  two-column shortcut reference with key badges. About, palette, goto, confirm and the context
  menu share the same panel chrome.
- Connections is a real table with summary pills, column headers, alternating rows and state
  pills. Performance is a dashboard with four metric cards, two gridded history graphs,
  per-core bars and a compact info line.
- Title-bar shield button: relaunches elevated via UAC on Windows and quits this instance;
  declined prompts and unsupported platforms report a toast instead of quitting. Already-elevated
  instances say so. Unit tests cover all four paths.
- Unit tests no longer read or write the user's real config directory.
- Footer buttons now work while a popup is open, and clicking one replaces the current popup.

## Unreleased — popup polish

- Visible filter focus, close buttons on every popup, and Confirm/Cancel buttons on the kill modal.
- Active/hover theme-aware footer buttons; theme name shown on the theme button.
- Help, Why, Slow and Details are now titled panels instead of loose text over the table.
- Popups are modal: a click outside dismisses them, a click on a panel cannot select a row behind
  it, and Escape closes About and Settings too. Close buttons use the same bar-drawn × as the
  window chrome.
- Verified every popup with real Win32 clicks/keys (help, settings, filter, confirm, context menu).

## Unreleased — scrolling

- Wheel glides and scrollbar-thumb drags now repaint every frame; verified with a real wheel
  event and a 5,000-process unit test.

## Unreleased — title bar click

- Forward non-client title-bar presses so clicking the drag strip clears the row highlight.

## Unreleased — footer, audit and memory

- Persistent footer controls (help, about, theme, settings) with a settings popover.
- Clicks anywhere outside the process table clear the row highlight; menu keyboard/hover support.
- Full code audit: no panics on startup, locked audit writes, bounded font cache, and a scalar
  sampler ring reducing idle RAM from ~55 MB to ~21 MB. See docs/AUDIT.md.

## Unreleased — menu freeze

- The process list stays frozen while the action menu is open and applies held snapshots on close.
- Title-bar clicks clear the row highlight and close the menu.

## Unreleased — filter, responsiveness and performance

- Filter box moved into the title bar; header/title clicks and Esc clear row selection.
- Immediate unfreeze on real mouse-leave events.
- EMA-smoothed CPU display and lazy sort by default to reduce tick jumpiness.
- Cached per-process details and stripped sampler history; audit log writes are locked.

## Unreleased — UI redesign

- Switch-only tabs, no summary strip; totals moved into the column headers.
- Grouped/collapsed process rows, hover highlight, and a cursor-side action menu.
- Smooth inertial scrolling with a draggable scrollbar.
- Hover freeze clears when the pointer leaves the app; three themes and a theme setting.
- Command-line column falls back to the executable path when the OS refuses the read.

## Unreleased — gap-filling round

- Real KeyUp events and Ctrl-held list freeze; lazy/responsive sort with hysteresis.
- Find-by-port with Windows connection tables, `taskr port`, and Ctrl+G go-to prompt.
- Read-only Connections, Users, Startup and Services tabs.
- Only-my-processes and hide-system toggles; honest ancestry when start times are unavailable.

## Unreleased — debug round

- Fixed window repaints so live sampler snapshots reach the screen.
- Fixed cursor hit regions and added click-to-sort on column headers.
- Formatted CPU/time values honestly and reserved a footer so the status line no longer overlaps rows.
- Added a window-only screenshot helper and a deterministic headless render.

## 0.1.0 — foundations through Phase 4 (work in progress)

- std-only native process/system manager crate with no dependencies.
- Sampler with PID+start-time identity, delta math, CPU ledger, lifecycle tracking and bounded history.
- Pure OS parsers, a scripted fake machine and golden headless renders.
- CLI: `list`, `info`, `stats`, `why`, `slow`, `kill`, `suspend`, `resume`, `priority`, `tame`,
  `audit`, `settings`, `alerts`, `export`, `snapshot`, `--diagnose`, `--render`.
- Custom-rendered window with flat/tree/app views, search/query, command palette, summary strip,
  history graphs, dark/light themes, session restore and confirmations for destructive actions.
- Per-user launch-at-login and start-minimized settings.
- Versioned redacted snapshot files and CSV/JSON/Markdown/tree exports.
- Live sanity, golden render, policy and cross-target checks in CI.
