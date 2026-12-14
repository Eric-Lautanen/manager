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
| Launch/start settings | `manager.cfg` gets `launch_at_login` (per-OS autostart registration) and `start_minimized` (open hidden/tray with a small window) | User direction, 2026-12-07. No per-process launch actions in v1. |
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

## 2026-12-07 — Phase 1 deviations and defaults

- **Editor code reuse:** copied `gfx/*`, `ui/{event,keymap,menu,overlay,scroll,titlebar}`,
  `layout/{theme,display_list}` and `platform/{mod,windows,linux,macos}` with upstream-commit
  headers. Fixed editor findings U6 (narrow title bar), U9 (`Canvas` overflow), the stale
  `crate::mem` hooks, the editor-only file-dialog patterns and the RAM-probe test that
  redeclared `GetProcessMemoryInfo`.
- **Keymap:** replaced the editor's section table with `manager`'s actual shortcuts; the README
  table is generated from `ui::keymap::markdown_table()` and a test refuses drift.
- **Sampler → UI:** the sampler worker sends immutable snapshots over `std::sync::mpsc`; the UI
  drains the channel on the platform heartbeat. This avoids per-OS cross-thread event-loop
  wake-up FFI in the alpha; latency is one heartbeat. Revisit if it feels sluggish.
- **Stable list:** freeze on pointer hover and explicit `Space` pause are implemented. Freezing
  while `Ctrl` is held is deferred because the copied event vocabulary has no `KeyUp` event.
- **Updater:** deferred to Phase 5 with packaging/signing. The alpha is dogfooded by building
  locally; shipping alpha builds that self-update would need the release pipeline first.
- **Launch/start settings:** `launch_at_login` uses HKCU Run on Windows and standard autostart
  files on Linux/macOS; `start_minimized` minimizes once on the first tick. Both live in
  `manager.cfg` and are editable with `manager settings key=value`.
- **Golden renders:** `manager --render size=320x180 ... out.ppm` uses the bundled fonts and the
  fake source. A committed golden PPM is compared byte-for-byte in `cargo test`.

## 2026-12-07 — Phase 2 defaults and deferred details

- **Views:** flat, tree and app-rollup are selectable with `t`. Tree links are accepted only when
  the parent's start time is earlier; cycles and orphans become roots so no process is lost.
  App grouping is labelled as a heuristic in the UI (`~` marker when no OS family was supplied).
- **Filter language:** implemented in `query/` (`cpu>`, `mem>`, `pid:`, `user:`, `path:`, text,
  `and`/`or`/`not`) and reused by the search box and CLI.
- **History:** bounded 240-point rings of system CPU/memory/disk/network, rendered as quiet bars
  on the Performance tab. Per-process sparklines are deferred to the Phase 3 detail pane.
- **Keys:** `keys.cfg` adds aliases for named actions and rejects duplicate keys/unknown actions.
  It does not remove built-in bindings yet — a fully replaceable dispatcher is a later pass.
- **About (F2):** reports source, last sampler read cost and capability count. `--diagnose` and a
  full About screen with per-metric definitions arrive with packaging.

## 2026-12-07 — Phase 3 scope

- **Control actions:** `suspend`, `resume`, nice-like `priority`, and time-boxed `tame` are
  implemented with audited per-OS calls and an audit entry. Tame runs in a short-lived thread;
  the timer is not a resident service. Kill preview shows the affected subtree count and the
  pure kill diagnostics.
- **Explain panel (`w`):** uses the pure explain engine (ancestry with start-time validation,
  context, confidence labels). "Why can't I kill this?" rules are shown in the confirmation panel.
- **Saved filters:** `filters.cfg` (`name = expression`) and `manager list --filter @name`.
- **Deferred to Phase 4/5:** connection → PID lookup (`taskr port`), CPU affinity and Windows
  efficiency mode, elevated relaunch, and the full About/diagnose screen. Elevation is explicitly
  out of scope by user direction; port lookup needs per-OS connection tables and is not faked.
  Public beta is therefore gated on the remaining CI/live verification, not claimed at this commit.

## 2026-12-07 — Phase 4 scope

- **Explain depth:** deterministic `why is it slow?` rules (command palette and `manager slow`)
  and a shipped `samples/known.txt` glossary copied to the config dir on first run with a source
  note per entry. A path mismatch is phrased as a prompt to look, never a verdict.
- **Snapshots:** version 1 JSON written by our own parser/serializer, redacting command lines by
  default (`--no-redact` warns), with `manager snapshot save/open`. Unknown fields are ignored on
  load. Exports: CSV (formula-neutralised), JSON, Markdown and a text process tree.
- **Deferred:** startup/services/users/connections tabs, GPU/sensor panels, hybrid topology and
  the full `--diagnose` command. These need per-OS data sources that are not yet worth the
  surface area; capabilities are still reported honestly in About and the snapshot file.
  The updater and packaging remain Phase 5 work, so no beta is published from this commit.

## 2026-12-07 — Phase 5 distribution

- **Alerts:** `alerts.cfg` rules with sustain and one-minute cooldown, evaluated from snapshots;
  `manager alerts check` and a quiet in-app banner. Notifications use OS tools with the message as
  a separate argument where available. Alerts are off until a rule file exists.
- **Packaging:** per-user install scripts for Windows/Linux/macOS and a tagged release workflow
  with explicit `SHA256SUMS` generation (no wildcard that could swallow the manifest).
