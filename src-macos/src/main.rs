//! Native macOS shell for PinShot.
//!
//! This is deliberately separate from `src-tauri`: the Windows shell keeps its
//! WebView2 UI, while macOS draws the frozen frame, selection and (later) toolbar with
//! AppKit/CoreGraphics. The capture, export, history and pin logic stays in the shared
//! `pinshot-*` crates.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use dispatch2::DispatchQueue;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSAlert, NSApplication, NSApplicationActivationOptions, NSApplicationActivationPolicy,
    NSApplicationDelegate, NSAutoresizingMaskOptions, NSBackingStoreType, NSBezierPath, NSColor,
    NSControl, NSControlTextEditingDelegate, NSEvent, NSEventModifierFlags, NSFocusRingType,
    NSFont, NSGraphicsContext, NSImage, NSImageScaling, NSImageView, NSMenu, NSMenuItem,
    NSModalResponseOK, NSOpenPanel, NSPanel, NSRectFill, NSRunningApplication, NSScreen,
    NSStatusBar, NSStatusItem, NSTextField, NSTextFieldDelegate, NSTextView, NSView, NSWindow,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{
    kCGColorSpaceSRGB, CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage,
};
use objc2_foundation::{
    ns_string, MainThreadMarker, NSArray, NSData, NSNotification, NSObject, NSObjectProtocol,
    NSPoint, NSRect, NSSize, NSString,
};
use pinshot_app::{Export, Session};
use pinshot_capture::system;
use pinshot_core::{Config, Image, Monitor};
use pinshot_store::Store;

use crate::render::{draw_scene, draw_shape, draw_text, measure_text, render_png};
use crate::scene::{Color, Point, RectF, Scene, Shape, Tool};

mod history;
mod locale;
mod long;
mod render;
mod scene;
mod settings;
mod stitch_fallback;

const HOTKEY_FALLBACK: Code = Code::F1;
pub(crate) fn build_stamp() -> &'static str {
    option_env!("PINSHOT_BUILD_STAMP").unwrap_or("dev")
}
static CAPTURE_BUSY: AtomicBool = AtomicBool::new(false);

thread_local! {
    static UI: RefCell<UiState> = RefCell::new(UiState::default());
    static EDITOR: RefCell<EditorState> = RefCell::new(EditorState::default());
    static PINS: RefCell<Vec<Retained<NSWindow>>> = const { RefCell::new(Vec::new()) };
    static HOTKEYS: RefCell<Option<GlobalHotKeyManager>> = const { RefCell::new(None) };
    static SCROLL_KEYS: RefCell<Option<ScrollKeys>> = const { RefCell::new(None) };
}

/// Enter/Escape registered only while a scrolling capture runs. The HUD panel is often not
/// the active window (the user is scrolling another app), so a local key equivalent never
/// fires; a temporary global hotkey does.
struct ScrollKeys {
    enter: HotKey,
    escape: HotKey,
    finish: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
}

pub(crate) fn register_scroll_keys(finish: Arc<AtomicBool>, cancel: Arc<AtomicBool>) {
    let enter = HotKey::new(None, Code::Enter);
    let escape = HotKey::new(None, Code::Escape);
    HOTKEYS.with(|slot| {
        let borrowed = slot.borrow();
        let Some(manager) = borrowed.as_ref() else {
            return;
        };
        if let Err(error) = manager.register(enter) {
            debug_log(&format!("scroll: cannot register Enter: {error}"));
        }
        if let Err(error) = manager.register(escape) {
            debug_log(&format!("scroll: cannot register Escape: {error}"));
        }
    });
    SCROLL_KEYS.with(|slot| {
        *slot.borrow_mut() = Some(ScrollKeys {
            enter,
            escape,
            finish,
            cancel,
        });
    });
}

pub(crate) fn unregister_scroll_keys() {
    let keys = SCROLL_KEYS.with(|slot| slot.borrow_mut().take());
    let Some(keys) = keys else {
        return;
    };
    HOTKEYS.with(|slot| {
        if let Some(manager) = slot.borrow().as_ref() {
            let _ = manager.unregister(keys.enter);
            let _ = manager.unregister(keys.escape);
        }
    });
}

#[derive(Default)]
struct UiState {
    windows: Vec<Retained<OverlayWindow>>,
    views: Vec<Retained<OverlayView>>,
    session: Option<Session>,
}

struct EditorState {
    tool: Tool,
    color: Color,
    width: f64,
    text_size: f64,
}

impl Default for EditorState {
    fn default() -> Self {
        Self {
            tool: Tool::Rect,
            color: Color::RED,
            width: 4.0,
            text_size: 24.0,
        }
    }
}

#[derive(Clone, Copy)]
enum BarAction {
    Tool(Tool),
    Color(Color),
    Width(f64),
    TextSize(f64),
    Copy,
    Save,
    Pin,
    Scroll,
    Cancel,
    Noop,
}

#[derive(Clone, Copy)]
enum BarKind {
    Button,
    Divider,
    Label,
    Swatch(Color),
}

struct BarItem {
    label: String,
    rect: NSRect,
    action: BarAction,
    kind: BarKind,
}

struct OverlaySource {
    monitor: Monitor,
    source: Retained<NSImage>,
    frame: Arc<Image>,
    size: NSSize,
    scale: f64,
    dim: f64,
    zoom: f64,
}

struct OverlayIvars {
    monitor: Monitor,
    source: Retained<NSImage>,
    frame: Arc<Image>,
    monitor_size: (f64, f64),
    scale: f64,
    dim: f64,
    zoom: f64,
    cursor: Cell<Option<NSPoint>>,
    start: Cell<Option<NSPoint>>,
    selection: Cell<Option<NSRect>>,
    scene: RefCell<Scene>,
    draft: RefCell<Option<Shape>>,
    selected: Cell<Option<usize>>,
    drag_origin: Cell<Option<NSPoint>>,
    drag_shape: RefCell<Option<(usize, Shape)>>,
    text_input: RefCell<Option<Retained<NSTextField>>>,
    text_at: Cell<Option<NSPoint>>,
    text_style: Cell<Option<(f64, Color)>>,
    text_edit: Cell<Option<usize>>,
}

fn main() {
    let _lock = match single_instance_lock() {
        Some(lock) => lock,
        None => return,
    };
    let mtm = MainThreadMarker::new().expect("PinShot must start on the main thread");
    locale::init();
    let app = NSApplication::sharedApplication(mtm);
    let delegate = Delegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    if debug_flag("--demo-overlay", "PINSHOT_DEMO_OVERLAY") {
        DispatchQueue::main().exec_async(show_demo_overlay);
    }
    if debug_flag("--demo-pin", "PINSHOT_DEMO_PIN") {
        DispatchQueue::main().exec_async(|| {
            let image = demo_image(420, 260);
            if let Ok(png) = pinshot_app::encode_png(&image) {
                open_pin_window(png, NSPoint::new(160.0, 220.0), NSSize::new(420.0, 260.0));
            }
        });
    }
    if debug_flag("--open-capture", "PINSHOT_OPEN_CAPTURE") {
        DispatchQueue::main().exec_async(|| {
            start_capture();
            if std::env::var_os("PINSHOT_DEMO_SELECT").is_some() {
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    main_async(|| {
                        UI.with(|ui| {
                            let ui = ui.borrow();
                            if let Some(view) = ui.views.first() {
                                view.set_demo_state();
                                // Keep only the selection: the demo annotations are for
                                // the synthetic preview, not for a real frame check.
                                view.ivars().scene.borrow_mut().clear();
                                view.setNeedsDisplay(true);
                            }
                        });
                    });
                });
            }
        });
    }
    if debug_flag("--demo-scroll", "PINSHOT_DEMO_SCROLL") {
        DispatchQueue::main().exec_async(|| {
            let backend = system();
            let Ok(monitors) = backend.monitors() else {
                return;
            };
            let Some(monitor) = monitors.first().cloned() else {
                return;
            };
            let area = RectF::new(
                monitor.bounds.w as f64 * 0.25,
                monitor.bounds.h as f64 * 0.25,
                monitor.bounds.w as f64 * 0.5,
                monitor.bounds.h as f64 * 0.35,
            );
            long::start_confirmed(monitor.clone(), area, monitor.scale);
        });
    }
    if debug_flag("--demo-text-input", "PINSHOT_DEMO_TEXT_INPUT") {
        DispatchQueue::main().exec_async(|| {
            start_capture();
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(1500));
                main_async(|| {
                    UI.with(|ui| {
                        let ui = ui.borrow();
                        if let Some(view) = ui.views.first() {
                            let bounds = view.bounds();
                            let selection = NSRect::new(
                                NSPoint::new(bounds.size.width * 0.25, bounds.size.height * 0.25),
                                NSSize::new(bounds.size.width * 0.4, bounds.size.height * 0.3),
                            );
                            view.ivars().selection.set(Some(selection));
                            EDITOR.with(|editor| editor.borrow_mut().tool = Tool::Text);
                            view.begin_text(
                                NSPoint::new(selection.origin.x + 60.0, selection.origin.y + 120.0),
                                "",
                                24.0,
                                Color::RED,
                                None,
                            );
                            view.setNeedsDisplay(true);
                        }
                    });
                });
            });
        });
    }
    if let Some(path) = debug_arg("--render-hud", "PINSHOT_RENDER_HUD") {
        DispatchQueue::main().exec_async(move || {
            long::render_hud_snapshot(&path);
            std::process::exit(0);
        });
    }
    if let Some(path) = debug_arg("--render-settings", "PINSHOT_RENDER_SETTINGS") {
        DispatchQueue::main().exec_async(move || {
            settings::render_snapshot(&path);
            std::process::exit(0);
        });
    }
    let file_selftest = std::fs::read_to_string("/tmp/pinshot-selftest-capture-path")
        .ok()
        .map(|path| path.trim().to_string());
    if let Some(path) = file_selftest {
        let _ = std::fs::remove_file("/tmp/pinshot-selftest-capture-path");
        run_capture_selftest(&path);
    }
    if let Some(path) = debug_arg("--selftest-capture", "PINSHOT_SELFTEST_CAPTURE") {
        run_capture_selftest(&path);
    }
    if let Some(path) = debug_arg("--selftest-text", "PINSHOT_SELFTEST_TEXT") {
        DispatchQueue::main().exec_async(move || {
            let backend = system();
            let (config, _) = Config::load();
            let Ok(session) = Session::start(backend.as_ref(), config) else {
                eprintln!("capture failed");
                std::process::exit(2);
            };
            show_overlays(session);
            UI.with(|ui| {
                let ui = ui.borrow();
                if let Some(view) = ui.views.first() {
                    let bounds = view.bounds();
                    view.ivars().selection.set(Some(NSRect::new(
                        NSPoint::new(bounds.size.width * 0.2, bounds.size.height * 0.2),
                        NSSize::new(bounds.size.width * 0.45, bounds.size.height * 0.4),
                    )));
                    view.demo_text_round_trip("自检文字 Selftest");
                    view.setNeedsDisplay(true);
                }
            });
            DispatchQueue::main().exec_async(move || {
                UI.with(|ui| {
                    let ui = ui.borrow();
                    if let Some(window) = ui.windows.first() {
                        let line = format!(
                            "key={} active={} policy={:?} canBecomeKey={} firstResponderSet={}",
                            window.isKeyWindow(),
                            NSApplication::sharedApplication(
                                MainThreadMarker::new().expect("main thread")
                            )
                            .isActive(),
                            NSApplication::sharedApplication(
                                MainThreadMarker::new().expect("main thread")
                            )
                            .activationPolicy(),
                            window.canBecomeKeyWindow(),
                            window.firstResponder().is_some()
                        );
                        let _ = std::fs::write(format!("{path}.log"), &line);
                        println!("{line}");
                        if let Some(content) = window.contentView() {
                            snapshot_view(&content, &path);
                        }
                    }
                });
                std::process::exit(0);
            });
        });
    }
    if let Some(path) = debug_arg("--render-overlay", "PINSHOT_RENDER_OVERLAY") {
        DispatchQueue::main().exec_async(move || {
            show_demo_overlay();
            if std::env::var_os("PINSHOT_DEMO_EMPTY").is_none() {
                UI.with(|ui| {
                    let ui = ui.borrow();
                    if let Some(view) = ui.views.first() {
                        view.set_demo_state();
                    }
                });
            }
            DispatchQueue::main().exec_async(move || {
                UI.with(|ui| {
                    let ui = ui.borrow();
                    if let Some(window) = ui.windows.first() {
                        let line = format!(
                            "key={} active={} policy={:?} canBecomeKey={} firstResponderSet={}",
                            window.isKeyWindow(),
                            NSApplication::sharedApplication(
                                MainThreadMarker::new().expect("main thread")
                            )
                            .isActive(),
                            NSApplication::sharedApplication(
                                MainThreadMarker::new().expect("main thread")
                            )
                            .activationPolicy(),
                            window.canBecomeKeyWindow(),
                            window.firstResponder().is_some()
                        );
                        let _ = std::fs::write(format!("{path}.log"), &line);
                        println!("{line}");
                        if let Some(content) = window.contentView() {
                            snapshot_view(&content, &path);
                        }
                    }
                });
                std::process::exit(0);
            });
        });
    }
    if let Some(path) = debug_arg("--render-history", "PINSHOT_RENDER_HISTORY") {
        DispatchQueue::main().exec_async(move || {
            history::render_snapshot(&path);
            std::process::exit(0);
        });
    }
    app.run();
}

