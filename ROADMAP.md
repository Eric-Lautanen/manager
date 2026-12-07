# Roadmap: a std-only system task manager (working title: `taskr`)

> **Status:** suggestive draft v0.5. v0.4 rewrote the original task-list draft into a *process and system-resource manager* in the spirit of Windows Task Manager / Process Explorer, `htop` and macOS Activity Monitor. **v0.5 adds a fresh web research pass (December 2026) on what people dislike about current tools, turns it into a short list of signature features, and fixes the inaccuracies and gaps found in a self-audit** (see "Revision notes" below). It has not yet had an independent review. Nothing here is set in stone. It is guidance for whoever (human or model) builds this. Where two ideas conflict, prefer the one that keeps the project **small, fast, dependency-free and boring to maintain**. Sections marked 💭 are "what if" ideas, not commitments.
>
> **For the implementing agent:** work phase by phase (section 7) and keep each step small and testable. Treat anything labelled "suggested" as a default you may change, but record the change and the reason in `docs/DECISIONS.md`. Where this document says something was not verified (the editor's source, minimum Rust version, undocumented OS structures, API behaviour per OS version), verify it before building on it. Never add a dependency. If a requirement is ambiguous or two sections disagree, ask the user instead of guessing. Section 10 lists the open questions that need the user's input first. You may shallow-clone the editor repo into a temporary folder to read and copy from it (see Phase 0), and you should delete the clone once the code is copied.
>
> **What carried over from v0.3 and what did not:** the editor-sibling vision, reuse of the editor's platform layer / custom title bar / canvas / auto-updater / packaging, the "build on Windows, verify the rest in CI" strategy, and the std-only gotchas about windowing, keyboard, IME, accessibility and notifications are kept (adapted). Everything about task lists, todo.txt, recurrence, reminders, NLP, sync/merge and the task data format is **removed**. Sections 2, 5, 6, 7, 8 and 9 are new content.
>
> **Research status:** section 2 now rests on a December 2026 web pass (sources tagged `[S#]`, listed in section 11). The sources are mostly press, roundups, forum threads and issue trackers, so read the themes as directional, not statistical. Statements about OS APIs elsewhere in this document are still largely from general knowledge unless a `[S#]` tag is attached; keep treating every "verify" as a to-do.
>
> **Revision notes (v0.4 → v0.5)**
> - **Corrected, CPU %** (5.3): Windows 11 Task Manager was changed (2025 updates; sources disagree on the exact KB, so verify) to compute CPU on every tab as process CPU time ÷ (elapsed time × logical CPUs), with the older frequency-scaled "Processor Utility" figure, which can exceed 100%, kept as an optional "CPU Utility" column in the Details tab `[S2][S3]`. v0.4 described only one convention. Both are now specified.
> - **Corrected, "run at higher priority"** (3, 4, 6): a Microsoft engineer's October 2026 explanation is that raising priority does not rescue a UI that must wait on shared resources `[S4][S5]`. v0.4 over-trusted priority. The design is now isolation first, priority as an optional extra.
> - **Corrected, protected processes** (5.7): critical-process detection should use the OS's own "ends the system if terminated" flag where it can be queried, not names alone.
> - **Corrected, graceful end on Windows** (5.4): `WM_CLOSE` only reaches processes with windows; documented what "End task" means for the rest.
> - **Corrected, parent chains** (5.8): a reported parent PID can be a recycled PID; ancestry must be validated by start times.
> - **Corrected, lifecycle visibility** (5.1): sampling cannot see processes that start and exit between ticks; v0.4 implied complete visibility. Added a churn indicator and a CPU ledger remainder line.
> - **Added:** signature features (section 1, 6), explain engine and CPU ledger (5.8, 5.9), kill diagnostics (5.7), recently-exited rows, app rollup, find-by-port, hung-app explainer, memory-health indicator, optional recorder promoted from 💭 to v1 (late), glossary of common process names, new tests (9), revised what-ifs (8) and open questions (10).
> - **Unchanged on purpose:** the hotkey table (new rows are appended and marked ✚), the editor-sibling look and feel, the no-dependency rule, the updater, packaging and CI strategy.

---

## 1. Vision

**A small, native, modern system monitor and process manager. One Rust binary per OS. No frameworks, no runtime, no dependencies, no account, no subscription.**

It should feel like the sibling of [`Eric-Lautanen/editor`](https://github.com/Eric-Lautanen/editor):

- `[dependencies]` in `Cargo.toml` is empty and stays empty.
- Everything is drawn by its own software renderer onto a single window. No web view, no toolkit.
- Hand-bound platform layers (Win32 and NT native APIs, libproc/Mach/sysctl on macOS, `/proc` and `/sys` plus a little libc on Linux) for sampling, and (Win32, AppKit, Xlib) for window, input and clipboard.
- A **hand-drawn custom title bar** (the editor draws its own), so the window looks identical and modern on all three OSes.
- Dark and light themes that follow the OS. Session (window size, tab, sort column, columns, selection) restored on launch.
- A headless `--render` mode so screenshots and tests come from the app itself and cannot drift. Because the data source can be swapped for a scripted fake machine, golden renders are fully deterministic.
- Per-user install, no admin rights needed to run, checksum-verified auto-updates (reuse the editor's updater, section 4), a README that explains itself in one screen.

**One-line pitch:** *Every process, every resource, one calm window, the same on Windows, macOS and Linux. It tells you exactly what each number means, and it is never the thing slowing your machine down.*

### What it shows and does (at a glance)

- **Processes:** flat, tree, or grouped-by-app view. CPU, memory, disk, network, GPU, threads, handles, user, command line, path, start time. Search and filter. End, force-kill, kill tree, suspend/resume, set priority and CPU affinity.
- **Performance:** live graphs and history for CPU (overall and per core), memory, disk, network, and (best-effort) GPU, temperatures, fans and battery.
- **System lists:** startup items, services/daemons, users, network connections, open files/handles. Read-only first, controls later.
- **CLI that shares the same core:** `taskr list`, `taskr kill`, `taskr info`, `taskr snapshot`.
- **Snapshots:** save the whole machine state to a file, open it later or on another machine for diagnosis.

### Signature features (what we add beyond the incumbents)

Chosen from the research in section 2: each answers a recurring complaint, is feasible std-only, and builds on data the sampler already has. Everything else in the app should be table stakes done calmly.

1. **Why is this running?** One key (`w`) on any process or port shows the ancestry chain (validated against start times), the service / systemd unit / launch agent / startup entry that owns it, listening ports, working directory and neutral notes. Offline, cross-platform, built into the GUI (5.8, 6). *Inspired by the single-purpose CLI tool `witr` `[S16]`.*
2. **Numbers that add up.** A CPU ledger shows where every point of the headline figure went (user, kernel, interrupt/DPC, per-process sum, and an explicit "unattributed" remainder); both CPU conventions are available and every column explains itself (5.3, 5.9). *Answers the "45% total, biggest process 3%" complaint `[S7]` and the Task Manager tab-mismatch history `[S1][S2][S3]`.*
3. **Apps, not processes.** Chrome and its thirty helpers become one expandable row with correct memory accounting (6). *`[S9][S10][S14]`*
4. **Black box.** Recently exited processes stay visible with their final stats, a churn indicator accounts for processes too short-lived to sample, and an opt-in rolling recorder with a scrubber answers "what was running at 03:12?" (5.1, 6). *Activity Monitor keeps almost nothing `[S9]`; people build whole tools for this `[S17][S22]`.*
5. **Kill with understanding.** A preview of what ends with the process, "Why can't I kill this?" diagnostics (zombie, uninterruptible I/O wait, protected, critical, needs elevation, respawned by a supervisor), and reversible alternatives such as suspend, lower priority and efficiency mode (5.7). *`[S21][S23]`*
6. **Calm under pressure.** Stays responsive when the machine is not, by isolation rather than by raising priority, and shows its own overhead (4). *`[S4][S5]`*
7. **Hung-app explainer.** What a "not responding" process is waiting on, where the OS can tell us (5.4, 6). *Task Manager has a Windows-only version `[S24]`.*
8. **One-word memory health** backed by the OS-native signal, instead of a misleading "% used" (5.3). *`[S12][S26]`*
9. **Find by port.** `taskr port 5432` and a Connections action: who owns this port, and act on it (6). *`[S16][S21]`*

### Non-goals (to keep scope honest)

- Not a monitoring/observability platform (no agents, fleets, dashboards-as-a-service, Prometheus exporters in the core).
- Not a security product: no antivirus, no malware verdicts, no "this process is suspicious" scoring. It may show facts (path, publisher if cheap to get) and let people draw conclusions.
- Not a debugger or profiler: no stack sampling, no injection, no memory editing.
- **No kernel driver.** Some tools ship one to terminate stubborn or protected processes `[S23]`. We do not: it is a huge security and signing burden and conflicts with "boring to maintain". When a process cannot be ended from user mode, we explain why (5.7) instead of promising a trick.
- **No online reputation or risk scoring.** Some replacements score processes against an online database `[S25]`. Anything that sends data off the machine (for example a "search the web for this process" action) is opt-in, user-initiated, and shows exactly what will be sent.
- **Not a "PC optimizer".** No RAM "boosters", registry cleaners, junk cleaners, or "speed up your PC" buttons. Those are snake oil and a major reason people distrust third-party task managers.
- No cloud service operated by us. No accounts. No telemetry. Ever. (An update check against GitHub releases is not telemetry, but it should be disclosed and trivially disabled; see section 4.)
- No AI features in the core. (The "Why is it slow?" panel in section 6 is deterministic rules, not a model.)
- No plugin runtime or scripting language embedded. Automation is via CLI and plain-text config.

---

## 2. What people complain about → how we answer

**Research pass: December 2026.** Searches covered Windows Task Manager (press, Microsoft Q&A threads, and a Microsoft engineer's October 2026 post on why it lags under load); roundups of Task Manager / Process Explorer replacements (System Informer, Process Lasso and others); macOS Activity Monitor alternatives; `htop` / `btop` issues and a Hacker News thread; GNOME Resources and Mission Center; and newer single-purpose tools (`witr`, `wtf-perf`, Raven, `killall-windows`). **Caveats:** many sources are blog roundups, often written by vendors of competing tools; the rest are individual forum posts and issue threads. This is directional evidence, not a survey. `[S#]` tags refer to section 11.

**What the research says, in six lines**
1. People do not trust the numbers: CPU figures that disagree between tabs and tools, or a high total with no big process to blame.
2. The tool lags or vanishes exactly when it is needed.
3. "Process" is the wrong unit: helper walls for browsers and Electron apps; people want apps.
4. Everything is "now": spikes, short-lived processes and "what ran at 3 a.m." cannot be answered.
5. Tools show *what*, rarely *why*: why is this running, why can't I kill it, why is the machine slow.
6. The deep tools (Process Explorer, System Informer) are powerful but dense and Windows-only; the native ones (Activity Monitor, GNOME System Monitor) are thin.

| # | Complaint | Evidence (summary) | Our answer |
|---|-----------|--------------------|------------|
| 1 | **Rows jump while you aim**; you end the wrong process. | `btop` added process-list pausing and ships a "lazy" sort option next to a "responsive" one `[S15]`; Mission Center added hold-Ctrl-to-pause explicitly "like the Windows Task Manager" `[S18]`. | Stable sort with hysteresis, freeze on hover **and while Ctrl is held** and on an explicit pause, identity by (PID, start time), selectable lazy vs responsive sort (6). |
| 2 | **CPU numbers that disagree** between Task Manager tabs, Task Manager vs Process Explorer, and the total vs the sum of processes. | A long-running Microsoft Q&A thread documents a 400% discrepancy and the frequency-scaled "Processor Utility" cause `[S1]`; a developer write-up shows overall and Details figures differing, with Utility able to exceed 100% `[S3]`; Windows 11 24H2 unified the formula `[S2]`; a third-party tool pitches itself on explaining "45% total, biggest process 3%" `[S7]`; a Windows `top` clone's users compare against Task Manager `[S8]`. | Documented definitions per column (5.3), both CPU conventions available, and a **CPU ledger** whose lines add up, with the remainder shown (5.9). |
| 3 | **Monitor lags or freezes under load**, or is itself heavy. | A Microsoft engineer explains priority boosts do not help once the tool waits on a shared resource `[S4]`; press coverage and forum threads of Task Manager hanging when the CPU is saturated, or leaving stuck instances `[S5]`; a user reports `btop` memory growth `[S13]`. | Responsiveness by isolation (4), hard overhead budgets (3), soak tests for leaks (9), a CLI path that works without the GUI. |
| 4 | **Process lists are walls of helpers.** | Mac roundups lead with "a Mac runs about a thousand processes, an app is rarely one" and the Chrome helper wall `[S9][S10]`; a Windows tool notes an app made of hundreds of small processes never ranks in Task Manager `[S7]`; `btop` users value a collapsed tree as an app summary and ask for collapse-all `[S14]`. | **App rollup** with correct memory accounting, tree with subtree totals, collapse/expand all (6). |
| 5 | **No history; short-lived things invisible.** | Activity Monitor keeps nothing beyond live graphs and a 12-hour energy average `[S9]`; a "PC flight recorder" and a timeline-scrubber monitor exist because of this `[S17][S22]`; a write-up of a spike caused by a process that appears briefly and disappears `[S28]`; polling tools admit short-lived processes fall into an "unexplained" line `[S7]`. | Recently-exited rows, churn indicator, optional recorder with scrubber, ledger remainder (5.1, 5.9, 6). |
| 6 | **Numbers without explanation**; "used memory" misleads. | Press says Windows 11's Task Manager lacks explanation `[S6]`; Mac sources stress memory *pressure* over memory *used* `[S12][S26]`; a Mac monitor's pitch is "explains what its numbers mean" `[S27]`. | Column tooltips, `docs/METRICS.md`, one-word memory health with its source, plain-language "Why is it slow?" (5.3, 6). |
| 7 | **"Why is this running / what is this?"** | A new CLI tool exists solely to trace the causal chain for a process or port `[S16]`; service-host confusion is a staple support question `[S29]`. | **Why is this running?** panel (5.8). |
| 8 | **Can't stop it**: tree survives, process respawns, access denied, stubborn. | Roundups praise a "Terminator" mode for stubborn processes `[S23]`; a kill-by-port/DLL/window/parent tool exists `[S21]`; users report Task Manager failing to kill a whole tree `[S30]`. | Kill preview and "Why can't I kill this?" diagnostics, tree kill, find-by-port, reversible alternatives (5.7). No kernel driver (non-goals). |
| 9 | **Fragmented tooling.** | Windows users juggle Task Manager, Process Explorer, Resource Monitor and others `[S20]`; GNOME's default monitor is called stagnant and is being replaced by Resources `[S19]`; Mac users want a glanceable menu-bar view and sensors `[S11][S12]`. | One tool, same model on three OSes, a compact summary strip and a "mini mode" (6); tray/menu-bar widget stays 💭 (8). |
| 10 | **Gaps and inconsistency in per-process disk / network / GPU**, and build-time or driver-dependent features. | Terminal-tool users ask for network, disk, paging and context-switch history over time `[S13]`; `btop` release notes say prebuilt binaries have no GPU support `[S15]`; an NVIDIA tool documents that Windows per-process VRAM is not reported by the driver `[S31]`. | An honest per-OS capability matrix shown in the app (5.5); GPU as best-effort; never fake a zero. |
| 11 | **Too dense for beginners, too thin for experts.** | A roundup says the broadest free replacement "can overwhelm beginners" `[S32]`. | Progressive disclosure: calm default columns, one key to the detail pane, palette for everything else. |
| 12 | **Replacement tools bundle risk scores, online lookups and upsells.** | One replacement scores processes against an online database `[S25]`; others sell automation tiers `[S20]`. | Offline by default; opt-in, disclosed lookups only; no "optimizer" features (non-goals). |
| 13 | **Missing basics in even the good tools.** | `btop` users ask for per-process CPU time, process age, recent exits and threads as rows `[S14]`. | CPU time and age columns (MVP), recently-exited rows, threads as rows (💭). |
| 14 | **New resource types.** | GNOME's Resources monitors NPU and GPU power; Task Manager-style tools are adding NPU views `[S19]`. | NPU and per-process GPU memory as best-effort panels (6, 8). |

**Take-away for design:** trust and calm. People open a task manager when something is wrong. It must start instantly, stay usable when the system is not, show numbers it can explain and reconcile, say why as well as what, and never make things worse. Competitors that add AI summaries exist `[S7]`; we stay deterministic and local (non-goals).

---

## 3. Guiding principles

1. **Truthful numbers.** Every metric has a documented definition. Unknown is shown as unknown, never as zero. Where OSes differ, say so.
2. **Never be the problem.** Own overhead is measured, shown (About screen) and budgeted. Sampling pauses or slows when the window is hidden or minimised.
3. **Works when the system is sick, by isolation, not by priority.** The UI thread only draws from memory it already owns; every OS query runs on a worker with a deadline; buffers are preallocated; slow or hung per-process queries are skipped and marked unavailable. A priority boost is an optional extra, never the plan (section 4).
4. **Read-only by default, destructive only on purpose.** Observing is safe and unprivileged. Anything that changes the system (kill, suspend, priority, services) is explicit, confirmable and undoable where possible (resume, restore priority).
5. **Instant.** Targets (suggested, tune later): cold start < 150 ms to first paint and the first numbers visible after the first or second sample; 2 000+ processes scroll at 60 fps; own CPU under about 1% at a 1 s refresh on a typical machine; idle RAM in the tens of MB; sampling cost per tick measured in CI.
6. **Keyboard-first, mouse-friendly.**
7. **Calm UI.** Lots of whitespace, one accent colour, quiet heat-shading rather than red alarms. Warnings only when something actually needs attention.
8. **Safe with untrusted text.** Process names, command lines and paths are attacker-controllable data (section 4).
9. **One way to do a thing**, discoverable from a command palette.
10. **Small modules, readable code.** A new contributor (or model) should be able to hold a module in their head. Plain structs and functions over clever abstractions. Isolate all `unsafe` FFI.
11. **Explain, don't just display.** Where the OS gives us the answer to "why" (why running, why slow, why can't it be killed, why is this number different), show it in plain language, label how sure we are, and never present a guess as a fact.

---

## 4. Suggested architecture

Single crate, no workspace needed at first. Suggested layout (rename freely):

```
src/
  main.rs            entry, arg parsing, dispatch GUI vs CLI vs --render
  model/             Snapshot, ProcessId (pid + start time), ProcessRecord, SystemRecord, Metric/Unavailable
  sys/               OS data sources behind one trait: Source { sample() -> Snapshot }
    windows.rs       NtQuerySystemInformation, PDH, iphlpapi, SCM, registry (all FFI isolated here)
    linux.rs         /proc, /sys, libc (kill, sysconf, setpriority, sched_setaffinity)
    macos.rs         libproc, Mach host_*, sysctl, IOKit (framework links, no crates)
    parse/           PURE byte/text parsers (proc stat, SYSTEM_PROCESS_INFORMATION blobs, ...), fully testable anywhere
    fake.rs          scripted deterministic machine for tests and --render
  sampler/           sampler thread, delta/rate math, rings of history, downsampling, suspend/resume handling, lifecycle tracking (exits, churn)
  explain/           PURE functions over Snapshots: ancestry + supervisor lookup, CPU ledger, kill impact + kill diagnosis, memory health, glossary notes
  rec/               optional rolling recorder (file format, rotation, scrubber data source)
  query/             filter language, sort, grouping, tree building
  act/               actions: end, kill, kill tree, suspend, priority, affinity, services; protection rules; undo where possible
  cli/               non-GUI commands (list, info, kill, snapshot, stats, ...)
  io/                snapshot read/write, CSV/JSON/Markdown/text-tree export, redaction
  alert/             threshold rules, cooldowns, notification shims
  time/              boot time, start times, local time display, monotonic/wall-clock sanity checks
  ui/                canvas, fonts, layout, widgets (list, graph, bars), views, theme, keymap, palette
  platform/          win32.rs, appkit.rs, xlib.rs  (window, input, clipboard, notifications, dialogs, cross-thread wake-up)
  update/            auto-updater (lifted from the editor)
tests/               parser fixtures, delta math, tree/query, golden renders, self-observation tests
docs/ packaging/ samples/ tools/    (mirrors the editor repo)
```

> **Reuse note:** if the editor's window/event layer, custom title bar, software canvas and TrueType rasteriser are cleanly separable, consider sharing them (copy, `#[path]` includes, or git subtree) rather than rewriting. That keeps "zero dependencies" literally true while avoiding duplicated platform FFI. This is the single biggest effort saver in the whole project. Pick one mechanism and one source of truth up front so the two repos do not end up with diverging copies of the platform layer. If you copy code, record the editor's upstream commit hash in each copied file's header comment so fixes can be ported in both directions. (The editor's Markdown renderer is probably not needed here beyond help/About text.)

### Core design decisions (suggested)

**Sampler on its own thread, UI on another.** The sampler produces immutable `Snapshot`s with deltas already computed and sends them to the UI over `std::sync::mpsc`. The sampler must wake the UI loop through a per-OS cross-thread wake mechanism in `platform/` (for example `PostMessage` on Windows, an `XSendEvent`/pipe wake on X11, posting an event to the main run loop on macOS), since `std` has no event-loop integration. The UI never calls into the OS for process data on its own thread.

**Source trait and fake source.** All OS access sits behind one trait. The UI, query, tree, alerts and CLI all work on `Snapshot`s. A scripted `fake` source makes every test and golden render deterministic and lets the whole app be developed and exercised on Windows with no OS-specific knowledge.

**Pure parsers.** Every parser (a `/proc/<pid>/stat` line, a captured `SYSTEM_PROCESS_INFORMATION` byte buffer, a `/proc/meminfo` file) is a pure function over bytes or text, separate from the code that reads it from the OS. Fixtures captured on each OS replay on every dev machine and in CI.

**Responsive by isolation, not by priority.** A Microsoft engineer explained in October 2026 why even Task Manager lags on a starved machine: a higher priority only helps until the thread needs something shared (a lock, a file, a call into the UI system) that a slow or starved owner holds, and the UI system is shared with every other application `[S4][S5]`. So: (1) the UI thread draws only from memory it already owns, with no file, registry, WMI/COM, shell or network-path call on it, ever; (2) all OS queries live on sampler or worker threads with deadlines; (3) frame buffers, history rings and string arenas are preallocated at startup so low-memory machines do not stall us on allocation; (4) per-frame work stays tiny (damage rects, no layout for off-screen rows); (5) first paint comes from the previous session's cached layout before the first sample arrives; (6) an optional higher-priority or QoS setting exists and is tested, but nothing depends on it. Foreground focus already earns preferential scheduling on Windows `[S4]`. The CLI (`taskr kill <pid>` from a terminal or SSH session) needs no UI at all and is the fallback. Honest limit: if the OS itself is wedged, no user-mode tool is immune; say so in the README and point to the OS secure-attention screen (`Ctrl+Alt+Del` on Windows).

**Separate model from view state.** The UI renders from `(Snapshot + History, ViewState, Theme)`; `--render` can draw any state headlessly for golden tests.

**Immediate-mode or retained UI?** Either works. An immediate-mode style (rebuild the frame from state each event, damage-rect redraw) is the simplest to reason about and matches a software renderer well. Graphs and the process list should redraw only damaged regions.

**Bounded memory by construction.** History uses fixed-size ring buffers (per core, per disk, per adapter, plus coarser downsampled rings). Per-process history exists only for the selected or pinned processes. A monitor that leaks is embarrassing; section 9 has a soak test.

### Reuse the editor's built-in auto-updater

The editor already ships a working, std-only update system, and this project should take it as-is rather than designing a new one. From the editor's README (I could not review its source, so confirm the details there):

- Checks GitHub Releases **at most twice a day**, only while the app is running, silently.
- **Asks before downloading**; nothing is fetched until the user says yes.
- Downloads are **verified against the release's `SHA256SUMS`** (using the repo's own SHA-256 implementation) before any installer runs; a truncated or tampered download is refused.
- User controls: an in-app checkbox (About screen) to turn the automatic check off, `--update` to update now, `--no-update` to skip for one launch, `--version`.
- A newer install **replaces the older one in place**, so file associations keep working.
- Release plumbing already exists: GitHub Actions workflow, MSI + portable zip (Windows), tarball + `install.sh` (Linux), zip with `.app` (macOS), `SHA256SUMS`.

Suggested plan:

1. Extract the updater (and SHA-256, installer launch, release-asset naming) into a module that takes repo name and asset patterns as parameters. Share it between both projects by copy or `#[path]` include.
2. Wire it up as soon as the first alpha release exists (end of Phase 1) so dogfooders update themselves.
3. Keep the invariants: never auto-install without consent, never touch user data during an update, a failed update leaves the old version working.
4. Decide the default: the editor checks by default with an opt-out. A privacy-first monitor may prefer to ask once on first run (the request reveals IP address and app version to GitHub). Disclose it in the README either way.
5. **Check how the editor does HTTPS.** `std` has no TLS, so it must use OS tooling or platform APIs; reuse that exact mechanism instead of inventing another.
6. The macOS bundle in the editor is unsigned (right-click Open on first launch). Expect the same unless you later sign and notarise.

### Building on Windows, verifying macOS and Linux without the machines

Development happens on a Windows box; CI provides the other two platforms. The strategy: shrink the OS-specific surface, test everything else locally on Windows, and let CI be the second pair of eyes for the rest. A system monitor has a bigger OS-specific surface than most apps (the whole `sys/` layer), so lean hard on pure parsers, fixtures and the fake source.

1. **Keep the OS surface thin and isolated.** `sys/<os>.rs` only reads raw data and calls the OS; everything that interprets it lives in `sys/parse/` and the sampler. Model, delta math, query, tree, layout, alerts and drawing are OS-independent and fully testable headlessly on Windows.
2. **Type-check other targets locally.** `rustup target add x86_64-unknown-linux-gnu aarch64-apple-darwin`, then `cargo check --target <triple>` (and clippy). With no C dependencies, `check` normally needs no linker or SDK, and it catches most `cfg` and hand-bound FFI signature mistakes before you push. Confirm this works with the editor's FFI style, including macOS framework `#[link]` attributes.
3. **Run the Linux build locally via WSL2/WSLg** on Windows 11. Caveat: WSL's `/proc` and `/sys` are a virtualised view (fewer sensors, odd CPU frequency, possibly missing PSI), so real Linux behaviour can differ. Good enough for parser and sampler development; CI covers the rest.
4. **CI matrix:** Windows, macOS and Ubuntu runners running fmt, clippy, tests, release build, the self-tests below, and artifact upload. For macOS, build `aarch64-apple-darwin` and `x86_64-apple-darwin` and combine them with `lipo` into one universal binary on the runner (the tools only exist there).
5. **Live-sampler sanity tests run on every CI OS** (they need real OS data, which the runners have): the test process finds itself in the process list with plausible memory; a child burning one core reads close to the expected CPU; allocating a known block moves memory by about that amount; spawning and killing a child works and the child disappears from the next snapshot; logical CPU count matches `std::thread::available_parallelism`. These are the only real verification the macOS sampler gets on a machine nobody owns, so write them early.
6. **`--selftest` smoke mode:** open the real window, draw a frame from live data, inject synthetic key and mouse events, save a screenshot, exit non-zero on failure. On Linux run it under `xvfb-run`; confirm the macOS and Windows runners provide a usable desktop session. The pure-software `--render` golden tests (fake source) run everywhere with no display.
7. **Look at the other OSes from Windows:** upload the self-test and render screenshots as per-OS CI artifacts so you can eyeball macOS and Linux output.
8. **Alpha channel for real-world testing:** tag `v0.x.y-alpha.N` and CI builds all three, then publishes a GitHub pre-release with `SHA256SUMS`. Check how the editor's updater treats pre-releases; stable users should not receive them by default. Add a `--diagnose` command that prints OS, version, display server, DPI scale, CPU topology, which data sources are available, which are permission-limited, and own overhead, so testers can paste it into a bug report. (It must not list the user's processes or command lines.)
9. **Windows-dev traps that only break elsewhere:**
   - **Line endings:** add a `.gitattributes` on day one (`* text=auto eol=lf`, and `eol=lf` for `*.sh`). A CRLF `install.sh` fails on Linux and macOS.
   - **Executable bit:** set it explicitly (`git update-index --chmod=+x packaging/linux/install.sh`), because Windows will not.
   - **Case sensitivity:** Linux paths are case-sensitive, so a wrong-case `mod`, `#[path]` or asset name builds on Windows and fails on Linux. Use lower_snake_case everywhere.
   - **Paths:** use `Path`/`PathBuf`, never string concatenation; avoid Windows-reserved names (`con`, `aux`) and watch long test paths.
   - **Fixtures:** store `/proc` fixtures as files with `eol=lf` and treat them as binary where exact bytes matter (a CRLF-converted `/proc/<pid>/stat` fixture will mis-parse).
