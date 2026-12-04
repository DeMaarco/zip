//! Diagnostics: the run's numbers on the picture (`ZIP_PANEL=1`, or
//! `ZIP_PANEL=2` for the compact view; off by default; F3 goes from the
//! detailed view to the compact one, to none and back to the detailed one
//! while our window has the focus): a sleek
//! dark HUD in the upper left corner with large coloured FPS, live frame-time
//! graph, GPU/VRAM/RAM stats and per-core CPU bars, so that a screenshot
//! carries them; the detailed view adds what fills the card's memory and the
//! PC's, the card's sensors and where the frame's time goes ([`stats`] reads
//! what Windows knows of it). Made again four times a second from the counters of the frame-rate
//! line, memory and textures; a frame itself only copies the box out of a
//! buffer in the card's memory onto the swap chain's buffer.
//!
//! The picture is painted on the CPU ([`Canvas`]): shapes with smooth edges
//! by `tiny-skia`, text by `ab_glyph` from a font of the system ([`face`]).
//! Nothing of it reaches the card but the finished box, as before: no
//! pipeline, no shader, no blending there. Without a font the text is the
//! 5x7 dots this file carries ([`glyph`]; `ZIP_PANEL_FONT=0` asks for them).

use crate::tally::CardTally as _;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ab_glyph::{Font, ScaleFont};
use tiny_skia::{FillRule, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, SpreadMode, Stroke, Transform};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_F3};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use super::{Host, HostList, transition};

mod stats;

/// How often the overlay redraws its buffer.
const EVERY: Duration = Duration::from_millis(250);

/// Base 5x7 glyph bitmap size.
const GLYPH: (u32, u32) = (5, 7);

/// Logical canvas dimensions (1x at <=1600p, 2x at 4K).
const BASE_W: u32 = 570;
const BASE_H: u32 = 150;
/// The height with the detailed view's part below it.
const DETAIL_H: u32 = 400;

/// Logical dimensions of the automatic shader-compilation banner.
const BANNER_W: u32 = 480;
const BANNER_H: u32 = 56;

/// How many recent frames the live frame-time graph keeps.
const HISTORY: usize = 172;

/// How many recent frames the 1 % and 0.1 % lows are taken from.
const LOWS: usize = 1000;

/// The texts are put into one of these in turn: the card reads the others,
/// at most a second old.
const UPLOADS: usize = 4;

// Palette (sRGB 0..255): one dark ground, three greys of text by weight,
// one colour for what is measured (bars, the graph) and the brand's red for
// what is named (the FPS label, the banner). The limiter's own colours say
// how bad it is ([`bottleneck`]).
const BG: [u8; 3] = [14, 14, 16];
/// The ground of a block set apart (the FPS, the graph) and of a bar.
const CARD: [u8; 3] = [24, 24, 28];
const BAR_BG: [u8; 3] = [44, 44, 50];
/// Hairlines: the box's edge, the graph's marks.
const LINE: [u8; 3] = [48, 48, 54];
const WHITE: [u8; 3] = [240, 240, 242];
const SOFT: [u8; 3] = [198, 198, 204];
const MUTED: [u8; 3] = [136, 136, 146];
const CYAN: [u8; 3] = [104, 212, 226];
const RED: [u8; 3] = [226, 74, 78];
const RED_DARK: [u8; 3] = [140, 46, 50];
const WARN: [u8; 3] = [245, 190, 60];
const BAD: [u8; 3] = [240, 80, 80];
const OK: [u8; 3] = [110, 220, 120];
// The parts of a memory bar, beside CYAN.
const BLUE: [u8; 3] = [92, 128, 240];
const PURPLE: [u8; 3] = [178, 124, 240];
const ORANGE: [u8; 3] = [240, 150, 84];
const GREY: [u8; 3] = [112, 112, 122];

/// Sizes of text, as the height from a font's highest to its lowest point
/// in pixels of the box at 1x (about four thirds of the size a font is
/// usually named by).
const SMALL: f32 = 12.5;
const TEXT: f32 = 15.5;
const BIG: f32 = 42.0;

/// What is shown: nothing, the compact view, the detailed one.
const HIDDEN: u8 = 0;
const COMPACT: u8 = 1;
const DETAILED: u8 = 2;

/// The view `ZIP_PANEL` asks for.
fn asked(value: Option<&str>) -> u8 {
    match value.map(str::trim) {
        None | Some("0") => HIDDEN,
        Some("2") => COMPACT,
        Some(_) => DETAILED,
    }
}

/// The view after another press of F3.
fn next_view(view: u8) -> u8 {
    match view {
        DETAILED => COMPACT,
        COMPACT => HIDDEN,
        _ => DETAILED,
    }
}

/// What is shown now.
fn view() -> &'static AtomicU8 {
    static VIEW: OnceLock<AtomicU8> = OnceLock::new();
    VIEW.get_or_init(|| {
        let value = std::env::var_os("ZIP_PANEL");
        AtomicU8::new(asked(value.as_deref().map(|v| v.to_string_lossy()).as_deref()))
    })
}

/// F3 was pressed since the last call, with one of our windows in front.
fn pressed() -> bool {
    static DOWN: AtomicBool = AtomicBool::new(false);
    // SAFETY: a plain query.
    let down = unsafe { GetAsyncKeyState(i32::from(VK_F3)) } < 0;
    if DOWN.swap(down, Ordering::Relaxed) || !down {
        return false;
    }
    let mut process = 0;
    // SAFETY: plain queries; room for the answer.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
    process == std::process::id()
}

/// Seven rows of five dots, the leftmost the highest bit.
#[rustfmt::skip]
const fn glyph(c: u8) -> [u8; 7] {
    match c {
        b'0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        b'1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        b'3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        b'4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        b'5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        b'6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        b'7' => [0b11111, 0b00001, 0b00010, 0b00010, 0b00100, 0b00100, 0b00100],
        b'8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        b'9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        b'A' => [0b00100, 0b01010, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001],
        b'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        b'C' => [0b01111, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b01111],
        b'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
        b'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        b'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        b'G' => [0b01111, 0b10000, 0b10000, 0b10011, 0b10001, 0b10001, 0b01111],
        b'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        b'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100],
        b'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        b'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        b'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        b'N' => [0b10001, 0b11001, 0b11001, 0b10101, 0b10011, 0b10011, 0b10001],
        b'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        b'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        b'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        b'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        b'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        b'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        b'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        b'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        b'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        b'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        b'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        b'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        b'.' => [0, 0, 0, 0, 0, 0b01100, 0b01100],
        b'/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        b'-' => [0, 0, 0, 0b11111, 0, 0, 0],
        b'+' => [0, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0],
        b',' => [0, 0, 0, 0, 0b01100, 0b00100, 0b01000],
        b'>' => [0b10000, 0b01000, 0b00100, 0b00010, 0b00100, 0b01000, 0b10000],
        b'|' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        b'%' => [0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011],
        b':' => [0, 0b00100, 0b00100, 0, 0b00100, 0b00100, 0],
        b' ' => [0; 7],
        _ => [0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11111],
    }
}

/// Corner where the HUD box is copied (`ZIP_PANEL_POS=top-right|top-left|bottom-right|bottom-left`).
/// Defaults to `top-right` so the overlay never obscures top-left quest objectives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Corner {
    TopRight,
    TopLeft,
    BottomRight,
    BottomLeft,
}

fn corner() -> Corner {
    static CORNER: OnceLock<Corner> = OnceLock::new();
    *CORNER.get_or_init(|| {
        let v = std::env::var("ZIP_PANEL_POS").unwrap_or_default();
        match v.trim().to_ascii_lowercase().as_str() {
            "top-right" | "tr" | "right" => Corner::TopRight,
            "bottom-right" | "br" => Corner::BottomRight,
            "bottom-left" | "bl" => Corner::BottomLeft,
            _ => Corner::TopLeft,
        }
    })
}

fn panel_origin(corner: Corner, screen: (u32, u32), box_size: (u32, u32)) -> (u32, u32) {
    let w = box_size.0.min(screen.0);
    let h = box_size.1.min(screen.1);
    match corner {
        Corner::TopLeft => (0, 0),
        Corner::TopRight => (screen.0.saturating_sub(w), 0),
        Corner::BottomLeft => (0, screen.1.saturating_sub(h)),
        Corner::BottomRight => (screen.0.saturating_sub(w), screen.1.saturating_sub(h)),
    }
}

/// The compact box's size in pixels.
#[cfg(test)]
const fn size(scale: u32) -> (u32, u32) {
    (BASE_W * scale, BASE_H * scale)
}

/// Integer scale for the swap-chain height: 1x up to 1440p, 2x at 4K.
fn scale(height: u32) -> u32 {
    if height >= 1800 { 2 } else { 1 }
}

/// Bytes per pixel for a supported swap-chain format.
fn bpp(format: DXGI_FORMAT) -> Option<usize> {
    match format {
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_R10G10B10A2_UNORM => Some(4),
        DXGI_FORMAT_R16G16B16A16_FLOAT => Some(8),
        _ => None,
    }
}

/// IEEE 754 binary16 encoding for a non-negative float in `[0, 1]`.
fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let exp = ((bits >> 23) & 0xff) as i32 - 127;
    let mant = bits & 0x7f_ffff;
    if exp < -14 {
        return 0;
    }
    let h_exp = ((exp + 15).clamp(0, 31) as u16) << 10;
    let h_mant = (mant >> 13) as u16;
    h_exp | h_mant
}

/// Encodes an RGB colour into `dst` (length == `bpp(format)`).
fn encode(format: DXGI_FORMAT, [r, g, b]: [u8; 3], dst: &mut [u8]) {
    match format {
        DXGI_FORMAT_R8G8B8A8_UNORM => dst[..4].copy_from_slice(&[r, g, b, 0xFF]),
        DXGI_FORMAT_B8G8R8A8_UNORM => dst[..4].copy_from_slice(&[b, g, r, 0xFF]),
        DXGI_FORMAT_R10G10B10A2_UNORM => {
            let r10 = (u32::from(r) * 1023 / 255) & 0x3FF;
            let g10 = (u32::from(g) * 1023 / 255) & 0x3FF;
            let b10 = (u32::from(b) * 1023 / 255) & 0x3FF;
            let word = r10 | (g10 << 10) | (b10 << 20) | (0x3 << 30);
            dst[..4].copy_from_slice(&word.to_le_bytes());
        }
        DXGI_FORMAT_R16G16B16A16_FLOAT => {
            let to_h = |c: u8| {
                let s = f32::from(c) / 255.0;
                // Linearize roughly for HDR/scRGB swap chains.
                f32_to_f16(s * s)
            };
            dst[0..2].copy_from_slice(&to_h(r).to_le_bytes());
            dst[2..4].copy_from_slice(&to_h(g).to_le_bytes());
            dst[4..6].copy_from_slice(&to_h(b).to_le_bytes());
            dst[6..8].copy_from_slice(&0x3C00u16.to_le_bytes());
        }
        _ => {}
    }
}

/// A glyph as it was drawn at one size: how much of each pixel it covers,
/// and where its picture lies from the pen on the baseline.
struct Drawn {
    left: i32,
    top: i32,
    w: usize,
    h: usize,
    cover: Vec<u8>,
}

/// The font the text is drawn in, and the glyphs drawn so far: the panel is
/// painted four times a second with the same few dozen characters at three
/// sizes, so each is outlined once.
struct Face {
    font: ab_glyph::FontVec,
    drawn: Mutex<HashMap<(char, u32), Option<Arc<Drawn>>>>,
}

/// The fonts looked for in the system's folder, in turn: Segoe UI Semibold
/// and its plain weight are on every Windows this runs on; the others are
/// for a system without them.
const FONTS: [&str; 5] = ["seguisb.ttf", "segoeui.ttf", "tahoma.ttf", "arial.ttf", "consola.ttf"];

/// The font of the panel's text (`ZIP_PANEL_FONT`: a font file to use
/// instead, by path or by name in the system's folder; `0`: none). `None`:
/// no font could be read, and the text is the dots of [`glyph`].
fn face() -> Option<&'static Face> {
    static FACE: OnceLock<Option<Face>> = OnceLock::new();
    FACE.get_or_init(|| {
        let asked = std::env::var_os("ZIP_PANEL_FONT").filter(|v| !v.is_empty());
        if asked.as_ref().is_some_and(|v| v == "0") {
            return None;
        }
        let folder = std::env::var_os("WINDIR")
            .or_else(|| std::env::var_os("SystemRoot"))
            .map_or_else(|| std::path::PathBuf::from(r"C:\Windows"), std::path::PathBuf::from)
            .join("Fonts");
        let read = |file: &std::path::Path| {
            let font = ab_glyph::FontVec::try_from_vec(std::fs::read(file).ok()?).ok()?;
            // (A font without digits is no font for this.)
            (font.glyph_id('0').0 != 0).then(|| Face { font, drawn: Mutex::default() })
        };
        let asked = asked.map(std::path::PathBuf::from);
        let face = asked
            .iter()
            .flat_map(|a| [a.clone(), folder.join(a)])
            .chain(FONTS.iter().map(|name| folder.join(name)))
            .find_map(|file| read(&file));
        if face.is_none() {
            tracing::info!(folder = %folder.display(), "stats panel: no font could be read; its text is drawn in dots");
        }
        face
    })
    .as_ref()
}

