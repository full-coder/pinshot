use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, Message};
use objc2_app_kit::{
    NSBezierPath, NSBitmapImageFileType, NSBitmapImageRep, NSColor, NSCompositingOperation, NSFont,
    NSFontAttributeName, NSForegroundColorAttributeName, NSImage, NSLineCapStyle, NSLineJoinStyle,
    NSRectFill, NSStringDrawing,
};
use objc2_foundation::{
    NSAttributedStringKey, NSDictionary, NSMutableDictionary, NSPoint, NSRect, NSSize, NSString,
};

use crate::scene::{Color, Point, RectF, Scene, Shape};

pub fn draw_scene(
    scene: &Scene,
    scale: f64,
    origin: Point,
    source: &pinshot_core::Image,
    source_scale: f64,
) {
    for shape in scene.shapes() {
        draw_shape(shape, scale, origin, source, source_scale);
    }
}

pub(crate) fn draw_shape(
    shape: &Shape,
    scale: f64,
    origin: Point,
    source: &pinshot_core::Image,
    source_scale: f64,
) {
    match shape {
        Shape::Rect { rect, color, width } => {
            let path = NSBezierPath::bezierPathWithRect(ns_rect(*rect, scale, origin));
            path.setLineWidth(*width * scale);
            ns_color(*color).setStroke();
            path.stroke();
        }
        Shape::Ellipse { rect, color, width } => {
            let path = NSBezierPath::bezierPathWithOvalInRect(ns_rect(*rect, scale, origin));
            path.setLineWidth(*width * scale);
            ns_color(*color).setStroke();
            path.stroke();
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
            let mapped: Vec<NSPoint> = points
                .iter()
                .map(|point| ns_point(*point, scale, origin))
                .collect();
            let path = NSBezierPath::bezierPath();
            path.setLineWidth(*width * scale);
            path.setLineCapStyle(NSLineCapStyle::Round);
            path.setLineJoinStyle(NSLineJoinStyle::Round);
            ns_color(*color).setStroke();
            path.moveToPoint(mapped[0]);
            if *arrow {
                let head = arrow_head(points, *width);
                path.lineToPoint(ns_point(head.shaft_end, scale, origin));
                path.stroke();

                let triangle = NSBezierPath::bezierPath();
                triangle.moveToPoint(ns_point(head.tip, scale, origin));
                triangle.lineToPoint(ns_point(head.base_plus, scale, origin));
                triangle.lineToPoint(ns_point(head.base_minus, scale, origin));
                triangle.closePath();
                ns_color(*color).setFill();
                triangle.fill();
            } else {
                for point in mapped.iter().skip(1) {
                    path.lineToPoint(*point);
                }
                path.stroke();
            }
        }
        Shape::Pen {
            points,
            color,
            width,
        } => {
            stroke_points(points, *color, *width, 1.0, scale, origin);
        }
        Shape::Marker {
            points,
            color,
            width,
        } => {
            stroke_points(points, *color, *width * 3.0, 0.35, scale, origin);
        }
        Shape::Mosaic { rect, block } => {
            draw_mosaic(*rect, *block, scale, origin, source, source_scale);
        }
        Shape::Text {
            at,
            text,
            size,
            color,
        } => {
            let attributes = text_attributes(*size * scale, *color);
            let string = NSString::from_str(text);
            let point = ns_point(*at, scale, origin);
            // `at` is the text baseline, exactly like the web overlay's fillText.
            unsafe {
                string.drawAtPoint_withAttributes(
                    NSPoint::new(point.x, point.y - size * scale),
                    Some(&attributes),
                );
            }
        }
        Shape::Counter { at, number, color } => {
            let radius = 14.0 * scale;
            let rect = NSRect::new(
                NSPoint::new(
                    (at.x - origin.x) * scale - radius,
                    (at.y - origin.y) * scale - radius,
                ),
                NSSize::new(radius * 2.0, radius * 2.0),
            );
            let circle = NSBezierPath::bezierPathWithOvalInRect(rect);
            ns_color(*color).setFill();
            circle.fill();

            let attributes = text_attributes(15.0 * scale, Color::WHITE);
            let string = NSString::from_str(&number.to_string());
            let size = unsafe { string.sizeWithAttributes(Some(&attributes)) };
            unsafe {
                string.drawAtPoint_withAttributes(
                    NSPoint::new(
                        rect.origin.x + (rect.size.width - size.width) / 2.0,
                        rect.origin.y + (rect.size.height - size.height) / 2.0,
                    ),
                    Some(&attributes),
                );
            }
        }
    }
}

