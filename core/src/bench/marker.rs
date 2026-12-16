//! The `quasar-benchapp` per-frame marker: decode, and (for tests and the fake engine) encode.
//!
//! A port of the reference decoder the web client bundles (`web/src/bench/marker_decode.js` in
//! quasar, vendored from quasar-benchgame `tools/marker_decode.js` at 9329b1d; format version 1,
//! quasar-benchgame `docs/marker-spec.md`). It must stay bit-compatible with that decoder, so it is
//! a line-by-line port rather than a re-design: the same grid, sync row, coarse search, refine
//! radii, sampling radii, thresholds and CRC. Where JavaScript's `Math.round` rounds a half up,
//! [`js_round`] does the same.
//!
//! The layout: a 30 × 19 cell canvas; columns 0..22 hold the data block (a white border, a 20-cell
//! sync row at row 1, then 76 two-bit symbols as 2 × 2 cell patterns in rows 2..17), and columns
//! 24..28 a heartbeat patch (rows 2..6, lit on even frames) and an input-pulse patch (rows 9..13,
//! lit while the app echoes input). The payload is 19 bytes: `frame_index` (u32), `host_time_ms`
//! (u48, the app's `CLOCK_REALTIME` before render), `scene_id`, `load_level`, `event_flags`,
//! `render_w`, `render_h` (u16 each), then a CRC-16/CCITT-FALSE over the 17 bytes before it, all
//! big-endian.
//!
//! The decoder reads luma only ([`LumaImage`]): a decoded NV12 frame's Y plane is used as it is,
//! and an RGBA image is converted with the reference's own integer weights ([`LumaImage::from_rgba`]).

pub const GRID_W: usize = 30;
pub const GRID_H: usize = 19;
pub const MAIN_W: usize = 22;
pub const SYNC: [u8; 20] = [1, 0, 1, 1, 0, 0, 1, 0, 1, 1, 1, 0, 0, 0, 1, 0, 1, 0, 0, 1];
const PATTERNS: [[u8; 4]; 4] = [[0, 0, 0, 0], [0, 1, 1, 0], [1, 0, 0, 1], [1, 1, 1, 1]];
const CELLS: usize = GRID_W * GRID_H;

/// `event_flags` bit 0: the app's input-echo pulse is lit.
pub const FLAG_INPUT_ECHO: u8 = 0x01;
/// `event_flags` bit 1: the scene changed on this frame.
pub const FLAG_SCENE_CHANGE: u8 = 0x02;
/// `event_flags` bit 2: the render size changed on this frame.
pub const FLAG_RESOLUTION_CHANGE: u8 = 0x04;
/// `event_flags` bit 3: a labelled mark pulse is lit.
pub const FLAG_MARK: u8 = 0x08;

/// An 8-bit luma image, rows `stride` bytes apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LumaImage {
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub data: Vec<u8>,
}

impl LumaImage {
    /// A tightly packed image.
    pub fn new(width: usize, height: usize, data: Vec<u8>) -> Option<Self> {
        (data.len() >= width * height).then_some(LumaImage {
            width,
            height,
            stride: width,
            data,
        })
    }

    /// Rows `stride` bytes apart (a plane with padded rows, as Core Video lays one out).
    pub fn with_stride(width: usize, height: usize, stride: usize, data: Vec<u8>) -> Option<Self> {
        let enough = height == 0 || data.len() >= stride * (height - 1) + width;
        (stride >= width && enough).then_some(LumaImage {
            width,
            height,
            stride,
            data,
        })
    }

    /// From RGBA, with the reference decoder's weights (`(77 R + 150 G + 29 B + 128) >> 8`).
    pub fn from_rgba(width: usize, height: usize, rgba: &[u8]) -> Option<Self> {
        if rgba.len() < width * height * 4 {
            return None;
        }
        let data = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .take(width * height)
            .map(|p| luma(p[0], p[1], p[2]))
            .collect();
        LumaImage::new(width, height, data)
    }

    fn at(&self, x: usize, y: usize) -> u8 {
        self.data[y * self.stride + x]
    }
}

