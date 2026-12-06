//! Full-size procedural artwork for the catalogue mode: covers, heroes, logos and icons the size
//! and weight of a real provider's, drawn from a seed (no real art is ever used).
//!
//! An image is a function of its [`GenArt`] and the pixel size asked for, in coordinates from 0 to
//! 1, so a `?w=` copy is the same picture drawn smaller rather than a resample of the original.
//! Each picture is a gradient ground, a handful of shapes (discs, bands, a ridge line, stripes), a
//! vignette and film grain; the palette scheme, contrast and grain vary per seed, so covers run
//! from near-monochrome to saturated and the client's accent extraction meets what real art gives
//! it. The grain is what makes a JPEG weigh what a real cover weighs (about 100–400 KB for a cover,
//! 0.5–1.5 MB for a hero).

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::codecs::webp::WebPEncoder;
use image::{ExtendedColorType, ImageEncoder};

use crate::artwork::ArtKind;

/// The encoded type of an original.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Jpeg,
    Png,
    Webp,
}

impl Format {
    /// The served file's extension.
    pub fn extension(self) -> &'static str {
        match self {
            Format::Jpeg => "jpg",
            Format::Png => "png",
            Format::Webp => "webp",
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Format::Jpeg => "image/jpeg",
            Format::Png => "image/png",
            Format::Webp => "image/webp",
        }
    }
}

/// One generated image: what to draw and how to encode the original.
#[derive(Debug, Clone, PartialEq)]
pub struct GenArt {
    pub kind: ArtKind,
    pub format: Format,
    pub seed: u64,
    /// The wordmark (A-Z and spaces): the logo's text, and the title drawn on a cover.
    pub title: String,
}

/// The original's size in pixels: a 600×900 cover, a 1920×620 hero, a 256 px icon, and a logo as
/// wide as its wordmark.
pub fn original_size(art: &GenArt) -> (u32, u32) {
    match art.kind {
        ArtKind::Cover => (600, 900),
        ArtKind::Hero => (1920, 620),
        ArtKind::Icon => (256, 256),
        ArtKind::Logo => {
            let (w, h) = wordmark_cells(&art.title);
            (
                (w * LOGO_DOT + 2 * LOGO_PAD).max(64),
                h * LOGO_DOT + 2 * LOGO_PAD,
            )
        }
    }
}

/// The size `?w=` gets, by the contract's rule (`GET /v1/artwork/{asset}`): the original when it
/// is no wider than `w` or no taller than 1.5·w, else the smallest copy, aspect kept, that still
/// covers a w × 1.5w box.
pub fn scaled_size(original: (u32, u32), w: u32) -> Option<(u32, u32)> {
    let (width, height) = original;
    let box_h = w * 3 / 2;
    if width <= w || height <= box_h {
        return None;
    }
    let scale = (f64::from(w) / f64::from(width)).max(f64::from(box_h) / f64::from(height));
    let out = (
        (f64::from(width) * scale).ceil() as u32,
        (f64::from(height) * scale).ceil() as u32,
    );
    Some((out.0.max(w).min(width), out.1.max(box_h).min(height)))
}

/// The encoded original.
pub fn render_original(art: &GenArt) -> Vec<u8> {
    let (width, height) = original_size(art);
    let pixels = draw(art, width, height);
    encode(
        art.format,
        width,
        height,
        art.kind == ArtKind::Logo,
        &pixels,
    )
}

/// A `?w=` copy at `size`: JPEG when opaque, PNG when it has transparency (the contract's rule for
/// a scaled copy, whatever the original's type). Returns the bytes and their type.
pub fn render_scaled(art: &GenArt, size: (u32, u32)) -> (Vec<u8>, Format) {
    let pixels = draw(art, size.0, size.1);
    let alpha = art.kind == ArtKind::Logo;
    let format = if alpha { Format::Png } else { Format::Jpeg };
    (encode(format, size.0, size.1, alpha, &pixels), format)
}

