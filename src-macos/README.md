# PinShot macOS shell (AppKit)

Native replacement for the macOS Tauri shell. Windows keeps `src-tauri` unchanged.

## Current scope

- Accessory app with menu-bar menu, configurable global capture/pin hotkeys.
- One borderless AppKit window per display with the frozen frame.
- Selection plus rect / ellipse / arrow / pen / marker / mosaic / text / counter.
- Colour, width, text-size controls, undo/redo, move/delete with the select tool.
- Copy, save (folder picker), native pin windows, native long-image capture.
- Native settings and history windows, including copy / pin / delete / OCR.
- Shared `pinshot-*` capture, export, history, pin and OCR crates.

Still intentionally deferred: the magnifier overlay, scroll-capture progress HUD, Windows
ports of native UI details, signed notarization and the final release-bundle rename.

## Build

```bash
./scripts/build-macos-native.sh
open -n src-macos/target/release/PinShot.app
```

Install over the Tauri build:

```bash
./scripts/install-macos-native.sh
```

Make a DMG:

```bash
./scripts/make-macos-native-dmg.sh
```

Output folder for `build-macos-native.sh` is
`src-macos/target/release/PinShot.app`. The bundle uses the same id as the
released macOS app, so installing it replaces the Tauri build.
