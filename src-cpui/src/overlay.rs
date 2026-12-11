//! The capture overlay: frozen frame, dim mask, selection, toolbar, magnifier and the
//! inline text field, painted through CPUI's frame API with the WebView UI's metrics.

use std::sync::Arc;

use cpui::{Color, Font, Frame, Key, Rect, Sizing, Ui, Window};
use cpui_render::Path;
use pinshot_core::{Image, Monitor};

use crate::locale::tr;
use crate::scene::{Color as Ink, Point, RectF, Scene, Shape, Tool};
use crate::theme;

pub const TAG_BASE: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BarAction {
    Tool(Tool),
    Color(Ink),
    Width(f64),
    TextSize(f64),
    Copy,
    Save,
    Pin,
    Scroll,
    Cancel,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BarKind {
    Button,
    Divider,
    Label,
    Swatch(Ink),
}

#[derive(Clone, Debug)]
struct BarItem {
    rect: Rect,
    action: BarAction,
    kind: BarKind,
    label: String,
    selected: bool,
    primary: bool,
    dim: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Handle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

#[derive(Clone, Debug)]
enum Drag {
    None,
    Select {
        from: (f32, f32),
    },
    Resize {
        handle: Handle,
        from: (f32, f32),
        original: RectF,
    },
    Shape {
        from: (f32, f32),
    },
    ShapeMove {
        index: usize,
        from: (f32, f32),
        original: Shape,
    },
}

#[derive(Clone, Debug)]
struct TextEdit {
    at: Point,
    value: String,
    preedit: String,
    width: f32,
    editing: Option<usize>,
    size: f64,
    color: Ink,
}

pub struct OverlayState {
    pub tag: u32,
    pub window: Window,
    pub monitor: Monitor,
    pub frame: Arc<Image>,
    pub size: (f32, f32),
    pub scale: f32,
    pub dim: f64,
    pub magnifier_zoom: f64,
    pub selection: Option<RectF>,
    pub committed: bool,
    pub selected: Option<usize>,
    pub scene: Scene,
    pub draft: Option<Shape>,
    pub tool: Tool,
    pub color: Ink,
    pub width: f64,
    pub text_size: f64,
    pub cursor: Option<(f32, f32)>,
    drag: Drag,
    text: Option<TextEdit>,
    bar: Vec<BarItem>,
    hover: Option<BarAction>,
    pub action: Option<BarAction>,
    pub closed: bool,
}

impl OverlayState {
    pub fn new(
        window: Window,
        tag: u32,
        monitor: Monitor,
        frame: Arc<Image>,
        size: (f32, f32),
        scale: f32,
        config: &pinshot_core::Config,
    ) -> Self {
        Self {
            tag,
            window,
            monitor,
            frame,
            size,
            scale,
            dim: config.capture.dim as f64,
            magnifier_zoom: (config.capture.magnifier_zoom as f64).clamp(2.0, 16.0),
            selection: None,
            committed: false,
            selected: None,
            scene: Scene::default(),
            draft: None,
            tool: Tool::Rect,
            color: Ink::RED,
            width: 3.0,
            text_size: 21.0,
            cursor: None,
            drag: Drag::None,
            text: None,
            bar: Vec::new(),
            hover: None,
            action: None,
            closed: false,
        }
    }

    pub fn ui(&mut self, ui: &mut Ui<'_>) -> Option<BarAction> {
        let (w, h) = ui.window_size();
        self.size = (w, h);

        let measure = |text: &str, size: f32| ui.font_system().measure(Font::ui(size), text);
        self.bar = layout_bar((w, h), self.editor(), self.selection, &measure);

        let response = ui
            .custom_area(self.tag, Sizing::FILL, Sizing::FILL)
            .focusable()
            .ime()
            .keys(&[
                Key::Backspace,
                Key::Delete,
                Key::Enter,
                Key::Escape,
                Key::Left,
                Key::Right,
                Key::Home,
                Key::End,
                Key::Space,
            ])
            .response();
        if !response.focused() {
            ui.focus(&response);
        }
        if let Some(edit) = self.text.as_mut() {
            let measured = ui
                .font_system()
                .measure(Font::ui(edit.size as f32), &edit.value);
            edit.width = (measured + 18.0).max(96.0);
        }

        let double = response.double_clicked();
        self.handle_input(ui, double);
        let cursor = self.cursor_icon();
        crate::platform::debug_cursor(
            "overlay",
            &format!(
                "ptr={:?} cur={:?} bar={} sel={} text={}",
                self.cursor,
                cursor,
                self.bar.len(),
                self.selection.is_some(),
                self.text.is_some()
            ),
        );
        ui.set_cursor(cursor);
        crate::platform::set_hand_target(cursor == cpui::CursorIcon::Pointer);
        self.action.take()
    }

    fn editor(&self) -> Editor {
        Editor {
            tool: self.tool,
            color: self.color,
            width: self.width,
            text_size: self.text_size,
        }
    }

    fn handle_input(&mut self, ui: &mut Ui<'_>, double_clicked: bool) {
        let ignore_pointer = std::env::var_os("PINSHOT_CPUI_IGNORE_POINTER").is_some();
        let pointer = if ignore_pointer {
            self.cursor
        } else {
            ui.input().pointer
        };
        let pressed = !ignore_pointer && ui.input().pressed;
        let down = !ignore_pointer && ui.input().down;
        let released = !ignore_pointer && ui.input().released;
        let scroll = if ignore_pointer {
            0.0
        } else {
            ui.input().scroll
        };
        let keys = ui.input().keys.clone();
        let typed = ui.input().text.clone();
        let command = ui.input().command;
        let shift = ui.input().shift;
        self.cursor = pointer;
        self.hover = pointer.and_then(|(x, y)| {
            self.bar
                .iter()
                .find(|item| item.kind != BarKind::Divider && inside(widen(item.rect, 3.0), x, y))
                .map(|item| item.action)
        });
        // The web toolbar changes the grain/size with the wheel over the width control
        // (`onWheel` on `.width`).
        if scroll != 0.0 {
            if let (Some((x, y)), Some(group)) = (pointer, self.width_group_rect()) {
                if inside(group, x, y) {
                    self.nudge_width(scroll < 0.0);
                    return;
                }
            }
        }

        if self.text.is_some() {
            if keys.contains(&Key::Escape) {
                self.text = None;
                return;
            }
            if keys.contains(&Key::Enter) {
                self.commit_text();
                return;
            }
            if keys.contains(&Key::Backspace) {
                if let Some(edit) = self.text.as_mut() {
                    edit.value.pop();
                }
            }
            if !typed.is_empty() {
                if let Some(edit) = self.text.as_mut() {
                    edit.value.push_str(&typed);
                }
            }
            if let Some(edit) = self.text.as_mut() {
                edit.preedit = ui.input().preedit.clone();
            }
            if pressed {
                if let Some((x, y)) = pointer {
                    let bar = self
                        .bar
                        .iter()
                        .find(|item| {
                            item.kind != BarKind::Divider && inside(widen(item.rect, 3.0), x, y)
                        })
                        .cloned();
                    let field = self.text.as_ref().map(text_rect);
                    if let Some(item) = bar {
                        self.commit_text();
                        self.activate(item.action);
                    } else if !field.is_some_and(|rect| inside(rect, x, y)) {
                        self.commit_text();
                    }
                }
            }
            return;
        }

        if keys.contains(&Key::Escape) {
            // Escape drops the draft/region in progress first; a second press closes.
            if !matches!(self.drag, Drag::None) {
                self.drag = Drag::None;
                self.draft = None;
                return;
            }
            if !self.committed && self.selection.is_some() {
                self.selection = None;
                return;
            }
            self.action = Some(BarAction::Cancel);
            self.closed = true;
            return;
        }
        if keys.contains(&Key::Enter) {
            self.action = Some(BarAction::Copy);
            return;
        }
        if command {
            if typed.eq_ignore_ascii_case("c") {
                self.action = Some(BarAction::Copy);
                return;
            }
            if typed.eq_ignore_ascii_case("s") {
                self.action = Some(BarAction::Save);
                return;
            }
            if typed.eq_ignore_ascii_case("z") {
                if shift {
                    self.scene.redo();
                } else {
                    self.scene.undo();
                }
                return;
            }
        } else if let Some(tool) = shortcut_tool(typed.chars().next()) {
            self.tool = tool;
            return;
        }

        if pressed {
            if let Some((x, y)) = pointer {
                if let Some(item) = self
                    .bar
                    .iter()
                    .find(|item| {
                        item.kind != BarKind::Divider && inside(widen(item.rect, 3.0), x, y)
                    })
                    .cloned()
                {
                    self.activate(item.action);
                    return;
                }
                if let Some(selection) = self.selection {
                    if let Some(handle) = handle_at(selection, x, y) {
                        self.scene.push_undo();
                        self.drag = Drag::Resize {
                            handle,
                            from: (x, y),
                            original: selection,
                        };
                        return;
                    }
                    if inside_rect(selection, x, y) {
                        match self.tool {
                            Tool::Text => {
                                self.begin_text(Point::new(x as f64, y as f64), "", None);
                            }
                            Tool::Counter => {
                                let number = self.scene.next_counter();
                                self.scene.add(Shape::Counter {
                                    at: Point::new(x as f64, y as f64),
                                    number,
                                    color: self.color,
                                });
                            }
                            Tool::Select => {
                                if let Some(index) =
                                    self.scene.hit_test(Point::new(x as f64, y as f64), 6.0)
                                {
                                    self.selected = Some(index);
                                    if double_clicked {
                                        if let Some(Shape::Text {
                                            at,
                                            text,
                                            size,
                                            color,
                                        }) = self.scene.shapes().get(index).cloned()
                                        {
                                            self.text_size = size;
                                            self.color = color;
                                            self.begin_text(at, &text, Some(index));
                                            return;
                                        }
                                    }
                                    self.scene.push_undo();
                                    if let Some(shape) = self.scene.shapes().get(index).cloned() {
                                        self.drag = Drag::ShapeMove {
                                            index,
                                            from: (x, y),
                                            original: shape,
                                        };
                                    }
                                }
                            }
                            tool => {
                                self.drag = Drag::Shape { from: (x, y) };
                                self.start_shape(tool, x, y);
                            }
                        }
                        return;
                    }
                }
                self.committed = false;
                self.selected = None;
                self.drag = Drag::Select { from: (x, y) };
                self.selection = Some(RectF::new(x as f64, y as f64, 0.0, 0.0));
            }
        }

        if down {
            if let Some((x, y)) = pointer {
                self.drag_to(x, y);
            }
        }
        if released {
            self.finish_drag();
        }
    }

    /// The bounding box of the toolbar, with a few pixels of slack for its gaps.
    fn bar_bounds(&self) -> Option<Rect> {
        let first = self.bar.first()?;
        let mut left = first.rect.x;
        let mut top = first.rect.y;
        let mut right = left + first.rect.w;
        let mut bottom = top + first.rect.h;
        for item in self.bar.iter().skip(1) {
            left = left.min(item.rect.x);
            top = top.min(item.rect.y);
            right = right.max(item.rect.x + item.rect.w);
            bottom = bottom.max(item.rect.y + item.rect.h);
        }
        Some(Rect::new(
            left - 4.0,
            top - 4.0,
            right - left + 8.0,
            bottom - top + 8.0,
        ))
    }

    /// Matches the cursor to what is under the pointer: text, resize handles, toolbar
    /// buttons (a hand, never a crosshair), a draggable selection, or drawing.
    fn cursor_icon(&self) -> cpui::CursorIcon {
        use cpui::CursorIcon;
        if self.text.is_some() {
            return CursorIcon::Text;
        }
        let Some((x, y)) = self.cursor else {
            return CursorIcon::Default;
        };
        match self.drag {
            Drag::Resize { .. } => return CursorIcon::Grabbing,
            Drag::ShapeMove { .. } => return CursorIcon::Move,
            Drag::Select { .. } | Drag::Shape { .. } => return CursorIcon::Crosshair,
            Drag::None => {}
        }
        if let Some(selection) = self.selection {
            if handle_at(selection, x, y).is_some() {
                return handle_cursor(selection, x, y);
            }
        }
        let on_button = self
            .bar
            .iter()
            .any(|item| item.kind != BarKind::Divider && inside(widen(item.rect, 3.0), x, y))
            || self.bar_bounds().is_some_and(|bounds| inside(bounds, x, y));
        if on_button {
            return CursorIcon::Pointer;
        }
        if let Some(selection) = self.selection {
            if inside_rect(selection, x, y) && self.tool == Tool::Select {
                return CursorIcon::Move;
            }
        }
        CursorIcon::Crosshair
    }

    /// One wheel notch over the width control: +1 (or +2 for text) upwards.
    fn nudge_width(&mut self, up: bool) {
        let action = if self.tool == Tool::Text {
            BarAction::TextSize(if up { 2.0 } else { -2.0 })
        } else {
            BarAction::Width(if up { 1.0 } else { -1.0 })
        };
        self.activate(action);
    }

    /// The options row's `粗细 / 粒度 / 字号` control: label through the plus button.
    fn width_group_rect(&self) -> Option<Rect> {
        let label = match self.tool {
            Tool::Text => tr("字号", "Size"),
            Tool::Mosaic => tr("粒度", "Grain"),
            _ => tr("粗细", "Width"),
        };
        let start = self
            .bar
            .iter()
            .position(|item| item.kind == BarKind::Label && item.label == label)?;
        let row_y = self.bar[start].rect.y;
        let mut left = self.bar[start].rect.x;
        let mut right = left;
        for item in self.bar.iter().skip(start) {
            if (item.rect.y - row_y).abs() > 1.0 || matches!(item.kind, BarKind::Swatch(_)) {
                break;
            }
            left = left.min(item.rect.x);
            right = right.max(item.rect.x + item.rect.w);
        }
        Some(Rect::new(left, row_y, right - left, 26.0))
    }

    fn activate(&mut self, action: BarAction) {
        match action {
            BarAction::Tool(tool) => {
                self.commit_text();
                self.tool = tool;
                if tool != Tool::Select {
                    self.selected = None;
                }
            }
            BarAction::Color(color) => {
                self.commit_text();
                self.color = color;
                let index = if self.tool == Tool::Select {
                    self.selected
                } else {
                    self.scene.last_of_tool(self.tool)
                };
                if let Some(index) = index {
                    self.scene.set_shape_color(index, color);
                }
            }
            BarAction::Width(delta) => {
                self.commit_text();
                self.width = (self.width + delta).clamp(1.0, 20.0);
                let index = if self.tool == Tool::Select {
                    self.selected
                } else {
                    self.scene.last_of_tool(self.tool)
                };
                if let Some(index) = index {
                    self.scene.set_shape_width(index, self.width);
                }
            }
            BarAction::TextSize(delta) => {
                self.commit_text();
                self.text_size = (self.text_size + delta).clamp(10.0, 96.0);
                let index = if self.tool == Tool::Select {
                    self.selected
                } else {
                    self.scene.last_of_tool(self.tool)
                };
                if let Some(index) = index {
                    self.scene.set_shape_text_size(index, self.text_size);
                }
            }
            BarAction::Copy | BarAction::Save | BarAction::Pin | BarAction::Scroll => {
                self.commit_text();
                self.action = Some(action);
            }
            BarAction::Cancel => {
                self.commit_text();
                self.action = Some(BarAction::Cancel);
            }
            BarAction::None => {}
        }
    }

    fn drag_to(&mut self, x: f32, y: f32) {
        match self.drag.clone() {
            Drag::Select { from } => {
                self.selection = Some(RectF::from_corners(
                    Point::new(from.0 as f64, from.1 as f64),
                    Point::new(x as f64, y as f64),
                ));
            }
            Drag::Resize {
                handle,
                from,
                original,
            } => {
                let dx = (x - from.0) as f64;
                let dy = (y - from.1) as f64;
                self.selection = Some(resize(original, handle, dx, dy));
            }
            Drag::Shape { from } => {
                let at = Point::new(x as f64, y as f64);
                let start = Point::new(from.0 as f64, from.1 as f64);
                if let Some(draft) = self.draft.as_mut() {
                    match draft {
                        Shape::Rect { rect, .. }
                        | Shape::Ellipse { rect, .. }
                        | Shape::Mosaic { rect, .. } => {
                            *rect = RectF::from_corners(start, at);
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
                }
            }
            Drag::ShapeMove {
                index,
                from,
                original,
            } => {
                let dx = (x - from.0) as f64;
                let dy = (y - from.1) as f64;
                self.scene.replace_no_undo(index, original.shifted(dx, dy));
            }
            Drag::None => {}
        }
    }

    fn finish_drag(&mut self) {
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::Select { .. } => {
                if let Some(selection) = self.selection {
                    if selection.is_empty() {
                        self.selection = None;
                        self.committed = false;
                    } else {
                        self.committed = true;
                    }
                }
            }
            Drag::Shape { .. } => {
                if let Some(draft) = self.draft.take() {
                    let keep = match &draft {
                        Shape::Rect { rect, .. }
                        | Shape::Ellipse { rect, .. }
                        | Shape::Mosaic { rect, .. } => !rect.is_empty(),
                        _ => true,
                    };
                    if keep {
                        self.scene.add(draft);
                    }
                }
            }
            _ => {}
        }
    }

    fn start_shape(&mut self, tool: Tool, x: f32, y: f32) {
        let at = Point::new(x as f64, y as f64);
        let shape = match tool {
            Tool::Rect => Shape::Rect {
                rect: RectF::new(at.x, at.y, 0.0, 0.0),
                color: self.color,
                width: self.width,
            },
            Tool::Ellipse => Shape::Ellipse {
                rect: RectF::new(at.x, at.y, 0.0, 0.0),
                color: self.color,
                width: self.width,
            },
            Tool::Mosaic => Shape::Mosaic {
                rect: RectF::new(at.x, at.y, 0.0, 0.0),
                // `.block: 6 + width * 2`, the options row's grain control.
                block: 6.0 + self.width * 2.0,
            },
            Tool::Arrow => Shape::Line {
                points: vec![at, at],
                color: self.color,
                width: self.width,
                arrow: true,
            },
            Tool::Pen => Shape::Pen {
                points: vec![at],
                color: self.color,
                width: self.width,
            },
            Tool::Marker => Shape::Marker {
                points: vec![at],
                color: self.color,
                width: self.width,
            },
            _ => return,
        };
        self.draft = Some(shape);
    }

    /// Debug hook: open the inline field at a fixed point, for keyboard-only tests.
    pub fn demo_begin_text(&mut self, at: Point, value: &str) {
        self.begin_text(at, value, None);
    }

    fn begin_text(&mut self, at: Point, value: &str, editing: Option<usize>) {
        self.text = Some(TextEdit {
            at,
            value: value.to_string(),
            preedit: String::new(),
            width: 96.0,
            editing,
            size: self.text_size,
            color: self.color,
        });
    }

    fn commit_text(&mut self) {
        let Some(edit) = self.text.take() else { return };
        let value = edit.value.trim().to_string();
        if value.is_empty() {
            return;
        }
        match edit.editing {
            Some(index) => {
                self.scene.update_text(index, value);
            }
            None => {
                self.scene.add(Shape::Text {
                    at: edit.at,
                    text: value,
                    size: edit.size,
                    color: edit.color,
                });
            }
        }
    }

    // ── painting ────────────────────────────────────────────────────────────

    pub fn paint(&self, frame: &mut Frame<'_>, _area: Rect) {
        let bounds = frame.bounds();
        let (w, h) = (bounds.w, bounds.h);
        let pixels = &self.frame.rgba;

        frame.pixels_scaled(bounds, self.frame.width, self.frame.height, pixels, bounds);

        match self.selection {
            None => {
                frame.rect(
                    bounds,
                    Color::hex(0x000000).alpha((self.dim as f32 * 0.36).clamp(0.0, 1.0)),
                );
                self.paint_hint(frame, w);
            }
            Some(selection) => {
                frame.rect(
                    bounds,
                    Color::hex(0x000000).alpha(self.dim.clamp(0.0, 1.0) as f32),
                );
                let sel = rect(selection);
                frame.within(sel, |frame| {
                    frame.pixels_scaled(bounds, self.frame.width, self.frame.height, pixels, sel);
                });
                frame.within(sel, |frame| {
                    paint_scene(
                        frame,
                        &self.scene,
                        self.draft.as_ref(),
                        Point::new(0.0, 0.0),
                        sel,
                        Some((&self.frame, self.scale)),
                    );
                });
                self.paint_selection(frame, sel);
                if self.committed {
                    self.paint_bar(frame);
                } else {
                    self.paint_hint(frame, w);
                }
                if self.text.is_some() {
                    self.paint_text_field(frame, w);
                }
            }
        }

        if let Some((x, y)) = self.cursor {
            if !self.committed {
                self.paint_magnifier(frame, x, y, w, h);
            }
        }
    }

    fn paint_hint(&self, frame: &mut Frame<'_>, w: f32) {
        let text = tr("拖动选择区域 · Esc 取消", "Drag to select · Esc to cancel");
        let font = Font::ui(12.0);
        let tw = frame.measure(font, text);
        let rect = Rect::new((w - tw - 28.0) / 2.0, 22.0, tw + 28.0, 30.0);
        frame.rounded(rect, 10.0, theme::panel());
        stroke_rounded(frame, rect, 10.0, 1.0, theme::panel_border());
        draw_text(
            frame,
            font,
            (rect.x + 14.0, rect.y + 19.5),
            text,
            theme::text_dim(),
        );
    }

    fn paint_selection(&self, frame: &mut Frame<'_>, sel: Rect) {
        let accent = theme::accent();
        frame.rect(Rect::new(sel.x, sel.y, sel.w, 1.0), accent);
        frame.rect(Rect::new(sel.x, sel.y + sel.h - 1.0, sel.w, 1.0), accent);
        frame.rect(Rect::new(sel.x, sel.y, 1.0, sel.h), accent);
        frame.rect(Rect::new(sel.x + sel.w - 1.0, sel.y, 1.0, sel.h), accent);

        for (hx, hy) in handles(sel) {
            let handle = Rect::new(hx - 3.0, hy - 3.0, 6.0, 6.0);
            frame.rect(handle, Color::hex(0xffffff));
            stroke_rounded(frame, handle, 0.0, 1.0, accent);
        }

        let label = format!("{} × {}", sel.w.round(), sel.h.round());
        let font = Font::ui(11.0);
        let tw = frame.measure(font, &label);
        let top = (sel.y - 4.0).max(14.0) - 20.0;
        let rect = Rect::new(sel.x, top, tw + 12.0, 20.0);
        frame.rounded(rect, 4.0, theme::panel());
        stroke_rounded(frame, rect, 4.0, 1.0, theme::panel_border());
        draw_text(
            frame,
            font,
            (rect.x + 6.0, rect.y + 15.0),
            &label,
            theme::text(),
        );
    }

    fn paint_text_field(&self, frame: &mut Frame<'_>, w: f32) {
        let Some(edit) = self.text.as_ref() else {
            return;
        };
        let rect = text_rect(edit);
        stroke_rounded(
            frame,
            Rect::new(rect.x - 2.0, rect.y - 2.0, rect.w + 4.0, rect.h + 4.0),
            5.0,
            2.0,
            Color::hex(0xffffff).alpha(0.9),
        );
        stroke_rounded(frame, rect, 4.0, 1.0, Color::hex(0x000000).alpha(0.75));

        let font = Font::ui(edit.size as f32);
        let color = ink(edit.color);
        let baseline = rect.y + edit.size as f32 + 1.0;
        draw_text(frame, font, (rect.x + 5.0, baseline), &edit.value, color);
        let caret = rect.x + 5.0 + frame.measure(font, &edit.value);
        frame.rect(
            Rect::new(caret, rect.y + 3.0, 1.0, edit.size as f32 + 2.0),
            color,
        );
        let _ = w;
    }

    fn paint_bar(&self, frame: &mut Frame<'_>) {
        if self.bar.is_empty() {
            return;
        }
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for item in &self.bar {
            min_x = min_x.min(item.rect.x);
            min_y = min_y.min(item.rect.y);
            max_x = max_x.max(item.rect.x + item.rect.w);
            max_y = max_y.max(item.rect.y + item.rect.h);
        }
        let panel = Rect::new(
            min_x - 6.0,
            min_y - 6.0,
            max_x - min_x + 12.0,
            max_y - min_y + 12.0,
        );
        frame.shadow(
            panel,
            10.0,
            28.0,
            8.0,
            Color::hex(0x000000).alpha(0.34),
            None,
        );
        frame.rounded(panel, 10.0, theme::panel());
        stroke_rounded(frame, panel, 10.0, 1.0, theme::panel_border());

        for item in &self.bar {
            match item.kind {
                BarKind::Divider => {
                    frame.rect(
                        Rect::new(item.rect.x, item.rect.y + 4.0, 1.0, 18.0),
                        theme::panel_border(),
                    );
                }
                BarKind::Swatch(color) => {
                    let center = (item.rect.x + 8.0, item.rect.y + 8.0);
                    frame.rounded(
                        Rect::new(center.0 - 8.0, center.1 - 8.0, 16.0, 16.0),
                        8.0,
                        ink(color),
                    );
                    stroke_rounded(
                        frame,
                        Rect::new(center.0 - 8.0, center.1 - 8.0, 16.0, 16.0),
                        8.0,
                        1.0,
                        Color::hex(0xffffff).alpha(0.28),
                    );
                    if item.selected {
                        stroke_rounded(
                            frame,
                            Rect::new(center.0 - 9.5, center.1 - 9.5, 19.0, 19.0),
                            9.5,
                            2.0,
                            theme::accent(),
                        );
                    }
                }
                BarKind::Label => {
                    draw_text(
                        frame,
                        Font::ui(12.0),
                        (item.rect.x, item.rect.y + 17.0),
                        &item.label,
                        theme::text_dim(),
                    );
                }
                BarKind::Button => {
                    if item.primary {
                        frame.rounded(item.rect, 6.0, theme::accent());
                    } else if item.selected {
                        frame.rounded(item.rect, 6.0, theme::accent_soft());
                        stroke_rounded(frame, item.rect, 6.0, 1.0, theme::accent().alpha(0.5));
                    } else if self.hover == Some(item.action) {
                        frame.rounded(item.rect, 6.0, Color::hex(0xffffff).alpha(0.1));
                    }
                    let font = Font::ui(12.0);
                    let tw = frame.measure(font, &item.label);
                    let color = if item.primary || item.selected {
                        theme::text()
                    } else if item.dim {
                        theme::text_dim()
                    } else {
                        theme::text()
                    };
                    draw_text(
                        frame,
                        font,
                        (
                            item.rect.x + (item.rect.w - tw) / 2.0,
                            item.rect.y + (item.rect.h - 12.0) / 2.0 + 9.5,
                        ),
                        &item.label,
                        color,
                    );
                }
            }
        }
    }

    fn paint_magnifier(&self, frame: &mut Frame<'_>, x: f32, y: f32, w: f32, h: f32) {
        let width = 132.0;
        let height = 99.0;
        let zoom = self.magnifier_zoom.clamp(2.0, 16.0) as f32;
        let source_w = width / zoom;
        let source_h = height / zoom;

        let mut left = x + 24.0;
        let mut top = y + 24.0;
        if left + width > w {
            left = x - width - 24.0;
        }
        if top + height > h {
            top = y - height - 24.0;
        }
        let left = left.max(4.0);
        let top = top.max(4.0);

        let scale = self.scale;
        let pw = (width * scale) as u32;
        let ph = (height * scale) as u32;
        let mut rgba = vec![0u8; (pw * ph * 4) as usize];
        for dy in 0..ph {
            let sy = ((y + (dy as f32 / scale - source_h / 2.0)) * scale).round() as i64;
            for dx in 0..pw {
                let sx = ((x + (dx as f32 / scale - source_w / 2.0)) * scale).round() as i64;
                let sx = sx.clamp(0, self.frame.width as i64 - 1) as usize;
                let sy = sy.clamp(0, self.frame.height as i64 - 1) as usize;
                let from = (sy * self.frame.width as usize + sx) * 4;
                let to = ((dy * pw + dx) * 4) as usize;
                rgba[to..to + 4].copy_from_slice(&self.frame.rgba[from..from + 4]);
            }
        }
        frame.pixels((left, top), pw, ph, &rgba, frame.bounds());

        let border = Color::hex(0xffffff).alpha(0.35);
        frame.rect(Rect::new(left, top, width, 1.0), border);
        frame.rect(Rect::new(left, top + height - 1.0, width, 1.0), border);
        frame.rect(Rect::new(left, top, 1.0, height), border);
        frame.rect(Rect::new(left + width - 1.0, top, 1.0, height), border);

        let centre = (left + width / 2.0, top + height / 2.0);
        frame.rect(
            Rect::new(centre.0, centre.1 - 6.0, 1.0, 12.0),
            theme::accent(),
        );
        frame.rect(
            Rect::new(centre.0 - 6.0, centre.1, 12.0, 1.0),
            theme::accent(),
        );

        frame.rect(
            Rect::new(left, top + height, width, 18.0),
            Color::hex(0x141416).alpha(0.92),
        );
        let (r, g, b) = colour_at(
            &self.frame,
            (x * scale).round() as i64,
            (y * scale).round() as i64,
        );
        let size = match self.drag {
            Drag::Select { from } => format!(
                "  {:.0}×{:.0}",
                (x - from.0).abs().round(),
                (y - from.1).abs().round()
            ),
            _ => String::new(),
        };
        let label = format!("{:.0}, {:.0}   #{:02X}{:02X}{:02X}{}", x, y, r, g, b, size);
        draw_text(
            frame,
            Font::ui(11.0),
            (left + 6.0, top + height + 13.0),
            &label,
            theme::text(),
        );
        frame.rounded(
            Rect::new(left + width - 16.0, top + height + 4.0, 12.0, 10.0),
            2.0,
            Color {
                r: r as f32 / 255.0,
                g: g as f32 / 255.0,
                b: b as f32 / 255.0,
                a: 1.0,
            },
        );
    }
}

#[derive(Clone, Copy)]
pub struct Editor {
    pub tool: Tool,
    pub color: Ink,
    pub width: f64,
    pub text_size: f64,
}

fn text_rect(edit: &TextEdit) -> Rect {
    Rect::new(
        edit.at.x as f32,
        (edit.at.y - edit.size) as f32 - 6.0,
        edit.width + 12.0,
        edit.size as f32 + 8.0,
    )
}

fn shortcut_tool(text: Option<char>) -> Option<Tool> {
    match text? {
        'v' => Some(Tool::Select),
        'r' => Some(Tool::Rect),
        'o' => Some(Tool::Ellipse),
        'a' => Some(Tool::Arrow),
        'p' => Some(Tool::Pen),
        'h' => Some(Tool::Marker),
        'm' => Some(Tool::Mosaic),
        't' => Some(Tool::Text),
        'n' => Some(Tool::Counter),
        _ => None,
    }
}

fn rect(value: RectF) -> Rect {
    Rect::new(
        value.x as f32,
        value.y as f32,
        value.w as f32,
        value.h as f32,
    )
}

fn ink(color: Ink) -> Color {
    Color {
        r: color.r as f32 / 255.0,
        g: color.g as f32 / 255.0,
        b: color.b as f32 / 255.0,
        a: color.a as f32 / 255.0,
    }
}

fn widen(rect: Rect, by: f32) -> Rect {
    Rect::new(
        rect.x - by,
        rect.y - by,
        rect.w + by * 2.0,
        rect.h + by * 2.0,
    )
}

fn inside(rect: Rect, x: f32, y: f32) -> bool {
    x >= rect.x && y >= rect.y && x <= rect.x + rect.w && y <= rect.y + rect.h
}

fn inside_rect(rect: RectF, x: f32, y: f32) -> bool {
    rect.contains(Point::new(x as f64, y as f64))
}

fn handles(sel: Rect) -> [(f32, f32); 8] {
    [
        (sel.x, sel.y),
        (sel.x + sel.w / 2.0, sel.y),
        (sel.x + sel.w, sel.y),
        (sel.x + sel.w, sel.y + sel.h / 2.0),
        (sel.x + sel.w, sel.y + sel.h),
        (sel.x + sel.w / 2.0, sel.y + sel.h),
        (sel.x, sel.y + sel.h),
        (sel.x, sel.y + sel.h / 2.0),
    ]
}

fn handle_at(selection: RectF, x: f32, y: f32) -> Option<Handle> {
    let points = [
        (Handle::TopLeft, selection.x, selection.y),
        (Handle::Top, selection.x + selection.w / 2.0, selection.y),
        (Handle::TopRight, selection.x + selection.w, selection.y),
        (
            Handle::Right,
            selection.x + selection.w,
            selection.y + selection.h / 2.0,
        ),
        (
            Handle::BottomRight,
            selection.x + selection.w,
            selection.y + selection.h,
        ),
        (
            Handle::Bottom,
            selection.x + selection.w / 2.0,
            selection.y + selection.h,
        ),
        (Handle::BottomLeft, selection.x, selection.y + selection.h),
        (Handle::Left, selection.x, selection.y + selection.h / 2.0),
    ];
    points
        .into_iter()
        .find(|(_, px, py)| {
            *(px) - x as f64 <= 6.0
                && (x as f64 - *px) <= 6.0
                && *(py) - y as f64 <= 6.0
                && (y as f64 - *py) <= 6.0
        })
        .map(|(handle, _, _)| handle)
}

fn handle_cursor(selection: RectF, x: f32, y: f32) -> cpui::CursorIcon {
    match handle_at(selection, x, y) {
        Some(Handle::TopLeft | Handle::BottomRight) => cpui::CursorIcon::ResizeNwse,
        Some(Handle::TopRight | Handle::BottomLeft) => cpui::CursorIcon::ResizeNesw,
        Some(Handle::Left | Handle::Right) => cpui::CursorIcon::ResizeHorizontal,
        Some(Handle::Top | Handle::Bottom) => cpui::CursorIcon::ResizeVertical,
        None => cpui::CursorIcon::Crosshair,
    }
}

fn resize(original: RectF, handle: Handle, dx: f64, dy: f64) -> RectF {
    let (mut x0, mut y0) = (original.x, original.y);
    let (mut x1, mut y1) = (original.x + original.w, original.y + original.h);
    match handle {
        Handle::TopLeft => {
            x0 += dx;
            y0 += dy;
        }
        Handle::Top => y0 += dy,
        Handle::TopRight => {
            x1 += dx;
            y0 += dy;
        }
        Handle::Right => x1 += dx,
        Handle::BottomRight => {
            x1 += dx;
            y1 += dy;
        }
        Handle::Bottom => y1 += dy,
        Handle::BottomLeft => {
            x0 += dx;
            y1 += dy;
        }
        Handle::Left => x0 += dx,
    }
    let min = 2.0;
    if x1 - x0 < min {
        if x0 != original.x {
            x0 = x1 - min;
        } else {
            x1 = x0 + min;
        }
    }
    if y1 - y0 < min {
        if y0 != original.y {
            y0 = y1 - min;
        } else {
            y1 = y0 + min;
        }
    }
    RectF::from_corners(Point::new(x0, y0), Point::new(x1, y1))
}

fn colour_at(frame: &Image, x: i64, y: i64) -> (u8, u8, u8) {
    let x = x.clamp(0, frame.width as i64 - 1) as usize;
    let y = y.clamp(0, frame.height as i64 - 1) as usize;
    let index = (y * frame.width as usize + x) * 4;
    (
        frame.rgba[index],
        frame.rgba[index + 1],
        frame.rgba[index + 2],
    )
}

fn stroke_rounded(frame: &mut Frame<'_>, rect: Rect, radius: f32, width: f32, color: Color) {
    let mut path = Path::new();
    path.rounded_rect(rect, radius);
    frame.stroke_path(
        &path,
        cpui_render::StrokeStyle::new(width),
        color,
        frame.bounds(),
    );
}

pub fn paint_scene(
    frame: &mut Frame<'_>,
    scene: &Scene,
    draft: Option<&Shape>,
    offset: Point,
    clip: Rect,
    source: Option<(&Image, f32)>,
) {
    for shape in scene.shapes() {
        paint_shape(frame, shape, offset, clip, source);
    }
    if let Some(draft) = draft {
        paint_shape(frame, draft, offset, clip, source);
    }
}

fn paint_shape(
    frame: &mut Frame<'_>,
    shape: &Shape,
    offset: Point,
    clip: Rect,
    source: Option<(&Image, f32)>,
) {
    match shape {
        Shape::Rect { rect, color, width } => {
            let rect = shifted_rect(*rect, offset);
            if rect.w > 0.0 && rect.h > 0.0 {
                let mut path = Path::new();
                path.rounded_rect(rect, 0.0);
                frame.stroke_path(
                    &path,
                    cpui_render::StrokeStyle::new(*width as f32),
                    ink(*color),
                    clip,
                );
            }
        }
        Shape::Ellipse { rect, color, width } => {
            let rect = shifted_rect(*rect, offset);
            let mut path = Path::new();
            ellipse_path(&mut path, rect);
            frame.stroke_path(
                &path,
                cpui_render::StrokeStyle::new(*width as f32),
                ink(*color),
                clip,
            );
        }
        Shape::Line {
            points,
            color,
            width,
            arrow,
        } => {
            if points.len() < 2 {
                return;
            }
            let mut path = Path::new();
            let start = point_xy(points[0], offset);
            path.move_to(start.0, start.1);
            if *arrow {
                let (tip, shaft, (plus, minus)) = arrow_head(points, *width);
                let shaft = point_xy(shaft, offset);
                path.line_to(shaft.0, shaft.1);
                frame.stroke_path(
                    &path,
                    cpui_render::StrokeStyle::new(*width as f32).cap(cpui_render::LineCap::Round),
                    ink(*color),
                    clip,
                );
                let tip = point_xy(tip, offset);
                let plus = point_xy(plus, offset);
                let minus = point_xy(minus, offset);
                frame.polygon(&[tip, plus, minus], ink(*color), clip);
            } else {
                for point in points.iter().skip(1) {
                    let at = point_xy(*point, offset);
                    path.line_to(at.0, at.1);
                }
                frame.stroke_path(
                    &path,
                    cpui_render::StrokeStyle::new(*width as f32).cap(cpui_render::LineCap::Round),
                    ink(*color),
                    clip,
                );
            }
        }
        Shape::Pen {
            points,
            color,
            width,
        } => {
            if points.len() < 2 {
                return;
            }
            let mut path = Path::new();
            let start = point_xy(points[0], offset);
            path.move_to(start.0, start.1);
            for point in points.iter().skip(1) {
                let at = point_xy(*point, offset);
                path.line_to(at.0, at.1);
            }
            frame.stroke_path(
                &path,
                cpui_render::StrokeStyle::new(*width as f32).cap(cpui_render::LineCap::Round),
                ink(*color),
                clip,
            );
        }
        Shape::Marker {
            points,
            color,
            width,
        } => {
            let mut path = Path::new();
            let start = point_xy(points[0], offset);
            path.move_to(start.0, start.1);
            for point in points.iter().skip(1) {
                let at = point_xy(*point, offset);
                path.line_to(at.0, at.1);
            }
            frame.stroke_path(
                &path,
                cpui_render::StrokeStyle::new(*width as f32 * 3.0).cap(cpui_render::LineCap::Round),
                ink(*color).alpha(0.35),
                clip,
            );
        }
        Shape::Mosaic { rect, block } => {
            if let Some((source, source_scale)) = source {
                paint_mosaic(frame, *rect, *block, offset, clip, source, source_scale);
            }
        }
        Shape::Text {
            at,
            text,
            size,
            color,
        } => {
            let at = point_xy(*at, offset);
            frame.text(
                Font::ui(*size as f32),
                (at.0, at.1),
                text,
                ink(*color),
                clip,
            );
        }
        Shape::Counter { at, number, color } => {
            let at = point_xy(*at, offset);
            frame.rounded(
                Rect::new(at.0 - 14.0, at.1 - 14.0, 28.0, 28.0),
                14.0,
                ink(*color),
            );
            let text = number.to_string();
            let font = Font::ui(15.0);
            let tw = frame.measure(font, &text);
            frame.text(
                font,
                (at.0 - tw / 2.0, at.1 + 5.0),
                &text,
                Color::hex(0xffffff),
                clip,
            );
        }
    }
}

fn paint_mosaic(
    frame: &mut Frame<'_>,
    rect: RectF,
    block: f64,
    offset: Point,
    clip: Rect,
    source: &Image,
    source_scale: f32,
) {
    let block_px = (block as f32).max(2.0);
    let left = rect.x - offset.x;
    let top = rect.y - offset.y;
    let (w, h) = (rect.w, rect.h);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let mut y = top;
    while y < top + h {
        let mut x = left;
        while x < left + w {
            let bw = block_px.min((left + w - x) as f32);
            let bh = block_px.min((top + h - y) as f32);
            // The frame is in device pixels; `x`/`y`/`block` are points.
            let color = average_color(
                source,
                (x as f32) * source_scale,
                (y as f32) * source_scale,
                bw * source_scale,
                bh * source_scale,
            );
            frame.rounded(Rect::new(x as f32, y as f32, bw, bh), 0.0, color);
            x += block_px as f64;
        }
        y += block_px as f64;
    }
    let _ = clip;
}

fn average_color(frame: &Image, x: f32, y: f32, w: f32, h: f32) -> Color {
    let x0 = x.round().max(0.0) as i64;
    let y0 = y.round().max(0.0) as i64;
    let x1 = (x + w).round().min(frame.width as f32) as i64;
    let y1 = (y + h).round().min(frame.height as f32) as i64;
    let mut r = 0u64;
    let mut g = 0u64;
    let mut b = 0u64;
    let mut count = 0u64;
    for py in y0..y1.max(y0) {
        for px in x0..x1.max(x0) {
            let index = ((py as usize * frame.width as usize) + px as usize) * 4;
            r += frame.rgba[index] as u64;
            g += frame.rgba[index + 1] as u64;
            b += frame.rgba[index + 2] as u64;
            count += 1;
        }
    }
    if count == 0 {
        return Color::hex(0x000000);
    }
    Color {
        r: (r / count) as f32 / 255.0,
        g: (g / count) as f32 / 255.0,
        b: (b / count) as f32 / 255.0,
        a: 1.0,
    }
}

fn point_xy(point: Point, offset: Point) -> (f32, f32) {
    ((point.x - offset.x) as f32, (point.y - offset.y) as f32)
}

fn shifted_rect(rect: RectF, offset: Point) -> Rect {
    Rect::new(
        (rect.x - offset.x) as f32,
        (rect.y - offset.y) as f32,
        rect.w as f32,
        rect.h as f32,
    )
}

fn ellipse_path(path: &mut Path, rect: Rect) {
    const KAPPA: f32 = 0.552_284_8;
    let (cx, cy) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
    let (rx, ry) = (rect.w / 2.0, rect.h / 2.0);
    path.move_to(cx + rx, cy);
    path.cubic_to(
        cx + rx,
        cy + ry * KAPPA,
        cx + rx * KAPPA,
        cy + ry,
        cx,
        cy + ry,
    );
    path.cubic_to(
        cx - rx * KAPPA,
        cy + ry,
        cx - rx,
        cy + ry * KAPPA,
        cx - rx,
        cy,
    );
    path.cubic_to(
        cx - rx,
        cy - ry * KAPPA,
        cx - rx * KAPPA,
        cy - ry,
        cx,
        cy - ry,
    );
    path.cubic_to(
        cx + rx * KAPPA,
        cy - ry,
        cx + rx,
        cy - ry * KAPPA,
        cx + rx,
        cy,
    );
    path.close();
}

fn arrow_head(points: &[Point], width: f64) -> (Point, Point, (Point, Point)) {
    let tip = *points.last().unwrap();
    let previous = points
        .get(points.len().saturating_sub(2))
        .copied()
        .unwrap_or(tip);
    let angle = (tip.y - previous.y).atan2(tip.x - previous.x);
    let length = (12.0f64).max(width * 4.5);
    let along = |distance: f64| {
        Point::new(
            tip.x - angle.cos() * distance,
            tip.y - angle.sin() * distance,
        )
    };
    let base = along(length);
    let half = length * 0.42;
    let spread_x = (angle + std::f64::consts::FRAC_PI_2).cos() * half;
    let spread_y = (angle + std::f64::consts::FRAC_PI_2).sin() * half;
    (
        tip,
        along(length * 0.72),
        (
            Point::new(base.x + spread_x, base.y + spread_y),
            Point::new(base.x - spread_x, base.y - spread_y),
        ),
    )
}

fn layout_bar(
    size: (f32, f32),
    editor: Editor,
    selection: Option<RectF>,
    measure: &dyn Fn(&str, f32) -> f32,
) -> Vec<BarItem> {
    let Some(selection) = selection else {
        return Vec::new();
    };
    let (w, h) = size;

    struct Entry {
        width: f32,
        height: f32,
        action: BarAction,
        kind: BarKind,
        label: String,
        selected: bool,
        primary: bool,
        dim: bool,
        group_gap_before: f32,
    }

    // Row one: tools (gap 2), divider (margin 2), scrolling capture, divider, actions.
    let mut row1: Vec<Entry> = Vec::new();
    for tool in Tool::ALL {
        row1.push(Entry {
            width: measure(tool.label(), 12.0) + 16.0,
            height: 26.0,
            action: BarAction::Tool(tool),
            kind: BarKind::Button,
            label: tool.label().to_string(),
            selected: tool == editor.tool,
            primary: false,
            dim: true,
            group_gap_before: if row1.is_empty() { 0.0 } else { 2.0 },
        });
    }
    row1.push(Entry {
        width: 1.0,
        height: 18.0,
        action: BarAction::None,
        kind: BarKind::Divider,
        label: String::new(),
        selected: false,
        primary: false,
        dim: false,
        group_gap_before: 4.0 + 2.0,
    });
    row1.push(Entry {
        width: measure(tr("滚动截屏", "Scrolling capture"), 12.0) + 20.0,
        height: 28.0,
        action: BarAction::Scroll,
        kind: BarKind::Button,
        label: tr("滚动截屏", "Scrolling capture").to_string(),
        selected: false,
        primary: false,
        dim: false,
        group_gap_before: 2.0 + 4.0,
    });
    row1.push(Entry {
        width: 1.0,
        height: 18.0,
        action: BarAction::None,
        kind: BarKind::Divider,
        label: String::new(),
        selected: false,
        primary: false,
        dim: false,
        group_gap_before: 4.0 + 2.0,
    });
    for (index, (label, action, primary)) in [
        (tr("复制", "Copy"), BarAction::Copy, true),
        (tr("保存", "Save"), BarAction::Save, false),
        (tr("贴图", "Pin"), BarAction::Pin, false),
        (tr("取消", "Cancel"), BarAction::Cancel, false),
    ]
    .into_iter()
    .enumerate()
    {
        row1.push(Entry {
            width: measure(label, 12.0) + 20.0,
            height: 28.0,
            action,
            kind: BarKind::Button,
            label: label.to_string(),
            selected: false,
            primary,
            dim: false,
            group_gap_before: if index == 0 { 2.0 + 4.0 } else { 4.0 },
        });
    }
    let row1_w: f32 = row1.iter().map(|entry| entry.width).sum::<f32>()
        + row1.iter().map(|entry| entry.group_gap_before).sum::<f32>();
    let row1_h = row1.iter().map(|entry| entry.height).fold(0.0f32, f32::max);

    // Row two: only the options the chosen tool needs (gap 4).
    let show_options = editor.tool != Tool::Select;
    let mut row2: Vec<Entry> = Vec::new();
    if show_options {
        if editor.tool != Tool::Mosaic {
            for value in theme::PALETTE {
                let color = Ink::rgb((value >> 16) as u8, (value >> 8) as u8, value as u8);
                row2.push(Entry {
                    width: 16.0,
                    height: 16.0,
                    action: BarAction::Color(color),
                    kind: BarKind::Swatch(color),
                    label: String::new(),
                    selected: color == editor.color,
                    primary: false,
                    dim: false,
                    group_gap_before: if row2.is_empty() { 0.0 } else { 4.0 },
                });
            }
        }
        let label = match editor.tool {
            Tool::Text => tr("字号", "Size"),
            Tool::Mosaic => tr("粒度", "Grain"),
            _ => tr("粗细", "Width"),
        };
        row2.push(Entry {
            width: measure(label, 12.0) + 2.0,
            height: 26.0,
            action: BarAction::None,
            kind: BarKind::Label,
            label: label.to_string(),
            selected: false,
            primary: false,
            dim: false,
            group_gap_before: 4.0 + 2.0,
        });
        let minus = if editor.tool == Tool::Text {
            -2.0
        } else {
            -1.0
        };
        row2.push(Entry {
            width: 22.0,
            height: 26.0,
            action: if editor.tool == Tool::Text {
                BarAction::TextSize(minus)
            } else {
                BarAction::Width(minus)
            },
            kind: BarKind::Button,
            label: "−".to_string(),
            selected: false,
            primary: false,
            dim: true,
            group_gap_before: 2.0,
        });
        row2.push(Entry {
            width: 18.0,
            height: 26.0,
            action: BarAction::None,
            kind: BarKind::Label,
            label: format!(
                "{}",
                if editor.tool == Tool::Text {
                    editor.text_size.round()
                } else {
                    editor.width.round()
                }
            ),
            selected: false,
            primary: false,
            dim: false,
            group_gap_before: 2.0,
        });
        let plus = if editor.tool == Tool::Text { 2.0 } else { 1.0 };
        row2.push(Entry {
            width: 22.0,
            height: 26.0,
            action: if editor.tool == Tool::Text {
                BarAction::TextSize(plus)
            } else {
                BarAction::Width(plus)
            },
            kind: BarKind::Button,
            label: "+".to_string(),
            selected: false,
            primary: false,
            dim: true,
            group_gap_before: 2.0,
        });
    }
    let row2_w: f32 = row2.iter().map(|entry| entry.width).sum::<f32>()
        + row2.iter().map(|entry| entry.group_gap_before).sum::<f32>();

    // `.toolbar { padding: 6px; gap: 4px }`; the options row adds a 1px border and 4px padding.
    let padding = 6.0;
    let panel_w = row1_w.max(if show_options { row2_w } else { 0.0 }) + padding * 2.0;
    let options_gap = if show_options { 1.0 + 4.0 } else { 0.0 };
    let panel_x = ((w - panel_w) / 2.0).max(8.0);
    let below = selection.y as f32 + selection.h as f32;
    let panel_y = if below + 50.0 < h {
        below + 10.0
    } else {
        (selection.y as f32 - 50.0).max(8.0)
    };

    let mut items = Vec::new();
    let mut x = panel_x + padding;
    for entry in &row1 {
        x += entry.group_gap_before;
        let y = panel_y + padding + (row1_h - entry.height) / 2.0;
        items.push(BarItem {
            rect: Rect::new(x, y, entry.width, entry.height),
            action: entry.action,
            kind: entry.kind,
            label: entry.label.clone(),
            selected: entry.selected,
            primary: entry.primary,
            dim: entry.dim,
        });
        x += entry.width;
    }

    if show_options {
        let mut x = panel_x + padding;
        let y = panel_y + padding + row1_h + options_gap;
        for entry in &row2 {
            x += entry.group_gap_before;
            let offset = if matches!(entry.kind, BarKind::Swatch(_)) {
                (26.0 - entry.height) / 2.0
            } else {
                0.0
            };
            items.push(BarItem {
                rect: Rect::new(x, y + offset, entry.width, entry.height),
                action: entry.action,
                kind: entry.kind,
                label: entry.label.clone(),
                selected: entry.selected,
                primary: entry.primary,
                dim: entry.dim,
            });
            x += entry.width;
        }
    }
    items
}

/// `Frame::text` needs its clip rect, and every overlay call wants the whole frame.
pub fn draw_text(frame: &mut Frame<'_>, font: Font, at: (f32, f32), text: &str, color: Color) {
    let clip = frame.bounds();
    frame.text(font, at, text, color, clip);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure(text: &str, size: f32) -> f32 {
        text.chars().count() as f32 * size * 0.6
    }

    fn editor(tool: Tool) -> Editor {
        Editor {
            tool,
            color: Ink::RED,
            width: 3.0,
            text_size: 21.0,
        }
    }

    #[test]
    fn the_options_row_appears_for_drawing_tools_only() {
        let selection = Some(RectF::new(100.0, 100.0, 300.0, 200.0));
        let select_bar = layout_bar((1200.0, 800.0), editor(Tool::Select), selection, &measure);
        let rect_bar = layout_bar((1200.0, 800.0), editor(Tool::Rect), selection, &measure);
        let text_bar = layout_bar((1200.0, 800.0), editor(Tool::Text), selection, &measure);

        assert!(rect_bar.len() > select_bar.len());
        assert_eq!(
            rect_bar.len() - select_bar.len(),
            8 + 4,
            "eight swatches, a label, minus, value and plus"
        );
        assert_eq!(text_bar.len(), rect_bar.len());
        assert!(
            text_bar.iter().any(|item| item.label == "+"),
            "the size row still has its step buttons"
        );
    }

    fn test_state() -> OverlayState {
        OverlayState {
            tag: 1,
            window: Window::MAIN,
            monitor: pinshot_core::Monitor {
                id: 0,
                name: String::new(),
                bounds: pinshot_core::Rect::new(0, 0, 100, 100),
                scale: 1.0,
                pixel_width: 100,
                pixel_height: 100,
                primary: true,
            },
            frame: std::sync::Arc::new(pinshot_core::Image::new(1, 1)),
            size: (1200.0, 800.0),
            scale: 1.0,
            dim: 0.5,
            magnifier_zoom: 8.0,
            selection: Some(RectF::new(10.0, 10.0, 300.0, 200.0)),
            committed: true,
            selected: None,
            scene: Scene::default(),
            draft: None,
            tool: Tool::Rect,
            color: Ink::RED,
            width: 3.0,
            text_size: 21.0,
            cursor: None,
            drag: Drag::None,
            text: None,
            bar: Vec::new(),
            hover: None,
            action: None,
            closed: false,
        }
    }

    #[test]
    fn the_toolbar_uses_a_hand_and_the_canvas_a_crosshair() {
        use cpui::CursorIcon;
        let mut state = test_state();
        let measure = |text: &str, size: f32| text.len() as f32 * size * 0.5;
        state.bar = layout_bar(state.size, state.editor(), state.selection, &measure);

        for action in [BarAction::Copy, BarAction::Cancel] {
            let button = state
                .bar
                .iter()
                .find(|item| item.action == action)
                .unwrap_or_else(|| panic!("{action:?} button missing"));
            state.cursor = Some((
                button.rect.x + button.rect.w / 2.0,
                button.rect.y + button.rect.h / 2.0,
            ));
            assert_eq!(
                state.cursor_icon(),
                CursorIcon::Pointer,
                "{action:?} button"
            );
        }
        let button = state
            .bar
            .iter()
            .find(|item| item.kind == BarKind::Button)
            .expect("a button");
        state.cursor = Some((
            button.rect.x + button.rect.w / 2.0,
            button.rect.y + button.rect.h / 2.0,
        ));
        assert_eq!(state.cursor_icon(), CursorIcon::Pointer);

        // The gap between buttons stays a hand, not a crosshair.
        state.cursor = Some((button.rect.x - 3.0, button.rect.y + 4.0));
        assert_eq!(state.cursor_icon(), CursorIcon::Pointer);

        state.cursor = Some((500.0, 500.0));
        assert_eq!(state.cursor_icon(), CursorIcon::Crosshair);

        state.cursor = Some((10.0, 10.0));
        assert_eq!(state.cursor_icon(), CursorIcon::ResizeNwse);

        state.tool = Tool::Select;
        state.cursor = Some((150.0, 100.0));
        assert_eq!(state.cursor_icon(), CursorIcon::Move);
    }

    #[test]
    fn a_wheel_notch_nudges_the_width_and_the_last_shape() {
        let mut state = OverlayState {
            tag: 1,
            window: Window::MAIN,
            monitor: pinshot_core::Monitor {
                id: 0,
                name: String::new(),
                bounds: pinshot_core::Rect::new(0, 0, 100, 100),
                scale: 1.0,
                pixel_width: 100,
                pixel_height: 100,
                primary: true,
            },
            frame: std::sync::Arc::new(pinshot_core::Image::new(1, 1)),
            size: (1200.0, 800.0),
            scale: 1.0,
            dim: 0.5,
            magnifier_zoom: 8.0,
            selection: Some(RectF::new(10.0, 10.0, 300.0, 200.0)),
            committed: true,
            selected: None,
            scene: Scene::default(),
            draft: None,
            tool: Tool::Rect,
            color: Ink::RED,
            width: 3.0,
            text_size: 21.0,
            cursor: None,
            drag: Drag::None,
            text: None,
            bar: Vec::new(),
            hover: None,
            action: None,
            closed: false,
        };
        state.scene.add(Shape::Rect {
            rect: RectF::new(20.0, 20.0, 80.0, 60.0),
            color: Ink::RED,
            width: 3.0,
        });
        state.nudge_width(true);
        assert_eq!(state.width, 4.0);
        assert!(matches!(
            state.scene.shapes()[0],
            Shape::Rect { width, .. } if width == 4.0
        ));

        state.tool = Tool::Text;
        state.text_size = 21.0;
        state.nudge_width(true);
        assert_eq!(state.text_size, 23.0);
    }

    #[test]
    fn the_toolbar_is_centred_and_sits_below_the_selection() {
        let selection = Some(RectF::new(200.0, 100.0, 400.0, 200.0));
        let bar = layout_bar((1200.0, 800.0), editor(Tool::Rect), selection, &measure);
        let left = bar.iter().map(|i| i.rect.x).fold(f32::INFINITY, f32::min);
        let right = bar
            .iter()
            .map(|i| i.rect.x + i.rect.w)
            .fold(f32::NEG_INFINITY, f32::max);
        let centre = (left + right) / 2.0;
        assert!(
            (centre - 600.0).abs() < 1.0,
            "toolbar centred on the display"
        );
        let top = bar.iter().map(|i| i.rect.y).fold(f32::INFINITY, f32::min);
        assert!(top >= 310.0, "toolbar below the selection's bottom edge");
    }

    #[test]
    fn the_toolbar_moves_above_a_selection_with_no_room_below() {
        let selection = Some(RectF::new(200.0, 650.0, 400.0, 130.0));
        let bar = layout_bar((1200.0, 800.0), editor(Tool::Rect), selection, &measure);
        let top = bar.iter().map(|i| i.rect.y).fold(f32::INFINITY, f32::min);
        assert!(
            (8.0..650.0).contains(&top),
            "kept on screen above the selection"
        );
    }
}
