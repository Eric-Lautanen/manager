# manager

[![CI](https://github.com/Eric-Lautanen/manager/actions/workflows/ci.yml/badge.svg)](https://github.com/Eric-Lautanen/manager/actions/workflows/ci.yml)
[![Release](https://github.com/Eric-Lautanen/manager/actions/workflows/release.yml/badge.svg)](https://github.com/Eric-Lautanen/manager/actions/workflows/release.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-stable-orange.svg)](https://www.rust-lang.org/)
[![Dependencies](https://img.shields.io/badge/dependencies-none-brightgreen.svg)](Cargo.toml)
![Platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20Linux-lightgrey.svg)

A small, native, dependency-free system monitor and process manager. It reads live OS state,
draws its own window, and is available for Windows, macOS and Linux. No account, no telemetry,
no task database.

**Build status:** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`
and `cargo build --release` pass on all three platforms. Windows is the best-tested target;
macOS and Linux builds are still beta on hardware-dependent features. See [ROADMAP.md](ROADMAP.md).

## Screenshots

All screenshots come from the app's own headless `--render` mode at the default window size
(740×800 on a 1080p desktop), using scripted demo data so every pixel is reproducible.
Shortcuts are in [docs/KEYMAP.md](docs/KEYMAP.md).

**Processes — dark theme**

![Processes, dark theme](screenshots/manager-processes-dark.png)

**Processes — light theme**

![Processes, light theme](screenshots/manager-processes-light.png)

**Performance — dark theme**

![Performance, dark theme](screenshots/manager-performance-dark.png)

**Performance — light theme**

![Performance, light theme](screenshots/manager-performance-light.png)

**Connections — light theme**

![Connections, light theme](screenshots/manager-connections-light.png)

**Alerts — dark theme**

![Alerts, dark theme](screenshots/manager-alerts-dark.png)

## Build

```sh
cargo build --release
cargo test
```

MIT licensed. Releases are per-user installs with `SHA256SUMS`.