- **Updater:** deliberately not ported in this commit. It needs OS HTTPS helpers, a consent UI
  and a staged installer launch before it can be trusted; a fake or unverified updater would be
  worse than a documented manual upgrade. The editor implementation remains the reference in
  `tmp/editor`. See `docs/PACKAGING.md`.
- **Soak/performance:** an ignored 5,000-process/120-tick test is available for nightly/CI use.

## 2026-12-07 — Debug round from screenshots

- **Live updates:** the window only repainted on expose/resize because the app never called
  `Host::request_redraw()` when a sampler snapshot arrived. It now requests a redraw on every
  new snapshot and on input events; the status line reports `live`, `frozen (hover)` or `paused`
  plus measured µs/tick. Verified live CPU changing across window-only screenshots.
- **Cursor and clicks:** the I-beam incorrectly covered the custom title bar; hit-testing now
  gives Hand over title buttons and sortable header columns, I-beam only over the filter row.
  Header columns are click-to-sort (click again reverses), with `]`, `[` and `r` equivalents.
  Verified with synthetic Win32 mouse input at the window's real origin (the window sits at
  x=320 on this machine, which initially made test clicks land on the wrong column).
- **Honest values:** unavailable memory no longer renders as `0 B`, CPU shows one decimal plus
  `%`, CPU time/age use `m/s` and `h/m`, and a command-line column fills the empty right side.
- **Golden determinism:** headless renders zero the real measured `own_tick_us` before drawing.
- **Screenshots:** `tools/screenshot.ps1` captures only the manager window (it forces the window
  on top for the capture). One clean capture is kept at `screenshots/manager-window.png`.

## 2026-12-07 — Gap-filling round

- **Ctrl-held freeze:** added a real `KeyUp` event to the shared vocabulary and all three
  backends; `Ctrl` now freezes the list like Task Manager. Verified with injected events in a
  unit test (synthetic OS-level Ctrl was unreliable because focus belongs to the desktop app).
- **Stable sort:** `sort_mode = lazy|responsive` in `manager.cfg`. Lazy keeps the current leader
  pinned until a challenger has led for two seconds; toggled from the command palette and shown
  in the status line. Added `]`, `[` and `r` controls.
- **Find by port:** `ConnectionRecord` in the snapshot, `GetExtendedTcpTable` on Windows and a
  scripted fake scenario for tests/goldens. `taskr port <n>` prints the owner and its ancestry;
  `Ctrl+G` opens a go-to PID/port prompt. Connection data is collected on demand by the OS
  source, not faked on platforms without it.
- **Extra tabs:** Connections, Users, Startup and Services are read-only. Startup folders and
  fixed-argument service commands (`sc`, `systemctl`, `launchctl`) are sampled every 20 ticks.
- **View toggles:** `only_my_processes` and `hide_system` settings, toggled from the palette.
- **Ancestry honesty:** an unavailable start time is no longer a "recycled PID" verdict; it is
  labelled `unknown` with an explicit "start time unavailable" note. Tree building keeps such
  processes in the hierarchy.
- **Still deferred:** on-disk recorder/scrubber, auto-updater, accessibility tree, elevation,
  CPU affinity/efficiency mode, deep per-process detail (threads/handles/modules), and column
  chooser. These are large, OS-specific, or explicitly out of scope by user direction.

## 2026-12-07 — UI redesign pass

- **Chrome:** tabs are switch-only (no per-tab × or new-tab +); the CPU/memory/disk/network
  summary strip is gone. Total CPU and total memory now label their columns in the table header.
- **List:** grouped-by-app is the default and starts collapsed; `▸/▾` rows expand with click or
  ←/→. Single-process groups render as ordinary rows. Hover highlights a row; click opens a
  small action menu at the pointer (end/kill, suspend, priority, explain, copy PID).
- **Live behaviour:** leaving the window clears the hover freeze after a few heartbeats (no
  WM_MOUSELEAVE plumbing needed), and `Ctrl`-hold freeze remains available.
- **Scrolling:** the editor's `ScrollState` drives wheel glides, touch coast and a visible
  scrollbar with thumb dragging. Smooth motion is deterministic enough for golden tests because
  headless renders don't animate.
- **Themes:** light, medium and dark, cycled with `Ctrl+T`, plus `theme = auto|light|medium|dark`
  in `manager.cfg`.
- **Command line:** Windows reads the PEB's process parameters with a VM-read handle; failures
  are honest. Since many processes refuse VM_READ, the column falls back to the image path with
  "(command line unavailable)" rather than showing a dash.

## 2026-12-07 — filter placement and performance pass

- **Filter** moved into the title bar on the right, as a regular search box next to the window
  buttons; the dedicated search row is gone. `TitleHit::Search` gives it an I-beam, and clicks
  anywhere else in the title bar or the column header clear the row highlight and close the
  action menu (Esc does too).
- **Unfreeze:** real `MouseLeave` events are now generated by all three backends (Win32
  `TrackMouseEvent`, X11 `LeaveNotify`, AppKit `mouseExited`). Windows and Linux clear instantly;
  macOS has no mouse-exited tracking area installed yet, so the short idle fallback still applies.
- **Smoothing:** GUI CPU values use an EMA (65% old / 35% new) and `sort_mode` now defaults to
  `lazy`, so a one-tick leader does not reshuffle the table. Raw values remain in CLI/snapshot.
