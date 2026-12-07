# Editor inventory

Read of `Eric-Lautanen/editor` at commit `ea6672b78ebdf168c55c42338df7cebbd4a6a6ae`
(2026-11-01). The clone is `tmp/editor` inside this project and is deleted once reusable files
have been copied. Sharing mechanism: copy, with the upstream commit hash in each copied file's
header (see `docs/DECISIONS.md`). Line numbers refer to that commit.

## Reusable units

| Unit | Lines | API / role | Dependencies | Plan |
|------|-------:|------------|--------------|------|
| `src/gfx/color.rs` | 24 | `Color`, `rgb`/`rgba`/`hex`/`pack` | none | Copy as-is. |
| `src/gfx/geom.rs` | 28 | `Point`, `Rect` | none | Copy as-is. |
| `src/gfx/canvas.rs` | 342 | `Canvas`, `fill_rect`, `fill_rounded_rect`, `draw_glyph`, `draw_text`, `to_ppm` | `color`, `font`, `geom`; strip `crate::mem` test hooks | Copy; add damage rects via `set_clip`. Fix unchecked `width*height` (findings U9). |
| `src/gfx/font/mod.rs` | 112 | `FontStyle`, `Glyph`, `Metrics` | none | Copy. |
| `src/gfx/font/{atlas,ttf,colr,shapes}.rs` | 448 + 1694 + 1558 + 996 | FontSystem, TTF parser/rasterizer, COLR, procedural fallback glyphs | each other, std only | Copy as a set. Fonts are embedded TTFs in `atlas.rs:23-29`; `assets/editor-fonts.bin` is stale. |
| `src/gfx/font/fallback.rs` | 778 | OS font fallback | `crate::platform::map_file`, `fc-match`, OS font paths | Skip initially. |
| `src/gfx/icon.rs` | 147 | `argb32()` | `color` | Copy for the window icon. |
| `src/ui/titlebar.rs` | 591 | `HEIGHT`, `TitleHit`, `layout`, `paint`, `hit_test` | `gfx`, `layout::theme` | Copy and extend with keyboard focus, always-on-top pin and pause control. |
| `src/ui/event.rs` | 163 | `Key`, `Modifiers`, `Event`, `CursorShape` | none | Copy as shared event vocabulary; add focus context and meta key. |
| `src/ui/keymap.rs` | 243 | Binding help table | `ui::event` | Copy as help data only; one dispatcher is source of truth. |
| `src/ui/{overlay,menu,scroll}.rs` | 144 + 270 + 595 | Panel chrome, popup menu, scroll math | `gfx`, `theme`; `scroll` has none | Copy. Do not copy orphan `ui/cursor.rs` (duplicate enum). |
| `src/layout/theme.rs` | 65 | `Theme`, `light()`, `dark()` | `color` | Copy as seed theme. |
| `src/layout/display_list.rs` | 135 | `DrawOp`, `DisplayList`, `Bands` | `gfx` | Copy for paint culling. |
| `src/platform/{mod,windows,linux,macos,install}.rs` | 23K + 125K + 79K + 58K + | Window, input, blit, clipboard, dialogs, install | per-OS FFI | Mine per backend; app-specific event handling must be replaced with ours. |
| `src/net.rs` | 27K | HTTPS via OS tooling, host allowlist, redirect pinning | std + OS tools | Copy and parameterize hosts/User-Agent. |
| `src/update.rs` (SHA-256 at `:797-928`) | 110K | Update check/verify/stage/install, SHA-256 | `net`, platform shims | Copy selectively; parameterize repo name and asset prefixes. |
| `.github/workflows/*`, `packaging/**`, `build.rs` | — | CI, packaging, Windows resource | — | Adapt names and identifiers in Phase 5. |

## Rendering and window pipeline

`Canvas` is a row-major `Vec<u32>` (`0xAARRGGBB`), top-down, whole-framebuffer blit per paint.
Presentation: `StretchDIBits` (Windows `windows.rs:1681-1711`), `XPutImage` (Linux
`linux.rs:1251-1270`), `CGContextDrawImage` (macOS `macos.rs:629-678`). No damage rects today;
`Canvas::set_clip` exists (`canvas.rs:62-74`) but is unused by the platform. Fonts are embedded
TTFs rasterized on demand with a cache (`gfx/font/atlas.rs:21-38, 180-212`). `build.rs` is
Windows-only metadata, not fonts. Platform talks to the app through `Host` and `Handler` traits
(`platform/mod.rs:112-189`), which are generic enough for our app.

## Custom title bar and keyboard

`titlebar.rs` is pure layout/paint/hit-testing emitting intents. Drag/double-click maximize work
on Windows via `HTCAPTION` + `DefWindowProc` (`windows.rs:1713-1726, 1808-1858`); X11/macOS drag
manually but lack double-click maximize. No keyboard focus path on title-bar buttons
(`titlebar.rs:409-444`) — fix in our copy. Neutral events separate `KeyDown` from `Text`
(`ui/event.rs:82-87`); Windows sends printables only as `Text`, Linux/macOS send both —
double-insert trap. See `docs/EDITOR_FINDINGS.md`.