/// Brings the accessory app forward. A menu-bar app never activates by itself; without
/// this the overlay window cannot become key, so typing and every key shortcut are dead.
/// One-shot capture used by the self tests: asks for the screen-recording grant when it is
/// missing, grabs every display and writes the first frame as PNG.
fn run_capture_selftest(path: &str) {
    let backend = system();
    if backend.permission() == pinshot_capture::Permission::Denied {
        pinshot_capture::request_screen_access();
        eprintln!("capture failed: permission not granted");
        std::process::exit(2);
    }
    let (config, _) = Config::load();
    match Session::start(backend.as_ref(), config) {
        Ok(session) => match session
            .frame_arc(0)
            .and_then(|frame| pinshot_app::encode_png(&frame).ok())
        {
            Some(png) => {
                let _ = std::fs::write(path, &png);
                println!("captured {} bytes", png.len());
                std::process::exit(0);
            }
            None => {
                eprintln!("capture produced no frame");
                std::process::exit(3);
            }
        },
        Err(error) => {
            eprintln!("capture failed: {error}");
            std::process::exit(2);
        }
    }
}

fn force_activate(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    app.activate();
    let running = NSRunningApplication::currentApplication();
    #[allow(deprecated)]
    running.activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps);
}

fn arg_value(flag: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|arg| arg == flag)
        .and_then(|index| args.get(index + 1))
        .cloned()
}

/// Debug switches also work as environment variables, which `open` forwards reliably
/// while `--args` is stripped for this bundle.
fn debug_arg(flag: &str, env: &str) -> Option<String> {
    arg_value(flag).or_else(|| std::env::var(env).ok())
}

fn debug_flag(flag: &str, env: &str) -> bool {
    std::env::args().any(|arg| arg == flag) || std::env::var_os(env).is_some()
}

/// Draws a view into a PNG offscreen (no screen capture) for headless layout checks.
pub(crate) fn snapshot_view(content: &NSView, path: &str) {
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
    use objc2_foundation::NSDictionary;
    let pdf = content.dataWithPDFInsideRect(content.bounds());
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &pdf) else {
        return;
    };
    let Some(tiff) = image.TIFFRepresentation() else {
        return;
    };
    let Some(rep) = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &tiff) else {
        return;
    };
    let properties = NSDictionary::<NSString, AnyObject>::new();
    if let Some(png) =
        unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties) }
    {
        let _ = std::fs::write(path, png.to_vec());
    }
}

fn single_instance_lock() -> Option<std::fs::File> {
    use std::os::unix::io::AsRawFd;
    let directory = pinshot_core::config::data_dir();
    if std::fs::create_dir_all(&directory).is_err() {
        return None;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory.join("native.lock"))
        .ok()?;
    let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    if !locked {
        eprintln!("PinShot: another native instance is already running");
        return None;
    }
    Some(file)
}

fn show_demo_overlay() {
    let backend = system();
    let Ok(monitors) = backend.monitors() else {
        show_error("无法枚举显示器");
        return;
    };
    let frames: Vec<Image> = monitors
        .iter()
        .map(|monitor| demo_image(monitor.pixel_width, monitor.pixel_height))
        .collect();
    let (config, _) = Config::load();
    match Session::from_frames(config, monitors, frames) {
        Ok(session) => {
            show_overlays(session);
            if std::env::var_os("PINSHOT_DEMO_SELECT").is_some() {
                UI.with(|ui| {
                    let ui = ui.borrow();
                    if let Some(view) = ui.views.first() {
                        view.set_demo_state();
                    }
                });
            }
        }
        Err(error) => show_error(&error.to_string()),
    }
}

/// A neutral mock page (light grey with darker "text" bars) for `--demo-overlay`. It is
/// deliberately colourless, so the dim mask reads exactly like it does over a real page.
fn demo_image(width: u32, height: u32) -> Image {
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    for y in 0..height {
        for x in 0..width {
            let index = ((y as usize * width as usize) + x as usize) * 4;
            let mut value = 244u8;
            // Fake paragraphs: darker bars of varying width.
            let row = y / 34;
            let column = x / 26;
            let bar = row % 6 != 5 && (column * 7 + row * 13) % 23 != 0;
            if bar && y % 34 > 12 && y % 34 < 24 && x % 26 > 3 && x % 26 < 23 {
                value = 205;
            }
            if y < 60 {
                value = 232;
            }
            rgba[index] = value;
            rgba[index + 1] = value;
            rgba[index + 2] = value;
            rgba[index + 3] = 255;
        }
    }
    Image::from_rgba(width, height, rgba).expect("demo image dimensions")
}

define_class!(
    // SAFETY: NSPanel has no subclassing requirements, and the panel has no Drop.
    #[unsafe(super = NSPanel)]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    struct OverlayWindow;

    impl OverlayWindow {
        /// Non-activating panels can take the keyboard without activating the app, which
        /// is what a menu-bar screenshot tool needs: without key status the overlay never
        /// sees keyDown, so text input and Esc did nothing.
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }
    }
);

impl OverlayWindow {
    pub(crate) fn create(
        mtm: MainThreadMarker,
        frame: NSRect,
        style: NSWindowStyleMask,
    ) -> Retained<Self> {
        let allocated = Self::alloc(mtm).set_ivars(());
        let panel: Retained<Self> = unsafe {
            msg_send![
                super(allocated),
                initWithContentRect: frame,
                styleMask: style | NSWindowStyleMask::NonactivatingPanel,
                backing: NSBackingStoreType::Buffered,
                defer: false,
            ]
        };
        panel.setFloatingPanel(true);
        panel.setBecomesKeyOnlyIfNeeded(false);
        panel.setHidesOnDeactivate(false);
        panel
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `Delegate` has no Drop.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateIvars]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            let mtm = self.mtm();
            install_status_item(self, mtm);
            register_hotkeys();
        }
    }

    impl Delegate {
        #[unsafe(method(capture:))]
        fn capture(&self, _sender: Option<&AnyObject>) {
            start_capture();
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: Option<&AnyObject>) {
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }

        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _sender: Option<&AnyObject>) {
            settings::show();
        }

        #[unsafe(method(openHistory:))]
        fn open_history(&self, _sender: Option<&AnyObject>) {
            history::show();
        }

        #[unsafe(method(pinLast:))]
        fn pin_last(&self, _sender: Option<&AnyObject>) {
            pin_latest_capture();
        }

        #[unsafe(method(hidePins:))]
        fn hide_pins(&self, _sender: Option<&AnyObject>) {
            PINS.with(|pins| {
                for window in pins.borrow().iter() {
                    window.orderOut(None);
                }
            });
        }

        #[unsafe(method(showPins:))]
        fn show_pins(&self, _sender: Option<&AnyObject>) {
            PINS.with(|pins| {
                for window in pins.borrow().iter() {
                    window.makeKeyAndOrderFront(None);
                }
            });
        }
    }
);

