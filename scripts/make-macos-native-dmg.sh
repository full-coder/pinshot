#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP="$ROOT/src-macos/target/release/PinShot.app"
DMG="$ROOT/src-macos/target/release/PinShot_0.1.0_native.dmg"

if [ ! -d "$APP" ]; then
  "$ROOT/scripts/build-macos-native.sh"
fi

rm -f "$DMG"
hdiutil create -volname "PinShot" -srcfolder "$APP" -ov -format UDZO "$DMG" >/dev/null
echo "built: $DMG"
