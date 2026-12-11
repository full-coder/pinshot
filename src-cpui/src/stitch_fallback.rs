//! A last-resort long-image stitcher used when the correlation-based one cannot find a
//! match (large wheel jumps, repeated text, or heavy anti-aliasing).
//!
//! It aligns frames by exact row hashes instead of statistical correlation. A row that
//! did not change between two grabs is byte-for-byte identical, so this stays reliable on
//! pages where ZNCC scores ambiguously.

use pinshot_core::Image;

/// Minimum number of sampled rows that must agree before an offset is accepted.
const MIN_MATCHES: usize = 3;
/// Rows sampled from each previous frame when scoring a candidate offset.
const SAMPLE_ROWS: usize = 24;

/// The downward shift from `previous` to `next`, or `None` when no shift has enough
/// matching rows. `None` also means "cannot tell", which callers treat as keep.
pub fn pair_offset(previous: &Image, next: &Image, min_overlap: usize) -> Option<usize> {
    let width = previous.width as usize;
    let height = previous.height as usize;
    if width == 0
        || height <= min_overlap * 2
        || next.width as usize != width
        || next.height as usize != height
    {
        return None;
    }
    let next_rows: Vec<u64> = (0..height).map(|y| row_hash(next, y)).collect();
    let sample: Vec<usize> = (0..SAMPLE_ROWS)
        .map(|index| height / 2 + index * (height / 2) / SAMPLE_ROWS)
        .collect();
    let previous_rows: Vec<(usize, u64)> =
        sample.iter().map(|&y| (y, row_hash(previous, y))).collect();
    let mut best = (0usize, 0usize);
    for shift in min_overlap..=(height - min_overlap) {
        let mut matches = 0;
        for &(y, hash) in &previous_rows {
            if y >= shift && next_rows[y - shift] == hash {
                matches += 1;
            }
        }
        if matches > best.1 {
            best = (shift, matches);
        }
    }
    (best.1 >= MIN_MATCHES).then_some(best.0)
}

pub fn stitch(frames: &[Image], min_overlap: usize) -> Option<Image> {
    if frames.len() < 2 {
        return None;
    }
    let width = frames[0].width as usize;
    let height = frames[0].height as usize;
    if width == 0
        || height <= min_overlap * 2
        || frames
            .iter()
            .any(|frame| frame.width as usize != width || frame.height as usize != height)
    {
        return None;
    }

    let mut offsets = Vec::with_capacity(frames.len() - 1);
    for pair in frames.windows(2) {
        let (previous, next) = (&pair[0], &pair[1]);
        let next_rows: Vec<u64> = (0..height).map(|y| row_hash(next, y)).collect();
        let sample: Vec<usize> = (0..SAMPLE_ROWS)
            .map(|index| height / 2 + index * (height / 2) / SAMPLE_ROWS)
            .collect();
        let previous_rows: Vec<(usize, u64)> =
            sample.iter().map(|&y| (y, row_hash(previous, y))).collect();

        let mut best = (0usize, 0usize);
        for shift in min_overlap..=(height - min_overlap) {
            let mut matches = 0;
            for &(y, hash) in &previous_rows {
                if y >= shift && next_rows[y - shift] == hash {
                    matches += 1;
                }
            }
            if matches > best.1 {
                best = (shift, matches);
            }
        }
        if best.1 < MIN_MATCHES {
            return None;
        }
        offsets.push(best.0);
    }

    let mut total = height;
    for shift in &offsets {
        total += shift;
    }

    let mut rgba = vec![0u8; width * total * 4];
    let mut destination = 0usize;
    for (index, frame) in frames.iter().enumerate() {
        let source = frame.rgba.as_slice();
        for y in 0..height {
            let to = ((destination + y) * width) * 4;
            let from = y * width * 4;
            rgba[to..to + width * 4].copy_from_slice(&source[from..from + width * 4]);
        }
        if index + 1 < frames.len() {
            destination += offsets[index];
        }
    }

    Image::from_rgba(width as u32, total as u32, rgba)
}

fn row_hash(image: &Image, row: usize) -> u64 {
    let width = image.width as usize;
    let start = row * width * 4;
    let end = start + width * 4;
    let mut hash = 1469598103934665603u64;
    for index in (start..end).step_by(16) {
        for byte in [
            image.rgba[index],
            image.rgba[index + 1],
            image.rgba[index + 2],
        ] {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(1099511628211);
        }
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(seed: u8, height: usize) -> Image {
        let width = 8usize;
        let mut rgba = vec![0u8; width * height * 4];
        for y in 0..height {
            let value = seed.wrapping_add(y as u8);
            for x in 0..width {
                let index = (y * width + x) * 4;
                rgba[index] = value;
                rgba[index + 1] = value;
                rgba[index + 2] = value;
                rgba[index + 3] = 255;
            }
        }
        Image::from_rgba(width as u32, height as u32, rgba).unwrap()
    }

    #[test]
    fn joins_two_shifted_frames() {
        let a = frame(10, 64);
        let b = frame(10 + 16, 64);
        let stitched = stitch(&[a, b], 8).expect("two overlapping frames");
        assert_eq!(stitched.width, 8);
        assert_eq!(stitched.height, 80);
    }
}