#[derive(Default)]
struct DelegateIvars {
    status_item: std::cell::OnceCell<Retained<NSStatusItem>>,
}

impl Delegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DelegateIvars::default());
        unsafe { msg_send![super(this), init] }
    }
}

fn install_status_item(delegate: &Delegate, mtm: MainThreadMarker) {
    let status_bar = NSStatusBar::systemStatusBar();
    let item = status_bar.statusItemWithLength(objc2_app_kit::NSVariableStatusItemLength);
    if let Some(button) = item.button(mtm) {
        if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            ns_string!("camera.viewfinder"),
            None,
        ) {
            image.setTemplate(true);
            button.setImage(Some(&image));
        } else {
            button.setTitle(ns_string!("P"));
        }
    }

    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("PinShot"));
    let capture = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(crate::locale::tr("截图", "Capture")),
            Some(sel!(capture:)),
            ns_string!(""),
        )
    };
    let quit = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(crate::locale::tr("退出 PinShot", "Quit PinShot")),
            Some(sel!(quit:)),
            ns_string!(""),
        )
    };
    let settings_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(crate::locale::tr("设置…", "Settings…")),
            Some(sel!(openSettings:)),
            ns_string!(","),
        )
    };
    let history_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(crate::locale::tr("历史记录…", "History…")),
            Some(sel!(openHistory:)),
            ns_string!(""),
        )
    };
    let pin_last = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(crate::locale::tr("贴出最近一次截图", "Pin last capture")),
            Some(sel!(pinLast:)),
            ns_string!(""),
        )
    };
    let hide_pins = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(crate::locale::tr("隐藏所有贴图", "Hide all pins")),
            Some(sel!(hidePins:)),
            ns_string!(""),
        )
    };
    let show_pins = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(crate::locale::tr("显示所有贴图", "Show all pins")),
            Some(sel!(showPins:)),
            ns_string!(""),
        )
    };
    let target = delegate as *const Delegate as *mut AnyObject;
    unsafe {
        capture.setTarget(Some(&*target));
        history_item.setTarget(Some(&*target));
        pin_last.setTarget(Some(&*target));
        hide_pins.setTarget(Some(&*target));
        show_pins.setTarget(Some(&*target));
        settings_item.setTarget(Some(&*target));
        quit.setTarget(Some(&*target));
    }
    menu.addItem(&capture);
    menu.addItem(&pin_last);
    menu.addItem(&hide_pins);
    menu.addItem(&show_pins);
    menu.addItem(&history_item);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&settings_item);
    menu.addItem(&quit);
    item.setMenu(Some(&menu));
    let _ = delegate.ivars().status_item.set(item);
}

/// (Re)registers the capture and pin shortcuts from config.
pub(crate) fn register_hotkeys() {
    let manager = match GlobalHotKeyManager::new() {
        Ok(manager) => manager,
        Err(error) => {
            eprintln!("PinShot: cannot create hotkey manager: {error}");
            return;
        }
    };
    let (config, _) = Config::load();
    let snip = config
        .general
        .hotkey_snip
        .parse::<HotKey>()
        .unwrap_or_else(|_| HotKey::new(None::<Modifiers>, HOTKEY_FALLBACK));
    let paste = config
        .general
        .hotkey_paste
        .parse::<HotKey>()
        .unwrap_or_else(|_| HotKey::new(None::<Modifiers>, Code::F3));
    let snip_id = snip.id();
    let paste_id = paste.id();
    if let Err(error) = manager.register(snip) {
        eprintln!("PinShot: cannot register capture hotkey: {error}");
        return;
    }
    if let Err(error) = manager.register(paste) {
        eprintln!("PinShot: cannot register pin hotkey: {error}");
    }
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        if event.state() != HotKeyState::Pressed {
            return;
        }
        let scroll = SCROLL_KEYS.with(|slot| {
            let borrowed = slot.borrow();
            let Some(keys) = borrowed.as_ref() else {
                return false;
            };
            if event.id() == keys.enter.id() {
                keys.finish.store(true, Ordering::SeqCst);
                true
            } else if event.id() == keys.escape.id() {
                keys.cancel.store(true, Ordering::SeqCst);
                true
            } else {
                false
            }
        });
        if scroll {
            return;
        }
        if event.id() == snip_id {
            DispatchQueue::main().exec_async(start_capture);
        } else if event.id() == paste_id {
            DispatchQueue::main().exec_async(pin_latest_capture);
        }
    }));
    // Replacing the manager drops the previous registration.
    HOTKEYS.with(|slot| {
        *slot.borrow_mut() = Some(manager);
    });
}

/// Append-only log at `~/Library/Logs/PinShot.log`. A Finder-launched app has no stderr,
/// so this is the only way to see why a capture or a shortcut failed.
pub(crate) fn debug_log(message: &str) {
    use std::io::Write as _;
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let directory = home.join("Library").join("Logs");
    let _ = std::fs::create_dir_all(&directory);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join("PinShot.log"))
    {
        let _ = writeln!(file, "{message}");
    }
}

fn main_async(f: impl FnOnce() + Send + 'static) {
    DispatchQueue::main().exec_async(f);
}

fn start_capture() {
    let overlays_open = UI.with(|ui| !ui.borrow().windows.is_empty());
    if overlays_open {
        close_overlays();
        return;
    }
    if CAPTURE_BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        let backend = system();
        if backend.permission() == pinshot_capture::Permission::Denied {
            pinshot_capture::request_screen_access();
            main_async(|| {
                show_error("PinShot 需要「屏幕录制」权限。授权后请退出并重新打开 PinShot。");
                CAPTURE_BUSY.store(false, Ordering::SeqCst);
            });
            return;
        }

        let (config, _) = Config::load();
        match Session::start(&*backend, config) {
            Ok(session) => {
                main_async(move || {
                    show_overlays(session);
                    CAPTURE_BUSY.store(false, Ordering::SeqCst);
                });
            }
            Err(error) => {
                main_async(move || {
                    show_error(&error.to_string());
                    CAPTURE_BUSY.store(false, Ordering::SeqCst);
                });
            }
        }
    });
}

fn show_overlays(session: Session) {
    let mtm = MainThreadMarker::new().expect("overlays must be created on the main thread");
    close_overlays();
    let screens = NSScreen::screens(mtm);
    let mut windows = Vec::new();
    let mut views = Vec::new();
    force_activate(mtm);

    for (index, monitor) in session.monitors().iter().enumerate() {
        let Some(frame) = session.frame_arc(index) else {
            continue;
        };
        let Some(screen) = screen_for_monitor(&screens, monitor) else {
            continue;
        };
        let Some(image) = ns_image(&frame, monitor) else {
            continue;
        };

        let bounds = screen.frame();
        let window = OverlayWindow::create(mtm, bounds, NSWindowStyleMask::Borderless);
        unsafe { window.setReleasedWhenClosed(false) };
        window.setOpaque(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        window.setLevel(1000);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );

        let image_view = NSImageView::initWithFrame(NSImageView::alloc(mtm), bounds);
        image_view.setImage(Some(&image));
        image_view.setImageScaling(NSImageScaling::ScaleAxesIndependently);
        image_view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        if let Some(content) = window.contentView() {
            content.addSubview(&image_view);
        }

        let dim = session.config.capture.dim as f64;
        let zoom = session.config.capture.magnifier_zoom as f64;
        let overlay = OverlayView::new(
            mtm,
            OverlaySource {
                monitor: monitor.clone(),
                source: image.clone(),
                frame: frame.clone(),
                size: bounds.size,
                scale: monitor.scale as f64,
                dim,
                zoom,
            },
        );
        if let Some(content) = window.contentView() {
            content.addSubview(&overlay);
        }

        window.setAcceptsMouseMovedEvents(true);
        window.makeKeyAndOrderFront(None);
        let _ = window.makeFirstResponder(Some(&overlay));
        windows.push(window);
        views.push(overlay);
    }

    if windows.is_empty() {
        show_error("没有可用的显示器或截图权限");
        return;
    }

    UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        ui.windows = windows;
        ui.views = views;
        ui.session = Some(session);
    });
}

fn screen_for_monitor(
    screens: &NSArray<objc2_app_kit::NSScreen>,
    monitor: &Monitor,
) -> Option<Retained<objc2_app_kit::NSScreen>> {
    screens.iter().find(|screen| {
        let frame = screen.frame();
        (frame.size.width.round() as i32 == monitor.bounds.w as i32)
            && (frame.size.height.round() as i32 == monitor.bounds.h as i32)
            && (monitor.primary == (frame.origin.x == 0.0 && frame.origin.y == 0.0))
    })
}

fn ns_image(frame: &Image, monitor: &Monitor) -> Option<Retained<NSImage>> {
    let cg = cg_image(frame)?;
    Some(NSImage::initWithCGImage_size(
        NSImage::alloc(),
        &cg,
        NSSize::new(monitor.bounds.w as f64, monitor.bounds.h as f64),
    ))
}

