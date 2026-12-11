//! Platform glue CPUI does not cover: the menu-bar item, global shortcuts, the save panel,
//! screen-recording permission and clipboard image copy.

use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

#[cfg(target_os = "macos")]
use block2::RcBlock;
use cpui::Waker;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2::runtime::AnyObject;
#[cfg(target_os = "macos")]
use objc2::{sel, DefinedClass, MainThreadOnly};
#[cfg(target_os = "macos")]
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSCursor, NSEvent, NSEventMask, NSImage, NSMenu,
    NSMenuItem, NSModalResponseOK, NSOpenPanel, NSRunningApplication, NSScreen, NSStatusBar,
    NSVariableStatusItemLength, NSWorkspace,
};
#[cfg(target_os = "macos")]
use objc2_foundation::{ns_string, MainThreadMarker, NSString};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSObject, NSObjectProtocol};
use pinshot_core::Config;

use crate::locale::tr;
use crate::Command;

type Registered = Vec<(HotKey, bool)>;
struct HotkeyState {
    manager: GlobalHotKeyManager,
    keys: Registered,
    scroll: Option<ScrollKeys>,
}

/// Enter and Escape registered only while a scrolling capture runs, so they work while
/// the page (not our panel) has the keyboard.
struct ScrollKeys {
    enter: HotKey,
    escape: HotKey,
    finish: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
}

thread_local! {
    /// The app that was frontmost before a capture took over the screen.
    #[cfg(target_os = "macos")]
    static PREVIOUS_APP: std::cell::RefCell<Option<Retained<NSRunningApplication>>> =
        const { std::cell::RefCell::new(None) };
    #[cfg(target_os = "macos")]
    static SHELF: std::cell::RefCell<Vec<Retained<objc2_foundation::NSObject>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// The manager along with each registered key and what it does.
    static HOTKEYS: std::cell::RefCell<Option<HotkeyState>> = const { std::cell::RefCell::new(None) };
}

/// Installs the menu-bar item and the global shortcuts, and returns the hotkey manager so it
/// lives as long as the app.
#[cfg(target_os = "macos")]
pub fn install(sender: Sender<Command>, waker: Waker) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    install_status_item(mtm, sender.clone(), waker.clone());
    install_cursor_monitor();
    register_hotkeys(sender, waker);
}

#[cfg(target_os = "macos")]
fn install_status_item(mtm: MainThreadMarker, sender: Sender<Command>, waker: Waker) {
    let delegate = TrayDelegate::new(mtm, sender, waker);
    let testing = std::env::var_os("PINSHOT_CPUI_TEST").is_some();
    let status_bar = NSStatusBar::systemStatusBar();
    let item = status_bar.statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = item.button(mtm) {
        let symbol = if testing { "hammer" } else { "camera.aperture" };
        if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(symbol),
            None,
        ) {
            image.setTemplate(true);
            button.setImage(Some(&image));
        } else {
            button.setTitle(ns_string!("P"));
        }
    }

    let menu = NSMenu::initWithTitle(
        NSMenu::alloc(mtm),
        &NSString::from_str(if testing { "PinShot Test" } else { "PinShot" }),
    );
    let entries: [(&str, &str, objc2::runtime::Sel); 5] = [
        (tr("截图", "Capture"), "", sel!(capture:)),
        (
            tr("贴出最近一次截图", "Pin last capture"),
            "",
            sel!(pinLast:),
        ),
        (tr("历史记录…", "History…"), "", sel!(history:)),
        (tr("设置…", "Settings…"), "", sel!(settings:)),
        (tr("退出 PinShot", "Quit PinShot"), "", sel!(quit:)),
    ];
    let target = Retained::as_ptr(&delegate) as *mut AnyObject;
    for (title, key, action) in entries {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(key),
            )
        };
        unsafe { item.setTarget(Some(&*target)) };
        menu.addItem(&item);
    }
    item.setMenu(Some(&menu));
    SHELF.with(|shelf| {
        shelf.borrow_mut().push(Retained::into_super(item));
        shelf.borrow_mut().push(Retained::into_super(delegate));
    });
}

#[cfg(target_os = "macos")]
use objc2::define_class;

#[cfg(target_os = "macos")]
struct TrayIvars {
    sender: Sender<Command>,
    waker: Waker,
}