fn luma(r: u8, g: u8, b: u8) -> u8 {
    ((77 * u32::from(r) + 150 * u32::from(g) + 29 * u32::from(b) + 128) >> 8) as u8
}

/// JavaScript's `Math.round`: halves go up.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// CRC-16/CCITT-FALSE over `bytes`.
pub fn crc16_ccitt(bytes: &[u8]) -> u16 {
    let mut crc: u16 = 0xffff;
    for byte in bytes {
        crc ^= u16::from(*byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// The marker's fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MarkerFields {
    pub frame_index: u32,
    /// The app's `CLOCK_REALTIME` in unix ms, sampled before render (48 bits on the wire).
    pub host_time_ms: u64,
    pub scene_id: u8,
    pub load_level: u8,
    pub event_flags: u8,
    pub render_w: u16,
    pub render_h: u16,
}

/// Where a marker was found, in image pixels: fed back to skip the search next frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarkerLocation {
    pub x: f64,
    pub y: f64,
    pub cell_size: f64,
}

/// A frame whose marker was found and whose CRC held.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DecodedMarker {
    pub fields: MarkerFields,
    pub crc16: u16,
    pub confidence: f64,
    pub location: MarkerLocation,
    pub heartbeat: bool,
    pub input_pulse: bool,
}

/// How to look ([`decode_marker`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct DecodeOptions {
    /// A location from an earlier decode: tried first, cheaply.
    pub location: Option<MarkerLocation>,
    /// When the location fails, return at once rather than searching the whole image.
    pub no_search_on_hint_failure: bool,
    /// Coarse-search candidates kept (default 36).
    pub max_candidates: Option<usize>,
}

struct Frame<'a> {
    image: &'a LumaImage,
    integral: Vec<f64>,
    stride: usize,
}

impl<'a> Frame<'a> {
    fn new(image: &'a LumaImage) -> Self {
        let (width, height) = (image.width, image.height);
        let stride = width + 1;
        let mut integral = vec![0.0; stride * (height + 1)];
        for y in 0..height {
            let mut row = 0.0;
            for x in 0..width {
                row += f64::from(image.at(x, y));
                integral[(y + 1) * stride + x + 1] = integral[y * stride + x + 1] + row;
            }
        }
        Frame {
            image,
            integral,
            stride,
        }
    }

    fn rect_mean(&self, xa: usize, ya: usize, xb: usize, yb: usize) -> f64 {
        let s = self.stride;
        let a = &self.integral;
        let sum = a[yb * s + xb] - a[ya * s + xb] - a[yb * s + xa] + a[ya * s + xa];
        sum / ((xb - xa) * (yb - ya)) as f64
    }
}

fn scale_candidates(width: usize, height: usize) -> Vec<f64> {
    let maximum = (width as f64 / MAIN_W as f64).min(height as f64 / GRID_H as f64);
    let mut result = Vec::new();
    if maximum < 1.5 {
        return result;
    }
    let small_limit = 48.0_f64.min(maximum.floor()) as i64;
    for value in 2..=small_limit {
        let value = value as f64;
        result.push(value);
        if value + 0.5 <= maximum {
            result.push(value + 0.5);
        }
    }
    let mut value = 50.0;
    while value <= maximum + 0.5 {
        result.push(value.min(maximum));
        value *= 1.09;
    }
    result.push(maximum);
    result.sort_by(|a, b| a.total_cmp(b));
    let mut kept: Vec<f64> = Vec::with_capacity(result.len());
    for (index, value) in result.iter().enumerate() {
        if index == 0 || (value - result[index - 1]).abs() > 0.05 {
            kept.push(*value);
        }
    }
    kept
}

#[derive(Clone)]
struct Candidate {
    score: f64,
    x: f64,
    y: f64,
    cell: f64,
}

fn retain(best: &mut Vec<Candidate>, item: Candidate, limit: usize) {
    if item.score <= 0.7 {
        return;
    }
    if best.len() < limit {
        best.push(item);
        best.sort_by(|a, b| b.score.total_cmp(&a.score));
    } else if best.last().is_some_and(|last| item.score > last.score) {
        let last = best.len() - 1;
        best[last] = item;
        best.sort_by(|a, b| b.score.total_cmp(&a.score));
    }
}

