//! The art-derived accent (`docs/spec/photon-design-language.md` §3.1): the one chromatic voice a
//! screen has belongs to its art. Computed once per decoded image, on the artwork cache's worker
//! (never the UI thread), and kept with the image.
//!
//! 1. Downsample the image to 32 × 32 (each cell the mean of a strided sample, up to 3 pixels a
//!    side: at most 9 216 pixel reads whatever the image's size) and convert each cell to OKLCH.
//! 2. Drop pixels with chroma below 0.04 or lightness outside 0.25–0.90.
//! 3. Histogram the hue into 12 buckets, weighted by chroma; take the top bucket's mean hue and
//!    mean chroma.
//! 4. `beam` = oklch(0.76, clamp(C, 0.10, 0.16), h) on dark, oklch(0.50, clamp(C, 0.12, 0.19), h)
//!    on light; `glow` = oklch(0.60, clamp(C, 0.12, 0.20), h).
//! 5. If fewer than 8 % of the pixels survive step 2, there is no accent: the shell uses its
//!    brand fallback.
//!
//! Colours are returned as packed sRGB `0xRRGGBBAA`, gamut-clipped, the form the shells' design
//! tokens use.

/// The grid an image is reduced to before its hue is read.
const GRID: u32 = 32;
const MIN_CHROMA: f32 = 0.04;
const MIN_L: f32 = 0.25;
const MAX_L: f32 = 0.90;
const BUCKETS: usize = 12;
/// What the stride along each axis of a grid cell is made from: a cell is read at every
/// `cell / SAMPLES`th pixel. That is this many samples, or one more where the cell does not divide
/// evenly, so at most (32 × 3)² = 9 216 pixels are read, whatever the image's size.
const SAMPLES: u32 = 2;
/// The share of the grid that must survive the filter.
const MIN_SURVIVING: f32 = 0.08;

#[cfg(test)]
thread_local! {
    /// Pixels that [`ArtAccent::extract`] read on this thread.
    static PIXELS_READ: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// A colour in OKLCH: lightness 0–1, chroma, hue in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Oklch {
    pub l: f32,
    pub c: f32,
    pub h: f32,
}

impl Oklch {
    /// Packed, gamma-encoded sRGB with `alpha` (0–1), gamut-clipped per channel.
    pub fn to_rgba(self, alpha: f32) -> u32 {
        let (a, b) = (
            self.c * self.h.to_radians().cos(),
            self.c * self.h.to_radians().sin(),
        );
        let l_ = self.l + 0.396_337_78 * a + 0.215_803_76 * b;
        let m_ = self.l - 0.105_561_35 * a - 0.063_854_17 * b;
        let s_ = self.l - 0.089_484_18 * a - 1.291_485_5 * b;
        let (l3, m3, s3) = (l_.powi(3), m_.powi(3), s_.powi(3));
        let linear = [
            4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_93 * s3,
            -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_4 * s3,
            -0.004_196_086 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3,
        ];
        let encode = |x: f32| {
            let x = x.clamp(0.0, 1.0);
            let v = if x <= 0.003_130_8 {
                12.92 * x
            } else {
                1.055 * x.powf(1.0 / 2.4) - 0.055
            };
            (v.clamp(0.0, 1.0) * 255.0).round() as u32
        };
        encode(linear[0]) << 24
            | encode(linear[1]) << 16
            | encode(linear[2]) << 8
            | (alpha.clamp(0.0, 1.0) * 255.0).round() as u32
    }

    /// An sRGB pixel (8 bits per channel) in OKLCH.
    pub fn from_srgb(r: u8, g: u8, b: u8) -> Oklch {
        let decode = |c: u8| {
            let c = f32::from(c) / 255.0;
            if c <= 0.040_45 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let (r, g, b) = (decode(r), decode(g), decode(b));
        let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
        let ok_l = 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s;
        let ok_a = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
        let ok_b = 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s;
        let c = ok_a.hypot(ok_b);
        let h = ok_b.atan2(ok_a).to_degrees().rem_euclid(360.0);
        Oklch { l: ok_l, c, h }
    }
}

/// Which theme a beam is drawn on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Dark,
    Light,
}

/// An image's accent: the hue and chroma its colour roles are built from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ArtAccent {
    /// Degrees, 0–360.
    pub hue: f32,
    /// The top hue bucket's mean chroma, before each role clamps it.
    pub chroma: f32,
}

