use std::cell::{OnceCell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSBezierPath, NSButton, NSColor, NSEvent, NSEventMask, NSImage, NSImageScaling,
    NSImageView, NSTextField, NSView, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::{
    MainThreadMarker, NSData, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};
use pinshot_app::scrolling::stitch_images_tolerant;
use pinshot_capture::system;
use pinshot_core::{Config, Image, Monitor, Rect};
use pinshot_stitch::StitchOptions;

use crate::scene::RectF;

/// Incremented by the global scroll monitor; the capture loop grabs right after a wheel
/// event instead of at arbitrary timer ticks, so fast flicks leave overlapping frames.
static SCROLL_TICK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static SCROLL_MONITOR: std::sync::Mutex<Option<usize>> = std::sync::Mutex::new(None);

thread_local! {
    static RESULT: RefCell<Option<Retained<LongResultController>>> =
        const { RefCell::new(None) };
    /// The floating "finish / cancel" panel shown while scrolling.
    static HUD: RefCell<Option<(Retained<crate::OverlayWindow>, Retained<HudController>)>> =
        const { RefCell::new(None) };
}

pub(crate) fn start(monitor: Monitor, area: RectF, scale: f32) {
    // No confirmation dialog: the floating panel below already explains what to do and
    // carries Finish/Cancel, which is quicker and matches the rest of the capture flow.
    start_confirmed(monitor, area, scale);
}

/// Same as [`start`] after the confirmation dialog; also used by `--demo-scroll`.
pub(crate) fn start_confirmed(monitor: Monitor, area: RectF, scale: f32) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    crate::close_overlays();
    crate::CAPTURE_BUSY.store(true, Ordering::SeqCst);

    let finish = Arc::new(AtomicBool::new(false));
    let cancel = Arc::new(AtomicBool::new(false));
    crate::register_scroll_keys(finish.clone(), cancel.clone());
    install_scroll_monitor();
    show_hud(mtm, finish.clone(), cancel.clone(), hud_origin(mtm, area));
    crate::debug_log(&format!(
        "scroll: start area=({:.0},{:.0} {:.0}x{:.0})",
        area.x, area.y, area.w, area.h
    ));

    std::thread::spawn(move || {
        let backend = system();
        let rect = Rect::new(
            area.x.round() as i32,
            area.y.round() as i32,
            area.w.round().max(1.0) as u32,
            area.h.round().max(1.0) as u32,
        );
        let deadline = Instant::now() + Duration::from_secs(180);
        let mut frames: Vec<Image> = Vec::new();
        let mut grab_time = Duration::ZERO;
        let debug = std::env::var_os("PINSHOT_DEBUG_STATE").is_some();
        // A full-screen grab takes tens of milliseconds; keeping at most 100 frames caps
        // memory (a 1440×630 crop is ~3.6 MB) without losing usable overlap.
        const MAX_FRAMES: usize = 100;
        while Instant::now() < deadline && frames.len() < MAX_FRAMES {
            if finish.load(Ordering::SeqCst) || cancel.load(Ordering::SeqCst) {
                break;
            }
            let started = Instant::now();
            // Wait for a wheel event, but never longer than 120 ms so keyboard scrolling
            // still produces frames.
            let deadline = Instant::now() + Duration::from_millis(120);
            while Instant::now() < deadline
                && !finish.load(Ordering::SeqCst)
                && !cancel.load(Ordering::SeqCst)
            {
                let before = SCROLL_TICK.load(Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(12));
                if SCROLL_TICK.load(Ordering::SeqCst) != before {
                    break;
                }
            }
            let grab_started = Instant::now();
            if let Ok(frame) = backend.grab_rect(&monitor, rect) {
                grab_time += grab_started.elapsed();
                if !frame.rgba.is_empty() && !same_frame(frames.last(), &frame) {
                    if let Ok(dir) = std::env::var("PINSHOT_SCROLL_DUMP") {
                        if frames.len().is_multiple_of(4) {
                            if let Ok(png) = pinshot_app::encode_png(&frame) {
                                let _ = std::fs::write(
                                    format!("{dir}/frame_{:03}.png", frames.len()),
                                    png,
                                );
                            }
                        }
                    }
                    frames.push(frame);
                }
            }
            let elapsed = started.elapsed();
            if elapsed < Duration::from_millis(30) {
                std::thread::sleep(Duration::from_millis(30) - elapsed);
            }
        }
        crate::debug_log(&format!(
            "scroll: loop ended frames={} avg_grab={}ms finish={} cancel={}",
            frames.len(),
            grab_time.as_millis() / frames.len().max(1) as u128,
            finish.load(Ordering::SeqCst),
            cancel.load(Ordering::SeqCst)
        ));
        if debug {
            use std::io::Write as _;
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open("/tmp/pinshot-state.log")
            {
                let _ = writeln!(file, "scroll loop ended frames={}", frames.len());
            }
        }
        if cancel.load(Ordering::SeqCst) {
            crate::main_async(move || {
                crate::unregister_scroll_keys();
                remove_scroll_monitor();
                close_hud();
                crate::CAPTURE_BUSY.store(false, Ordering::SeqCst);
            });
            return;
        }
        if debug {
            use std::io::Write as _;
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open("/tmp/pinshot-state.log")
            {
                let _ = writeln!(file, "scroll stitching {} frames", frames.len());
            }
        }
        if frames.len() >= 2 {
            let first = &frames[0];
            let last = &frames[frames.len() - 1];
            let changed = first
                .rgba
                .iter()
                .zip(last.rgba.iter())
                .step_by(4)
                .filter(|(a, b)| a != b)
                .count();
            crate::debug_log(&format!(
                "scroll: first vs last changed pixels={changed} total={}",
                first.width as usize * first.height as usize
            ));
        }
        crate::debug_log("scroll: stitching");
        let stitched = if frames.len() < 2 {
            Err("没有捕获到足够的滚动帧".to_owned())
        } else {
            // Slightly more tolerant than the default: a fast flick of the wheel leaves
            // little overlap, and a hard failure is worse than a small seam.
            let options = StitchOptions {
                min_overlap: 32,
                confidence: 0.8,
                ..StitchOptions::default()
            };
            let force_rows = std::env::var_os("PINSHOT_FORCE_ROW_STITCH").is_some();
            // Scrolling upward collects frames bottom-to-top; retry the reversed order.
            let stitched: Result<pinshot_core::Image, String> = if force_rows {
                crate::stitch_fallback::stitch(&frames, 16)
                    .ok_or_else(|| "row matching failed".to_owned())
            } else {
                stitch_images_tolerant(&frames, &options)
                    .map_err(|error| error.to_string())
                    .or_else(|first_error| {
                        let loose = StitchOptions {
                            min_overlap: 16,
                            confidence: 0.6,
                            min_motion_columns: 0.05,
                            motion_column_threshold: 2,
                            ..StitchOptions::default()
                        };
                        stitch_images_tolerant(&frames, &loose)
                            .map_err(|error| error.to_string())
                            .or_else(|_| {
                                crate::stitch_fallback::stitch(&frames, 16).ok_or(first_error)
                            })
                            .inspect(|_| crate::debug_log("scroll: row-hash fallback succeeded"))
                    })
            };
            match stitched {
                Ok(image) => {
                    let width = image.width;
                    let height = image.height;
                    match pinshot_app::encode_png(&image) {
                        Ok(png) => Ok((png, width, height)),
                        Err(error) => Err(error.to_string()),
                    }
                }
                Err(error) => Err(error.to_string()),
            }
        };
        if debug {
            use std::io::Write as _;
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open("/tmp/pinshot-state.log")
            {
                let _ = writeln!(
                    file,
                    "scroll stitched ok={} size={:?}",
                    stitched.is_ok(),
                    stitched.as_ref().map(|(png, w, h)| (png.len(), *w, *h))
                );
            }
        }
        crate::debug_log(&match &stitched {
            Ok((png, width, height)) => {
                format!("scroll: ok {}x{} {} bytes", width, height, png.len())
            }
            Err(error) => format!("scroll: failed {error}"),
        });
        match stitched {
            Ok((png, width, height)) => {
                crate::main_async(move || {
                    crate::unregister_scroll_keys();
                    remove_scroll_monitor();
                    close_hud();
                    crate::CAPTURE_BUSY.store(false, Ordering::SeqCst);
                    show_result(png, width, height, scale);
                });
            }
            Err(error) => {
                crate::main_async(move || {
                    crate::unregister_scroll_keys();
                    remove_scroll_monitor();
                    close_hud();
                    crate::CAPTURE_BUSY.store(false, Ordering::SeqCst);
                    crate::show_error(&error);
                });
            }
        }
    });
}