fn cg_image(image: &Image) -> Option<CFRetained<CGImage>> {
    let bytes = image.rgba.clone().into_boxed_slice();
    let len = bytes.len();
    let data_ptr = bytes.as_ptr();
    let info = Box::into_raw(Box::new(bytes)) as *mut c_void;
    unsafe extern "C-unwind" fn release(info: *mut c_void, _data: NonNull<c_void>, _size: usize) {
        if !info.is_null() {
            drop(unsafe { Box::from_raw(info as *mut Box<[u8]>) });
        }
    }
    let provider =
        unsafe { CGDataProvider::with_data(info, data_ptr as *const c_void, len, Some(release)) }?;
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    unsafe {
        CGImage::new(
            image.width as usize,
            image.height as usize,
            8,
            32,
            image.width as usize * 4,
            Some(&space),
            CGBitmapInfo(1 | (4 << 12)),
            Some(&provider),
            std::ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

fn close_overlays() {
    UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        for window in ui.windows.drain(..) {
            window.orderOut(None);
        }
        ui.views.clear();
        ui.session = None;
    });
    CAPTURE_BUSY.store(false, Ordering::SeqCst);
}

fn record_history(export: &pinshot_app::Export, scale: f32) -> Option<String> {
    let directory = pinshot_core::config::data_dir().join("history");
    if let Ok(mut store) = Store::open(&directory) {
        return pinshot_app::record(&mut store, export, "snip", scale).ok();
    }
    None
}

fn pin_latest_capture() {
    let directory = pinshot_core::config::data_dir().join("history");
    let Ok(store) = Store::open(&directory) else {
        show_error("无法打开历史记录");
        return;
    };
    let Ok(rows) = store.recent(1) else {
        show_error("无法读取历史记录");
        return;
    };
    let Some(row) = rows.into_iter().next() else {
        show_error("还没有截图可以贴");
        return;
    };
    let Some(hash) = row.blob_hash else { return };
    let Ok(bytes) = store.read_blob(&hash) else {
        return;
    };
    let scale = if row.scale > 0.0 { row.scale } else { 1.0 };
    let size = NSSize::new(
        row.width as f64 / scale as f64,
        row.height as f64 / scale as f64,
    );
    open_pin_window(bytes, NSPoint::new(80.0, 80.0), size);
}

struct PinIvars {
    png: Arc<Vec<u8>>,
    base: NSSize,
    zoom: Cell<f64>,
}

define_class!(
    // SAFETY: NSView has no subclassing requirements, and the button has no Drop.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    struct PinCloseView;

    impl PinCloseView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let bounds = self.bounds();
            let circle = NSBezierPath::bezierPathWithOvalInRect(bounds);
            NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.08, 0.09, 0.55).setFill();
            circle.fill();

            let cross = NSBezierPath::bezierPath();
            cross.setLineWidth(1.6);
            cross.setLineCapStyle(objc2_app_kit::NSLineCapStyle::Round);
            let inset = 6.5;
            cross.moveToPoint(NSPoint::new(inset, inset));
            cross.lineToPoint(NSPoint::new(
                bounds.size.width - inset,
                bounds.size.height - inset,
            ));
            cross.moveToPoint(NSPoint::new(inset, bounds.size.height - inset));
            cross.lineToPoint(NSPoint::new(bounds.size.width - inset, inset));
            NSColor::colorWithSRGBRed_green_blue_alpha(0.96, 0.96, 0.97, 0.9).setStroke();
            cross.stroke();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            let Some(superview) = (unsafe { self.superview() }) else {
                return;
            };
            if !superview.isKindOfClass(objc2::class!(PinView)) {
                return;
            }
            let pin = unsafe { &*(Retained::as_ptr(&superview) as *const PinView) };
            pin.close_pin();
        }
    }
);

define_class!(
    // SAFETY: NSView has no subclassing requirements, and the pin view has no Drop.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = PinIvars]
    struct PinView;

    impl PinView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if event.clickCount() == 2 {
                self.close_pin();
                return;
            }
            // The view handles mouse-down (double-click closes), so AppKit no longer
            // treats it as a background drag; forward the event instead of eating it.
            if let Some(window) = self.window() {
                window.performWindowDragWithEvent(event);
            }
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let Some(window) = self.window() else { return };
            let old_frame = window.frame();
            let factor = (-event.scrollingDeltaY() * 0.015).exp();
            let zoom = (self.ivars().zoom.get() * factor).clamp(0.25, 4.0);
            if (zoom - self.ivars().zoom.get()).abs() < 0.001 {
                return;
            }
            self.ivars().zoom.set(zoom);
            let new_size = NSSize::new(
                self.ivars().base.width * zoom,
                self.ivars().base.height * zoom,
            );
            let cursor = event.locationInWindow();
            let screen_x = old_frame.origin.x + cursor.x;
            let screen_y = old_frame.origin.y + cursor.y;
            let ratio_x = new_size.width / old_frame.size.width.max(1.0);
            let ratio_y = new_size.height / old_frame.size.height.max(1.0);
            let new_frame = NSRect::new(
                NSPoint::new(
                    screen_x - (screen_x - old_frame.origin.x) * ratio_x,
                    screen_y - (screen_y - old_frame.origin.y) * ratio_y,
                ),
                new_size,
            );
            window.setFrame_display(new_frame, true);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            let mtm = self.mtm();
            let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("PinShot"));
            let copy = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(crate::locale::tr(
                        "复制图片到剪贴板",
                        "Copy image to clipboard",
                    )),
                    Some(sel!(copyPin:)),
                    ns_string!(""),
                )
            };
            let close = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(crate::locale::tr("关闭贴图", "Close pin")),
                    Some(sel!(closePin:)),
                    ns_string!(""),
                )
            };
            let target = self as *const Self as *mut AnyObject;
            unsafe {
                copy.setTarget(Some(&*target));
                close.setTarget(Some(&*target));
            }
            menu.addItem(&copy);
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            menu.addItem(&close);
            NSMenu::popUpContextMenu_withEvent_forView(&menu, event, self);
        }

        #[unsafe(method(copyPin:))]
        fn copy_pin(&self, _sender: Option<&AnyObject>) {
            if let Ok(image) = pinshot_app::decode_png(&self.ivars().png) {
                let _ = pinshot_app::copy_to_clipboard(&image);
            }
        }

        #[unsafe(method(closePin:))]
        fn close_pin_action(&self, _sender: Option<&AnyObject>) {
            self.close_pin();
        }
    }
);

impl PinView {
    fn new(mtm: MainThreadMarker, png: Arc<Vec<u8>>, base: NSSize) -> Retained<Self> {
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), base);
        let this = Self::alloc(mtm).set_ivars(PinIvars {
            png,
            base,
            zoom: Cell::new(1.0),
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn close_pin(&self) {
        let Some(window) = self.window() else { return };
        let pointer = Retained::as_ptr(&window) as usize;
        PINS.with(|pins| {
            pins.borrow_mut()
                .retain(|entry| Retained::as_ptr(entry) as usize != pointer);
        });
        window.close();
    }
}

fn open_pin_from_png(
    png: Vec<u8>,
    width: u32,
    height: u32,
    scale: f32,
    origin: NSPoint,
    size: NSSize,
) {
    if let Ok(_decoded) = pinshot_app::decode_png(&png) {
        let export = Export {
            path: None,
            width,
            height,
            png: Arc::from(png.clone()),
            copied_to_clipboard: false,
        };
        let _ = record_history(&export, scale);
    }
    open_pin_window(png, origin, size);
}

pub(crate) fn open_pin_window(png: Vec<u8>, origin: NSPoint, size: NSSize) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let data = NSData::with_bytes(&png);
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
        show_error("无法创建贴图");
        return;
    };

    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(origin, size),
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setOpaque(true);
    window.setBackgroundColor(Some(&NSColor::blackColor()));
    window.setLevel(3);
    window.setHasShadow(true);
    window.setMovableByWindowBackground(true);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );

    let image_view = NSImageView::initWithFrame(
        NSImageView::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), size),
    );
    image_view.setImage(Some(&image));
    image_view.setImageScaling(NSImageScaling::ScaleAxesIndependently);
    window.setContentView(Some(&image_view));

    let pin = PinView::new(mtm, Arc::new(png), size);
    if let Some(content) = window.contentView() {
        content.addSubview(&pin);
        let close = {
            let allocated = PinCloseView::alloc(mtm).set_ivars(());
            let close: Retained<PinCloseView> = unsafe {
                msg_send![
                    super(allocated),
                    initWithFrame: NSRect::new(
                        NSPoint::new((size.width - 28.0).max(0.0), 8.0),
                        NSSize::new(20.0, 20.0),
                    )
                ]
            };
            close
        };
        pin.addSubview(&close);
    }
    window.orderFront(None);
    PINS.with(|pins| pins.borrow_mut().push(window));
}

fn show_error(message: &str) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(ns_string!("PinShot"));
    alert.setInformativeText(&NSString::from_str(message));
    alert.runModal();
}

