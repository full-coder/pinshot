//! Native settings window.
//!
//! The layout mirrors the web settings page (`src/SettingsView.tsx`): a light page with a
//! title and stacked white cards, each row showing a label, an optional hint and the
//! control on the right.

use std::cell::{OnceCell, RefCell};
use std::path::PathBuf;
use std::ptr::NonNull;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSBezierPath, NSBorderType, NSButton, NSColor, NSControl,
    NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSEventMask, NSEventModifierFlags,
    NSFont, NSModalResponseOK, NSOpenPanel, NSPopUpButton, NSRectFill, NSScrollView, NSSlider,
    NSStepper, NSTextAlignment, NSTextField, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};
use pinshot_core::Config;

thread_local! {
    static CONTROLLER: RefCell<Option<Retained<SettingsController>>> =
        const { RefCell::new(None) };
    /// Tag of the shortcut button that is currently listening for a key, if any.
    static RECORDING: RefCell<Option<isize>> = const { RefCell::new(None) };
    static MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
}

const CARD_X: f64 = 20.0;
const CARD_WIDTH: f64 = 620.0;
const CARD_PAD: f64 = 16.0;
const RIGHT: f64 = CARD_X + CARD_WIDTH - CARD_PAD;

pub(crate) fn show() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    CONTROLLER.with(|slot| {
        if let Some(controller) = slot.borrow().as_ref() {
            if let Some(window) = controller.ivars().window.get() {
                window.makeKeyAndOrderFront(None);
                NSApplication::sharedApplication(mtm).activate();
                return;
            }
        }
        let controller = SettingsController::new(mtm);
        controller.build(mtm);
        NSApplication::sharedApplication(mtm).activate();
        *slot.borrow_mut() = Some(controller);
    });
}

struct SettingsIvars {
    window: OnceCell<Retained<NSWindow>>,
    value_labels: RefCell<Vec<(isize, Retained<NSTextField>)>>,
    save_field: OnceCell<Retained<NSTextField>>,
    zoom_field: OnceCell<Retained<NSTextField>>,
    zoom_stepper: OnceCell<Retained<NSStepper>>,
    shortcut_buttons: RefCell<Vec<(isize, Retained<NSButton>)>>,
}

impl Default for SettingsIvars {
    fn default() -> Self {
        Self {
            window: OnceCell::new(),
            value_labels: RefCell::new(Vec::new()),
            save_field: OnceCell::new(),
            zoom_field: OnceCell::new(),
            zoom_stepper: OnceCell::new(),
            shortcut_buttons: RefCell::new(Vec::new()),
        }
    }
}

struct PaneIvars {
    /// Card rectangles, painted behind the controls.
    cards: RefCell<Vec<NSRect>>,
}

