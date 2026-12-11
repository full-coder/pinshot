#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP="$ROOT/src-cpui/target/release/PinShot CPUI.app"
export PATH="$HOME/.cargo/bin:$PATH"

cargo build --release --manifest-path "$ROOT/src-cpui/Cargo.toml"

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$ROOT/src-cpui/target/release/pinshot-cpui" "$APP/Contents/MacOS/pinshot-cpui"
cp "$ROOT/src-cpui/Info.plist" "$APP/Contents/Info.plist"
cp "$ROOT/src-tauri/icons/icon.icns" "$APP/Contents/Resources/icon.icns"
chmod +x "$APP/Contents/MacOS/pinshot-cpui"

IDENTITY="${PINSHOT_SIGN_IDENTITY:-}"
if [ -z "$IDENTITY" ] && security find-identity -v -p codesigning 2>/dev/null | grep -q '"OpenCodeGo Dev"'; then
  IDENTITY="OpenCodeGo Dev"
fi
if [ -n "$IDENTITY" ]; then
  codesign --force --deep --sign "$IDENTITY" "$APP"
else
  codesign --force --deep --sign - "$APP"
fi

echo "built: $APP"