define_class!(
    // SAFETY: NSView has no subclassing requirements, and the view has no Drop.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = OverlayIvars]
    struct OverlayView;

    impl OverlayView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: &NSEvent) -> bool {
            true
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            self.ivars().cursor.set(Some(point));
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let bounds = self.bounds();
            if let Some(selection) = self.ivars().selection.get() {
                let dim = NSColor::blackColor().colorWithAlphaComponent(self.ivars().dim);
                dim.setFill();
                // One even-odd path: dimming four separate rectangles leaves a partially
                // covered row at every horizontal edge, which reads as a bright line
                // across the whole screen above and below the selection.
                let shade = NSBezierPath::bezierPathWithRect(bounds);
                shade.appendBezierPathWithRect(selection);
                shade.setWindingRule(objc2_app_kit::NSWindingRule::EvenOdd);
                shade.fill();
                // The web overlay strokes one pixel inside the region; do the same so the
                // border is crisp and covers the anti-aliased hole edge.
                let border = NSBezierPath::bezierPathWithRect(NSRect::new(
                    NSPoint::new(selection.origin.x + 0.5, selection.origin.y + 0.5),
                    NSSize::new(
                        (selection.size.width - 1.0).max(0.0),
                        (selection.size.height - 1.0).max(0.0),
                    ),
                ));
                ns_app_color(Color::RED).setStroke();
                border.setLineWidth(1.0);
                border.stroke();

                let frame = &self.ivars().frame;
                if let Some(context) = NSGraphicsContext::currentContext() {
                    context.saveGraphicsState();
                    NSBezierPath::bezierPathWithRect(selection).addClip();
                    draw_scene(
                        &self.ivars().scene.borrow(),
                        1.0,
                        Point::new(0.0, 0.0),
                        frame,
                        self.ivars().scale,
                    );
                    if let Some(draft) = self.ivars().draft.borrow().as_ref() {
                        draw_shape(
                            draft,
                            1.0,
                            Point::new(0.0, 0.0),
                            frame,
                            self.ivars().scale,
                        );
                    }
                    context.restoreGraphicsState();
                }

                if let Some(index) = self.ivars().selected.get() {
                    if let Some(shape) = self.ivars().scene.borrow().shapes().get(index) {
                        let bounds = shape.bounds(3.0);
                        let path = NSBezierPath::bezierPathWithRect(NSRect::new(
                            NSPoint::new(bounds.x, bounds.y),
                            NSSize::new(bounds.w, bounds.h),
                        ));
                        let dash = [4.0, 3.0];
                        unsafe { path.setLineDash_count_phase(dash.as_ptr(), 2, 0.0) };
                        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.9)
                            .setStroke();
                        path.setLineWidth(1.0);
                        path.stroke();
                    }
                }

                self.draw_selection_handles(selection);
                self.draw_size_label(selection);
                self.draw_toolbar();
                self.draw_text_ring();
                self.draw_magnifier();
            } else {
                NSColor::blackColor()
                    .colorWithAlphaComponent(self.ivars().dim * 0.36)
                    .setFill();
                NSRectFill(bounds);
                let hint = crate::locale::tr(
                    "拖动选择区域 · Esc 取消",
                    "Drag to select · Esc to cancel",
                );
                let size = measure_text(hint, 12.0);
                let rect = NSRect::new(
                    NSPoint::new((bounds.size.width - size.width - 28.0) / 2.0, 22.0),
                    NSSize::new(size.width + 28.0, 30.0),
                );
                let panel =
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 10.0, 10.0);
                NSColor::colorWithSRGBRed_green_blue_alpha(0.11, 0.11, 0.12, 0.92).setFill();
                panel.fill();
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.14).setStroke();
                panel.setLineWidth(1.0);
                panel.stroke();
                draw_text(
                    hint,
                    NSPoint::new(
                        rect.origin.x + 14.0,
                        rect.origin.y + (rect.size.height - size.height) / 2.0,
                    ),
                    12.0,
                    Color::rgb(158, 158, 164),
                );
                self.draw_magnifier();
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            self.ivars().cursor.set(Some(point));
            if let Some(action) = self.bar_hit(point) {
                self.handle_bar(action);
                return;
            }
            // Any other click finishes the label that is being typed, like the web overlay.
            self.commit_text();

            let selection = self.ivars().selection.get();
            if selection.is_none_or(|rect| !ns_rect_contains(rect, point)) {
                self.ivars().scene.borrow_mut().clear();
                self.ivars().selected.set(None);
                self.ivars().draft.take();
                self.ivars().selection.set(None);
                self.ivars().start.set(Some(point));
                self.setNeedsDisplay(true);
                return;
            }

            let editor = EDITOR.with(|editor| {
                let editor = editor.borrow();
                (editor.tool, editor.color, editor.width, editor.text_size)
            });
            match editor.0 {
                Tool::Select => {
                    let hit = self
                        .ivars()
                        .scene
                        .borrow()
                        .hit_test(scene_point(point), 6.0);
                    self.ivars().selected.set(hit);
                    if let Some(index) = hit {
                        let label = self.ivars().scene.borrow().shapes().get(index).cloned();
                        if event.clickCount() >= 2 {
                            if let Some(Shape::Text { at, text, size, color }) = label {
                                self.ivars().selected.set(None);
                                self.edit_text(index, at, &text, size, color);
                                return;
                            }
                        }
                        self.ivars().scene.borrow_mut().push_undo();
                        self.ivars().drag_origin.set(Some(point));
                        self.ivars()
                            .drag_shape
                            .replace(Some((index, label.expect("hit shape"))));
                    }
                    self.setNeedsDisplay(true);
                }
                Tool::Text => {
                    if let Some(selection) = self.ivars().selection.get() {
                        if ns_rect_contains(selection, point) {
                            self.begin_text(point, "", editor.3, editor.1, None);
                        }
                    }
                }
                Tool::Counter => {
                    let number = self.ivars().scene.borrow_mut().next_counter();
                    self.ivars().scene.borrow_mut().add(Shape::Counter {
                        at: scene_point(point),
                        number,
                        color: editor.1,
                    });
                    self.setNeedsDisplay(true);
                }
                tool => {
                    self.ivars().start.set(Some(point));
                    let at = scene_point(point);
                    let draft = match tool {
                        Tool::Rect => Shape::Rect {
                            rect: RectF::new(at.x, at.y, 0.0, 0.0),
                            color: editor.1,
                            width: editor.2,
                        },
                        Tool::Ellipse => Shape::Ellipse {
                            rect: RectF::new(at.x, at.y, 0.0, 0.0),
                            color: editor.1,
                            width: editor.2,
                        },
                        Tool::Mosaic => Shape::Mosaic {
                            rect: RectF::new(at.x, at.y, 0.0, 0.0),
                            block: 10.0,
                        },
                        Tool::Arrow => Shape::Line {
                            points: vec![at, at],
                            color: editor.1,
                            width: editor.2,
                            arrow: true,
                        },
                        Tool::Pen => Shape::Pen {
                            points: vec![at],
                            color: editor.1,
                            width: editor.2,
                        },
                        Tool::Marker => Shape::Marker {
                            points: vec![at],
                            color: editor.1,
                            width: editor.2,
                        },
                        _ => return,
                    };
                    self.ivars().draft.replace(Some(draft));
                }
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            self.ivars().cursor.set(Some(point));
            if let Some((index, original)) = self.ivars().drag_shape.borrow().as_ref() {
                let Some(origin) = self.ivars().drag_origin.get() else {
                    return;
                };
                let moved = original.shifted(point.x - origin.x, point.y - origin.y);
                self.ivars()
                    .scene
                    .borrow_mut()
                    .replace_no_undo(*index, moved);
                self.setNeedsDisplay(true);
                return;
            }

            let Some(start) = self.ivars().start.get() else {
                return;
            };
            if let Some(draft) = self.ivars().draft.borrow_mut().as_mut() {
                let at = scene_point(point);
                match draft {
                    Shape::Rect { rect, .. }
                    | Shape::Ellipse { rect, .. }
                    | Shape::Mosaic { rect, .. } => {
                        *rect = RectF::from_corners(scene_point(start), at);
                    }
                    Shape::Line { points, .. } => {
                        points.truncate(1);
                        points.push(at);
                    }
                    Shape::Pen { points, .. } | Shape::Marker { points, .. }
                        if points.len() == 1
                            || points.last().is_some_and(|last| last.distance(at) > 2.0) =>
                    {
                        points.push(at);
                    }
                    _ => {}
                }
            } else {
                self.ivars().selection.set(Some(NSRect::new(
                    NSPoint::new(start.x.min(point.x), start.y.min(point.y)),
                    NSSize::new((start.x - point.x).abs(), (start.y - point.y).abs()),
                )));
            }
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            if let Some(draft) = self.ivars().draft.take() {
                let shape = match draft {
                    Shape::Rect { rect, .. }
                    | Shape::Ellipse { rect, .. }
                    | Shape::Mosaic { rect, .. }
                        if rect.is_empty() =>
                    {
                        None
                    }
                    shape => Some(shape),
                };
                if let Some(shape) = shape {
                    self.ivars().scene.borrow_mut().add(shape);
                }
                self.ivars().start.set(None);
                self.ivars().selected.set(None);
                self.setNeedsDisplay(true);
                return;
            }

            if self.ivars().drag_shape.take().is_some() {
                self.ivars().drag_origin.set(None);
                self.setNeedsDisplay(true);
                return;
            }

            let Some(start) = self.ivars().start.take() else {
                return;
            };
            let rect = NSRect::new(
                NSPoint::new(start.x.min(point.x), start.y.min(point.y)),
                NSSize::new((start.x - point.x).abs(), (start.y - point.y).abs()),
            );
            if rect.size.width >= 3.0 && rect.size.height >= 3.0 {
                self.ivars().selection.set(Some(rect));
            }
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let code = event.keyCode();
            if std::env::var_os("PINSHOT_DEBUG_STATE").is_some() {
                let key = self.window().map(|w| w.isKeyWindow()).unwrap_or(false);
                let active = NSApplication::sharedApplication(self.mtm()).isActive();
                use std::io::Write as _;
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open("/tmp/pinshot-state.log")
                {
                    let _ = writeln!(file, "keyDown code={code} key={key} active={active}");
                }
            }
            let modifiers = event.modifierFlags();
            if code == 53 {
                close_overlays();
                return;
            }
            if code == 36 || code == 76 {
                self.export(BarAction::Copy);
                return;
            }
            if code == 51 || code == 117 {
                if let Some(index) = self.ivars().selected.take() {
                    self.ivars().scene.borrow_mut().remove(index);
                    self.setNeedsDisplay(true);
                }
                return;
            }
            if modifiers.contains(NSEventModifierFlags::Command) {
                if code == 1 {
                    self.export(BarAction::Save);
                    return;
                }
                if code == 8 {
                    self.export(BarAction::Copy);
                    return;
                }
                if code == 6 {
                    let changed = if modifiers.contains(NSEventModifierFlags::Shift) {
                        self.ivars().scene.borrow_mut().redo()
                    } else {
                        self.ivars().scene.borrow_mut().undo()
                    };
                    if changed {
                        self.setNeedsDisplay(true);
                    }
                }
                return;
            }
            let tool = match code {
                15 => Some(Tool::Rect),
                31 => Some(Tool::Ellipse),
                0 => Some(Tool::Arrow),
                35 => Some(Tool::Pen),
                4 => Some(Tool::Marker),
                46 => Some(Tool::Mosaic),
                17 => Some(Tool::Text),
                45 => Some(Tool::Counter),
                9 => Some(Tool::Select),
                _ => None,
            };
            if let Some(tool) = tool {
                EDITOR.with(|editor| editor.borrow_mut().tool = tool);
                self.setNeedsDisplay(true);
            }
        }
    }

    unsafe impl NSObjectProtocol for OverlayView {}

    unsafe impl NSControlTextEditingDelegate for OverlayView {
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn control_command(
            &self,
            _control: &NSControl,
            _text_view: &NSTextView,
            command: Sel,
        ) -> Bool {
            if std::env::var_os("PINSHOT_DEBUG_STATE").is_some() {
                use std::io::Write as _;
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open("/tmp/pinshot-state.log")
                {
                    let _ = writeln!(file, "doCommand {command:?}");
                }
            }
            if command == sel!(insertNewline:) {
                self.commit_text();
                return Bool::YES;
            }
            if command == sel!(cancelOperation:) {
                self.cancel_text();
                return Bool::YES;
            }
            Bool::NO
        }

        #[unsafe(method(controlTextDidChange:))]
        fn text_did_change(&self, _notification: &NSNotification) {
            self.fit_text_field();
        }
    }

    unsafe impl NSTextFieldDelegate for OverlayView {}
);