impl Face {
    /// `ch` at `px` pixels, drawn now or before; `None`: it has no picture
    /// (a space).
    fn drawn(&self, ch: char, px: f32) -> Option<Arc<Drawn>> {
        let key = (ch, (px * 4.0).round() as u32);
        let mut all = self.drawn.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(known) = all.get(&key) {
            return known.clone();
        }
        let glyph = self.font.glyph_id(ch).with_scale_and_position(px, ab_glyph::point(0.0, 0.0));
        let drawn = self.font.outline_glyph(glyph).and_then(|outline| {
            let bounds = outline.px_bounds();
            let (w, h) = (bounds.width().ceil() as usize, bounds.height().ceil() as usize);
            if w == 0 || h == 0 || w > 512 || h > 512 {
                return None;
            }
            let mut cover = vec![0u8; w * h];
            outline.draw(|x, y, c| {
                let (x, y) = (x as usize, y as usize);
                if x < w && y < h {
                    cover[y * w + x] = (c.clamp(0.0, 1.0) * 255.0).round() as u8;
                }
            });
            Some(Arc::new(Drawn { left: bounds.min.x.floor() as i32, top: bounds.min.y.floor() as i32, w, h, cover }))
        });
        // (The panel's texts are digits, capitals and a few signs: nowhere
        // near this many.)
        if all.len() < 4096 {
            all.insert(key, drawn.clone());
        }
        drawn
    }
}

/// How many pixels a dot of [`glyph`] is for text of `size`. The dots are
/// wider than a font's letters, so the rows' text is the smallest: it fits
/// the room the font's has.
fn dot(size: f32) -> u32 {
    if size >= 30.0 {
        4
    } else if size >= 18.0 {
        2
    } else {
        1
    }
}

/// The box's picture as it is painted: coordinates are those of the box at
/// 1x (`BASE_W` by `BASE_H`), the pixels `scale` times as many, so that at
/// 2x shapes and text are drawn finer, not doubled.
struct Canvas {
    scale: u32,
    /// Red, green, blue and an alpha that stays whole: the box is opaque.
    pixels: Pixmap,
}

impl Canvas {
    /// `None`: no picture of that size can be made (none of ours is).
    fn new(w: u32, h: u32, scale: u32, fill: [u8; 3]) -> Option<Canvas> {
        let mut pixels = Pixmap::new(w.checked_mul(scale)?, h.checked_mul(scale)?)?;
        pixels.fill(tiny_skia::Color::from_rgba8(fill[0], fill[1], fill[2], 0xff));
        Some(Canvas { scale, pixels })
    }

    fn width(&self) -> usize {
        self.pixels.width() as usize
    }

    fn height(&self) -> usize {
        self.pixels.height() as usize
    }

    fn ink(color: [u8; 3], alpha: u8) -> Paint<'static> {
        let mut paint = Paint::default();
        paint.set_color_rgba8(color[0], color[1], color[2], alpha);
        paint.anti_alias = true;
        paint
    }

    fn to_pixels(&self) -> Transform {
        Transform::from_scale(self.scale as f32, self.scale as f32)
    }

    /// A rectangle, its edges moved to the nearest pixels' (`tiny-skia` can
    /// panic on thin ones that end between two).
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: [u8; 3]) {
        let scale = self.scale as f32;
        let snap = |v: f32| (v * scale).round() / scale;
        let (w, h) = (snap(x + w) - snap(x), snap(y + h) - snap(y));
        let (x, y) = (snap(x), snap(y));
        if let Some(rect) = tiny_skia::Rect::from_xywh(x, y, w, h) {
            let to = self.to_pixels();
            self.pixels.fill_rect(rect, &Self::ink(color, 0xff), to, None);
        }
    }

    /// The outline of a rectangle with corners of radius `r`.
    fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
        // (Numbers only: a path takes nothing else.)
        let numbers = [x, y, w, h, r].iter().all(|v| v.is_finite());
        if !numbers || w <= 0.0 || h <= 0.0 {
            return None;
        }
        let r = r.clamp(0.0, w.min(h) / 2.0);
        // How far a quarter circle's control points lie from its ends.
        let k = r * 0.447_715;
        let mut path = PathBuilder::new();
        path.move_to(x + r, y);
        path.line_to(x + w - r, y);
        path.cubic_to(x + w - k, y, x + w, y + k, x + w, y + r);
        path.line_to(x + w, y + h - r);
        path.cubic_to(x + w, y + h - k, x + w - k, y + h, x + w - r, y + h);
        path.line_to(x + r, y + h);
        path.cubic_to(x + k, y + h, x, y + h - k, x, y + h - r);
        path.line_to(x, y + r);
        path.cubic_to(x, y + k, x + k, y, x + r, y);
        path.close();
        path.finish()
    }

    /// The rectangle `[x, y, w, h]` with round corners, `alpha` of 255 over
    /// what is there.
    fn round(&mut self, [x, y, w, h]: [f32; 4], r: f32, color: [u8; 3], alpha: u8) {
        if let Some(path) = Self::rounded(x, y, w, h, r) {
            let to = self.to_pixels();
            self.pixels.fill_path(&path, &Self::ink(color, alpha), FillRule::Winding, to, None);
        }
    }

    /// A line of one pixel around `(x, y, w, h)`, inside it.
    fn border(&mut self, x: f32, y: f32, w: f32, h: f32, color: [u8; 3]) {
        let one = 1.0 / self.scale as f32;
        self.rect(x, y, w, one, color);
        self.rect(x, y + h - one, w, one, color);
        self.rect(x, y, one, h, color);
        self.rect(x + w - one, y, one, h, color);
    }

    /// `values` (0 at the foot of `(x, y, w, h)`, 1 at its top) as a line
    /// from left to right over a fading ground of its colour.
    fn graph(&mut self, x: f32, y: f32, w: f32, h: f32, values: &[f32], color: [u8; 3]) {
        if values.len() < 2 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let step = w / (values.len() - 1) as f32;
        // (A value that is no number is the foot: the path takes none.)
        let value = |i: usize| if values[i].is_finite() { values[i].clamp(0.0, 1.0) } else { 0.0 };
        let at = |i: usize| (x + i as f32 * step, y + h - value(i) * (h - 1.0) - 0.5);
        let (mut line, mut under) = (PathBuilder::new(), PathBuilder::new());
        under.move_to(x, y + h);
        for i in 0..values.len() {
            let (px, py) = at(i);
            if i == 0 {
                line.move_to(px, py);
            } else {
                line.line_to(px, py);
            }
            under.line_to(px, py);
        }
        under.line_to(x + w, y + h);
        under.close();
        let to = self.to_pixels();
        let stop = |at: f32, alpha: u8| GradientStop::new(at, tiny_skia::Color::from_rgba8(color[0], color[1], color[2], alpha));
        let fade = LinearGradient::new(
            tiny_skia::Point::from_xy(0.0, y),
            tiny_skia::Point::from_xy(0.0, y + h),
            vec![stop(0.0, 84), stop(1.0, 0)],
            SpreadMode::Pad,
            Transform::identity(),
        );
        if let (Some(under), Some(shader)) = (under.finish(), fade) {
            let paint = Paint { shader, anti_alias: true, ..Paint::default() };
            self.pixels.fill_path(&under, &paint, FillRule::Winding, to, None);
        }
        if let Some(line) = line.finish() {
            let stroke = Stroke {
                width: 1.25,
                line_cap: tiny_skia::LineCap::Round,
                line_join: tiny_skia::LineJoin::Round,
                ..Stroke::default()
            };
            self.pixels.stroke_path(&line, &Self::ink(color, 0xff), &stroke, to, None);
        }
    }

    /// Where each character of `text` at `size` begins, in pixels from the
    /// text's start, and where the text ends.
    fn pens(&self, size: f32, text: &str) -> (Vec<(f32, char)>, f32) {
        let mut pens = Vec::with_capacity(text.len());
        let mut pen = 0.0f32;
        match face() {
            Some(face) => {
                let font = face.font.as_scaled(size * self.scale as f32);
                let mut before = None;
                for ch in text.chars() {
                    let id = font.glyph_id(ch);
                    if let Some(before) = before {
                        pen += font.kern(before, id);
                    }
                    pens.push((pen, ch));
                    pen += font.h_advance(id);
                    before = Some(id);
                }
            }
            None => {
                let step = ((GLYPH.0 + 1) * dot(size) * self.scale) as f32;
                for ch in text.chars() {
                    pens.push((pen, ch));
                    pen += step;
                }
                // (No gap after the last one.)
                pen -= if pens.is_empty() { 0.0 } else { (dot(size) * self.scale) as f32 };
            }
        }
        (pens, pen)
    }

    /// How wide `text` is at `size`.
    fn wide(&self, size: f32, text: &str) -> f32 {
        self.pens(size, text).1 / self.scale as f32
    }

    /// The beginning of `text` that is no wider than `room` at `size`.
    fn fitting(&self, size: f32, text: &str, room: f32) -> String {
        let (pens, end) = self.pens(size, text);
        let room = room * self.scale as f32;
        if end <= room {
            return text.to_owned();
        }
        // A character fits if the next one begins within the room.
        let fits = pens.iter().skip(1).take_while(|(pen, _)| *pen <= room).count();
        pens.iter().take(fits).map(|(_, ch)| ch).collect()
    }

    /// `text` from `x` on the baseline `base`, at `size`. Returns where it
    /// ends.
    fn text(&mut self, x: f32, base: f32, size: f32, color: [u8; 3], text: &str) -> f32 {
        let scale = self.scale as f32;
        let (pens, end) = self.pens(size, text);
        let (left, base) = (x * scale, (base * scale).round() as i32);
        match face() {
            Some(face) => {
                for (pen, ch) in pens {
                    if let Some(drawn) = face.drawn(ch, size * scale) {
                        self.cover((left + pen).round() as i32 + drawn.left, base + drawn.top, &drawn, color);
                    }
                }
            }
            None => {
                let px = (dot(size) * self.scale) as i32;
                for (pen, ch) in pens {
                    let bits = glyph(u8::try_from(ch).unwrap_or(b'#').to_ascii_uppercase());
                    for (row, &mask) in bits.iter().enumerate() {
                        for col in (0..GLYPH.0).filter(|col| (mask >> (GLYPH.0 - 1 - col)) & 1 != 0) {
                            let (dx, dy) = ((left + pen).round() as i32 + col as i32 * px, base + (row as i32 - 7) * px);
                            self.fill(dx, dy, px, px, color);
                        }
                    }
                }
            }
        }
        x + end / scale
    }

    /// `text` ending at `x`. Returns where it begins.
    fn text_to(&mut self, x: f32, base: f32, size: f32, color: [u8; 3], text: &str) -> f32 {
        let from = x - self.wide(size, text);
        self.text(from, base, size, color, text);
        from
    }

    /// Pixels `(x, y, w, h)` made `color`, those of them the picture has.
    fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, color: [u8; 3]) {
        let (wide, high) = (self.width() as i32, self.height() as i32);
        let data = self.pixels.data_mut();
        for y in y.max(0)..(y + h).min(high) {
            for x in x.max(0)..(x + w).min(wide) {
                let at = (y * wide + x) as usize * 4;
                data[at..at + 3].copy_from_slice(&color);
            }
        }
    }

    /// A drawn glyph put over the picture in `color`, its left top pixel at
    /// `(left, top)`.
    fn cover(&mut self, left: i32, top: i32, drawn: &Drawn, color: [u8; 3]) {
        let (wide, high) = (self.width() as i32, self.height() as i32);
        let data = self.pixels.data_mut();
        for (row, line) in drawn.cover.chunks_exact(drawn.w).take(drawn.h).enumerate() {
            let y = top + row as i32;
            if y < 0 || y >= high {
                continue;
            }
            for (col, &cover) in line.iter().enumerate() {
                let x = left + col as i32;
                if cover == 0 || x < 0 || x >= wide {
                    continue;
                }
                let (at, cover) = ((y * wide + x) as usize * 4, u32::from(cover));
                for (to, &ink) in data[at..at + 3].iter_mut().zip(&color) {
                    *to = ((u32::from(*to) * (255 - cover) + u32::from(ink) * cover + 127) / 255) as u8;
                }
            }
        }
    }

    /// The picture as the swap chain's bytes, rows `pitch` apart.
    fn pack(&self, format: DXGI_FORMAT, pitch: usize) -> Vec<u8> {
        let bytes = bpp(format).unwrap_or(4);
        let wide = self.width();
        let mut out = vec![0u8; pitch * self.height()];
        if pitch < wide * bytes {
            return out;
        }
        // (Most of a row is its ground: a pixel like the one before it is
        // that one's bytes again.)
        let (mut before, mut word) = ([0u8; 3], [0u8; 8]);
        encode(format, before, &mut word[..bytes]);
        for (row, line) in self.pixels.data().chunks_exact(wide * 4).zip(out.chunks_exact_mut(pitch)) {
            for (pixel, to) in row.chunks_exact(4).zip(line.chunks_exact_mut(bytes)) {
                if pixel[..3] != before {
                    before = [pixel[0], pixel[1], pixel[2]];
                    encode(format, before, &mut word[..bytes]);
                }
                to.copy_from_slice(&word[..bytes]);
            }
        }
        out
    }
}

