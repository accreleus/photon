//! The fake's artwork: small PNGs drawn from a seed, so the checked-in files can be regenerated
//! byte for byte (`fake-quasar-artwork`) and a test can prove they were.
//!
//! Each app slot gets some of the four crops the contract names (`AppListItem`): a 2:3 cover, a
//! wide hero, a logo with transparency (a wordmark of the app's name, as a provider's logo crop
//! is) and a square icon. A few slots deliberately lack some, so a
//! client's fallbacks (hero for a missing cover, cover for a missing hero, the gradient tile for no
//! art at all) have something to show. Files are named by the lowercase hex SHA-256 of their
//! bytes, as the real server names them.

use sha2::{Digest, Sha256};

/// One of the four crops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtKind {
    Cover,
    Hero,
    Logo,
    Icon,
}

impl ArtKind {
    /// The field of `AppListItem` this crop goes in.
    pub fn field(self) -> &'static str {
        match self {
            ArtKind::Cover => "cover_url",
            ArtKind::Hero => "hero_url",
            ArtKind::Logo => "logo_url",
            ArtKind::Icon => "icon_url",
        }
    }

    /// Width and height in pixels. The cover is 2:3, the hero about 3.1:1 (the provider's).
    pub fn size(self) -> (u32, u32) {
        match self {
            ArtKind::Cover => (120, 180),
            ArtKind::Hero => (248, 80),
            // A logo's width follows its wordmark (`wordmark_size`); the height is fixed.
            ArtKind::Logo => (0, LOGO_H),
            ArtKind::Icon => (48, 48),
        }
    }
}

const ALL: &[ArtKind] = &[ArtKind::Cover, ArtKind::Hero, ArtKind::Logo, ArtKind::Icon];

/// Every app slot with art: its slug (the key the app fixtures use) and the crops it has. Slots
/// not listed here have no art at all.
pub const SLOTS: &[(&str, &[ArtKind])] = &[
    ("rally-forever", ALL),
    ("orbital-garden", ALL),
    ("night-train", ALL),
    ("copper-knights", ALL),
    // No cover: a client shows the hero (or the gradient) in the tile.
    ("tidepool", &[ArtKind::Hero, ArtKind::Logo, ArtKind::Icon]),
    // No hero: a client shows the cover where a hero goes.
    (
        "signal-lost",
        &[ArtKind::Cover, ArtKind::Logo, ArtKind::Icon],
    ),
    ("lantern-keeper", ALL),
    ("frostline", ALL),
    ("paper-planets", ALL),
    ("hollow-bells", ALL),
    ("glass-harbor", ALL),
    // A launcher with only an icon.
    ("big-picture", &[ArtKind::Icon]),
];

/// One generated image.
#[derive(Debug, Clone)]
pub struct Art {
    pub slot: &'static str,
    pub kind: ArtKind,
    pub png: Vec<u8>,
}

impl Art {
    /// The served file name: `<sha256>.png`.
    pub fn file_name(&self) -> String {
        format!("{}.png", sha256_hex(&self.png))
    }
}

/// Lowercase hex SHA-256.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Every image, in [`SLOTS`] order.
pub fn generate() -> Vec<Art> {
    let mut out = Vec::new();
    for (index, (slot, kinds)) in SLOTS.iter().enumerate() {
        // Hues spread around the wheel by the golden angle, so neighbours differ.
        let hue = (index as f64 * 137.508) % 360.0;
        for kind in *kinds {
            let png = if *kind == ArtKind::Logo {
                wordmark(slot, hue)
            } else {
                draw(*kind, hue)
            };
            out.push(Art {
                slot,
                kind: *kind,
                png,
            });
        }
    }
    out
}

/// HSV (hue in degrees, s and v in 0..=1) to 8-bit RGB.
fn hsv(hue: f64, s: f64, v: f64) -> [u8; 3] {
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
    let to = |channel: f64| ((channel + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    [to(r), to(g), to(b)]
}

/// Six flat bands darkening downwards and a lighter diagonal stripe. Flat runs keep each file a
/// few hundred bytes.
fn draw(kind: ArtKind, hue: f64) -> Vec<u8> {
    let (width, height) = kind.size();
    let mut pixels = Vec::with_capacity((width * height) as usize * 3);
    for y in 0..height {
        let band = (y * 6 / height) as f64;
        for x in 0..width {
            let stripe = {
                let d = (x as i64 - y as i64 * width as i64 / height as i64).rem_euclid(48);
                d < 8
            };
            let rgb = if stripe {
                hsv((hue + 30.0) % 360.0, 0.35, 0.95)
            } else {
                hsv(hue, 0.65, 0.85 - band * 0.1)
            };
            pixels.extend_from_slice(&rgb);
        }
    }
    encode(width, height, false, &pixels)
}

fn encode(width: u32, height: u32, alpha: bool, pixels: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(if alpha {
            png::ColorType::Rgba
        } else {
            png::ColorType::Rgb
        });
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::High);
        let mut writer = encoder.write_header().expect("a PNG header into memory");
        writer
            .write_image_data(pixels)
            .expect("PNG data into memory");
    }
    bytes
}

/// A logo's height in pixels, the size of one font pixel in it, and the transparent margin.
const LOGO_H: u32 = 48;
const LOGO_DOT: u32 = 4;
const LOGO_PAD: u32 = 6;

