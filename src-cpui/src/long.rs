//! Long-image result, laid out like `src/LongShotResult.tsx`: the stitched picture above a
//! dark footer with the skipped-frame note and 复制长图 / 保存长图 / 关闭.

use std::sync::Arc;

use cpui::{Color, Frame, Rect, Sizing, Ui};
use pinshot_core::Image;

use crate::locale::tr;
use crate::theme;

pub const TAG_LONG: u32 = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LongAction {
    None,
    Copy,
    Save,
    Close,
}

pub struct LongState {
    pub image: Arc<Image>,
    pub png: Arc<Vec<u8>>,
    pub skipped: u32,
    pub action: LongAction,
}

impl LongState {
    pub fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.column().fill().children(|ui| {
            let area = ui
                .custom_area(TAG_LONG, Sizing::FILL, Sizing::FILL)
                .response();
            let _ = area;

            ui.row()
                .w_fill()
                .px(12.0)
                .py(10.0)
                .gap(8.0)
                .items_center()
                .bg(theme::panel())
                .children(|ui| {
                    if self.skipped > 0 {
                        ui.text(if crate::locale::en() {
                            format!(
                                "Preview only — not included in the image: {} frames were skipped because the page moved too fast.",
                                self.skipped
                            )
                        } else {
                            format!(
                                "仅界面提示，不会写入图片：有 {} 帧因滚动过快被跳过，长图可能有缺口。",
                                self.skipped
                            )
                        })
                        .text_sm()
                        .text_color(theme::text_dim());
                    }
                    ui.spacer();
                    if crate::hand_cursor(ui, |ui| ui.button(tr("复制长图", "Copy long image")).primary().response()) {
                        self.action = LongAction::Copy;
                    }
                    if crate::hand_cursor(ui, |ui| ui.button(tr("保存长图", "Save long image")).response()) {
                        self.action = LongAction::Save;
                    }
                    if crate::hand_cursor(ui, |ui| ui.button(tr("关闭", "Close")).response()) {
                        self.action = LongAction::Close;
                    }
                });
        });
    }

    pub fn paint(&self, frame: &mut Frame<'_>) {
        let bounds = frame.bounds();
        frame.rect(bounds, Color::hex(0x111111));
        let (iw, ih) = (self.image.width as f32, self.image.height as f32);
        let scale = (bounds.w / iw).min(bounds.h / ih);
        let w = iw * scale;
        let h = ih * scale;
        let at = Rect::new((bounds.w - w) / 2.0, (bounds.h - h) / 2.0, w, h);
        frame.pixels_scaled(
            at,
            self.image.width,
            self.image.height,
            &self.image.rgba,
            bounds,
        );
    }
}