fn stroke_points(
    points: &[Point],
    color: Color,
    width: f64,
    alpha: f64,
    scale: f64,
    origin: Point,
) {
    if points.len() < 2 {
        return;
    }
    let path = NSBezierPath::bezierPath();
    path.setLineWidth(width * scale);
    path.setLineCapStyle(NSLineCapStyle::Round);
    path.setLineJoinStyle(NSLineJoinStyle::Round);
    ns_color_alpha(color, alpha).setStroke();
    path.moveToPoint(ns_point(points[0], scale, origin));
    for point in points.iter().skip(1) {
        path.lineToPoint(ns_point(*point, scale, origin));
    }
    path.stroke();
}

fn arrow_head(points: &[Point], width: f64) -> ArrowHead {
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
    ArrowHead {
        tip,
        shaft_end: along(length * 0.72),
        base_plus: Point::new(base.x + spread_x, base.y + spread_y),
        base_minus: Point::new(base.x - spread_x, base.y - spread_y),
    }
}

struct ArrowHead {
    tip: Point,
    shaft_end: Point,
    base_plus: Point,
    base_minus: Point,
}

fn draw_mosaic(
    rect: RectF,
    block: f64,
    scale: f64,
    origin: Point,
    source: &pinshot_core::Image,
    source_scale: f64,
) {
    let block_px = (block * scale).max(2.0).round() as i32;
    let left = ((rect.x - origin.x) * scale).round() as i32;
    let top = ((rect.y - origin.y) * scale).round() as i32;
    let right = ((rect.x + rect.w - origin.x) * scale).round() as i32;
    let bottom = ((rect.y + rect.h - origin.y) * scale).round() as i32;
    if right <= left || bottom <= top {
        return;
    }
    let max_x = source.width as i32;
    let max_y = source.height as i32;
    let src_left = ((rect.x - origin.x) * source_scale).round() as i32;
    let src_top = ((rect.y - origin.y) * source_scale).round() as i32;
    let src_block = (block * source_scale).max(1.0).round() as i32;
    let mut y = top;
    while y < bottom {
        let mut x = left;
        while x < right {
            let sx = src_left + ((x - left) as f64 / scale * source_scale).round() as i32;
            let sy = src_top + ((y - top) as f64 / scale * source_scale).round() as i32;
            let x0 = sx.max(0).min(max_x - 1);
            let y0 = sy.max(0).min(max_y - 1);
            let x1 = (sx + src_block).min(max_x);
            let y1 = (sy + src_block).min(max_y);
            let color = average_color(source, x0, y0, x1, y1);
            ns_color(color).setFill();
            NSRectFill(NSRect::new(
                NSPoint::new(x as f64, y as f64),
                NSSize::new(
                    (block_px as f64).min(right as f64 - x as f64),
                    (block_px as f64).min(bottom as f64 - y as f64),
                ),
            ));
            x += block_px;
        }
        y += block_px;
    }
}

