//! PinShot on CPUI: the CPU-rendered shell that mirrors the WebView UI.
//!
//! Windows: one overlay per display, one per pinned image, plus settings, history and the
//! long-image result. A menu-bar item and the global shortcuts feed commands in; capture,
//! export and the store stay in the shared `pinshot-*` crates.

mod export;
mod history;
mod hud;
mod locale;
mod long;
mod overlay;
mod pins;
mod platform;
mod scene;
mod settings;
mod stitch_fallback;
mod theme;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use cpui::{App, AppControl, Options, Ui, Waker, Window};
use pinshot_app::Session;
use pinshot_core::Image;
use scene::{RectF, Scene};

use overlay::{BarAction, OverlayState, TAG_BASE};
use pins::PinState;

/// Mirrors an export into local history. Failures are never fatal: losing a history row
/// must not cost the user their screenshot. Thumbnails are prepared here so opening the
/// history window reads small cached files instead of decoding a full-size PNG per card.
fn record_history(png: &[u8], width: u32, height: u32, scale: f32, kind: &str) {
    if png.is_empty() {
        return;
    }
    let directory = pinshot_core::config::data_dir().join("history");
    let Ok(mut store) = pinshot_store::Store::open(&directory) else {
        return;
    };
    let export = pinshot_app::Export {
        path: None,
        width,
        height,
        png: Arc::from(png),
        copied_to_clipboard: false,
    };
    let Ok(id) = pinshot_app::record(&mut store, &export, kind, scale) else {
        return;
    };
    let cache = directory.join("thumbs").join(format!("{id}.png"));
    if cache.exists() {
        return;
    }
    if let Ok(thumb) = pinshot_app::thumbnail(png, 320) {
        if let Some(parent) = cache.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(cache, thumb);
    }
}

pub enum Command {
    Capture,
    PinLast,
    ShowSettings,
    ShowHistory,
    Quit,
    Captured(Box<Session>),
    Exported {
        action: BarAction,
        png: Vec<u8>,
        width: u32,
        height: u32,
        scale: f32,
        origin: (f32, f32),
    },
    OpenPin {
        image: Arc<Image>,
        png: Arc<Vec<u8>>,
        size: (f32, f32),
        at: (f32, f32),
    },
    CloseOverlays,
    ScrollCancelled,
    StartScroll {
        monitor: pinshot_core::Monitor,
        area: RectF,
        scale: f32,
        origin: (f32, f32),
    },
    LongReady {
        png: Vec<u8>,
        width: u32,
        height: u32,
        skipped: u32,
    },
    Failure(String),
}

