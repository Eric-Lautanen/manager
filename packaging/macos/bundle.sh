#!/usr/bin/env bash
# Assemble an unsigned .app bundle on a macOS runner. No notarisation, no admin rights.
set -euo pipefail

BIN="${1:-./target/release/manager}"
OUT="${2:-manager-macos.zip}"
[ -x "$BIN" ] || { echo "build first: cargo build --release" >&2; exit 1; }

ROOT="$(mktemp -d)"
APP="$ROOT/manager.app"
mkdir -p "$APP/Contents/MacOS"
cp "$BIN" "$APP/Contents/MacOS/manager"
chmod +x "$APP/Contents/MacOS/manager"
cat > "$APP/Contents/Info.plist" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>manager</string>
  <key>CFBundleIdentifier</key><string>local.manager</string>
  <key>CFBundleExecutable</key><string>manager</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>0.1.0</string>
</dict></plist>
EOF
(cd "$ROOT" && ditto -c -k --sequesterRsrc --keepParent manager.app "$OLDPWD/$OUT")
rm -rf "$ROOT"
echo "wrote $OUT (unsigned; right-click Open on first launch)"