10. **macOS without a Mac:** the `.app` bundle (Info.plist, `.icns` icon via `iconutil`) is assembled by a CI script on the macOS runner. Builds will be unsigned and un-notarised, with the usual right-click Open first launch, until you add an Apple developer account.
11. **Linux packaging:** decide glibc vs musl early. Hand-bound Xlib normally needs dynamic linking to libX11 (or `dlopen`), which favours glibc builds made on an older runner for compatibility; check what the editor does. Run `install.sh` on a fresh CI runner as a test, and validate the `.desktop` file if the tool is available.
12. **What CI cannot verify:** the feel of the custom title bar on macOS and Linux window managers, IME, Retina/DPI scaling, notification visibility, and **anything hardware-dependent** (CI runners are virtual machines: no GPU, no temperature or fan sensors, no battery, often odd CPU frequency, no P/E-core split on Apple Silicon beyond what the VM exposes, no more than a few cores). Also unverified: behaviour on machines with more than 64 logical CPUs, on hybrid CPUs, in containers, and under heavy memory pressure. Label these "unverified on <OS>" in release notes until a human has tried them, treat early macOS and Linux builds as beta, and keep the `--native-frame` fallback available.
13. **CI cost:** public repos get free Actions minutes; private repos get a monthly allowance in which macOS minutes cost more than Linux ones (check current limits). Run the full matrix on pushes to `main` and on tags, with a cheaper Linux-plus-Windows job on pull requests, and cache the Rust build.