/// Encode RGB (or RGBA when `alpha`) pixels.
pub fn encode(format: Format, width: u32, height: u32, alpha: bool, pixels: &[u8]) -> Vec<u8> {
    let color = if alpha {
        ExtendedColorType::Rgba8
    } else {
        ExtendedColorType::Rgb8
    };
    let mut out = Cursor::new(Vec::new());
    let result = match format {
        Format::Jpeg if alpha => {
            // JPEG has no alpha: flatten onto black.
            let rgb: Vec<u8> = pixels
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| {
                    let a = u16::from(p[3]);
                    [0, 1, 2].map(|i| ((u16::from(p[i]) * a) / 255) as u8)
                })
                .collect();
            JpegEncoder::new_with_quality(&mut out, 88).write_image(
                &rgb,
                width,
                height,
                ExtendedColorType::Rgb8,
            )
        }
        // Big images at a higher quality, as a provider's heroes are.
        Format::Jpeg => {
            JpegEncoder::new_with_quality(&mut out, if width >= 1200 { 93 } else { 88 })
                .write_image(pixels, width, height, color)
        }
        Format::Png => {
            PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub)
                .write_image(pixels, width, height, color)
        }
        Format::Webp => {
            WebPEncoder::new_lossless(&mut out).write_image(pixels, width, height, color)
        }
    };
    result.expect("an image into memory");
    out.into_inner()
}

// --- drawing ---------------------------------------------------------------------------------

/// SplitMix64: a small, fast, seedable generator. Deterministic across platforms.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `0.0..1.0`.
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Uniform in `lo..hi`.
    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }

    /// Uniform in `0..n` (`n > 0`).
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n.max(1) as u64) as usize
    }

    /// True with probability `p`.
    pub fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }

    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