- **Sampler cost:** path, command line, handle count, priority and memory are cached by
  `(pid, start time)` and refreshed every 5 ticks (~2.5 s); only CPU time is read every tick.
  On this machine a 200-process sample fell from ~23 ms to ~12 ms. The sampler ring stores
  stripped snapshots (no nested history/connections/lists) to avoid quadratic memory growth.
- **Race:** `audit.log` appends now take an advisory `audit.lock`, so the GUI worker and separate
  CLI processes cannot interleave records or race a rotation.

## 2026-12-07 — menu freeze and selection clearing

- While the cursor-side action menu is open the list stays frozen; snapshots that arrive during
  the freeze are held in a single pending slot and applied when the menu closes, rather than
  dropped. The status line says `frozen (menu)`.
- Any click in the title bar (including the filter box) clears the row highlight and closes the
  menu, as do header clicks and Esc.

## 2026-12-08 — footer controls and full audit

- **Click-to-clear:** any click on the title bar, footer, scrollbar, column header, other tab,
  or blank space below the last row clears the row highlight and closes the action menu; Esc does
  too. Only clicking a process row selects it.
- **Action menu:** items are larger, highlight on hover, and can be activated with ↑/↓/Enter or
  keys 1–6 as well as the mouse. The list stays frozen while the menu is open.
- **Footer:** `? Help`, `i About`, `◐ Theme` and `⚙ Settings` on the right, opposite the live
  status. The settings popover persists theme, launch-at-login, auto-update, start-minimized,
  lazy sort, only-my-processes and hide-system choices to `manager.cfg`.
- **Audit:** see `docs/AUDIT.md`. Strict clippy/fmt, no suppressions, no dependencies, `unsafe`
  isolated with SAFETY notes; startup expects replaced with graceful exits; audit writes locked;
  sampler ring reduced to scalar samples; glyph cache bounded and trimmed. Idle working set
  dropped from ~55 MB to ~21 MB.

## 2026-12-08 — title bar click fix

- The empty title-bar strip maps to `HTCAPTION` on Windows, so its press arrives as
  `WM_NCLBUTTONDOWN`, not `WM_LBUTTONDOWN`; the app never received the clear-selection click.
  The Win32 backend now forwards that non-client press as a client `MouseDown` and still lets
  `DefWindowProc` perform the native drag. Verified with a real window capture: selecting a row
  then clicking the strip clears both highlight and menu.

## 2026-12-08 — scroll fixes

- Wheel glides never repainted: `ScrollState::step` moved the offset on the heartbeat but the
  tick did not request a redraw, so the list appeared frozen until an unrelated repaint. The
  scroll step now marks the frame dirty.
- Dragging the scrollbar thumb returned from `on_event` before the redraw request, so thumb
  drags did not repaint either. The drag path is now an `if/else` branch that still reaches the
  redraw.
- Verified with a real synthetic wheel event against the window (`before/after` captures show
  the row offset advancing) and a unit test that a wheel on the 5,000-process fake source
  moves `ScrollState::target` and then `offset`.

## 2026-12-08 — popup controls and filter feedback

- **Filter box:** clicks and typing work (verified with real Win32 events); it now shows a caret
  and an accent underline when focused even while empty, so the focus state is visible.
- **Popups:** every overlay (action menu, settings, goto, palette, about, help, why, slow,
  detail and the kill confirmation) has a themed `×` close button, with hover feedback.
- **Kill confirmation:** real `Confirm` / `Cancel` buttons in addition to Enter/N/Esc, with
  hover states.
- **Footer buttons:** active state uses the current theme's accent and the theme button shows
  the persisted theme name; hover states are theme-aware.
- **Text overlays:** Help, Why-is-it-slow, Why-is-this-running and Details were loose text drawn
  over the table, which made Help look like the button did nothing. They are now titled centered
  panels with a shared geometry used by both the painter and the close-button hit region.
- **Modal clicks:** a content click outside an open popup dismisses it; a click on a popup body is
  absorbed so it can no longer open a process menu behind the panel; title bar and footer stay
  clickable while a popup is open. Escape now clears About and Settings as well as the four text
  panels.
- **Close glyph:** the font's `×` is thin and off-centre, so popup close buttons draw the same
  two-bar × as the window chrome (see `docs/EDITOR_FINDINGS.md`).
- **Verification:** reproduced with real Win32 clicks/keys against the window — Help opens and its
  × closes it, Settings opens and its × closes it, the filter shows a caret and typed text, the
  kill modal shows Confirm/Cancel, and the process context menu shows its ×. Regression tests
  cover menu close, Escape, outside-click dismissal, body-click absorption and panel geometry.

## 2026-12-08 — dashboard, shared widgets and elevation

- **Shared widgets (`src/ui/panel.rs`):** one `Painter` wraps `Canvas`/`FontSystem`/`Theme`/
  `scale` and draws panel headers, section captions, key badges, toggle switches, status
  pills, metric cards, time-series graphs and per-core bars. Keeping it in `ui/` stops
  `app/mod.rs` from growing and makes every surface look like one app. Every primitive is
  rects/segments/text — no new dependencies, no per-frame allocation beyond the small
  history vectors (max 240 points per series).
- **Popups:** Settings gained a header, three section captions and on/off switches; Help is a
  two-column shortcut reference with right-aligned key badges; About, goto, palette, kill
  confirmation and the context menu now use the same header strip. The context menu header
  shows the process name and puts the `1`–`6` shortcut badges at the right of each row, so
  the close button no longer overlaps an action.