/// A 5x7 pixel font for the wordmarks, A-Z: one byte per row, the high five bits.
pub(crate) const FONT: [[u8; 7]; 26] = [
    [0x70, 0x88, 0x88, 0xF8, 0x88, 0x88, 0x88], // A
    [0xF0, 0x88, 0x88, 0xF0, 0x88, 0x88, 0xF0], // B
    [0x70, 0x88, 0x80, 0x80, 0x80, 0x88, 0x70], // C
    [0xF0, 0x88, 0x88, 0x88, 0x88, 0x88, 0xF0], // D
    [0xF8, 0x80, 0x80, 0xF0, 0x80, 0x80, 0xF8], // E
    [0xF8, 0x80, 0x80, 0xF0, 0x80, 0x80, 0x80], // F
    [0x70, 0x88, 0x80, 0xB8, 0x88, 0x88, 0x78], // G
    [0x88, 0x88, 0x88, 0xF8, 0x88, 0x88, 0x88], // H
    [0x70, 0x20, 0x20, 0x20, 0x20, 0x20, 0x70], // I
    [0x38, 0x10, 0x10, 0x10, 0x10, 0x90, 0x60], // J
    [0x88, 0x90, 0xA0, 0xC0, 0xA0, 0x90, 0x88], // K
    [0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0xF8], // L
    [0x88, 0xD8, 0xA8, 0xA8, 0x88, 0x88, 0x88], // M
    [0x88, 0xC8, 0xA8, 0x98, 0x88, 0x88, 0x88], // N
    [0x70, 0x88, 0x88, 0x88, 0x88, 0x88, 0x70], // O
    [0xF0, 0x88, 0x88, 0xF0, 0x80, 0x80, 0x80], // P
    [0x70, 0x88, 0x88, 0x88, 0xA8, 0x90, 0x68], // Q
    [0xF0, 0x88, 0x88, 0xF0, 0xA0, 0x90, 0x88], // R
    [0x78, 0x80, 0x80, 0x70, 0x08, 0x08, 0xF0], // S
    [0xF8, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20], // T
    [0x88, 0x88, 0x88, 0x88, 0x88, 0x88, 0x70], // U
    [0x88, 0x88, 0x88, 0x88, 0x88, 0x50, 0x20], // V
    [0x88, 0x88, 0x88, 0xA8, 0xA8, 0xA8, 0x50], // W
    [0x88, 0x88, 0x50, 0x20, 0x50, 0x88, 0x88], // X
    [0x88, 0x88, 0x50, 0x20, 0x20, 0x20, 0x20], // Y
    [0xF8, 0x08, 0x10, 0x20, 0x40, 0x80, 0xF8], // Z
];

/// A wordmark's text: the slot's words in upper case (`rally-forever` → `RALLY FOREVER`). The
/// font has A-Z only: any other character becomes a space.
pub fn wordmark_text(slot: &str) -> String {
    slot.chars()
        .map(|c| {
            let c = c.to_ascii_uppercase();
            if c.is_ascii_uppercase() {
                c
            } else {
                ' '
            }
        })
        .collect()
}

/// Font columns a character takes: a letter 5 plus 1 of spacing, a space 3.
fn columns(c: char) -> u32 {
    if c == ' ' {
        3
    } else {
        6
    }
}

/// A logo's size in pixels for `slot`.
pub fn wordmark_size(slot: &str) -> (u32, u32) {
    // The last letter's spacing column is not drawn; an empty slot is just the margins.
    let cols = wordmark_text(slot)
        .chars()
        .map(columns)
        .sum::<u32>()
        .saturating_sub(1);
    (cols * LOGO_DOT + LOGO_PAD * 2, LOGO_H)
}

/// The app's name in a pale tint of its hue on a transparent ground, as a provider's logo crop
/// is, so a stage showing the logo still shows the name.
fn wordmark(slot: &str, hue: f64) -> Vec<u8> {
    let (width, height) = wordmark_size(slot);
    let ink = hsv(hue, 0.18, 1.0);
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    let top = (height - 7 * LOGO_DOT) / 2;
    let mut left = LOGO_PAD;
    for c in wordmark_text(slot).chars() {
        if c.is_ascii_uppercase() {
            let rows = FONT[usize::from(c as u8 - b'A')];
            for (row, bits) in (0u32..).zip(rows) {
                for col in (0..5u32).filter(|col| bits & (0x80 >> col) != 0) {
                    for dy in 0..LOGO_DOT {
                        for dx in 0..LOGO_DOT {
                            let x = left + col * LOGO_DOT + dx;
                            let y = top + row * LOGO_DOT + dy;
                            let at = ((y * width + x) * 4) as usize;
                            pixels[at..at + 3].copy_from_slice(&ink);
                            pixels[at + 3] = 255;
                        }
                    }
                }
            }
        }
        left += columns(c) * LOGO_DOT;
    }
    encode(width, height, true, &pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wordmark_takes_any_slot() {
        assert_eq!(wordmark_text("rally-forever"), "RALLY FOREVER");
        assert_eq!(wordmark_text("zone-9"), "ZONE  ");
        assert_eq!(wordmark_size(""), (LOGO_PAD * 2, LOGO_H));
        // An empty slot or one outside the font's A-Z draws without a panic.
        assert!(!wordmark("", 0.0).is_empty());
        assert!(!wordmark("zone-9", 0.0).is_empty());
    }
}