/// HSV (hue in degrees, s and v in 0..=1) to linear-ish 0..=1 RGB.
fn hsv(hue: f64, s: f64, v: f64) -> [f64; 3] {
    let hue = hue.rem_euclid(360.0);
    let c = v * s;
    let h = hue / 60.0;
    let x = c * (1.0 - ((h % 2.0) - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    [r + m, g + m, b + m]
}

fn mix(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}

fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// A per-pixel hash in -1..1, for grain.
fn grain(x: u32, y: u32, seed: u64) -> f64 {
    let mut z = (u64::from(x) << 32 | u64::from(y)) ^ seed.wrapping_mul(0xD6E8_FEB8_6659_FD93);
    z = (z ^ (z >> 32)).wrapping_mul(0xD6E8_FEB8_6659_FD93);
    z = (z ^ (z >> 32)).wrapping_mul(0xD6E8_FEB8_6659_FD93);
    z ^= z >> 32;
    (z & 0xFFFF) as f64 / 32767.5 - 1.0
}

#[derive(Debug, Clone)]
enum Shape {
    /// A soft disc: centre, radius (fractions of the shorter side), colour, opacity.
    Disc {
        cx: f64,
        cy: f64,
        r: f64,
        color: [f64; 3],
        alpha: f64,
    },
    /// A horizontal band.
    Band {
        y0: f64,
        y1: f64,
        color: [f64; 3],
        alpha: f64,
    },
    /// A ridge line (a sum of two sines) filled below: a landscape silhouette.
    Ridge {
        base: f64,
        amp: f64,
        f1: f64,
        f2: f64,
        phase: f64,
        color: [f64; 3],
    },
    /// Diagonal stripes.
    Stripes {
        period: f64,
        width: f64,
        angle: f64,
        color: [f64; 3],
        alpha: f64,
    },
}

/// The picture a seed describes: palette and composition, independent of pixel size.
struct Scene {
    top: [f64; 3],
    bottom: [f64; 3],
    angle: f64,
    shapes: Vec<Shape>,
    grain: f64,
    vignette: f64,
}

fn scene(art: &GenArt) -> Scene {
    let mut rng = Rng::new(art.seed);
    let hue = rng.range(0.0, 360.0);
    // The scheme: analogous, complementary, triadic, split, or near-monochrome.
    let second = hue + *rng.pick(&[30.0, 180.0, 120.0, 150.0, 0.0]);
    let saturation = *rng.pick(&[0.06, 0.35, 0.55, 0.75, 0.9]);
    let dark = rng.chance(0.7);
    let (v_top, v_bottom) = if dark {
        (rng.range(0.25, 0.6), rng.range(0.03, 0.2))
    } else {
        (rng.range(0.8, 1.0), rng.range(0.45, 0.75))
    };
    let top = hsv(hue, saturation, v_top);
    let bottom = hsv(second, saturation, v_bottom);
    let accent = hsv(
        second + rng.range(-20.0, 20.0),
        (saturation + 0.3).min(1.0),
        0.95,
    );
    let mut shapes = Vec::new();
    for _ in 0..rng.below(5) + 2 {
        let color = mix(
            accent,
            hsv(hue + rng.range(-40.0, 40.0), saturation, rng.unit()),
            rng.unit(),
        );
        shapes.push(match rng.below(4) {
            0 => Shape::Disc {
                cx: rng.unit(),
                cy: rng.unit(),
                r: rng.range(0.05, 0.45),
                color,
                alpha: rng.range(0.3, 0.9),
            },
            1 => {
                let y0 = rng.unit();
                Shape::Band {
                    y0,
                    y1: y0 + rng.range(0.01, 0.12),
                    color,
                    alpha: rng.range(0.2, 0.7),
                }
            }
            2 => Shape::Ridge {
                base: rng.range(0.55, 0.9),
                amp: rng.range(0.02, 0.15),
                f1: rng.range(2.0, 9.0),
                f2: rng.range(9.0, 31.0),
                phase: rng.range(0.0, 6.3),
                color: mix(bottom, [0.0; 3], rng.range(0.2, 0.8)),
            },
            _ => Shape::Stripes {
                period: rng.range(0.03, 0.15),
                width: rng.range(0.1, 0.5),
                angle: rng.range(-1.2, 1.2),
                color,
                alpha: rng.range(0.08, 0.35),
            },
        });
    }
    Scene {
        top,
        bottom,
        angle: rng.range(-0.6, 0.6),
        shapes,
        grain: rng.range(0.035, 0.09),
        vignette: rng.range(0.0, 0.6),
    }
}

/// Draw `art` at `width × height`: RGB bytes, or RGBA for a logo.
pub fn draw(art: &GenArt, width: u32, height: u32) -> Vec<u8> {
    if art.kind == ArtKind::Logo {
        return draw_logo(art, width, height);
    }
    let scene = scene(art);
    let (w, h) = (f64::from(width), f64::from(height));
    let short = w.min(h);
    let (sin, cos) = scene.angle.sin_cos();
    // Grain is what gives a JPEG a real one's weight; a lossless original gets little of it, or a
    // PNG cover would weigh megabytes. A hero is grainier (a real one is detailed edge to edge).
    let grain_amount = scene.grain
        * match (art.format, art.kind) {
            (Format::Png | Format::Webp, ArtKind::Hero) => 0.05,
            (Format::Png | Format::Webp, _) => 0.0,
            (Format::Jpeg, ArtKind::Hero) => 2.6,
            (Format::Jpeg, _) => 1.0,
        };
    let mut out = Vec::with_capacity((width * height * 3) as usize);
    for y in 0..height {
        let v = (f64::from(y) + 0.5) / h;
        for x in 0..width {
            let u = (f64::from(x) + 0.5) / w;
            // Ground: a gradient along a slightly tilted axis.
            let t = ((v - 0.5) * cos + (u - 0.5) * sin + 0.5).clamp(0.0, 1.0);
            let mut c = mix(scene.top, scene.bottom, t);
            for shape in &scene.shapes {
                match *shape {
                    Shape::Disc {
                        cx,
                        cy,
                        r,
                        color,
                        alpha,
                    } => {
                        let d = ((u - cx) * w).hypot((v - cy) * h) / short;
                        let cover = 1.0 - smoothstep(r * 0.85, r, d);
                        c = mix(c, color, cover * alpha);
                    }
                    Shape::Band {
                        y0,
                        y1,
                        color,
                        alpha,
                    } => {
                        if v >= y0 && v < y1 {
                            c = mix(c, color, alpha);
                        }
                    }
                    Shape::Ridge {
                        base,
                        amp,
                        f1,
                        f2,
                        phase,
                        color,
                    } => {
                        let line = base
                            - amp
                                * (0.7 * (u * f1 + phase).sin()
                                    + 0.3 * (u * f2 + phase * 2.0).sin());
                        if v > line {
                            c = mix(c, color, 0.85);
                        }
                    }
                    Shape::Stripes {
                        period,
                        width: stripe,
                        angle,
                        color,
                        alpha,
                    } => {
                        let (s, k) = angle.sin_cos();
                        let along = (u * w * k + v * h * s) / short / period;
                        if along.rem_euclid(1.0) < stripe {
                            c = mix(c, color, alpha);
                        }
                    }
                }
            }
            if scene.vignette > 0.0 {
                let d = ((u - 0.5) * 2.0).hypot((v - 0.5) * 2.0) / std::f64::consts::SQRT_2;
                c = mix(c, [0.0; 3], d * d * scene.vignette);
            }
            let n = grain(x, y, art.seed) * grain_amount;
            for channel in c {
                out.push(((channel + n) * 255.0).round().clamp(0.0, 255.0) as u8);
            }
        }
    }
    if art.kind == ArtKind::Cover {
        stamp_title(&mut out, width, height, &art.title, scene.top);
    }
    out
}

/// The title in the cover's lower part, as box art carries one: the pixel font, as wide as fits.
fn stamp_title(pixels: &mut [u8], width: u32, height: u32, title: &str, tint: [f64; 3]) {
    let words: Vec<&str> = title.split_whitespace().collect();
    if words.is_empty() {
        return;
    }
    // Up to three lines, words kept whole.
    let mut lines: Vec<String> = Vec::new();
    let per_line = words.len().div_ceil(3).max(1);
    for chunk in words.chunks(per_line) {
        lines.push(chunk.join(" "));
    }
    let widest = lines
        .iter()
        .map(|line| wordmark_cells(line).0)
        .max()
        .unwrap_or(1)
        .max(1);
    let dot = ((width * 8 / 10) / widest).clamp(1, width / 40 + 2);
    let line_h = 9 * dot;
    let total_h = line_h * lines.len() as u32;
    let mut top = height.saturating_sub(total_h + height / 12);
    let ink = mix(tint, [1.0; 3], 0.85).map(|c| (c * 255.0) as u8);
    for line in &lines {
        let line_w = wordmark_cells(line).0 * dot;
        let left = width.saturating_sub(line_w) / 2;
        plot_text(line, left, top, dot, |x, y| {
            if x < width && y < height {
                let at = ((y * width + x) * 3) as usize;
                pixels[at..at + 3].copy_from_slice(&ink);
            }
        });
        top += line_h;
    }
}

/// A logo's font pixel and margin, in image pixels.
const LOGO_DOT: u32 = 10;
const LOGO_PAD: u32 = 24;

/// A wordmark's size in font cells: a letter 5 plus 1 of spacing, a space 3; 7 rows.
fn wordmark_cells(text: &str) -> (u32, u32) {
    let cols: u32 = text.chars().map(|c| if c == ' ' { 3 } else { 6 }).sum();
    (cols.saturating_sub(1).max(1), 7)
}

/// Call `plot` for every lit image pixel of `text` drawn at `dot` px per font cell.
fn plot_text(text: &str, left: u32, top: u32, dot: u32, mut plot: impl FnMut(u32, u32)) {
    let mut x0 = left;
    for c in text.chars() {
        if let Some(rows) = glyph(c) {
            for (row, bits) in (0u32..).zip(rows) {
                for col in (0..5u32).filter(|col| bits & (0x80 >> col) != 0) {
                    for dy in 0..dot {
                        for dx in 0..dot {
                            plot(x0 + col * dot + dx, top + row * dot + dy);
                        }
                    }
                }
            }
            x0 += 6 * dot;
        } else {
            x0 += 3 * dot;
        }
    }
}

fn glyph(c: char) -> Option<[u8; 7]> {
    let c = c.to_ascii_uppercase();
    if c.is_ascii_uppercase() {
        Some(crate::artwork::FONT[usize::from(c as u8 - b'A')])
    } else if c.is_ascii_digit() {
        Some(DIGITS[usize::from(c as u8 - b'0')])
    } else {
        None
    }
}

/// 0-9 in the same 5×7 font.
const DIGITS: [[u8; 7]; 10] = [
    [0x70, 0x88, 0x98, 0xA8, 0xC8, 0x88, 0x70],
    [0x20, 0x60, 0x20, 0x20, 0x20, 0x20, 0x70],
    [0x70, 0x88, 0x08, 0x10, 0x20, 0x40, 0xF8],
    [0xF8, 0x10, 0x20, 0x10, 0x08, 0x88, 0x70],
    [0x10, 0x30, 0x50, 0x90, 0xF8, 0x10, 0x10],
    [0xF8, 0x80, 0xF0, 0x08, 0x08, 0x88, 0x70],
    [0x30, 0x40, 0x80, 0xF0, 0x88, 0x88, 0x70],
    [0xF8, 0x08, 0x10, 0x20, 0x40, 0x40, 0x40],
    [0x70, 0x88, 0x88, 0x70, 0x88, 0x88, 0x70],
    [0x70, 0x88, 0x88, 0x78, 0x08, 0x10, 0x60],
];

/// The wordmark on a transparent ground, in a pale tint with a darker drop shadow, scaled to the
/// size asked for.
fn draw_logo(art: &GenArt, width: u32, height: u32) -> Vec<u8> {
    let (full_w, _) = original_size(art);
    let scale = f64::from(width) / f64::from(full_w);
    let dot = ((f64::from(LOGO_DOT) * scale).round() as u32).max(1);
    let pad = (f64::from(LOGO_PAD) * scale).round() as u32;
    let mut rng = Rng::new(art.seed);
    let hue = rng.range(0.0, 360.0);
    let ink = hsv(hue, rng.range(0.05, 0.4), 1.0).map(|c| (c * 255.0) as u8);
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    let mut put = |x: u32, y: u32, rgb: [u8; 3], a: u8| {
        if x < width && y < height {
            let at = ((y * width + x) * 4) as usize;
            if pixels[at + 3] < a || a == 255 {
                pixels[at..at + 3].copy_from_slice(&rgb);
                pixels[at + 3] = a;
            }
        }
    };
    let shadow = (dot / 3).max(1);
    plot_text(&art.title, pad + shadow, pad + shadow, dot, |x, y| {
        put(x, y, [0, 0, 0], 140)
    });
    plot_text(&art.title, pad, pad, dot, |x, y| put(x, y, ink, 255));
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    fn art(kind: ArtKind, format: Format) -> GenArt {
        GenArt {
            kind,
            format,
            seed: 42,
            title: "LANTERN 7".into(),
        }
    }

    #[test]
    fn scaled_sizes_follow_the_contract() {
        assert_eq!(scaled_size((600, 900), 560), Some((560, 840)));
        assert_eq!(scaled_size((600, 900), 320), Some((320, 480)));
        // A hero is no taller than 1.5 × 560: the original.
        assert_eq!(scaled_size((1920, 620), 560), None);
        assert_eq!(scaled_size((1920, 620), 320), Some((1487, 480)));
        assert_eq!(scaled_size((256, 256), 96), Some((144, 144)));
        assert_eq!(scaled_size((96, 96), 96), None);
    }

    #[test]
    fn drawing_is_deterministic_and_every_format_decodes() {
        for format in [Format::Jpeg, Format::Png, Format::Webp] {
            let icon = art(ArtKind::Icon, format);
            let bytes = render_original(&icon);
            assert_eq!(bytes, render_original(&icon));
            let decoded = image::load_from_memory(&bytes).expect("decodes");
            assert_eq!((decoded.width(), decoded.height()), (256, 256));
        }
        let logo = art(ArtKind::Logo, Format::Png);
        let decoded = image::load_from_memory(&render_original(&logo)).unwrap();
        assert!(decoded.color().has_alpha());
    }
}
