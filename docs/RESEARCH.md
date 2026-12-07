# What people want from a task manager (research, Dec 2026)

Directional research for `manager`: reviews, comparison posts and discussion threads about the
Windows Task Manager and alternatives (Process Explorer/System Informer, Process Hacker, Process
Lasso, Task Manager DeLuxe/TMX, TaskSlinger, atop/htop/btop/glances). These are themes, not a
feature mandate — `ROADMAP.md` is authoritative.

## Complaints about the built-in Task Manager

- **Slow and heavy.** Multiple accounts describe lag, sluggish graphs and bloat; one widely
  discussed bug had the Task Manager spawning copies of itself and slowing the machine down.
  A new from-scratch alternative (TaskSlinger, C++/Direct3D, no web view) advertises ~100 ms
  cold start — speed and low overhead are credible differentiators.
- **Present-only view.** "It shows you a snapshot of the present moment and tells you almost
  nothing about what happened five minutes ago." App History exists but is easy to miss;
  pro tools add Flight Recorder and `atop` adds historical logging.
- **Hidden detail and discoverability.** The simplified view hides the Details tab; tabs need
  hovering to reveal names; users complain the interface is not intuitive or inviting. A
  clean, readable UI with obvious keyboard access is repeatedly praised in alternatives.
- **Thin per-process data.** CPU and memory are easy; per-process network, disk I/O, handles,
  modules, threads, open files/sockets, environment and security context typically require a
  second tool. Finding which process owns a listening port is a common pain point.
- **Limited control.** CPU priority and affinity, suspend/resume, kill tree and service
  restart are the options power users name immediately. Startup apps are a loved feature.
- **Modern hardware.** Per-core views distinguishing performance/efficiency cores, GPU,
  battery, memory speed and clock speeds are called out as desirable.
- **Customisation and portability.** Custom columns, portable exe, ability to replace the
  built-in Task Manager, and per-user install recur in "best alternative" write-ups.

## Flair candidates (suggestions, not commitments)

Ordered by value-for-effort, filtered for "small, fast, dependency-free, boring to maintain":

1. **Bounded history and sparklines** for CPU/memory/disk/network — enough to answer "what was
   this process doing five minutes ago?" without a database.
2. **Adaptive refresh and history budget**: poll rate, graph resolution and retained samples
   scale with the manager's own CPU/RAM usage and system load; stay quiet when idle. (This is
   the user's suggested answer to numeric performance budgets — define concrete floors/ceilings
   in the roadmap.)
3. **Find-the-hog**: one keystroke to sort by CPU/memory/disk/network, plus a quiet "top 3
   offenders" summary and per-process delta columns.
4. **Process tree with kill subtree**, suspend/resume, priority and affinity, with confirmation
   for destructive actions and an audit log entry for every control action.
5. **Port ownership search** (which process has this socket/file handle) — high value, OS-heavy;
   likely later and per-OS.
6. **Startup apps / services view** with enable/disable — expected-feature territory, but
   privilege-sensitive; defer until the privilege story is decided.
7. **Minimal alerts** (e.g. a process over a CPU/RAM threshold for N seconds) delivered through a
   lightweight system tray, no resident heavyweight daemon.
8. **Append-only audit log** capped around 500 KB with rotation, readable by the CLI so agents
   can see what was done and when. Suggested default from the user; confirm in the roadmap.
9. **CLI for agents**: machine-readable listing/filtering and controlled actions with explicit,
   safe argument handling (no shell strings built from process names or paths).
10. **Calm visuals**: dark/light theme following the OS, custom title bar, no red badge spam —
    the original roadmap's UI ethos, which we are keeping.

## Sources

- [Windows Task Manager: Features, Alternatives & Analysis (2026)](https://appmus.com/software/task-manager-built-in)
- [Best Task Manager Alternatives for Windows in 2026](https://www.buzzspot.net/2026/09/best-task-manager-alternatives.html)
- [New Task Manager, What Went Wrong? (r/Windows11)](https://www.reddit.com/r/Windows11/comments/16svm66/new_task_manager_what_went_wrong)
- [Microsoft Confirms Windows 11 Task Manager Bug Slowing Down PCs](https://www.youtube.com/watch?v=5w31ymdAQeI)
- [Five lesser known Task Manager features in Windows 11](https://www.bleepingcomputer.com/news/microsoft/five-lesser-known-task-manager-features-in-windows-11)
- [Best Windows Task Manager alternatives in 2026 — Unstore](https://unstore.io/discover/best-windows-task-manager-alternatives-desktop)
- [Best Task Manager Alternatives for Windows Power Users](https://blog.tempered.to/blog/task-manager-alternatives)
- [5 alternatives to the Windows Task Manager — XDA](https://www.xda-developers.com/alternatives-windows-task-manager)
- [8 Lightweight Linux Task Manager Tools](https://ones.com/blog/8-lightweight-linux-task-manager-tools-for-efficient-process-control)
- [Task Manager (Windows) — Wikipedia](https://en.wikipedia.org/wiki/Windows_Task_Manager_(Windows))
