//! Native history window.
//!
//! Mirrors the web history page (`src/HistoryView.tsx`): a light page with a header of
//! actions and a grid of cards, each card holding a thumbnail and a caption.

use std::cell::{OnceCell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSBezierPath, NSButton, NSColor, NSImage, NSImageScaling, NSImageView,
    NSModalResponseOK, NSRectFill, NSScrollView, NSTextField, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{
    MainThreadMarker, NSData, NSDate, NSDateFormatter, NSObject, NSObjectProtocol, NSPoint, NSRect,
    NSSize, NSString,
};
use pinshot_store::{CaptureRow, RetainPolicy, Store};

thread_local! {
    static CONTROLLER: RefCell<Option<Retained<HistoryController>>> =
        const { RefCell::new(None) };
}

const PAD: f64 = 20.0;
const GAP: f64 = 14.0;
const COLUMNS: usize = 3;
const SHOT_HEIGHT: f64 = 118.0;
const CARD_HEIGHT: f64 = SHOT_HEIGHT + 34.0;

pub(crate) fn show() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    CONTROLLER.with(|slot| {
        if let Some(controller) = slot.borrow().as_ref() {
            controller.reload(mtm);
            if let Some(window) = controller.ivars().window.get() {
                window.makeKeyAndOrderFront(None);
            }
            NSApplication::sharedApplication(mtm).activate();
            return;
        }
        let controller = HistoryController::new(mtm);
        controller.build(mtm);
        NSApplication::sharedApplication(mtm).activate();
        *slot.borrow_mut() = Some(controller);
    });
}

struct HistoryIvars {
    window: OnceCell<Retained<NSWindow>>,
    items: RefCell<Vec<CaptureRow>>,
    status: RefCell<Option<String>>,
}

struct PaneIvars {
    /// Card rectangles and whether they are favourites, painted behind the controls.
    cards: RefCell<Vec<(NSRect, bool)>>,
}