struct HudIvars {
    finish: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the controller has no Drop.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = HudIvars]
    struct HudController;

    unsafe impl NSObjectProtocol for HudController {}

    impl HudController {
        #[unsafe(method(finishHud:))]
        fn finish_hud(&self, _sender: Option<&AnyObject>) {
            self.ivars().finish.store(true, Ordering::SeqCst);
        }

        #[unsafe(method(cancelHud:))]
        fn cancel_hud(&self, _sender: Option<&AnyObject>) {
            self.ivars().cancel.store(true, Ordering::SeqCst);
        }
    }
);

define_class!(
    // SAFETY: NSView has no subclassing requirements, and the panel has no Drop.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    struct HudPanel;

    impl HudPanel {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let bounds = self.bounds();
            let frame = NSRect::new(
                NSPoint::new(bounds.origin.x + 1.0, bounds.origin.y + 1.0),
                NSSize::new(bounds.size.width - 2.0, bounds.size.height - 2.0),
            );
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(frame, 12.0, 12.0);
            NSColor::colorWithSRGBRed_green_blue_alpha(0.11, 0.11, 0.12, 0.96).setFill();
            path.fill();
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.16).setStroke();
            path.setLineWidth(1.0);
            path.stroke();
        }
    }
);

/// Places the panel just outside the captured area when there is room, so it never ends up
/// inside the stitched frames.
fn hud_origin(mtm: MainThreadMarker, area: RectF) -> NSPoint {
    let screen = objc2_app_kit::NSScreen::mainScreen(mtm)
        .map(|screen| screen.visibleFrame())
        .unwrap_or(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(1200.0, 800.0),
        ));
    let width = 430.0;
    let height = 104.0;
    let top = screen.origin.y + screen.size.height;
    let area_left = screen.origin.x + area.x;
    let area_top = top - area.y;
    let area_bottom = area_top - area.h;
    let x = (area_left + (area.w - width) / 2.0).clamp(
        screen.origin.x + 16.0,
        screen.origin.x + screen.size.width - width - 16.0,
    );
    let y = if area_bottom - height - 16.0 >= screen.origin.y {
        area_bottom - height - 16.0
    } else if area_top + height + 16.0 <= top {
        area_top + 16.0
    } else {
        screen.origin.y + 16.0
    };
    NSPoint::new(x, y)
}