impl OverlayView {
    fn new(mtm: MainThreadMarker, source: OverlaySource) -> Retained<Self> {
        let bounds = NSRect::new(NSPoint::new(0.0, 0.0), source.size);
        let this = Self::alloc(mtm).set_ivars(OverlayIvars {
            monitor: source.monitor,
            source: source.source,
            frame: source.frame,
            monitor_size: (source.size.width, source.size.height),
            scale: source.scale,
            dim: source.dim,
            zoom: source.zoom,
            cursor: Cell::new(None),
            start: Cell::new(None),
            selection: Cell::new(None),
            scene: RefCell::new(Scene::default()),
            draft: RefCell::new(None),
            selected: Cell::new(None),
            drag_origin: Cell::new(None),
            drag_shape: RefCell::new(None),
            text_input: RefCell::new(None),
            text_at: Cell::new(None),
            text_style: Cell::new(None),
            text_edit: Cell::new(None),
        });
        unsafe { msg_send![super(this), initWithFrame: bounds] }
    }

    /// A deterministic scene for `--render-overlay`: selection, one of each annotation
    /// and the magnifier, so the overlay can be checked without capturing the screen.
    pub(crate) fn set_demo_state(&self) {
        let bounds = self.bounds();
        let selection = NSRect::new(
            NSPoint::new(bounds.size.width * 0.183, bounds.size.height * 0.203),
            NSSize::new(bounds.size.width * 0.497, bounds.size.height * 0.413),
        );
        self.ivars().selection.set(Some(selection));
        self.ivars().cursor.set(Some(NSPoint::new(
            selection.origin.x + 220.0,
            selection.origin.y + 150.0,
        )));
        let mut scene = self.ivars().scene.borrow_mut();
        scene.add(Shape::Rect {
            rect: RectF::new(
                selection.origin.x + 40.0,
                selection.origin.y + 40.0,
                220.0,
                120.0,
            ),
            color: Color::RED,
            width: 4.0,
        });
        scene.add(Shape::Line {
            points: vec![
                Point::new(selection.origin.x + 40.0, selection.origin.y + 190.0),
                Point::new(selection.origin.x + 320.0, selection.origin.y + 250.0),
            ],
            color: Color::RED,
            width: 4.0,
            arrow: true,
        });
        scene.add(Shape::Text {
            at: Point::new(selection.origin.x + 60.0, selection.origin.y + 210.0),
            text: crate::locale::tr("示例文字", "Sample text").to_string(),
            size: 24.0,
            color: Color::RED,
        });
        drop(scene);
        if std::env::var_os("PINSHOT_DEMO_TEXT").is_some() {
            self.begin_text(
                NSPoint::new(selection.origin.x + 60.0, selection.origin.y + 300.0),
                "Inline 文字",
                24.0,
                Color::RED,
                None,
            );
        }
        self.setNeedsDisplay(true);
    }

    /// Types into the inline field and commits, for `--selftest-text`.
    pub(crate) fn demo_text_round_trip(&self, value: &str) {
        let selection = self
            .ivars()
            .selection
            .get()
            .unwrap_or_else(|| self.bounds());
        self.begin_text(
            NSPoint::new(selection.origin.x + 40.0, selection.origin.y + 120.0),
            "",
            24.0,
            Color::RED,
            None,
        );
        if let Some(field) = self.ivars().text_input.borrow().clone() {
            field.setStringValue(&NSString::from_str(value));
            self.fit_text_field();
        }
        self.commit_text();
    }

    fn draw_selection_handles(&self, selection: NSRect) {
        let points = [
            NSPoint::new(selection.origin.x, selection.origin.y),
            NSPoint::new(
                selection.origin.x + selection.size.width / 2.0,
                selection.origin.y,
            ),
            NSPoint::new(
                selection.origin.x + selection.size.width,
                selection.origin.y,
            ),
            NSPoint::new(
                selection.origin.x + selection.size.width,
                selection.origin.y + selection.size.height / 2.0,
            ),
            NSPoint::new(
                selection.origin.x + selection.size.width,
                selection.origin.y + selection.size.height,
            ),
            NSPoint::new(
                selection.origin.x + selection.size.width / 2.0,
                selection.origin.y + selection.size.height,
            ),
            NSPoint::new(
                selection.origin.x,
                selection.origin.y + selection.size.height,
            ),
            NSPoint::new(
                selection.origin.x,
                selection.origin.y + selection.size.height / 2.0,
            ),
        ];
        for point in points {
            let rect = NSRect::new(
                NSPoint::new(point.x - 3.0, point.y - 3.0),
                NSSize::new(6.0, 6.0),
            );
            NSColor::whiteColor().setFill();
            NSRectFill(rect);
            let outline = NSBezierPath::bezierPathWithRect(NSRect::new(
                NSPoint::new(rect.origin.x + 0.5, rect.origin.y + 0.5),
                NSSize::new(rect.size.width - 1.0, rect.size.height - 1.0),
            ));
            ns_app_color(Color::RED).setStroke();
            outline.setLineWidth(1.0);
            outline.stroke();
        }
    }