define_class!(
    // SAFETY: NSView has no subclassing requirements, and the pane has no Drop.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = PaneIvars]
    struct HistoryPane;

    impl HistoryPane {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.965, 0.969, 0.976, 1.0).setFill();
            NSRectFill(self.bounds());
            for (card, favorite) in self.ivars().cards.borrow().iter() {
                let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(*card, 10.0, 10.0);
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 1.0).setFill();
                path.fill();
                if *favorite {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.94, 0.76, 0.43, 1.0).setStroke();
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.89, 0.90, 0.92, 1.0).setStroke();
                }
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
    #[ivars = HistoryIvars]
    struct HistoryController;

    unsafe impl NSObjectProtocol for HistoryController {}

    impl HistoryController {
        #[unsafe(method(copyRow:))]
        fn copy_row(&self, sender: Option<&AnyObject>) {
            let Some(index) = sender.and_then(row_tag) else { return };
            let Some(item) = self.ivars().items.borrow().get(index).cloned() else {
                return;
            };
            let Some(hash) = item.blob_hash else { return };
            let Ok(store) = open_store() else { return };
            let Ok(bytes) = store.read_blob(&hash) else { return };
            if let Ok(image) = pinshot_app::decode_png(&bytes) {
                if pinshot_app::copy_to_clipboard(&image).is_ok() {
                    self.set_status(crate::locale::tr("已复制", "Copied"));
                }
            }
        }

        #[unsafe(method(pinRow:))]
        fn pin_row(&self, sender: Option<&AnyObject>) {
            let Some(index) = sender.and_then(row_tag) else { return };
            let Some(item) = self.ivars().items.borrow().get(index).cloned() else {
                return;
            };
            let Some(hash) = item.blob_hash else { return };
            let Ok(store) = open_store() else { return };
            let Ok(bytes) = store.read_blob(&hash) else { return };
            let scale = if item.scale > 0.0 { item.scale } else { 1.0 };
            let size = NSSize::new(
                item.width as f64 / scale as f64,
                item.height as f64 / scale as f64,
            );
            crate::open_pin_window(bytes, NSPoint::new(80.0, 80.0), size);
        }

        #[unsafe(method(deleteRow:))]
        fn delete_row(&self, sender: Option<&AnyObject>) {
            let Some(index) = sender.and_then(row_tag) else { return };
            let Some(item) = self.ivars().items.borrow().get(index).cloned() else {
                return;
            };
            if let Ok(mut store) = open_store() {
                let _ = store.delete_capture(&item.id);
            }
            self.set_status(crate::locale::tr("已删除", "Deleted"));
        }

        #[unsafe(method(ocrRow:))]
        fn ocr_row(&self, sender: Option<&AnyObject>) {
            let Some(index) = sender.and_then(row_tag) else { return };
            let Some(item) = self.ivars().items.borrow().get(index).cloned() else {
                return;
            };
            let Some(hash) = item.blob_hash else { return };
            let Ok(store) = open_store() else { return };
            let Ok(bytes) = store.read_blob(&hash) else { return };
            let Ok(image) = pinshot_app::decode_png(&bytes) else { return };
            match pinshot_ocr::recognize(&image) {
                Ok(lines) => {
                    let text = pinshot_ocr::plain_text(&lines);
                    if text.trim().is_empty() {
                        crate::show_error("没有识别到文字");
                    } else if let Err(error) = pinshot_app::copy_text(&text) {
                        crate::show_error(&error.to_string());
                    } else {
                        self.set_status(crate::locale::tr("已复制文字", "Text copied"));
                    }
                }
                Err(error) => crate::show_error(&error.to_string()),
            }
        }

        #[unsafe(method(favoriteRow:))]
        fn favorite_row(&self, sender: Option<&AnyObject>) {
            let Some(index) = sender.and_then(row_tag) else { return };
            let Some(item) = self.ivars().items.borrow().get(index).cloned() else {
                return;
            };
            if let Ok(mut store) = open_store() {
                let _ = store.set_favorite(&item.id, !item.favorite);
            }
            self.set_status("");
        }

        #[unsafe(method(prune:))]
        fn prune(&self, _sender: Option<&AnyObject>) {
            let (config, _) = pinshot_core::Config::load();
            let policy = RetainPolicy {
                keep_items: config.history.keep_items,
                keep_days: config.history.keep_days,
            };
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs() as i64)
                .unwrap_or(0);
            let removed = match open_store().and_then(|mut store| {
                store.prune(policy, now).map_err(|error| error.to_string())
            }) {
                Ok(removed) => removed,
                Err(error) => {
                    crate::show_error(&error);
                    return;
                }
            };
            self.set_status(&if removed > 0 {
                if crate::locale::en() {
                    format!("Removed {removed}")
                } else {
                    format!("已清理 {removed} 张")
                }
            } else if crate::locale::en() {
                "Nothing to prune".to_string()
            } else {
                "没有可清理的截图".to_string()
            });
        }

        #[unsafe(method(clearAll:))]
        fn clear_all(&self, _sender: Option<&AnyObject>) {
            if self.ivars().items.borrow().is_empty() {
                return;
            }
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let alert = objc2_app_kit::NSAlert::new(mtm);
            alert.setMessageText(&NSString::from_str(crate::locale::tr(
                "清空历史记录？",
                "Clear all history?",
            )));
            alert.setInformativeText(&NSString::from_str(crate::locale::tr(
                "所有截图和缩略图都会被删除，此操作不可撤销。",
                "Every capture and thumbnail is deleted; this cannot be undone.",
            )));
            alert.addButtonWithTitle(&NSString::from_str(crate::locale::tr("清空", "Clear")));
            alert.addButtonWithTitle(&NSString::from_str(crate::locale::tr("取消", "Cancel")));
            if alert.runModal() != NSModalResponseOK {
                return;
            }
            let removed = match open_store().and_then(|mut store| {
                store.clear_all().map_err(|error| error.to_string())
            }) {
                Ok(removed) => removed,
                Err(error) => {
                    crate::show_error(&error);
                    return;
                }
            };
            self.set_status(&if removed > 0 {
                if crate::locale::en() {
                    format!("Cleared {removed}")
                } else {
                    format!("已清空 {removed} 张")
                }
            } else if crate::locale::en() {
                "History was already empty".to_string()
            } else {
                "历史记录已经是空的".to_string()
            });
        }

        #[unsafe(method(refresh:))]
        fn refresh(&self, _sender: Option<&AnyObject>) {
            self.set_status("");
        }

    }
);