/// Gives a widget button the hand cursor it is missing by default and reports clicks.
pub(crate) fn hand_cursor(
    ui: &mut cpui::Ui<'_>,
    build: impl FnOnce(&mut cpui::Ui<'_>) -> cpui::Response,
) -> bool {
    let response = build(ui);
    if response.hovered() {
        platform::debug_cursor("hand_cursor", "hovered -> hand");
        ui.set_cursor(cpui::CursorIcon::Pointer);
        platform::hand_cursor_now();
    }
    response.clicked()
}

struct Shell {
    tx: Sender<Command>,
    rx: Receiver<Command>,
    waker: Option<Waker>,
    installed: bool,
    autotested: bool,
    config: pinshot_core::Config,
    overlays: HashMap<u32, OverlayState>,
    overlay_windows: HashMap<Window, u32>,
    pins: Vec<Option<PinState>>,
    pin_windows: HashMap<Window, usize>,
    settings: Option<settings::SettingsState>,
    history: Option<history::HistoryState>,
    settings_window: Option<Window>,
    history_window: Option<Window>,
    hud: Option<hud::HudState>,
    hud_window: Option<Window>,
    long: Option<long::LongState>,
    long_window: Option<Window>,
}

impl Shell {
    fn new() -> Self {
        let (tx, rx) = channel();
        let (config, _) = pinshot_core::Config::load();
        Self {
            tx,
            rx,
            waker: None,
            installed: false,
            autotested: false,
            config,
            overlays: HashMap::new(),
            overlay_windows: HashMap::new(),
            pins: Vec::new(),
            pin_windows: HashMap::new(),
            settings: None,
            history: None,
            settings_window: None,
            history_window: None,
            hud: None,
            hud_window: None,
            long: None,
            long_window: None,
        }
    }

    fn send(&self, command: Command) {
        let _ = self.tx.send(command);
        if let Some(waker) = &self.waker {
            waker.wake();
        }
    }

    fn start_capture(&self) {
        platform::unregister_scroll_keys();
        let sender = self.tx.clone();
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let command = match platform::capture_session() {
                Ok(session) => Command::Captured(Box::new(session)),
                Err(error) => Command::Failure(error),
            };
            let _ = sender.send(command);
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn start_export(
        &self,
        source: Arc<Image>,
        monitor_size: (f32, f32),
        scene: Scene,
        draft: Option<scene::Shape>,
        area: RectF,
        scale: f32,
        origin: (f32, f32),
        action: BarAction,
    ) {
        let sender = self.tx.clone();
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let command =
                match export::render(&source, monitor_size, &scene, draft.as_ref(), area, scale) {
                    Some(png) => {
                        let width = (area.w * scale as f64).round().max(1.0) as u32;
                        let height = (area.h * scale as f64).round().max(1.0) as u32;
                        Command::Exported {
                            action,
                            png,
                            width,
                            height,
                            scale,
                            origin,
                        }
                    }
                    None => Command::Failure("无法导出截图".to_string()),
                };
            let _ = sender.send(command);
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    }

    fn start_scroll(
        &mut self,
        app: &mut AppControl<'_>,
        monitor: pinshot_core::Monitor,
        area: RectF,
        _scale: f32,
        _origin: (f32, f32),
    ) {
        let hud_width = 430.0;
        let hud_x = monitor.bounds.x as f32 + (monitor.bounds.w as f32 - hud_width) / 2.0;
        let hud_y = monitor.bounds.y as f32 + 8.0;
        let finish = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        platform::unregister_scroll_keys();
        platform::register_scroll_keys(finish.clone(), cancel.clone());
        let window = Window::named("hud");
        self.hud_window = Some(window);
        self.hud = Some(hud::HudState {
            finish: finish.clone(),
            cancel: cancel.clone(),
            action: None,
        });
        app.open_window(
            window,
            Options::new("PinShot")
                .size(hud_width, 104.0)
                .position(hud_x, hud_y)
                .resizable(false)
                .decorations(false)
                .transparent(true)
                .always_on_top(true)
                .skip_taskbar(true)
                .focused(true),
        );
        platform::activate();

        let sender = self.tx.clone();
        let waker = self.waker.clone();
        let area = pinshot_core::Rect::new(
            area.x.round() as i32,
            area.y.round() as i32,
            area.w.round().max(1.0) as u32,
            area.h.round().max(1.0) as u32,
        );
        std::thread::spawn(move || {
            let backend = pinshot_capture::system();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
            let mut frames = Vec::new();
            // Keep a frame only after the page moved by about half a viewport, so a long
            // scroll still fits the frame budget while consecutive frames keep 50% overlap
            // for the stitcher.
            let min_shift = (area.h / 2) as usize;
            while std::time::Instant::now() < deadline && frames.len() < 60 {
                if finish.load(Ordering::SeqCst) || cancel.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(frame) = backend.grab_rect(&monitor, area) {
                    if !frame.rgba.is_empty() && !same_frame(frames.last(), &frame) {
                        let moved = match frames.last() {
                            None => true,
                            Some(last) => {
                                match stitch_fallback::pair_offset(last, &frame, 16)
                                    .or_else(|| stitch_fallback::pair_offset(&frame, last, 16))
                                {
                                    Some(shift) => shift >= min_shift,
                                    // Cannot tell (animation, blur): keep it rather than lose content.
                                    None => true,
                                }
                            }
                        };
                        if moved {
                            frames.push(frame);
                        }
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(70));
            }
            // The hotkey manager is thread-local to the UI thread; unregister on the
            // UI thread in the command handlers instead.
            let command = if cancel.load(Ordering::SeqCst) {
                Command::ScrollCancelled
            } else {
                match stitch_frames(frames) {
                    Ok((png, width, height)) => Command::LongReady {
                        png,
                        width,
                        height,
                        skipped: 0,
                    },
                    Err(error) => Command::Failure(error),
                }
            };
            eprintln!(
                "debug: scroll command ready: {}",
                matches!(command, Command::LongReady { .. })
            );
            let _ = sender.send(command);
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    }

    fn pin_latest(&self) {
        let directory = pinshot_core::config::data_dir().join("history");
        let Ok(store) = pinshot_store::Store::open(&directory) else {
            return;
        };
        let Ok(items) = store.recent(1) else { return };
        let Some(item) = items.first() else { return };
        let Some(hash) = item.blob_hash.as_ref() else {
            return;
        };
        let Ok(png) = store.read_blob(hash) else {
            return;
        };
        let Ok(image) = pinshot_app::decode_png(&png) else {
            return;
        };
        let scale = if item.scale > 0.0 { item.scale } else { 1.0 };
        let size = (image.width as f32 / scale, image.height as f32 / scale);
        self.send(Command::OpenPin {
            image: Arc::new(image),
            png: Arc::new(png),
            size,
            at: (80.0, 120.0),
        });
    }

    fn open_overlays(&mut self, app: &mut AppControl<'_>, session: Session) {
        let (config, _) = pinshot_core::Config::load();
        self.config = config.clone();
        for (index, monitor) in session.monitors().iter().enumerate() {
            let Some(frame) = session.frame_arc(index) else {
                continue;
            };
            let window = Window::named(("overlay", index));
            let size = (monitor.bounds.w as f32, monitor.bounds.h as f32);
            let tag = TAG_BASE + index as u32;
            let state = OverlayState::new(
                window,
                tag,
                monitor.clone(),
                frame,
                size,
                monitor.scale,
                &config,
            );
            let mut state = state;
            if index == 0 && std::env::var_os("PINSHOT_CPUI_DEMO_SELECT").is_some() {
                demo_overlay(&mut state);
                if std::env::var_os("PINSHOT_CPUI_AUTOSCROLL").is_some() {
                    if let Some(selection) = state.selection {
                        self.send(Command::StartScroll {
                            monitor: monitor.clone(),
                            area: selection,
                            scale: monitor.scale,
                            origin: (
                                monitor.bounds.x as f32 + selection.x as f32,
                                monitor.bounds.y as f32 + selection.y as f32,
                            ),
                        });
                        self.send(Command::CloseOverlays);
                    }
                }
            }
            self.overlays.insert(tag, state);
            self.overlay_windows.insert(window, tag);
            let options = Options::new("PinShot")
                .size(size.0, size.1)
                .position(monitor.bounds.x as f32, monitor.bounds.y as f32)
                .resizable(false)
                .decorations(false)
                .transparent(true)
                .always_on_top(true)
                .skip_taskbar(true)
                .focused(index == 0);
            app.open_window(window, options);
        }
        platform::remember_frontmost();
        platform::activate();
    }

    fn close_overlays(&mut self, app: &mut AppControl<'_>) {
        // Do not touch the scroll keys here: starting a scroll capture sends StartScroll
        // immediately followed by CloseOverlays, and the Enter/Escape keys registered by
        // the former must stay alive. They are removed when the HUD closes or the grab
        // thread finishes.
        for window in self.overlay_windows.keys().copied().collect::<Vec<_>>() {
            app.close_window(window);
        }
        self.overlay_windows.clear();
        self.overlays.clear();
        platform::set_hand_target(false);
        platform::restore_frontmost();
    }

    fn open_pin(
        &mut self,
        app: &mut AppControl<'_>,
        image: Arc<Image>,
        png: Arc<Vec<u8>>,
        size: (f32, f32),
        at: (f32, f32),
    ) {
        let index = self
            .pins
            .iter()
            .position(Option::is_none)
            .unwrap_or(self.pins.len());
        let window = Window::named(("pin", index));
        let tag = crate::pins::TAG_PIN_BASE + index as u32;
        let options = Options::new("PinShot")
            .size(size.0, size.1)
            .position(at.0, at.1)
            .resizable(false)
            .decorations(false)
            .always_on_top(true)
            .skip_taskbar(true);
        app.open_window(window, options);
        app.focus_window(window);
        platform::activate();
        let state = PinState::new(window, tag, image, png, size);
        if index == self.pins.len() {
            self.pins.push(Some(state));
        } else {
            self.pins[index] = Some(state);
        }
        self.pin_windows.insert(window, index);
    }
}

impl App for Shell {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let window = ui.window();
        if window == Window::MAIN {
            return;
        }
        if let Some(tag) = self.overlay_windows.get(&window).copied() {
            let mut action = None;
            let mut snapshot = None;
            if let Some(state) = self.overlays.get_mut(&tag) {
                action = state.ui(ui);
                if action.is_some() {
                    snapshot = Some(OverlaySnapshot::of(state));
                }
            }
            if let (Some(snapshot), Some(action)) = (snapshot, action) {
                self.overlay_action_state(&snapshot, action);
                ui.close_window();
            }
            return;
        }
        if let Some(index) = self.pin_windows.get(&window).copied() {
            if let Some(Some(pin)) = self.pins.get_mut(index) {
                match pin.ui(ui) {
                    pins::PinAction::Copy => {
                        let _ = platform::copy_png(&pin.png);
                    }
                    pins::PinAction::Close => {
                        ui.close_window();
                    }
                    pins::PinAction::None => {}
                }
            }
            return;
        }
        if self.settings_window == Some(window) {
            if let Some(state) = self.settings.as_mut() {
                state.ui(ui);
            }
            return;
        }
        if self.history_window == Some(window) {
            if let Some(state) = self.history.as_mut() {
                state.ui(ui);
            }
            return;
        }
        if self.hud_window == Some(window) {
            let mut action = None;
            if let Some(state) = self.hud.as_mut() {
                state.ui(ui);
                action = state.action;
            }
            if let Some(action) = action {
                if let Some(state) = self.hud.as_ref() {
                    match action {
                        hud::HudAction::Finish => state.finish.store(true, Ordering::SeqCst),
                        hud::HudAction::Cancel => state.cancel.store(true, Ordering::SeqCst),
                    }
                }
                ui.close_window();
            }
            return;
        }
        if self.long_window == Some(window) {
            let mut action = long::LongAction::None;
            if let Some(state) = self.long.as_mut() {
                state.ui(ui);
                action = state.action;
                state.action = long::LongAction::None;
            }
            match action {
                long::LongAction::Copy => {
                    if let Some(state) = self.long.as_ref() {
                        let _ = platform::copy_png(&state.png);
                    }
                    ui.close_window();
                }
                long::LongAction::Save => {
                    let done = if let Some(state) = self.long.as_ref() {
                        match platform::save_png(&state.png) {
                            Some(Ok(_)) => true,
                            Some(Err(error)) => {
                                platform::alert(&error);
                                true
                            }
                            None => false,
                        }
                    } else {
                        false
                    };
                    if done {
                        ui.close_window();
                    }
                }
                long::LongAction::Close => ui.close_window(),
                long::LongAction::None => {}
            }
        }
    }

    fn paint(&mut self, tag: u32, frame: &mut cpui_render::Frame<'_>, area: cpui::Rect) {
        if let Some(state) = self.overlays.get(&tag) {
            state.paint(frame, area);
            return;
        }
        if tag == crate::long::TAG_LONG {
            if let Some(state) = self.long.as_ref() {
                state.paint(frame);
            }
            return;
        }
        if (crate::pins::TAG_PIN_BASE..crate::long::TAG_LONG).contains(&tag) {
            let index = (tag - crate::pins::TAG_PIN_BASE) as usize;
            if let Some(Some(pin)) = self.pins.get(index) {
                pin.paint(frame);
            }
        }
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        if !self.installed {
            self.installed = true;
            self.waker = Some(app.waker());
            platform::install(self.tx.clone(), app.waker());
        }
        if !self.autotested
            && (std::env::var_os("PINSHOT_CPUI_AUTOCAPTURE").is_some()
                || std::path::Path::new("/tmp/pinshot-cpui-autocapture").exists())
        {
            self.autotested = true;
            let _ = std::fs::remove_file("/tmp/pinshot-cpui-autocapture");
            self.send(Command::Capture);
        }
        while let Ok(command) = self.rx.try_recv() {
            match command {
                Command::Capture => self.start_capture(),
                Command::PinLast => self.pin_latest(),
                Command::ShowSettings => {
                    let window = Window::named("settings");
                    self.settings_window = Some(window);
                    if self.settings.is_none() {
                        self.settings = Some(settings::SettingsState::new());
                    }
                    app.open_window(
                        window,
                        Options::new(locale::tr("设置", "Settings"))
                            .size(660.0, 720.0)
                            .resizable(true),
                    );
                    app.focus_window(window);
                    platform::activate();
                }
                Command::ShowHistory => {
                    let window = Window::named("history");
                    self.history_window = Some(window);
                    self.history = Some(history::HistoryState::new());
                    app.open_window(
                        window,
                        Options::new(locale::tr("历史记录", "History"))
                            .size(760.0, 640.0)
                            .resizable(true),
                    );
                    app.focus_window(window);
                    platform::activate();
                }
                Command::Quit => app.quit(),
                Command::Captured(session) => self.open_overlays(app, *session),
                Command::CloseOverlays => self.close_overlays(app),
                Command::ScrollCancelled => {
                    platform::unregister_scroll_keys();
                    if let Some(window) = self.hud_window.take() {
                        app.close_window(window);
                    }
                    self.hud = None;
                    platform::restore_frontmost();
                }
                Command::StartScroll {
                    monitor,
                    area,
                    scale,
                    origin,
                } => self.start_scroll(app, monitor, area, scale, origin),
                Command::LongReady {
                    png,
                    width,
                    height,
                    skipped,
                } => {
                    platform::unregister_scroll_keys();
                    let history_png = Arc::from(png.as_slice());
                    std::thread::spawn(move || {
                        record_history(&history_png, width, height, 1.0, "scroll");
                    });
                    if let Some(window) = self.hud_window.take() {
                        app.close_window(window);
                    }
                    self.hud = None;
                    if let Ok(image) = pinshot_app::decode_png(&png) {
                        let window = Window::named("long");
                        self.long_window = Some(window);
                        self.long = Some(long::LongState {
                            image: Arc::new(image),
                            png: Arc::new(png),
                            skipped,
                            action: long::LongAction::None,
                        });
                        let size = (width as f32, height as f32);
                        app.open_window(
                            window,
                            Options::new(locale::tr("PinShot 长图", "PinShot Long Image"))
                                .size(size.0.clamp(480.0, 1100.0), size.1.clamp(360.0, 820.0))
                                .resizable(true),
                        );
                        app.focus_window(window);
                        platform::activate();
                    }
                }
                Command::Exported {
                    action,
                    png,
                    width,
                    height,
                    scale,
                    origin,
                } => {
                    let history_png = Arc::from(png.as_slice());
                    std::thread::spawn(move || {
                        record_history(&history_png, width, height, scale, "snip");
                    });
                    match action {
                        BarAction::Copy => {
                            let _ = platform::copy_png(&png);
                        }
                        BarAction::Save => {
                            if let Some(Err(error)) = platform::save_png(&png) {
                                self.send(Command::Failure(error));
                            }
                        }
                        BarAction::Pin => {
                            if let Ok(image) = pinshot_app::decode_png(&png) {
                                self.open_pin(
                                    app,
                                    Arc::new(image),
                                    Arc::new(png),
                                    (width as f32 / scale, height as f32 / scale),
                                    origin,
                                );
                            }
                        }
                        _ => {}
                    }
                }
                Command::OpenPin {
                    image,
                    png,
                    size,
                    at,
                } => self.open_pin(app, image, png, size, at),
                Command::Failure(message) => {
                    platform::unregister_scroll_keys();
                    if let Some(window) = self.hud_window.take() {
                        app.close_window(window);
                    }
                    self.hud = None;
                    platform::alert(&message);
                }
            }
        }
    }

    fn close_requested(&mut self, window: Window) -> bool {
        if let Some(index) = self.pin_windows.remove(&window) {
            if let Some(slot) = self.pins.get_mut(index) {
                *slot = None;
            }
            return true;
        }
        if self.overlay_windows.remove(&window).is_some() {
            self.overlays.retain(|_, state| state.window != window);
            return true;
        }
        if self.settings_window == Some(window) {
            self.settings_window = None;
            self.settings = None;
        }
        if self.history_window == Some(window) {
            self.history_window = None;
            self.history = None;
        }
        if self.hud_window == Some(window) {
            if let Some(state) = self.hud.as_ref() {
                state.cancel.store(true, Ordering::SeqCst);
            }
            platform::unregister_scroll_keys();
            self.hud_window = None;
            self.hud = None;
        }
        if self.long_window == Some(window) {
            self.long_window = None;
            self.long = None;
            platform::restore_frontmost();
        }
        true
    }
}

struct OverlaySnapshot {
    monitor: pinshot_core::Monitor,
    frame: Arc<Image>,
    monitor_size: (f32, f32),
    monitor_origin: (f32, f32),
    scale: f32,
    selection: Option<RectF>,
    scene: Scene,
    draft: Option<scene::Shape>,
}

impl OverlaySnapshot {
    fn of(state: &OverlayState) -> Self {
        Self {
            monitor: state.monitor.clone(),
            frame: state.frame.clone(),
            monitor_size: (state.size.0, state.size.1),
            monitor_origin: (state.monitor.bounds.x as f32, state.monitor.bounds.y as f32),
            scale: state.scale,
            selection: state.selection,
            scene: state.scene.clone(),
            draft: state.draft.clone(),
        }
    }
}

impl Shell {
    fn overlay_action_state(
        &mut self,
        snapshot: &OverlaySnapshot,
        action: BarAction,
    ) -> Option<BarAction> {
        let selection = snapshot.selection?;
        match action {
            BarAction::Copy | BarAction::Save | BarAction::Pin => {
                self.start_export(
                    snapshot.frame.clone(),
                    snapshot.monitor_size,
                    snapshot.scene.clone(),
                    snapshot.draft.clone(),
                    selection,
                    snapshot.scale,
                    (
                        snapshot.monitor_origin.0 + selection.x as f32,
                        snapshot.monitor_origin.1 + selection.y as f32,
                    ),
                    action,
                );
                self.send(Command::CloseOverlays);
                Some(action)
            }
            BarAction::Cancel => {
                self.send(Command::CloseOverlays);
                Some(action)
            }
            BarAction::Scroll => {
                self.send(Command::StartScroll {
                    monitor: snapshot.monitor.clone(),
                    area: selection,
                    scale: snapshot.scale,
                    origin: (
                        snapshot.monitor_origin.0 + selection.x as f32,
                        snapshot.monitor_origin.1 + selection.y as f32,
                    ),
                });
                self.send(Command::CloseOverlays);
                Some(action)
            }
            _ => None,
        }
    }
}

/// `CommandOrControl+Shift+Digit1` → `⇧⌘1`, as the WebView settings show shortcuts.
pub fn format_shortcut(value: &str) -> String {
    if value.trim().is_empty() {
        return String::new();
    }
    let mut modifiers = String::new();
    let mut key = String::new();
    for token in value
        .split('+')
        .map(str::trim)
        .filter(|token| !token.is_empty())
    {
        let glyph = match token {
            "CommandOrControl" | "Command" | "Cmd" | "Super" => Some("⌘"),
            "Control" | "Ctrl" => Some("⌃"),
            "Alt" | "Option" => Some("⌥"),
            "Shift" => Some("⇧"),
            _ => None,
        };
        if let Some(glyph) = glyph {
            modifiers.push_str(glyph);
            continue;
        }
        key = match token {
            "ArrowUp" => "↑".into(),
            "ArrowDown" => "↓".into(),
            "ArrowLeft" => "←".into(),
            "ArrowRight" => "→".into(),
            "Escape" => "Esc".into(),
            "Backspace" => "⌫".into(),
            "Delete" => "⌦".into(),
            "Enter" => "↩".into(),
            "Tab" => "⇥".into(),
            "PageUp" => "PgUp".into(),
            "PageDown" => "PgDn".into(),
            "Minus" => "-".into(),
            "Equal" => "=".into(),
            "Comma" => ",".into(),
            "Period" => ".".into(),
            "Slash" => "/".into(),
            "Semicolon" => ";".into(),
            "Quote" => "'".into(),
            "BracketLeft" => "[".into(),
            "BracketRight" => "]".into(),
            "Backslash" => "\\".into(),
            "Backquote" => "`".into(),
            other => other
                .trim_start_matches("Key")
                .trim_start_matches("Digit")
                .trim_start_matches("Numpad")
                .to_string(),
        };
    }
    let ordered: String = ["⌃", "⌥", "⇧", "⌘"]
        .iter()
        .filter(|glyph| modifiers.contains(**glyph))
        .copied()
        .collect();
    format!("{ordered}{key}")
}

/// Fills the first overlay with a deterministic region and annotations so the UI can be
/// checked without touching the mouse. Debug only.
fn demo_overlay(state: &mut OverlayState) {
    let (w, h) = state.size;
    let selection = RectF::new(
        (w as f64) * 0.18,
        (h as f64) * 0.20,
        (w as f64) * 0.50,
        (h as f64) * 0.42,
    );
    state.selection = Some(selection);
    state.committed = true;
    state.cursor = Some(((selection.x + 220.0) as f32, (selection.y + 150.0) as f32));
    state.scene.add(scene::Shape::Rect {
        rect: RectF::new(selection.x + 40.0, selection.y + 40.0, 220.0, 120.0),
        color: scene::Color::RED,
        width: 4.0,
    });
    state.scene.add(scene::Shape::Line {
        points: vec![
            scene::Point::new(selection.x + 40.0, selection.y + 190.0),
            scene::Point::new(selection.x + 320.0, selection.y + 250.0),
        ],
        color: scene::Color::RED,
        width: 4.0,
        arrow: true,
    });
    state.scene.add(scene::Shape::Text {
        at: scene::Point::new(selection.x + 60.0, selection.y + 300.0),
        text: crate::locale::tr("示例文字", "Sample text").to_string(),
        size: 24.0,
        color: scene::Color::RED,
    });
    if std::env::var_os("PINSHOT_CPUI_DEMO_TEXT").is_some() {
        state.demo_begin_text(
            scene::Point::new(selection.x + 60.0, selection.y + 210.0),
            "",
        );
    }
}

/// Sampled byte comparison: a paused scroll should not fill the frame budget.
fn same_frame(previous: Option<&Image>, next: &Image) -> bool {
    let Some(previous) = previous else {
        return false;
    };
    if previous.rgba.len() != next.rgba.len() {
        return false;
    }
    let mut different = 0usize;
    let mut sampled = 0usize;
    for index in (0..next.rgba.len()).step_by(64) {
        sampled += 1;
        if previous.rgba[index] != next.rgba[index] {
            different += 1;
        }
    }
    different * 200 < sampled
}

/// The first captured frame is the selection itself; use it when there is nothing to stitch.
fn static_frame(frames: &[Image]) -> Result<(Vec<u8>, u32, u32), String> {
    let first = frames.first().ok_or_else(|| "没有捕获到画面".to_string())?;
    let png = pinshot_app::encode_png(first).map_err(|error| error.to_string())?;
    Ok((png, first.width, first.height))
}

fn stitch_frames(frames: Vec<Image>) -> Result<(Vec<u8>, u32, u32), String> {
    if frames.len() < 2 {
        return static_frame(&frames);
    }
    // The correlation stitcher aligns rows precisely (it is the one the WebView shell used),
    // so it runs first. It takes about a second for 50 frames; exact row matching is only
    // the fallback when it cannot find a confident offset, and it is much faster but can
    // pick a wrong repeated row on text-heavy pages.
    // A slow stretch can still add near-identical frames; dropping them shortens the
    // correlation pass without changing the result.
    let mut deduped: Vec<Image> = Vec::with_capacity(frames.len());
    for frame in frames {
        let keep = match deduped.last() {
            None => true,
            Some(last) => {
                match stitch_fallback::pair_offset(last, &frame, 16)
                    .or_else(|| stitch_fallback::pair_offset(&frame, last, 16))
                {
                    Some(shift) => shift >= 4,
                    None => true,
                }
            }
        };
        if keep {
            deduped.push(frame);
        }
    }
    let mut frames = deduped;

    let options = pinshot_stitch::StitchOptions {
        min_overlap: 32,
        confidence: 0.8,
        sample_step_y: 3,
        ..pinshot_stitch::StitchOptions::default()
    };
    let stitched = match pinshot_app::scrolling::stitch_images_tolerant(&frames, &options) {
        Ok(image) => image,
        Err(_first) => {
            // Upward scrolling collects frames bottom-to-top: retry reversed.
            frames.reverse();
            match pinshot_app::scrolling::stitch_images_tolerant(&frames, &options) {
                Ok(image) => image,
                Err(_) => {
                    if let Some(image) = stitch_fallback::stitch(&frames, 16) {
                        image
                    } else {
                        frames.reverse();
                        match stitch_fallback::stitch(&frames, 16) {
                            Some(image) => image,
                            None => return static_frame(&frames),
                        }
                    }
                }
            }
        }
    };
    let (width, height) = (stitched.width, stitched.height);
    let png = pinshot_app::encode_png(&stitched).map_err(|error| error.to_string())?;
    Ok((png, width, height))
}

fn main() -> Result<(), cpui::Error> {
    let light = settings::light_theme();
    let dark = cpui::Theme::dark().with_accent(theme::accent());
    let options = Options::new("PinShot")
        .size(1.0, 1.0)
        .visible(false)
        .decorations(false)
        .skip_taskbar(true)
        .themes(light, dark);
    cpui::run(options, Shell::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tall page whose every row is recognisable, so a stitcher can align windows.
    fn page(width: u32, height: u32) -> Image {
        fn hash(mut value: u64) -> u64 {
            value = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
            value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            value ^ (value >> 31)
        }
        let mut rgba = vec![0u8; (width * height * 4) as usize];
        for y in 0..height {
            for x in 0..width {
                let index = ((y * width + x) * 4) as usize;
                let value = hash((y as u64) << 32 | x as u64);
                rgba[index] = value as u8;
                rgba[index + 1] = (value >> 8) as u8;
                rgba[index + 2] = (value >> 16) as u8;
                rgba[index + 3] = 255;
            }
        }
        Image::from_rgba(width, height, rgba).unwrap()
    }

    fn windows(source: &Image, frame_height: u32, step: u32, upward: bool) -> Vec<Image> {
        let mut tops: Vec<u32> = (0..=(source.height - frame_height))
            .step_by(step as usize)
            .collect();
        if upward {
            tops.reverse();
        }
        tops.into_iter()
            .map(|top| {
                let mut rgba = Vec::with_capacity((source.width * frame_height * 4) as usize);
                let start = (top * source.width * 4) as usize;
                let end = start + (source.width * frame_height * 4) as usize;
                rgba.extend_from_slice(&source.rgba[start..end]);
                Image::from_rgba(source.width, frame_height, rgba).unwrap()
            })
            .collect()
    }

    #[test]
    fn a_single_frame_yields_the_static_selection() {
        let (png, width, height) = stitch_frames(vec![page(40, 30)]).expect("static frame");
        assert_eq!((width, height), (40, 30));
        let image = pinshot_app::decode_png(&png).expect("decoded");
        assert_eq!((image.width, image.height), (40, 30));
    }

    #[test]
    fn stitches_downward_and_upward_scrolls() {
        let source = page(160, 1200);
        for upward in [false, true] {
            let frames = windows(&source, 300, 90, upward);
            let (_, width, height) =
                stitch_frames(frames).unwrap_or_else(|error| panic!("upward={upward}: {error}"));
            assert_eq!(width, 160);
            assert!(
                (1100..=1300).contains(&height),
                "upward={upward}: stitched height {height}"
            );
        }
    }
}