fn show_hud(
    mtm: MainThreadMarker,
    finish: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    origin: NSPoint,
) {
    let width = 430.0;
    let height = 104.0;
    let frame = NSRect::new(origin, NSSize::new(width, height));
    let window = crate::OverlayWindow::create(mtm, frame, NSWindowStyleMask::Borderless);
    unsafe { window.setReleasedWhenClosed(false) };
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window.setHasShadow(true);
    window.setLevel(1001);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );

    let controller = HudController::alloc(mtm).set_ivars(HudIvars { finish, cancel });
    let controller: Retained<HudController> = unsafe { msg_send![super(controller), init] };

    let panel = HudPanel::alloc(mtm).set_ivars(());
    let panel: Retained<HudPanel> = unsafe {
        msg_send![
            super(panel),
            initWithFrame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height))
        ]
    };
    window.setContentView(Some(&panel));

    let title = NSTextField::labelWithString(
        &NSString::from_str(crate::locale::tr("正在滚动截屏", "Scrolling capture")),
        mtm,
    );
    title.setFont(Some(&objc2_app_kit::NSFont::boldSystemFontOfSize(13.0)));
    title.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
        0.96, 0.96, 0.97, 1.0,
    )));
    title.setFrame(NSRect::new(
        NSPoint::new(18.0, 54.0),
        NSSize::new(250.0, 20.0),
    ));
    panel.addSubview(&title);

    let hint = NSTextField::labelWithString(
        &NSString::from_str(crate::locale::tr(
            "正常滚动页面，按 Enter 或点「完成」结束 · 最多 60 秒",
            "Scroll the page, press Enter or Finish · up to 60s",
        )),
        mtm,
    );
    hint.setFont(Some(&objc2_app_kit::NSFont::systemFontOfSize(11.0)));
    hint.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
        0.62, 0.62, 0.66, 1.0,
    )));
    hint.setFrame(NSRect::new(
        NSPoint::new(18.0, 34.0),
        NSSize::new(300.0, 18.0),
    ));
    panel.addSubview(&hint);

    let target = Retained::as_ptr(&controller) as *mut AnyObject;
    let finish_button = unsafe {
        NSButton::buttonWithTitle_target_action(
            &NSString::from_str(crate::locale::tr("完成", "Finish")),
            Some(&*target),
            Some(sel!(finishHud:)),
            mtm,
        )
    };
    finish_button.setFrame(NSRect::new(
        NSPoint::new(width - 158.0, 10.0),
        NSSize::new(70.0, 26.0),
    ));
    finish_button.setKeyEquivalent(&NSString::from_str("\r"));
    finish_button.setBezelColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
        0.91, 0.27, 0.17, 1.0,
    )));
    panel.addSubview(&finish_button);

    let cancel_button = unsafe {
        NSButton::buttonWithTitle_target_action(
            &NSString::from_str(crate::locale::tr("取消", "Cancel")),
            Some(&*target),
            Some(sel!(cancelHud:)),
            mtm,
        )
    };
    cancel_button.setFrame(NSRect::new(
        NSPoint::new(width - 82.0, 10.0),
        NSSize::new(64.0, 26.0),
    ));
    panel.addSubview(&cancel_button);

    HUD.with(|slot| *slot.borrow_mut() = Some((window.clone(), controller)));
    window.makeKeyAndOrderFront(None);
    NSApplication::sharedApplication(mtm).activate();
}