impl HistoryController {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(HistoryIvars {
            window: OnceCell::new(),
            items: RefCell::new(Vec::new()),
            status: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn build(&self, mtm: MainThreadMarker) {
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(760.0, 640.0)),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Resizable,
                objc2_app_kit::NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str(crate::locale::tr(
            "历史记录",
            "History",
        )));
        window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.965, 0.969, 0.976, 1.0,
        )));
        window.center();
        let _ = self.ivars().window.set(window.clone());
        self.reload(mtm);
        window.makeKeyAndOrderFront(None);
    }

    fn set_status(&self, status: &str) {
        *self.ivars().status.borrow_mut() = (!status.is_empty()).then(|| status.to_string());
        if let Some(mtm) = MainThreadMarker::new() {
            self.reload(mtm);
        }
    }

    fn reload(&self, mtm: MainThreadMarker) {
        *self.ivars().items.borrow_mut() = open_store()
            .and_then(|store| store.recent(200).map_err(|error| error.to_string()))
            .unwrap_or_default();
        let Some(window) = self.ivars().window.get() else {
            return;
        };
        let Some(content) = window.contentView() else {
            return;
        };
        for subview in content.subviews().iter() {
            subview.removeFromSuperview();
        }

        let bounds = content.bounds();
        let width = bounds.size.width;
        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), bounds);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setDrawsBackground(false);
        scroll.setBorderType(objc2_app_kit::NSBorderType::NoBorder);

        let items = self.ivars().items.borrow().clone();
        let card_width =
            ((width - PAD * 2.0 - GAP * (COLUMNS as f64 - 1.0)) / COLUMNS as f64).max(120.0);
        let rows = items.len().div_ceil(COLUMNS);
        let grid_height = rows as f64 * (CARD_HEIGHT + GAP);
        let height = 78.0 + grid_height + PAD;
        let allocated = HistoryPane::alloc(mtm).set_ivars(PaneIvars {
            cards: RefCell::new(Vec::new()),
        });
        let pane: Retained<HistoryPane> = unsafe {
            msg_send![
                super(allocated),
                initWithFrame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height))
            ]
        };

        let target = self as *const Self as *mut AnyObject;
        let title = NSTextField::labelWithString(
            &NSString::from_str(crate::locale::tr("历史记录", "History")),
            mtm,
        );
        title.setFont(Some(&objc2_app_kit::NSFont::boldSystemFontOfSize(17.0)));
        title.setTextColor(Some(&dark_text()));
        title.setFrame(NSRect::new(
            NSPoint::new(PAD, 16.0),
            NSSize::new(260.0, 26.0),
        ));
        pane.addSubview(&title);

        let count_text = if crate::locale::en() {
            format!("{} captures", items.len())
        } else {
            format!("共 {} 张", items.len())
        };
        let count = NSTextField::labelWithString(&NSString::from_str(&count_text), mtm);
        count.setFont(Some(&objc2_app_kit::NSFont::systemFontOfSize(12.0)));
        count.setTextColor(Some(&muted_text()));
        count.setAlignment(objc2_app_kit::NSTextAlignment::Right);
        count.setFrame(NSRect::new(
            NSPoint::new(width - PAD - 236.0 - 150.0, 20.0),
            NSSize::new(150.0, 20.0),
        ));
        pane.addSubview(&count);

        let mut x = width - PAD;
        for (label, action, zh_width) in [
            (crate::locale::tr("刷新", "Refresh"), sel!(refresh:), 54.0),
            (
                crate::locale::tr("全部清空", "Clear all"),
                sel!(clearAll:),
                84.0,
            ),
            (crate::locale::tr("清理", "Prune"), sel!(prune:), 54.0),
        ] {
            let button = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(label),
                    Some(&*target),
                    Some(action),
                    mtm,
                )
            };
            let button_width = if crate::locale::en() { 84.0 } else { zh_width };
            x -= button_width;
            button.setFrame(NSRect::new(
                NSPoint::new(x, 16.0),
                NSSize::new(button_width, 28.0),
            ));
            pane.addSubview(&button);
            x -= 8.0;
        }

        if let Some(status) = self.ivars().status.borrow().as_ref() {
            let label = NSTextField::labelWithString(&NSString::from_str(status), mtm);
            label.setFont(Some(&objc2_app_kit::NSFont::systemFontOfSize(12.0)));
            label.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                0.11, 0.42, 0.22, 1.0,
            )));
            label.setFrame(NSRect::new(
                NSPoint::new(PAD, 48.0),
                NSSize::new(width - PAD * 2.0, 18.0),
            ));
            pane.addSubview(&label);
        }

        if items.is_empty() {
            let empty = NSTextField::labelWithString(
                &NSString::from_str(crate::locale::tr("还没有截图", "No captures yet")),
                mtm,
            );
            empty.setFont(Some(&objc2_app_kit::NSFont::boldSystemFontOfSize(14.0)));
            empty.setTextColor(Some(&muted_text()));
            empty.setAlignment(objc2_app_kit::NSTextAlignment::Center);
            empty.setFrame(NSRect::new(
                NSPoint::new(PAD, 150.0),
                NSSize::new(width - PAD * 2.0, 24.0),
            ));
            pane.addSubview(&empty);
            let hint = NSTextField::labelWithString(
                &NSString::from_str(crate::locale::tr(
                    "按快捷键截图后，截图会自动出现在这里。",
                    "Press the capture shortcut and the shot shows up here.",
                )),
                mtm,
            );
            hint.setFont(Some(&objc2_app_kit::NSFont::systemFontOfSize(12.0)));
            hint.setTextColor(Some(&muted_text()));
            hint.setAlignment(objc2_app_kit::NSTextAlignment::Center);
            hint.setFrame(NSRect::new(
                NSPoint::new(PAD, 178.0),
                NSSize::new(width - PAD * 2.0, 20.0),
            ));
            pane.addSubview(&hint);
        } else {
            let store = open_store();
            let formatter = date_formatter(mtm);
            for (index, item) in items.iter().enumerate() {
                let column = index % COLUMNS;
                let row = index / COLUMNS;
                let x = PAD + column as f64 * (card_width + GAP);
                let y = 74.0 + row as f64 * (CARD_HEIGHT + GAP);
                let card = NSRect::new(NSPoint::new(x, y), NSSize::new(card_width, CARD_HEIGHT));
                pane.ivars().cards.borrow_mut().push((card, item.favorite));

                let shot = NSRect::new(
                    NSPoint::new(x + 1.0, y + 1.0),
                    NSSize::new(card_width - 2.0, SHOT_HEIGHT),
                );
                let image = NSImageView::initWithFrame(NSImageView::alloc(mtm), shot);
                image.setImageScaling(NSImageScaling::ScaleAxesIndependently);
                if let Some(bytes) = thumbnail(item, store.as_ref().ok()) {
                    let data = NSData::with_bytes(&bytes);
                    if let Some(image_data) = NSImage::initWithData(NSImage::alloc(), &data) {
                        image.setImage(Some(&image_data));
                    }
                }
                pane.addSubview(&image);

                let cover = unsafe {
                    NSButton::buttonWithTitle_target_action(
                        &NSString::from_str(""),
                        Some(&*target),
                        Some(sel!(copyRow:)),
                        mtm,
                    )
                };
                cover.setBordered(false);
                cover.setTransparent(true);
                cover.setTag(index as isize);
                cover.setFrame(shot);
                cover.setToolTip(Some(&NSString::from_str(crate::locale::tr(
                    "点击复制",
                    "Click to copy",
                ))));
                pane.addSubview(&cover);

                let time = NSDate::dateWithTimeIntervalSince1970(item.created_at as f64);
                let caption = NSTextField::labelWithString(&formatter.stringFromDate(&time), mtm);
                caption.setFont(Some(&objc2_app_kit::NSFont::systemFontOfSize(11.0)));
                caption.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
                    0.35, 0.38, 0.41, 1.0,
                )));
                caption.setFrame(NSRect::new(
                    NSPoint::new(x + 8.0, y + SHOT_HEIGHT + 7.0),
                    NSSize::new(78.0, 16.0),
                ));
                pane.addSubview(&caption);

                let size = NSTextField::labelWithString(
                    &NSString::from_str(&format!("{}×{}", item.width, item.height)),
                    mtm,
                );
                size.setFont(Some(&objc2_app_kit::NSFont::systemFontOfSize(11.0)));
                size.setTextColor(Some(&muted_text()));
                size.setFrame(NSRect::new(
                    NSPoint::new(x + 88.0, y + SHOT_HEIGHT + 7.0),
                    NSSize::new(90.0, 16.0),
                ));
                pane.addSubview(&size);

                let mut bx = x + card_width - 8.0;
                for (label, action, width) in [
                    ("×", sel!(deleteRow:), 22.0),
                    ("★", sel!(favoriteRow:), 22.0),
                    (crate::locale::tr("文", "T"), sel!(ocrRow:), 22.0),
                ] {
                    bx -= width;
                    let button = unsafe {
                        NSButton::buttonWithTitle_target_action(
                            &NSString::from_str(label),
                            Some(&*target),
                            Some(action),
                            mtm,
                        )
                    };
                    button.setBordered(false);
                    button.setFont(Some(&objc2_app_kit::NSFont::systemFontOfSize(13.0)));
                    button.setTag(index as isize);
                    button.setFrame(NSRect::new(
                        NSPoint::new(bx, y + SHOT_HEIGHT + 3.0),
                        NSSize::new(width, 22.0),
                    ));
                    pane.addSubview(&button);
                    bx -= 2.0;
                }
            }
        }

        scroll.setDocumentView(Some(&pane));
        content.addSubview(&scroll);
    }
}