- **Popups are modal:** a content click outside dismisses; a click on a panel body is
  absorbed; title bar and footer stay live (verified with real Win32 clicks). `run_footer_action`
  clears other popups so clicking About while Help is open actually shows About.
- **Connections tab:** summary pills (total / TCP / UDP / established / listening), a column
  header with a rule, alternating rows and state pills. Rows are clipped to the viewport with
  an honest "showing N of M" line rather than overflowing.
- **Performance tab:** four headline cards, two gridded/area-filled graphs (CPU 0–100%,
  memory 0–total), per-core usage bars and a compact info/ledger line. `HistoryPoint` only
  carries CPU, memory, disk-read and net-rx, so disk/network cards show `no data` and core
  bars show an empty track when the OS reports no rates — the display does not invent values.
  No model or sampler change was needed; the golden render still has exactly two history
  points and remains deterministic.
- **Elevation shield (user-requested scope change):** AGENTS.md recorded privileges/elevation
  as "out of scope for now"; the user explicitly asked for a shield button, so this is a
  deliberate amendment, not a guess. A Windows process **cannot** be elevated in place, so
  `WinHost::elevate` calls `ShellExecuteW` with the `runas` verb on `current_exe()`; only a
  return above 32 (success) makes the app quit. A declined UAC prompt or another failure
  leaves the instance running and shows a toast. `WinHost::is_elevated` reads the real
  `TokenElevation` from the process token (`OpenProcessToken`/`GetTokenInformation`); an
  already-elevated instance reports that instead of spawning a duplicate.
  - macOS and Linux return an explicit `Err`; we do not silently spawn `pkexec`/`sudo`/
    `osascript`, ship a setuid helper, or run an always-elevated service. ROADMAP §5.7.2's
    `pkexec`/macOS-admin-prompt ideas remain open questions (display-environment caveats on
    Wayland, no polkit agent, no tty). Honest limitation: those two OSes cannot use the
    shield to become admin; start `manager` elevated manually.
  - The relaunch does not forward the original argv (a GUI launch has none in practice) and
    does not persist an "elevated" flag; elevation lasts exactly until that new process
    exits. This is unverified on macOS/Linux and documented rather than claimed working.
  - The Windows UAC path was verified by unit tests on `NullHost` (success, declined prompt,
    already elevated) and by reading the hand-bound FFI, but was **not** exercised by clicking
    the shield in a live GUI run — doing so raises a real UAC dialog and would close the test
    instance. Treat the interactive UAC prompt as unverified on this machine.
- **Test hermeticity:** `io::config_dir` now redirects to a private per-process temp dir under
  `cfg(test)`, so unit tests can no longer read or write the user's real `manager.cfg`,
  `session.txt` or `audit.log`. The theme cycle test starts from an explicit dark theme rather
  than the ambient OS preference.

## 2026-12-08 — scroll correctness, real icons and system data

- **Scroll root cause:** `paint_rows` positioned rows at `ROW_Y + (first + i) * ROW_H` (absolute
  document Y) with no canvas translation, so as `first` grew the rows were pushed below the
  footer and the list went blank after ~3 wheel notches. Fixed to
  `top + (first + i) * row_h - scroll.offset`, with the row loop clipped to the list area.
  `ScrollState::reconcile()` re-clamps `offset`/`target` whenever `content_height` shrinks
  (filter, group collapse, exited process), which was the other half of the "odd" behaviour.
- **One scroll state per tab:** `list_geometry()` returns `(first-row y, row height, row count)`
  for the active tab. `set_tab` resets the offset; `on_tick`/`Event::Scroll`/pan/thumb drag all
  call `sync_scroll_metrics()`. Connections, Users, Startup and Services now draw a scrollbar and
  paint rows in viewport space, so all entries are reachable. The extra `dy * 3` wheel multiplier
  was removed — one notch is already three lines from the platform.
- **Real program icons (Windows):** `platform::process_icon` uses `ExtractIconExW` (small icon),
  `GetIconInfo`, `GetObjectW` and `GetDIBits` into a bounded 64x64 RGBA buffer, then
  `Canvas::blit_rgba` scales it into the NAME column. Cached by image path in an `App` `RefCell`
  (only visible rows are resolved). Icons without an alpha channel, protected processes whose
  path is unavailable, and non-Windows builds fall back to a rounded badge with a category
  colour emoji (or a letter initial).
- **Emoji determinism:** the bundled Liberation fonts contain no emoji; colour emoji arrive only
  through the editor's OS fallback chain (`seguiemj.ttf` COLR v1 on Windows, monochrome or
  missing elsewhere). `--render` sets `app.headless = true`, which forces letter badges and the
  bar-drawn title-bar shield, so golden renders never consult OS fonts. This is why the GUI can
  use 🛡️/🌐/📦 while CI goldens stay byte-identical on all three OSes.
- **Ownership/elevation:** `WindowsSource` now resolves the token user via
  `GetTokenInformation(TokenUser)` + `LookupAccountSidW` and the elevation flag via
  `TokenElevation`, cached in `CachedDetails` like path/cmdline. `Capability::Owner` is no longer
  advertised-but-empty. "Only my processes" compares against **our own process's account** in
  the snapshot rather than `%USERNAME%`, which need not match the resolved SID name.