#[cfg(target_os = "macos")]
define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = objc2::MainThreadOnly]
    #[ivars = TrayIvars]
    struct TrayDelegate;

    unsafe impl NSObjectProtocol for TrayDelegate {}

    #[cfg(target_os = "macos")]
    impl TrayDelegate {
        #[unsafe(method(capture:))]
        fn capture(&self, _sender: Option<&AnyObject>) {
            self.send(Command::Capture);
        }

        #[unsafe(method(pinLast:))]
        fn pin_last(&self, _sender: Option<&AnyObject>) {
            self.send(Command::PinLast);
        }

        #[unsafe(method(history:))]
        fn history(&self, _sender: Option<&AnyObject>) {
            self.send(Command::ShowHistory);
        }

        #[unsafe(method(settings:))]
        fn settings(&self, _sender: Option<&AnyObject>) {
            self.send(Command::ShowSettings);
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: Option<&AnyObject>) {
            self.send(Command::Quit);
        }
    }
);

impl TrayDelegate {
    fn new(mtm: MainThreadMarker, sender: Sender<Command>, waker: Waker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TrayIvars { sender, waker });
        unsafe { objc2::msg_send![super(this), init] }
    }

    fn send(&self, command: Command) {
        let _ = self.ivars().sender.send(command);
        self.ivars().waker.wake();
    }
}

fn register_hotkeys(sender: Sender<Command>, waker: Waker) {
    let Ok(manager) = GlobalHotKeyManager::new() else {
        return;
    };
    let keys = configured_keys();
    for key in &keys {
        let _ = manager.register(*key);
    }
    HOTKEYS.with(|slot| {
        *slot.borrow_mut() = Some(HotkeyState {
            manager,
            keys: keys
                .iter()
                .map(|key| (*key, key.id() == keys[0].id()))
                .collect(),
            scroll: None,
        });
    });
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        if event.state() != HotKeyState::Pressed {
            return;
        }
        let scroll = HOTKEYS.with(|slot| {
            let borrowed = slot.borrow();
            let state = borrowed.as_ref()?;
            let keys = state.scroll.as_ref()?;
            if event.id() == keys.enter.id() {
                keys.finish.store(true, Ordering::SeqCst);
                Some(true)
            } else if event.id() == keys.escape.id() {
                keys.cancel.store(true, Ordering::SeqCst);
                Some(true)
            } else {
                Some(false)
            }
        });
        match scroll {
            Some(true) => return,
            Some(false) => {}
            None => {}
        }
        let snip = HOTKEYS.with(|slot| {
            let borrowed = slot.borrow();
            let keys = borrowed.as_ref().map(|state| &state.keys)?;
            keys.iter()
                .find(|(key, _)| key.id() == event.id())
                .map(|(_, snip)| *snip)
        });
        match snip {
            Some(true) => {
                let _ = sender.send(Command::Capture);
                waker.wake();
            }
            Some(false) => {
                let _ = sender.send(Command::PinLast);
                waker.wake();
            }
            None => {}
        }
    }));
}

fn configured_keys() -> Vec<HotKey> {
    let (config, _) = Config::load();
    let snip = config
        .general
        .hotkey_snip
        .parse::<HotKey>()
        .unwrap_or_else(|_| HotKey::new(None::<Modifiers>, Code::F1));
    let paste = config
        .general
        .hotkey_paste
        .parse::<HotKey>()
        .unwrap_or_else(|_| HotKey::new(None::<Modifiers>, Code::F3));
    vec![snip, paste]
}

/// Stops the global shortcuts while a new one is being recorded.
pub fn suspend_hotkeys() {
    HOTKEYS.with(|slot| {
        let borrowed = slot.borrow();
        let Some(state) = borrowed.as_ref() else {
            return;
        };
        let keys: Vec<HotKey> = state.keys.iter().map(|(key, _)| *key).collect();
        let _ = state.manager.unregister_all(&keys);
    });
}

/// Registers Enter and Escape for the duration of a scrolling capture.
pub fn register_scroll_keys(finish: Arc<AtomicBool>, cancel: Arc<AtomicBool>) {
    let enter = HotKey::new(None, Code::Enter);
    let escape = HotKey::new(None, Code::Escape);
    HOTKEYS.with(|slot| {
        let mut borrowed = slot.borrow_mut();
        let Some(state) = borrowed.as_mut() else {
            return;
        };
        let _ = state.manager.register(enter);
        let _ = state.manager.register(escape);
        state.scroll = Some(ScrollKeys {
            enter,
            escape,
            finish,
            cancel,
        });
    });
}

