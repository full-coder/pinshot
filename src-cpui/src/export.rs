//! Export: rasterize the annotated scene into a PNG on the CPU with `cpui-render`, using
//! the same drawing code as the overlay.

use cpui::Color;
use cpui_render::{FontSet, Renderer};

use crate::overlay::paint_scene;
use crate::scene::{Point, RectF, Scene, Shape};
use pinshot_core::Image;

/// Renders `area` of `frame` plus the annotations into a PNG at `scale` device pixels.
pub fn render(
    source: &Image,
    monitor_size: (f32, f32),
    scene: &Scene,
    draft: Option<&Shape>,
    area: RectF,
    scale: f32,
) -> Option<Vec<u8>> {
    let width = area.w as f32;
    let height = area.h as f32;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let mut renderer = Renderer::offscreen_with(
        width,
        height,
        scale,
        Color::hex(0x000000),
        &FontSet::default(),
    )
    .ok()?;

    renderer.draw(|frame| {
        let bounds = frame.bounds();
        let destination = cpui_render::Rect::new(
            -area.x as f32,
            -area.y as f32,
            monitor_size.0,
            monitor_size.1,
        );
        frame.pixels_scaled(
            destination,
            source.width,
            source.height,
            &source.rgba,
            bounds,
        );
        paint_scene(
            frame,
            scene,
            draft,
            Point::new(area.x, area.y),
            bounds,
            Some((source, scale)),
        );
    });

    let snapshot = renderer.snapshot()?;
    let (w, h) = (snapshot.width, snapshot.height);
    let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for pixel in &snapshot.pixels {
        rgba.extend_from_slice(&[(pixel >> 16) as u8, (pixel >> 8) as u8, *pixel as u8, 0xff]);
    }
    Some(cpui_render::png::encode(w, h, &rgba))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{Color as Ink, Point, RectF, Scene, Shape};

    fn frame(width: u32, height: u32) -> Image {
        let mut rgba = vec![240u8; (width * height * 4) as usize];
        for pixel in rgba.chunks_mut(4) {
            pixel[3] = 255;
        }
        Image::from_rgba(width, height, rgba).unwrap()
    }

    #[test]
    fn a_mosaic_keeps_the_blocks_it_pixelates() {
        let mut source = frame(200, 200);
        for y in 0..200 {
            for x in 0..200 {
                let index = ((y * 200 + x) * 4) as usize;
                let colour = if x < 100 && y < 100 {
                    [255, 0, 0]
                } else if x >= 100 && y < 100 {
                    [0, 200, 0]
                } else if x < 100 {
                    [0, 0, 255]
                } else {
                    [255, 255, 0]
                };
                source.rgba[index..index + 3].copy_from_slice(&colour);
            }
        }
        let mut scene = Scene::default();
        scene.add(Shape::Mosaic {
            rect: RectF::new(0.0, 0.0, 200.0, 200.0),
            block: 25.0,
        });
        let png = render(
            &source,
            (200.0, 200.0),
            &scene,
            None,
            RectF::new(0.0, 0.0, 200.0, 200.0),
            1.0,
        )
        .expect("png");
        let image = pinshot_app::decode_png(&png).expect("decoded");
        // The four quadrants must still show through the mosaic as different blocks.
        let at = |x: u32, y: u32| {
            let index = ((y * image.width + x) * 4) as usize;
            [
                image.rgba[index],
                image.rgba[index + 1],
                image.rgba[index + 2],
            ]
        };
        let colours = [at(12, 12), at(112, 12), at(12, 112), at(112, 112)];
        for (index, colour) in colours.iter().enumerate() {
            assert_ne!(
                *colour,
                colours[(index + 1) % 4],
                "quadrant {index} was flattened"
            );
        }
    }

    #[test]
    fn renders_the_region_at_device_scale_with_annotations() {
        let source = frame(200, 120);
        let mut scene = Scene::default();
        scene.add(Shape::Rect {
            rect: RectF::new(20.0, 15.0, 80.0, 50.0),
            color: Ink::RED,
            width: 3.0,
        });
        scene.add(Shape::Text {
            at: Point::new(24.0, 100.0),
            text: "自检 Selftest".into(),
            size: 16.0,
            color: Ink::RED,
        });
        let area = RectF::new(10.0, 5.0, 100.0, 60.0);
        let png = render(&source, (200.0, 120.0), &scene, None, area, 2.0).expect("png");
        let image = pinshot_app::decode_png(&png).expect("decoded");
        assert_eq!((image.width, image.height), (200, 120));

        let accent = image
            .rgba
            .chunks(4)
            .filter(|pixel| pixel[0] > 180 && pixel[1] < 120 && pixel[2] < 100)
            .count();
        assert!(accent > 100, "the accent stroke should be rasterized");
    }
}