/// The cached 320 px thumbnail, generated on first use just like the web view did.
fn thumbnail(item: &CaptureRow, store: Option<&Store>) -> Option<Vec<u8>> {
    let cache = pinshot_core::config::data_dir()
        .join("history")
        .join("thumbs")
        .join(format!("{}.png", item.id));
    if let Ok(bytes) = std::fs::read(&cache) {
        return Some(bytes);
    }
    let store = store?;
    let hash = item.blob_hash.as_ref()?;
    let png = store.read_blob(hash).ok()?;
    let thumb = pinshot_app::thumbnail(&png, 320).ok()?;
    if let Some(parent) = cache.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&cache, &thumb);
    Some(thumb)
}

fn open_store() -> Result<Store, String> {
    let directory = pinshot_core::config::data_dir().join("history");
    Store::open(&directory).map_err(|error| error.to_string())
}

fn row_tag(sender: &AnyObject) -> Option<usize> {
    let button = unsafe { &*(sender as *const AnyObject as *const NSButton) };
    let tag = button.tag();
    (tag >= 0).then_some(tag as usize)
}

fn date_formatter(_mtm: MainThreadMarker) -> Retained<NSDateFormatter> {
    let formatter = NSDateFormatter::new();
    formatter.setDateFormat(Some(&NSString::from_str(if crate::locale::en() {
        "MM/dd HH:mm"
    } else {
        "MM-dd HH:mm"
    })));
    formatter
}

fn dark_text() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.12, 0.14, 0.16, 1.0)
}

fn muted_text() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.54, 0.56, 0.60, 1.0)
}

/// Renders the history window to a PNG without touching the screen (`--render-history`).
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