/// Removes the Enter/Escape keys after the scrolling capture ends.
pub fn unregister_scroll_keys() {
    HOTKEYS.with(|slot| {
        let mut borrowed = slot.borrow_mut();
        let Some(state) = borrowed.as_mut() else {
            return;
        };
        let Some(scroll) = state.scroll.take() else {
            return;
        };
        let _ = state.manager.unregister(scroll.enter);
        let _ = state.manager.unregister(scroll.escape);
    });
}

/// Registers the shortcuts in the config again, after they were changed or re-enabled.
pub fn reload_hotkeys() {
    let mut fresh = None;
    HOTKEYS.with(|slot| {
        let borrowed = slot.borrow();
        let Some(state) = borrowed.as_ref() else {
            return;
        };
        let old_keys: Vec<HotKey> = state.keys.iter().map(|(key, _)| *key).collect();
        let _ = state.manager.unregister_all(&old_keys);
        let keys = configured_keys();
        for key in &keys {
            let _ = state.manager.register(*key);
        }
        fresh = Some(keys);
    });
    let Some(keys) = fresh else {
        return;
    };
    HOTKEYS.with(|slot| {
        let mut borrowed = slot.borrow_mut();
        if let Some(state) = borrowed.as_mut() {
            state.keys = keys
                .iter()
                .map(|key| (*key, key.id() == keys[0].id()))
                .collect();
        }
    });
}

/// Grabs every display for a new capture.
pub fn capture_session() -> Result<pinshot_app::Session, String> {
    let backend = pinshot_capture::system();
    if backend.permission() == pinshot_capture::Permission::Denied {
        pinshot_capture::request_screen_access();
        return Err(tr(
            "PinShot 需要「屏幕录制」权限。授权后请退出并重新打开 PinShot。",
            "PinShot needs Screen Recording permission. Allow it, then relaunch PinShot.",
        )
        .to_string());
    }
    let (config, _) = Config::load();
    pinshot_app::Session::start(backend.as_ref(), config).map_err(|error| error.to_string())
}

#[cfg(target_os = "macos")]
pub fn choose_directory() -> Option<PathBuf> {
    let mtm = MainThreadMarker::new()?;
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(false);
    panel.setCanChooseDirectories(true);
    panel.setAllowsMultipleSelection(false);
    if panel.runModal() != NSModalResponseOK {
        return None;
    }
    let url = panel.URL()?;
    let path = url.path()?;
    Some(PathBuf::from(path.to_string()))
}

#[cfg(target_os = "macos")]
pub fn set_launch_at_login(enabled: bool) {
    let Ok(home) = std::env::var("HOME") else {
        return;
    };
    let path = PathBuf::from(home)
        .join("Library")
        .join("LaunchAgents")
        .join("ai.pinshot.desktop.plist");
    if !enabled {
        let _ = std::fs::remove_file(path);
        return;
    }
    let Ok(executable) = std::env::current_exe() else {
        return;
    };
    let app = executable
        .parent()
        .and_then(|path| path.parent())
        .and_then(|path| path.parent())
        .unwrap_or(&executable);
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>ai.pinshot.desktop</string>
<key>ProgramArguments</key><array><string>/usr/bin/open</string><string>-g</string><string>-a</string><string>{}</string></array>
<key>RunAtLoad</key><true/>
<key>LoadToSessionType</key><string>Aqua</string>
</dict></plist>
"#,
        app.display()
    );
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, plist);
}

pub fn read_capture_png(item: &pinshot_store::CaptureRow) -> Option<Vec<u8>> {
    let directory = pinshot_core::config::data_dir().join("history");
    let store = pinshot_store::Store::open(&directory).ok()?;
    store.read_blob(item.blob_hash.as_ref()?).ok()
}

pub fn copy_png(png: &[u8]) -> bool {
    pinshot_app::decode_png(png)
        .ok()
        .and_then(|image| pinshot_app::copy_to_clipboard(&image).ok())
        .is_some()
}

