# Accessibility — honest status

`manager` draws its own UI, so a screen reader does not get a native accessibility tree for the
process list. This is a known gap, not a hidden one.

## What works today

- The whole app is keyboard-driven: `/` filter, `↑`/`↓` selection, `Space` pause, `t` view mode,
  `]` sort, `w` explanation, `Delete` confirmation, `Ctrl+K` palette, `F1`/`F2` help/About,
  `Ctrl+Q` quit. Shortcuts are listed in the README and in the F1 overlay.
- The default theme follows the OS; `Ctrl+T` toggles light/dark. Heat shading is quiet and stays
  within one accent colour.
- Text is not the only signal for state: state names are written out, unavailable values show a
  reason, and destructive actions require typed confirmation.

## What is missing

- No screen-reader tree (UI Automation / NSAccessibility / AT-SPI) for the table.
- No documented high-contrast mode beyond the two palettes, no keyboard focus ring in the custom
  title bar yet, and no verified VoiceOver/NVDA behaviour.
- IME composition is limited to the filter and palette. Windows has no `WM_IME_*` composition,
  macOS no `NSTextInputClient`, and Linux XIM is preedit-nothing in the copied platform layer.

## Planned pass

Expose a table-shaped accessibility tree first (rows, columns, selection, state text), then add
focus rings and live announcement of alerts. Anything unverified on macOS/Linux stays labelled
as such in release notes until a human tries it with a real screen reader.