define_class!(
    // SAFETY: NSView has no subclassing requirements, and the pane has no Drop.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = PaneIvars]
    struct SettingsPane;

    impl SettingsPane {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.965, 0.969, 0.976, 1.0).setFill();
            NSRectFill(self.bounds());
            for card in self.ivars().cards.borrow().iter() {
                let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(*card, 10.0, 10.0);
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 1.0).setFill();
                path.fill();
                NSColor::colorWithSRGBRed_green_blue_alpha(0.89, 0.90, 0.92, 1.0).setStroke();
                path.setLineWidth(1.0);
                path.stroke();
            }
        }
    }
);

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the controller has no Drop.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = SettingsIvars]
    struct SettingsController;

    unsafe impl NSObjectProtocol for SettingsController {}

    impl SettingsController {
        #[unsafe(method(changed:))]
        fn changed(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else { return };
            let control = unsafe { &*(sender as *const AnyObject as *const NSControl) };
            let tag = control.tag();
            let (mut config, _) = Config::load();
            match tag {
                1 => {
                    let popup = unsafe { &*(sender as *const AnyObject as *const NSPopUpButton) };
                    config.general.language = match popup.indexOfSelectedItem() {
                        1 => "zh".into(),
                        2 => "en".into(),
                        _ => "auto".into(),
                    };
                    if let Err(error) = config.save() {
                        crate::show_error(&format!("无法保存设置：{error}"));
                        return;
                    }
                    crate::locale::set(&config.general.language);
                    // Every row is labelled in the new language, so rebuild the page.
                    DispatchQueue::main().exec_async(|| {
                        CONTROLLER.with(|slot| {
                            slot.borrow_mut().take();
                        });
                        show();
                    });
                    return;
                }
                2 => {
                    let slider = unsafe { &*(sender as *const AnyObject as *const NSSlider) };
                    config.capture.dim = slider.doubleValue() as f32;
                    self.set_value_label(30, &format!("{}%", (slider.doubleValue() * 100.0).round()));
                }
                3 => {
                    let field = unsafe { &*(sender as *const AnyObject as *const NSTextField) };
                    let zoom = field.integerValue().clamp(2, 16);
                    field.setIntegerValue(zoom);
                    config.capture.magnifier_zoom = zoom as u32;
                    if let Some(stepper) = self.ivars().zoom_stepper.get() {
                        stepper.setIntegerValue(zoom);
                    }
                }
                13 => {
                    let stepper = unsafe { &*(sender as *const AnyObject as *const NSStepper) };
                    let zoom = stepper.integerValue().clamp(2, 16);
                    config.capture.magnifier_zoom = zoom as u32;
                    if let Some(field) = self.ivars().zoom_field.get() {
                        field.setIntegerValue(zoom);
                    }
                }
                4 => {
                    let button = unsafe { &*(sender as *const AnyObject as *const NSButton) };
                    config.general.keep_warm = button.state() == NSControlStateValueOn;
                }
                5 => {
                    let button = unsafe { &*(sender as *const AnyObject as *const NSButton) };
                    let enabled = button.state() == NSControlStateValueOn;
                    config.general.launch_at_login = enabled;
                    if let Err(error) = set_launch_at_login(enabled) {
                        crate::show_error(&format!("无法更新开机启动：{error}"));
                    }
                }
                8 => {
                    let field = unsafe { &*(sender as *const AnyObject as *const NSTextField) };
                    config.export.save_dir = PathBuf::from(field.stringValue().to_string());
                }
                9 => {
                    let field = unsafe { &*(sender as *const AnyObject as *const NSTextField) };
                    let days = field.integerValue().clamp(1, 365);
                    field.setIntegerValue(days);
                    config.history.keep_days = days as u32;
                }
                10 => {
                    let field = unsafe { &*(sender as *const AnyObject as *const NSTextField) };
                    let items = field.integerValue().clamp(10, 100_000);
                    field.setIntegerValue(items);
                    config.history.keep_items = items as u32;
                }
                _ => {}
            }
            if let Err(error) = config.save() {
                crate::show_error(&format!("无法保存设置：{error}"));
            }
        }

        #[unsafe(method(chooseSaveDir:))]
        fn choose_save_dir(&self, _sender: Option<&AnyObject>) {
            let mtm = self.mtm();
            let panel = NSOpenPanel::openPanel(mtm);
            panel.setCanChooseFiles(false);
            panel.setCanChooseDirectories(true);
            panel.setAllowsMultipleSelection(false);
            if panel.runModal() != NSModalResponseOK {
                return;
            }
            let Some(url) = panel.URL() else { return };
            let Some(path) = url.path() else { return };
            let (mut config, _) = Config::load();
            config.export.save_dir = PathBuf::from(path.to_string());
            if let Err(error) = config.save() {
                crate::show_error(&format!("无法保存目录：{error}"));
                return;
            }
            if let Some(field) = self.ivars().save_field.get() {
                field.setStringValue(&NSString::from_str(&path.to_string()));
            }
        }

        #[unsafe(method(recordShortcut:))]
        fn record_shortcut(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else { return };
            let button = unsafe { &*(sender as *const AnyObject as *const NSButton) };
            let tag = button.tag();
            stop_recording();
            RECORDING.with(|recording| *recording.borrow_mut() = Some(tag));
            button.setTitle(&NSString::from_str(crate::locale::tr(
                "按下快捷键…",
                "Press shortcut…",
            )));
            install_monitor();
        }
    }
);