fn average_color(source: &pinshot_core::Image, x0: i32, y0: i32, x1: i32, y1: i32) -> Color {
    let mut r = 0u64;
    let mut g = 0u64;
    let mut b = 0u64;
    let mut count = 0u64;
    for y in y0..y1 {
        for x in x0..x1 {
            let index = ((y as usize * source.width as usize) + x as usize) * 4;
            r += source.rgba[index] as u64;
            g += source.rgba[index + 1] as u64;
            b += source.rgba[index + 2] as u64;
            count += 1;
        }
    }
    if count == 0 {
        return Color::BLACK;
    }
    Color::rgb((r / count) as u8, (g / count) as u8, (b / count) as u8)
}

fn text_attributes(
    size: f64,
    color: Color,
) -> objc2::rc::Retained<NSMutableDictionary<NSAttributedStringKey, AnyObject>> {
    let font = NSFont::systemFontOfSize(size);
    let color = ns_color(color);
    let attributes = NSMutableDictionary::<NSAttributedStringKey, AnyObject>::new();
    unsafe {
        attributes.setObject_forKey(
            any_ref(&*font),
            ProtocolObject::from_ref(NSFontAttributeName),
        );
        attributes.setObject_forKey(
            any_ref(&*color),
            ProtocolObject::from_ref(NSForegroundColorAttributeName),
        );
    }
    attributes
}

fn any_ref<T: Message>(object: &T) -> &AnyObject {
    unsafe { &*(object as *const T as *const AnyObject) }
}

fn ns_point(point: Point, scale: f64, origin: Point) -> NSPoint {
    NSPoint::new((point.x - origin.x) * scale, (point.y - origin.y) * scale)
}

fn ns_rect(rect: RectF, scale: f64, origin: Point) -> NSRect {
    NSRect::new(
        ns_point(Point::new(rect.x, rect.y), scale, origin),
        NSSize::new(rect.w * scale, rect.h * scale),
    )
}

fn ns_color(color: Color) -> objc2::rc::Retained<NSColor> {
    ns_color_alpha(color, 1.0)
}

fn ns_color_alpha(color: Color, alpha: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(
        color.r as f64 / 255.0,
        color.g as f64 / 255.0,
        color.b as f64 / 255.0,
        color.a as f64 / 255.0 * alpha,
    )
}

pub fn draw_text(text: &str, at: NSPoint, size: f64, color: Color) {
    let attributes = text_attributes(size, color);
    let string = NSString::from_str(text);
    unsafe {
        string.drawAtPoint_withAttributes(at, Some(&attributes));
    }
}

pub fn measure_text(text: &str, size: f64) -> NSSize {
    let attributes = text_attributes(size, Color::WHITE);
    let string = NSString::from_str(text);
    unsafe { string.sizeWithAttributes(Some(&attributes)) }
}

#[allow(deprecated)]
pub fn render_png(
    source_image: &NSImage,
    scene: &Scene,
    selection: RectF,
    scale: f64,
    frame: &pinshot_core::Image,
    monitor_size: (f64, f64),
) -> Option<Vec<u8>> {
    let pixel_width = (selection.w * scale).round().max(1.0);
    let pixel_height = (selection.h * scale).round().max(1.0);
    let output = NSImage::initWithSize(NSImage::alloc(), NSSize::new(pixel_width, pixel_height));
    output.lockFocusFlipped(true);
    let destination = NSRect::new(
        NSPoint::new(-selection.x * scale, -selection.y * scale),
        NSSize::new(monitor_size.0 * scale, monitor_size.1 * scale),
    );
    let source_rect = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(monitor_size.0, monitor_size.1),
    );
    unsafe {
        source_image.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
            destination,
            source_rect,
            NSCompositingOperation::SourceOver,
            1.0,
            true,
            None,
        );
    }
    draw_scene(
        scene,
        scale,
        Point::new(selection.x, selection.y),
        frame,
        scale,
    );
    output.unlockFocus();

    let tiff = output.TIFFRepresentation()?;
    let rep = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &tiff)?;
    let properties = NSDictionary::<NSString, AnyObject>::new();
    let png =
        unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties) }?;
    Some(png.to_vec())
}
