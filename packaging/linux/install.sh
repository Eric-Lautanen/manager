#!/usr/bin/env bash
# Per-user install. No sudo, no system paths, no scripts from the network.
set -euo pipefail

BIN="${1:-./target/release/manager}"
PREFIX="${XDG_DATA_HOME:-$HOME/.local}"
BINDIR="$HOME/.local/bin"
APPDIR="$PREFIX/applications"
DESKTOP="$APPDIR/manager.desktop"

if [ "${1:-}" = "--uninstall" ]; then
  rm -f "$BINDIR/manager" "$DESKTOP"
  echo "manager uninstalled from $BINDIR"
  exit 0
fi

[ -x "$BIN" ] || { echo "build first: cargo build --release" >&2; exit 1; }
mkdir -p "$BINDIR" "$APPDIR"
cp "$BIN" "$BINDIR/manager"
chmod +x "$BINDIR/manager"
cat > "$DESKTOP" <<EOF
[Desktop Entry]
Type=Application
Name=manager
Comment=System monitor and process manager
Exec=$BINDIR/manager
Terminal=false
Categories=System;Monitor;
EOF
echo "installed to $BINDIR/manager"
