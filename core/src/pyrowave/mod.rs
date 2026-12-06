//! PyroWave bitstream v1 on the client: the headers, the block layout, and a frame's GPU upload
//! (`protocol/codec-pyrowave.md`; the bitstream spec is upstream `Themaister/pyrowave` at
//! `7fe0e266`, `bitstream/bitstream.md`).
//!
//! This half is pure and platform-neutral: it turns packets into the two arrays a GPU decoder
//! consumes, a per-block-index offset table and the accepted blocks' words. The macOS decoder
//! (`metal`) runs the dequantisation and the inverse wavelet transform on them.
//!
//! Every block a hostile sender can shape is checked here before it reaches the GPU: a block is
//! accepted only when the bytes its own header and code words say it needs fit inside its
//! `payload_words`, so the GPU never reads past the block that holds them. The upload is padded
//! so even a sign read at the very end stays inside the buffer.

#[cfg(all(target_os = "macos", feature = "gstreamer-macos"))]
pub mod metal;

/// Wavelet decomposition levels (bitstream spec "Wavelet transform").
pub const LEVELS: usize = 5;
/// Bands per level: LL, HL, LH, HH. Only the last level sends its LL.
pub const BANDS: usize = 4;
/// Offset-table value: no received datagram covers the block, so it was all zero.
pub const BLOCK_ZERO: u32 = 0xffff_ffff;
/// Offset-table value: the block is lost. The decoder keeps that index's previous coefficients
/// (`codec-pyrowave.md` §Loss: block concealment).
pub const BLOCK_LOST: u32 = 0xffff_fffe;
/// Zero words after the last block. A lane reads the word holding its first sign bit and the
/// next one; a block's signs span at most 1024 bits (32 words), so 34 words keep every read
/// inside the buffer even for a block whose sign bits were cut short.
pub const PAYLOAD_PAD_WORDS: usize = 34;

/// Why a frame or configuration was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PyroWaveError {
    #[error("bad header: {0}")]
    BadHeader(String),
    #[error("bad frame: {0}")]
    BadFrame(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("gpu: {0}")]
    Gpu(String),
}

/// The picture fields of a `BitstreamSequenceHeader` (the SOF, or the one inside `PWV1Header`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SequenceHeader {
    pub width: u32,
    pub height: u32,
    /// `chroma_resolution == 0`: 4:2:0. Quasar sends only this; 4:4:4 is refused.
    pub chroma_420: bool,
    /// `ycbcr_range == 0`.
    pub full_range: bool,
    pub color_primaries: u8,
    pub transfer_function: u8,
    pub ycbcr_transform: u8,
    pub chroma_siting: u8,
}

impl SequenceHeader {
    /// From the two little-endian words of a `BitstreamSequenceHeader`.
    pub fn from_words(w0: u32, w1: u32) -> Result<Self, PyroWaveError> {
        let width = (w0 & 0x3fff) + 1;
        let height = ((w0 >> 14) & 0x3fff) + 1;
        let chroma_420 = (w1 >> 26) & 1 == 0;
        if !chroma_420 {
            return Err(PyroWaveError::Unsupported("4:4:4 chroma".into()));
        }
        if !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return Err(PyroWaveError::BadHeader(format!(
                "a 4:2:0 picture must be even, got {width}x{height}"
            )));
        }
        Ok(SequenceHeader {
            width,
            height,
            chroma_420,
            full_range: (w1 >> 30) & 1 == 0,
            color_primaries: ((w1 >> 27) & 1) as u8,
            transfer_function: ((w1 >> 28) & 1) as u8,
            ycbcr_transform: ((w1 >> 29) & 1) as u8,
            chroma_siting: ((w1 >> 31) & 1) as u8,
        })
    }

    /// From the 24-byte `PWV1Header` (`hello_ack.video.description_b64`, or a `.pwv1` file).
    pub fn from_pwv1(bytes: &[u8]) -> Result<Self, PyroWaveError> {
        if bytes.len() < 24 {
            return Err(PyroWaveError::BadHeader(
                "PWV1 header shorter than 24 bytes".into(),
            ));
        }
        if &bytes[0..4] != b"PWV1" {
            return Err(PyroWaveError::BadHeader("no PWV1 magic".into()));
        }
        if bytes[21] != 1 {
            return Err(PyroWaveError::BadHeader(format!(
                "header_version {}",
                bytes[21]
            )));
        }
        Self::from_words(word(bytes, 4), word(bytes, 8))
    }
}

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// One sub-band of one component at one level, as the decoder stores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Band {
    pub component: usize,
    pub level: usize,
    /// 0 LL, 1 HL, 2 LH, 3 HH.
    pub band: usize,
    pub width: u32,
    pub height: u32,
    /// First block index of this band (bitstream spec "Block index ordering").
    pub first_block: u32,
    pub blocks_x: u32,
    pub blocks_y: u32,
}