- **Hide system:** new `query::is_system_process` classifies by owner (SYSTEM / LOCAL SERVICE /
  NETWORK SERVICE), `%SystemRoot%` paths, OS critical/protected flags and a list of known
  background hosts. `act::is_protected` remains a separate kill-safety denylist — it was never a
  classifier. Group members are also re-filtered in Apps mode so excluded processes cannot
  reappear inside an expanded group.
- **Settings persistence:** `persist_settings()` mirrors `only_my_processes`, `hide_system` and
  `sort_mode` into `self.settings` before saving (the GUI only toggled the direct fields), and
  the palette toggles now persist. `App::new` uses a default session under `cfg(test)` so a
  saved session from another test cannot change the starting tab.
- **Services/Startup:** the sampler now keeps `lists` on the struct and attaches them to **every**
  snapshot (previously only tick 0 and every 20th, with `previous.lists` never carried forward).
  `system_lists` reads HKCU/HKLM `Run` keys via `reg query` in addition to both Startup folders.
  Both tabs are scrollable tables rather than unbounded text dumps that painted over the footer.
- **Verification notes (new feedback):** no footer-button tooltips (labels already say what they
  do); tooltips use a thin theme border instead of an accent top strip; the whole column-header
  band uses a hand cursor; exited ghost rows are hidden while a filter is active; the shield emoji
  is the admin button and a corner badge on elevated processes only (the generic "manager"
  category moved to 📊); footer buttons gained themed borders and the status line lost "F1 help".
- **Unverified:** the UAC relaunch path is still unit-tested only (not clicked in a live GUI run),
  and colour emoji are Windows-only — macOS/Linux keep the deterministic badge. Windows icon
  extraction was verified visually on this machine; CBDT/COLR-v0 icon fonts and macOS/Linux
  per-process icons remain out of scope.

## 2026-12-08 — layout polish and clean GUI verification

- **Confirm dialog:** the warning pill and the 18 px pid line were only 30 px apart, so the
  pid glyphs overlapped the badge. Replaced the incremental `y += ...` chain with explicit
  offsets from a single `y0` (pill 0, pid 42, affects 66, diagnosis 86/102, buttons at the
  panel bottom). Also fixed `affects 1 processes` → `process`/`processes`.
- **Header rhythm:** `ROW_Y` was `HEADER_Y + 26` (73), leaving a whole empty line between the
  column header and the first process row. Now `HEADER_Y + 10` (57): the header text baseline
  is 47 and the first row's baseline `ROW_Y + 19 = 76`, i.e. 29 px — the same 28 px rhythm as
  between process rows. `ROW_Y` is shared by hit-testing, cursor band, scroll geometry and
  keyboard scrolling, so all of them stay in sync.
- **Tree indentation:** `RowView` carries an unscaled `indent` (20 px for expanded app groups,
  `depth * 16` for tree nodes). `paint_rows` shifts the icon and NAME text by it and draws a
  quiet vertical spine + elbow in `theme.rule`. Leading spaces were removed from labels and
  the name truncation now subtracts the indent so long names cannot spill into the next column.
  Other columns stay aligned, as in Windows Task Manager.
- **Small polish while auditing:** an explicit "No processes match this filter." empty state;
  the alert line now sits on an opaque pill so it cannot overlap the last row; `sc query`
  states are normalised from `4 RUNNING` to `Running`.
- **Verification harness:** the PowerShell scripts used to launch the app spawned visible
  consoles that overlapped the window and stole clicks, which made captures and click tests
  flaky. They now call `ShowWindow(GetConsoleWindow(), SW_HIDE)`, avoid nested `powershell
  -File` calls (capture is inlined), and pin the app `HWND_TOPMOST` for the duration of the
  run. This is a tooling-only change; no product code was altered for it.
- **Unverified:** the confirm dialog was verified visually in both dark and light themes; the
  admin/elevation UAC path remains unit-tested only.

## 2026-12-08 — performance / code-quality pass

A read-only audit of the whole tree found the following; these are the fixes made and the
items deliberately deferred.

**Fixed**
- **Row model rebuilds.** `rows()` allocates a `String` per row (`display_name`, group labels),
  a `HashSet` and a `BTreeMap`. It was being called 2–6x per frame: `on_tick` →
  `sync_scroll_metrics` → `list_geometry` → `rows().len()`, `update_leader` → `rows().first()`,
  `paint_rows` → `rows()` *and* `list_geometry()` again, plus MouseMove/MouseDown/Scroll.
  Added `row_count: Cell<usize>` published by `rows()`; `list_geometry()` now reads the cache,
  `paint_rows` uses constants + `rows.len()`, and `paint_connections` / `paint_list_table` no
  longer call `list_geometry()` at all. `sync_scroll_metrics()` no longer rebuilds rows 25x/sec.
- **Connections counts** were four separate full scans of the connection list per frame; now one
  pass. Users no longer groups the snapshot three times per frame.
- **Smoothing cadence.** `update_smoothing()` ran every 40 ms heartbeat, so the "65% old / 35%
  new" EMA was applied ~12x per 500 ms sample and converged far too fast; it also rebuilt a
  `Vec` and `HashSet` of N each time. It (and `update_leader()`, which rebuilds rows) now run
  only when a new snapshot is actually adopted.
- **Auto-theme polling.** `on_tick` called `platform::system_prefers_dark()` twice per 40 ms
  (a registry read + two wide-string allocations). Now checked at most once per wall-clock
  second, once per check; `Event::ThemeChanged` still drives immediate changes on Windows.
