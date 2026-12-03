//! Tauri's build step, with the window's icon drawn here: the repository
//! keeps only text files (`cargo xtask policy`), so the `.ico` Windows needs
//! is made from the shape below into `icons/` (git-ignored) before Tauri
//! looks for it.

use std::path::Path;

fn main() {
    let ico = icon();
    let path = Path::new("icons").join("icon.ico");
    // (Written only when different, so a build does not start the next one.)
    if std::fs::read(&path).ok().as_deref() != Some(ico.as_slice()) {
        std::fs::create_dir_all("icons").expect("icons folder");
        std::fs::write(&path, &ico).expect("icons/icon.ico");
    }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=ui");
    tauri_build::build();
}

/// How much of the pixel at (x, y) of a `size` square the shape covers, as
/// 0..=255, and its grey: a dark rounded square with a light "z".
fn pixel(x: u32, y: u32, size: u32) -> [u8; 4] {
    const N: u32 = 4;
    let (mut back, mut mark) = (0u32, 0u32);
    for sy in 0..N {
        for sx in 0..N {
            let u = (x as f32 + (sx as f32 + 0.5) / N as f32) / size as f32;
            let v = (y as f32 + (sy as f32 + 0.5) / N as f32) / size as f32;
            if in_square(u, v) {
                back += 1;
                if in_z(u, v) {
                    mark += 1;
                }
            }
        }
    }
    let total = N * N;
    if back == 0 {
        return [0, 0, 0, 0];
    }
    // Grey from the square's (0x17) to the mark's (0xf0), by how much of
    // the covered part is mark.
    let grey = (0x17 + (0xf0 - 0x17) * mark / back) as u8;
    [grey, grey, grey, (255 * back / total) as u8]
}

fn in_square(u: f32, v: f32) -> bool {
    let (inset, r) = (0.04, 0.22);
    let (lo, hi) = (inset + r, 1.0 - inset - r);
    let dx = (lo - u).max(u - hi).max(0.0);
    let dy = (lo - v).max(v - hi).max(0.0);
    u >= inset && u <= 1.0 - inset && v >= inset && v <= 1.0 - inset && dx * dx + dy * dy <= r * r
}

fn in_z(u: f32, v: f32) -> bool {
    let (left, right, top, bottom, bar) = (0.29, 0.71, 0.29, 0.71, 0.095);
    let bars = u >= left && u <= right && ((v >= top && v <= top + bar) || (v >= bottom - bar && v <= bottom));
    // The diagonal, from the top bar's right end to the bottom bar's left.
    let (ax, ay, bx, by) = (right - 0.02, top + bar, left + 0.02, bottom - bar);
    let (dx, dy) = (bx - ax, by - ay);
    let t = (((u - ax) * dx + (v - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    let (px, py) = (ax + t * dx - u, ay + t * dy - v);
    bars || (px * px + py * py).sqrt() <= 0.062
}

/// The icon at the sizes Windows asks for, as 32-bit BMP entries.
fn icon() -> Vec<u8> {
    let sizes = [16u32, 24, 32, 48, 64, 256];
    let images: Vec<Vec<u8>> = sizes.iter().map(|&s| bmp(s)).collect();
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (size, image) in sizes.iter().zip(&images) {
        let side = if *size >= 256 { 0 } else { *size as u8 };
        out.extend_from_slice(&[side, side, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(image.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += image.len() as u32;
    }
    for image in images {
        out.extend_from_slice(&image);
    }
    out
}

/// One entry: the header, the colours bottom row first, and an empty mask.
fn bmp(size: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(size as i32).to_le_bytes());
    out.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0u8; 24]);
    for y in (0..size).rev() {
        for x in 0..size {
            let [r, g, b, a] = pixel(x, y, size);
            out.extend_from_slice(&[b, g, r, a]);
        }
    }
    let mask_row = size.div_ceil(32) * 4;
    out.extend(std::iter::repeat_n(0u8, (mask_row * size) as usize));
    out
}