impl SettingsController {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(SettingsIvars::default());
        unsafe { msg_send![super(this), init] }
    }

    fn build(&self, mtm: MainThreadMarker) {
        let width = 660.0;
        let height = 720.0;
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height)),
                NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                objc2_app_kit::NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str(crate::locale::tr("设置", "Settings")));
        window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.965, 0.969, 0.976, 1.0,
        )));
        let Some(content) = window.contentView() else {
            return;
        };

        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), content.bounds());
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDrawsBackground(false);
        scroll.setBorderType(NSBorderType::NoBorder);
        content.addSubview(&scroll);

        let allocated = SettingsPane::alloc(mtm).set_ivars(PaneIvars {
            cards: RefCell::new(Vec::new()),
        });
        let pane: Retained<SettingsPane> = unsafe {
            msg_send![
                super(allocated),
                initWithFrame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height))
            ]
        };
        self.layout(&pane, mtm);
        scroll.setDocumentView(Some(&pane));

        window.center();
        window.makeKeyAndOrderFront(None);
        let _ = self.ivars().window.set(window);
    }

    fn layout(&self, pane: &SettingsPane, mtm: MainThreadMarker) {
        let (config, _) = Config::load();
        let target = self as *const Self as *mut AnyObject;
        let mut y = 18.0;

        // Page title, with the build stamp so a stale install is obvious.
        let build = NSTextField::labelWithString(
            &NSString::from_str(&format!("构建 {}", crate::build_stamp())),
            mtm,
        );
        build.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        build.setTextColor(Some(&muted_text()));
        build.setAlignment(NSTextAlignment::Right);
        build.setFrame(NSRect::new(
            NSPoint::new(CARD_X + CARD_WIDTH - 220.0, y + 10.0),
            NSSize::new(220.0, 16.0),
        ));
        pane.addSubview(&build);

        let title = NSTextField::labelWithString(
            &NSString::from_str(crate::locale::tr("设置", "Settings")),
            mtm,
        );
        title.setFont(Some(&NSFont::boldSystemFontOfSize(17.0)));
        title.setTextColor(Some(&dark_text()));
        title.setFrame(NSRect::new(
            NSPoint::new(CARD_X, y),
            NSSize::new(400.0, 26.0),
        ));
        pane.addSubview(&title);
        y += 38.0;

        // 语言
        let card_top = y;
        let mut row = card_top + 44.0;
        let language = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(120.0, 26.0)),
            false,
        );
        language.addItemsWithTitles(&NSArray::from_retained_slice(&[
            NSString::from_str(crate::locale::tr("跟随系统", "Follow system")),
            NSString::from_str("简体中文"),
            NSString::from_str("English"),
        ]));
        language.selectItemAtIndex(match config.general.language.as_str() {
            "zh" => 1,
            "en" => 2,
            _ => 0,
        });
        unsafe { language.setTarget(Some(&*target)) };
        unsafe { language.setAction(Some(sel!(changed:))) };
        language.setTag(1);
        let mut frame = language.frame();
        frame.origin = NSPoint::new(RIGHT - frame.size.width, row - 3.0);
        language.setFrame(frame);
        pane.addSubview(&language);
        row_text(
            pane,
            mtm,
            row,
            crate::locale::tr("语言", "Language"),
            Some(crate::locale::tr(
                "立即生效，托盘菜单同步切换",
                "Applies immediately, tray menu follows",
            )),
        );
        row += 48.0;
        heading(pane, mtm, card_top, crate::locale::tr("语言", "Language"));
        y = card_bottom(pane, card_top, row) + 18.0;

        // 截图
        let card_top = y;
        let mut row = card_top + 44.0;

        row_text(
            pane,
            mtm,
            row,
            crate::locale::tr("选区外遮罩", "Outside dim"),
            Some(crate::locale::tr(
                "0 表示不遮罩，1 表示全黑",
                "0 = none, 1 = black",
            )),
        );
        let dim = unsafe {
            NSSlider::sliderWithValue_minValue_maxValue_target_action(
                config.capture.dim as f64,
                0.0,
                1.0,
                Some(&*target),
                Some(sel!(changed:)),
                mtm,
            )
        };
        dim.setFrame(NSRect::new(
            NSPoint::new(RIGHT - 44.0 - 8.0 - 160.0, row + 3.0),
            NSSize::new(160.0, 24.0),
        ));
        dim.setTag(2);
        pane.addSubview(&dim);
        self.add_value_label(
            pane,
            mtm,
            row,
            30,
            &format!("{}%", (config.capture.dim * 100.0).round()),
            RIGHT - 44.0,
        );
        row += 48.0;

        divider(pane, row - 9.0);
        row_text(
            pane,
            mtm,
            row,
            crate::locale::tr("放大镜倍率", "Magnifier"),
            Some("2–16"),
        );
        let zoom = NSTextField::initWithFrame(
            NSTextField::alloc(mtm),
            NSRect::new(
                NSPoint::new(RIGHT - 76.0, row - 2.0),
                NSSize::new(76.0, 26.0),
            ),
        );
        zoom.setIntegerValue(config.capture.magnifier_zoom as isize);
        zoom.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        zoom.setTag(3);
        unsafe { zoom.setTarget(Some(&*target)) };
        unsafe { zoom.setAction(Some(sel!(changed:))) };
        pane.addSubview(&zoom);
        let _ = self.ivars().zoom_field.set(zoom);
        let stepper = NSStepper::initWithFrame(
            NSStepper::alloc(mtm),
            NSRect::new(
                NSPoint::new(RIGHT - 76.0 - 20.0, row - 2.0),
                NSSize::new(16.0, 26.0),
            ),
        );
        stepper.setMinValue(2.0);
        stepper.setMaxValue(16.0);
        stepper.setIncrement(1.0);
        stepper.setValueWraps(false);
        stepper.setIntegerValue(config.capture.magnifier_zoom as isize);
        stepper.setTag(13);
        unsafe { stepper.setTarget(Some(&*target)) };
        unsafe { stepper.setAction(Some(sel!(changed:))) };
        pane.addSubview(&stepper);
        let _ = self.ivars().zoom_stepper.set(stepper);
        row += 48.0;

        divider(pane, row - 9.0);
        row_text(
            pane,
            mtm,
            row,
            crate::locale::tr("滚动截屏", "Scrolling capture"),
            Some(crate::locale::tr(
                "在选区里点「滚动截屏」后，画面会暂时隐藏，正常滚动页面即可，按 Enter 生成完整长图。",
                "Pick “Scrolling capture”, scroll the page, then press Enter to stitch the long image.",
            )),
        );
        muted_at(
            pane,
            mtm,
            NSPoint::new(RIGHT - 60.0, row),
            60.0,
            crate::locale::tr("已就绪", "Ready"),
        );
        row += 58.0;

        divider(pane, row - 9.0);
        row_text(
            pane,
            mtm,
            row,
            crate::locale::tr("保留预热窗口", "Keep warm windows"),
            Some(crate::locale::tr(
                "开启后截图框常驻内存，隔多久第一次截图都快；关闭时每次截图后 60 秒释放。",
                "Keeps the overlay in memory so every capture is fast; off releases it 60s after a capture.",
            )),
        );
        let keep_warm = checkbox(mtm, target, config.general.keep_warm, 4);
        keep_warm.setFrame(NSRect::new(
            NSPoint::new(RIGHT - 20.0, row + 2.0),
            NSSize::new(20.0, 20.0),
        ));
        pane.addSubview(&keep_warm);
        row += 58.0;

        heading(pane, mtm, card_top, crate::locale::tr("截图", "Capture"));
        y = card_bottom(pane, card_top, row) + 18.0;

        // 保存
        let card_top = y;
        let mut row = card_top + 44.0;
        row_text(
            pane,
            mtm,
            row,
            crate::locale::tr("保存目录", "Save folder"),
            None,
        );
        let save = NSTextField::initWithFrame(
            NSTextField::alloc(mtm),
            NSRect::new(
                NSPoint::new(RIGHT - 84.0 - 8.0 - 230.0, row - 2.0),
                NSSize::new(230.0, 26.0),
            ),
        );
        save.setStringValue(&NSString::from_str(
            &config.export.save_dir.display().to_string(),
        ));
        save.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        save.setTag(8);
        unsafe { save.setTarget(Some(&*target)) };
        unsafe { save.setAction(Some(sel!(changed:))) };
        pane.addSubview(&save);
        let _ = self.ivars().save_field.set(save);
        let choose = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(crate::locale::tr("选择…", "Choose…")),
                Some(&*target),
                Some(sel!(chooseSaveDir:)),
                mtm,
            )
        };
        choose.setFrame(NSRect::new(
            NSPoint::new(RIGHT - 84.0, row - 3.0),
            NSSize::new(84.0, 28.0),
        ));
        pane.addSubview(&choose);
        row += 46.0;
        heading(pane, mtm, card_top, crate::locale::tr("保存", "Saving"));
        y = card_bottom(pane, card_top, row) + 18.0;

        // 历史记录
        let card_top = y;
        let mut row = card_top + 44.0;
        row_text(
            pane,
            mtm,
            row,
            crate::locale::tr("保留天数", "Keep days"),
            Some(crate::locale::tr(
                "超过天数的截图会被清理",
                "Older captures are removed",
            )),
        );
        let days = number_field(mtm, row - 2.0, config.history.keep_days as i64, target);
        days.setTag(9);
        pane.addSubview(&days);
        row += 46.0;
        divider(pane, row - 9.0);
        row_text(
            pane,
            mtm,
            row,
            crate::locale::tr("最多保留", "Keep at most"),
            Some(crate::locale::tr("条数上限", "Capture count limit")),
        );
        let items = number_field(mtm, row - 2.0, config.history.keep_items as i64, target);
        items.setTag(10);
        pane.addSubview(&items);
        row += 46.0;
        heading(
            pane,
            mtm,
            card_top,
            crate::locale::tr("历史记录", "History"),
        );
        y = card_bottom(pane, card_top, row) + 18.0;

        // 快捷键
        let card_top = y;
        let mut row = card_top + 44.0;
        row_text(
            pane,
            mtm,
            row,
            crate::locale::tr("截图快捷键", "Capture shortcut"),
            Some(crate::locale::tr("点一下再按键", "Click, then press a key")),
        );
        let snip = shortcut_button(mtm, target, 20, &config.general.hotkey_snip);
        snip.setFrame(NSRect::new(
            NSPoint::new(RIGHT - 110.0, row - 1.0),
            NSSize::new(110.0, 28.0),
        ));
        pane.addSubview(&snip);
        self.ivars().shortcut_buttons.borrow_mut().push((20, snip));
        row += 44.0;

        divider(pane, row - 9.0);
        row_text(
            pane,
            mtm,
            row,
            crate::locale::tr("贴图快捷键", "Pin shortcut"),
            Some(crate::locale::tr(
                "贴出最近一次截图",
                "Pins the last capture",
            )),
        );
        let pin = shortcut_button(mtm, target, 21, &config.general.hotkey_paste);
        pin.setFrame(NSRect::new(
            NSPoint::new(RIGHT - 110.0, row - 1.0),
            NSSize::new(110.0, 28.0),
        ));
        pane.addSubview(&pin);
        self.ivars().shortcut_buttons.borrow_mut().push((21, pin));
        row += 44.0;

        divider(pane, row - 9.0);
        row_text(
            pane,
            mtm,
            row,
            crate::locale::tr("登录时启动", "Launch at login"),
            None,
        );
        let launch = checkbox(mtm, target, config.general.launch_at_login, 5);
        launch.setFrame(NSRect::new(
            NSPoint::new(RIGHT - 20.0, row + 2.0),
            NSSize::new(20.0, 20.0),
        ));
        pane.addSubview(&launch);
        row += 42.0;
        heading(
            pane,
            mtm,
            card_top,
            crate::locale::tr("快捷键", "Shortcuts"),
        );
        y = card_bottom(pane, card_top, row);

        pane.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(CARD_WIDTH + CARD_X * 2.0, y + 24.0),
        ));
    }

    fn add_value_label(
        &self,
        pane: &SettingsPane,
        mtm: MainThreadMarker,
        y: f64,
        tag: isize,
        value: &str,
        x: f64,
    ) {
        let label = NSTextField::labelWithString(&NSString::from_str(value), mtm);
        label.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        label.setTextColor(Some(&muted_dark_text()));
        label.setAlignment(NSTextAlignment::Left);
        label.setFrame(NSRect::new(
            NSPoint::new(x, y + 5.0),
            NSSize::new(44.0, 20.0),
        ));
        label.setTag(tag);
        pane.addSubview(&label);
        self.ivars().value_labels.borrow_mut().push((tag, label));
    }

    fn set_value_label(&self, tag: isize, value: &str) {
        for (candidate, label) in self.ivars().value_labels.borrow().iter() {
            if *candidate == tag {
                label.setStringValue(&NSString::from_str(value));
                return;
            }
        }
    }

    fn set_shortcut_button(&self, tag: isize, title: &str) {
        for (candidate, button) in self.ivars().shortcut_buttons.borrow().iter() {
            if *candidate == tag {
                button.setTitle(&NSString::from_str(title));
                return;
            }
        }
    }
}