impl ArtAccent {
    /// The beam (ring, underline, track, edge): light enough to read at 3:1 on the theme's canvas.
    pub fn beam(&self, theme: Theme) -> Oklch {
        match theme {
            Theme::Dark => Oklch {
                l: 0.76,
                c: self.chroma.clamp(0.10, 0.16),
                h: self.hue,
            },
            Theme::Light => Oklch {
                l: 0.50,
                c: self.chroma.clamp(0.12, 0.19),
                h: self.hue,
            },
        }
    }

    /// The room's glow (drawn at alpha .11 by the shell).
    pub fn glow(&self) -> Oklch {
        Oklch {
            l: 0.60,
            c: self.chroma.clamp(0.12, 0.20),
            h: self.hue,
        }
    }

    /// The accent of a straight-RGBA image `width` × `height`, or `None` when too little of it is
    /// colourful enough to speak for it (the brand fallback then applies).
    pub fn extract(width: u32, height: u32, rgba: &[u8]) -> Option<ArtAccent> {
        let needed = u64::from(width) * u64::from(height) * 4;
        if width == 0 || height == 0 || (rgba.len() as u64) < needed {
            return None;
        }
        let mut weight = [0.0_f32; BUCKETS];
        let mut chroma = [0.0_f32; BUCKETS];
        // Circular mean per bucket: sum of chroma-weighted unit vectors.
        let mut vector = [(0.0_f32, 0.0_f32); BUCKETS];
        let (gw, gh) = (GRID.min(width), GRID.min(height));
        let mut surviving = 0u32;
        for gy in 0..gh {
            let (y0, y1) = (
                gy * height / gh,
                ((gy + 1) * height / gh).max(gy * height / gh + 1),
            );
            for gx in 0..gw {
                let (x0, x1) = (
                    gx * width / gw,
                    ((gx + 1) * width / gw).max(gx * width / gw + 1),
                );
                // A strided sample of the cell (`SAMPLES`), not every pixel: a 2240 pt-wide hero
                // at 2x is millions of pixels, and the hue of a 32 × 32 grid does not need them
                // all.
                let (step_x, step_y) = (((x1 - x0) / SAMPLES).max(1), ((y1 - y0) / SAMPLES).max(1));
                let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
                for y in (y0..y1).step_by(step_y as usize) {
                    for x in (x0..x1).step_by(step_x as usize) {
                        let i = ((u64::from(y) * u64::from(width) + u64::from(x)) * 4) as usize;
                        r += u32::from(rgba[i]);
                        g += u32::from(rgba[i + 1]);
                        b += u32::from(rgba[i + 2]);
                        n += 1;
                        #[cfg(test)]
                        PIXELS_READ.with(|read| read.set(read.get() + 1));
                    }
                }
                let avg = |sum: u32| (sum / n.max(1)) as u8;
                let px = Oklch::from_srgb(avg(r), avg(g), avg(b));
                if px.c < MIN_CHROMA || px.l < MIN_L || px.l > MAX_L {
                    continue;
                }
                surviving += 1;
                let bucket = ((px.h / 360.0 * BUCKETS as f32) as usize).min(BUCKETS - 1);
                weight[bucket] += px.c;
                chroma[bucket] += px.c * px.c;
                let rad = px.h.to_radians();
                vector[bucket].0 += px.c * rad.cos();
                vector[bucket].1 += px.c * rad.sin();
            }
        }
        if (surviving as f32) < MIN_SURVIVING * (gw * gh) as f32 {
            return None;
        }
        let top = (0..BUCKETS).max_by(|&a, &b| weight[a].total_cmp(&weight[b]))?;
        let (x, y) = vector[top];
        Some(ArtAccent {
            hue: y.atan2(x).to_degrees().rem_euclid(360.0),
            // Chroma-weighted mean chroma of the bucket.
            chroma: chroma[top] / weight[top],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
        (0..width * height)
            .flat_map(|_| [rgb[0], rgb[1], rgb[2], 255])
            .collect()
    }

    #[test]
    fn a_colourful_image_gives_its_hue() {
        // A saturated orange: OKLCH hue about 55°.
        let accent = ArtAccent::extract(64, 96, &solid(64, 96, [230, 120, 30])).expect("accent");
        assert!((accent.hue - 55.0).abs() < 8.0, "{accent:?}");
        assert!(accent.chroma > 0.1);
        let blue = ArtAccent::extract(40, 40, &solid(40, 40, [40, 90, 220])).expect("accent");
        assert!((blue.hue - 264.0).abs() < 8.0, "{blue:?}");
    }

    #[test]
    fn grey_dark_or_washed_out_art_has_no_accent() {
        assert_eq!(
            ArtAccent::extract(32, 32, &solid(32, 32, [128, 128, 128])),
            None
        );
        assert_eq!(
            ArtAccent::extract(32, 32, &solid(32, 32, [10, 5, 30])),
            None
        );
        assert_eq!(
            ArtAccent::extract(32, 32, &solid(32, 32, [250, 245, 255])),
            None
        );
        assert_eq!(ArtAccent::extract(0, 0, &[]), None);
        assert_eq!(ArtAccent::extract(4, 4, &[0; 8]), None);
    }

    #[test]
    fn the_top_bucket_wins_and_a_small_patch_is_not_enough() {
        // 3/4 grey, 1/4 green: the green survives (25 % > 8 %) and speaks for the image.
        let mut image = solid(32, 32, [128, 128, 128]);
        for pixel in image.as_chunks_mut::<4>().0.iter_mut().take(32 * 8) {
            pixel.copy_from_slice(&[40, 180, 60, 255]);
        }
        let accent = ArtAccent::extract(32, 32, &image).expect("accent");
        assert!((accent.hue - 145.0).abs() < 10.0, "{accent:?}");
        // 2 rows of 32 (6 %): too little.
        let mut image = solid(32, 32, [128, 128, 128]);
        for pixel in image.as_chunks_mut::<4>().0.iter_mut().take(32 * 2) {
            pixel.copy_from_slice(&[40, 180, 60, 255]);
        }
        assert_eq!(ArtAccent::extract(32, 32, &image), None);
    }

    #[test]
    fn a_large_image_is_sampled_not_read_whole() {
        // 2240 × 1400 (a hero at 2x): the strided sample still finds the hue, from at least two
        // and at most three pixels a side of each cell, out of more than three million.
        let image = solid(2240, 1400, [40, 90, 220]);
        let before = PIXELS_READ.with(std::cell::Cell::get);
        let accent = ArtAccent::extract(2240, 1400, &image).expect("accent");
        assert!((accent.hue - 264.0).abs() < 8.0, "{accent:?}");
        let read = PIXELS_READ.with(std::cell::Cell::get) - before;
        let a_side = |samples: u32| (GRID * samples).pow(2);
        assert!(
            (a_side(SAMPLES)..=a_side(SAMPLES + 1)).contains(&read),
            "{read} pixels read"
        );
        // A size that does not fit u32 arithmetic is refused, not wrapped.
        assert_eq!(ArtAccent::extract(70_000, 70_000, &image), None);
    }

    #[test]
    fn roles_clamp_chroma_and_set_lightness() {
        let dull = ArtAccent {
            hue: 200.0,
            chroma: 0.05,
        };
        assert_eq!(dull.beam(Theme::Dark).c, 0.10);
        assert_eq!(dull.beam(Theme::Light).c, 0.12);
        assert_eq!(dull.glow().c, 0.12);
        let vivid = ArtAccent {
            hue: 200.0,
            chroma: 0.3,
        };
        assert_eq!(
            vivid.beam(Theme::Dark),
            Oklch {
                l: 0.76,
                c: 0.16,
                h: 200.0
            }
        );
        assert_eq!(vivid.beam(Theme::Light).l, 0.50);
        assert_eq!(vivid.glow().c, 0.20);
    }

    #[test]
    fn oklch_round_trips_through_srgb() {
        for rgb in [
            [230u8, 120, 30],
            [40, 90, 220],
            [12, 200, 150],
            [255, 255, 255],
        ] {
            let packed = Oklch::from_srgb(rgb[0], rgb[1], rgb[2]).to_rgba(1.0);
            let back = [
                (packed >> 24) as u8,
                (packed >> 16) as u8,
                (packed >> 8) as u8,
            ];
            for (a, b) in rgb.iter().zip(back) {
                assert!(a.abs_diff(b) <= 1, "{rgb:?} -> {back:?}");
            }
        }
    }
}