/// CPU brand name from CPUID (`0x80000002..=0x80000004`), trimmed.
fn cpu_name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        #[cfg(target_arch = "x86_64")]
        {
            let mut raw = [0u8; 48];
            for (i, leaf) in (0x8000_0002u32..=0x8000_0004).enumerate() {
                let r = std::arch::x86_64::__cpuid(leaf);
                raw[i * 16..i * 16 + 4].copy_from_slice(&r.eax.to_le_bytes());
                raw[i * 16 + 4..i * 16 + 8].copy_from_slice(&r.ebx.to_le_bytes());
                raw[i * 16 + 8..i * 16 + 12].copy_from_slice(&r.ecx.to_le_bytes());
                raw[i * 16 + 12..i * 16 + 16].copy_from_slice(&r.edx.to_le_bytes());
            }
            let s = String::from_utf8_lossy(&raw);
            let clean = s
                .trim_matches(|c: char| c == '\0' || c.is_whitespace())
                .replace("8-Core Processor", "")
                .replace("16-Core Processor", "")
                .replace("12-Core Processor", "")
                .replace("6-Core Processor", "")
                .replace("Processor", "");
            clean.split_whitespace().collect::<Vec<_>>().join(" ")
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            "CPU".to_owned()
        }
    })
}

/// Name and dedicated capacity of the adapter used for this sample.
fn gpu_info(host: &Host) -> (String, Option<u64>) {
    let Some(adapter) = host.adapter.as_ref() else {
        return ("GPU".to_owned(), None);
    };
    // SAFETY: plain DXGI descriptor query.
    let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
        return ("GPU".to_owned(), None);
    };
    let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
    let name = String::from_utf16_lossy(&desc.Description[..end]).trim().to_owned();
    (if name.is_empty() { "GPU".to_owned() } else { name }, Some(desc.DedicatedVideoMemory as u64))
}

/// The PC's memory as `32GB DDR5-6000`: installed size, the modules' type and
/// the speed they run at, as Task Manager shows it (SMBIOS memory devices: the
/// configured speed, else the rated one). What is not known is left out.
fn ram_name() -> &'static str {
    use windows_sys::Win32::System::SystemInformation::{GetPhysicallyInstalledSystemMemory, GetSystemFirmwareTable};
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        let mut kb = 0u64;
        // SAFETY: a plain query into our variable.
        let gb = if unsafe { GetPhysicallyInstalledSystemMemory(&mut kb) } != 0 { (kb as f64 / 1_048_576.0).round() as u64 } else { 0 };
        const RSMB: u32 = 0x5253_4D42;
        // SAFETY: a size query, then the table into a buffer of that size.
        let size = unsafe { GetSystemFirmwareTable(RSMB, 0, std::ptr::null_mut(), 0) };
        let mut raw = vec![0u8; size as usize];
        let got = if size > 8 { unsafe { GetSystemFirmwareTable(RSMB, 0, raw.as_mut_ptr(), size) } } else { 0 };
        // The table follows an 8-byte header (`RawSMBIOSData`).
        let (kind, speed) = if got > 8 { memory_from_smbios(&raw[8..got.min(size) as usize]) } else { (None, 0) };
        let size = if gb > 0 { format!("{gb}GB") } else { String::new() };
        let text = match (kind, speed) {
            (Some(k), 1..) => format!("{size} {k}-{speed}"),
            (Some(k), 0) => format!("{size} {k}"),
            (None, 1..) => format!("{size} RAM {speed}MT/S"),
            (None, 0) => format!("{size} RAM"),
        };
        text.trim().to_owned()
    })
}

/// The memory devices (SMBIOS type 17) of a raw SMBIOS table: their type's
/// name and the highest speed in MT/s (configured where given, else rated).
fn memory_from_smbios(table: &[u8]) -> (Option<&'static str>, u32) {
    let (mut kind, mut speed) = (None, 0u32);
    let mut at = 0usize;
    while at + 4 <= table.len() {
        let (ty, len) = (table[at], usize::from(table[at + 1]));
        if len < 4 || at + len > table.len() {
            break;
        }
        let f = &table[at..at + len];
        let word = |o: usize| f.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
        let dword = |o: usize| f.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        // Speed fields: 0 unknown, 0xFFFF the extended dword instead.
        let mts = |o: usize, ext: usize| match word(o) {
            Some(0xFFFF) => dword(ext).unwrap_or(0),
            Some(v) => u32::from(v),
            None => 0,
        };
        if ty == 17 && word(0x0C).is_some_and(|size| size != 0) {
            kind = kind.or(match f.get(0x12) {
                Some(0x18) => Some("DDR3"),
                Some(0x1A) => Some("DDR4"),
                Some(0x1D) => Some("LPDDR3"),
                Some(0x1E) => Some("LPDDR4"),
                Some(0x22) => Some("DDR5"),
                Some(0x23) => Some("LPDDR5"),
                _ => None,
            });
            let configured = mts(0x20, 0x58);
            speed = speed.max(if configured > 0 { configured } else { mts(0x15, 0x54) });
        }
        if ty == 127 {
            break;
        }
        // The structure's strings follow it, ended by two zero bytes.
        let mut end = at + len;
        while end + 1 < table.len() && (table[end], table[end + 1]) != (0, 0) {
            end += 1;
        }
        at = end + 2;
    }
    (kind, speed)
}

/// Per-logical-CPU utilization tracker via `NtQuerySystemInformation(8)`.
#[derive(Default)]
struct CpuMeter {
    prev: Vec<(i64, i64)>,
    total_pct: f32,
    cores_pct: Vec<f32>,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SysProcPerfInfo {
    idle: i64,
    kernel: i64,
    user: i64,
    dpc: i64,
    interrupt: i64,
    interrupt_count: u32,
    _pad: u32,
}

impl CpuMeter {
    fn sample(&mut self) {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        type NtQuery = unsafe extern "system" fn(u32, *mut u8, u32, *mut u32) -> i32;
        static FN: OnceLock<Option<NtQuery>> = OnceLock::new();
        let query = *FN.get_or_init(|| {
            // SAFETY: querying ntdll export by name.
            unsafe {
                let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
                if ntdll.is_null() {
                    return None;
                }
                let p = GetProcAddress(ntdll, c"NtQuerySystemInformation".as_ptr().cast())?;
                Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, NtQuery>(p))
            }
        });
        let Some(query) = query else { return };
        let n = std::thread::available_parallelism().map_or(8, |n| n.get()).min(64);
        let mut buf = vec![SysProcPerfInfo::default(); n];
        let mut ret = 0u32;
        // SystemProcessorPerformanceInformation = 8.
        // SAFETY: querying SystemProcessorPerformanceInformation into sized buffer.
        let status = unsafe {
            query(8, buf.as_mut_ptr().cast(), (buf.len() * size_of::<SysProcPerfInfo>()) as u32, &mut ret)
        };
        if status < 0 {
            return;
        }
        let count = (ret as usize / size_of::<SysProcPerfInfo>()).min(buf.len());
        if count == 0 {
            return;
        }
        let now: Vec<(i64, i64)> = buf[..count].iter().map(|p| (p.idle, p.kernel + p.user)).collect();
        if self.prev.len() == count {
            self.cores_pct.clear();
            let mut sum = 0.0f32;
            for (&(pi, pt), &(ni, nt)) in self.prev.iter().zip(&now) {
                let busy = busy_pct((pi, pt), (ni, nt));
                self.cores_pct.push(busy);
                sum += busy;
            }
            self.total_pct = sum / count as f32;
        }
        self.prev = now;
    }
}

/// The counters read for it. They grow, and go back to 0 with the frame-rate
/// line (right behind a look of ours).
#[derive(Clone, Copy, Default)]
struct Counters([u64; COUNTERS]);

const COUNTERS: usize = 12;

impl Counters {
    fn now() -> Counters {
        use super::{CARD_CLOCK_US, COPY_BACK, PREPARING};
        let get = |a: &std::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        let record_ns = crate::copystat::peek(crate::copystat::C::RecordNs);
        #[cfg(not(feature = "diagnostics"))]
        let record_ns = 0;
        Counters([
            super::worked(),
            get(&CARD_CLOCK_US[0]),
            get(&CARD_CLOCK_US[1]),
            get(&CARD_CLOCK_US[2]),
            get(&PREPARING[3]),
            get(&COPY_BACK[0]),
            get(&COPY_BACK[1]),
            get(&crate::shadow::CARD_STATS[0]),
            crate::draw::dropped_now(),
            record_ns,
            crate::draw::drawn(),
            get(&PREPARING[1]),
        ])
    }

    /// What came since `before`, per frame.
    fn since(self, before: Counters, frames: f64) -> [f64; COUNTERS] {
        let mut out = [0.0; COUNTERS];
        for (i, out) in out.iter_mut().enumerate() {
            let (was, is) = (before.0[i], self.0[i]);
            *out = if is >= was { is - was } else { is } as f64 / frames;
        }
        out
    }
}

/// Snapshot of data rendered onto the HUD canvas.
// Not every field is drawn (the snapshot is the overlay's data, the paint picks).
#[allow(dead_code)]
struct Snapshot {
    fps: f64,
    fg_mode: u8,
    fg_enabled: bool,
    fg_out_fps: Option<f64>,
    /// Frame generation loaded (3, 4 ML), 0 none.
    fg_loaded: u8,
    /// The PC upscaler (FSR major version, 0 none) and its last upscale.
    fsr_version: u8,
    render_size: [u32; 2],
    output_size: [u32; 2],
    frame_ms: f64,
    gpu_ms: f64,
    gpu_pct: u32,
    submit_ms: f64,
    low1_fps: f64,
    max_ms: f64,
    draws: u64,
    dropped: u64,
    width: u32,
    height: u32,
    gpu_name: String,
    // Byte counts. A failed query is distinct from a measured zero.
    vram_local: Option<(u64, u64)>, // process usage, OS budget
    vram_dedicated: Option<u64>,    // adapter capacity
    vram_shared: Option<u64>,       // process non-local usage
    vram_rt_gb: f64,
    vram_tex_gb: f64,
    vram_buf_gb: f64,
    vram_bvh_gb: f64,
    vram_other: Option<u64>,
    cpu_name: String,
    ram_name: String,
    cpu_pct: f32,
    cores_pct: Vec<f32>,
    proc_ram_gb: f64,
    sys_ram_used_gb: f64,
    sys_ram_total_gb: f64,
    sys_commit_gb: f64,
    history_ms: Vec<f32>,
    /// Pipelines still queued in the background (loaded or compiled).
    compiling: u64,
    /// Whether the driver's compiler is making some of them
    /// (`pipeline::compiling`): else they only load from the library.
    compiling_live: bool,
    more: Details,
}

/// What only the detailed view shows.
#[derive(Clone, Default)]
struct Details {
    memory: stats::Memory,
    sensors: stats::Sensors,
    low01_fps: f64,
    /// The budget of the PC's memory the card may use.
    shared_budget: Option<u64>,
    /// Of that memory: texture uploads, and the lists' upload buffers.
    shared_textures: u64,
    shared_lists: u64,
    /// The most of the card's memory seen in use.
    vram_peak: u64,
    /// How much the card's memory and this process's grew in the last
    /// minute, in bytes ([`Trend`]).
    vram_grew: Option<i64>,
    ram_grew: Option<i64>,
    /// What the title holds of the memory it asked the system for.
    title: Option<u64>,
    /// Textures made on the card and alive (a count).
    textures: u64,
    /// Per frame, in milliseconds: the submitting thread waiting for the
    /// card; the card idle while that thread worked.
    wait_ms: f64,
    behind_ms: f64,
    /// Per frame, in bytes: title memory copied for the card, and back.
    copied: f64,
    copied_back: f64,
    /// Per second: bytes read and written, page faults.
    read: f64,
    written: f64,
    faults: f64,
}

/// How much two sizes grew over the last minute.
#[derive(Default)]
struct Trend(VecDeque<(Instant, [u64; 2])>);

impl Trend {
    /// Adds a look; gives the growth since the oldest look of the last
    /// minute, as growth a minute (once that look is ten seconds old).
    fn add(&mut self, now: Instant, sizes: [u64; 2]) -> Option<[i64; 2]> {
        while self.0.front().is_some_and(|(at, _)| now.duration_since(*at) > Duration::from_secs(60)) {
            self.0.pop_front();
        }
        if self.0.back().is_none_or(|(at, _)| now.duration_since(*at) >= Duration::from_secs(1)) {
            self.0.push_back((now, sizes));
        }
        let (at, first) = self.0.front()?;
        let seconds = now.duration_since(*at).as_secs_f64();
        (seconds >= 10.0).then(|| [0, 1].map(|i| ((sizes[i] as f64 - first[i] as f64) * 60.0 / seconds).round() as i64))
    }
}

/// The frame rate of the frame that `percent` of the frames are as slow as
/// or slower than, from their times in order.
fn low(sorted: &[f32], percent: f64) -> Option<f64> {
    let slower = (sorted.len() as f64 * percent / 100.0) as usize;
    let at = sorted.len().checked_sub(slower.max(1))?;
    Some(1e3 / f64::from(sorted[at]).max(0.001))
}

fn gib(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 30) as f64
}

fn display_gib(bytes: Option<u64>) -> String {
    bytes.map_or_else(|| "N/A".to_owned(), |n| format!("{:.1}", gib(n)))
}





