//! Pinned images: a borderless window that keeps the picture on top, drags anywhere,
//! zooms with the wheel (the point under the pointer stays put) and closes on double-click
//! or the round × in the corner — exactly the WebView pin's behaviour.

use std::sync::Arc;
use std::time::{Duration, Instant};

use cpui::{Color, Font, Frame, Rect, Sizing, Ui, Window};
use pinshot_core::Image;

use crate::locale::tr;
use crate::theme;

pub const TAG_PIN_BASE: u32 = 1000;

/// Window position for a drag that began at `from`, with the pointer now at `to`.
fn drag_position(from: (f32, f32, f32, f32), to: (f32, f32)) -> (f32, f32) {
    (from.2 + to.0 - from.0, from.3 + to.1 - from.1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinAction {
    None,
    Copy,
    Close,
}

pub struct PinState {
    pub tag: u32,
    pub _window: Window,
    pub image: Arc<Image>,
    pub png: Arc<Vec<u8>>,
    base: (f32, f32),
    zoom: f32,
    zoom_shown: Option<Instant>,
    /// Pointer position and window position at the start of a drag.
    drag_from: Option<(f32, f32, f32, f32)>,
    hovering: bool,
    pub action: PinAction,
}

impl PinState {
    pub fn new(
        window: Window,
        tag: u32,
        image: Arc<Image>,
        png: Arc<Vec<u8>>,
        base: (f32, f32),
    ) -> Self {
        Self {
            tag,
            _window: window,
            image,
            png,
            base,
            zoom: 1.0,
            zoom_shown: None,
            drag_from: None,
            hovering: false,
            action: PinAction::None,
        }
    }

    pub fn ui(&mut self, ui: &mut Ui<'_>) -> PinAction {
        let (w, h) = ui.window_size();
        let pointer = ui.input().pointer;
        let scroll = ui.input().scroll;
        let pressed = ui.input().pressed;
        let down = ui.input().down;
        let secondary = ui.input().secondary;
        self.hovering = pointer.is_some();
        if let Some((x, y)) = pointer {
            if x >= w - 28.0 && y <= 28.0 {
                ui.set_cursor(cpui::CursorIcon::Pointer);
            }
        }

        if scroll.abs() > 0.0 {
            let factor = (-scroll * 0.015).exp();
            let next = (self.zoom * factor).clamp(0.25, 4.0);
            if (next - self.zoom).abs() > 0.001 {
                let old = self.zoom;
                self.zoom = next;
                self.zoom_shown = Some(Instant::now());
                let new_w = self.base.0 * next;
                let new_h = self.base.1 * next;
                let (cx, cy) = pointer.unwrap_or((w / 2.0, h / 2.0));
                let (px, py) = ui.window_position().unwrap_or((0.0, 0.0));
                let scale_x = new_w / w.max(1.0);
                let scale_y = new_h / h.max(1.0);
                let at_x = px + cx - cx * scale_x;
                let at_y = py + cy - cy * scale_y;
                ui.set_window_size(new_w, new_h);
                ui.set_window_position(at_x, at_y);
                let _ = old;
            }
        }

        let response = ui
            .custom_area(self.tag, Sizing::FILL, Sizing::FILL)
            .focusable()
            .response();

        if response.double_clicked() {
            self.action = PinAction::Close;
            return PinAction::Close;
        }
        if pressed {
            if let Some((x, y)) = pointer {
                if x >= w - 28.0 && y <= 28.0 {
                    self.action = PinAction::Close;
                    return PinAction::Close;
                }
                // Screen-space offset: moving the window cannot change the mouse position,
                // so there is no feedback jitter.
                let (mx, my) = crate::platform::mouse_location();
                let (px, py) = ui.window_position().unwrap_or((0.0, 0.0));
                self.drag_from = Some((mx, my, px, py));
            }
        }
        if let Some((mx0, my0, px, py)) = self.drag_from {
            if down {
                let (mx, my) = crate::platform::mouse_location();
                let (nx, ny) = drag_position((mx0, my0, px, py), (mx, my));
                ui.set_window_position(nx, ny);
            } else {
                self.drag_from = None;
            }
        }
        if secondary {
            if let Some(menu) = Some(ui.context_menu(&response)) {
                menu.children(|ui| {
                    if ui
                        .menu_item(tr("复制图片到剪贴板", "Copy image to clipboard"))
                        .clicked()
                    {
                        self.action = PinAction::Copy;
                    }
                    if ui.menu_item(tr("关闭贴图", "Close pin")).clicked() {
                        self.action = PinAction::Close;
                    }
                });
            }
        }

        let shown = self
            .zoom_shown
            .is_some_and(|at| at.elapsed() < Duration::from_millis(1400));
        if shown {
            ui.request_repaint_after(Duration::from_millis(200));
        }
        self.action
    }

    pub fn paint(&self, frame: &mut Frame<'_>) {
        let bounds = frame.bounds();
        frame.rect(bounds, Color::hex(0x16161a));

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

        // Round ×, top right, shown while hovering, as `.pin:hover .pin-close` does.
        if self.hovering {
            let close = Rect::new(bounds.w - 28.0, 8.0, 20.0, 20.0);
            frame.rounded(close, 10.0, Color::hex(0x141416).alpha(0.55));
            let inset = 6.0;
            let stroke = Color::hex(0xf5f5f7).alpha(0.9);
            let mut cross = cpui_render::Path::new();
            cross.move_to(close.x + inset, close.y + inset);
            cross.line_to(close.x + close.w - inset, close.y + close.h - inset);
            cross.move_to(close.x + inset, close.y + close.h - inset);
            cross.line_to(close.x + close.w - inset, close.y + inset);
            frame.stroke_path(
                &cross,
                cpui_render::StrokeStyle::new(1.4).cap(cpui_render::LineCap::Round),
                stroke,
                bounds,
            );
        }

        if self
            .zoom_shown
            .is_some_and(|at| at.elapsed() < Duration::from_millis(1400))
        {
            let label = format!("{}%", (self.zoom * 100.0).round());
            let font = Font::ui(11.0);
            let tw = frame.measure(font, &label);
            let rect = Rect::new(8.0, bounds.h - 24.0, tw + 12.0, 18.0);
            frame.rounded(rect, 5.0, Color::hex(0x141416).alpha(0.7));
            crate::overlay::draw_text(
                frame,
                font,
                (rect.x + 6.0, rect.y + 13.0),
                &label,
                theme::text(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_keeps_the_pointer_offset() {
        // Pressed at (40, 30) inside a window at (100, 200); moving by (12, -8) must
        // move the window by the same amount, not snap its corner to the cursor.
        let from = (40.0, 30.0, 100.0, 200.0);
        assert_eq!(drag_position(from, (40.0, 30.0)), (100.0, 200.0));
        assert_eq!(drag_position(from, (52.0, 22.0)), (112.0, 192.0));
    }
}