fn coarse_candidates(frame: &Frame<'_>, limit: usize) -> Vec<Candidate> {
    let image = frame.image;
    let (width, height) = (image.width, image.height);
    let mut best = Vec::new();
    for cell in scale_candidates(width, height) {
        let step = ((cell * 0.48).floor() as usize).max(1);
        let xmax = (width as f64 - MAIN_W as f64 * cell).floor();
        let ymax = (height as f64 - GRID_H as f64 * cell).floor();
        if xmax < 0.0 || ymax < 0.0 {
            continue;
        }
        let (xmax, ymax) = (xmax as usize, ymax as usize);
        let mut y = 0;
        while y <= ymax {
            let sy = (js_round(y as f64 + 1.5 * cell) as usize).min(height - 1);
            let mut x = 0;
            while x <= xmax {
                let mut values = [0.0_f64; 20];
                let (mut white_sum, mut black_sum) = (0.0, 0.0);
                for (i, value) in values.iter_mut().enumerate() {
                    let sx = (js_round(x as f64 + (i as f64 + 1.5) * cell) as usize).min(width - 1);
                    *value = f64::from(image.at(sx, sy));
                    if SYNC[i] == 1 {
                        white_sum += *value;
                    } else {
                        black_sum += *value;
                    }
                }
                let (white_mean, black_mean) = (white_sum / 10.0, black_sum / 10.0);
                if white_mean > black_mean {
                    let (mut white_var, mut black_var) = (0.0, 0.0);
                    for (i, value) in values.iter().enumerate() {
                        if SYNC[i] == 1 {
                            white_var += (value - white_mean).powi(2);
                        } else {
                            black_var += (value - black_mean).powi(2);
                        }
                    }
                    let within = (white_var / 10.0).sqrt() + (black_var / 10.0).sqrt() + 12.0;
                    retain(
                        &mut best,
                        Candidate {
                            score: (white_mean - black_mean) / within,
                            x: x as f64,
                            y: y as f64,
                            cell,
                        },
                        limit,
                    );
                }
                x += step;
            }
            y += step;
        }
    }
    best
}

fn in_bounds(width: usize, height: usize, x0: f64, y0: f64, cell: f64) -> bool {
    !(x0 < -0.25
        || y0 < -0.25
        || x0 + GRID_W as f64 * cell > width as f64 + 0.25
        || y0 + GRID_H as f64 * cell > height as f64 + 0.25)
}

/// The window `[a, b)` around `center` (the reference's `ceil(c - r)` .. `floor(c + r) + 1`,
/// clamped to the image).
fn window(center: f64, radius: f64, limit: usize) -> (usize, usize) {
    let a = (center - radius).ceil().max(0.0) as usize;
    let b = ((center + radius).floor() + 1.0).min(limit as f64).max(0.0) as usize;
    (a, b)
}

/// The full-search sampler: each cell's mean from the integral image.
fn sample_cells(frame: &Frame<'_>, x0: f64, y0: f64, cell: f64) -> Option<[f64; CELLS]> {
    let (width, height) = (frame.image.width, frame.image.height);
    if !in_bounds(width, height, x0, y0, cell) {
        return None;
    }
    let mut cells = [0.0; CELLS];
    let radius = (cell * 0.23).max(0.45);
    for row in 0..GRID_H {
        let cy = y0 + (row as f64 + 0.5) * cell;
        let (ya, yb) = window(cy, radius, height);
        for col in 0..GRID_W {
            let cx = x0 + (col as f64 + 0.5) * cell;
            let (xa, xb) = window(cx, radius, width);
            if xa >= xb || ya >= yb {
                return None;
            }
            cells[row * GRID_W + col] = frame.rect_mean(xa, ya, xb, yb);
        }
    }
    Some(cells)
}