- **F5 race.** Both the UI thread and the sampler worker did `refresh.swap(false)`, so the UI
  usually cleared the flag before the worker woke. Removed the UI-side drain; the worker now
  emits exactly one sample per wake-up (the old code ticked twice on a refresh).
- **Icon cache.** `paint_rows` cloned the whole `(w, h, Vec<u32>)` bitmap for every visible row
  every frame (up to 16 KB each) and the cache was unbounded. Now the entry is borrowed from a
  single `Ref`, and the cache clears at 256 entries. Verified with a 5,000-process release
  frame-time test: ~3.8 ms → ~2.7 ms per frame (60 fps budget is 16.7 ms).
- **Win32 correctness.** `process_icon` leaked `ICONINFO.hbmMask` when `hbmColor` was null
  (mask-only icons); all exits now share one cleanup path and `GetDC` is null-checked. Added
  `const` layout asserts for `BITMAP`/`BITMAPINFOHEADER`/`BITMAPINFO`/`ICONINFO` on 64-bit.
  `owner_and_elevation` now reads `TOKEN_USER` through a typed `#[repr(C)]` struct (instead of
  `buffer[0] as usize`, which assumed little-endian 64-bit) and validates `returned` length.
- **Robustness / determinism.** `cli::parse_args` returned `unreachable!()` on an unhandled
  future option — now an `Err`. Command lines/paths drawn in `paint_rows` pass through
  `model::sanitize`. `ScrollState::reduce_motion` is wired to the platform preference. Footer
  labels are ASCII-only, removing the last OS-font dependency from golden renders. A
  `render_headless` call now sizes scroll metrics so its scrollbar is correct.
- **Scrollbar** is omitted entirely when the list fits instead of drawing a full-height dead thumb.

**Tests added:** release 5,000-process frame-time test in `tests/performance.rs` (ignored by
default like the existing soak), plus unit tests for the refresh flag, row-count cache,
smoothing cadence, ASCII footer labels, expanded-group indentation and tooltip/cursor behaviour.

**Deferred / honest limitations** (recorded rather than claimed fixed):
- `rows()` still builds the full row model once per paint; a full state-keyed `RefCell` cache
  with off-screen-only label formatting would be the next step for 2,000+ process 60 fps.
- `FontSystem::trim()` clears the whole glyph cache (rasterization cliff) and drops the OS
  fallback chain, whose mapped font handles are leaked/re-mapped on the next miss. This is
  copied editor code; fixing it means adding LRU eviction and a properly owned mapping, plus a
  headless `no_system_fonts` mode. Current goldens are deterministic because all drawn glyphs
  are now bundled/ASCII and headless renders suppress emoji/icons.
- `process_icon` still does synchronous `ExtractIconExW` on the UI thread for the first paint of
  a new path; a bounded LRU on a worker thread would remove that I/O from paint.
- CI cross-target checks use `cargo check`, not `cargo clippy`; AGENTS.md asks for clippy too.
  Locally we run cross-target clippy (x86_64 linux/macOS) plus aarch64 `cargo check`.
- Synchronous config/session writes still happen on the UI thread (small, infrequent).
- ROADMAP §3 budgets (cold start, own CPU < 1%, idle RAM, 1-hour soak) still have no automated
  CI measurement; the new frame-time test is the first step.
- macOS/Linux `cfg` branches that are gated on `test` are type-checked by cross-target clippy
  but not exercised by unit tests.

## 2026-12-08 — standardised dark themes and text contrast

Research: GitHub Primer / Dark Dimmed palettes (primer.style, `projekt0n/github-theme-contrib`,
`helix-editor/helix` `github_dark_dimmed.toml`, `pygments-styles.org`), WCAG 2.1 AA (4.5:1 body
text, 3:1 large text) and the dark-mode legibility guidance on halation (light text bleeding
into dark backgrounds, especially with astigmatism — NN/g, Icons8, Patrick Bushe 2024).

**Diagnosis of the "blurry" medium text**
- Body text was `#E2E8F0` on `#2A3038` = **12.19:1**. Research recommends softening light text
  on dark surfaces rather than maximising contrast: very bright text halates and looks fuzzy.
- Secondary ("muted") text was `#A0AAB8`; on the translucent selection blend it fell to
  **3.44:1**, below WCAG AA — selected rows genuinely lost legibility.
- Medium's accent/error on raised surfaces were 4.49 / 4.27:1, marginally failing AA.

**New palettes**
- **Medium** = GitHub Dark Dimmed surfaces (`#22272E` canvas, `#2D333B` raised, `#444C56` rule),
  GitHub blue `#6CB6FF`, softened `#CDD9E5` body (10.48:1) and `#A9B5C1` muted (7.20:1 on
  canvas, 4.65:1 on selection). Syntax hues follow the GitHub Dark Dimmed scale.
- **Dark** = GitHub Primer Dark kept (`#0D1117`/`#161B22`), body softened `#C9D1D9` (12.26:1),
  muted lifted to `#A0AAB5` (8.03:1 canvas, 5.54:1 selection).
- **Light** = GitHub muted `#57606A` and a softer selection, so light is consistent with the
  same AA test.
- All three `sel` colours use alpha 56/255 (was 72–80). The highlight remains clearly visible
  while secondary text keeps its contrast.

**Measured after the change** (window / raised / selected, body and muted): every pair ≥ 4.5:1.
A `layout::theme` unit test now asserts this and guards against future regressions, plus a
halation guard keeping dark body text in the 7–13:1 band.