/// Saves after asking for a folder. `None` means the user cancelled the panel; `Some(Err)`
/// is a real write failure and should be shown to the user.
pub fn save_png(png: &[u8]) -> Option<Result<PathBuf, String>> {
    let directory = choose_directory()?;
    Some(pinshot_app::write_file(&directory, None, png).map_err(|error| error.to_string()))
}

#[cfg(target_os = "macos")]
pub fn alert(message: &str) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let alert = objc2_app_kit::NSAlert::new(mtm);
    alert.setMessageText(ns_string!("PinShot"));
    alert.setInformativeText(&NSString::from_str(message));
    alert.runModal();
}

/// Mouse position in the global, top-left-origin space used by `Ui::window_position`.
/// Only the pin drag uses this; the capture overlay keeps cpui's window-relative pointer.
#[cfg(target_os = "macos")]
pub fn mouse_location() -> (f32, f32) {
    let Some(mtm) = MainThreadMarker::new() else {
        return (0.0, 0.0);
    };
    let point = NSEvent::mouseLocation();
    let screens = NSScreen::screens(mtm);
    let mut top = f64::NEG_INFINITY;
    for screen in screens.iter() {
        let frame = screen.frame();
        top = top.max(frame.origin.y + frame.size.height);
    }
    if !top.is_finite() {
        top = 0.0;
    }
    (point.x as f32, (top - point.y) as f32)
}

/// Writes cursor diagnostics when `/tmp/pinshot-cursor-debug` exists, deduplicated so a
/// slow mouse move does not flood the log. This is a debugging aid, not normal behaviour.
pub fn debug_cursor(tag: &str, detail: &str) {
    use std::io::Write;
    if std::fs::metadata("/tmp/pinshot-cursor-debug").is_err() {
        return;
    }
    thread_local! {
        static LAST: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    }
    let message = format!("{tag} {detail}");
    LAST.with(|last| {
        if *last.borrow() == message {
            return;
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open("/tmp/pinshot-cursor.log")
        {
            let _ = writeln!(file, "{message}");
        }
        *last.borrow_mut() = message;
    });
}

thread_local! {
    /// Whether the pointer is currently over a clickable toolbar button.
    static HAND_TARGET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Tells the mouse monitor which cursor to show. The capture overlay is a transparent,
/// borderless, topmost window; macOS does not apply winit's window cursor to it reliably,
/// so the cursor is set directly from a local mouse event monitor instead.
pub fn set_hand_target(hand: bool) {
    HAND_TARGET.with(|slot| slot.set(hand));
}

/// Installs a local mouse-moved monitor that applies the desired cursor on every move.
/// This has to live as long as the app, so the block and monitor are intentionally leaked.
#[cfg(target_os = "macos")]
pub fn install_cursor_monitor() {
    let handler: RcBlock<dyn Fn(NonNull<NSEvent>) -> *mut NSEvent> =
        RcBlock::new(|event: NonNull<NSEvent>| {
            if HAND_TARGET.with(|slot| slot.get()) {
                NSCursor::pointingHandCursor().set();
            } else {
                NSCursor::arrowCursor().set();
            }
            event.as_ptr()
        });
    let monitor = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::MouseMoved, &handler)
    };
    std::mem::forget(handler);
    std::mem::forget(monitor);
}

/// Sets the pointing-hand cursor directly. cpui already sets a window cursor on hover,
/// but on some macOS windows that update does not reach the system immediately; this is a
/// harmless fallback that makes buttons reliably show a hand.
#[cfg(target_os = "macos")]
pub fn hand_cursor_now() {
    NSCursor::pointingHandCursor().set();
}

/// Remembers which app had the keyboard before an overlay opened, so it can have it back
/// when the overlay closes.
#[cfg(target_os = "macos")]
pub fn remember_frontmost() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let workspace = NSWorkspace::sharedWorkspace();
    let front = workspace.frontmostApplication();
    let own = NSRunningApplication::currentApplication();
    let front = front.filter(|app| app.processIdentifier() != own.processIdentifier());
    PREVIOUS_APP.with(|slot| *slot.borrow_mut() = front);
    let _ = mtm;
}

/// Returns the keyboard to the app remembered by [`remember_frontmost`].
#[cfg(target_os = "macos")]
pub fn restore_frontmost() {
    let previous = PREVIOUS_APP.with(|slot| slot.borrow_mut().take());
    if let Some(previous) = previous {
        #[allow(deprecated)]
        previous.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows);
    }
}