/// Where every block index of a configuration lands, and how big every band is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    pub aligned_width: u32,
    pub aligned_height: u32,
    /// Bands in block-index order.
    pub bands: Vec<Band>,
    /// `N`: block indices in a frame.
    pub total_blocks: u32,
}

impl Layout {
    /// The 4:2:0 layout of a `width` × `height` picture.
    pub fn new(width: u32, height: u32) -> Result<Self, PyroWaveError> {
        if width == 0 || height == 0 || width > 1 << 14 || height > 1 << 14 {
            return Err(PyroWaveError::BadHeader(format!("size {width}x{height}")));
        }
        let align = 1u32 << LEVELS;
        let min = 4u32 << LEVELS;
        let aligned_width = width.div_ceil(align).saturating_mul(align).max(min);
        let aligned_height = height.div_ceil(align).saturating_mul(align).max(min);
        let mut bands = Vec::new();
        let mut index = 0u32;
        for level in (0..LEVELS).rev() {
            for component in 0..3 {
                if level == 0 && component != 0 {
                    continue;
                }
                let first = if level == LEVELS - 1 { 0 } else { 1 };
                for band in first..BANDS {
                    let w = aligned_width >> (level + 1);
                    let h = aligned_height >> (level + 1);
                    let blocks_x = w.div_ceil(32);
                    let blocks_y = h.div_ceil(32);
                    bands.push(Band {
                        component,
                        level,
                        band,
                        width: w,
                        height: h,
                        first_block: index,
                        blocks_x,
                        blocks_y,
                    });
                    index += blocks_x * blocks_y;
                }
            }
        }
        Ok(Layout {
            width,
            height,
            aligned_width,
            aligned_height,
            bands,
            total_blocks: index,
        })
    }

    /// The band holding `block_index`, and the block's position inside it.
    pub fn locate(&self, block_index: u32) -> Option<(usize, u32, u32)> {
        let i = self
            .bands
            .partition_point(|b| b.first_block <= block_index)
            .checked_sub(1)?;
        let b = &self.bands[i];
        let local = block_index - b.first_block;
        (local < b.blocks_x * b.blocks_y).then(|| (i, local % b.blocks_x, local / b.blocks_x))
    }
}

/// One frame for the GPU: `offsets[i]` is block `i`'s first word in `payload`, [`BLOCK_ZERO`] or
/// [`BLOCK_LOST`]; `payload` holds each accepted block once, then [`PAYLOAD_PAD_WORDS`] zeros.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FrameUpload {
    pub offsets: Vec<u32>,
    pub payload: Vec<u32>,
    pub received: u32,
    pub zero: u32,
    pub lost: u32,
}

/// The largest quantiser exponent a block may carry (`q_code >> 3`).
pub const MAX_Q_EXPONENT: u8 = 24;

/// The bytes a block needs by its own header: 8 bytes of header; a u16 code word and a byte of
/// plane count and scale per set ballot bit; each 4x2 subblock's magnitude planes; then one sign
/// bit per nonzero magnitude of an 8x8 block whose code word is not zero. `None` when the
/// magnitude planes alone overrun `block`.
pub fn block_bytes(block: &[u8]) -> Option<usize> {
    let size = block.len();
    if size < 8 {
        return None;
    }
    let ballot = u16::from_le_bytes([block[0], block[1]]);
    let set = ballot.count_ones() as usize;
    let mut at = 8 + 3 * set;
    if at > size {
        return None;
    }
    let mut signs = 0usize;
    for i in 0..set {
        let cw = u16::from_le_bytes([block[8 + 2 * i], block[9 + 2 * i]]);
        let q = (block[8 + 2 * set + i] & 0xf) as usize;
        for sub in 0..8 {
            let planes = q + ((cw >> (2 * sub)) & 3) as usize;
            if at + planes > size {
                return None;
            }
            let any = block[at..at + planes].iter().fold(0u8, |a, b| a | b);
            if cw != 0 {
                signs += any.count_ones() as usize;
            }
            at += planes;
        }
    }
    Some(at + signs.div_ceil(8))
}