fn trunc(s: &str, max: usize) -> String {
    // (By characters: a name may hold letters of more than one byte, and a
    // cut inside one is a fault.)
    s.chars().take(max).collect()
}

/// A processor's or card's full model name without the decorations that only
/// take room: `(R)`, `(TM)`, `CPU @ 2.90GHz`, `8-Core Processor`, `w/ Radeon
/// Graphics`, extra spaces. `AMD Ryzen 7 9800X3D 8-Core Processor` ->
/// `AMD RYZEN 7 9800X3D`; `Intel(R) Core(TM) i5-10400F CPU @ 2.90GHz` ->
/// `INTEL CORE I5-10400F`.
fn short_name(name: &str) -> String {
    let mut n = name.replace("(R)", "").replace("(r)", "").replace("(TM)", "").replace("(tm)", "");
    for cut in [" CPU @", " @ ", " with Radeon", " w/ Radeon", " Processor"] {
        if let Some(i) = n.find(cut) {
            n.truncate(i);
        }
    }
    let words: Vec<&str> = n.split_whitespace().filter(|w| !(w.ends_with("-Core") || w.ends_with("-core"))).collect();
    words.join(" ").to_ascii_uppercase()
}

/// Frame generation for the overlay: `FG4 ML 60FPS` while it doubles frames,
/// `FG3 WAITING` when loaded but not running yet, `FG OFF` otherwise.
fn fg_label(s: &Snapshot) -> (String, [u8; 3]) {
    match (s.fg_mode, s.fg_loaded, s.fg_out_fps) {
        (mode @ 1.., _, Some(out)) => (format!("FG{mode}{} {:.0}FPS", if mode >= 4 { " ML" } else { "" }, out.round()), CYAN),
        (_, loaded @ 1.., _) => (format!("FG{loaded} WAITING"), MUTED),
        _ => ("FG OFF".to_owned(), MUTED),
    }
}

/// Resolution and upscaler for the overlay: `1920X1080>3840X2160` and
/// `FSR4 PERF`, or the output size alone and `NATIVE`.
fn upscale_labels(s: &Snapshot) -> (String, String) {
    let (version, render, output) = (s.fsr_version, s.render_size, s.output_size);
    if version == 0 || render[0] == 0 || output[0] == 0 {
        return (format!("{}X{}", s.width, s.height), "NATIVE".to_owned());
    }
    let ratio = f64::from(output[0]) / f64::from(render[0].max(1));
    let mode = match ratio {
        r if r >= 2.9 => "ULTRA PERF",
        r if r >= 1.95 => "PERF",
        r if r >= 1.65 => "BALANCED",
        r if r >= 1.45 => "QUALITY",
        r if r >= 1.05 => "CUSTOM",
        _ => "NATIVE AA",
    };
    (format!("{}X{}>{}X{}", render[0], render[1], output[0], output[1]), format!("FSR{version} {mode}"))
}

/// Paints the HUD in the style of a compact monitoring overlay (rows of
/// value + small unit, an FPS row, a frame-time line), on a dark strip.
/// The colour of a bar that stands for memory `percent` full.
fn fullness(percent: f32) -> [u8; 3] {
    if percent >= 95.0 {
        BAD
    } else if percent >= 85.0 {
        WARN
    } else {
        CYAN
    }
}

/// The panel's picture at `scale`: the frame rate set apart on the left,
/// a row each for the processor, the PC's memory and the card beside it
/// (name, how busy or full, two figures), then the frame times of the last
/// seconds, the draws and what scales the picture, and what holds the frame
/// rate back.
fn paint_hud(s: &Snapshot, scale: u32, detailed: bool) -> Option<Canvas> {
    let high = if detailed { DETAIL_H } else { BASE_H };
    let mut c = Canvas::new(BASE_W, high, scale, BG)?;
    let (left, right) = (8.0f32, BASE_W as f32 - 8.0);
    // A figure and its unit, ending at `x`.
    let figure = |c: &mut Canvas, x: f32, base: f32, value: &str, unit: &str| {
        let from = c.text_to(x, base, SMALL, MUTED, unit);
        c.text_to(from - 3.0, base, TEXT, WHITE, value);
    };

    // The frame rate: what is shown (with generated frames, those too).
    c.round([left, 8.0, 120.0, 62.0], 6.0, CARD, 0xff);
    let shown_fps = s.fg_out_fps.unwrap_or(s.fps);
    let x = c.text(left + 10.0, 44.0, BIG, WHITE, &format!("{:.0}", shown_fps.round()));
    c.text(x + 5.0, 44.0, TEXT, RED, "FPS");
    let x = c.text(left + 10.0, 61.0, SMALL, MUTED, "1% LOW");
    c.text(x + 4.0, 61.0, SMALL, WHITE, &format!("{:.0}", s.low1_fps.round()));
    let from = c.text_to(left + 110.0, 61.0, SMALL, MUTED, "MS");
    c.text_to(from - 3.0, 61.0, SMALL, WHITE, &format!("{:.1}", s.frame_ms));

    // The three rows: tag, name, bar, percent, two figures.
    let (tag_x, name_x, bar_x, bar_w, pct_x, a_x) = (138.0f32, 166.0f32, 346.0f32, 66.0f32, 450.0f32, 500.0f32);
    let row = |c: &mut Canvas, base: f32, tag: &str, name: &str, percent: f32| {
        c.text(tag_x, base, SMALL, MUTED, tag);
        // As much of the name as there is room for before the bar.
        let name = c.fitting(TEXT, &trunc(name, 64), bar_x - 8.0 - name_x);
        c.text(name_x, base, TEXT, SOFT, name.trim_end());
        c.text_to(pct_x, base, TEXT, WHITE, &format!("{:.0}%", percent.clamp(0.0, 999.0).round()));
    };
    let bar = |c: &mut Canvas, base: f32, percent: f32, color: [u8; 3]| {
        let (y, h) = (base - 9.0, 8.0);
        c.round([bar_x, y, bar_w, h], h / 2.0, BAR_BG, 0xff);
        let full = bar_w * (percent / 100.0).clamp(0.0, 1.0);
        if full >= 1.0 {
            c.round([bar_x, y, full.max(h), h], h / 2.0, color, 0xff);
        }
    };
    let ram_pct = (s.sys_ram_used_gb / s.sys_ram_total_gb.max(1.0) * 100.0) as f32;
    let vram_pct = s.vram_local.filter(|v| v.1 > 0).map_or(0.0, |(used, budget)| used as f32 / budget as f32 * 100.0);

    // The processor: a bar a core where they fit (one thread at its end is
    // the usual limit here, and the mean hides it), else the mean.
    row(&mut c, 23.0, "CPU", &short_name(&s.cpu_name), s.cpu_pct);
    let cores = s.cores_pct.len() as f32;
    let each = ((bar_w + 1.0) / cores.max(1.0)).floor();
    if s.cores_pct.len() >= 2 && each >= 2.0 {
        let (foot, high) = (23.0f32, 11.0f32);
        for (i, &busy) in s.cores_pct.iter().enumerate() {
            let x = bar_x + i as f32 * each;
            c.rect(x, foot - high, each - 1.0, high, BAR_BG);
            let h = (high * (busy / 100.0).clamp(0.0, 1.0)).round();
            c.rect(x, foot - h, each - 1.0, h, if busy >= 90.0 { WARN } else { CYAN });
        }
    } else {
        bar(&mut c, 23.0, s.cpu_pct, CYAN);
    }
    figure(&mut c, a_x, 23.0, &format!("{:.1}", s.proc_ram_gb), "GB");
    c.text_to(right, 23.0, SMALL, MUTED, "PROCESS");

    row(&mut c, 43.0, "RAM", &s.ram_name, ram_pct);
    bar(&mut c, 43.0, ram_pct, fullness(ram_pct));
    figure(&mut c, a_x, 43.0, &format!("{:.1}", s.sys_ram_used_gb), "GB");
    figure(&mut c, right, 43.0, &format!("{:.1}", s.sys_commit_gb), "CMT");

    row(&mut c, 63.0, "GPU", &short_name(&s.gpu_name), s.gpu_pct as f32);
    bar(&mut c, 63.0, s.gpu_pct as f32, CYAN);
    // (The card's memory is the figure; its colour says how near the
    // budget it is.)
    let from = c.text_to(a_x, 63.0, SMALL, MUTED, "GB");
    let vram = display_gib(s.vram_local.map(|v| v.0));
    c.text_to(from - 3.0, 63.0, TEXT, if vram_pct >= 85.0 { fullness(vram_pct) } else { WHITE }, &vram);
    figure(&mut c, right, 63.0, &display_gib(s.vram_shared), "SH");

    // The frame times: the whole history over the width, the newest on the
    // right, 33 ms at mid-height (and a mark there and at 16.7).
    let (gy, gh) = (78.0f32, 30.0f32);
    c.round([left, gy, right - left, gh], 5.0, CARD, 0xff);
    c.text(left + 8.0, gy + 13.0, SMALL, MUTED, "FRAMETIME");
    let x = c.text(left + 8.0, gy + 25.0, SMALL, WHITE, &format!("{:.1}", s.gpu_ms));
    c.text(x + 3.0, gy + 25.0, SMALL, MUTED, "GPU MS");
    let (px, pw) = (left + 84.0, right - left - 92.0);
    for mark in [0.25f32, 0.5] {
        c.rect(px, (gy + 3.0 + (gh - 6.0) * (1.0 - mark)).round(), pw, 1.0 / scale as f32, LINE);
    }
    let times: Vec<f32> = s.history_ms.iter().map(|ms| (ms / 66.7).clamp(0.0, 1.0)).collect();
    c.graph(px, gy + 3.0, pw, gh - 6.0, &times, CYAN);

    // Draws and frame generation | resolution | upscaler.
    let x = c.text(left + 2.0, 124.0, TEXT, WHITE, &format!("{}", s.draws));
    let x = c.text(x + 3.0, 124.0, SMALL, MUTED, "DRAWS");
    let (fg_text, fg_color) = fg_label(s);
    c.text(x + 14.0, 124.0, SMALL, fg_color, &fg_text);
    let (res_text, up_text) = upscale_labels(s);
    let from = c.text_to(right - 2.0, 124.0, SMALL, CYAN, &up_text);
    c.text_to(from - 10.0, 124.0, SMALL, SOFT, &res_text);

    // What most likely holds the frame rate back right now.
    let (limit, why, color) = bottleneck(s);
    let x = c.text(left + 2.0, 142.0, SMALL, MUTED, "LIMIT");
    let wide = c.wide(SMALL, limit) + 14.0;
    c.round([x + 7.0, 131.0, wide, 15.0], 7.5, color, 44);
    c.text(x + 14.0, 142.0, SMALL, color, limit);
    c.text(x + 7.0 + wide + 8.0, 142.0, SMALL, SOFT, &why);

    if detailed {
        paint_details(&mut c, s);
    }
    c.border(0.0, 0.0, BASE_W as f32, high as f32, LINE);
    Some(c)
}

