# PinShot · CPUI shell

A second native macOS shell for PinShot, drawn entirely on the CPU with
[CPUI](https://github.com/DEEIX-AI/cpui) instead of a WebView. It mirrors the WebView UI
(`src/*.tsx`, `src/styles.css`) rather than inventing a new look.

## Why

The Tauri shell is fast enough but depends on WebKit; the AppKit shell (`src-macos`) hand-draws
everything and still needs plenty of parity work. CPUI is an immediate-mode, CPU-rendered,
Apache-2.0 toolkit with widgets, text shaping, IME and multi-window support. This shell checks
whether that is a better long-term UI layer.

## Layout

| File | Contents |
| --- | --- |
| `main.rs` | window dispatch (overlay per display, pins, settings, history, long image), command channel, capture and export plumbing |
| `overlay.rs` | frozen frame, dim mask, selection/handles/size label, two-row toolbar, magnifier, inline text field, input handling |
| `theme.rs` | colours and metrics copied from `src/styles.css` |
| `scene.rs` | annotation model shared with `src-macos` |
| `export.rs` | CPU rasterization of the cropped frame + annotations into a PNG (`cpui-render` offscreen) |
| `pins.rs` | pinned-image windows: drag, wheel zoom around the pointer, hover ×, context menu |
| `settings.rs` | light card page: language, dim, magnifier, keep-warm, save dir, history limits, shortcuts (recordable) |
| `history.rs` | light page with the thumbnail card grid, copy/OCR/favourite/delete/prune/clear |
| `hud.rs` | floating “scrolling capture” panel (Enter/Finish, Esc/Cancel) |
| `long.rs` | long-image result: preview + dark footer with the skipped-frame note and copy/save/close |
| `platform.rs` | menu-bar item, global shortcuts (suspendable while recording), screen-recording permission, save panel, clipboard, launch-at-login |

## Parity notes

- Toolbar: panel `rgba(28,28,30,0.92)`, radius 10, border `rgba(255,255,255,0.14)`, padding 6,
  row gap 4; tools 26px high (gap 2), actions 28px (gap 4), dividers 1×18 with 2px margins;
  active tool `rgba(232,69,44,0.14)` + 1px accent border; Copy is accent-filled.
- Options row: only for non-select tools; 16px swatches with a 2px accent ring on the current
  colour; `粗细 / 粒度 / 字号` label, − value + (22px buttons, 2px gaps).
- Selection: 1px accent border, 8 white handles with accent outlines (7px grab zones, 2pt
  minimum during resize), size label translated above the region.
- Magnifier: only while no region is committed; 132×99, nearest-neighbour, white 35% frame,
  accent crosshair, 18px readout with `x, y #RRGGBB` and the drag size, colour swatch.
- Text: transparent field with a black 1px and white 2px double ring, the picked colour and
  text size, IME preedit shown in a lighter tone, Enter commits, Esc cancels, clicking away
  commits, double-clicking a label with the select tool reopens it.
- Pins: `#16161a` background, contain-fit image, hover-only round ×, wheel zoom keeps the
  point under the cursor, `100%` label fading after 1.4 s, context menu “复制图片到剪贴板 /
  关闭贴图”, double-click closes.
- Settings/history/long image follow the web pages' light cards and dark footer.

## Build

```sh
cargo run --release --manifest-path src-cpui/Cargo.toml
```

Not yet tested at runtime; only `cargo check`, `cargo clippy -D warnings` and the unit tests
(`scene`, `overlay` layout, `export` offscreen render, shortcut mapping) have been run.

## Known gaps

- Scrolling capture still uses the timed `CGDisplayCreateImage` grab loop; on this machine a
  grab takes 300–800 ms, so fast scrolling leaves no overlap. The real fix is ScreenCaptureKit,
  independent of the UI toolkit.
- Text editing keeps the caret at the end (the web field supports caret placement/selection).
- The overlay window is a normal window with `always_on_top`; the AppKit shell uses a
  non-activating panel at level 1000. Whether CPUI's window level is high enough needs a runtime
  check.
- Accessibility labels and keyboard-only navigation are minimal.