fn card_bottom(pane: &SettingsPane, top: f64, content_bottom: f64) -> f64 {
    let bottom = content_bottom + 4.0;
    pane.ivars().cards.borrow_mut().push(NSRect::new(
        NSPoint::new(CARD_X, top),
        NSSize::new(CARD_WIDTH, bottom - top),
    ));
    bottom
}

fn heading(pane: &SettingsPane, mtm: MainThreadMarker, top: f64, text: &str) {
    let label = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    label.setFont(Some(&NSFont::boldSystemFontOfSize(13.0)));
    label.setTextColor(Some(&muted_dark_text()));
    label.setFrame(NSRect::new(
        NSPoint::new(CARD_X + CARD_PAD, top + 14.0),
        NSSize::new(400.0, 20.0),
    ));
    pane.addSubview(&label);
}

/// A row's label plus its hint, left aligned, leaving room for the control on the right.
fn row_text(pane: &SettingsPane, mtm: MainThreadMarker, y: f64, label: &str, hint: Option<&str>) {
    let title = NSTextField::labelWithString(&NSString::from_str(label), mtm);
    title.setFont(Some(&NSFont::systemFontOfSize(13.0)));
    title.setTextColor(Some(&dark_text()));
    title.setFrame(NSRect::new(
        NSPoint::new(CARD_X + CARD_PAD, y),
        NSSize::new(360.0, 20.0),
    ));
    pane.addSubview(&title);

    if let Some(hint) = hint {
        let hint = NSTextField::wrappingLabelWithString(&NSString::from_str(hint), mtm);
        hint.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        hint.setTextColor(Some(&muted_text()));
        hint.setFrame(NSRect::new(
            NSPoint::new(CARD_X + CARD_PAD, y + 19.0),
            NSSize::new(CARD_WIDTH - CARD_PAD * 2.0 - 130.0, 32.0),
        ));
        pane.addSubview(&hint);
    }
}