/// One part of a memory bar: its name, its bytes, its colour.
type Part = (&'static str, u64, [u8; 3]);

/// A heading, a figure beside it and one at the right end.
fn heading(c: &mut Canvas, base: f32, name: &str, figure: &str, right: &str) {
    let x = c.text(10.0, base, SMALL, RED, name);
    let x = c.text(x + 8.0, base, SMALL, WHITE, figure);
    let room = BASE_W as f32 - 10.0 - x - 10.0;
    let right = c.fitting(SMALL, right, room);
    c.text_to(BASE_W as f32 - 10.0, base, SMALL, MUTED, &right);
}

/// `parts` of `total` as a bar of colours with their names and sizes below
/// it, what is left of the bar empty; `mark`: a line there.
fn parts_bar(c: &mut Canvas, y: f32, parts: &[Part], total: u64, mark: Option<u64>) {
    let (left, wide, high) = (10.0f32, BASE_W as f32 - 20.0, 9.0f32);
    c.rect(left, y, wide, high, BAR_BG);
    let whole = total.max(1) as f64;
    let mut x = 0.0f32;
    for &(_, bytes, color) in parts {
        // (Parts counted in different places may come to more than there is.)
        let w = ((bytes as f64 / whole) as f32 * wide).min(wide - x);
        if w >= 0.5 {
            c.rect(left + x, y, w, high, color);
            x += w;
        }
    }
    if let Some(mark) = mark.filter(|&m| m > 0 && m < total) {
        c.rect(left + (mark as f64 / whole) as f32 * wide, y - 2.0, 1.0, high + 4.0, WHITE);
    }
    let each = wide / parts.len().max(1) as f32;
    for (i, &(name, bytes, color)) in parts.iter().enumerate() {
        let x = left + i as f32 * each;
        c.rect(x, y + 16.0, 6.0, 6.0, color);
        let x = c.text(x + 9.0, y + 23.0, SMALL, MUTED, name);
        c.text(x + 4.0, y + 23.0, SMALL, WHITE, &format!("{:.1}", gib(bytes)));
    }
}

/// Names and values in columns along a line.
fn values(c: &mut Canvas, base: f32, all: &[(&str, String)]) {
    let each = (BASE_W as f32 - 20.0) / all.len().max(1) as f32;
    for (i, (name, value)) in all.iter().enumerate() {
        let x = 10.0 + i as f32 * each;
        let from = c.text(x, base, SMALL, MUTED, name) + 4.0;
        let value = c.fitting(SMALL, value, (x + each - 4.0 - from).max(0.0));
        c.text(from, base, SMALL, WHITE, &value);
    }
}

/// Growth over a minute, as `+0.3 GB/MIN`.
fn grew(bytes: Option<i64>) -> String {
    bytes.map_or_else(String::new, |b| {
        let sign = if b < 0 { "-" } else { "+" };
        format!("   {sign}{:.1} GB/MIN", gib(b.unsigned_abs()))
    })
}

/// The detailed view's part, below the compact one: what fills the card's
/// memory, the PC's memory the card uses, what fills the PC's memory, the
/// card's sensors, and where the frame's time goes. Sizes without a unit are
/// in GB.
fn paint_details(c: &mut Canvas, s: &Snapshot) {
    let d = &s.more;
    let whole = |gb: f64| (gb.max(0.0) * (1u64 << 30) as f64) as u64;
    let figure = |bytes: u64| format!("{:.1}", gib(bytes));
    let line = |c: &mut Canvas, y: f32| c.rect(8.0, y, BASE_W as f32 - 16.0, 1.0, LINE);
    line(c, 151.0);

    // The card's memory. The bar is the whole card; the mark on it is what
    // Windows lets this process have.
    let (used, budget) = s.vram_local.unwrap_or_default();
    let card = s.vram_dedicated.unwrap_or(0).max(budget).max(used);
    let (text, right) = match s.vram_local {
        Some(_) => (
            format!("{} GB USED, {} FREE", figure(used), figure(budget.saturating_sub(used))),
            format!("LIMIT {} OF {}   PEAK {}{}", figure(budget), figure(card), figure(d.vram_peak), grew(d.vram_grew)),
        ),
        None => ("N/A".to_owned(), String::new()),
    };
    heading(c, 168.0, "VRAM", &text, &right);
    let parts = [
        ("TEXTURES", whole(s.vram_tex_gb), CYAN),
        ("RENDERING", whole(s.vram_rt_gb), BLUE),
        ("BUFFERS", whole(s.vram_buf_gb), PURPLE),
        ("RAY TRACING", whole(s.vram_bvh_gb), ORANGE),
        ("OTHER", s.vram_other.unwrap_or(0), GREY),
    ];
    parts_bar(c, 175.0, &parts, card, Some(budget));

    // The PC's memory the card uses.
    let rest = s.vram_shared.unwrap_or(0).saturating_sub(d.shared_textures.saturating_add(d.shared_lists));
    let of = d.shared_budget.map_or_else(|| "N/A".to_owned(), figure);
    let shared = [
        ("GPU IN RAM", format!("{} OF {of}", display_gib(s.vram_shared))),
        ("TEXTURES", figure(d.shared_textures)),
        ("COMMANDS", figure(d.shared_lists)),
        ("OTHER", figure(rest)),
    ];
    values(c, 216.0, &shared);
    line(c, 223.0);

    // The PC's memory.
    let m = &d.memory;
    let in_use = m.total.saturating_sub(m.available);
    let pct = in_use as f64 / m.total.max(1) as f64 * 100.0;
    heading(
        c,
        240.0,
        "RAM",
        &format!("{} OF {} GB USED, {pct:.0}%", figure(in_use), figure(m.total)),
        &format!("THIS GAME PEAK {}{}", figure(m.working_peak), grew(d.ram_grew)),
    );
    let ours = m.working.min(in_use);
    let parts = [("THIS GAME", ours, CYAN), ("OTHER APPS", in_use - ours, GREY), ("FREE", m.available, BAR_BG)];
    parts_bar(c, 247.0, &parts, m.total, None);
    let ram = [
        ("GAME DATA", display_gib(d.title)),
        ("RESERVED", figure(m.private)),
        ("WHOLE PC", format!("{}/{}", figure(m.commit), figure(m.commit_limit))),
        ("FILE CACHE", figure(m.cache)),
    ];
    values(c, 288.0, &ram);
    line(c, 295.0);

    // The card's sensors.
    let n = &d.sensors;
    let or_none = |v: Option<String>| v.unwrap_or_else(|| "N/A".to_owned());
    let sensors = [
        ("TEMP", or_none(n.celsius.map(|v| format!("{v:.0} C")))),
        ("CORE", or_none(n.core_mhz.map(|v| format!("{v} MHZ")))),
        ("VRAM", or_none(n.memory_mhz.map(|v| format!("{v} MHZ")))),
        ("FAN", or_none(n.fan_rpm.map(|v| format!("{v} RPM")))),
        ("POWER", or_none(n.power.map(|v| format!("{v:.0}%")))),
    ];
    values(c, 312.0, &sensors);
    line(c, 319.0);

    // Where the frame's time goes.
    let mb = |bytes: f64| format!("{:.1} MB", bytes / f64::from(1u32 << 20));
    let ms = |ms: f64| format!("{ms:.1} MS");
    let frame = [
        ("0.1% LOW", format!("{:.0} FPS", d.low01_fps)),
        ("WORST", ms(s.max_ms)),
        ("CPU WORK", ms(s.submit_ms)),
        ("WAIT GPU", ms(d.wait_ms)),
    ];
    values(c, 336.0, &frame);
    let frame = [
        ("GPU IDLE", ms(d.behind_ms)),
        ("SKIPPED DRAWS", s.dropped.to_string()),
        ("SHADERS LEFT", s.compiling.to_string()),
        ("TEXTURES", d.textures.to_string()),
    ];
    values(c, 354.0, &frame);
    values(c, 372.0, &[("TO GPU", format!("{}/FRAME", mb(d.copied))), ("FROM GPU", format!("{}/FRAME", mb(d.copied_back)))]);
    let disk = [
        ("DISK READ", format!("{}/S", mb(d.read))),
        ("WRITE", format!("{}/S", mb(d.written))),
        ("PAGE FAULTS", format!("{:.0}/S", d.faults)),
    ];
    values(c, 390.0, &disk);
}

/// The likely limiter of the current frame rate, a short reason and its
/// colour. A heuristic over the HUD's own counters, checked from the most
/// to the least decisive: the card past the budget the system gives it
/// stalls everything, then the PC's memory, shader compiles, a saturated
/// GPU, a saturated CPU (all cores or one thread), and otherwise the frame
/// waits on sync / emulation work.
///
/// A card near or at its budget is not the limit: the texture queue fills
/// what is free on purpose (`resource::room`, to some 91 % of the budget on
/// 12 GB cards), so a full card is the usual state, and freeing memory
/// elsewhere gives it more textures, not a lower figure. This said VRAM from
/// 95 % on, and so in every frame of play, over a frame the CPU held back
/// (RX 7700 XT: 10.2 of 10.3 GB, the GPU 60 % busy, the CPU 85 %). Nor is
/// the card's use of the PC's memory a spill: copies of title memory are
/// placed there on purpose (some 1.8 GB in that run), beside the upload
/// buffers; it said "spilled" from 1 GB on.
fn bottleneck(s: &Snapshot) -> (&'static str, String, [u8; 3]) {
    let gib_f = |b: u64| b as f64 / (1u64 << 30) as f64;
    if let Some((used, budget)) = s.vram_local
        && budget > 0
        && used > budget
    {
        return ("VRAM", format!("{:.1}/{:.1} GB - OVER THE SYSTEM'S BUDGET", gib_f(used), gib_f(budget)), BAD);
    }
    if s.sys_ram_total_gb > 0.0 && s.sys_ram_used_gb / s.sys_ram_total_gb >= 0.92 {
        return ("RAM", format!("{:.1}/{:.1} GB - CLOSE OTHER APPS", s.sys_ram_used_gb, s.sys_ram_total_gb), BAD);
    }
    // (Pipelines loaded from the library are not what holds the frame back.)
    if s.compiling > 0 && s.compiling_live {
        return ("SHADERS", format!("{} PIPELINES COMPILING - RUN WARM", s.compiling), WARN);
    }
    let top_core = s.cores_pct.iter().copied().fold(0.0f32, f32::max);
    if s.gpu_pct >= 90 {
        return ("GPU", format!("{}% BUSY - LOWER RENDER SCALE", s.gpu_pct), OK);
    }
    if s.cpu_pct >= 85.0 {
        return ("CPU", format!("{:.0}% ALL CORES", s.cpu_pct), WARN);
    }
    if top_core >= 90.0 {
        return ("CPU 1 THREAD", format!("CORE AT {top_core:.0}% - GPU {}%", s.gpu_pct), WARN);
    }
    if s.frame_ms > 0.0 && s.submit_ms >= s.frame_ms * 0.5 {
        return ("SUBMIT", format!("{:.1} MS TRANSLATING COMMANDS", s.submit_ms), WARN);
    }
    ("SYNC", format!("GPU {}% CPU {:.0}% - WAITING ON EMULATION", s.gpu_pct, s.cpu_pct), MUTED)
}

/// Paints the automatic pipeline status banner shown while host pipelines
/// are queued in the background (`crate::pipeline::making() > 0`): red
/// "compiling" while the driver's compiler makes some of them
/// (`crate::pipeline::compiling()`), blue "loading" while they only come
/// out of the pipeline library made by earlier runs and the preload.
fn paint_compile_banner(remaining: u64, peak: u64, compiling: bool, scale: u32) -> Option<Canvas> {
    let mut c = Canvas::new(BANNER_W, BANNER_H, scale, BG)?;
    let (title, note, colour, edge) = if compiling {
        (
            format!("COMPILING SHADERS: {remaining} LEFT"),
            "PLEASE WAIT - FPS AND LIGHTING SETTLE ONCE DONE",
            RED,
            RED_DARK,
        )
    } else {
        (format!("LOADING PIPELINES: {remaining} LEFT"), "FROM THE CACHE - NOTHING TO COMPILE", BLUE, BAR_BG)
    };
    c.text(14.0, 22.0, 20.0, colour, &trunc(&title, 37));
    c.text(14.0, 36.0, SMALL, MUTED, note);
    let (bx, by, bw, bh) = (14.0f32, 42.0f32, BANNER_W as f32 - 28.0, 6.0f32);
    c.round([bx, by, bw, bh], bh / 2.0, BAR_BG, 0xff);
    let total = peak.max(remaining).max(1);
    let done = total.saturating_sub(remaining);
    let fill = ((done as f64 / total as f64) * f64::from(bw)).round() as f32;
    c.round([bx, by, fill.clamp(8.0, bw), bh], bh / 2.0, colour, 0xff);
    c.border(0.0, 0.0, BANNER_W as f32, BANNER_H as f32, edge);
    Some(c)
}

/// Top-center origin for the shader-compilation banner, shifting to bottom-center
/// if the F3 HUD is visible and would intersect it on a narrow screen.
fn banner_origin(
    screen: (u32, u32),
    banner: (u32, u32),
    scale: u32,
    hud_box: Option<(u32, u32, u32, u32)>,
) -> (u32, u32) {
    let bw = banner.0.min(screen.0);
    let bh = banner.1.min(screen.1);
    let pad = 12 * scale;
    let x = screen.0.saturating_sub(bw) / 2;
    let top_y = pad.min(screen.1.saturating_sub(bh));
    if let Some((hx, hy, hw, hh)) = hud_box {
        let overlaps = x < hx + hw && x + bw > hx && top_y < hy + hh && top_y + bh > hy;
        if overlaps {
            let bot_y = screen.1.saturating_sub(bh + pad);
            return (x, bot_y);
        }
    }
    (x, top_y)
}

/// The buffers of a box that size and format.
struct Buffers {
    format: DXGI_FORMAT,
    scale: u32,
    width: u32,
    height: u32,
    /// The rows of the picture written last: the compact view fills fewer
    /// than the buffer has. (One buffer for both: F3 makes no new ones.)
    rows: u32,
    pitch: u32,
    uploads: Vec<(ID3D12Resource, *mut u8)>,
    card: ID3D12Resource,
    /// The upload written last.
    turn: usize,
    /// It is not in the card's buffer yet.
    fresh: bool,
    /// `card` has already been copied into once and now sits in `COPY_SOURCE`.
    uploaded: bool,
}

// SAFETY: free-threaded resources, and memory only written under the presenter's lock.
unsafe impl Send for Buffers {}

impl Buffers {
    fn new(host: &Host, format: DXGI_FORMAT, scale: u32, logical_w: u32, logical_h: u32) -> Option<Buffers> {
        let width = logical_w * scale;
        let height = logical_h * scale;
        let pitch = (width * bpp(format)? as u32).next_multiple_of(256);
        let bytes = u64::from(pitch) * u64::from(height);
        let uploads = (0..UPLOADS).map(|_| host.upload_buffer(bytes)).collect::<Option<Vec<_>>>()?;
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut card: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a buffer.
        unsafe {
            host.device
                .create_committed(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut card)
                .ok()?;
        }
        Some(Buffers {
            format,
            scale,
            width,
            height,
            rows: height,
            pitch,
            uploads,
            card: card?,
            turn: 0,
            fresh: false,
            uploaded: false,
        })
    }

    fn write_canvas(&mut self, canvas: &Canvas) {
        let picture = canvas.pack(self.format, self.pitch as usize);
        // (Painted at this box's size: a picture of another would not fit
        // the buffer written below.)
        if canvas.width() != self.width as usize
            || canvas.height() > self.height as usize
            || picture.len() != self.pitch as usize * canvas.height()
        {
            return;
        }
        self.rows = canvas.height() as u32;
        self.turn = (self.turn + 1) % UPLOADS;
        // SAFETY: a mapped upload buffer of the picture's size, which the card read a second or more ago.
        unsafe { std::ptr::copy_nonoverlapping(picture.as_ptr(), self.uploads[self.turn].1, picture.len()) };
        self.fresh = true;
    }

    fn copy_to(
        &mut self,
        list: &ID3D12GraphicsCommandList,
        back: &ID3D12Resource,
        (screen_w, screen_h): (u32, u32),
        (dst_x, dst_y): (u32, u32),
    ) {
        // SAFETY: an open list and live resources; the box lies within both.
        unsafe {
            if std::mem::take(&mut self.fresh) {
                if self.uploaded {
                    list.ResourceBarrier(&[transition(
                        &self.card,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    )]);
                }
                list.CopyResource(&self.card, &self.uploads[self.turn].0);
                list.ResourceBarrier(&[transition(
                    &self.card,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                )]);
                self.uploaded = true;
            }
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&self.card),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: self.format,
                            Width: self.width,
                            Height: self.height,
                            Depth: 1,
                            RowPitch: self.pitch,
                        },
                    },
                },
            };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(back),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let part = D3D12_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: self.width.min(screen_w.saturating_sub(dst_x)),
                bottom: self.rows.min(screen_h.saturating_sub(dst_y)),
                back: 1,
            };
            list.CopyTextureRegion(&to, dst_x, dst_y, 0, &from, Some(&part));
        }
    }
}