**Trade-off recorded:** medium and dark body text are deliberately *not* the brightest possible
white/grey. That is intentional (halation), not a loss of contrast — both still exceed AA with
headroom, and the accent carries emphasis instead of the text brightness.

## 2026-12-08 — CLI contract for agents

The CLI had safe encoders and a deterministic fake source, but its contract was inconsistent:
global flags were silently ignored after the subcommand, every error was plain text with exit
code 1, only `list`/`info`/`stats` had JSON, and `--dry-run` was only honoured by `kill`.
This mattered because agents are a first-class consumer (AGENTS.md §1).

**Decisions**
- **Flags are position-independent.** Recognised global flags are parsed anywhere, `--flag=value`
  is accepted (agents build argv programmatically), and `--` ends option parsing. Unknown flags
  and missing values are usage errors rather than being appended as command arguments.
- **Typed errors with stable exit codes.** `0` ok, `1` internal, `2` usage, `3` not found,
  `4` unsupported/denied, `5` refused, `6` config/audit I/O. With `--json`, errors are JSON
  objects on stderr with `code`, `kind` and `message`; stdout stays empty on failure.
- **JSON everywhere.** Every read command has a documented JSON shape; `manager schema` emits the
  contract so agents need not scrape `--help`. Unavailable values are always `{"u":"Reason"}`
  in JSON (CSV uses `unavailable`).
- **Actions are safe by default.** All control actions accept `--dry-run`, which logs
  `*:dry-run` and never calls the OS. `--json` results include a stable FNV-1a `audit_id`
  derived from `(t, action, pid, start)`, matching a new `id` field in the audit log. An empty
  name target is rejected, closing a mass-kill path through `--all`/`--tree`.
- **Redaction is the default for `info`.** Paths and command lines require explicit
  `--no-redact` (with a warning), matching snapshot/export behaviour. All process strings are
  sanitized and bounded; snapshot inputs are capped at 16 MiB and JSON nesting at 64 levels.
- **`--config-dir` is hermetic.** `settings` and `tame`'s delayed restore now honour it, so an
  agent script cannot accidentally write the user's real config.
- **Unsupported sources fail loudly.** On macOS (no live sampler yet) commands return exit 4
  with an actionable message instead of an empty successful list. Live tests skip their
  assertions there rather than failing by construction.

**Trade-off:** `export json` emits the same reduced row shape as the text exports and honours
`--top`/`--sort`/`--filter`, rather than a full snapshot; `snapshot save` remains the full-fidelity
machine state. The earlier plan to make `export json` ignore those flags was never implemented, so
`docs/FORMAT.md` now states the shape the CLI actually emits.

## 2026-12-09 — tray and threshold notifications

The roadmap puts the tray widget in "future ideas" (§8 item 5) and alerts in v1 (§6). The user
asked to start both now, so the tray is being built earlier than the roadmap sequence; this is
a deliberate deviation, not a guessed phase. Windows first; macOS menu-bar and Linux X11 tray
icons remain unimplemented and are documented as such.

**Alert grammar decisions**
- `name: subject > value [for 30s] [every 2m]`. `for` is sustain, `every` is cooldown
  (default 60 s). Durations accept `s`, `m`, `h`; sizes accept `k`, `m`, `g`.
- A process rule targets `pid:N@start` (preferred — survives PID reuse), `pid:N` (any start)
  or `proc:name` (exact, extension-insensitive, then lowest-PID substring). State is keyed by
  rule name + subject so two rules with the same name do not collide.
- Subjects that the samplers cannot produce today (`gpu`, `net.rx`/`net.tx` per process,
  `mem.virtual` system, etc.) are **rejected at parse time** with a line-numbered error. A
  rule that can never fire is worse than no rule; `manager alerts explain <subject>` lets an
  agent test support before writing one.
- `Fired` carries the observed value, operator, threshold, PID and start. The CLI JSON check
  exposes all of them; the in-app card is clickable and selects by PID + start.

**Editor decisions**
- The first editor was a raw `alerts.cfg` line. Agents were comfortable with it but it was not
  a good GUI: users had to know the grammar, and CPU was the only obvious metric. Replaced it
  with a structured form: rule name, target scope, a grid of all sampled process metrics
  (plus system equivalents), operator, threshold with unit hint, and hold/repeat presets.
  A live preview shows the exact config line and validation errors are inline.
- Keyboard-first as everywhere else: `Tab` cycles fields, arrows change the focused choice,
  digits 1–9 pick a metric, typing edits name/threshold, `Enter` saves, `Esc` cancels. The
  command palette gained "alert on selected process". Every field is also clickable.
- The form only offers metrics the samplers actually produce, so it cannot create a rule that
  silently never fires. `manager alerts explain` covers the CLI side of the same promise.

**Delivery decisions**
- In-app lower-right cards are the default (`notifications = true`, ~7 s, max 4, click to
  dismiss/select). Native toasts are opt-in (`native_notifications = false`) because
  unpackaged toast delivery is platform-dependent and the macOS/Linux shims cannot report
  actual delivery (`notify-send` spawn success is not a delivered notification).
- Windows toast: a constant PowerShell script reads the message from stdin; the toast text is
  inserted as an XML **text node**, never spliced into a script string. Verified on this
  machine with `manager notify "..."`. Clickable toast actions ("end this process") still
  need a native API and are deferred — the click path is in-app for now.