fn divider(_pane: &SettingsPane, y: f64) {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.94, 0.95, 0.96, 1.0).setFill();
    NSRectFill(NSRect::new(
        NSPoint::new(CARD_X + CARD_PAD, y),
        NSSize::new(CARD_WIDTH - CARD_PAD * 2.0, 1.0),
    ));
}

fn muted_at(pane: &SettingsPane, mtm: MainThreadMarker, at: NSPoint, width: f64, text: &str) {
    let label = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    label.setFont(Some(&NSFont::systemFontOfSize(13.0)));
    label.setTextColor(Some(&muted_text()));
    label.setAlignment(NSTextAlignment::Right);
    label.setFrame(NSRect::new(at, NSSize::new(width, 20.0)));
    pane.addSubview(&label);
}

fn number_field(
    mtm: MainThreadMarker,
    y: f64,
    value: i64,
    target: *mut AnyObject,
) -> Retained<NSTextField> {
    let field = NSTextField::initWithFrame(
        NSTextField::alloc(mtm),
        NSRect::new(NSPoint::new(RIGHT - 76.0, y), NSSize::new(76.0, 26.0)),
    );
    field.setIntegerValue(value as isize);
    field.setFont(Some(&NSFont::systemFontOfSize(13.0)));
    unsafe { field.setTarget(Some(&*target)) };
    unsafe { field.setAction(Some(sel!(changed:))) };
    field
}