/// Builds a frame's [`FrameUpload`] from buffers of whole packets.
///
/// `covered[i]` is true when a received datagram covers block index `i` (`codec-pyrowave.md`
/// §Coverage); without a coverage map every index counts as covered. A block that arrived and
/// holds what its header claims is received; a covered index without one is zero; anything else,
/// a block refused as short included, is lost.
#[derive(Debug, Clone)]
pub struct UploadBuilder {
    width: u32,
    height: u32,
    total_blocks: u32,
    offsets: Vec<u32>,
    short: Vec<bool>,
    payload: Vec<u32>,
    received: u32,
}

impl UploadBuilder {
    pub fn new(layout: &Layout) -> Self {
        let n = layout.total_blocks as usize;
        UploadBuilder {
            width: layout.width,
            height: layout.height,
            total_blocks: layout.total_blocks,
            offsets: vec![BLOCK_LOST; n],
            short: vec![false; n],
            payload: Vec::new(),
            received: 0,
        }
    }

    /// Adds a buffer of whole packets (a datagram's, a rejoined oversized block, a whole frame).
    /// A SOF is checked against the configuration and skipped. A duplicate block is ignored.
    pub fn push_packets(&mut self, packets: &[u8]) -> Result<(), PyroWaveError> {
        if !packets.len().is_multiple_of(4) {
            return Err(PyroWaveError::BadFrame(
                "packets are not whole words".into(),
            ));
        }
        let mut at = 0;
        while at < packets.len() {
            if packets.len() - at < 8 {
                return Err(PyroWaveError::BadFrame(format!(
                    "a truncated packet at byte {at}"
                )));
            }
            let w0 = word(packets, at);
            if w0 >> 31 != 0 {
                let w1 = word(packets, at + 4);
                if (w1 >> 24) & 3 != 0 {
                    return Err(PyroWaveError::BadFrame("an unknown extended packet".into()));
                }
                let sof = SequenceHeader::from_words(w0, w1)?;
                if sof.width != self.width || sof.height != self.height {
                    return Err(PyroWaveError::BadFrame(format!(
                        "the frame is {}x{}, the configuration {}x{}",
                        sof.width, sof.height, self.width, self.height
                    )));
                }
                at += 8;
                continue;
            }
            let words = ((w0 >> 16) & 0xfff) as usize;
            if words < 2 || at + words * 4 > packets.len() {
                return Err(PyroWaveError::BadFrame(format!("a bad block at byte {at}")));
            }
            let index = word(packets, at + 4) >> 8;
            if index >= self.total_blocks {
                return Err(PyroWaveError::BadFrame(format!(
                    "block index {index} outside [0, {})",
                    self.total_blocks
                )));
            }
            let block = &packets[at..at + words * 4];
            self.push_block(index as usize, block);
            at += words * 4;
        }
        Ok(())
    }

    fn push_block(&mut self, index: usize, block: &[u8]) {
        if self.offsets[index] != BLOCK_LOST || self.short[index] {
            return;
        }
        // The quantiser code's exponent (`word1 & 0xff`, high five bits) scales by 2^-e in the
        // dequantiser; past 24 the step is below fp32's precision and the shader's shift is
        // out of range, so the block is refused as malformed.
        if block[4] >> 3 > MAX_Q_EXPONENT
            || block_bytes(block).is_none_or(|need| need > block.len())
        {
            self.short[index] = true;
            return;
        }
        self.offsets[index] = self.payload.len() as u32;
        self.payload.extend(
            block
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])),
        );
        self.received += 1;
    }

    /// Marks a block index lost although a datagram covers it (an oversized block missing a part).
    pub fn mark_short(&mut self, index: u32) {
        if let Some(s) = self.short.get_mut(index as usize) {
            *s = true;
        }
    }

    pub fn finish(self, covered: Option<&[bool]>) -> Result<FrameUpload, PyroWaveError> {
        let n = self.offsets.len();
        if covered.is_some_and(|c| c.len() != n) {
            return Err(PyroWaveError::BadFrame("coverage map length".into()));
        }
        let mut offsets = self.offsets;
        let mut zero = 0;
        for i in 0..n {
            if offsets[i] == BLOCK_LOST && !self.short[i] && covered.is_none_or(|c| c[i]) {
                offsets[i] = BLOCK_ZERO;
                zero += 1;
            }
        }
        let mut payload = self.payload;
        payload.resize(payload.len() + PAYLOAD_PAD_WORDS, 0);
        Ok(FrameUpload {
            offsets,
            payload,
            received: self.received,
            zero,
            lost: n as u32 - self.received - zero,
        })
    }
}