/// Renders the scroll-capture panel offscreen, without starting a capture.
pub(crate) fn render_hud_snapshot(path: &str) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let screen = objc2_app_kit::NSScreen::mainScreen(mtm)
        .map(|screen| screen.visibleFrame())
        .unwrap_or(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(1200.0, 800.0),
        ));
    show_hud(
        mtm,
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
        NSPoint::new(
            screen.origin.x + (screen.size.width - 430.0) / 2.0,
            screen.origin.y + screen.size.height - 144.0,
        ),
    );
    let window = HUD.with(|slot| slot.borrow().as_ref().map(|(window, _)| window.clone()));
    let Some(window) = window else {
        return;
    };
    if let Some(content) = window.contentView() {
        crate::snapshot_view(&content, path);
    }
}

/// Cheap duplicate check: sampled bytes only, so a static stretch does not fill the frame
/// budget with copies.
fn same_frame(previous: Option<&pinshot_core::Image>, next: &pinshot_core::Image) -> bool {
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
    // Under 0.5% sampled bytes changed: treat as the same frame.
    different * 200 < sampled
}

fn install_scroll_monitor() {
    let handler = block2::RcBlock::new(|_event: std::ptr::NonNull<NSEvent>| {
        SCROLL_TICK.fetch_add(1, Ordering::SeqCst);
    });
    let monitor =
        NSEvent::addGlobalMonitorForEventsMatchingMask_handler(NSEventMask::ScrollWheel, &handler);
    if let Some(monitor) = monitor {
        let pointer = Retained::as_ptr(&monitor) as usize;
        // Leak-free: the monitor object is retained until remove_scroll_monitor.
        std::mem::forget(monitor);
        *SCROLL_MONITOR.lock().unwrap() = Some(pointer);
    }
}

fn remove_scroll_monitor() {
    let pointer = SCROLL_MONITOR.lock().unwrap().take();
    if let Some(pointer) = pointer {
        let monitor = unsafe { Retained::from_raw(pointer as *mut AnyObject) };
        if let Some(monitor) = monitor {
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
    }
}

fn close_hud() {
    let hud = HUD.with(|slot| slot.borrow_mut().take());
    if let Some((window, _controller)) = hud {
        window.orderOut(None);
        window.close();
    }
}

pub(crate) fn show_result(png: Vec<u8>, width: u32, height: u32, scale: f32) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    RESULT.with(|slot| {
        let controller = LongResultController::new(mtm, png, width, height, scale);
        controller.build(mtm);
        NSApplication::sharedApplication(mtm).activate();
        *slot.borrow_mut() = Some(controller);
    });
}

struct LongResultIvars {
    png: Arc<Vec<u8>>,
    width: u32,
    height: u32,
    scale: f32,
    window: OnceCell<Retained<NSWindow>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the controller has no Drop.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = LongResultIvars]
    struct LongResultController;

    unsafe impl NSObjectProtocol for LongResultController {}

    impl LongResultController {
        #[unsafe(method(copyLong:))]
        fn copy_long(&self, _sender: Option<&AnyObject>) {
            if let Ok(image) = pinshot_app::decode_png(&self.ivars().png) {
                if let Err(error) = pinshot_app::copy_to_clipboard(&image) {
                    crate::show_error(&error.to_string());
                }
            }
        }

        #[unsafe(method(saveLong:))]
        fn save_long(&self, _sender: Option<&AnyObject>) {
            let (config, _) = Config::load();
            match pinshot_app::write_file(&config.export.save_dir, None, &self.ivars().png) {
                Ok(_path) => {}
                Err(error) => crate::show_error(&error.to_string()),
            }
        }

        #[unsafe(method(closeLong:))]
        fn close_long(&self, _sender: Option<&AnyObject>) {
            if let Some(window) = self.ivars().window.get() {
                window.close();
            }
        }
    }
);