fn checkbox(
    mtm: MainThreadMarker,
    target: *mut AnyObject,
    on: bool,
    tag: isize,
) -> Retained<NSButton> {
    let button = unsafe {
        NSButton::checkboxWithTitle_target_action(
            &NSString::from_str(""),
            Some(&*target),
            Some(sel!(changed:)),
            mtm,
        )
    };
    button.setState(if on {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    button.setTag(tag);
    button
}

fn shortcut_button(
    mtm: MainThreadMarker,
    target: *mut AnyObject,
    tag: isize,
    value: &str,
) -> Retained<NSButton> {
    let button = unsafe {
        NSButton::buttonWithTitle_target_action(
            &NSString::from_str(&shortcut_label(value)),
            Some(&*target),
            Some(sel!(recordShortcut:)),
            mtm,
        )
    };
    button.setFont(Some(&NSFont::systemFontOfSize(12.0)));
    button.setTag(tag);
    button
}

fn dark_text() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.12, 0.14, 0.16, 1.0)
}

fn muted_text() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.54, 0.56, 0.60, 1.0)
}

fn muted_dark_text() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.35, 0.38, 0.41, 1.0)
}

fn shortcut_label(value: &str) -> String {
    let formatted = format_shortcut(value);
    if formatted.is_empty() {
        crate::locale::tr("未设置", "Not set").to_string()
    } else {
        formatted
    }
}