/// A `.pwv1` file (upstream's raw disk format): its header, and each frame's bytes.
pub fn parse_pwv1(file: &[u8]) -> Result<(SequenceHeader, Vec<&[u8]>), PyroWaveError> {
    let header = SequenceHeader::from_pwv1(file)?;
    let mut frames = Vec::new();
    let mut at = 24;
    while at < file.len() {
        if file.len() - at < 4 {
            return Err(PyroWaveError::BadFrame("a truncated frame size".into()));
        }
        let size = word(file, at) as usize;
        at += 4;
        if file.len() - at < size {
            return Err(PyroWaveError::BadFrame("a truncated frame".into()));
        }
        frames.push(&file[at..at + size]);
        at += size;
    }
    Ok((header, frames))
}

/// One frame in upstream's raw disk format from a decoder upload: a SOF built from `pwv1`'s
/// `BitstreamSequenceHeader`, then every received block in index order. Zero and lost blocks
/// are absent, so a lost block reads as zero when the capture is decoded again. For the stream
/// capture (`PHOTON_VIDEO_DUMP_DIR`): a `.pwv1` file is `pwv1` then, per frame, a u32 size and
/// these bytes.
pub fn frame_from_upload(pwv1: &[u8], upload: &FrameUpload) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + upload.payload.len() * 4);
    let w0 = word(pwv1, 4) | (1 << 31);
    let w1 = word(pwv1, 8) & !(0xff_ffff | (3 << 24));
    out.extend(w0.to_le_bytes());
    out.extend(w1.to_le_bytes());
    for &off in &upload.offsets {
        if off == BLOCK_ZERO || off == BLOCK_LOST {
            continue;
        }
        let off = off as usize;
        let words = ((upload.payload[off] >> 16) & 0xfff) as usize;
        for w in &upload.payload[off..off + words] {
            out.extend(w.to_le_bytes());
        }
    }
    out
}

/// PSNR of two 8-bit planes, and their largest absolute difference. 99 dB when identical.
pub fn psnr(a: &[u8], b: &[u8]) -> (f64, u8) {
    assert_eq!(a.len(), b.len());
    let mut se = 0f64;
    let mut max = 0u8;
    for (&x, &y) in a.iter().zip(b) {
        let d = x.abs_diff(y);
        max = max.max(d);
        se += f64::from(d) * f64::from(d);
    }
    if se == 0.0 {
        return (99.0, 0);
    }
    (10.0 * (255.0 * 255.0 * a.len() as f64 / se).log10(), max)
}

#[cfg(test)]
pub(crate) mod fixtures {
    //! The quasar golden fixtures (`core/testdata/pyrowave/README.md`).
    use std::path::PathBuf;