    fn draw_size_label(&self, selection: NSRect) {
        let text = format!(
            "{} × {}",
            selection.size.width.round(),
            selection.size.height.round()
        );
        let measured = measure_text(&text, 11.0);
        let rect = NSRect::new(
            NSPoint::new(
                selection.origin.x,
                (selection.origin.y - 4.0 - measured.height - 6.0).max(2.0),
            ),
            NSSize::new(measured.width + 12.0, measured.height + 4.0),
        );
        let panel = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 4.0, 4.0);
        NSColor::colorWithSRGBRed_green_blue_alpha(0.11, 0.11, 0.12, 0.92).setFill();
        panel.fill();
        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.14).setStroke();
        panel.setLineWidth(1.0);
        panel.stroke();
        draw_text(
            &text,
            NSPoint::new(rect.origin.x + 6.0, rect.origin.y + 2.0),
            11.0,
            Color::WHITE,
        );
    }

    fn draw_magnifier(&self) {
        let Some(cursor) = self.ivars().cursor.get() else {
            return;
        };
        let bounds = self.bounds();
        let width = 132.0;
        let height = 99.0;
        let zoom = self.ivars().zoom.clamp(2.0, 16.0);
        let source_width = width / zoom;
        let source_height = height / zoom;

        let mut left = cursor.x + 24.0;
        let mut top = cursor.y + 24.0;
        if left + width > bounds.size.width {
            left = cursor.x - width - 24.0;
        }
        if top + height > bounds.size.height {
            top = cursor.y - height - 24.0;
        }
        let left = left.max(4.0);
        let top = top.max(4.0);

        let frame = &self.ivars().frame;
        let scale = self.ivars().scale;
        let max_x = frame.width as i64 - 1;
        let max_y = frame.height as i64 - 1;
        let sample = |dx: i64, dy: i64| -> (i64, i64) {
            let x =
                ((cursor.x - source_width / 2.0 + (dx as f64 + 0.5) / zoom) * scale).round() as i64;
            let y = ((cursor.y - source_height / 2.0 + (dy as f64 + 0.5) / zoom) * scale).round()
                as i64;
            (x.clamp(0, max_x), y.clamp(0, max_y))
        };
        let colour_at = |x: i64, y: i64| -> Color {
            let index = ((y as usize * frame.width as usize) + x as usize) * 4;
            Color::rgb(
                frame.rgba[index],
                frame.rgba[index + 1],
                frame.rgba[index + 2],
            )
        };

        NSColor::blackColor().setFill();
        NSRectFill(NSRect::new(
            NSPoint::new(left, top),
            NSSize::new(width, height),
        ));
        let mut dy = 0i64;
        while dy < height as i64 {
            let mut dx = 0i64;
            while dx < width as i64 {
                let (px, py) = sample(dx, dy);
                let colour = colour_at(px, py);
                let mut run = dx + 1;
                while run < width as i64 {
                    let (next_x, next_y) = sample(run, dy);
                    if next_x != px || next_y != py {
                        break;
                    }
                    run += 1;
                }
                ns_app_color(colour).setFill();
                NSRectFill(NSRect::new(
                    NSPoint::new(left + dx as f64, top + dy as f64),
                    NSSize::new((run - dx) as f64, 1.0),
                ));
                dx = run;
            }
            dy += 1;
        }

        let frame_rect = NSRect::new(
            NSPoint::new(left + 0.5, top + 0.5),
            NSSize::new(width - 1.0, height - 1.0),
        );
        let frame_path = NSBezierPath::bezierPathWithRect(frame_rect);
        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.35).setStroke();
        frame_path.setLineWidth(1.0);
        frame_path.stroke();

        let centre = NSPoint::new(left + width / 2.0, top + height / 2.0);
        let cross = NSBezierPath::bezierPath();
        cross.setLineWidth(1.0);
        ns_app_color(Color::RED).setStroke();
        cross.moveToPoint(NSPoint::new(centre.x, centre.y - 6.0));
        cross.lineToPoint(NSPoint::new(centre.x, centre.y + 6.0));
        cross.moveToPoint(NSPoint::new(centre.x - 6.0, centre.y));
        cross.lineToPoint(NSPoint::new(centre.x + 6.0, centre.y));
        cross.stroke();

        let (readout_x, readout_y) = sample(width as i64 / 2, height as i64 / 2);
        let colour = colour_at(readout_x, readout_y);
        NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.08, 0.09, 0.92).setFill();
        NSRectFill(NSRect::new(
            NSPoint::new(left, top + height),
            NSSize::new(width, 18.0),
        ));
        let size = match self
            .ivars()
            .start
            .get()
            .filter(|_| self.ivars().draft.borrow().is_none())
        {
            Some(start) => format!(
                "  {}×{}",
                (cursor.x - start.x).abs().round(),
                (cursor.y - start.y).abs().round()
            ),
            None => String::new(),
        };
        let label = format!(
            "{}, {}   #{:02X}{:02X}{:02X}{}",
            cursor.x.round(),
            cursor.y.round(),
            colour.r,
            colour.g,
            colour.b,
            size
        );
        draw_text(
            &label,
            NSPoint::new(left + 6.0, top + height + 3.0),
            11.0,
            Color::rgb(245, 245, 247),
        );
        ns_app_color(colour).setFill();
        NSRectFill(NSRect::new(
            NSPoint::new(left + width - 16.0, top + height + 4.0),
            NSSize::new(12.0, 10.0),
        ));
    }

    fn bar_items(&self) -> Vec<BarItem> {
        let Some(selection) = self.ivars().selection.get() else {
            return Vec::new();
        };
        let editor = EDITOR.with(|editor| {
            let editor = editor.borrow();
            EditorState {
                tool: editor.tool,
                color: editor.color,
                width: editor.width,
                text_size: editor.text_size,
            }
        });
        toolbar_items(self.bounds(), &editor, selection)
    }

    fn bar_hit(&self, point: NSPoint) -> Option<BarAction> {
        self.bar_items()
            .into_iter()
            .find(|item| ns_rect_contains(item.rect, point))
            .map(|item| item.action)
    }

    fn draw_toolbar(&self) {
        let items = self.bar_items();
        if items.is_empty() {
            return;
        }
        let editor = EDITOR.with(|editor| {
            let editor = editor.borrow();
            (editor.tool, editor.color)
        });
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for item in &items {
            min_x = min_x.min(item.rect.origin.x);
            min_y = min_y.min(item.rect.origin.y);
            max_x = max_x.max(item.rect.origin.x + item.rect.size.width);
            max_y = max_y.max(item.rect.origin.y + item.rect.size.height);
        }
        let panel_rect = NSRect::new(
            NSPoint::new(min_x - 8.0, min_y - 7.0),
            NSSize::new(max_x - min_x + 16.0, max_y - min_y + 14.0),
        );
        let panel = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(panel_rect, 10.0, 10.0);
        NSColor::colorWithSRGBRed_green_blue_alpha(0.11, 0.11, 0.12, 0.92).setFill();
        panel.fill();
        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.14).setStroke();
        panel.setLineWidth(1.0);
        panel.stroke();

        for item in items {
            match item.kind {
                BarKind::Divider => {
                    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.14).setFill();
                    NSRectFill(NSRect::new(
                        NSPoint::new(item.rect.origin.x, item.rect.origin.y + 4.0),
                        NSSize::new(1.0, 18.0),
                    ));
                }
                BarKind::Swatch(color) => {
                    let circle = NSBezierPath::bezierPathWithOvalInRect(item.rect);
                    ns_app_color(color).setFill();
                    circle.fill();
                    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.28).setStroke();
                    circle.setLineWidth(1.0);
                    circle.stroke();
                    if matches!(item.action, BarAction::Color(selected) if selected == editor.1) {
                        let ring = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                            NSPoint::new(item.rect.origin.x - 2.0, item.rect.origin.y - 2.0),
                            NSSize::new(item.rect.size.width + 4.0, item.rect.size.height + 4.0),
                        ));
                        ns_app_color(Color::RED).setStroke();
                        ring.setLineWidth(2.0);
                        ring.stroke();
                    }
                }
                BarKind::Label => {
                    draw_text(
                        &item.label,
                        NSPoint::new(item.rect.origin.x, item.rect.origin.y + 6.0),
                        12.0,
                        Color::rgb(158, 158, 164),
                    );
                }
                BarKind::Button => {
                    let active_tool =
                        matches!(item.action, BarAction::Tool(tool) if tool == editor.0);
                    let primary = matches!(item.action, BarAction::Copy);
                    if primary {
                        ns_app_color(Color::RED).setFill();
                        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                            item.rect, 6.0, 6.0,
                        )
                        .fill();
                    } else if active_tool {
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.91, 0.27, 0.17, 0.14)
                            .setFill();
                        let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                            item.rect, 6.0, 6.0,
                        );
                        path.fill();
                        NSColor::colorWithSRGBRed_green_blue_alpha(0.91, 0.27, 0.17, 0.5)
                            .setStroke();
                        path.setLineWidth(1.0);
                        path.stroke();
                    }
                    let size = measure_text(&item.label, 12.0);
                    let color = if primary || active_tool {
                        Color::WHITE
                    } else if matches!(item.action, BarAction::Tool(_)) {
                        Color::rgb(158, 158, 164)
                    } else {
                        Color::WHITE
                    };
                    draw_text(
                        &item.label,
                        NSPoint::new(
                            item.rect.origin.x + (item.rect.size.width - size.width) / 2.0,
                            item.rect.origin.y + (item.rect.size.height - size.height) / 2.0,
                        ),
                        12.0,
                        color,
                    );
                }
            }
        }
    }

    fn handle_bar(&self, action: BarAction) {
        match action {
            BarAction::Tool(tool) => {
                EDITOR.with(|editor| editor.borrow_mut().tool = tool);
                self.ivars().selected.set(None);
                self.setNeedsDisplay(true);
            }
            BarAction::Color(color) => {
                EDITOR.with(|editor| editor.borrow_mut().color = color);
                self.update_style(|shape| shape.set_color(color));
            }
            BarAction::Width(delta) => {
                EDITOR.with(|editor| {
                    let mut editor = editor.borrow_mut();
                    editor.width = (editor.width + delta).clamp(1.0, 20.0);
                });
                self.update_style(|shape| shape.change_width(delta));
            }
            BarAction::TextSize(delta) => {
                EDITOR.with(|editor| {
                    let mut editor = editor.borrow_mut();
                    editor.text_size = (editor.text_size + delta).clamp(10.0, 96.0);
                });
                self.update_style(|shape| shape.change_text_size(delta));
            }
            BarAction::Copy | BarAction::Save | BarAction::Pin | BarAction::Scroll => {
                self.export(action);
            }
            BarAction::Cancel => close_overlays(),
            BarAction::Noop => {}
        }
    }

    fn update_style(&self, update: impl FnOnce(&mut Shape)) {
        let index = self.ivars().selected.get().or_else(|| {
            let scene = self.ivars().scene.borrow();
            scene.shapes().len().checked_sub(1)
        });
        let Some(index) = index else { return };
        let Some(mut shape) = self.ivars().scene.borrow().shapes().get(index).cloned() else {
            return;
        };
        update(&mut shape);
        self.ivars().scene.borrow_mut().replace(index, shape);
        self.setNeedsDisplay(true);
    }

    /// Opens the inline label field at a click point. The field grows as the user types,
    /// the same way `.text-input` does in the web overlay.
    fn begin_text(&self, at: NSPoint, text: &str, size: f64, color: Color, editing: Option<usize>) {
        self.cancel_text();
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let field = NSTextField::initWithFrame(
            NSTextField::alloc(mtm),
            NSRect::new(
                NSPoint::new(at.x, at.y - size - 6.0),
                NSSize::new(96.0, size + 8.0),
            ),
        );
        field.setStringValue(&NSString::from_str(text));
        field.setFont(Some(&NSFont::systemFontOfSize(size)));
        field.setTextColor(Some(&ns_app_color(color)));
        field.setBezeled(false);
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        field.setEditable(true);
        field.setSelectable(true);
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(self))) };
        self.addSubview(&field);
        self.ivars().text_input.replace(Some(field.clone()));
        self.ivars().text_at.set(Some(at));
        self.ivars().text_style.set(Some((size, color)));
        self.ivars().text_edit.set(editing);
        self.fit_text_field();
        if let Some(window) = self.window() {
            // Typing only reaches the field when the app is frontmost, and a menu-bar
            // app never activates by itself.
            if let Some(mtm) = MainThreadMarker::new() {
                force_activate(mtm);
            }
            let ok = window.makeFirstResponder(Some(&field));
            if std::env::var_os("PINSHOT_DEBUG_STATE").is_some() {
                let editor = window
                    .firstResponder()
                    .map(|responder| responder.isKindOfClass(objc2::class!(NSTextView)))
                    .unwrap_or(false);
                use std::io::Write as _;
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open("/tmp/pinshot-state.log")
                {
                    let _ = writeln!(
                        file,
                        "begin_text makeFirstResponder={ok} fieldEditor={editor} key={}",
                        window.isKeyWindow()
                    );
                }
            }
        }
        self.setNeedsDisplay(true);
    }

    fn edit_text(&self, index: usize, at: Point, text: &str, size: f64, color: Color) {
        self.begin_text(NSPoint::new(at.x, at.y), text, size, color, Some(index));
    }

    /// Keeps the field as wide as what has been typed, measured with the drawing font.
    fn fit_text_field(&self) {
        let field = self.ivars().text_input.borrow().clone();
        let Some(field) = field else {
            return;
        };
        let Some((size, _)) = self.ivars().text_style.get() else {
            return;
        };
        let text = field.stringValue().to_string();
        let width = (measure_text(&text, size).width + 18.0).max(96.0);
        let mut frame = field.frame();
        if (frame.size.width - width).abs() > 0.5 {
            frame.size.width = width;
            field.setFrame(frame);
            self.setNeedsDisplay(true);
        }
    }

    fn commit_text(&self) {
        let Some(field) = self.ivars().text_input.take() else {
            return;
        };
        let value = field.stringValue().to_string().trim().to_string();
        if std::env::var_os("PINSHOT_DEBUG_STATE").is_some() {
            use std::io::Write as _;
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open("/tmp/pinshot-state.log")
            {
                let _ = writeln!(file, "commit_text value={value:?}");
            }
        }
        let at = self.ivars().text_at.take();
        let style = self.ivars().text_style.take();
        let editing = self.ivars().text_edit.take();
        field.removeFromSuperview();
        self.focus_overlay();
        if let Some(at) = at {
            if !value.is_empty() {
                if let Some(index) = editing {
                    if self.ivars().scene.borrow_mut().update_text(index, value) {
                        self.setNeedsDisplay(true);
                    }
                } else if let Some((size, color)) = style {
                    self.ivars().scene.borrow_mut().add(Shape::Text {
                        at: scene_point(at),
                        text: value,
                        size,
                        color,
                    });
                    self.setNeedsDisplay(true);
                }
            }
        }
        self.setNeedsDisplay(true);
    }

    fn cancel_text(&self) {
        let Some(field) = self.ivars().text_input.take() else {
            return;
        };
        self.ivars().text_at.set(None);
        self.ivars().text_style.set(None);
        self.ivars().text_edit.set(None);
        field.removeFromSuperview();
        self.focus_overlay();
        self.setNeedsDisplay(true);
    }

    fn focus_overlay(&self) {
        if let Some(window) = self.window() {
            let responder: &objc2_app_kit::NSResponder = self;
            let _ = window.makeFirstResponder(Some(responder));
        }
    }

    /// The web field's black/white double ring, drawn under the (transparent) field.
    fn draw_text_ring(&self) {
        let field = self.ivars().text_input.borrow().clone();
        let Some(field) = field else {
            return;
        };
        let frame = field.frame();
        let outer_frame = NSRect::new(
            NSPoint::new(frame.origin.x - 2.0, frame.origin.y - 2.0),
            NSSize::new(frame.size.width + 4.0, frame.size.height + 4.0),
        );
        let outer = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(outer_frame, 5.0, 5.0);
        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.9).setStroke();
        outer.setLineWidth(2.0);
        outer.stroke();
        let inner = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(frame, 4.0, 4.0);
        NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.75).setStroke();
        inner.setLineWidth(1.0);
        inner.stroke();
    }

    fn export(&self, action: BarAction) {
        let Some(selection) = self.ivars().selection.get() else {
            return;
        };
        let area = RectF::new(
            selection.origin.x,
            selection.origin.y,
            selection.size.width,
            selection.size.height,
        );
        if area.is_empty() {
            return;
        }
        let scene = self.ivars().scene.borrow().clone();
        let Some(png) = render_png(
            &self.ivars().source,
            &scene,
            area,
            self.ivars().scale,
            &self.ivars().frame,
            self.ivars().monitor_size,
        ) else {
            show_error("无法渲染截图");
            return;
        };
        let width = (area.w * self.ivars().scale).round().max(1.0) as u32;
        let height = (area.h * self.ivars().scale).round().max(1.0) as u32;
        let scale = self.ivars().scale as f32;
        let pin_frame = self.window().map(|window| {
            let frame = window.frame();
            (
                NSPoint::new(
                    frame.origin.x + selection.origin.x,
                    frame.origin.y + frame.size.height - selection.origin.y - selection.size.height,
                ),
                selection.size,
            )
        });
        let save_dir = if matches!(action, BarAction::Save) {
            match choose_folder() {
                Some(path) => Some(path),
                None => return,
            }
        } else {
            None
        };
        close_overlays();
        match action {
            BarAction::Copy => deliver_png(png, width, height, scale, action, None),
            BarAction::Save => deliver_png(png, width, height, scale, action, save_dir),
            BarAction::Pin => {
                let (origin, size) =
                    pin_frame.unwrap_or((NSPoint::new(80.0, 80.0), NSSize::new(area.w, area.h)));
                open_pin_from_png(png, width, height, scale, origin, size);
            }
            BarAction::Scroll => {
                long::start(
                    self.ivars().monitor.clone(),
                    area,
                    self.ivars().scale as f32,
                );
            }
            _ => {}
        }
    }
}

