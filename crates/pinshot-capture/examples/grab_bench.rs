//! Times the region grab used by scrolling capture. Prints numbers only; opens no window.
use std::time::Instant;

use pinshot_capture::{system, Permission};
use pinshot_core::Rect;

fn main() {
    let backend = system();
    if backend.permission() != Permission::Granted {
        eprintln!("no screen-recording permission");
        return;
    }
    let monitors = backend.monitors().expect("monitors");
    let monitor = monitors[0].clone();
    let rect = Rect::new(200, 200, 240, 160);
    let _ = backend.grab_rect(&monitor, rect);
    let mut total = 0.0;
    let mut samples = Vec::new();
    for _ in 0..20 {
        let start = Instant::now();
        let image = backend.grab_rect(&monitor, rect).expect("grab");
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        assert_eq!((image.width, image.height), (480, 320));
        total += ms;
        samples.push(ms);
    }
    samples.sort_by(f64::total_cmp);
    println!(
        "grab_rect: avg {:.1} ms, median {:.1} ms, min {:.1} ms, max {:.1} ms",
        total / 20.0,
        samples[10],
        samples[0],
        samples[19]
    );
}