/// The panel of a presenter.
pub(super) struct Panel {
    since: Instant,
    frames: u32,
    last: Instant,
    worst: f64,
    /// What this took since the last text.
    cost: Duration,
    before: Counters,
    last_fg_generated: u64,
    history: VecDeque<f32>,
    /// More frame times, for the lows.
    lows: VecDeque<f32>,
    trend: Trend,
    vram_peak: u64,
    /// Bytes read and written and page faults, at the last text.
    before_totals: Option<[u64; 3]>,
    cpu: CpuMeter,
    last_size: (u32, u32),
    snap: Option<Snapshot>,
    changed: bool,
    buffers: Option<Buffers>,
    failed: bool,
    /// Live shader-compilation banner state (shown automatically whenever `pipeline::making() > 0`).
    compile_making: u64,
    compile_peak: u64,
    compile_since: Instant,
    compile_zero_since: Option<Instant>,
    compile_changed: bool,
    /// The banner says "compiling" (else "loading"): `pipeline::compiling`.
    compile_live: bool,
    banner: Option<Buffers>,
    banner_failed: bool,
}

impl Panel {
    pub(super) fn new() -> Panel {
        let now = Instant::now();
        Panel {
            since: now,
            frames: 0,
            last: now,
            worst: 0.0,
            cost: Duration::ZERO,
            before: Counters::default(),
            last_fg_generated: 0,
            history: VecDeque::with_capacity(HISTORY),
            lows: VecDeque::with_capacity(LOWS),
            trend: Trend::default(),
            vram_peak: 0,
            before_totals: None,
            cpu: CpuMeter::default(),
            last_size: (0, 0),
            snap: None,
            changed: false,
            buffers: None,
            failed: false,
            compile_making: 0,
            compile_peak: 0,
            compile_since: now,
            compile_zero_since: None,
            compile_changed: false,
            compile_live: false,
            banner: None,
            banner_failed: false,
        }
    }

    /// A frame was presented; `line`: the counters go back to 0 right behind
    /// this call. (Not shown it asks for the key's state and shader queue.)
    pub(super) fn frame(&mut self, line: bool) {
        if pressed() {
            view().store(next_view(view().load(Ordering::Relaxed)), Ordering::Relaxed);
            self.changed = true;
        }
        let now = Instant::now();
        let making = crate::pipeline::making();
        if making > 0 {
            self.compile_zero_since = None;
            if making > self.compile_peak {
                self.compile_peak = making;
            }
            if self.compile_making == 0
                || (self.compile_making != making && now.duration_since(self.compile_since) >= EVERY)
            {
                self.compile_making = making;
                self.compile_since = now;
                self.compile_changed = true;
            }
            // (`compiling` holds for a while after each compile: no flicker.)
            let live = crate::pipeline::compiling();
            if live != self.compile_live {
                self.compile_live = live;
                self.compile_changed = true;
            }
        } else if self.compile_making != 0 {
            self.compile_making = 0;
            self.compile_zero_since = Some(now);
        } else if let Some(since) = self.compile_zero_since
            && now.duration_since(since) >= Duration::from_secs(2)
        {
            self.compile_peak = 0;
            self.compile_zero_since = None;
        }
        if view().load(Ordering::Relaxed) == HIDDEN {
            self.frames = 0;
            return;
        }
        let dt_ms = (now - self.last).as_secs_f64() * 1e3;
        if self.frames == 0 && now - self.last > 2 * EVERY {
            (self.since, self.last, self.worst, self.before) = (now, now, 0.0, Counters::now());
            self.frames = 0;
            self.before_totals = None;
            self.cpu.sample();
        } else {
            if self.history.len() == HISTORY {
                self.history.pop_front();
            }
            self.history.push_back(dt_ms as f32);
            if self.lows.len() == LOWS {
                self.lows.pop_front();
            }
            self.lows.push_back(dt_ms as f32);
            self.worst = self.worst.max(dt_ms);
            self.last = now;
        }
        self.frames += 1;
        let elapsed = now - self.since;
        if elapsed < EVERY && !(line && elapsed * 2 >= EVERY) {
            return;
        }
        let Some(host) = super::host() else { return };
        self.cpu.sample();
        let frames = f64::from(self.frames);
        let counters = Counters::now();
        let c = counters.since(self.before, frames);
        self.before = counters;

        let ms = elapsed.as_secs_f64() * 1e3 / frames;
        let fps = 1e3 / ms.max(0.001);
        let idle = (c[1] / 1e3).min(ms);
        let gpu_ms = (ms - idle).max(0.0);
        let gpu_pct = ((gpu_ms / ms.max(0.001)) * 100.0).clamp(0.0, 100.0).round() as u32;
        let submit_ms = c[0] / 1e3;

        // The lows from the last frames.
        let mut sorted: Vec<f32> = self.lows.iter().copied().collect();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let low1_fps = low(&sorted, 1.0).unwrap_or(fps);

        let memory = stats::memory();
        let [local, shared] = host.sample_video_memory();
        let all_tex = crate::resource::HOST_TEXTURES[1].load(Ordering::Relaxed);
        let filled_tex = crate::resource::KINDS[1].load(Ordering::Relaxed);
        let rt_bytes = all_tex.saturating_sub(filled_tex);
        let pool_bytes = crate::pool::memory()[0] << 20;
        let tex_bytes = filled_tex.max(pool_bytes) + crate::tiles::given_total();
        let [buf_bytes, bvh_bytes] = crate::shadow::vram_breakdown();
        let known = rt_bytes + tex_bytes + buf_bytes + bvh_bytes;
        let other = local.map(|s| s.CurrentUsage.saturating_sub(known));
        let vram_used = local.map_or(0, |s| s.CurrentUsage);
        self.vram_peak = self.vram_peak.max(vram_used);
        let grown = self.trend.add(now, [vram_used, memory.working]);
        let [read, written] = stats::disk();
        let totals = [read, written, memory.faults];
        let seconds = elapsed.as_secs_f64().max(0.001);
        let before = self.before_totals.replace(totals).unwrap_or(totals);
        let [read, written, faults] = [0, 1, 2].map(|i| totals[i].saturating_sub(before[i]) as f64 / seconds);
        let alive = |i: usize| super::ALIVE[i].load(Ordering::Relaxed);
        // (The blocks, with what no texture has of them now, or the pieces
        // and the buffers made beside them, whichever is more.)
        let staging = if crate::pool::staging_bar() && host.mapped_card_memory() {
            0
        } else {
            (crate::pool::memory()[1] << 20).max(crate::texture::live_staging_bytes())
        };
        // SAFETY: a plain query of the device.
        let luid = unsafe { host.device.GetAdapterLuid() };
        let more = Details {
            memory,
            sensors: stats::sensors(luid),
            low01_fps: low(&sorted, 0.1).unwrap_or(fps),
            shared_budget: shared.map(|s| s.Budget),
            shared_textures: staging,
            shared_lists: alive(2) + alive(7),
            vram_peak: self.vram_peak,
            vram_grew: grown.map(|g| g[0]).filter(|_| local.is_some()),
            ram_grew: grown.map(|g| g[1]),
            title: crate::external::title_memory(),
            textures: crate::resource::HOST_TEXTURES[0].load(Ordering::Relaxed),
            wait_ms: c[3] / 1e3,
            behind_ms: c[2] / 1e3,
            copied: c[11],
            copied_back: c[6],
            read,
            written,
            faults,
        };
        let (gpu_name, dedicated) = gpu_info(host);
        let (fg_mode, fg_total) = crate::framegen::hud_status();
        let upscaler = crate::external::upscaler_status();
        let fg_delta = fg_total.saturating_sub(self.last_fg_generated);
        self.last_fg_generated = fg_total;
        let fg_out_fps = (fg_mode != 0 && fg_delta > 0)
            .then(|| (frames + fg_delta as f64) / elapsed.as_secs_f64().max(0.001));

        self.snap = Some(Snapshot {
            fps,
            fg_mode,
            fg_enabled: crate::framegen::enabled(),
            fg_out_fps,
            fg_loaded: crate::framegen::loaded_version(),
            fsr_version: upscaler.0,
            render_size: upscaler.1,
            output_size: upscaler.2,
            frame_ms: ms,
            gpu_ms,
            gpu_pct,
            submit_ms,
            low1_fps,
            max_ms: self.worst,
            draws: c[10].round() as u64,
            dropped: c[8].round() as u64,
            width: self.last_size.0,
            height: self.last_size.1,
            gpu_name,
            vram_local: local.map(|s| (s.CurrentUsage, s.Budget)),
            vram_dedicated: dedicated,
            vram_shared: shared.map(|s| s.CurrentUsage),
            vram_rt_gb: gib(rt_bytes),
            vram_tex_gb: gib(tex_bytes),
            vram_buf_gb: gib(buf_bytes),
            vram_bvh_gb: gib(bvh_bytes),
            vram_other: other,
            compiling: crate::pipeline::making(),
            compiling_live: crate::pipeline::compiling(),
            cpu_name: cpu_name().to_owned(),
            ram_name: ram_name().to_owned(),
            cpu_pct: self.cpu.total_pct,
            cores_pct: self.cpu.cores_pct.clone(),
            proc_ram_gb: gib(memory.private),
            sys_ram_used_gb: gib(memory.total.saturating_sub(memory.available)),
            sys_ram_total_gb: gib(memory.total),
            sys_commit_gb: gib(memory.commit),
            history_ms: self.history.iter().copied().collect(),
            more,
        });
        self.changed = true;
        (self.since, self.frames, self.worst) = (now, 0, 0.0);
        self.cost = now.elapsed();
    }

    /// Records the copy of the HUD box and/or shader-compilation banner onto
    /// `back`, a buffer of the swap chain of that size and format in the state
    /// to be copied into.
    pub(super) fn draw(
        &mut self,
        host: &Host,
        list: &HostList,
        back: &ID3D12Resource,
        (width, height): (u32, u32),
        format: DXGI_FORMAT,
    ) {
        self.last_size = (width, height);
        let view = view().load(Ordering::Relaxed);
        let draw_hud = view != HIDDEN && !self.failed && self.snap.is_some();
        let draw_banner = self.compile_making > 0 && !self.banner_failed;
        if !draw_hud && !draw_banner {
            return;
        }
        let began = Instant::now();
        // Not the title's: the frame recorder leaves it out.
        #[cfg(feature = "diagnostics")]
        let _ours = crate::replay::record::unrecorded();
        let scale = scale(height);
        let mut hud_box = None;

        if draw_hud && let Some(snap) = self.snap.as_ref() {
            if self.buffers.as_ref().is_none_or(|b| (b.format, b.scale) != (format, scale)) {
                // (What the card may still read stays: a picture's size changes once or twice in a run.)
                std::mem::forget(self.buffers.take());
                self.buffers = Buffers::new(host, format, scale, BASE_W, DETAIL_H);
                self.failed = self.buffers.is_none();
                self.changed = true;
            }
            if let Some(buffers) = &mut self.buffers {
                if std::mem::take(&mut self.changed)
                    && let Some(picture) = paint_hud(snap, scale, view == DETAILED)
                {
                    buffers.write_canvas(&picture);
                }
                let (w, h) = (buffers.width, buffers.rows);
                let (dst_x, dst_y) = panel_origin(corner(), (width, height), (w, h));
                buffers.copy_to(&list.list, back, (width, height), (dst_x, dst_y));
                hud_box = Some((dst_x, dst_y, w.min(width), h.min(height)));
            }
        }

        if draw_banner {
            if self.banner.as_ref().is_none_or(|b| (b.format, b.scale) != (format, scale)) {
                std::mem::forget(self.banner.take());
                self.banner = Buffers::new(host, format, scale, BANNER_W, BANNER_H);
                self.banner_failed = self.banner.is_none();
                self.compile_changed = true;
            }
            if let Some(banner) = &mut self.banner {
                if std::mem::take(&mut self.compile_changed)
                    && let Some(picture) = paint_compile_banner(self.compile_making, self.compile_peak, self.compile_live, scale)
                {
                    banner.write_canvas(&picture);
                }
                let bsize = (BANNER_W * scale, BANNER_H * scale);
                let origin = banner_origin((width, height), bsize, scale, hud_box);
                banner.copy_to(&list.list, back, (width, height), origin);
            }
        }

        self.cost += began.elapsed();
    }
}