### Std-only gotchas worth planning for early

- **A big, `unsafe` FFI surface.** `std` exposes none of the process or system-statistics APIs, so you declare `extern` bindings yourself. Confine every `unsafe` block to `sys/<os>.rs` and `platform/`, give each a `// SAFETY:` comment, mark structs `#[repr(C)]`, and add compile-time layout checks (`const _: () = assert!(core::mem::size_of::<X>() == N);`) per target so a wrong struct size fails the build rather than corrupting memory.
- **Linking without crates.** On Windows, `kernel32`, and probably `ntdll`, are already linked by `std` (verify); `pdh`, `iphlpapi`, `advapi32`, `powrprof`, `psapi` and others need `#[link(name = "...")]` (consider `kind = "raw-dylib"` so no import libraries or SDK are needed at link time; verify the minimum Rust version). On macOS, libSystem (libproc, Mach, sysctl) is already linked; IOKit and CoreFoundation need `#[link(name = "...", kind = "framework")]`. On Linux, `libc` symbols such as `kill`, `sysconf`, `setpriority` and `sched_setaffinity` are available because `std` links libc.
- **Undocumented or semi-documented structures.** `NtQuerySystemInformation` and its result structures (`SYSTEM_PROCESS_INFORMATION` and friends), `NtSuspendProcess`/`NtResumeProcess`, and macOS `proc_pid_rusage` flavours can change between OS versions. Do not hard-code offsets from memory: check the sizes the call reports, walk records by their own `NextEntryOffset`, version-gate fields, and capture real buffers from several Windows builds as test fixtures. (Verify structure layouts against current Microsoft headers or well-known reverse-engineered references before relying on them.)
- **Sampling correctness is the hard part, not the drawing.**
  - **PID reuse:** identify a process by (PID, start time). A PID alone can be recycled between two samples.
  - **Processes vanish mid-sample:** every per-process read can fail because the process just exited. Treat that as "gone", not as an error.
  - **First sample has no rate.** CPU% and throughput need two samples. The GUI shows `—` for the first tick; the one-shot CLI must sample twice with a short delay (for example 250 to 500 ms) or report cumulative values and say so.
  - **Time jumps:** sleep/resume, VM pause and clock changes produce enormous deltas. Compare wall-clock and monotonic elapsed time each tick (and do not assume `Instant` counts suspended time; the behaviour differs per OS, so verify) and discard or flag implausible samples instead of showing a 4 000% spike.
  - **Counter wrap and reset:** 32-bit counters (older network counters) wrap; some per-process counters reset. Use 64-bit sources where available and clamp negative deltas to unavailable.
  - **CPU% convention:** top-style (100% per core) and Task Manager-style (100% = all cores) differ. Pick a default, offer the other, and label it.
- **Permissions shape what you can see.** Other users' and protected processes often hide command line, path, I/O counters or memory details. Per-process I/O on Linux needs the same user or privileges; macOS limits cross-user inspection; Windows protected processes refuse most queries. Model "unavailable (reason)" as a first-class value (section 5), and avoid code paths that treat it as zero.
- **Cost of detail.** Some metrics are expensive per process (Linux `smaps_rollup` PSS, Windows command-line reads, owner lookups, per-process GPU counters). Sample them lazily: only for visible rows or the selected process, on a slower cadence, with caching (owner and path rarely change for a given PID + start time).
- **Process text is untrusted input.** Names, command lines, paths, window titles and service descriptions can contain control characters, terminal escape sequences, bidirectional overrides, absurd lengths, or invalid encodings (unpaired UTF-16 surrogates on Windows, non-UTF-8 bytes on Linux). Rules: decode lossily for display but keep the raw bytes/units for exact copy; strip or visibly escape control and bidi characters in the UI and in CLI output (so `taskr list` cannot be used to inject escape sequences into a terminal); cap lengths; never splice process text into a command string for PowerShell, `osascript`, `notify-send`, a shell or a hook (pass it as a separate argument, via stdin, or a temp file); when opening a path, allow only existing file paths. A process can also **lie about its name** (Linux `comm` can be set by the process; Windows image names can mimic system files), so show the full path, and never base a safety decision such as "protected" on the display name alone.
- **Sensitive data in the process list.** Command lines and environment blocks often contain passwords, tokens and private paths. Snapshots, exports, the recorder and bug-report output must treat them as sensitive: a redaction option on export (on by default for `--diagnose`), a clear warning when saving a snapshot, and environment blocks hidden until explicitly requested.
- **Don't burn CPU while hidden.** When minimised or fully occluded, drop to a slow background cadence (or stop drawing and keep only cheap history sampling) so the monitor is not itself a top process.
- **Custom title bar behaviours.** Drawing your own chrome means re-implementing what the OS normally gives for free; reuse the editor's implementation first (I could not inspect it, so confirm what it already handles). Checklist: drag to move; double-click to maximize/restore; resize hit-testing on edges and corners (including a few invisible pixels outside the drawn border); window shadow and rounded corners; Windows snap (Aero Snap, and the Windows 11 snap-layout flyout if you report the maximize button's hit region to the OS); `Alt+Space` system menu; macOS traffic-light buttons, native full screen and Mission Control (consider keeping the native buttons over a transparent title bar rather than drawing them); Linux/X11 move and resize via window-manager requests (EWMH) and behaviour that varies across window managers and XWayland. Offer a `--native-frame` escape hatch (and a setting) for desktops where it misbehaves, make sure the title bar is keyboard-reachable, and support an **always-on-top** toggle (a very common task manager need).
- **Keyboard handling.** Hand-rolled input means owning the awkward cases: non-US layouts (physical key vs produced character), dead keys, Windows treating `Ctrl+Alt` as `AltGr` (which breaks shortcuts that use both), macOS `Option` composing characters, key repeat, and shortcuts firing while a text field is active. Route keys through one keymap layer that knows the focus context, and test it with synthetic key events in `--render`/headless mode.
- **Text input and IME.** Text entry is limited here (search/filter box, command palette, a few dialogs), so the IME problem is smaller than in an editor. Decide how far to go; document the limits.
- **Accessibility.** A custom-drawn UI does not expose a screen-reader tree by default. Be honest about this in the README; consider a later pass binding UI Automation / NSAccessibility / AT-SPI for the main process list (💭 big task). A table-shaped list is the best first target.
- **Notifications (for alerts).** No std API. Options: shell out via `std::process` to native tools (PowerShell toast, `osascript`, `notify-send`) or bind the native APIs. Start with shelling out, but spike this early: toasts from an unpackaged Windows app via PowerShell can be unreliable. Pass message text as arguments or via stdin, never spliced into a script string.
- **One binary, GUI and CLI (Windows).** A GUI-subsystem `.exe` has no console, so `taskr list` prints nothing in a terminal unless it attaches to the parent console (`AttachConsole`), or you ship a small console companion (for example `taskr-cli.exe`). Decide this early and check what the editor does; Linux and macOS have no such problem.
- **Time and display.** Process start times and boot time need a clock-to-local-time conversion. On Windows convert `FILETIME` (1601 epoch) to Unix time; on Linux derive start time from boot time plus ticks; on macOS from the BSD start time. `std` has no local-time or timezone API, so use libc (`localtime_r`/`tzset`) and Win32 (`GetTimeZoneInformation` / `GetDynamicTimeZoneInformation`) bindings, or show UTC with a local-offset option. Keep it small: this app displays times, it does not schedule them.
- **Clipboard, drag and drop, file dialogs, DPI scaling** all need per-platform FFI; the editor already solved several of these.
- **Networking.** `std::net` has TCP but **no TLS**, so no direct HTTPS. The editor already performs checksum-verified update downloads with std only, so it has a working answer (OS tooling or platform APIs); reuse it, see "Reuse the editor's built-in auto-updater" above. Beyond updates this app never needs the internet. (Process-level network *monitoring* is a different problem; see sections 5.4 and 5.5.)
- **Randomness** is barely needed here (a run id, temp-file names): mix `std::hash::RandomState`, the clock and a counter.

