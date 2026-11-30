//! The program's picture: drawn here, at whatever size it is wanted, so
//! that there is no file of it to keep or to lose.
//!
//! It is a dark tile with an `f` on it and, after the `f`, the block of a
//! cursor. The window shows it in its corner and on the taskbar; the build
//! writes it out as an `.ico` to put in the executable (this file is read
//! by `build.rs` as well, and so uses nothing but the standard library).

/// The tile, the letter, and the cursor.
const GROUND: [u8; 3] = [32, 35, 42];
const LETTER: [u8; 3] = [236, 224, 196];
const CURSOR: [u8; 3] = [126, 178, 250];

/// How round the tile's corners are, as a part of its width.
const ROUND: f32 = 0.22;

/// The colour at a point of the picture, which is one unit each way; or
/// nothing, outside the tile's rounded corners.
fn at(x: f32, y: f32) -> Option<[u8; 3]> {
    // How far past the middle of the nearest corner's curve, each way.
    let past = |v: f32| (ROUND - v).max(v - (1.0 - ROUND)).max(0.0);
    let (dx, dy) = (past(x), past(y));
    if dx * dx + dy * dy > ROUND * ROUND {
        return None;
    }
    let within =
        |[left, top, right, bottom]: [f32; 4]| x >= left && x < right && y >= top && y < bottom;
    // The `f`: its stem, the arm at its top, and the bar across it.
    let letter = [
        [0.31, 0.24, 0.44, 0.80],
        [0.31, 0.20, 0.62, 0.33],
        [0.20, 0.44, 0.56, 0.56],
    ];
    if letter.into_iter().any(within) {
        return Some(LETTER);
    }
    if within([0.66, 0.44, 0.80, 0.80]) {
        return Some(CURSOR);
    }
    Some(GROUND)
}

/// The picture, `size` pixels each way: four bytes a pixel (red, green,
/// blue, and how opaque), from the top row down.
pub fn rgba(size: u32) -> Vec<u8> {
    // Each pixel is the mean of a few points in it, which smooths edges.
    const SAMPLES: u32 = 4;
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for row in 0..size {
        for column in 0..size {
            let (mut sum, mut covered) = ([0u32; 3], 0u32);
            for down in 0..SAMPLES {
                for across in 0..SAMPLES {
                    let x = (column as f32 + (across as f32 + 0.5) / SAMPLES as f32) / size as f32;
                    let y = (row as f32 + (down as f32 + 0.5) / SAMPLES as f32) / size as f32;
                    if let Some(colour) = at(x, y) {
                        covered += 1;
                        for (total, part) in sum.iter_mut().zip(colour) {
                            *total += part as u32;
                        }
                    }
                }
            }
            let mean = |total: u32| (total / covered.max(1)) as u8;
            let alpha = (covered * 255 / (SAMPLES * SAMPLES)) as u8;
            pixels.extend([mean(sum[0]), mean(sum[1]), mean(sum[2]), alpha]);
        }
    }
    pixels
}

/// The picture as an `.ico` file, at the sizes Windows asks for.
#[allow(dead_code)]
pub fn ico() -> Vec<u8> {
    const SIZES: [u32; 6] = [16, 24, 32, 48, 64, 256];
    // Each size is a bitmap: a header, the pixels from the bottom row up
    // (blue first), and a mask of which pixels show, which with opacity in
    // the pixels themselves is all noughts.
    let bitmap = |size: u32| {
        let pixels = rgba(size);
        let mut data = Vec::with_capacity(40 + pixels.len());
        data.extend(40u32.to_le_bytes());
        data.extend((size as i32).to_le_bytes());
        // (The height counts the mask too.)
        data.extend((size as i32 * 2).to_le_bytes());
        data.extend(1u16.to_le_bytes());
        data.extend(32u16.to_le_bytes());
        data.extend([0u8; 24]);
        for row in (0..size).rev() {
            let from = (row * size * 4) as usize;
            for pixel in pixels[from..from + (size * 4) as usize].chunks(4) {
                data.extend([pixel[2], pixel[1], pixel[0], pixel[3]]);
            }
        }
        let mask_row = size.div_ceil(32) * 4;
        data.extend(std::iter::repeat_n(0u8, (mask_row * size) as usize));
        data
    };
    let bitmaps: Vec<Vec<u8>> = SIZES.iter().map(|size| bitmap(*size)).collect();
    let mut file = Vec::new();
    file.extend([0u8, 0, 1, 0]);
    file.extend((SIZES.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * SIZES.len() as u32;
    for (size, data) in SIZES.iter().zip(&bitmaps) {
        // (A size of 256 is written as nought.)
        let side = (*size % 256) as u8;
        file.extend([side, side, 0, 0]);
        file.extend(1u16.to_le_bytes());
        file.extend(32u16.to_le_bytes());
        file.extend((data.len() as u32).to_le_bytes());
        file.extend(offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for data in bitmaps {
        file.extend(data);
    }
    file
}