/// The fast path for a known location: small patches read straight from the image, no integral.
fn sample_cells_direct(image: &LumaImage, x0: f64, y0: f64, cell: f64) -> Option<[f64; CELLS]> {
    if !x0.is_finite() || !y0.is_finite() || !cell.is_finite() || cell < 1.25 {
        return None;
    }
    if !in_bounds(image.width, image.height, x0, y0, cell) {
        return None;
    }
    let mut cells = [0.0; CELLS];
    let radius = (cell * 0.18).max(0.45);
    for row in 0..GRID_H {
        let cy = y0 + (row as f64 + 0.5) * cell;
        let (ya, yb) = window(cy, radius, image.height);
        for col in 0..GRID_W {
            let cx = x0 + (col as f64 + 0.5) * cell;
            let (xa, xb) = window(cx, radius, image.width);
            if xa >= xb || ya >= yb {
                return None;
            }
            let mut sum = 0u64;
            for y in ya..yb {
                for x in xa..xb {
                    sum += u64::from(image.at(x, y));
                }
            }
            cells[row * GRID_W + col] = sum as f64 / ((xb - xa) * (yb - ya)) as f64;
        }
    }
    Some(cells)
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(|a, b| a.total_cmp(b));
    let n = values.len();
    if n % 2 == 1 {
        values[n / 2]
    } else {
        (values[n / 2 - 1] + values[n / 2]) / 2.0
    }
}

struct Quality {
    quality: f64,
    black: f64,
    white: f64,
}

fn sync_quality(cells: &[f64; CELLS]) -> Quality {
    let mut whites = Vec::with_capacity(10);
    let mut blacks = Vec::with_capacity(10);
    for (i, bit) in SYNC.iter().enumerate() {
        let value = cells[GRID_W + i + 1];
        if *bit == 1 {
            whites.push(value);
        } else {
            blacks.push(value);
        }
    }
    let white = median(&mut whites);
    let black = median(&mut blacks);
    let separation = white - black;
    if separation <= 1.0 {
        return Quality {
            quality: -1.0,
            black,
            white,
        };
    }
    let mut sync_error = 0.0;
    for (i, bit) in SYNC.iter().enumerate() {
        let value = ((cells[GRID_W + i + 1] - black) / separation).clamp(0.0, 1.0);
        sync_error += (value - f64::from(*bit)).abs();
    }
    sync_error /= 20.0;
    let mut border_error = 0.0;
    let mut border_count = 0.0;
    let mut add_border = |value: f64| {
        border_error += ((white - value) / separation).clamp(0.0, 1.0);
        border_count += 1.0;
    };
    for value in cells.iter().take(MAIN_W) {
        add_border(*value);
    }
    for y in 0..GRID_H {
        add_border(cells[y * GRID_W]);
        add_border(cells[y * GRID_W + MAIN_W - 1]);
    }
    Quality {
        quality: (separation / 150.0).min(1.0) * (1.0 - sync_error)
            - 0.12 * border_error / border_count,
        black,
        white,
    }
}

struct Sampled {
    score: f64,
    x: f64,
    y: f64,
    cell: f64,
    cells: [f64; CELLS],
    black: f64,
    white: f64,
}

fn refine(frame: &Frame<'_>, candidate: &Candidate) -> Option<Sampled> {
    let mut best: Option<Sampled> = None;
    let radii = [
        candidate.cell * 0.62,
        candidate.cell * 0.25,
        candidate.cell * 0.09,
        0.35,
    ];
    for radius in radii {
        let (bx, by, bc) = best
            .as_ref()
            .map_or((candidate.x, candidate.y, candidate.cell), |b| {
                (b.x, b.y, b.cell)
            });
        let mut trial_best = best.take();
        for ds in [-radius / 20.0, 0.0, radius / 20.0] {
            let cell = bc + ds;
            if cell < 1.25 {
                continue;
            }
            for dy in [-radius, 0.0, radius] {
                for dx in [-radius, 0.0, radius] {
                    let Some(cells) = sample_cells(frame, bx + dx, by + dy, cell) else {
                        continue;
                    };
                    let q = sync_quality(&cells);
                    if trial_best.as_ref().is_none_or(|t| q.quality > t.score) {
                        trial_best = Some(Sampled {
                            score: q.quality,
                            x: bx + dx,
                            y: by + dy,
                            cell,
                            cells,
                            black: q.black,
                            white: q.white,
                        });
                    }
                }
            }
        }
        trial_best.as_ref()?;
        best = trial_best;
    }
    best
}

