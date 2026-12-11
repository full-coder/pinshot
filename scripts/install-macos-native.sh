#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP="$ROOT/src-macos/target/release/PinShot.app"

if [ ! -d "$APP" ]; then
  "$ROOT/scripts/build-macos-native.sh"
fi

if [ -d "/Applications/PinShot.app" ]; then
  if command -v trash-rm >/dev/null 2>&1; then
    trash-rm "/Applications/PinShot.app" >/dev/null
  else
    rm -rf "/Applications/PinShot.app"
  fi
fi

/usr/bin/ditto "$APP" "/Applications/PinShot.app"
echo "installed: /Applications/PinShot.app"
echo "run: open -a PinShot"