    pub fn dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/pyrowave")
    }

    pub fn manifest() -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(dir().join("manifest.json")).unwrap()).unwrap()
    }

    pub fn read(name: &str) -> Vec<u8> {
        std::fs::read(dir().join(name)).unwrap()
    }

    /// Splits an I420 picture into its Y, Cb and Cr planes. Used by the Metal decoder's tests.
    #[cfg_attr(
        not(all(target_os = "macos", feature = "gstreamer-macos")),
        allow(dead_code)
    )]
    pub fn planes(yuv: &[u8], w: usize, h: usize) -> [&[u8]; 3] {
        let (cw, ch) = (w / 2, h / 2);
        let (y, rest) = yuv.split_at(w * h);
        let (cb, cr) = rest.split_at(cw * ch);
        assert_eq!(cr.len(), cw * ch);
        [y, cb, cr]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_follows_the_block_index_ordering() {
        let l = Layout::new(320, 192).unwrap();
        assert_eq!((l.aligned_width, l.aligned_height), (320, 192));
        // Level 4: Y, Cb, Cr each with LL, HL, LH, HH; levels 3..1: three bands each for three
        // components; level 0: luma only.
        assert_eq!(l.bands.len(), 12 + 3 * 9 + 3);
        assert_eq!(
            (l.bands[0].level, l.bands[0].component, l.bands[0].band),
            (4, 0, 0)
        );
        assert_eq!((l.bands[0].width, l.bands[0].height), (10, 6));
        let last = l.bands.last().unwrap();
        assert_eq!((last.level, last.component, last.band), (0, 0, 3));
        assert_eq!(
            (last.width, last.height, last.blocks_x, last.blocks_y),
            (160, 96, 5, 3)
        );
        assert_eq!(l.locate(0), Some((0, 0, 0)));
        assert_eq!(
            l.locate(l.total_blocks - 1),
            Some((l.bands.len() - 1, 4, 2))
        );
        assert_eq!(l.locate(l.total_blocks), None);
    }

    #[test]
    fn small_pictures_are_padded_to_the_minimum() {
        let l = Layout::new(200, 114).unwrap();
        assert_eq!((l.aligned_width, l.aligned_height), (224, 128));
        let l = Layout::new(2, 2).unwrap();
        assert_eq!((l.aligned_width, l.aligned_height), (128, 128));
        assert!(Layout::new(0, 2).is_err());
    }

    #[test]
    fn every_fixture_uploads_every_block_it_carries() {
        let manifest = fixtures::manifest();
        for f in manifest["fixtures"].as_array().unwrap() {
            let file = fixtures::read(f["pwv1"]["file"].as_str().unwrap());
            let (header, frames) = parse_pwv1(&file).unwrap();
            assert_eq!(header.width as u64, f["width"].as_u64().unwrap());
            assert!(!header.full_range, "the fixtures are limited range");
            let layout = Layout::new(header.width, header.height).unwrap();
            let mut b = UploadBuilder::new(&layout);
            b.push_packets(frames[0]).unwrap();
            let up = b.finish(None).unwrap();
            assert_eq!(
                u64::from(up.received),
                f["blocks"].as_u64().unwrap(),
                "{}",
                f["name"]
            );
            assert_eq!(up.lost, 0);
            assert_eq!(up.received + up.zero, layout.total_blocks);
        }
    }

    #[test]
    fn coverage_turns_uncovered_indices_lost_and_short_blocks_are_refused() {
        let file = fixtures::read("detail_320x192_hi.pwv1");
        let (header, frames) = parse_pwv1(&file).unwrap();
        let layout = Layout::new(header.width, header.height).unwrap();
        let n = layout.total_blocks as usize;
        let mut covered = vec![true; n];
        covered[n - 1] = false;
        let mut b = UploadBuilder::new(&layout);
        b.push_packets(frames[0]).unwrap();
        let full = b.finish(None).unwrap();
        let mut b = UploadBuilder::new(&layout);
        b.push_packets(frames[0]).unwrap();
        let up = b.finish(Some(&covered)).unwrap();
        // An index that arrived stays received whatever the map says; only an absent one moves.
        let last_absent = full.offsets[n - 1] == BLOCK_ZERO;
        assert_eq!(up.lost, u32::from(last_absent));

        // Cut the first block's last word: its planes or signs no longer fit, so it is lost.
        let frame = frames[0];
        let w0 = word(frame, 8);
        let words = ((w0 >> 16) & 0xfff) as usize;
        let mut cut = frame[8..8 + words * 4].to_vec();
        let shorter = (words - 1) as u32;
        cut[2..4].copy_from_slice(&(((w0 >> 16) & !0xfff) as u16 | shorter as u16).to_le_bytes());
        cut.truncate((words - 1) * 4);
        let index = word(&cut, 4) >> 8;
        let mut b = UploadBuilder::new(&layout);
        b.push_packets(&cut).unwrap();
        let up = b.finish(None).unwrap();
        assert_eq!(up.offsets[index as usize], BLOCK_LOST);
        assert_eq!(up.lost, 1);
    }

    #[test]
    fn a_captured_frame_rebuilds_the_same_upload() {
        let file = fixtures::read("detail_320x192_xhi.pwv1");
        let (header, frames) = parse_pwv1(&file).unwrap();
        let layout = Layout::new(header.width, header.height).unwrap();
        let mut b = UploadBuilder::new(&layout);
        b.push_packets(frames[0]).unwrap();
        let up = b.finish(None).unwrap();
        let again = frame_from_upload(&file[..24], &up);
        let mut b = UploadBuilder::new(&layout);
        b.push_packets(&again).unwrap();
        assert_eq!(b.finish(None).unwrap().offsets, up.offsets);
        assert_eq!(
            SequenceHeader::from_words(word(&again, 0), word(&again, 4)).unwrap(),
            header
        );
    }

    #[test]
    fn a_block_with_an_out_of_range_quantiser_exponent_is_lost() {
        let file = fixtures::read("detail_320x192_hi.pwv1");
        let (header, frames) = parse_pwv1(&file).unwrap();
        let layout = Layout::new(header.width, header.height).unwrap();
        let frame = frames[0];
        let words = ((word(frame, 8) >> 16) & 0xfff) as usize;
        let mut block = frame[8..8 + words * 4].to_vec();
        let index = word(&block, 4) >> 8;
        for (exponent, lost) in [(MAX_Q_EXPONENT, false), (MAX_Q_EXPONENT + 1, true)] {
            block[4] = (exponent << 3) | (block[4] & 7);
            let mut b = UploadBuilder::new(&layout);
            b.push_packets(&block).unwrap();
            let up = b.finish(None).unwrap();
            assert_eq!(
                up.offsets[index as usize] == BLOCK_LOST,
                lost,
                "exponent {exponent}"
            );
        }
    }

    /// Random and mutated buffers never panic the parsers, and every upload they produce keeps
    /// the GPU's invariants: one offset per block, each in the payload or a sentinel, each
    /// received block's declared words inside the payload, the pad present.
    #[test]
    fn the_parsers_hold_their_invariants_on_arbitrary_input() {
        let file = fixtures::read("detail_320x192_hi.pwv1");
        let (header, frames) = parse_pwv1(&file).unwrap();
        let layout = Layout::new(header.width, header.height).unwrap();
        let mut rng = crate::test_rng::Rng::new(0x5eed_0001);
        for _ in 0..3000 {
            let input = if rng.chance(4) {
                let n = rng.below(512);
                rng.bytes(n)
            } else {
                rng.mutate(frames[0])
            };
            if let Some(need) = block_bytes(&input) {
                assert!(need >= 8);
            }
            let mut b = UploadBuilder::new(&layout);
            let _ = b.push_packets(&input);
            if rng.chance(2) {
                b.mark_short(rng.u32() % (layout.total_blocks + 2));
            }
            let up = b.finish(None).unwrap();
            assert_eq!(up.offsets.len(), layout.total_blocks as usize);
            assert_eq!(
                up.received + up.zero + up.lost,
                layout.total_blocks,
                "every index is exactly one of received, zero, lost"
            );
            let body = up.payload.len() - PAYLOAD_PAD_WORDS;
            assert!(up.payload[body..].iter().all(|&w| w == 0));
            for &off in &up.offsets {
                if off == BLOCK_ZERO || off == BLOCK_LOST {
                    continue;
                }
                let off = off as usize;
                let words = ((up.payload[off] >> 16) & 0xfff) as usize;
                assert!(off + words <= body, "a block runs past the payload");
                assert!(((up.payload[off + 1] & 0xff) >> 3) as u8 <= MAX_Q_EXPONENT);
            }
            let _ = parse_pwv1(&input);
        }
    }

    #[test]
    fn malformed_packets_are_refused() {
        let layout = Layout::new(320, 192).unwrap();
        let mut b = UploadBuilder::new(&layout);
        assert!(b.push_packets(&[0u8; 6]).is_err());
        // payload_words 1.
        let mut p = [0u8; 8];
        p[2] = 1;
        assert!(b.push_packets(&p).is_err());
        // An index past N.
        let mut p = [0u8; 8];
        p[2] = 2;
        p[4..8].copy_from_slice(&(layout.total_blocks << 8).to_le_bytes());
        assert!(b.push_packets(&p).is_err());
        // A SOF for another size.
        let w0 = (1u32 << 31) | (100 - 1) | ((100 - 1) << 14);
        let mut p = w0.to_le_bytes().to_vec();
        p.extend(0u32.to_le_bytes());
        assert!(b.push_packets(&p).is_err());
    }
}