---

## 5. Data model and sampling (the heart of the project)

**Goal:** a small, honest, OS-neutral model of "the machine right now" plus short history, built from each OS's native counters, with explicit definitions and explicit "unavailable".

### 5.1 Sampler design

1. **Tick loop** on the sampler thread: default refresh 1 s (selectable: paused, 0.5, 1, 2, 5 s; slower in the background). Use monotonic time for scheduling and check against wall-clock for jumps (section 4).
2. **One enumeration per tick** for the process list (Windows: a single `NtQuerySystemInformation(SystemProcessInformation)` call returns every process with times, memory, handle and thread counts, and I/O counters; Linux: read `/proc` once per tick; macOS: list PIDs, then batched `proc_pidinfo`/`proc_pid_rusage`). Avoid per-process open-handle round trips for the common columns.
3. **Rates from deltas against the previous snapshot**, keyed by (PID, start time). A process absent now is "exited" (keep for one tick for a subtle fade, optional). A new one is "started".
4. **Tiered cost:** cheap columns every tick for all processes; medium-cost columns (owner, path, command line, handle count) once per process and cached; expensive ones (PSS, per-process GPU, connections, open files) only for visible or selected rows and on a slower cadence.
5. **Hand-off:** build an immutable `Snapshot`, send it to the UI, and push system-level values into ring buffers. The UI owns display state; the sampler owns nothing the UI can block.
6. **Timeouts and skipping:** a query that blocks (a hung network filesystem, a stuck driver) must not stall the tick. Run risky per-process queries on a small worker with a deadline and mark the field unavailable on timeout.
7. **Self-measurement:** record the sampler's own CPU time and wall time per tick; expose it in About and `--diagnose`, and assert on it in tests.
8. **Lifecycle tracking and its limit.** Sampling sees only what exists at a tick. Keep a short `exited` list (identity, last-known stats, time of exit) for "recently exited" rows. Processes that start and exit between two ticks are invisible; account for them with a **churn counter** where the OS offers a cheap source (Linux: the kernel's total-processes-created counter in `/proc/stat`; verify) and otherwise via the CPU ledger's "unattributed" line (5.9). A polling tool's own author reports that churn can push several points of CPU into an unexplained remainder `[S7]`; do not pretend otherwise.

### 5.2 The model (sketch, not a spec)

```
ProcessId      { pid, start_time }                 // identity, never PID alone
Metric<T>      Value(T) | Unavailable(Reason)      // Reason: AccessDenied, NotSupported, Exited, TimedOut, NotYetSampled
ProcessRecord  { id, parent_pid, name, path, cmdline, user, session, state,
                 cpu_pct, cpu_time, threads, handles_or_fds, priority, affinity,
                 mem: { working_set/rss, private, shared, virtual, commit, footprint, swap/compressed },
                 io: { read_bps, write_bps, read_ops, write_ops },
                 net: { rx_bps, tx_bps },   gpu: { util_pct, mem },
                 start_time, age, cpu_time_total, is_protected, is_critical, is_elevated, is_32bit,
                 supervisor: Option<Supervisor{kind, name, confidence}>, app_family, ... }
SystemRecord   { cpu_total, per_core[], user/kernel/idle/irq, freq, topology (sockets/cores/threads, P/E where known),
                 mem: { total, in_use, available, cached, committed, swap_used, compressed, pressure },
                 disks[], nets[], gpus[], sensors[], battery, uptime, process_count, thread_count, load_avg (Unix) }
Snapshot       { taken_at_wall, taken_at_mono, system, processes[], capabilities }
```

Not every field exists on every OS; the `capabilities` set records what this OS and permission level can provide so the UI can hide or label columns honestly. `Snapshot` also carries the short `exited` list and a `churn` count (5.1). `explain/` functions take a `Snapshot` (plus optional history) and return plain data, never touching the OS.

### 5.3 Metric definitions (must be documented in `docs/METRICS.md`)

The most common reason people distrust a monitor is a number that "doesn't match". Define each, state the formula, and say what the other tools call it.

| Column / metric | Windows (suggested source) | Linux | macOS |
|---|---|---|---|
| **CPU %** (default: 100% = whole machine; switch: 100% = one core) | Δ(kernel + user process time) ÷ (Δ wall time × logical CPUs). This is the formula current Windows 11 Task Manager uses on all tabs `[S2]`, and what Process Explorer and the Details tab used before `[S1]` | Δ(utime + stime) from `/proc/<pid>/stat` ÷ Δ(total ticks from `/proc/stat`) (×CPU count for the per-core view) | Δ(user + system time from `proc_pid_rusage` / task info, converted with the Mach timebase) ÷ (Δ wall time × logical CPUs) |
| **CPU Utility (optional, Windows)** | Frequency-scaled figure (the old Task Manager Processes-tab metric); can exceed 100% `[S3]`. Source: the `Processor Utility` performance counters; verify per-process availability. Label it clearly and never mix it with CPU % in a sum | n/a (show current/base frequency instead) | n/a |
| **CPU time (total)** | Kernel + user time since process start | `utime + stime` converted by clock ticks | User + system time, Mach timebase converted |
| **Age** | now − creation time | now − (boot time + `starttime` ticks) | now − BSD start time |
| **Memory (headline)** | Private working set (what Task Manager's default column approximates; document exactly) | RSS by default; PSS when available (shared pages split fairly) | Physical footprint (`phys_footprint`, close to what Activity Monitor calls Memory) |
| **Working set / RSS** | Working set | `VmRSS` / `statm` resident pages × page size | Resident size |
| **Private / unique** | Private bytes / private working set | Private pages from `smaps_rollup` (expensive; lazy) | Footprint components |
| **Virtual size** | Virtual size | `VmSize` | Virtual size |
| **Commit / swap** | Commit charge | `VmSwap` | Compressed + swapped (where reported) |
| **Disk read/write** | Process I/O transfer counts (bytes, includes cached I/O: document that it is not physical disk traffic) | `/proc/<pid>/io` `read_bytes`/`write_bytes` (storage layer) vs `rchar`/`wchar` (all I/O); show the first, expose the second | `ri_diskio_bytesread` / `ri_diskio_byteswritten` from `proc_pid_rusage` |
| **Threads** | Thread count | `num_threads` | Thread count |
| **Handles / FDs** | Handle count | Entries in `/proc/<pid>/fd` (permission-limited) | Open file descriptor count |
| **Status** | Running / Suspended / Not responding (hung-window check) | `R`, `S`, `D` (uninterruptible, show it), `T` stopped, `Z` zombie | Running / Stopped / Zombie where available |
| **Network (per process)** | Not available cheaply (see 5.5) | Not available without packet capture (see 5.5) | Limited (see 5.5) |

**Windows Task Manager history matters for trust:** reports differ on when and in which update the Processes tab switched to the standard formula (May 2025 and August 2025 update numbers both appear) `[S2]`, so document our formula, name the Windows build you tested on, and do not promise a match with any specific Task Manager build.

**Memory health (one word):** Windows: derived from available memory, commit ratio and hard-fault rate by thresholds we define and document (there is no OS-native gauge); Linux: PSI `memory` stall averages when available, else `MemAvailable` ratio and swap activity; macOS: the kernel's memory-pressure level read through `sysctl` (normal / warning / critical; the same signal Activity Monitor's pressure graph reflects `[S26]`; verify the numeric values). Always show the underlying numbers on hover and say which source was used, because the three OSes do not measure the same thing.

System level: *in use* vs *available* vs *cached* are defined per OS the same way as the platform's own tool where possible, and the sum of process memory is **not** expected to equal system "in use" (shared pages, kernel memory, caches). Say so in the UI and in `docs/METRICS.md`.

### 5.4 Data sources per OS (suggested starting points, verify each)

**Windows**
- Process list and per-process times, memory, handle/thread counts, I/O counters: `NtQuerySystemInformation(SystemProcessInformation)`. Per-core CPU and interrupt time: `SystemProcessorPerformanceInformation` (or `GetSystemTimes` for the total).
- System memory, commit, kernel pools, counts: `GlobalMemoryStatusEx` and `GetPerformanceInfo`.
- CPU frequency: `CallNtPowerInformation(ProcessorInformation)` (powrprof). Topology and efficiency classes (hybrid CPUs): `GetLogicalProcessorInformationEx` / `GetSystemCpuSetInformation`.
- Disk activity, queue and latency: PDH counters (`PhysicalDisk`), or `IOCTL_DISK_PERFORMANCE` if it works unelevated (verify). Per-disk capacity and type: volume and device queries.
- Network totals per adapter: `GetIfTable2`/`GetIfEntry2` (iphlpapi), 64-bit counters. Connections with owning PID: `GetExtendedTcpTable` / `GetExtendedUdpTable`.
- GPU: PDH `GPU Engine` and `GPU Process Memory` counter sets (per-process, Windows 10 1709+ with WDDM 2.0 drivers; verify); adapter memory via DXGI is heavy COM FFI, so defer.
- Owner and path: `OpenProcessToken` + `LookupAccountSid`; `QueryFullProcessImageNameW` with limited-query rights. Command line: `NtQueryInformationProcess` (command-line information class on newer Windows; verify) or reading the PEB (needs more rights).
- Services: Service Control Manager (`OpenSCManager`, `EnumServicesStatusEx`, `QueryServiceStatusEx`); start/stop needs elevation.
- Startup items: Run/RunOnce registry keys (HKCU and HKLM), the Startup folders, the `StartupApproved` registry values (that is how the OS records enabled/disabled), scheduled tasks (read via `schtasks /query /xml` first; COM later if ever).
- Actions: `TerminateProcess` (force); graceful close = post `WM_CLOSE` to the process's top-level windows (this reaches only processes that have windows; console programs can be sent a Ctrl+C / Ctrl+Break event; services should be stopped through the Service Control Manager; windowless background processes have no graceful path, so "End task" there means a confirmed force-kill); `NtSuspendProcess`/`NtResumeProcess`; `SetPriorityClass`; `SetProcessAffinityMask` (processor groups complicate machines above 64 logical CPUs); Efficiency mode (EcoQoS) via `SetProcessInformation` power-throttling (Windows 10 1709+/11; verify).
- Critical-process detection: query the process's break-on-termination flag via `NtQueryInformationProcess` (the flag that makes the OS stop with a bugcheck if the process ends; verify the information class and rights needed), in addition to the name/path list in 5.7.
- Hung-app analysis: the Wait Chain Traversal API (`OpenThreadWaitChainSession`, `GetThreadWaitChain`) reports what a stuck thread is waiting on. Task Manager's own "analyze wait chain" shows a wait-chain tree for a waiting process `[S24]`. Verify the API surface and rights.
- Service ↔ PID mapping from `EnumServicesStatusEx` / `QueryServiceStatusEx`. One shared `svchost` can host several services: list them all and never guess one.
- Per-core DPC and interrupt time from `SystemProcessorPerformanceInformation` (for the CPU ledger, 5.9; verify field names).

**Linux**
- Per-process: `/proc/<pid>/stat` (**parse from the last `)`**: the command name in parentheses may contain spaces and parentheses), `statm`, `status`, `io`, `cmdline` (NUL-separated, may be empty for kernel threads), `comm`, `exe` and `cwd` links, `fd/` and `task/`, optionally `smaps_rollup` (PSS; costly, lazy). Clock ticks and page size from `sysconf` (declare it) rather than assuming 100 and 4096.
- System: `/proc/stat` (per-core ticks, `btime`), `/proc/meminfo` (use `MemAvailable`, not "free"), `/proc/loadavg`, `/proc/uptime`, `/proc/cpuinfo` plus `/sys/devices/system/cpu/` (frequency, topology, `cpu_capacity` for hybrid), `/proc/diskstats` (sector counts are in 512-byte units; busy time from `io_ticks`; skip partitions, loop and ram devices by default), `/proc/net/dev`, `/proc/net/tcp*` and `udp*` with socket inode → PID via `/proc/<pid>/fd` (permission-limited).
- **Pressure Stall Information** (`/proc/pressure/cpu|memory|io`, kernel 4.20+, sometimes disabled): the best "is the system actually stalled?" signal. Use it for the "Why is it slow?" panel and say clearly when unavailable.
- Sensors: `/sys/class/hwmon/*/temp*_input` (millidegrees), `/sys/class/thermal/`, `/sys/class/power_supply/` for battery. GPU: `/sys/class/drm/` (AMD exposes busy percent; others vary; shelling out to a vendor tool is opt-in only).
- Users: uid → name by parsing `/etc/passwd` (misses LDAP/SSSD users; fall back to `getpwuid_r` via libc if that matters, and to the number otherwise).
- Services: `systemctl` output (shell out with fixed arguments); autostart: `~/.config/autostart` and systemd user units.
- Actions: `kill` (SIGTERM graceful, SIGKILL force, SIGSTOP/SIGCONT suspend/resume), `setpriority`, `sched_setaffinity`, all via libc declarations. Containers and `hidepid` mounts change what `/proc` shows; handle both.
- Owner of a process: `/proc/<pid>/cgroup` (systemd puts services and desktop apps in named cgroups; cgroup v2 shows a single path; verify on target distros) gives the unit or scope; container hints come from the same path. Total-processes-created counter: the `processes` line in `/proc/stat` (churn, 5.1; verify). Waiting kernel function for sleeping processes: `/proc/<pid>/wchan` (access rules vary and it can read empty or zero). In `/proc/stat`, guest time is already included in user time, so do not add it again in the ledger (verify against `proc(5)` for your kernel).

**macOS**
- Process list and info: `proc_listallpids`, `proc_pidinfo` (BSD info and task info flavours), `proc_pidpath`, `proc_name`; arguments via `sysctl(KERN_PROCARGS2)`; resource usage (CPU time, footprint, disk I/O bytes, energy where present) via `proc_pid_rusage`. **Times are in Mach absolute time units**: convert with `mach_timebase_info` (on Apple Silicon the ratio is not 1:1; hard-coding it gives wrong CPU%).
- System: `host_processor_info` (per-core ticks), `host_statistics64` (VM counters: free, active, inactive, wired, compressed, speculative), `sysctl` (`hw.memsize`, `vm.swapusage`, core and cluster counts, `hw.perflevel*` for P/E cores on Apple Silicon; memory pressure level), `uptime` via boot time.
- Network: use the interface-list sysctl with 64-bit counters; `getifaddrs` data has 32-bit counters that wrap.
- Disk and battery: IOKit (block-storage driver statistics, battery registry entries). Temperatures and fans have **no stable public API** (SMC/HID sensors are private); treat as unsupported unless a safe route is found.
- Actions: `kill`, `setpriority`; affinity is not supported on macOS (say so). Inspecting other users' or hardened processes is limited without privileges and is further restricted by SIP.
- Memory pressure: the `kern.memorystatus_vm_pressure_level` sysctl (levels roughly normal / warn / critical; verify the numeric values) `[S26]`. Launch owner: `launchctl` with fixed arguments, plus a match against LaunchAgent / LaunchDaemon plists and login items.

### 5.5 Honest per-OS capability matrix (what the UI must label)

| Capability | Windows | Linux | macOS |
|---|---|---|---|
| Per-process CPU / memory / threads | yes | yes | yes |
| Per-process disk I/O | yes (counts, with caveats) | yes (same user or privileged) | yes (limited for other users) |
| Per-process **network** throughput | hard (ETW, usually elevated) 💭 | hard (needs packet capture / eBPF) 💭 | limited |
| System network per adapter | yes | yes | yes |
| Connection → process map | yes | yes (permission-limited) | partial |
| Per-process GPU | yes (counters, driver-dependent) | vendor-dependent | limited |
| Temperatures / fans | vendor-dependent, no simple API | hwmon (varies) | no stable API |
| CPU affinity control | yes | yes | no |
| Suspend / resume | yes (undocumented NT call) | yes (signals) | yes (signals) |
| Hybrid P/E core info | yes | partial | yes |
| Pressure / "stalled" signal | commit/queue heuristics | PSI (if enabled) | memory-pressure level |
| Hung-app wait chain | yes (Wait Chain API; verify) | partial (state, wait function, open files) | state only at first |
| Critical-process detection | yes (flag; verify) | PID 1, kernel threads, session leaders | SIP / launchd rules |
| Owner (service / unit / agent) | service ↔ PID, Run keys | cgroup → unit | launchd label (shell out) |
| Created-but-unseen process count | no cheap source | process-creation counter | no cheap source |
| NPU utilisation | vendor/OS counters (verify) | vendor sysfs (varies) | no stable API |

Show this matrix (current machine's actual availability) in About and `--diagnose`. A column that is unsupported on the current OS is hidden or greyed with a reason, never shown as zeros.

### 5.6 Files and formats

- `taskr.cfg` (settings, plain `key = value`): refresh rate, CPU% convention, default view mode, density, theme override, updater choice, columns, always-on-top.
- `keys.cfg` (optional keybinding overrides, plain `action = key`).
- `alerts.cfg` (optional threshold rules, plain text; section 6).
- Session file (window geometry, active tab, sort, columns, filter): small plain text.
- **Snapshot file** (`*.taskr.json`, hand-written serializer and a small std-only JSON parser): a versioned, self-describing dump of one `Snapshot` (and optionally recent history), including the `capabilities` it was captured with. Opening a snapshot shows the full UI read-only ("viewing snapshot from <host>, <time>"). Spec in `docs/FORMAT.md`. Include a format version, tolerate unknown fields, and apply redaction (section 4) on export.
- **Stream format** (💭): newline-delimited JSON frames from `taskr --stream`, readable by `taskr --attach -`, so a remote machine can be watched over `ssh host taskr --stream | taskr --attach -` with no networking code of our own.
- Export: CSV (neutralise cells starting with `=`, `+`, `-`, `@` so spreadsheets do not execute them), JSON, Markdown table, and a plain-text process tree.
- Default config folder resolved by hand from environment variables (`APPDATA`, `XDG_CONFIG_HOME`, `HOME`) since there is no `dirs` crate, with a `--config-dir` override. A `taskr.portable` marker next to the exe stores config beside it.
- **Atomic writes** for any file we write (temp file in the same directory, flush/fsync, rename; on Windows, retry briefly if a scanner holds the target). History lives in memory only unless the optional recorder is enabled.

### 5.7 Safety model for actions

1. **Observing never requires elevation.** Run unelevated by default.
2. **Limited view is explicit.** When elevation would reveal more, show a quiet notice and an "Show all processes (elevate)" action that relaunches through the OS mechanism (UAC "runas" on Windows; `pkexec` on Linux, with the display-environment caveats; an admin prompt on macOS). No setuid, no always-elevated service. Whether a privileged helper process is ever acceptable is an open question (section 10).
3. **Protected and critical processes.** Combine two signals: (a) the OS's own flag where it can be queried (Windows: the break-on-termination / critical-process flag, 5.4), and (b) a small per-OS list matched on path and identity, not name alone (Windows: `System`, `smss`, `csrss`, `wininit`, `winlogon`, `services`, `lsass` and similar; Unix: PID 1, the display server and session leader, the login shell, `kernel_task` and kernel threads). Ending one needs a distinct, typed confirmation, and cases that always crash the machine are blocked outright.
4. **Graceful first.** "End task" asks the process to close; "Force kill" is separate and clearly named. "End process tree" lists how many will be affected before acting.
5. **Reversible where possible.** Suspend shows a persistent "suspended" state and is one key from undo; a changed priority or affinity remembers the old value and can restore it.
6. **No surprise batch kills.** The CLI refuses to kill more than one match unless `--all` is passed, supports `--dry-run`, and prints exactly what it did.
7. **Honest results.** Report the actual OS error ("Access denied", "Process already exited", "Operation not permitted: owned by root") instead of a generic failure.
8. **Kill preview.** Before any end/kill, show what goes with it: the process, its children when ending a tree, services it hosts (a shared service host can carry several), and the app group it belongs to. Confirm with counts, not a generic dialog.
9. **"Why can't I kill this?"** When an attempt fails or is predictably futile, return a diagnosis from a small table-driven rule set (pure, tested in `explain/`), with the next sensible action:
   - *Access denied*: another user's or elevated process; offer the elevated relaunch.
   - *Protected by the OS* (Windows protected processes, macOS SIP-guarded): cannot be ended from user mode; say so. We ship no kernel driver.
   - *Critical process*: ending it would crash or log out the machine; blocked or typed confirmation.
   - *Zombie / defunct (Unix)*: already dead; its parent has not collected the exit status. Show the parent.
   - *Uninterruptible sleep (Linux D state)*: waiting on I/O, often a stalled disk or network mount; signals take effect when it returns. Show the wait function if readable.
   - *Already exiting*: exit code available; wait.
   - *Respawned by a supervisor*: show which service, unit, agent or parent restarts it, and offer to stop or disable that instead.
10. **Safer alternatives, shown in context:** suspend, lower priority, efficiency mode (Windows), `renice`, or limit affinity, each reversible (item 5), and a time-boxed "tame" (6) that auto-reverts.

### 5.8 The explain engine (pure functions over a Snapshot)

*Why is this running?* An answer built from facts we can check, each labelled with how sure we are (confirmed / likely / unknown). Inspired by single-purpose tools that trace a process's causal chain `[S16]`.

- **Ancestry chain.** Walk parent links, accepting a parent only if its start time is earlier than the child's and its identity still exists (the reported parent PID can be a recycled PID). If the parent has exited, say "parent exited" and, on Unix, note that the process was re-parented to init or a subreaper rather than naming a false parent.
- **Supervisor / owner (best effort).** Windows: the service mapped to the PID (all of them for a shared host), Run-key or Startup-folder entry matching the image path, scheduled task if cheaply found. Linux: systemd unit or scope from the cgroup path, container hints, autostart `.desktop` match. macOS: launchd label, LaunchAgent/LaunchDaemon plist, login item.
- **Context.** Executable path, working directory (where permitted), listening ports and connections, start time and age, user, elevation, container/WSL hints.
- **Neutral notes: facts, never verdicts.** "Listening on all interfaces", "running from a temporary or downloads folder", "running as root/SYSTEM", "image path differs from the usual location for this name" (see glossary below), and, when a recorder is on, "restarted N times in the last hour".
- **Glossary (`known.txt`).** A small plain-text, per-OS file mapping common system process names to a one-line description and the expected path pattern, shipped with the app and user-extendable. Names are spoofable and some processes set their own name, so a mismatch is a prompt to look, not a finding. Every entry needs a source; start with about fifty and grow slowly.
- **Port lookup.** The same engine answers "who owns port N?" from the connection → process map (5.4), with the same labels.

### 5.9 The CPU ledger

Goal: the lines add up. For each tick and for a selectable window:

- **Busy total** = non-idle time: Windows user + kernel (minus idle) + interrupt + DPC; Linux user + nice + system + irq + softirq + steal (not guest, already counted in user); macOS user + system (+ nice). Idle is excluded. (Verify the field semantics per OS in `docs/METRICS.md`.)
- **Attributed** = Σ per-process CPU time deltas.
- **Unattributed** = busy − attributed: kernel, interrupt and DPC time not charged to a visible process, processes that started and exited between ticks (5.1), and sampling skew. Show it as its own labelled line. Never hide it or spread it across processes.
- Show current and base frequency beside utilisation; frequency-scaled utilisation (Windows "CPU Utility") appears only as a separately labelled figure.
- The ledger is a property test target (9): attributed + unattributed equals busy within rounding, on fake and fixture data.

---

## 6. Feature set

Legend: **MVP** = needed before the first public release (roughly the end of Phase 3; Phase 1 is a smaller internal alpha) · **v1** = expected of a modern task manager, landing across Phases 2 to 5 · 💭 = what-if. The phased plan in section 7 is authoritative for ordering; the labels only say how important a feature is.

### Signature features (see section 1; details in 5.7 to 5.9)
- **v1 (start in Phase 3)** **Why is this running?** panel on any process or port (`w`): ancestry, supervisor, ports, context, neutral notes, confidence labels.
- **MVP** **Recently exited processes:** exited rows stay for a configurable few seconds, greyed, with final CPU time, peak memory and, when we hold a handle or launched the process, the exit code; clicking one still shows what we last knew. A churn indicator counts processes created but never sampled (5.1). (The `btop` community asks for exactly this `[S14]`.)
- **v1** **CPU ledger** panel in the Performance tab and CLI (`taskr stats --ledger`) (5.9).
- **v1** **App rollup:** group by application, not process, using documented heuristics (same bundle / install folder / image name plus a shared tree root), always overridable and labelled as a heuristic. Memory is summed with the OS's shared-aware measure (PSS, footprint, private working set); summing plain RSS or working set double-counts shared pages, so the UI says which measure is used. A Mac or Windows "one row for Chrome" view is the single most-requested relief from helper walls `[S9][S10]`.
- **v1** **Kill preview and "Why can't I kill this?"** (5.7), including tree impact and respawn detection.
- **v1** **Find by port:** `taskr port 5432`, a Connections-tab action, and `Ctrl+G` "go to PID or port" ✚.
- **v1** **Hung-app explainer:** for a "not responding" or D-state process show what it is waiting on. Windows: wait-chain analysis `[S24]`. Linux: state, wait function, and what it holds open. macOS: state only at first. Say "unknown" when the OS cannot tell.
- **v1** **Memory health** word plus its source (5.3), in the summary strip.
- **v1** **Tame:** a time-boxed, auto-reverting, visible action from the priority menu (`p`): lower priority, efficiency mode (Windows), or limit to fewer cores for N minutes. Active tames are listed and one key cancels all. This is the manual, transparent cousin of the automation some power tools sell `[S20]`.
- **v1 (late)** **Recorder with scrubber:** opt-in rolling log of system totals and the top processes (no command lines by default) with a timeline slider. Reuses the snapshot machinery; storage and process model are open questions (10). Reference points: a Windows "flight recorder" `[S17]` and a monitor with a timeline scrubber and plain-language anomaly insights `[S22]`.
- 💭 **Auto-tame rules** (explicit user-written rules in a plain-text file; never default-on). See section 8.

### Processes
- **MVP** Process list with PID, name, user, status, CPU, **CPU time**, memory, disk, threads, command line, path, start time and **age**; click-to-sort; column chooser; sensible default columns.
- **MVP** Flat and **tree** views (parent/child, collapse/expand, subtree totals). **v1** Grouped-by-application view (a Windows 11-style summary, with the real tree one click away).
- **MVP** Search box and filter query (`cpu>50`, `mem>1g`, `user:root`, `pid:123`, `path:foo`, plain text matches name and command line); "only my processes" and "hide system/kernel" toggles.
- **MVP** Stable list: freeze updates while the pointer is over the list, **while `Ctrl` is held (the familiar Task Manager gesture, now copied by other monitors `[S18]`)**, or during an action; a visible pause control; selection tracked by (PID, start time); a **lazy vs responsive sort** setting (lazy keeps the leader stable until another process has led for a while, as `btop` offers `[S15]`); exited rows fade (see recently exited), new rows are marked briefly.
- **MVP** End task (graceful), force kill, end process tree, with confirmation rules from section 5.7.
- **v1** Suspend / resume, change priority, set CPU affinity (where supported), Windows efficiency mode, copy rows/command line/PID, open file location.
- **v1** Per-process detail pane: general info, parent and children, resource sparklines, memory breakdown, threads, open files/handles (lazy, permission-limited), network connections, loaded modules/mapped libraries (lazy), environment block (hidden behind an explicit click, sensitive).
- **v1** Quiet heat-shading on resource columns (one accent colour, intensity not alarm colours), `—` plus reason for unavailable values.
- **v1** "Not responding" / D-state / zombie indicators with a one-line explanation of what each means.
- **v1** Pin a process to keep its history and show it at the top.
- 💭 Show who respawns a process (parent, service, scheduled task).

### Performance
- **MVP** Overall CPU graph plus **per-logical-core** graphs, user/kernel split, current frequency, uptime, process/thread/handle counts, load average on Unix.
- **MVP** Memory: composition bar (in use / cached / available / compressed / swap), committed (Windows), the one-word **memory health** with its source, plain-language definitions.
- **MVP** Disk: per-device throughput, active time, IOPS, queue/latency where available.
- **MVP** Network: per adapter send/receive rates, link speed, errors.
- **v1** History windows (1 minute, 5 minutes, 1 hour, 24 hours) via downsampled rings; hover for exact values and timestamps; copy or export the visible history as CSV.
- **v1** Hybrid CPU topology (P/E cores, Apple clusters) shown where the OS reports it.
- **v1** GPU (utilisation, memory, per-engine where available) and sensors (temperature, fans, battery, power) as best-effort panels labelled by availability (section 5.5).
- **v1** "Why is it slow?" panel: deterministic rules over the current snapshot and short history (CPU saturated by X, memory pressure and swapping, disk queue high, thermal throttling, a process growing steadily). Plain language, no scoring, no scolding.

### System lists
- **v1** Startup items with enabled/disabled state and an estimated impact where the OS provides one (read-only first, enable/disable later where safe).
- **v1** Services / daemons list with state and start type (read-only first; start/stop where permitted).
- **v1** Users view: per-user process counts and resource totals.
- **v1** Network connections (TCP/UDP, state, local/remote address, owning process where permitted).
- 💭 Open handles/files finder ("who has this file open?") and a loaded-module search.

### Alerts and history
- **v1** Optional threshold rules in `alerts.cfg`, for example `cpu.total > 90 for 30s`, `mem.available < 1g`, `disk.free C: < 5%`, `proc:chrome mem > 4g for 60s`. Native notification, per-rule cooldown, off by default, never nagging.
- **v1 (late)** The opt-in recorder and scrubber live under Signature features above; a resident or scheduled helper is a real design question (section 10). Alert notifications that offer "end this process" as an action need native notification APIs; shelling out to notification tools generally cannot attach actions, so start with plain notifications and a click that opens the app on the process.

### CLI (shares the core)
- **MVP** `taskr list [--sort cpu|mem|...] [--top N] [--filter ...] [--json|--csv]`, `taskr info <pid>`, `taskr kill <pid|name> [--force] [--tree] [--all] [--dry-run]`, `taskr stats` (one-shot system summary; `--ledger` adds the CPU ledger), `taskr why <pid|name|port>` (the explain engine as text), `taskr port <n>` (who owns this port; `--kill` with the same confirmations). One-shot commands sample twice with a short interval, and say so.
- **v1** `taskr snapshot [file]`, `taskr watch <pid>` (streaming text), `taskr --stream`.
- Output is escaped and length-capped (section 4); exit codes are meaningful; works over SSH.

### Interface
- **MVP** Light/dark themes following the OS, `Ctrl+T` to toggle (as in the editor).
- **MVP** Custom title bar like the editor's: drawn by our renderer, themed with the rest of the UI, with minimize/maximize/close, drag-to-move and double-click maximize. Use it for something useful: current tab, a search field, the pause control, a quiet refresh-rate indicator, and an always-on-top pin.
- **MVP** Tabs for views (Processes, Performance, then Startup, Services, Users, Connections as they land), with a compact always-visible summary strip (CPU, memory, disk, network) so the headline numbers are visible from any tab.
- **MVP** Full keyboard navigation + `?` cheat sheet, driven by the default keymap below. Shortcuts are shown next to actions in menus and the palette so people learn them passively.
- **v1** Rebindable hotkeys via `keys.cfg`, with conflict detection on load and a reset-to-defaults command. Optional vim-style navigation (`j`/`k`) as a setting.
- **v1** Platform-correct modifiers: `Cmd` on macOS where Windows/Linux use `Ctrl`, defined once in the keymap. Match by physical key where it makes sense (so shortcuts survive non-US layouts) and by typed character where users expect it (`?`, `/`).
- **v1** Command palette (`Ctrl+K` / `Ctrl+P`): every action, every view, every column, and "go to process…".
- **v1** Compact and comfortable density; adjustable font size; high-DPI aware; right-click context menus mirroring the keys.
- **v1** Minimal "mini mode": a tiny always-on-top strip of CPU/memory/net for glancing at while working.
- **v1** Subtle empty states and error text; no illustrations.
- **v1** Optional higher-priority / QoS setting for the monitor, off by default and documented as a modest help only: it does not fix waiting on shared resources `[S4]`; the real work is isolation (4).

### Suggested default hotkeys

A starting point, not a spec. `Ctrl` becomes `Cmd` on macOS. Keys already used by the editor (`Ctrl+F` find, `Ctrl+T` theme, `Ctrl+O` open, `Ctrl+Q` quit, `F1` help, `F2` about) keep the same meaning so the two apps feel related. Single-letter keys only act when no text field has focus. Do not claim `Ctrl+Shift+Esc` (the OS opens Windows Task Manager with it); a global "summon" hotkey is a 💭.

| Action | Default |
|--------|---------|
| Search / filter | `Ctrl+F` or `/` |
| Command palette | `Ctrl+K` / `Ctrl+P` |
| Move selection | `↑` / `↓` (`j` / `k` if vim mode is on) |
| Pause / resume updates | `Space` |
| Details pane for selection | `Enter` or `i` |
| ✚ Why is this running? | `w` |
| ✚ Pin / unpin process (keeps its history) | `m` |
| ✚ Go to PID or port | `Ctrl+G` |
| ✚ Freeze updates while held | `Ctrl` (hold) |
| End task (graceful, confirms) | `Delete` |
| Force kill | `Shift+Delete` |
| Force kill process tree | `Ctrl+Shift+Delete` |
| Suspend / resume process | `s` |
| Priority menu | `p` |
| CPU affinity (where supported) | `a` |
| Cycle view: flat / tree / grouped | `t` |
| Collapse / expand | `←` / `→` (`*` expands all) |
| Next / previous sort column | `]` / `[` |
| Reverse sort | `r` |
| Column chooser | `c` |
| Faster / slower refresh | `+` / `-` |
| Refresh now | `F5` |
| Copy row / copy command line | `Ctrl+C` / `Ctrl+Shift+C` |
| Open file location | `l` |
| Switch tab | `Ctrl+1` to `Ctrl+6` |
| Save / open snapshot | `Ctrl+S` / `Ctrl+O` |
| Toggle theme | `Ctrl+T` |
| Cheat sheet / help / about | `?` / `F1` / `F2` |
| Quit | `Ctrl+Q` |

(Because `Ctrl+T` is the theme toggle, the plain `t` key cycles the view mode. Check the two do not clash in the keymap layer.) Rows marked ✚ were added in v0.5; every earlier default is unchanged. Holding `Ctrl` only freezes updates; it must not interfere with `Ctrl` combinations.

### Portability and ecosystem
- **v1** Export: CSV, JSON, Markdown, plain-text tree; snapshots with redaction.
- **v1** Open a snapshot offline (read-only) on any OS; snapshot from one OS opens on another (columns the viewing OS lacks are simply labelled).
- **v1** Portable mode: `taskr.portable` marker next to the exe stores config beside it (USB-stick friendly).
- **v1** Installer story like the editor: MSI + portable zip on Windows, `install.sh` on Linux, `.app` zip on macOS, `SHA256SUMS` per release. Reuse the editor's packaging, release workflow and auto-updater (section 4).

---

## 7. Phased plan (suggested order; slice thinly, ship early)

### Phase 0: Foundations (no UI yet)
- **Inventory the editor repo first:** read its source and list what is reusable (window/event layer, custom title bar, canvas, fonts, updater, packaging, CI) and how its updater does HTTPS. Decide the sharing mechanism and record it in `docs/DECISIONS.md`.
  - **Method:** shallow-clone the repo (`git clone --depth 1 https://github.com/Eric-Lautanen/editor`) into a temporary folder outside this project (the OS temp dir or scratch space) and note the commit hash. Read it, copy what is needed into this project, confirm the result builds, then **delete the temporary clone** and check nothing was left behind.
  - **Fresh eyes:** the editor was written with a different model, so review what you read critically. Log anything that looks like a bug (file, line, what happens, suggested fix, severity) in `docs/EDITOR_FINDINGS.md` and tell the user. Fix it in the copied code if it affects us, but do not push changes to the editor repo unless asked.
- Write `docs/METRICS.md` (section 5.3) and `docs/FORMAT.md` (snapshot format) first, as drafts.
- `model/`: `ProcessId`, `Metric<T>`/`Unavailable(Reason)`, `Snapshot`.
- `sys/parse/` and the `fake` source, with fixtures: `/proc` text files and captured Windows `SYSTEM_PROCESS_INFORMATION` buffers (capture from a few Windows builds), parsers tested on every OS.
- `sys/windows.rs` first (it is the dev machine): process list, system CPU/memory, then disk and network totals. Then `sys/linux.rs` (fixtures + WSL + CI), then `sys/macos.rs` (CI only; keep it small and write the live sanity tests from section 4 immediately).
- `sampler/`: tick loop, delta math, PID + start-time identity, time-jump guard, ring buffers, lifecycle tracking (exits, churn); with unit tests driven by the fake source.
- `explain/` (pure functions): ancestry with PID-reuse checks, CPU ledger math, kill impact and kill diagnosis rules, memory-health mapping, glossary matching; tested on fake and fixture snapshots before any UI exists.
- `cli/`: `list`, `info`, `stats`. **The app is already useful from a terminal at the end of this phase**, and it proves the sampler on all three OSes before any UI exists.
- CI matrix (Windows/macOS/Linux): `cargo test`, live sanity tests, `cargo build --release`, clippy, formatting. Add `.gitattributes` (LF endings, script exec bits) and local `cargo check --target` for the other OSes on day one (section 4, "Building on Windows").

### Phase 1: Alpha window (dogfoodable)
- Reuse or extract platform layer, canvas, fonts, themes and the custom title bar from the editor; add the sampler → UI wake-up path.
- Processes tab: virtualised list, flat view, sorting, search, column chooser, stable-list behaviour (freeze on hover and while `Ctrl` is held, pause, lazy vs responsive sort), recently-exited rows, CPU time and age columns, End task and force kill with confirmations and the protected/critical list.
- Summary strip with headline CPU / memory / disk / network numbers.
- Session restore, theme toggle, `--render` headless mode with the fake source and first golden screenshots.
- Port the editor's release workflow and auto-updater so alpha builds update themselves from day one.
- **Exit criteria:** you can use it instead of your OS task manager for a week to find and end a runaway process, without wanting to go back.

### Phase 2: Performance
- Performance tab: CPU overall and per-core, memory composition, disk, network; ring-buffer history windows; graph rendering with damage-rect redraw; per-OS definitions in tooltips.
- Tree view and app rollup (grouped view); per-process sparklines for the selected process.
- CPU ledger and one-word memory health in the Performance tab and summary strip.
- Command palette, `keys.cfg`, cheat sheet.
- Own-overhead measurement in About; first performance pass against the budgets in section 3.

### Phase 3: Control and detail
- Per-process detail pane (general, resources, threads, connections; lazy handles/modules).
- Suspend/resume, priority, affinity, efficiency mode, kill tree, copy actions, open file location.
- Honest error reporting, "limited view" notice and the elevated-relaunch flow (section 5.7).
- **Why is this running?** panel, kill preview and "Why can't I kill this?" diagnostics, find-by-port (`Ctrl+G`, `taskr port`), manual Tame.
- Filter query language with saved filters.
- **Public beta** after this phase (Windows first; macOS and Linux labelled beta and "unverified" where applicable).

### Phase 4: System lists and depth
- Startup items, Services, Users, Connections (read-only first, then the safe actions).
- GPU and sensors panels with the capability matrix. Hybrid CPU topology. Disk and network refinements.
- "Why is it slow?" panel, hung-app explainer, glossary notes (`known.txt`).
- Snapshots: save, open, redact; export formats; `taskr snapshot`, `taskr --stream` (if kept).

### Phase 5: Alerts, trust and distribution
- Alerts and notifications (spike notification reliability on Windows first), cooldowns, `alerts.cfg`.
- Opt-in recorder with scrubber, once the storage and helper questions in section 10 are settled.
- Packaging for all three OSes using the editor's release workflow, installers and auto-updater, `--install/--uninstall` registrations like the editor. Ship third-party font licences with the binaries (the editor bundles Liberation fonts under SIL OFL 1.1).
- Antivirus false-positive handling (section 10), code signing decisions.
- Publish the project basics: README, LICENSE (MIT), CHANGELOG, `docs/FORMAT.md` and `docs/METRICS.md` as stable specs. After the first public release, treat the snapshot format as a compatibility promise: changes need a version bump and old files must keep opening.
- Performance pass with 5 000 fake processes; soak test; accessibility investigation, localisation scaffolding (number and date formats, translated strings in plain text files), README screenshots generated by `--render`.

### Phase 6+: See the what-ifs.

---

## 8. 💭 "What if we added…" (pick what feels right)

Ordered roughly by value-for-effort. Several ideas from v0.4 were promoted into section 6 (recorder, "who is this", respawn tracking) and are no longer listed here.

1. **Auto-tame rules.** User-written, transparent, reversible rules in a plain-text file ("when `proc:build` stays above 80% for 60 s, lower its priority until it drops"). Comparable to the automation power tools sell `[S20]`, but explicit and never default-on. Needs a resident helper to be useful, so it waits on the helper decision (section 10).
2. **Keep my machine usable during builds.** Reserve N cores by limiting a runaway job's affinity while it runs (users do this by hand today `[S4]`), restored when the job ends. Windows and Linux only (no macOS affinity).
3. **Remote viewing over SSH.** `ssh host taskr --stream | taskr --attach -`: live monitoring of another machine with no networking or TLS code of our own. Uses the snapshot format (5.6).
4. **Compare two snapshots.** What started, stopped and changed between two captures: a clean "before and after installing X".
5. **Tray / menu-bar widget and global summon hotkey.** A glanceable CPU / memory / network indicator is the most common Mac fix people reach for `[S12]`. Needs per-OS FFI (tray icon on Windows is modest; menu bar on macOS and a status icon on Linux are heavier; Wayland limits hotkeys). The in-app mini mode (6) is the std-only substitute.
6. **NPU and per-process GPU memory.** Local AI workloads make these real resources, and GNOME's Resources already shows NPU and GPU power `[S19]`. Per-OS availability is uncertain, and some drivers do not report per-process VRAM on Windows `[S31]`, so best-effort only.
7. **`taskr run -- <cmd>`:** run a command under observation and print peak memory, CPU time, wall time and exit status at the end (a friendlier `/usr/bin/time`), also usable to stamp a recorder timeline.
8. **Threads as rows** in the process list, htop-style `[S14]`, with per-thread CPU where the OS exposes it.
9. **Per-process network throughput.** Windows via ETW, Linux via packet capture or eBPF, macOS via restricted interfaces. Each is large and usually needs privileges; do it per OS only if the value is clear (see the matrix in 5.5).
10. **Leak hunter.** Flag processes whose private memory climbs steadily over a long window; show the trend, not a verdict. Needs the recorder.
11. **Container, WSL and VM awareness.** Which container or VM a process belongs to, and per-container totals (cgroup v2 on Linux).
12. **Publisher / signature display.** Show who signed an executable, verified offline (Windows trust verification is heavy FFI; macOS code-signing info is cheaper). Facts only, no scoring.
13. **Opt-in "search the web for this process".** Some replacements offer it through a privacy-friendly search engine `[S20]`. It sends the process name to a third party, so: explicit action, a confirmation that shows exactly what will be sent, never automatic. The offline glossary (5.8) is the preferred answer.
14. **Hooks.** Run a user-supplied executable on events (`on_threshold`, `on_exit`) passing JSON on stdin. Scripting without embedding a language. Inherits the untrusted-text rules (4).
15. **Localhost web view.** `taskr serve` using `std::net::TcpListener` to view the machine from a phone browser. No TLS in std, so keep it LAN-only, read-only and token-protected, and say so clearly.
16. **Battery and power-impact view** where the OS reports energy per process.
17. **Thermal / throttle timeline.** Overlay frequency, temperature and CPU load to show throttling.
18. **Plugin-free themes.** Themes as small plain-text files (colours, spacing, font size).
19. **Accessibility layer.** Native accessibility tree exposure on all three OSes, starting with the process table. Large effort, high value, and rare among custom-rendered apps.
20. **Mobile story.** Out of scope for a std-only native renderer; the realistic routes are the localhost web view or `--stream` into a small separate companion later.

---

## 9. Quality bar and testing

- **Unit tests** for every parser, delta/rate math, PID + start-time identity, time-jump guard, ring buffers and downsampling, tree building, query language, filter/sort stability, keymap parsing, alert rules, protection rules and redaction.
- **Fixture tests:** `/proc` samples (including awkward names with spaces and parentheses, kernel threads, zombies) and captured Windows process-information buffers from several builds, replayed on every OS.
- **Live sanity tests on each CI OS** (section 4, item 5): self appears in the list, known memory delta, known CPU load, spawn-and-kill, logical CPU count.
- **Chaos tests:** a fake source that makes processes vanish mid-sample, returns access-denied for random fields, hangs one query, reuses PIDs, and jumps the clock; the sampler and UI must stay correct and responsive.
- **Property and fuzz tests** hand-rolled with a tiny deterministic PRNG (no crates): random process trees → tree view → collapse/expand and subtree totals consistent; garbage in `/proc`-style text and JSON snapshots must never panic.
- **Golden renders:** `taskr --render view=processes theme=dark source=fake:scenario1 out.ppm` compared byte-for-byte or by hash in CI. This only stays deterministic across OSes if fonts are bundled (as in the editor) and system fonts are never consulted. Also generates README screenshots.
- **Soak test:** run the UI against a fake source with 5 000 processes and heavy churn for an hour in CI (or nightly) and assert flat memory use and bounded per-tick time.
- **Overhead budget test:** measure sampler cost per tick and own CPU time over a fixed run with the real source on each CI OS; fail on large regressions.
- **Action safety tests:** protected-process rules, confirmation requirements, `--dry-run` and `--all` behaviour, and that no code path builds a shell command from process text.
- **Large-list test:** 5 000 processes sort, filter and scroll without frame drops; typing in the search box never stutters.
- **CPU ledger property test:** random fake machines (including heavy churn and clock jumps): attributed + unattributed = busy within rounding; the remainder is never negative after clamping and is always displayed.
- **Ancestry tests:** fixtures with recycled PIDs, exited parents, re-parenting to init/subreaper, shared service hosts; the explain engine must never name a false parent and must label confidence.
- **Kill-diagnosis tests:** table-driven cases on the fake source (access denied, protected, critical, zombie, D state, already exiting, respawned by a supervisor) and checks that preview counts match what actually ends.
- **Stable-list tests:** drive re-sorts while the pointer is over the list or `Ctrl` is held; rows must not move. Lazy-sort hysteresis behaves as specified.
- **Isolation test ("UI never waits"):** a fake source that blocks one query for 30 seconds, or returns nothing for a minute; frame times stay inside budget and the UI marks data unavailable.
- **Lifecycle tests:** recently-exited rows fade and disappear on schedule; churn counter and ledger remainder move together under scripted process churn.
- **Recorder tests** (when built): rotation, corruption tolerance, redaction of command lines by default, scrubber accuracy at the boundaries of downsampled windows.
- **Glossary tests:** file format parsing, path-pattern matching per OS, and that every entry carries a source note.
- **`unsafe` audit:** CI check that `unsafe` appears only in `sys/` and `platform/`, and that each block has a `SAFETY` comment (a simple grep-based script is enough).
- **CI:** `cargo fmt --check`, `cargo clippy -- -D warnings`, tests and release build on all three OSes; release job produces artifacts + `SHA256SUMS`. Each OS also runs `--selftest` and uploads screenshots as artifacts (section 4).
- **Policy:** `[dependencies]` must remain empty (CI check that fails if it isn't).

---

## 10. Risks and open questions

**Risks**
- **Numbers that differ from other tools** (or between OSes) destroy trust. Mitigation: `docs/METRICS.md`, tooltips, consistent definitions, honest labels.
- **Undocumented or shifting OS interfaces** (Windows NT structures and calls, macOS `proc_pid_rusage` flavours) can break on a new OS release. Mitigation: size checks, record-walking by reported offsets, version gating, fixtures from several builds, and a graceful "unavailable" fallback rather than a crash.
- **Antivirus and SmartScreen false positives.** An unsigned binary that enumerates, suspends and terminates processes using NT-level calls looks suspicious to heuristic scanners. Plan for code signing, reputation building, a clear README explanation, and a process for submitting false positives. Do not obfuscate anything.
- **Killing the wrong thing, or a critical thing.** Mitigation: section 5.7 protections (OS flag plus path-matched list), kill preview, typed confirmations, dry-run, identity by (PID, start time) so a reused PID is never targeted by mistake.
- **A wrong "why" is worse than no "why".** The explain engine (5.8) is best effort across three OSes. Mitigation: confidence labels, "unknown" as a normal answer, facts not verdicts, table-driven tests.
- **Glossary accuracy and spoofable names.** A glossary entry that is wrong misleads people; a process can lie about its name. Mitigation: a source note per entry, path patterns, neutral wording, a small start.
- **Drift toward an "optimizer" or a security product.** Tame, rules and notes are easy to over-grow. Mitigation: explicit user action, reversibility, visibility of anything active, and the non-goals in section 1.
- **The recorder holds sensitive history** (what you ran, when). Mitigation: opt-in, local only, no command lines by default, clear delete-all, documented location.
- **Source quality of the research.** Section 2 leans on blogs, roundups and forum posts, some written by competing vendors. Revisit it with real user interviews or issue-tracker mining once there is an alpha.
- **Permissions variety.** A huge share of "bugs" will really be "this OS refused to tell us". Mitigation: first-class `Unavailable(Reason)`, limited-view notice, clear docs.
- **The monitor becoming a heavy process.** Mitigation: budgets, lazy expensive metrics, hidden-window throttling, overhead tests.
- **Sensitive data exposure** through command lines, environment blocks, snapshots and bug reports. Mitigation: redaction, warnings, environment hidden by default.
- **Hardware and platform variety nobody can test** (GPU vendors, sensors, >64 CPUs, hybrid and Apple Silicon topologies, containers). With Windows as the only dev machine, macOS and Linux behaviour (title bar, DPI, notifications, sensors) is verified only by CI smoke tests and outside testers. Ship those builds as beta and say what is unverified.
- **Custom windowing and text input** (IME, high-DPI, Wayland) can swallow unlimited time. The limited text entry here helps; scope early.
- **Wayland-native** support (vs XWayland), global hotkeys and tray icons are limited by the platform, not by us.
- **Accessibility** is a real gap for any custom-drawn UI; be transparent about it.
- **Scope creep** from the what-if list and from "just one more column". Each addition should pass: *does this make the first 10 seconds of "something is wrong with my computer" better, or does it only make the feature list longer?*

**Open questions to iterate on**
1. Reuse the editor's platform/render layer directly (shared source), or start fresh and diverge?
2. Name and icon. (Working title `taskr` is a placeholder; since this is now a system monitor, a more specific name may help.)
3. GUI-only at first, or also a **TUI mode** (`taskr top`) since the CLI core exists anyway?
4. Which platforms are truly in scope for v1: Windows + Linux + macOS, or Windows first with the others as follow-ups? Is mobile or remote-only viewing a requirement?
5. How deep should v1 go on **GPU, NPU and sensors**, given the fragmented OS support (ship best-effort, or defer)?
6. **Elevation policy:** relaunch elevated only (5.7), or ever allow an optional privileged helper for fuller visibility (and what does that mean for security and packaging)?
7. **CPU % default:** this draft proposes 100% = the whole machine, matching current Windows Task Manager `[S2]`, with a per-core switch and a separately labelled "CPU Utility" on Windows. Confirm, or prefer `top`-style per-core by default?
8. **Default process view:** flat, tree or app rollup? Task Manager-style tabs, or a sidebar? Density, animation level, accent colour?
9. **Recorder:** in-memory only, or an on-disk recorder? A resident background helper, a scheduler-launched sampler (coarser, simpler, no resident process), or only while the app is open? How long to keep by default?
10. **Snapshot and recorder privacy defaults:** redact command lines on export by default, or only on `--diagnose`?
11. **App rollup heuristics:** how aggressive may grouping be before it surprises people? Which OS-specific signals (bundle identifiers, install folders, service names) are acceptable inputs?
12. **Glossary ownership:** who maintains `known.txt`, how are entries sourced, and is it shipped in the binary, as a file, or both?
13. **Tame scope:** manual and time-boxed only for v1, or also the rules file (💭 1)? Is any resident automation acceptable?
14. Updater default: on with opt-out (as in the editor), or ask once on first run?
15. Is there anyone with a Mac and a Linux desktop who can smoke-test alpha builds? Which Linux baseline (glibc version, X11 vs XWayland) should releases target? Access to Apple Silicon and a hybrid-core Intel machine?
16. Code signing: is there appetite (and budget) for a Windows certificate and an Apple developer account, given the antivirus risk?

---

## 11. Sources

*Section 2 evidence was gathered in a December 2026 web pass. Many items are blog roundups (some by vendors of competing tools) or forum threads: treat them as directional. Confirm each URL still resolves before relying on it. Items in the second list are reference material for implementation, written from memory rather than fetched.*

**Research evidence `[S#]`**
- `[S1]` Microsoft Q&A, "400% difference in CPU usage between Task Manager and Sysinternals Process Explorer": https://learn.microsoft.com/en-us/answers/questions/1039279/400-difference-in-cpu-usage-between-task-manager-a
- `[S2]` Windows Latest, Task Manager's new CPU usage formula in Windows 11 24H2 (May 2025): https://www.windowslatest.com/2025/05/26/windows-11-24h2s-task-manager-new-cpu-usage-formula-rolls-out-to-everyone/ (a separate GitHub issue cites an August 2025 update number for the same change: https://github.com/Lazyb0y/pc-companion/issues/255)
- `[S3]` Alois Kraus, "Windows Task Manager Shows Misleading Values" (Processor Time vs Processor Utility, optional CPU Utility column): https://aloiskraus.wordpress.com/2025/02/09/windows-task-manager-shows-misleading-values/
- `[S4]` Raymond Chen, "Why don't we run the taskbar and Task Manager at high priority…" (Oct 2026): https://devblogs.microsoft.com/oldnewthing/20261027-00/?p=112800/
- `[S5]` Windows Latest, Task Manager freezing when CPU is maxed out (Oct 2026): https://www.windowslatest.com/2026/10/30/microsoft-explains-why-task-manager-freezes-right-when-you-need-it-most-on-windows-11/
- `[S6]` Pocket-lint, Windows 11 features users dislike (Task Manager lacks explanation): https://www.pocket-lint.com/windows-11-features-i-hate/
- `[S7]` `wtf-perf` releases (CPU headline ledger, application families, short-lived processes, optional AI summaries): https://github.com/DazzleTools/wtf-perf/releases
- `[S8]` NTop issue "Values don't match Windows task manager?": https://github.com/gsass1/NTop/issues/51
- `[S9]` Fore Studio, Activity Monitor alternatives for Mac (no history beyond live graphs): https://fore.studio/blog/best-activity-monitor-alternatives-mac
- `[S10]` iSurge, Activity Monitor alternatives (helper walls, apps vs processes): https://isurgemac.com/blog/activity-monitor-alternatives-mac/
- `[S11]` CoreGuard, what Activity Monitor can't show (sensors, history): https://coreguard.app/insights/activity-monitor-alternatives/
- `[S12]` FavTray, Mac system monitor alternatives (menu-bar glance, memory pressure): https://favtray.com/blog/activity-monitor-alternatives-mac
- `[S13]` Hacker News thread on `btop` (wishes for network/disk/paging history; a user's memory-growth report): https://news.ycombinator.com/item?id=45856987
- `[S14]` `btop` issue #1528, requests from htop (recursive collapse, CPU time, threads, recently dead processes): https://github.com/aristocratos/btop/issues/1528
- `[S15]` `btop` releases and README (process-list pausing, renice, "lazy" vs "responsive" sort, GPU support caveat): https://github.com/aristocratos/btop/releases
- `[S16]` `witr` ("why is this running?" causal tracing): https://github.com/pranshuparmar/witr
- `[S17]` Raven, a Windows "PC flight recorder": https://github.com/HoraDomu/Raven
- `[S18]` GamingOnLinux on Mission Center (hold-Ctrl pause "like Windows Task Manager", hybrid PSS memory): https://www.gamingonlinux.com/2026/07/mission-center-is-a-slick-app-to-monitor-cpu-memory-disk-network-gpu-and-more-on-linux/page=1/
- `[S19]` Phoronix, GNOME 51 may replace System Monitor with Resources (NPU, GPU power): https://phoronix.com/news/gnome-51-resources-possible
- `[S20]` Task Manager replacement roundups (Process Explorer, System Informer, Process Lasso and others): https://blog.tempered.to/blog/task-manager-alternatives and https://tech.yahoo.com/computing/articles/tested-3-windows-task-manager-103015228.html
- `[S21]` `killall-windows` (kill by port, DLL, window title, parent, command line): https://github.com/NoCoderRandom/killall-windows
- `[S22]` `syswatch` (timeline scrubber, plain-language insights): https://docs.rs/crate/syswatch/latest
- `[S23]` Roundup mentioning System Informer's stubborn-process "Terminator" and DPC/ISR time views: https://ones.com/blog/top-7-task-manager-replacements-for-windows-11/?primary_category=knowledge
- `[S24]` Microsoft Learn, Task Manager support tools (wait chain analysis; no per-thread details): https://learn.microsoft.com/fil-ph/troubleshoot/windows-server/support-tools/support-tools-task-manager
- `[S25]` Unstore roundup (one replacement scores processes against an online database): https://unstore.io/discover/best-windows-task-manager-alternatives-desktop/
- `[S26]` `oversee` (macOS monitor documenting the memory-pressure sysctl): https://lib.rs/crates/oversee
- `[S27]` MacPulse (pitch: history, trends, explains numbers): https://www.macpulse.app/
- `[S28]` MakeUseOf, a CPU spike caused by a briefly appearing process that Task Manager never showed: https://www.makeuseof.com/checked-event-viewer-instead-task-manager-saw-what-was-spiking-my-cpu/
- `[S29]` Microsoft Q&A, service-host (svchost) explanation thread: https://learn.microsoft.com/en-us/answers/a/3364209
- `[S30]` User bug write-up citing Task Manager failing to kill a process tree: https://github.com/OmniSharp/omnisharp-vscode/files/4176217/Visual.Studio.Bugs_2_8_2020.pdf
- `[S31]` `coil-cli` (documents missing per-process VRAM on Windows NVIDIA WDDM): https://github.com/Jettsondev/coil-cli
- `[S32]` iTechGuides roundup (System Informer "can overwhelm beginners"): https://www.itechguides.com/top-4-alternatives-to-windows-11-task-manager-for-enhanced-process-management/

**Implementation references (from memory; confirm they resolve)**
- [Eric-Lautanen/editor (style, philosophy and auto-updater reference)](https://github.com/Eric-Lautanen/editor)
- [`proc(5)` Linux manual page (`/proc` file formats)](https://man7.org/linux/man-pages/man5/proc.5.html)
- [Linux kernel docs: Pressure Stall Information (PSI)](https://docs.kernel.org/accounting/psi.html)
- [Microsoft: `NtQuerySystemInformation`](https://learn.microsoft.com/en-us/windows/win32/api/winternl/nf-winternl-ntquerysysteminformation)
- [Microsoft: Performance Counters (PDH) portal](https://learn.microsoft.com/en-us/windows/win32/perfctrs/performance-counters-portal)
- [Microsoft Sysinternals: Process Explorer](https://learn.microsoft.com/en-us/sysinternals/downloads/process-explorer)
- [htop](https://htop.dev) and [btop++](https://github.com/aristocratos/btop)
- Apple developer documentation and headers for `libproc`, `mach/host_info`, `sysctl` (find the current pages; no URL pinned here)