fn normalized(value: f64, black: f64, span: f64) -> f64 {
    ((value - black) / span).clamp(0.0, 1.0)
}

/// The payload and flags read from a sampled grid; `None` when the CRC fails.
fn decode_sampled(item: &Sampled) -> Option<(MarkerFields, u16, bool, bool, f64)> {
    let (cells, black, white) = (&item.cells, item.black, item.white);
    let span = white - black;
    if span < 18.0 {
        return None;
    }
    let mut bytes = [0u8; 19];
    let mut confidence_sum = 0.0;
    for index in 0..76 {
        let (sx, sy) = (index % 10, index / 10);
        let (x, y) = (1 + sx * 2, 2 + sy * 2);
        let observed = [
            normalized(cells[y * GRID_W + x], black, span),
            normalized(cells[y * GRID_W + x + 1], black, span),
            normalized(cells[(y + 1) * GRID_W + x], black, span),
            normalized(cells[(y + 1) * GRID_W + x + 1], black, span),
        ];
        let mut distances: Vec<(usize, f64)> = PATTERNS
            .iter()
            .enumerate()
            .map(|(symbol, pattern)| {
                let distance: f64 = pattern
                    .iter()
                    .zip(observed)
                    .map(|(p, o)| (f64::from(*p) - o).powi(2))
                    .sum();
                (symbol, distance / 4.0)
            })
            .collect();
        // A stable sort, as `Array.prototype.sort` is: ties keep the lower symbol first.
        distances.sort_by(|a, b| a.1.total_cmp(&b.1));
        let symbol = distances[0].0;
        confidence_sum += ((distances[1].1 - distances[0].1) / 0.5).clamp(0.0, 1.0);
        for k in 0..2 {
            let bit = index * 2 + k;
            bytes[bit / 8] |= (((symbol >> (1 - k)) & 1) as u8) << (7 - (bit % 8));
        }
    }
    let expected = u16::from_be_bytes([bytes[17], bytes[18]]);
    if crc16_ccitt(&bytes[..17]) != expected {
        return None;
    }
    let mut host_time = 0u64;
    for byte in &bytes[4..10] {
        host_time = host_time * 256 + u64::from(*byte);
    }
    let (mut heartbeat, mut pulse) = (0.0, 0.0);
    for y in 2..6 {
        for x in 24..28 {
            heartbeat += normalized(cells[y * GRID_W + x], black, span);
        }
    }
    for y in 9..13 {
        for x in 24..28 {
            pulse += normalized(cells[y * GRID_W + x], black, span);
        }
    }
    let fields = MarkerFields {
        frame_index: u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        host_time_ms: host_time,
        scene_id: bytes[10],
        load_level: bytes[11],
        event_flags: bytes[12],
        render_w: u16::from_be_bytes([bytes[13], bytes[14]]),
        render_h: u16::from_be_bytes([bytes[15], bytes[16]]),
    };
    Some((
        fields,
        expected,
        heartbeat / 16.0 >= 0.5,
        pulse / 16.0 >= 0.5,
        confidence_sum / 76.0,
    ))
}

fn result(item: &Sampled, decoded: (MarkerFields, u16, bool, bool, f64)) -> DecodedMarker {
    let (fields, crc16, heartbeat, input_pulse, symbol_confidence) = decoded;
    let confidence = item.score.clamp(0.0, 1.0) * 0.45 + symbol_confidence * 0.55;
    DecodedMarker {
        fields,
        crc16,
        confidence: (confidence * 1e6).round() / 1e6,
        location: MarkerLocation {
            x: item.x,
            y: item.y,
            cell_size: item.cell,
        },
        heartbeat,
        input_pulse,
    }
}

