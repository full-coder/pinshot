#![allow(dead_code)]

//! Annotation scene for the native overlay. Coordinates are points; the renderer
//! scales them when exporting to device pixels.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn distance(self, other: Self) -> f64 {
        ((self.x - other.x).powi(2) + (self.y - other.y).powi(2)).sqrt()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RectF {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl RectF {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn from_corners(a: Point, b: Point) -> Self {
        Self {
            x: a.x.min(b.x),
            y: a.y.min(b.y),
            w: (a.x - b.x).abs(),
            h: (a.y - b.y).abs(),
        }
    }

    pub fn contains(self, point: Point) -> bool {
        point.x >= self.x
            && point.y >= self.y
            && point.x <= self.x + self.w
            && point.y <= self.y + self.h
    }

    pub fn inflate(self, by: f64) -> Self {
        Self {
            x: self.x - by,
            y: self.y - by,
            w: self.w + by * 2.0,
            h: self.h + by * 2.0,
        }
    }

    pub fn is_empty(self) -> bool {
        self.w < 1.0 || self.h < 1.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const RED: Self = Self::rgb(232, 69, 44);
    pub const ORANGE: Self = Self::rgb(245, 166, 35);
    pub const YELLOW: Self = Self::rgb(248, 231, 28);
    pub const GREEN: Self = Self::rgb(126, 211, 33);
    pub const BLUE: Self = Self::rgb(74, 144, 217);
    pub const PURPLE: Self = Self::rgb(144, 19, 254);
    pub const WHITE: Self = Self::rgb(255, 255, 255);
    pub const BLACK: Self = Self::rgb(28, 28, 30);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Select,
    Rect,
    Ellipse,
    Arrow,
    Pen,
    Marker,
    Mosaic,
    Text,
    Counter,
}

impl Tool {
    pub const ALL: [Self; 9] = [
        Self::Select,
        Self::Rect,
        Self::Ellipse,
        Self::Arrow,
        Self::Pen,
        Self::Marker,
        Self::Mosaic,
        Self::Text,
        Self::Counter,
    ];

    pub fn label(self) -> &'static str {
        use crate::locale::tr;
        match self {
            Self::Select => tr("选择", "Select"),
            Self::Rect => tr("矩形", "Rect"),
            Self::Ellipse => tr("椭圆", "Ellipse"),
            Self::Arrow => tr("箭头", "Arrow"),
            Self::Pen => tr("画笔", "Pen"),
            Self::Marker => tr("标记", "Marker"),
            Self::Mosaic => tr("马赛克", "Mosaic"),
            Self::Text => tr("文字", "Text"),
            Self::Counter => tr("序号", "Counter"),
        }
    }
}

#[derive(Clone, Debug)]
pub enum Shape {
    Rect {
        rect: RectF,
        color: Color,
        width: f64,
    },
    Ellipse {
        rect: RectF,
        color: Color,
        width: f64,
    },
    Line {
        points: Vec<Point>,
        color: Color,
        width: f64,
        arrow: bool,
    },
    Pen {
        points: Vec<Point>,
        color: Color,
        width: f64,
    },
    Marker {
        points: Vec<Point>,
        color: Color,
        width: f64,
    },
    Mosaic {
        rect: RectF,
        block: f64,
    },
    Text {
        at: Point,
        text: String,
        size: f64,
        color: Color,
    },
    Counter {
        at: Point,
        number: u32,
        color: Color,
    },
}

impl Shape {
    pub fn bounds(&self, tolerance: f64) -> RectF {
        match self {
            Self::Rect { rect, width, .. } => rect.inflate(tolerance + width / 2.0),
            Self::Ellipse { rect, .. } | Self::Mosaic { rect, .. } => rect.inflate(tolerance),
            Self::Line { points, width, .. }
            | Self::Pen { points, width, .. }
            | Self::Marker { points, width, .. } => {
                let reach = tolerance + width * 1.5;
                let mut min_x = f64::INFINITY;
                let mut min_y = f64::INFINITY;
                let mut max_x = f64::NEG_INFINITY;
                let mut max_y = f64::NEG_INFINITY;
                for point in points {
                    min_x = min_x.min(point.x);
                    min_y = min_y.min(point.y);
                    max_x = max_x.max(point.x);
                    max_y = max_y.max(point.y);
                }
                RectF::new(
                    min_x - reach,
                    min_y - reach,
                    (max_x - min_x) + reach * 2.0,
                    (max_y - min_y) + reach * 2.0,
                )
            }
            Self::Text { at, text, size, .. } => {
                let mut em = 0.0;
                for character in text.chars() {
                    em += if is_wide(character) { 1.0 } else { 0.58 };
                }
                RectF::new(
                    at.x - tolerance,
                    at.y - size - tolerance,
                    size * em + tolerance * 2.0,
                    size * 1.35 + tolerance * 2.0,
                )
            }
            Self::Counter { at, .. } => RectF::new(
                at.x - 14.0 - tolerance,
                at.y - 14.0 - tolerance,
                28.0 + tolerance * 2.0,
                28.0 + tolerance * 2.0,
            ),
        }
    }

    pub fn hit(&self, point: Point, tolerance: f64) -> bool {
        match self {
            Self::Line {
                points,
                width,
                arrow,
                ..
            } => {
                stroke_hit(points, point, tolerance + width / 2.0)
                    || (*arrow && arrow_head_hit(points, *width, point, tolerance))
            }
            Self::Pen { points, width, .. } | Self::Marker { points, width, .. } => {
                let reach = tolerance
                    + width
                        * if matches!(self, Self::Marker { .. }) {
                            1.5
                        } else {
                            0.5
                        };
                stroke_hit(points, point, reach)
            }
            _ => self.bounds(tolerance).contains(point),
        }
    }

    pub fn shifted(&self, dx: f64, dy: f64) -> Self {
        let move_point = |p: Point| Point::new(p.x + dx, p.y + dy);
        match self {
            Self::Rect { rect, color, width } => Self::Rect {
                rect: RectF::new(rect.x + dx, rect.y + dy, rect.w, rect.h),
                color: *color,
                width: *width,
            },
            Self::Ellipse { rect, color, width } => Self::Ellipse {
                rect: RectF::new(rect.x + dx, rect.y + dy, rect.w, rect.h),
                color: *color,
                width: *width,
            },
            Self::Line {
                points,
                color,
                width,
                arrow,
            } => Self::Line {
                points: points.iter().copied().map(move_point).collect(),
                color: *color,
                width: *width,
                arrow: *arrow,
            },
            Self::Pen {
                points,
                color,
                width,
            } => Self::Pen {
                points: points.iter().copied().map(move_point).collect(),
                color: *color,
                width: *width,
            },
            Self::Marker {
                points,
                color,
                width,
            } => Self::Marker {
                points: points.iter().copied().map(move_point).collect(),
                color: *color,
                width: *width,
            },
            Self::Mosaic { rect, block } => Self::Mosaic {
                rect: RectF::new(rect.x + dx, rect.y + dy, rect.w, rect.h),
                block: *block,
            },
            Self::Text {
                at,
                text,
                size,
                color,
            } => Self::Text {
                at: move_point(*at),
                text: text.clone(),
                size: *size,
                color: *color,
            },
            Self::Counter { at, number, color } => Self::Counter {
                at: move_point(*at),
                number: *number,
                color: *color,
            },
        }
    }

    pub fn set_color(&mut self, next: Color) {
        match self {
            Self::Rect { color, .. }
            | Self::Ellipse { color, .. }
            | Self::Line { color, .. }
            | Self::Pen { color, .. }
            | Self::Marker { color, .. }
            | Self::Text { color, .. }
            | Self::Counter { color, .. } => *color = next,
            Self::Mosaic { .. } => {}
        }
    }

    pub fn change_width(&mut self, delta: f64) {
        match self {
            Self::Rect { width, .. }
            | Self::Ellipse { width, .. }
            | Self::Line { width, .. }
            | Self::Pen { width, .. }
            | Self::Marker { width, .. } => *width = (*width + delta).clamp(1.0, 20.0),
            _ => {}
        }
    }

    pub fn change_text_size(&mut self, delta: f64) {
        if let Self::Text { size, .. } = self {
            *size = (*size + delta).clamp(10.0, 96.0);
        }
    }
}

fn is_wide(character: char) -> bool {
    matches!(
        character as u32,
        0x2e80..=0x9fff | 0xf900..=0xfaff | 0xff00..=0xffef
    )
}

fn stroke_hit(points: &[Point], point: Point, reach: f64) -> bool {
    if points.len() == 1 {
        return points[0].distance(point) <= reach;
    }
    points.windows(2).any(|pair| {
        let [start, end] = [pair[0], pair[1]];
        let dx = end.x - start.x;
        let dy = end.y - start.y;
        let length_squared = dx * dx + dy * dy;
        if length_squared == 0.0 {
            return start.distance(point) <= reach;
        }
        let t = (((point.x - start.x) * dx + (point.y - start.y) * dy) / length_squared)
            .clamp(0.0, 1.0);
        let closest = Point::new(start.x + t * dx, start.y + t * dy);
        closest.distance(point) <= reach
    })
}

fn arrow_head_hit(points: &[Point], width: f64, point: Point, tolerance: f64) -> bool {
    let Some(tip) = points.last() else {
        return false;
    };
    let previous = points
        .get(points.len().saturating_sub(2))
        .copied()
        .unwrap_or(*tip);
    let angle = (tip.y - previous.y).atan2(tip.x - previous.x);
    let length = (12.0f64).max(width * 4.5);
    let base = Point::new(tip.x - angle.cos() * length, tip.y - angle.sin() * length);
    RectF::from_corners(*tip, base)
        .inflate(tolerance + length * 0.42)
        .contains(point)
}

#[derive(Default, Clone)]
pub struct Scene {
    shapes: Vec<Shape>,
    undo: Vec<Vec<Shape>>,
    redo: Vec<Vec<Shape>>,
    next_counter: u32,
}

impl Scene {
    pub fn shapes(&self) -> &[Shape] {
        &self.shapes
    }

    pub fn next_counter(&mut self) -> u32 {
        self.next_counter = self.next_counter.max(1);
        let number = self.next_counter;
        self.next_counter += 1;
        number
    }

    pub fn reset_counter(&mut self) {
        self.next_counter = 1;
    }

    pub fn add(&mut self, shape: Shape) {
        self.undo.push(self.shapes.clone());
        self.redo.clear();
        self.shapes.push(shape);
    }

    pub fn clear(&mut self) {
        if self.shapes.is_empty() {
            self.reset_counter();
            return;
        }
        self.shapes.clear();
        self.undo.clear();
        self.redo.clear();
        self.reset_counter();
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else {
            return false;
        };
        self.redo.push(self.shapes.clone());
        self.shapes = previous;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(self.shapes.clone());
        self.shapes = next;
        true
    }

    pub fn hit_test(&self, point: Point, tolerance: f64) -> Option<usize> {
        self.shapes
            .iter()
            .rposition(|shape| shape.hit(point, tolerance))
    }

    pub fn replace(&mut self, index: usize, shape: Shape) {
        if index < self.shapes.len() {
            self.undo.push(self.shapes.clone());
            self.redo.clear();
            self.shapes[index] = shape;
        }
    }

    /// Replace while a drag is in progress; the drag is one undo step recorded on mouse-up.
    pub fn replace_no_undo(&mut self, index: usize, shape: Shape) {
        if index < self.shapes.len() {
            self.shapes[index] = shape;
        }
    }

    pub fn push_undo(&mut self) {
        self.undo.push(self.shapes.clone());
        self.redo.clear();
    }

    pub fn remove(&mut self, index: usize) -> bool {
        if index >= self.shapes.len() {
            return false;
        }
        self.undo.push(self.shapes.clone());
        self.redo.clear();
        self.shapes.remove(index);
        true
    }

    /// Applies a color to the shape at `index`, as one undo step.
    pub fn set_shape_color(&mut self, index: usize, color: Color) -> bool {
        let Some(shape) = self.shapes.get(index) else {
            return false;
        };
        let mut next = shape.clone();
        next.set_color(color);
        self.undo.push(self.shapes.clone());
        self.redo.clear();
        self.shapes[index] = next;
        true
    }

    /// Applies a stroke width to the shape at `index`, as one undo step.
    pub fn set_shape_width(&mut self, index: usize, width: f64) -> bool {
        let Some(shape) = self.shapes.get(index) else {
            return false;
        };
        let mut next = shape.clone();
        match &mut next {
            Shape::Rect { width: value, .. }
            | Shape::Ellipse { width: value, .. }
            | Shape::Line { width: value, .. }
            | Shape::Pen { width: value, .. }
            | Shape::Marker { width: value, .. } => *value = width,
            Shape::Mosaic { block, .. } => *block = width,
            _ => return false,
        }
        self.undo.push(self.shapes.clone());
        self.redo.clear();
        self.shapes[index] = next;
        true
    }

    /// Applies a font size to the label at `index`, as one undo step.
    pub fn set_shape_text_size(&mut self, index: usize, size: f64) -> bool {
        let Some(shape) = self.shapes.get(index) else {
            return false;
        };
        let mut next = shape.clone();
        match &mut next {
            Shape::Text { size: value, .. } => *value = size,
            _ => return false,
        }
        self.undo.push(self.shapes.clone());
        self.redo.clear();
        self.shapes[index] = next;
        true
    }

    /// The most recently added shape drawn by `tool`, for style tweaks after the fact.
    pub fn last_of_tool(&self, tool: Tool) -> Option<usize> {
        let matches = |shape: &Shape| match tool {
            Tool::Rect => matches!(shape, Shape::Rect { .. }),
            Tool::Ellipse => matches!(shape, Shape::Ellipse { .. }),
            Tool::Arrow => matches!(shape, Shape::Line { .. }),
            Tool::Pen => matches!(shape, Shape::Pen { .. }),
            Tool::Marker => matches!(shape, Shape::Marker { .. }),
            Tool::Mosaic => matches!(shape, Shape::Mosaic { .. }),
            Tool::Text => matches!(shape, Shape::Text { .. }),
            Tool::Counter => matches!(shape, Shape::Counter { .. }),
            Tool::Select => false,
        };
        self.shapes.iter().rposition(matches)
    }

    /// Rewrites an existing label in place, as one undo step.
    pub fn update_text(&mut self, index: usize, text: String) -> bool {
        let Some(Shape::Text { text: current, .. }) = self.shapes.get(index) else {
            return false;
        };
        if *current == text {
            return false;
        }
        let before = self.shapes.clone();
        if let Some(Shape::Text { text: current, .. }) = self.shapes.get_mut(index) {
            *current = text;
        }
        self.undo.push(before);
        self.redo.clear();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_from_corners_normalises_both_drag_directions() {
        assert_eq!(
            RectF::from_corners(Point::new(10.0, 20.0), Point::new(4.0, 8.0)),
            RectF::new(4.0, 8.0, 6.0, 12.0)
        );
    }

    #[test]
    fn add_undo_and_redo() {
        let mut scene = Scene::default();
        scene.add(Shape::Rect {
            rect: RectF::new(1.0, 2.0, 3.0, 4.0),
            color: Color::RED,
            width: 4.0,
        });
        assert_eq!(scene.shapes().len(), 1);
        assert!(scene.undo());
        assert!(scene.shapes().is_empty());
        assert!(scene.redo());
        assert_eq!(scene.shapes().len(), 1);
    }

    #[test]
    fn counter_is_monotonic_and_resets_with_a_new_selection() {
        let mut scene = Scene::default();
        assert_eq!(scene.next_counter(), 1);
        assert_eq!(scene.next_counter(), 2);
        scene.clear();
        assert_eq!(scene.next_counter(), 1);
    }

    #[test]
    fn select_hit_finds_the_topmost_shape_and_can_move_it() {
        let mut scene = Scene::default();
        scene.add(Shape::Rect {
            rect: RectF::new(0.0, 0.0, 100.0, 100.0),
            color: Color::RED,
            width: 2.0,
        });
        scene.add(Shape::Counter {
            at: Point::new(50.0, 50.0),
            number: 1,
            color: Color::RED,
        });
        let hit = scene.hit_test(Point::new(50.0, 50.0), 2.0).unwrap();
        assert!(matches!(scene.shapes()[hit], Shape::Counter { .. }));
        let moved = scene.shapes()[hit].shifted(10.0, 5.0);
        scene.replace(hit, moved);
        assert!(matches!(
            scene.shapes()[hit],
            Shape::Counter {
                at: Point { x: 60.0, y: 55.0 },
                ..
            }
        ));
    }
}

#[test]
fn colour_change_is_one_undo_step() {
    let mut scene = Scene::default();
    scene.add(Shape::Rect {
        rect: RectF::new(0.0, 0.0, 10.0, 10.0),
        color: Color::RED,
        width: 2.0,
    });
    assert!(scene.set_shape_color(0, Color::BLUE));
    assert!(matches!(
        scene.shapes()[0],
        Shape::Rect { color, .. } if color == Color::BLUE
    ));
    assert!(scene.undo());
    assert!(matches!(
        scene.shapes()[0],
        Shape::Rect { color, .. } if color == Color::RED
    ));
}

#[test]
fn last_of_tool_finds_the_most_recent_shape_of_that_kind() {
    let mut scene = Scene::default();
    scene.add(Shape::Ellipse {
        rect: RectF::new(0.0, 0.0, 10.0, 10.0),
        color: Color::RED,
        width: 2.0,
    });
    scene.add(Shape::Counter {
        at: Point::new(1.0, 1.0),
        number: 1,
        color: Color::RED,
    });
    scene.add(Shape::Ellipse {
        rect: RectF::new(20.0, 0.0, 10.0, 10.0),
        color: Color::RED,
        width: 2.0,
    });
    assert_eq!(scene.last_of_tool(Tool::Ellipse), Some(2));
    assert_eq!(scene.last_of_tool(Tool::Counter), Some(1));
    assert_eq!(scene.last_of_tool(Tool::Text), None);
}