/// For the run log's system line: the processor's name, its logical
/// processors, and the PC's memory as the panel names it.
pub(super) fn machine() -> (String, usize, String) {
    let threads = std::thread::available_parallelism().map_or(0, |n| n.get());
    (cpu_name().to_owned(), threads, ram_name().to_owned())
}

/// What the load line needs from one look to the next: the processor's
/// counters, and the process's disk bytes and page faults with when.
struct Load {
    cpu: CpuMeter,
    before: Option<(Instant, [u64; 3])>,
}

static LOAD: Mutex<Load> =
    Mutex::new(Load { cpu: CpuMeter { prev: Vec::new(), total_pct: 0.0, cores_pct: Vec::new() }, before: None });

/// The load line, every 5 s in the run log with the pacing line (panel or
/// not), `key=value` for the panel `zip-logs`: the processor (all, and its
/// busiest logical processor), the card's sensors as its driver tells them
/// (`-`: not told), its memory, the PC's and the process's, and the disk.
pub(super) fn load_line() {
    let mut load = LOAD.lock().unwrap_or_else(|e| e.into_inner());
    load.cpu.sample();
    let cpu = load.cpu.total_pct;
    let core_max = load.cpu.cores_pct.iter().copied().fold(0.0f32, f32::max);
    let host = super::host();
    let sensors = host.map_or_else(stats::Sensors::default, |h| {
        // SAFETY: a plain query of the device.
        stats::sensors(unsafe { h.device.GetAdapterLuid() })
    });
    let memory = stats::memory();
    let [read, written] = stats::disk();
    let now = Instant::now();
    let totals = [read, written, memory.faults];
    let rates = match load.before.replace((now, totals)) {
        Some((at, was)) => {
            let seconds = now.duration_since(at).as_secs_f64().max(0.001);
            [0, 1, 2].map(|i| totals[i].saturating_sub(was[i]) as f64 / seconds)
        }
        None => [0.0; 3],
    };
    drop(load);
    let mb = |bytes: u64| bytes >> 20;
    let vram = host.and_then(|h| h.video_memory());
    let or_dash = |v: Option<String>| v.unwrap_or_else(|| "-".to_owned());
    tracing::info!(
        "system load: cpu={cpu:.1} cpu_core_max={core_max:.1} gpu_temp={} gpu_mhz={} vram_mhz={} gpu_fan_rpm={} gpu_power={} \
         vram_used_mb={} vram_budget_mb={} shared_used_mb={} proc_ram_mb={} proc_private_mb={} pc_ram_free_mb={} pc_ram_mb={} \
         pc_commit_mb={} pc_commit_limit_mb={} disk_read_mbs={:.1} disk_write_mbs={:.1} faults_s={:.0}",
        or_dash(sensors.celsius.map(|v| format!("{v:.1}"))),
        or_dash(sensors.core_mhz.map(|v| v.to_string())),
        or_dash(sensors.memory_mhz.map(|v| v.to_string())),
        or_dash(sensors.fan_rpm.map(|v| v.to_string())),
        or_dash(sensors.power.map(|v| format!("{v:.1}"))),
        or_dash(vram.map(|v| mb(v[1]).to_string())),
        or_dash(vram.map(|v| mb(v[0]).to_string())),
        or_dash(vram.map(|v| mb(v[3]).to_string())),
        mb(memory.working),
        mb(memory.private),
        mb(memory.available),
        mb(memory.total),
        mb(memory.commit),
        mb(memory.commit_limit),
        rates[0] / 1e6,
        rates[1] / 1e6,
        rates[2],
    );
}