impl LongResultController {
    fn new(
        mtm: MainThreadMarker,
        png: Vec<u8>,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(LongResultIvars {
            png: Arc::new(png),
            width,
            height,
            scale,
            window: OnceCell::new(),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn build(&self, mtm: MainThreadMarker) {
        let screen = objc2_app_kit::NSScreen::mainScreen(mtm)
            .map(|screen| screen.frame())
            .unwrap_or(NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(1000.0, 800.0),
            ));
        let width = screen.size.width.clamp(720.0, 1100.0);
        let height = screen.size.height.clamp(520.0, 820.0);
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height)),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Resizable,
                objc2_app_kit::NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setTitle(&NSString::from_str(crate::locale::tr(
            "PinShot 长图",
            "PinShot Long Image",
        )));
        unsafe { window.setReleasedWhenClosed(false) };
        window.setBackgroundColor(Some(
            &objc2_app_kit::NSColor::colorWithSRGBRed_green_blue_alpha(0.11, 0.11, 0.12, 1.0),
        ));
        window.center();
        let data = NSData::with_bytes(&self.ivars().png);
        if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
            let image_view = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 52.0), NSSize::new(width, height - 52.0)),
            );
            image_view.setImage(Some(&image));
            image_view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            if let Some(content) = window.contentView() {
                content.addSubview(&image_view);
            }
        }
        if let Some(content) = window.contentView() {
            let target = self as *const Self as *mut AnyObject;
            let copy = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(crate::locale::tr("复制长图", "Copy long image")),
                    Some(&*target),
                    Some(sel!(copyLong:)),
                    mtm,
                )
            };
            copy.setFrame(NSRect::new(
                NSPoint::new(12.0, 10.0),
                NSSize::new(100.0, 30.0),
            ));
            copy.setBezelColor(Some(
                &objc2_app_kit::NSColor::colorWithSRGBRed_green_blue_alpha(0.91, 0.27, 0.17, 1.0),
            ));
            content.addSubview(&copy);
            let save = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(crate::locale::tr("保存长图", "Save long image")),
                    Some(&*target),
                    Some(sel!(saveLong:)),
                    mtm,
                )
            };
            save.setFrame(NSRect::new(
                NSPoint::new(120.0, 10.0),
                NSSize::new(100.0, 30.0),
            ));
            content.addSubview(&save);
            let close = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(crate::locale::tr("关闭", "Close")),
                    Some(&*target),
                    Some(sel!(closeLong:)),
                    mtm,
                )
            };
            close.setFrame(NSRect::new(
                NSPoint::new(228.0, 10.0),
                NSSize::new(70.0, 30.0),
            ));
            content.addSubview(&close);
            let info = NSTextField::labelWithString(
                &NSString::from_str(&format!(
                    "{} × {} · {:.0}%",
                    self.ivars().width,
                    self.ivars().height,
                    self.ivars().scale * 100.0
                )),
                mtm,
            );
            info.setTextColor(Some(
                &objc2_app_kit::NSColor::colorWithSRGBRed_green_blue_alpha(0.61, 0.61, 0.64, 1.0),
            ));
            info.setFrame(NSRect::new(
                NSPoint::new(320.0, 16.0),
                NSSize::new(420.0, 20.0),
            ));
            content.addSubview(&info);
        }
        let _ = self.ivars().window.set(window.clone());
        window.makeKeyAndOrderFront(None);
        record_long(
            &self.ivars().png,
            self.ivars().width,
            self.ivars().height,
            self.ivars().scale,
        );
    }
}

fn record_long(png: &[u8], width: u32, height: u32, scale: f32) {
    let directory = pinshot_core::config::data_dir().join("history");
    if let Ok(mut store) = pinshot_store::Store::open(&directory) {
        let mut capture = pinshot_store::NewCapture::snip(width, height, scale, Arc::from(png));
        capture.kind = "scroll".into();
        let _ = store.insert_capture(capture);
    }
}
