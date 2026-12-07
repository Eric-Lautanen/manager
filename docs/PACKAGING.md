# Packaging (per-user, no admin)

Release tags publish one artifact per OS plus `SHA256SUMS`. Verifying a download:

```sh
sha256sum -c SHA256SUMS          # Linux/macOS
Get-FileHash manager-*.zip -Algorithm SHA256   # Windows
```

## Windows

`packaging/windows/install.ps1` copies `manager.exe` to `%LOCALAPPDATA%\Programs\manager` and
creates a desktop shortcut. No admin prompt. `--uninstall` removes both.

## Linux

`packaging/linux/install.sh` copies the binary to `~/.local/bin` and writes a `.desktop` entry
under `$XDG_DATA_HOME/applications`. No sudo. `--uninstall` removes both. glibc builds are
preferred because the X11 backend links libX11 dynamically; musl needs a different approach.

## macOS

`packaging/macos/bundle.sh` assembles an unsigned `.app` with `ditto`. Right-click Open is needed
on first launch until the app is signed and notarised. CI builds universal slices with `lipo`
when Apple tooling is available; a local script builds only the host architecture.

## Auto-updater

Not wired yet. Doing it properly needs the release pipeline, an OS-specific HTTPS helper
(no TLS in std), consent UI and staged installer launch. The editor's `net.rs`/`update.rs` are the
reference implementation in `tmp/editor`; copying them is Phase 5 follow-up work, not something to
fake with an unverified download. Until then, upgrades are manual and checksum-verified.

## Unverified on CI runners

Custom title-bar feel on real window managers, IME, Retina/DPI scaling, notification visibility,
GPU/sensors, >64 logical CPUs, hybrid CPUs, containers and heavy memory pressure. Early macOS and
Linux builds are beta until a human tries them.