/// `CommandOrControl+Shift+Digit1` → `⇧⌘1`, matching the web settings button.
fn format_shortcut(value: &str) -> String {
    if value.trim().is_empty() {
        return String::new();
    }
    let mut modifiers = String::new();
    let mut key = String::new();
    for token in value.split('+').map(str::trim).filter(|t| !t.is_empty()) {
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

/// The key token `global-hotkey` understands for a macOS virtual key code.
fn key_token(code: u16) -> Option<&'static str> {
    const LETTERS: [&str; 26] = [
        "KeyA", "KeyB", "KeyC", "KeyD", "KeyE", "KeyF", "KeyG", "KeyH", "KeyI", "KeyJ", "KeyK",
        "KeyL", "KeyM", "KeyN", "KeyO", "KeyP", "KeyQ", "KeyR", "KeyS", "KeyT", "KeyU", "KeyV",
        "KeyW", "KeyX", "KeyY", "KeyZ",
    ];
    const DIGITS: [&str; 10] = [
        "Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7", "Digit8", "Digit9",
        "Digit0",
    ];
    match code {
        0 => Some(LETTERS[0]),
        11 => Some(LETTERS[1]),
        8 => Some(LETTERS[2]),
        2 => Some(LETTERS[3]),
        14 => Some(LETTERS[4]),
        3 => Some(LETTERS[5]),
        5 => Some(LETTERS[6]),
        4 => Some(LETTERS[7]),
        34 => Some(LETTERS[8]),
        38 => Some(LETTERS[9]),
        40 => Some(LETTERS[10]),
        37 => Some(LETTERS[11]),
        46 => Some(LETTERS[12]),
        45 => Some(LETTERS[13]),
        31 => Some(LETTERS[14]),
        35 => Some(LETTERS[15]),
        12 => Some(LETTERS[16]),
        15 => Some(LETTERS[17]),
        1 => Some(LETTERS[18]),
        17 => Some(LETTERS[19]),
        32 => Some(LETTERS[20]),
        9 => Some(LETTERS[21]),
        13 => Some(LETTERS[22]),
        7 => Some(LETTERS[23]),
        16 => Some(LETTERS[24]),
        6 => Some(LETTERS[25]),
        18 => Some(DIGITS[0]),
        19 => Some(DIGITS[1]),
        20 => Some(DIGITS[2]),
        21 => Some(DIGITS[3]),
        23 => Some(DIGITS[4]),
        22 => Some(DIGITS[5]),
        26 => Some(DIGITS[6]),
        28 => Some(DIGITS[7]),
        25 => Some(DIGITS[8]),
        29 => Some(DIGITS[9]),
        122 => Some("F1"),
        120 => Some("F2"),
        99 => Some("F3"),
        118 => Some("F4"),
        96 => Some("F5"),
        97 => Some("F6"),
        98 => Some("F7"),
        100 => Some("F8"),
        101 => Some("F9"),
        109 => Some("F10"),
        103 => Some("F11"),
        111 => Some("F12"),
        123 => Some("ArrowLeft"),
        124 => Some("ArrowRight"),
        125 => Some("ArrowDown"),
        126 => Some("ArrowUp"),
        49 => Some("Space"),
        36 => Some("Enter"),
        48 => Some("Tab"),
        51 => Some("Backspace"),
        117 => Some("Delete"),
        115 => Some("Home"),
        119 => Some("End"),
        116 => Some("PageUp"),
        121 => Some("PageDown"),
        27 => Some("Minus"),
        24 => Some("Equal"),
        43 => Some("Comma"),
        47 => Some("Period"),
        44 => Some("Slash"),
        41 => Some("Semicolon"),
        39 => Some("Quote"),
        33 => Some("BracketLeft"),
        30 => Some("BracketRight"),
        42 => Some("Backslash"),
        50 => Some("Backquote"),
        _ => None,
    }
}

fn install_monitor() {
    let handler = block2::RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
        let event = unsafe { event.as_ref() };
        if RECORDING.with(|recording| recording.borrow().is_none()) {
            return event as *const NSEvent as *mut NSEvent;
        }
        let code = event.keyCode();
        if is_modifier(code) {
            return event as *const NSEvent as *mut NSEvent;
        }
        if code == 53 {
            stop_recording();
            return std::ptr::null_mut();
        }
        let Some(token) = key_token(code) else {
            return std::ptr::null_mut();
        };
        let flags = event.modifierFlags();
        let mut modifiers: Vec<&str> = Vec::new();
        if flags.contains(NSEventModifierFlags::Command) {
            modifiers.push("CommandOrControl");
        }
        if flags.contains(NSEventModifierFlags::Control) {
            modifiers.push("Control");
        }
        if flags.contains(NSEventModifierFlags::Option) {
            modifiers.push("Alt");
        }
        if flags.contains(NSEventModifierFlags::Shift) {
            modifiers.push("Shift");
        }
        let is_function =
            token.starts_with('F') && token[1..].parse::<u32>().is_ok_and(|n| n <= 24);
        if modifiers.is_empty() && !is_function {
            return std::ptr::null_mut();
        }
        let mut value = modifiers.join("+");
        if !value.is_empty() {
            value.push('+');
        }
        value.push_str(token);
        finish_recording(value);
        std::ptr::null_mut()
    });
    let monitor = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &handler)
    };
    MONITOR.with(|slot| *slot.borrow_mut() = monitor);
}

