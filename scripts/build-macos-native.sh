#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP="$ROOT/src-macos/target/release/PinShot.app"
export PATH="$HOME/.cargo/bin:$PATH"
# Shown in Settings so a stale build is obvious at a glance.
export PINSHOT_BUILD_STAMP="$(date '+%Y-%m-%d %H:%M')"

cargo build --manifest-path "$ROOT/src-macos/Cargo.toml" --release

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$ROOT/src-macos/target/release/pinshot-macos" "$APP/Contents/MacOS/PinShot"
cp "$ROOT/src-macos/Info.plist" "$APP/Contents/Info.plist"
cp "$ROOT/src-tauri/icons/icon.icns" "$APP/Contents/Resources/icon.icns"
chmod +x "$APP/Contents/MacOS/PinShot"

# A stable signing identity is what lets macOS keep the Screen Recording grant across
# rebuilds: ad-hoc signatures change their cdhash every build, so TCC forgets the app and
# keeps asking. Override with PINSHOT_SIGN_IDENTITY when a different certificate is wanted.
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