/// Find and read the marker in `image`; `None` when it is not there or its CRC fails.
pub fn decode_marker(image: &LumaImage, options: DecodeOptions) -> Option<DecodedMarker> {
    if let Some(hint) = options.location {
        if let Some(cells) = sample_cells_direct(image, hint.x, hint.y, hint.cell_size) {
            let q = sync_quality(&cells);
            let item = Sampled {
                score: q.quality,
                x: hint.x,
                y: hint.y,
                cell: hint.cell_size,
                cells,
                black: q.black,
                white: q.white,
            };
            if let Some(decoded) = decode_sampled(&item) {
                return Some(result(&item, decoded));
            }
        }
        if options.no_search_on_hint_failure {
            return None;
        }
    }
    let frame = Frame::new(image);
    let candidates = coarse_candidates(&frame, options.max_candidates.unwrap_or(36));
    let mut refined: Vec<Sampled> = candidates
        .iter()
        .filter_map(|candidate| refine(&frame, candidate))
        .collect();
    refined.sort_by(|a, b| b.score.total_cmp(&a.score));
    refined
        .iter()
        .find_map(|item| decode_sampled(item).map(|decoded| result(item, decoded)))
}

// --- encoding (tests and the fake engine) ------------------------------------------------------

/// The 19-byte payload: 17 data bytes, then the big-endian CRC.
pub fn encode_payload(fields: &MarkerFields) -> [u8; 19] {
    let mut bytes = [0u8; 19];
    bytes[0..4].copy_from_slice(&fields.frame_index.to_be_bytes());
    let host = fields.host_time_ms.to_be_bytes();
    bytes[4..10].copy_from_slice(&host[2..8]);
    bytes[10] = fields.scene_id;
    bytes[11] = fields.load_level;
    bytes[12] = fields.event_flags;
    bytes[13..15].copy_from_slice(&fields.render_w.to_be_bytes());
    bytes[15..17].copy_from_slice(&fields.render_h.to_be_bytes());
    let crc = crc16_ccitt(&bytes[..17]);
    bytes[17..19].copy_from_slice(&crc.to_be_bytes());
    bytes
}

/// The 30 × 19 cell canvas for a payload (0 black, 255 white). Written from the spec's tables, as
/// the web client's independent test encoder is, not by inverting the decoder.
pub fn marker_cells(bytes: &[u8; 19]) -> [u8; CELLS] {
    let mut cells = [255u8; CELLS];
    for y in 1..18 {
        for x in 1..21 {
            cells[y * GRID_W + x] = 0;
        }
    }
    for (x, bit) in SYNC.iter().enumerate() {
        cells[GRID_W + x + 1] = bit * 255;
    }
    for i in 0..76 {
        let mut symbol = 0usize;
        for k in 0..2 {
            let bit = i * 2 + k;
            symbol |= usize::from((bytes[bit / 8] >> (7 - (bit % 8))) & 1) << (1 - k);
        }
        let (x, y) = (1 + (i % 10) * 2, 2 + (i / 10) * 2);
        let pattern = PATTERNS[symbol];
        cells[y * GRID_W + x] = pattern[0] * 255;
        cells[y * GRID_W + x + 1] = pattern[1] * 255;
        cells[(y + 1) * GRID_W + x] = pattern[2] * 255;
        cells[(y + 1) * GRID_W + x + 1] = pattern[3] * 255;
    }
    let heartbeat = if bytes[3] & 1 == 1 { 0 } else { 255 };
    let pulse = if bytes[12] & FLAG_INPUT_ECHO == FLAG_INPUT_ECHO {
        255
    } else {
        0
    };
    for y in 2..6 {
        for x in 24..28 {
            cells[y * GRID_W + x] = heartbeat;
        }
    }
    for y in 9..13 {
        for x in 24..28 {
            cells[y * GRID_W + x] = pulse;
        }
    }
    cells
}