- Native notification calls spawn a thread so a PowerShell process never blocks paint.

**Tray decisions**
- `Handler::start_hidden()` lets the backend create the window hidden; Windows dispatches
  `Event::TrayAction` for left-click, double-click and menu commands. `WinHost::minimize`
  no-ops on a hidden window — otherwise the first heartbeat's `start_minimized` minimise made
  it visible again.
- Verified live on Windows: hidden start (no visible window), tray left-click restores the
  window, tray Quit exits the process. Tray icon appearance in the notification area and
  macOS/Linux behaviour remain unverified.

## 2026-12-09 — audit-driven hardening

Two read-only audits (CLI + alert/notification) found several correctness and safety gaps. The
fixes below are deliberate deviations from the first implementation.

**Notification UI.** The PowerShell/WinRT shim is gone. On Windows `platform::notify` spawns a
short-lived helper of the same binary with `CREATE_NO_WINDOW`; that helper creates a topmost,
non-activating tool window, draws a lower-right card with `Canvas` + the bundled fonts, and
auto-closes after six seconds. This keeps the "everything drawn by our renderer" ethos, removes
the console flash, avoids OEM/UTF-8 mojibake and makes delivery verifiable. macOS/Linux still use
`osascript`/`notify-send` but now wait for the child (no zombies) and report failure honestly.
In-app cards remain the primary surface; a hidden/tray-only window triggers one custom popup per
burst so alerts are never invisible.

**Cancellation.** A rule never used to be cancelled: pinned rules lingered forever, unpinned rules
could fire on a recycled PID. Now `AlertState` records observed identities; `expire()` retires a
pinned rule when its `(pid,start)` disappears and cancels an unpinned rule when the same PID
reappears with a different start. Retired rules are removed from `alerts.cfg` and announced with
a toast. Never-seen rules stay dormant (the process may not have started yet). `start=0` (OS could
not report a start time) is rejected as an unreliable pin. Name rules are explicitly dormant and
re-arm on a match — documented, not silent.

**Rule validity.** Names must be unique and cannot contain `:`/`|`; negative thresholds, zero or
>24h cooldowns and unsupported subjects are rejected at load time with line numbers. `format_rule`
no longer emits an unparseable `/s` suffix for Rate metrics. `upsert_in`/`remove_in` edit raw
lines so comments and hand-written formatting survive. State is keyed by name, pruned on reload,
and a backwards wall-clock step resets timers instead of freezing alerts.

**CLI accuracy.** `audit` and unknown commands return before sampling (no 300 ms delay, no
spurious "unsupported OS"). `audit` exposes `audit.1.log`, `--tail=N` in text and JSON, and an
`invalid_lines` count. `export` applies filters/limits and `snapshot show/open` resolve names
against `--config-dir`. `settings` is hermetic for autostart, validates keys, preserves comments
and round-trips lowercase JSON values. `tame` uses a detached restore helper and the correct
`tame:start` audit id; `--tree` respects the multiple-root kill guard.

**Honest gaps remaining:** macOS/Linux still have no custom notification window or tray icon;
native `notify-send`/`osascript` delivery remains unverified; the custom popup has no "open this
process" action yet. These are documented, not claimed as working.

## 2026-12-09 — session geometry version

A saved 1280×720 rect silently overrode the new screen-derived default on upgrade. `session.txt`
now writes `geometry_version=3`; older geometry is dropped while tab/sort survive. This keeps
user resizes within a version but lets the default change roll out cleanly.

## 2026-12-09 — Alerts tab, tray lifecycle, layout density

**Alerts tab.** A 7th tab shows every rule with pause/delete. Rather than a second sidecar file,
the paused flag lives in the rule grammar itself as a trailing ` paused` token, so
`parse`/`format_rule`/`upsert_in` round-trip it and both GUI and CLI see one source of truth.
Paused rules are skipped by `evaluate` and never retired by `expire`; unpausing restarts their
sustain timer. `Rule` stays a plain struct; no dependencies.

**Close-to-tray.** The user asked that closing the window leave it in the tray until "Quit
Manager" is chosen. `Host::hide/show` were added; Windows implements them, and `WM_CLOSE` /
the title-bar X hide while `WM_QUERYENDSESSION` (shutdown) and the tray Quit command still exit.
macOS/Linux quit on close because they have no tray backend — documented, not faked.
`handoff_to_running` now also reveals a hidden window on a second launch.

**Dynamic default size.** The earlier fixed 800×900 request is now derived from the screen at
launch: height capped at 800 and by the screen minus a 40 px margin, width capped at 800 and
kept below the height so the window is always taller than wide. Centering stays in the backends.
This avoids an off-screen window on 768-high displays.

**Column density.** The Processes table now uses adaptive narrower widths, a greyscale state
glyph (filled/ring/cross discs) and single-unit durations. State words were the widest column;
the glyph frees ~70 px for the command line. Tab labels are abbreviated so all seven fit on a
tall narrow window; tooltips still show full names.

**Modality.** Every open overlay — not just the context menu — is now modal for hover, clicks,
wheel and pan. Painting also suppresses row highlights while an overlay is open, so the model
(view state) is authoritative rather than relying on an event having fired.

**Honest gaps:** macOS/Linux have no tray, no custom notification window and no per-OS status
icon; the ~40 ms heartbeat and sampler cadence are not yet reduced while tray-hidden (a future
performance item).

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
