# Editor findings (fresh-eyes review)

Reviewed at `ea6672b78ebdf168c55c42338df7cebbd4a6a6ae`. Nothing was changed in the editor repo.
Items marked **fix when copying** will be corrected in `manager`'s copy. Paths are relative to the
editor repo; line numbers refer to that commit.

## UI / input

| # | Location | What happens | Suggested fix | Severity |
|---|----------|--------------|---------------|----------|
| U1 | `src/app/mod.rs:1459-1536, 1574-1580, 2480-2491` | No focus context: while the find box is focused, document shortcuts still act on the document. | Thread a focus enum into key dispatch; route clipboard by focus. | Medium — fix in ours (search box + palette focus). |
| U2 | `src/platform/linux.rs:1502-1519`, `macos.rs:723-731` | Printables deliver both `KeyDown(Char)` and `Text`; Windows only `Text`. | One owner for printable input (prefer `Text`). | Medium — fix in our platform layer. |
| U3 | `src/platform/windows.rs:1063-1065, 1681-1711`; `linux.rs:1371-1394`; `macos.rs:692-710` | Whole framebuffer blit per paint; `set_clip` unused. | Add damage-region accumulator. | Medium (perf) — fix in ours. |
| U4 | `src/platform/linux.rs:1522-1569, 1681-1688`; `macos.rs:736-757` | Double-click maximize only works on Windows. | Add click counting and `toggle_maximize()` in X11/macOS. | Medium — fix when copying. |
| U5 | `src/ui/titlebar.rs:55-66, 409-444` | Title-bar buttons pointer-only; no focus ring or Enter/Space activation. | Add focus index and activation driven by the same layout rects. | Medium (a11y) — fix in ours. |
| U6 | `src/ui/titlebar.rs:76, 98-120, 145-158` | On narrow windows the "+" button can overlap window buttons. | Clamp or hide it. | Low — fix when copying. |
| U7 | `src/ui/cursor.rs:1-10` vs `src/ui/event.rs:54-60` | Uncompiled orphan with duplicate `CursorShape`. | Do not copy. | Low. |
| U8 | `assets/editor-fonts.bin`, `tools/gen_font.py`, `docs/PLAN.md:936` | Stale pre-rasterized font blob nobody reads. | Skip. | Low. |
| U9 | `src/gfx/canvas.rs:39, 50-59` | `width * height` unguarded: debug panic / release wrap and OOB indexing. | `checked_mul().expect(..)`. | Low — fix when copying. |
| U10 | `src/gfx/font/atlas.rs:40-48, 180-212`; `fallback.rs` | Glyph cache has no eviction; fallback tied to `platform::map_file` and OS font paths. | Bound cache; drop fallback. | Low–Medium — drop fallback. |
| U11 | `src/ui/keymap.rs:31-75, 93-157` | Help table and real dispatcher duplicate bindings. | Generate help from one dispatcher table. | Low — single source in ours. |
| U12 | `windows.rs:2053-2061`, `macos.rs:1475-1482`, `linux.rs:699-704`, `app/mod.rs:282, 452-455` | OS theme changes read only at startup; manual `Ctrl+T` permanently stops following OS. | Add live preference monitoring and an "auto" state. | Low–Medium — fix in Phase 1. |

Text input limits: Windows has no `WM_IME_*` composition handling, macOS no `NSTextInputClient`,
Linux XIM is preedit-nothing (`CROSS-PLATFORM-AUDIT.md:1367-1401`, `docs/PLAN.md:370-392`). Our
text entry is limited to search/palette, so document these limits rather than promise IME.

## Updater / packaging

| # | Location | What happens | Severity |
|---|----------|--------------|----------|
| P1 | `src/net.rs:213-223, 304-341` | busybox wget and `urlmon` have no timeout; a stalled fetch can hang. | Medium — fix when copying. |
| P2 | `src/net.rs:40-47, 200-241` | wget/busybox/python follow redirects off HTTPS to arbitrary hosts. | Medium (accepted risk) — keep pinned rungs. |
| P3 | `src/net.rs:13-14` vs `:188-223` | Docs say macOS `curl → python3`; code uses four rungs. | Low. |
| P4 | `src/update.rs:1206-1208` | `msiexec … .status()` unbounded; helper can hang. | Medium — fix when copying. |
| P5 | `src/update.rs:1222-1236, 1421-1425` | Exit codes 0/3010/1641 count as success even if the installed binary stamp never changed. | Medium — fix when copying. |
| P6 | `src/update.rs:721-745 → 1206-1208` | TOCTOU: verified MSI in `%TEMP%` can be swapped before install. | Medium — re-verify/private dir. |
| P7 | `src/update.rs:1375-1379, 1413-1415` | Install result written to payload fallback but read only from config dir. | Low. |
| P8 | `src/update.rs:346-350` | Manual-check failure logged as "offer declined". | Low. |
| P9 | `src/update.rs:491-512` | Non-numeric version tag segments ignored. | Low. |
| P10 | `src/update.rs:134-135, 149, 361, 389, ...` | Owner/repo hardcoded in about ten URLs. | Medium — centralize for `manager`. |
| P11 | `docs/PLAN.md:990-1039` | Stale transport description (PowerShell/certutil, batch `start`). | Low. |
| P12 | `CROSS-PLATFORM-AUDIT.md:729-747, 1589-1597` | No ARM artifacts; updater inert on Windows/Linux ARM. | Medium — decide in Phase 5. |
| P13 | `CROSS-PLATFORM-AUDIT.md:1043-1044` | `macos-latest` runner label moves. | Low — pin. |
| P14 | `CROSS-PLATFORM-AUDIT.md:633-650, 1589-1593` | `--uninstall` errors after partial cleanup; MSI calls it. | Medium — fix when copying. |
| P15 | `release.yml:165-169` | `sha256sum editor-v*` wildcard could pick up `SHA256SUMS` on a re-run. | Low — filter in ours. |
| P16 | `src/update.rs:2359-2459` | WiX contract tests are `.wxs` substring assertions. | Low. |
| P17 | `src/update.rs:1838-1852` | macOS ask-install gated on host target, not cross-check cfg. | Low. |

Worth copying: in-process `urlmon` download on Windows, curl redirect pinning, checksum gate
before execution, staged self-copy helper with approval/cancel tokens
(`update.rs:973-1056, 1163-1238`), same-parent macOS swap with rollback
(`update.rs:1595-1663`), log rotation, payload-age guard. The editor has **no** `--selftest`
and no `--render` golden CI at this commit — we implement both ourselves in Phase 1.