/// A luma frame of `width` × `height` holding the marker for `fields` at (`ox`, `oy`), `cell`
/// pixels per cell, over a checkerboard "scene" (the web test encoder's background, in luma).
pub fn synthetic_frame(
    fields: &MarkerFields,
    width: usize,
    height: usize,
    ox: usize,
    oy: usize,
    cell: usize,
) -> LumaImage {
    let mut data = vec![0u8; width * height];
    for y in 0..height {
        for x in 0..width {
            let checker = ((x >> 4) ^ (y >> 4)) & 1;
            data[y * width + x] = luma(42 + checker as u8 * 24, 84, 123 - checker as u8 * 17);
        }
    }
    let cells = marker_cells(&encode_payload(fields));
    for my in 0..GRID_H {
        for mx in 0..GRID_W {
            let value = cells[my * GRID_W + mx];
            for dy in 0..cell {
                for dx in 0..cell {
                    let (x, y) = (ox + mx * cell + dx, oy + my * cell + dy);
                    if x < width && y < height {
                        data[y * width + x] = value;
                    }
                }
            }
        }
    }
    LumaImage {
        width,
        height,
        stride: width,
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields() -> MarkerFields {
        MarkerFields {
            frame_index: 0x0102_0304,
            host_time_ms: 1_735_689_600_123,
            scene_id: 3,
            load_level: 2,
            event_flags: FLAG_INPUT_ECHO | FLAG_MARK,
            render_w: 1920,
            render_h: 1080,
        }
    }

    #[test]
    fn the_crc_is_ccitt_false() {
        // The standard check value of CRC-16/CCITT-FALSE.
        assert_eq!(crc16_ccitt(b"123456789"), 0x29b1);
    }

    #[test]
    fn the_payload_layout_is_big_endian_with_its_crc() {
        let bytes = encode_payload(&fields());
        assert_eq!(&bytes[0..4], &[1, 2, 3, 4]);
        assert_eq!(bytes[12], FLAG_INPUT_ECHO | FLAG_MARK);
        assert_eq!(&bytes[13..15], &1920u16.to_be_bytes());
        assert_eq!(
            u16::from_be_bytes([bytes[17], bytes[18]]),
            crc16_ccitt(&bytes[..17])
        );
    }

    #[test]
    fn a_synthetic_frame_decodes_by_search_and_by_its_location() {
        let image = synthetic_frame(&fields(), 320, 200, 37, 21, 6);
        let found = decode_marker(&image, DecodeOptions::default()).expect("found by search");
        assert_eq!(found.fields, fields());
        assert!(found.input_pulse, "the echo flag lights the pulse patch");
        // frame_index is even: the heartbeat patch is lit.
        assert!(found.heartbeat);
        assert!(found.confidence > 0.8, "{}", found.confidence);
        assert!(
            (found.location.x - 37.0).abs() < 1.5,
            "{:?}",
            found.location
        );
        assert!((found.location.cell_size - 6.0).abs() < 0.5);

        // The next frame, decoded from the cached location without a search.
        let next = MarkerFields {
            frame_index: 0x0102_0305,
            event_flags: 0,
            ..fields()
        };
        let image = synthetic_frame(&next, 320, 200, 37, 21, 6);
        let fast = decode_marker(
            &image,
            DecodeOptions {
                location: Some(found.location),
                no_search_on_hint_failure: true,
                ..DecodeOptions::default()
            },
        )
        .expect("decoded from the hint");
        assert_eq!(fast.fields, next);
        assert!(!fast.input_pulse);
        assert!(!fast.heartbeat, "odd frame");
    }

    #[test]
    fn no_marker_and_a_wrong_hint_decode_to_nothing() {
        let blank = LumaImage::new(320, 200, vec![90; 320 * 200]).unwrap();
        assert!(decode_marker(&blank, DecodeOptions::default()).is_none());
        let image = synthetic_frame(&fields(), 320, 200, 37, 21, 6);
        let wrong = DecodeOptions {
            location: Some(MarkerLocation {
                x: 150.0,
                y: 10.0,
                cell_size: 6.0,
            }),
            no_search_on_hint_failure: true,
            ..DecodeOptions::default()
        };
        assert!(decode_marker(&image, wrong).is_none());
        // With search allowed, a bad hint still finds it.
        let search = DecodeOptions {
            no_search_on_hint_failure: false,
            ..wrong
        };
        assert_eq!(decode_marker(&image, search).unwrap().fields, fields());
    }

    #[test]
    fn a_corrupted_cell_fails_the_crc() {
        let mut image = synthetic_frame(&fields(), 320, 200, 37, 21, 6);
        // Flip one data symbol's cells (row 2, columns 1-2) to the opposite pattern.
        for y in 21 + 2 * 6..21 + 4 * 6 {
            for x in 37 + 6..37 + 3 * 6 {
                image.data[y * 320 + x] = 255 - image.data[y * 320 + x];
            }
        }
        assert!(decode_marker(&image, DecodeOptions::default()).is_none());
    }

    #[test]
    fn a_frame_smaller_than_the_grid_decodes_to_nothing_without_panicking() {
        for (w, h) in [(0, 0), (1, 1), (21, 18), (30, 19), (44, 30)] {
            let image = LumaImage::new(w, h, vec![200; w * h]).unwrap();
            assert!(
                decode_marker(&image, DecodeOptions::default()).is_none(),
                "{w}x{h}"
            );
            let hinted = DecodeOptions {
                location: Some(MarkerLocation {
                    x: 0.0,
                    y: 0.0,
                    cell_size: 4.0,
                }),
                no_search_on_hint_failure: true,
                ..DecodeOptions::default()
            };
            assert!(decode_marker(&image, hinted).is_none(), "{w}x{h} hinted");
        }
        // The marker cut off by the frame's edge.
        let image = synthetic_frame(&fields(), 100, 60, 0, 0, 4);
        assert!(decode_marker(&image, DecodeOptions::default()).is_none());
    }

    #[test]
    fn odd_sizes_and_offsets_decode() {
        for (w, h, ox, oy, cell) in [
            (333, 201, 7, 5, 5),
            (151, 97, 1, 3, 4),
            (641, 359, 13, 11, 9),
        ] {
            let image = synthetic_frame(&fields(), w, h, ox, oy, cell);
            let found = decode_marker(&image, DecodeOptions::default())
                .unwrap_or_else(|| panic!("{w}x{h} at ({ox},{oy}) cell {cell}"));
            assert_eq!(found.fields, fields());
            let again = decode_marker(
                &image,
                DecodeOptions {
                    location: Some(found.location),
                    no_search_on_hint_failure: true,
                    ..DecodeOptions::default()
                },
            );
            assert_eq!(again.map(|m| m.fields), Some(fields()), "{w}x{h} hinted");
        }
    }

    #[test]
    fn padded_rows_are_read_by_their_stride() {
        let tight = synthetic_frame(&fields(), 257, 150, 3, 2, 6);
        let stride = 257 + 15;
        let mut data = vec![255u8; stride * 150];
        for y in 0..150 {
            data[y * stride..y * stride + 257].copy_from_slice(&tight.data[y * 257..(y + 1) * 257]);
        }
        let padded = LumaImage::with_stride(257, 150, stride, data).unwrap();
        let found = decode_marker(&padded, DecodeOptions::default()).expect("found by search");
        assert_eq!(found.fields, fields());
        let fast = decode_marker(
            &padded,
            DecodeOptions {
                location: Some(found.location),
                no_search_on_hint_failure: true,
                ..DecodeOptions::default()
            },
        );
        assert_eq!(fast.map(|m| m.fields), Some(fields()));
        assert!(
            LumaImage::with_stride(10, 2, 9, vec![0; 20]).is_none(),
            "stride < width"
        );
        assert!(
            LumaImage::with_stride(10, 2, 12, vec![0; 21]).is_none(),
            "too short"
        );
    }

    #[test]
    fn rgba_converts_with_the_reference_weights() {
        let image = LumaImage::from_rgba(1, 1, &[255, 255, 255, 255]).unwrap();
        assert_eq!(image.data, vec![255]);
        let image = LumaImage::from_rgba(1, 1, &[0, 0, 0, 255]).unwrap();
        assert_eq!(image.data, vec![0]);
        assert!(LumaImage::from_rgba(2, 2, &[0; 8]).is_none());
    }
}
