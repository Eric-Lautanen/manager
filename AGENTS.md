# AGENTS.md

Binding rules for any agent working in this repository. Read this before writing code.
If these rules and `ROADMAP.md` disagree, **ask the user** — do not guess.

## 1. What we are building

A small, native **task manager for managing system processes** — one Rust binary per OS,
with no frameworks, no runtime, no dependencies, no account and no subscription.

This is **not a to-do list / todo.txt app**. An earlier implementation based on the old
roadmap was discarded; do not resurrect it. The user is updating `ROADMAP.md` with the real
spec. Treat that file as authoritative for features and ordering once it changes. The project
name is **`manager`**.

### Current direction from the user (recorded Dec 2026, pending the roadmap update)

- A modern task manager like Windows Task Manager: the expected features, plus a little flair.
  Research on what people find missing is in `docs/RESEARCH.md`; treat it as suggestions, not
  commitments.
- Full local process control is in scope, including terminating processes. Remote/host
  management is explicitly out of scope for now (a later idea, not a v1 requirement).
- **GUI first**, following the original roadmap's custom-rendered window style. A **CLI for
  agents** follows: read/query commands and controlled actions with machine-readable output.
- The app is **purely live OS state** — no persistent task database. Config, session and an
  audit log are fine; the process list itself is always read from the OS.
- Performance budgets should be **dynamic**: derive refresh rate, graph resolution and sample
  retention from the manager's own CPU/RAM usage and system load, rather than hardcoding a
  single number. Concrete floors/ceilings belong in the roadmap.
- **Windows first**, then macOS and Linux, as the original roadmap describes.
- Privileges/elevation are **out of scope for now**: assume per-user access, report
  access-denied states gracefully, revisit later.
- A lightweight **system tray** presence is likely, with minimal threshold alerts, given the
  low-resource goal. Per-OS caveats must be documented honestly.
- An **append-only audit log capped at ~500 KB** (rotation, readable from the CLI) is a
  suggested default because it is useful for agents. Confirm the exact size in the roadmap.
- Keep copying reusable code from `tmp/editor` (window, canvas, fonts, title bar, updater).
- **Launch/start settings** (user, Dec 2026): `manager.cfg` controls `launch_at_login` (per-OS
  autostart registration) and `start_minimized` (open hidden/tray with a compact window).

### Ethos (inherited from the original roadmap)

- `[dependencies]` in `Cargo.toml` is empty and stays empty. **Never add a dependency.**
- Everything is drawn by our own software renderer onto a single window. No web view, no toolkit.
- Hand-bound platform layers (Win32, AppKit, Xlib) for windows, input, clipboard and OS services.
- A hand-drawn custom title bar so the window looks identical and modern on all three OSes.
- Dark and light themes that follow the OS; session (window size, view, selection) restored on launch.
- A headless `--render` mode so screenshots and tests come from the app itself and cannot drift.
- Per-user install with no admin rights, checksum-verified updates, and a README that explains
  itself in one screen.
- Local-first and offline-always. No telemetry, ever. An update check against GitHub Releases is
  allowed only if disclosed and trivially disabled.
- Small modules, readable code: plain structs and functions, nothing clever. A new contributor
  should be able to hold a module in their head.
- Progressive disclosure: the default screen is calm and simple; advanced actions are one
  keystroke away, invisible until needed.
- Keyboard-first, mouse-friendly. Every action reachable by keyboard plus a command palette.

Architectural hints worth keeping: separate model from view state so `--render` can draw any
state headlessly; immediate-mode rendering with damage-rect redraw; command pattern for all
control actions — here it gives an **audit trail and one place to test**, not undo (a kill
cannot be reversed); whole live state in memory; thin OS-independent core that is fully
testable on Windows, with CI as the second pair of eyes for macOS and Linux.

Process data is untrusted input (names, paths, command lines, environment variables): never
splice it into a command string, always pass arguments separately, allow only known URL schemes,
and bound sizes/line lengths.

## 2. Build rules — non-negotiable

Run these before declaring any step done; all must pass with **zero warnings**:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

- **No `#[allow(...)]` or `#[expect(...)]` suppression blocks anywhere in the code.** Fix the
  underlying issue: remove dead code, restructure the type, box large enum variants, specify
  open options explicitly, and so on. CI checks for suppressions and fails the build.
- No dependencies, no build-script dependency downloads, no vendored crates. `[dependencies]`
  must remain empty; CI verifies this.
- Check the other platforms locally from Windows with
  `cargo check --target x86_64-unknown-linux-gnu` and
  `cargo check --target x86_64-apple-darwin` (and the aarch64 targets). Then let the CI matrix
  be the authority.
- Keep LF line endings (`.gitattributes`), lower_snake_case module names, `Path`/`PathBuf`
  instead of string concatenation, and explicit executable bits on shell scripts.
- CI runs fmt, strict clippy, tests and release builds on Windows, macOS and Ubuntu. Release
  artifacts get a `SHA256SUMS` manifest.

## 3. How to work

1. **Work phase by phase**, as `ROADMAP.md` orders them. Keep each step small and testable:
   write the module, tests, then run the four commands in section 2.
2. Anything the roadmap calls "suggested" is a default, not a set-in-stone requirement. If we
   deviate, record the choice and the reason in `docs/DECISIONS.md`.
3. The roadmap may say something was not verified (the editor's source, minimum Rust version,
   notification behaviour). Verify it before building on it. If a requirement is ambiguous or
   two sections disagree, **ask the user instead of guessing**.
4. The editor repo (`Eric-Lautanen/editor`) is the reference implementation for the std-only
   window/render/updater style. It is shallow-cloned at `tmp/editor` (commit
   `ea6672b78ebdf168c55c42338df7cebbd4a6a6ae`). Read/copy from it as needed, put an upstream
   commit-hash header on every copied file, and delete the temporary clone once copying is done.
   Copy rather than `#[path]` includes: two independent crates cannot share source files once
   the clone is gone.
5. Review copied code with fresh eyes. Log any bug found (file, line, what happens, suggested
   fix, severity) in `docs/EDITOR_FINDINGS.md` and tell the user. Fix it in our copy, not upstream.
6. Never commit attribution trailers, tool signatures, credits, or agent/vendor identities.
   Commit messages describe the change and nothing else.
7. Do not delete or overwrite unfamiliar files; investigate first. `ROADMAP.md` and `tmp/editor`
   are user-owned inputs.

## 4. Testing and quality bar

- Unit tests for the model, file/state parsing, platform-independent logic, keymap parsing and
  command/undo behaviour.
- Hand-rolled deterministic PRNG for property/fuzz tests — no crates.
- Golden renders via `--render` with bundled fonts only, byte-for-byte compared in CI.
- Time-travel tests with an injected fake clock.
- Crash-safety and convergence tests where the design has persistent state.
- Large-state performance checks against the budgets in `ROADMAP.md`.
- Honest limitations: document what is unverified on each OS (IME, DPI, notifications, custom
  title-bar feel, Wayland) rather than claiming it works.