fn scene_point(point: NSPoint) -> Point {
    Point::new(point.x, point.y)
}

fn ns_rect_contains(rect: NSRect, point: NSPoint) -> bool {
    point.x >= rect.origin.x
        && point.y >= rect.origin.y
        && point.x <= rect.origin.x + rect.size.width
        && point.y <= rect.origin.y + rect.size.height
}

fn toolbar_items(bounds: NSRect, editor: &EditorState, selection: NSRect) -> Vec<BarItem> {
    let gap = 6.0;
    let row_height = 26.0;
    let show_options = editor.tool != Tool::Select;

    let mut row1: Vec<(String, BarAction, BarKind, f64)> = Vec::new();
    for tool in Tool::ALL {
        let label = tool.label().to_string();
        let width = measure_text(&label, 12.0).width + 16.0;
        row1.push((label, BarAction::Tool(tool), BarKind::Button, width));
    }
    row1.push((String::new(), BarAction::Noop, BarKind::Divider, 1.0));
    let scroll = crate::locale::tr("滚动截屏", "Scrolling capture").to_string();
    let scroll_width = measure_text(&scroll, 12.0).width + 20.0;
    row1.push((scroll, BarAction::Scroll, BarKind::Button, scroll_width));
    row1.push((String::new(), BarAction::Noop, BarKind::Divider, 1.0));
    for (label, action) in [
        (crate::locale::tr("复制", "Copy"), BarAction::Copy),
        (crate::locale::tr("保存", "Save"), BarAction::Save),
        (crate::locale::tr("贴图", "Pin"), BarAction::Pin),
        (crate::locale::tr("取消", "Cancel"), BarAction::Cancel),
    ] {
        let label = label.to_string();
        let width = measure_text(&label, 12.0).width + 20.0;
        row1.push((label, action, BarKind::Button, width));
    }
    let row1_width =
        row1.iter().map(|entry| entry.3).sum::<f64>() + gap * (row1.len().saturating_sub(1)) as f64;

    let mut row2: Vec<(String, BarAction, BarKind, f64)> = Vec::new();
    if show_options {
        if editor.tool != Tool::Mosaic {
            for color in [
                Color::RED,
                Color::ORANGE,
                Color::YELLOW,
                Color::GREEN,
                Color::BLUE,
                Color::PURPLE,
                Color::WHITE,
                Color::BLACK,
            ] {
                row2.push((
                    String::new(),
                    BarAction::Color(color),
                    BarKind::Swatch(color),
                    16.0,
                ));
            }
        }
        let label = match editor.tool {
            Tool::Text => crate::locale::tr("字号", "Size"),
            Tool::Mosaic => crate::locale::tr("粒度", "Grain"),
            _ => crate::locale::tr("粗细", "Width"),
        }
        .to_string();
        let label_width = measure_text(&label, 12.0).width + 4.0;
        row2.push((label, BarAction::Noop, BarKind::Label, label_width));
        row2.push((
            "−".to_string(),
            if editor.tool == Tool::Text {
                BarAction::TextSize(-2.0)
            } else {
                BarAction::Width(-1.0)
            },
            BarKind::Button,
            22.0,
        ));
        let value = if editor.tool == Tool::Text {
            format!("{}", editor.text_size.round())
        } else {
            format!("{}", editor.width.round())
        };
        row2.push((value, BarAction::Noop, BarKind::Label, 18.0));
        row2.push((
            "+".to_string(),
            if editor.tool == Tool::Text {
                BarAction::TextSize(2.0)
            } else {
                BarAction::Width(1.0)
            },
            BarKind::Button,
            22.0,
        ));
    }
    let row2_width =
        row2.iter().map(|entry| entry.3).sum::<f64>() + gap * (row2.len().saturating_sub(1)) as f64;

    let panel_width = row1_width.max(row2_width) + 16.0;
    let panel_height = if show_options { 77.0 } else { 40.0 };
    let panel_x = ((bounds.size.width - panel_width) / 2.0).max(8.0);
    let below = selection.origin.y + selection.size.height + 10.0;
    let panel_y = if below + panel_height + 8.0 <= bounds.size.height {
        below
    } else {
        (selection.origin.y - panel_height - 10.0)
            .min(bounds.size.height - panel_height - 8.0)
            .max(8.0)
    };

    let mut items = Vec::new();
    let mut x = panel_x + 8.0;
    let y = panel_y + 7.0;
    for (label, action, kind, width) in row1 {
        let height = if matches!(kind, BarKind::Divider) {
            18.0
        } else {
            row_height
        };
        let item_y = if height < row_height {
            y + (row_height - height) / 2.0
        } else {
            y
        };
        items.push(BarItem {
            label,
            rect: NSRect::new(NSPoint::new(x, item_y), NSSize::new(width, height)),
            action,
            kind,
        });
        x += width + gap;
    }

    if show_options {
        let mut x = panel_x + 8.0;
        let y = panel_y + 44.0;
        for (label, action, kind, width) in row2 {
            let height = if matches!(kind, BarKind::Swatch(_)) {
                16.0
            } else {
                row_height
            };
            let item_y = if matches!(kind, BarKind::Swatch(_)) {
                y + 5.0
            } else {
                y
            };
            items.push(BarItem {
                label,
                rect: NSRect::new(NSPoint::new(x, item_y), NSSize::new(width, height)),
                action,
                kind,
            });
            x += width
                + if matches!(kind, BarKind::Swatch(_)) {
                    4.0
                } else {
                    gap
                };
        }
    }
    items
}

fn ns_app_color(color: Color) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(
        color.r as f64 / 255.0,
        color.g as f64 / 255.0,
        color.b as f64 / 255.0,
        color.a as f64 / 255.0,
    )
}

fn deliver_png(
    png: Vec<u8>,
    width: u32,
    height: u32,
    scale: f32,
    action: BarAction,
    dir: Option<std::path::PathBuf>,
) {
    std::thread::spawn(move || {
        let decoded = pinshot_app::decode_png(&png);
        let image = match decoded {
            Ok(image) => image,
            Err(error) => {
                main_async(move || show_error(&error.to_string()));
                return;
            }
        };
        let (config, _) = Config::load();
        let mut path = None;
        let mut copied = false;
        match action {
            BarAction::Save => {
                let directory = dir.unwrap_or(config.export.save_dir);
                match pinshot_app::write_file(&directory, None, &png) {
                    Ok(written) => path = Some(written),
                    Err(error) => {
                        main_async(move || show_error(&error.to_string()));
                        return;
                    }
                }
            }
            BarAction::Copy => {
                if let Err(error) = pinshot_app::copy_to_clipboard(&image) {
                    main_async(move || show_error(&error.to_string()));
                    return;
                }
                copied = true;
            }
            _ => {}
        }
        let export = Export {
            path,
            width,
            height,
            png: Arc::from(png),
            copied_to_clipboard: copied,
        };
        let _ = record_history(&export, scale);
    });
}

fn choose_folder() -> Option<std::path::PathBuf> {
    let mtm = MainThreadMarker::new()?;
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(false);
    panel.setCanChooseDirectories(true);
    panel.setAllowsMultipleSelection(false);
    if panel.runModal() != NSModalResponseOK {
        return None;
    }
    panel
        .URL()
        .and_then(|url| url.path())
        .map(|path| path.to_string().into())
}