fn is_modifier(code: u16) -> bool {
    matches!(code, 54..=63)
}

fn stop_recording() {
    let monitor = MONITOR.with(|slot| slot.borrow_mut().take());
    if let Some(monitor) = monitor {
        unsafe { NSEvent::removeMonitor(&monitor) };
    }
    let tag = RECORDING.with(|recording| recording.borrow_mut().take());
    let Some(tag) = tag else {
        return;
    };
    CONTROLLER.with(|slot| {
        let borrowed = slot.borrow();
        let Some(controller) = borrowed.as_ref() else {
            return;
        };
        let (config, _) = Config::load();
        let value = match tag {
            20 => config.general.hotkey_snip.clone(),
            21 => config.general.hotkey_paste.clone(),
            _ => return,
        };
        controller.set_shortcut_button(tag, &shortcut_label(&value));
    });
}

fn finish_recording(value: String) {
    let monitor = MONITOR.with(|slot| slot.borrow_mut().take());
    if let Some(monitor) = monitor {
        unsafe { NSEvent::removeMonitor(&monitor) };
    }
    let tag = RECORDING.with(|recording| recording.borrow_mut().take());
    let Some(tag) = tag else {
        return;
    };
    let (mut config, _) = Config::load();
    match tag {
        20 => config.general.hotkey_snip = value.clone(),
        21 => config.general.hotkey_paste = value.clone(),
        _ => return,
    }
    if let Err(error) = config.save() {
        crate::show_error(&format!("无法保存快捷键：{error}"));
        return;
    }
    crate::register_hotkeys();
    CONTROLLER.with(|slot| {
        let borrowed = slot.borrow();
        if let Some(controller) = borrowed.as_ref() {
            controller.set_shortcut_button(tag, &shortcut_label(&value));
        }
    });
}

fn set_launch_at_login(enabled: bool) -> std::io::Result<()> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let path = home
        .join("Library")
        .join("LaunchAgents")
        .join("ai.pinshot.desktop.plist");
    if !enabled {
        match std::fs::remove_file(&path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
    }
    let executable = std::env::current_exe()?;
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
<key>LimitLoadToSessionType</key><string>Aqua</string>
</dict></plist>
"#,
        app.display()
    );
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, plist)
}

/// Renders the settings window to a PNG with AppKit's own drawing, without touching the
/// screen. Used by `--render-settings` to check the layout headlessly.
pub(crate) fn render_snapshot(path: &str) {
    show();
    let window = CONTROLLER.with(|slot| {
        let borrowed = slot.borrow();
        borrowed
            .as_ref()
            .and_then(|controller| controller.ivars().window.get().cloned())
    });
    let Some(window) = window else {
        return;
    };
    if let Some(content) = window.contentView() {
        crate::snapshot_view(&content, path);
    }
}