#[cfg(target_os = "macos")]
pub fn activate() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    app.activate();
    let running = objc2_app_kit::NSRunningApplication::currentApplication();
    #[allow(deprecated)]
    running.activateWithOptions(
        objc2_app_kit::NSApplicationActivationOptions::ActivateIgnoringOtherApps,
    );
}

// ── Windows ──────────────────────────────────────────────────────────────────
// The UI code above is shared; only the platform glue differs. The global hotkeys,
// capture backend, store and clipboard are already cross-platform.

#[cfg(windows)]
thread_local! {
    static PREVIOUS_WINDOW: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

#[cfg(windows)]
pub fn install(sender: Sender<Command>, waker: Waker) {
    use tray_icon::menu::{Menu, MenuEvent, MenuItem};
    use tray_icon::{Icon, TrayIconBuilder};

    let capture = MenuItem::new("截图(&S)", true, None);
    let pin_last = MenuItem::new("贴出最近一次截图(&P)", true, None);
    let settings = MenuItem::new("设置(&G)", true, None);
    let history = MenuItem::new("历史记录(&H)", true, None);
    let quit = MenuItem::new("退出(&Q)", true, None);
    let menu = Menu::new();
    let _ = menu.append(&capture);
    let _ = menu.append(&pin_last);
    let _ = menu.append(&settings);
    let _ = menu.append(&history);
    let _ = menu.append(&quit);

    let ids = [
        capture.id().clone(),
        pin_last.id().clone(),
        settings.id().clone(),
        history.id().clone(),
        quit.id().clone(),
    ];
    let tx = sender.clone();
    let wk = waker.clone();
    MenuEvent::set_event_handler(Some(move |event| {
        let command = if event.id == ids[0] {
            Some(Command::Capture)
        } else if event.id == ids[1] {
            Some(Command::PinLast)
        } else if event.id == ids[2] {
            Some(Command::ShowSettings)
        } else if event.id == ids[3] {
            Some(Command::ShowHistory)
        } else if event.id == ids[4] {
            Some(Command::Quit)
        } else {
            None
        };
        if let Some(command) = command {
            let _ = tx.send(command);
            wk.wake();
        }
    }));

    let mut builder = TrayIconBuilder::new().with_menu(Box::new(menu));
    let mut pixels = Vec::with_capacity(16 * 16 * 4);
    for _ in 0..16 * 16 {
        pixels.extend_from_slice(&[0x2f, 0x6f, 0xff, 0xff]);
    }
    if let Ok(icon) = Icon::from_rgba(pixels, 16, 16) {
        builder = builder.with_icon(icon);
    }
    if let Ok(tray) = builder.build() {
        std::mem::forget(tray);
    }
    // Menu items must live as long as the tray icon.
    std::mem::forget((capture, pin_last, settings, history, quit));

    register_hotkeys(sender, waker);
}

#[cfg(windows)]
pub fn choose_directory() -> Option<PathBuf> {
    rfd::FileDialog::new().pick_folder()
}

#[cfg(windows)]
pub fn set_launch_at_login(_enabled: bool) {
    // TODO: write/remove HKCU\Software\Microsoft\Windows\CurrentVersion\Run once the
    // Windows installer lays down a stable executable path.
}

#[cfg(windows)]
pub fn alert(message: &str) {
    let _ = rfd::MessageDialog::new()
        .set_title("PinShot")
        .set_description(message)
        .show();
}

#[cfg(windows)]
pub fn mouse_location() -> (f32, f32) {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut point = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut point) };
    (point.x as f32, point.y as f32)
}

// winit applies window cursors directly on Windows; no event monitor is needed.
#[cfg(windows)]
pub fn install_cursor_monitor() {}

#[cfg(windows)]
pub fn hand_cursor_now() {}

#[cfg(windows)]
pub fn remember_frontmost() {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    PREVIOUS_WINDOW.with(|slot| slot.set(unsafe { GetForegroundWindow() } as isize));
}

#[cfg(windows)]
pub fn restore_frontmost() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetForegroundWindow, ShowWindow, SW_SHOW};
    let window = PREVIOUS_WINDOW.with(|slot| slot.replace(0));
    if window != 0 {
        unsafe {
            ShowWindow(window as _, SW_SHOW);
            SetForegroundWindow(window as _);
        }
    }
}

#[cfg(windows)]
pub fn activate() {}
