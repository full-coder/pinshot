//! The floating "scrolling capture" panel shown after the overlay closes: black rounded
//! box, title, hint, Finish and Cancel. Enter finishes, Escape cancels.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use cpui::{Color, Sizing, Ui};

use crate::locale::tr;
use crate::theme;

pub struct HudState {
    pub finish: Arc<AtomicBool>,
    pub cancel: Arc<AtomicBool>,
    pub action: Option<HudAction>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudAction {
    Finish,
    Cancel,
}

impl HudState {
    pub fn ui(&mut self, ui: &mut Ui<'_>) {
        if ui.key_pressed(cpui::Key::Enter) {
            self.action = Some(HudAction::Finish);
        }
        if ui.key_pressed(cpui::Key::Escape) {
            self.action = Some(HudAction::Cancel);
        }

        ui.column()
            .fill()
            .p(18.0)
            .gap(6.0)
            .rounded(12.0)
            .bg(Color::hex(0x1c1c1e).alpha(0.96))
            .border(1.0, Color::hex(0xffffff).alpha(0.16))
            .children(|ui| {
                ui.text(tr("正在滚动截屏", "Scrolling capture"))
                    .text_size(13)
                    .font_semibold()
                    .text_color(theme::text());
                let stitching = self.finish.load(Ordering::SeqCst);
                ui.text(if stitching {
                    tr("正在拼接长图…", "Stitching the long image…")
                } else {
                    tr(
                        "正常滚动页面，按 Enter 或点「完成」结束 · 最多 3 分钟",
                        "Scroll the page, press Enter or Finish · up to 3 minutes",
                    )
                })
                .text_size(11)
                .text_color(theme::text_dim());
                if stitching {
                    ui.request_repaint_after(std::time::Duration::from_millis(150));
                }
                ui.row().w_fill().gap(8.0).justify_end().children(|ui| {
                    if crate::hand_cursor(ui, |ui| {
                        ui.button(tr("完成", "Finish")).primary().small().response()
                    }) {
                        self.action = Some(HudAction::Finish);
                    }
                    if crate::hand_cursor(ui, |ui| {
                        ui.button(tr("取消", "Cancel")).small().response()
                    }) {
                        self.action = Some(HudAction::Cancel);
                    }
                });
            });
        let _ = Sizing::FILL;
    }
}