/// How busy a core was between two reads of its (idle, kernel + user)
/// counters, in percent. A core's counters can step back between two
/// reads (seen on a Ryzen 7 7700): that reads as idle rather than making
/// `clamp(0, negative)` panic on the submitting thread.
fn busy_pct((pi, pt): (i64, i64), (ni, nt): (i64, i64)) -> f32 {
    let span = nt - pt;
    if span <= 0 {
        return 0.0;
    }
    let di = (ni - pi).clamp(0, span) as f32;
    ((1.0 - di / span as f32) * 100.0).clamp(0.0, 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every character the HUD uses has its own picture, and no two look alike.
    #[test]
    fn characters_differ() {
        let used: Vec<u8> = (b'0'..=b'9').chain(b'A'..=b'Z').chain(*b"./-+,|%: ").collect();
        for (i, a) in used.iter().enumerate() {
            assert_ne!(glyph(*a), glyph(b'#'), "{} has a picture", *a as char);
            assert!(glyph(*a).iter().all(|row| row >> GLYPH.0 == 0));
            for b in &used[i + 1..] {
                assert_ne!(glyph(*a), glyph(*b), "{} {}", *a as char, *b as char);
            }
        }
    }


    fn test_snapshot() -> Snapshot {
        Snapshot {
        fps: 32.0,
        fg_mode: 4,
        fg_enabled: true,
        fg_out_fps: Some(64.0),
        fg_loaded: 4,
        fsr_version: 4,
        render_size: [1920, 1080],
        output_size: [3840, 2160],
        frame_ms: 31.2,
        gpu_ms: 28.7,
        gpu_pct: 92,
        submit_ms: 19.8,
        low1_fps: 14.0,
        max_ms: 95.0,
        draws: 8903,
        dropped: 0,
        width: 2560,
        height: 1440,
        gpu_name: "AMD RADEON RX 9070 XT".into(),
        vram_local: Some((11 << 30, 13 << 30)),
        vram_dedicated: Some(16 << 30),
        vram_shared: Some(4 << 30),
        vram_rt_gb: 2.8,
        vram_tex_gb: 3.5,
        vram_buf_gb: 1.2,
        vram_bvh_gb: 0.8,
        vram_other: Some(3 << 30),
        cpu_name: "AMD RYZEN 7 9800X3D".into(),
        ram_name: "32GB DDR5-6000".into(),
        cpu_pct: 34.0,
        cores_pct: vec![60.0, 40.0, 90.0, 20.0],
        proc_ram_gb: 32.4,
        sys_ram_used_gb: 41.2,
        sys_ram_total_gb: 61.4,
        sys_commit_gb: 48.0,
        history_ms: vec![28.0, 31.0, 85.0, 32.0],
        compiling: 0,
        compiling_live: false,
        more: Details {
            memory: stats::Memory {
                working: 14 << 30,
                working_peak: 16 << 30,
                private: 32 << 30,
                faults: 0,
                total: 62 << 30,
                available: 20 << 30,
                commit: 48 << 30,
                commit_limit: 80 << 30,
                cache: 6 << 30,
            },
            sensors: stats::Sensors {
                celsius: Some(61.0),
                core_mhz: Some(2544),
                memory_mhz: Some(2250),
                fan_rpm: Some(1450),
                power: Some(84.0),
            },
            low01_fps: 11.0,
            shared_budget: Some(30 << 30),
            shared_textures: 1 << 30,
            shared_lists: 1 << 28,
            vram_peak: 12 << 30,
            vram_grew: Some(300 << 20),
            ram_grew: Some(-(120 << 20)),
            title: Some(9 << 30),
            textures: 5120,
            wait_ms: 3.1,
            behind_ms: 1.4,
            copied: 48e6,
            copied_back: 2e6,
            read: 85e6,
            written: 1e6,
            faults: 12_345.0,
        },
    }
    }

    #[test]
    fn the_key_goes_through_the_views() {
        assert_eq!([None, Some("0"), Some("1"), Some("2"), Some("")].map(asked), [HIDDEN, HIDDEN, DETAILED, COMPACT, DETAILED]);
        assert_eq!([DETAILED, COMPACT, HIDDEN].map(next_view), [COMPACT, HIDDEN, DETAILED]);
    }

    #[test]
    fn lows_are_the_slowest_frames() {
        let times: Vec<f32> = (1..=1000).map(|i| i as f32).collect();
        assert_eq!(low(&times, 1.0), Some(1e3 / 991.0));
        assert_eq!(low(&times, 0.1), Some(1.0));
        assert_eq!(low(&[10.0], 1.0), Some(100.0));
        assert_eq!(low(&[], 1.0), None);
    }

    #[test]
    fn growth_is_given_a_minute() {
        let (mut t, began) = (Trend::default(), Instant::now());
        let at = |s: u64| began + Duration::from_secs(s);
        assert_eq!(t.add(at(0), [100, 100]), None);
        assert_eq!(t.add(at(5), [100, 100]), None);
        assert_eq!(t.add(at(20), [200, 40]), Some([300, -180]));
        // (The looks older than a minute are forgotten.)
        assert_eq!(t.add(at(80), [260, 40]), Some([60, 0]));
    }

    /// The limiter row names the right culprit for each kind of stall.
    #[test]
    fn bottleneck_picks_the_culprit() {
        let mut s = test_snapshot();
        // 4 GB of the PC's memory in use by the card, 11 of 13 GB on it:
        // neither is the limit.
        assert_eq!(bottleneck(&s).0, "GPU");
        // At its budget, as the texture queue keeps it: still not.
        s.vram_local = Some((13 << 30, 13 << 30));
        assert_eq!(bottleneck(&s).0, "GPU");
        // Past it: the system moves the card's memory into the PC's.
        s.vram_local = Some(((13 << 30) + (1 << 29), 13 << 30));
        assert_eq!(bottleneck(&s).0, "VRAM");
        assert!(bottleneck(&s).1.contains("13.5/13.0 GB"), "{}", bottleneck(&s).1);
        s.vram_local = Some((11 << 30, 13 << 30));
        // The frame of the 2026-12-01 screenshot: the CPU, not the card.
        let mut cpu = test_snapshot();
        (cpu.vram_local, cpu.vram_shared) = (Some((10_445 << 20, 10_547 << 20)), Some(3_789 << 20));
        (cpu.gpu_pct, cpu.cpu_pct, cpu.cores_pct, cpu.sys_ram_used_gb, cpu.sys_ram_total_gb) =
            (60, 85.0, vec![80.0; 12], 24.7, 31.1);
        assert_eq!(bottleneck(&cpu).0, "CPU");
        (s.compiling, s.compiling_live) = (12, true);
        assert_eq!(bottleneck(&s).0, "SHADERS");
        // Only loaded from the library: not the limit.
        s.compiling_live = false;
        assert_ne!(bottleneck(&s).0, "SHADERS");
        s.compiling = 0;
        s.gpu_pct = 40;
        assert_eq!(bottleneck(&s).0, "CPU 1 THREAD");
        s.cores_pct = vec![50.0; 4];
        assert_eq!(bottleneck(&s).0, "SUBMIT");
        s.submit_ms = 2.0;
        assert_eq!(bottleneck(&s).0, "SYNC");
        s.vram_local = Some((14 << 30, 13 << 30));
        assert_eq!(bottleneck(&s).0, "VRAM");
    }

    #[test]
    fn a_box_is_painted() {
        let snap = test_snapshot();
        for scale in [1u32, 2] {
            let canvas = paint_hud(&snap, scale, false).unwrap();
            let (width, height) = size(scale);
            assert_eq!((canvas.width(), canvas.height()), (width as usize, height as usize));
            let pitch = (width * 4).next_multiple_of(256) as usize;
            let packed = canvas.pack(DXGI_FORMAT_R10G10B10A2_UNORM, pitch);
            assert_eq!(packed.len(), pitch * height as usize);
            // Its edge, then its ground; and something is written on it.
            let mut word = [0u8; 4];
            encode(DXGI_FORMAT_R10G10B10A2_UNORM, LINE, &mut word);
            assert_eq!(&packed[0..4], &word);
            encode(DXGI_FORMAT_R10G10B10A2_UNORM, BG, &mut word);
            let inside = (2 * scale as usize) * pitch + (3 * scale as usize) * 4;
            assert_eq!(&packed[inside..inside + 4], &word);
            let written = canvas.pixels.data().chunks_exact(4).filter(|p| p[..3] == WHITE).count();
            assert!(written > 200, "{written} pixels of text");
            // Opaque: the box is copied over the picture, not mixed with it.
            assert!(canvas.pixels.data().chunks_exact(4).all(|p| p[3] == 0xff));
        }
    }

    /// Text ends where it is said to, at both sizes of the box, and what
    /// is drawn at the edge of the picture stays inside it.
    #[test]
    fn text_is_measured_as_it_is_drawn() {
        for scale in [1u32, 2] {
            let mut c = Canvas::new(120, 40, scale, BG).unwrap();
            let wide = c.wide(TEXT, "8903 DRAWS");
            assert!(wide > 20.0 && wide < 110.0, "{wide}");
            assert_eq!(c.text(4.0, 20.0, TEXT, WHITE, "8903 DRAWS"), 4.0 + wide);
            assert_eq!(c.text_to(100.0, 30.0, TEXT, WHITE, "8903 DRAWS"), 100.0 - wide);
            assert_eq!(c.wide(TEXT, ""), 0.0);
            // Off every edge: nothing to see, nothing written elsewhere.
            c.text(-30.0, -5.0, BIG, WHITE, "88");
            c.text(110.0, 60.0, BIG, WHITE, "88");
            c.round([-10.0, -10.0, 300.0, 300.0], 400.0, CARD, 0x80);
            c.graph(0.0, 0.0, 120.0, 40.0, &[f32::NAN, 2.0, -1.0, 0.5], CYAN);
            c.graph(0.0, 0.0, 120.0, 40.0, &[0.5], CYAN);
            assert_eq!(c.pixels.data().len(), 120 * 40 * 4 * (scale * scale) as usize);
        }
    }

    /// Counters that are no numbers (a division by nothing, a query that
    /// failed) make a poor picture, never a fault: this runs on the thread
    /// that presents the title's frames.
    #[test]
    fn numbers_that_are_none_are_painted_all_the_same() {
        let mut s = test_snapshot();
        (s.fps, s.fg_out_fps, s.low1_fps) = (f64::NAN, Some(f64::INFINITY), f64::NAN);
        (s.frame_ms, s.gpu_ms, s.proc_ram_gb) = (f64::INFINITY, -1.0, 1e300);
        (s.cpu_pct, s.cores_pct) = (f32::NAN, vec![f32::NAN, f32::INFINITY, -5.0, 1e30]);
        (s.sys_ram_used_gb, s.sys_ram_total_gb, s.sys_commit_gb) = (f64::NAN, 0.0, f64::INFINITY);
        (s.vram_local, s.vram_shared, s.gpu_pct, s.draws) = (Some((u64::MAX, 0)), None, u32::MAX, u64::MAX);
        (s.vram_tex_gb, s.vram_rt_gb, s.vram_other, s.max_ms) = (f64::NAN, 1e300, Some(u64::MAX), f64::NAN);
        s.more.memory = stats::Memory { working: u64::MAX, available: u64::MAX, ..stats::Memory::default() };
        (s.more.copied, s.more.faults, s.more.low01_fps) = (f64::NAN, f64::INFINITY, f64::NAN);
        (s.more.shared_textures, s.more.shared_lists, s.more.vram_grew) = (u64::MAX, u64::MAX, Some(i64::MIN));
        (s.more.title, s.more.sensors) = (None, stats::Sensors::default());
        s.history_ms = vec![f32::NAN, f32::INFINITY, -3.0, 1e30, 0.0];
        (s.cpu_name, s.ram_name) = (String::new(), "x".repeat(4000));
        // (Letters the dots have no picture of, and some a font may lack.)
        s.gpu_name = format!("{}{}{} card", '\u{e9}', '\u{4e2d}', '\u{1f600}');
        for scale in [1u32, 2] {
            for detailed in [false, true] {
                let canvas = paint_hud(&s, scale, detailed).unwrap();
                assert!(canvas.pixels.data().chunks_exact(4).all(|p| p[3] == 0xff));
            }
            let mut many = test_snapshot();
            many.cores_pct = vec![50.0; 400];
            assert!(paint_hud(&many, scale, false).is_some());
            (many.cores_pct, many.history_ms) = (Vec::new(), Vec::new());
            assert!(paint_hud(&many, scale, false).is_some());
        }
        for compiling in [true, false] {
            assert!(paint_compile_banner(u64::MAX, 0, compiling, 2).is_some());
            assert!(paint_compile_banner(0, 0, compiling, 1).is_some());
        }
    }

    /// Parts of any size make a bar.
    #[test]
    fn bars_of_any_parts_are_painted() {
        for scale in [1u32, 2] {
            for i in 0..2000u64 {
                let mut c = Canvas::new(BASE_W, 40, scale, BG).unwrap();
                let parts = [("A", i * 7, CYAN), ("B", i * 13 % 977, BLUE), ("C", i * 31 % 613, GREY)];
                parts_bar(&mut c, 8.0, &parts, 20_011, Some(i * 11));
            }
        }
    }

    /// A long name is cut where the bar begins, not drawn over it.
    #[test]
    fn a_long_name_stops_before_its_bar() {
        let mut s = test_snapshot();
        let short = paint_hud(&s, 1, false).unwrap();
        s.cpu_name = "AMD RYZEN THREADRIPPER PRO 7995WX 96-CORES WITH A VERY LONG NAME INDEED".into();
        s.gpu_name = s.cpu_name.clone();
        s.ram_name = s.cpu_name.clone();
        let long = paint_hud(&s, 1, false).unwrap();
        // From the bars on, the two pictures are the same in the rows of
        // the names (the card's, which has no bar a core).
        let (wide, from) = (BASE_W as usize, 348usize);
        for y in 50..68usize {
            let row = |c: &Canvas| c.pixels.data()[(y * wide + from) * 4..(y + 1) * wide * 4].to_vec();
            assert_eq!(row(&short), row(&long), "row {y}");
        }
    }

    /// The panel and the banner as pictures, to look at a change of their
    /// style without the title: `ZIP_PANEL_PICTURES=<folder>` and
    /// `cargo test -p zip-gpu --lib panel::tests::pictures -- --ignored`.
    #[test]
    #[ignore]
    fn pictures() {
        let Some(folder) = std::env::var_os("ZIP_PANEL_PICTURES").map(std::path::PathBuf::from) else {
            return;
        };
        std::fs::create_dir_all(&folder).unwrap();
        let mut busy = test_snapshot();
        busy.history_ms = (0..HISTORY).map(|i| 30.0 + 9.0 * ((i as f32) * 0.35).sin() + if i % 37 == 0 { 45.0 } else { 0.0 }).collect();
        busy.cores_pct = vec![60.0, 40.0, 92.0, 20.0, 35.0, 71.0, 12.0, 48.0];
        let mut calm = test_snapshot();
        (calm.vram_shared, calm.gpu_pct, calm.fg_out_fps, calm.fps) = (Some(0), 61, None, 58.0);
        calm.history_ms = (0..HISTORY).map(|i| 17.0 + 1.5 * ((i as f32) * 0.2).sin()).collect();
        for (name, canvas) in [
            ("panel-busy", paint_hud(&busy, 1, false)),
            ("panel-busy-2x", paint_hud(&busy, 2, false)),
            ("panel-detailed", paint_hud(&busy, 1, true)),
            ("panel-detailed-2x", paint_hud(&busy, 2, true)),
            ("panel-calm", paint_hud(&calm, 1, false)),
            ("banner", paint_compile_banner(120, 400, true, 1)),
            ("banner-loading", paint_compile_banner(120, 400, false, 1)),
        ] {
            let canvas = canvas.unwrap();
            let file = std::fs::File::create(folder.join(format!("{name}.png"))).unwrap();
            let (wide, high) = (canvas.width() as u32, canvas.height() as u32);
            let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), wide, high);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.write_header().unwrap().write_image_data(canvas.pixels.data()).unwrap();
        }
        // What a repaint costs the thread that presents, four times a second.
        for scale in [1u32, 2] {
            let pitch = (size(scale).0 * 4).next_multiple_of(256) as usize;
            let (mut painting, mut packing) = (Duration::ZERO, Duration::ZERO);
            for _ in 0..50 {
                let began = Instant::now();
                let canvas = paint_hud(&busy, scale, true).unwrap();
                painting += began.elapsed();
                let began = Instant::now();
                std::hint::black_box(canvas.pack(DXGI_FORMAT_R10G10B10A2_UNORM, pitch));
                packing += began.elapsed();
            }
            let ms = |d: Duration| d.as_secs_f64() * 1e3 / 50.0;
            println!("a repaint at {scale}x: {:.2} ms painting, {:.2} ms packing", ms(painting), ms(packing));
        }
    }

    #[test]
    fn memory_type_and_speed_come_from_smbios() {
        // A DDR5 module rated 4800 MT/s running at 6000, an empty slot, the end.
        let mut module = vec![0u8; 0x28];
        module[..4].copy_from_slice(&[17, 0x28, 0x11, 0]);
        module[0x0C..0x0E].copy_from_slice(&16384u16.to_le_bytes());
        module[0x12] = 0x22;
        module[0x15..0x17].copy_from_slice(&4800u16.to_le_bytes());
        module[0x20..0x22].copy_from_slice(&6000u16.to_le_bytes());
        let mut empty = vec![0u8; 0x28];
        empty[..4].copy_from_slice(&[17, 0x28, 0x12, 0]);
        let mut table = Vec::new();
        for s in [&module, &empty] {
            table.extend_from_slice(s);
            table.extend_from_slice(b"DIMM 0\0\0");
        }
        table.extend_from_slice(&[127, 4, 0xFF, 0xFF, 0, 0]);
        assert_eq!(memory_from_smbios(&table), (Some("DDR5"), 6000));
        // No configured speed: the rated one.
        module[0x20..0x22].copy_from_slice(&0u16.to_le_bytes());
        let mut table = module.clone();
        table.extend_from_slice(&[0, 0, 127, 4, 0, 0, 0, 0]);
        assert_eq!(memory_from_smbios(&table), (Some("DDR5"), 4800));
        assert_eq!(memory_from_smbios(&[]), (None, 0));
    }

    #[test]
    fn upscaler_and_frame_generation_labels() {
        let mut s = test_snapshot();
        assert_eq!(upscale_labels(&s), ("1920X1080>3840X2160".to_owned(), "FSR4 PERF".to_owned()));
        assert_eq!(fg_label(&s).0, "FG4 ML 64FPS");
        (s.render_size, s.fsr_version) = ([2560, 1440], 3);
        assert_eq!(upscale_labels(&s).1, "FSR3 QUALITY");
        s.fsr_version = 0;
        assert_eq!(upscale_labels(&s), ("2560X1440".to_owned(), "NATIVE".to_owned()));
        (s.fg_mode, s.fg_out_fps) = (0, None);
        assert_eq!(fg_label(&s).0, "FG4 WAITING");
        s.fg_loaded = 0;
        assert_eq!(fg_label(&s).0, "FG OFF");
    }

    #[test]
    fn names_are_full_models_without_decorations() {
        assert_eq!(short_name("AMD Ryzen 7 9800X3D 8-Core Processor"), "AMD RYZEN 7 9800X3D");
        assert_eq!(short_name("Intel(R) Core(TM) i5-10400F CPU @ 2.90GHz"), "INTEL CORE I5-10400F");
        assert_eq!(short_name("AMD Radeon RX 9070 XT"), "AMD RADEON RX 9070 XT");
        assert_eq!(short_name("Intel(R) Arc(TM) A770 Graphics"), "INTEL ARC A770 GRAPHICS");
    }

    #[test]
    fn counters_that_went_back_to_nothing_count_from_there() {
        let (mut a, mut b) = (Counters::default(), Counters::default());
        (a.0[0], b.0[0]) = (10, 30);
        (a.0[1], b.0[1]) = (50, 20);
        let c = b.since(a, 10.0);
        assert_eq!((c[0], c[1]), (2.0, 2.0));
    }

    #[test]
    fn panel_origin_places_in_requested_corner() {
        assert_eq!(panel_origin(Corner::TopLeft, (1920, 1080), (540, 354)), (0, 0));
        assert_eq!(panel_origin(Corner::TopRight, (1920, 1080), (540, 354)), (1380, 0));
        assert_eq!(panel_origin(Corner::BottomLeft, (1920, 1080), (540, 354)), (0, 726));
        assert_eq!(panel_origin(Corner::BottomRight, (1920, 1080), (540, 354)), (1380, 726));
        assert_eq!(panel_origin(Corner::TopRight, (300, 200), (540, 354)), (0, 0));
    }

    #[test]
    fn shader_compile_banner_paints_and_avoids_hud_overlap() {
        let canvas = paint_compile_banner(120, 400, true, 1).unwrap();
        let pitch = (BANNER_W * 4).next_multiple_of(256) as usize;
        let packed = canvas.pack(DXGI_FORMAT_R8G8B8A8_UNORM, pitch);
        assert_eq!(packed.len(), pitch * BANNER_H as usize);
        // On 1080p with top-right HUD (1380..1920), top-center (720..1200) does not overlap.
        assert_eq!(
            banner_origin((1920, 1080), (BANNER_W, BANNER_H), 1, Some((1380, 0, 540, 354))),
            (720, 12),
        );
        // On 720p with top-right HUD (740..1280), top-center (400..880) overlaps -> moves to bottom.
        assert_eq!(
            banner_origin((1280, 720), (BANNER_W, BANNER_H), 1, Some((740, 0, 540, 354))),
            (400, 720 - BANNER_H - 12),
        );
    }
}

#[cfg(test)]
mod busy_tests {
    use super::busy_pct;

    #[test]
    fn busy_is_the_share_of_time_not_idle() {
        assert_eq!(busy_pct((0, 0), (25, 100)), 75.0);
        assert_eq!(busy_pct((0, 0), (100, 100)), 0.0);
    }

    #[test]
    fn counters_that_step_back_do_not_panic() {
        assert_eq!(busy_pct((10, 156_250), (10, 0)), 0.0);
        assert_eq!(busy_pct((500, 1_000), (400, 900)), 0.0);
        assert_eq!(busy_pct((500, 1_000), (400, 1_100)), 100.0);
    }
}
