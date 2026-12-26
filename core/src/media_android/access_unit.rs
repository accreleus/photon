//! Access units as `AMediaCodec` takes them: Annex B, one coded picture each, timed in
//! microseconds.
//!
//! Everything here reads bytes from the network. A unit that is cut short or makes no sense is no
//! place to start a decoder ([`AccessUnit::start`] is `None`) and never a panic;
//! what is copied out of a unit is its parameter sets, at most [`MAX_PARAMETER_BYTES`].

use std::collections::VecDeque;

use crate::timing::Instant;

/// The two codecs the Android engine decodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnitCodec {
    H264,
    H265,
}

impl UnitCodec {
    /// The MIME type `AMediaFormat` and `MediaCodecList` name it by.
    pub(crate) fn mime(self) -> &'static str {
        match self {
            UnitCodec::H264 => "video/avc",
            UnitCodec::H265 => "video/hevc",
        }
    }
}

// --- NAL units -----------------------------------------------------------------------------------

const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// Where the next `00 00 01` begins.
fn find_start_code(data: &[u8]) -> Option<usize> {
    let mut at = 0;
    while let Some([a, b, c]) = data.get(at..at + 3) {
        match (a, b, c) {
            (0, 0, 1) => return Some(at),
            // Neither this byte nor the two before it begin a start code.
            (_, _, 1..) => at += 3,
            _ => at += 1,
        }
    }
    None
}

/// The NAL units of an Annex B access unit, without their start codes (three bytes or four) and
/// the zeros that pad them. Bytes before the first start code are no unit; nor is an empty one.
pub(crate) fn nal_units(annex_b: &[u8]) -> NalUnits<'_> {
    NalUnits {
        rest: find_start_code(annex_b).map(|at| &annex_b[at + 3..]),
    }
}

#[derive(Debug, Clone)]
pub(crate) struct NalUnits<'a> {
    /// From the next unit's first byte to the end of the data.
    rest: Option<&'a [u8]>,
}

impl<'a> NalUnits<'a> {
    /// The next unit, which may be empty.
    fn step(&mut self) -> Option<&'a [u8]> {
        let rest = self.rest?;
        let end = find_start_code(rest);
        self.rest = end.map(|at| &rest[at + 3..]);
        let unit = &rest[..end.unwrap_or(rest.len())];
        // The zero before a four-byte start code, and any padding, are not the unit's.
        let length = unit.iter().rposition(|byte| *byte != 0);
        Some(&unit[..length.map_or(0, |last| last + 1)])
    }
}

impl<'a> Iterator for NalUnits<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let unit = self.step()?;
            if !unit.is_empty() {
                return Some(unit);
            }
        }
    }
}

/// The access units of a whole stream. For core's own fixtures, which a decoder is proved with: in
/// a session the pipeline's parser cuts the stream.
pub(crate) fn access_units(codec: UnitCodec, stream: &[u8]) -> Vec<Vec<u8>> {
    let mut units: Vec<Vec<u8>> = Vec::new();
    // Whether the last one has its picture, and so ends before the next picture or its headers.
    let mut whole = true;
    for unit in nal_units(stream) {
        let slice = matches!(nal(codec, unit), Nal::Slice(_));
        // `first_mb_in_slice` 0, or `first_slice_segment_in_pic_flag`: the bit after the header.
        let header = match codec {
            UnitCodec::H264 => 1,
            UnitCodec::H265 => 2,
        };
        let begins = !slice || unit.get(header).is_some_and(|byte| byte & 0x80 != 0);
        if whole && begins {
            units.push(Vec::new());
            whole = false;
        }
        if let Some(last) = units.last_mut() {
            last.extend_from_slice(&START_CODE);
            last.extend_from_slice(unit);
        }
        whole |= slice;
    }
    units
}

/// What a NAL unit is, as far as starting a decoder goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Nal {
    Vps,
    Sps,
    Pps,
    /// A slice of the coded picture.
    Slice(Picture),
    Other,
}

/// What a coded picture is to a decoder that starts or goes on there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Picture {
    /// Nothing before it is needed for it or for what follows (IDR).
    Key,
    /// The same, except that [`Picture::Leading`] ones may follow it, which need what came before
    /// it (H.265's CRA and BLA).
    OpenKey,
    /// H.265's RASL: shown before the open keyframe it follows, and lost when decoding started
    /// there. Nothing but another of its kind needs it.
    Leading,
    Other,
}

/// Reads the unit's header only, so `unit` may run on past the unit's end.
fn nal(codec: UnitCodec, unit: &[u8]) -> Nal {
    let Some(&first) = unit.first() else {
        return Nal::Other;
    };
    // `forbidden_zero_bit`
    if first & 0x80 != 0 {
        return Nal::Other;
    }
    match codec {
        UnitCodec::H264 => match first & 0x1f {
            5 => Nal::Slice(Picture::Key),
            1..=4 => Nal::Slice(Picture::Other),
            7 => Nal::Sps,
            8 => Nal::Pps,
            _ => Nal::Other,
        },
        UnitCodec::H265 => {
            let Some(&second) = unit.get(1) else {
                return Nal::Other;
            };
            let layer = (first & 1) << 5 | second >> 3;
            // Layer 0 is the picture; a `nuh_temporal_id_plus1` of 0 is no header.
            if layer != 0 || second & 7 == 0 {
                return Nal::Other;
            }
            match first >> 1 {
                8 | 9 => Nal::Slice(Picture::Leading),
                16..=18 | 21 => Nal::Slice(Picture::OpenKey),
                19 | 20 => Nal::Slice(Picture::Key),
                // 22 and 23 are reserved: IRAP by name, but no decoder starts there.
                0..=31 => Nal::Slice(Picture::Other),
                32 => Nal::Vps,
                33 => Nal::Sps,
                34 => Nal::Pps,
                _ => Nal::Other,
            }
        }
    }
}

// --- the stream's format -------------------------------------------------------------------------

/// The most bytes of parameter sets taken from one unit. Real ones are under a hundred.
pub(crate) const MAX_PARAMETER_BYTES: usize = 64 * 1024;

/// The parameter sets ahead of a picture, each kind in Annex B with its start codes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ParameterSets {
    vps: Vec<u8>,
    sps: Vec<u8>,
    pps: Vec<u8>,
}

/// What a decoder is configured with, read from a picture it can start at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StreamFormat {
    pub(crate) codec: UnitCodec,
    /// The picture's size from the parser's caps: the visible one, after cropping. The coded size
    /// is the decoder's to read.
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) sets: ParameterSets,
    /// Profile, constraints and level, as the first sequence parameter set writes them.
    level: [u8; LEVEL_BYTES],
}

/// H.265's `general_*` profile, tier and level; H.264's three bytes, then zeros.
const LEVEL_BYTES: usize = 12;

/// The profile and level bytes of a sequence parameter set (a whole NAL unit). They sit at fixed
/// places once the emulation prevention bytes are out. `None`: it ends before them.
fn level(codec: UnitCodec, sps: &[u8]) -> Option<[u8; LEVEL_BYTES]> {
    // After H.264's one header byte: profile_idc, the constraint flags, level_idc. After H.265's
    // two and the byte of the VPS id and sub-layers: profile_tier_level's general part.
    let (skip, length) = match codec {
        UnitCodec::H264 => (1, 3),
        UnitCodec::H265 => (3, LEVEL_BYTES),
    };
    let mut zeros = 0;
    let mut payload = sps.iter().copied().filter(|byte| {
        let prevention = zeros >= 2 && *byte == 3;
        zeros = if *byte == 0 { zeros + 1 } else { 0 };
        !prevention
    });
    let mut out = [0; LEVEL_BYTES];
    let mut payload = payload.by_ref().skip(skip);
    for to in &mut out[..length] {
        *to = payload.next()?;
    }
    Some(out)
}

/// One access unit, as far as it says what a decoder may do with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AccessUnit {
    /// Its first slice's picture; `Other` too if it has none.
    pub(crate) picture: Picture,
    /// The stream's format, at a unit a decoder can start at: an IDR picture (H.264) or an IRAP
    /// picture (H.265) with its parameter sets ahead of it (the parser re-inserts them,
    /// `config-interval=-1`). `None` for every other unit.
    pub(crate) start: Option<StreamFormat>,
}

impl AccessUnit {
    /// The pipeline's `DELTA_UNIT` flag says less than this and does not replace it. Reads no
    /// further than the first slice's header.
    pub(crate) fn read(codec: UnitCodec, size: (u32, u32), annex_b: &[u8]) -> Self {
        let mut sets = Some(ParameterSets::default());
        let mut first_sps = None;
        let mut bytes = 0;
        let mut units = nal_units(annex_b);
        // The header first: finding a slice's end means reading all of it.
        while let Some(rest) = units.rest {
            if let Nal::Slice(picture) = nal(codec, rest) {
                let start = sets
                    .filter(|_| matches!(picture, Picture::Key | Picture::OpenKey))
                    .and_then(|sets| StreamFormat::new(codec, size, first_sps?, sets));
                return AccessUnit { picture, start };
            }
            let unit = units.step().unwrap_or_default();
            let kind = nal(codec, unit);
            if kind == Nal::Sps {
                first_sps = first_sps.or(Some(unit));
            }
            let Some(set) = sets.as_mut().and_then(|sets| match kind {
                Nal::Vps => Some(&mut sets.vps),
                Nal::Sps => Some(&mut sets.sps),
                Nal::Pps => Some(&mut sets.pps),
                Nal::Slice(_) | Nal::Other => None,
            }) else {
                continue;
            };
            bytes += START_CODE.len() + unit.len();
            if bytes > MAX_PARAMETER_BYTES {
                sets = None;
                continue;
            }
            set.extend_from_slice(&START_CODE);
            set.extend_from_slice(unit);
        }
        AccessUnit {
            picture: Picture::Other,
            start: None,
        }
    }
}

impl StreamFormat {
    /// `None` if a set is missing or cut short, or the picture has no size: no codec can be
    /// configured with that.
    fn new(
        codec: UnitCodec,
        (width, height): (u32, u32),
        first_sps: &[u8],
        sets: ParameterSets,
    ) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        if sets.pps.is_empty() || (codec == UnitCodec::H265 && sets.vps.is_empty()) {
            return None;
        }
        Some(StreamFormat {
            codec,
            width,
            height,
            level: level(codec, first_sps)?,
            sets,
        })
    }

    /// Whether a decoder configured with `self` must be replaced to decode `next`: another codec,
    /// size, profile or level. Any other change of the parameter sets (a host that rewrites its
    /// rate limits, say) reaches the decoder in band, ahead of the picture it is for, and costs
    /// no frame.
    pub(crate) fn needs_new_codec(&self, next: &StreamFormat) -> bool {
        (self.codec, self.width, self.height, self.level)
            != (next.codec, next.width, next.height, next.level)
    }

    /// The size asked for the decoder's input buffers (`max-input-size`): the picture's macroblocks at
    /// 192 bytes each, half of what they have undecoded, and 2 MiB at the least. Android's own software
    /// decoders reckon it like this. No rule of the codecs' keeps every unit below it.
    pub(crate) fn max_input_size(&self) -> i32 {
        let blocks = |side: u32| u64::from(side.div_ceil(16));
        let bytes = blocks(self.width) * blocks(self.height) * 192;
        bytes.max(2 * 1024 * 1024).try_into().unwrap_or(i32::MAX)
    }

    /// The codec-specific data as `AMediaFormat` takes it, `csd-0` and `csd-1`: H.264's sequence
    /// sets, then its picture sets; H.265's three kinds together and nothing.
    pub(crate) fn codec_specific_data(&self) -> [Vec<u8>; 2] {
        let ParameterSets { vps, sps, pps } = &self.sets;
        match self.codec {
            UnitCodec::H264 => [sps.clone(), pps.clone()],
            UnitCodec::H265 => [[&vps[..], sps, pps].concat(), Vec::new()],
        }
    }
}

// --- time ----------------------------------------------------------------------------------------

/// What the engine knew of a unit when it offered it to the decoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    /// The pipeline's PTS (the key of the capture-time and decode-time records), if it had one.
    pub(crate) pts_ns: Option<u64>,
    /// When the unit was offered: decode time is counted from here, and so includes the time it was
    /// held.
    pub(crate) offered_at: Instant,
}

/// `AMediaCodec` carries one `i64` of microseconds per buffer and gives it back with the frame.
/// The ledger hands out one per unit (rising, never the same twice, whatever the PTS does) and
/// gives the [`Stamp`] back for it. Bounded: a unit the decoder swallowed is forgotten in time.
#[derive(Debug)]
pub(crate) struct PtsLedger {
    capacity: usize,
    /// Oldest first, so rising.
    stamps: VecDeque<(i64, Stamp)>,
    last: Option<i64>,
}

impl PtsLedger {
    /// Remembers the last `units` units (one at least).
    pub(crate) fn with_capacity(units: usize) -> Self {
        PtsLedger {
            capacity: units.max(1),
            stamps: VecDeque::new(),
            last: None,
        }
    }

    /// The timestamp to offer this unit with.
    pub(crate) fn stamp(&mut self, pts_ns: Option<u64>, now: Instant) -> i64 {
        let after_last = self.last.map_or(0, |last| last + 1);
        // A `u64` of nanoseconds is far inside an `i64` of microseconds.
        let pts_us = pts_ns.map_or(0, |ns| (ns / 1_000) as i64).max(after_last);
        self.last = Some(pts_us);
        if self.stamps.len() == self.capacity {
            self.stamps.pop_front();
        }
        let stamp = Stamp {
            pts_ns,
            offered_at: now,
        };
        self.stamps.push_back((pts_us, stamp));
        pts_us
    }

    /// The stamp of the frame the decoder gave out with `pts_us`; `None`: not ours, or forgotten.
    pub(crate) fn take(&mut self, pts_us: i64) -> Option<Stamp> {
        let at = self.stamps.iter().position(|(key, _)| *key == pts_us)?;
        self.stamps.remove(at).map(|(_, stamp)| stamp)
    }
}

// --- the decoded picture -------------------------------------------------------------------------

/// The size of the picture that is shown, from what a decoder says of its output: the size of its
/// buffers, and the part of them that is picture (the first and the last column and row, both in
/// it). Without a part that makes sense it is the whole buffer.
pub(crate) fn picture_size(buffer: (i32, i32), crop: Option<[i32; 4]>) -> (u32, u32) {
    let (width, height) = buffer;
    let shown = crop.and_then(|[left, top, right, bottom]| {
        let fits = left >= 0 && top >= 0 && right < width && bottom < height;
        (fits && left <= right && top <= bottom).then(|| (right - left + 1, bottom - top + 1))
    });
    let (width, height) = shown.unwrap_or(buffer);
    (width.max(0) as u32, height.max(0) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_rng::Rng;
    use crate::timing::Duration;
    use UnitCodec::{H264, H265};

    const HD: (u32, u32) = (1920, 1080);
    const H264_HD: &[u8] = include_bytes!("../../fixtures/decode/h264-high-1080.h264");
    const H264_720: &[u8] = include_bytes!("../../fixtures/decode/h264-high-720.h264");
    const H264_MAIN: &[u8] = include_bytes!("../../fixtures/decode/h264-main-1080.h264");
    const H264_UHD: &[u8] = include_bytes!("../../fixtures/decode/h264-high-2160.h264");
    const H265_HD: &[u8] = include_bytes!("../../fixtures/decode/hevc-main-1080.h265");
    const H265_UHD: &[u8] = include_bytes!("../../fixtures/decode/hevc-main-2160.h265");

    const SPS: &[u8] = &[0x67, 0x64, 0x10, 0x28, 0xac];
    const PPS: &[u8] = &[0x68, 0xee];
    const IDR: &[u8] = &[0x65, 0x88, 0x84];
    const DELTA: &[u8] = &[0x41, 0x9a];
    const VPS5: &[u8] = &[0x40, 1, 0x0c];
    // As x265 writes it: three emulation prevention bytes before the level (0x78).
    const SPS5: &[u8] = &[
        0x42, 1, 1, 1, 0x60, 0, 0, 3, 0, 0x90, 0, 0, 3, 0, 0, 3, 0, 0x78, 0xa0,
    ];
    const PPS5: &[u8] = &[0x44, 1, 0xc1];

    fn annex_b(units: &[&[u8]]) -> Vec<u8> {
        units
            .iter()
            .flat_map(|unit| [&START_CODE[..], unit].concat())
            .collect()
    }

    fn format(codec: UnitCodec, units: &[&[u8]]) -> Option<StreamFormat> {
        start_at(codec, HD, &annex_b(units))
    }

    fn start_at(codec: UnitCodec, size: (u32, u32), data: &[u8]) -> Option<StreamFormat> {
        AccessUnit::read(codec, size, data).start
    }

    fn slice5(kind: u8) -> Vec<u8> {
        vec![kind << 1, 1, 0xaf]
    }

    #[test]
    fn the_codecs_have_android_s_names() {
        assert_eq!(H264.mime(), "video/avc");
        assert_eq!(H265.mime(), "video/hevc");
    }

    #[test]
    fn units_are_split_at_either_start_code_without_their_padding() {
        let stream = [
            0xff, 0, 0, 1, 0x67, 9, 0, 0, 0, 1, 0x68, 0, 7, 0, 0, 0, 0, 0, 1, 0x65, 1, 2, 0, 0,
        ];
        let units: Vec<&[u8]> = nal_units(&stream).collect();
        assert_eq!(units, [&[0x67, 9][..], &[0x68, 0, 7], &[0x65, 1, 2]]);
    }

    #[test]
    fn nothing_to_split_is_no_unit() {
        for stream in [
            &[][..],
            &[0, 0],
            &[1, 2, 3, 4],
            &[0, 0, 1],
            &[0, 0, 0, 1, 0, 0, 0, 1],
        ] {
            assert_eq!(nal_units(stream).count(), 0, "{stream:?}");
        }
        assert_eq!(nal_units(&[0, 0, 1, 0, 0, 1, 5]).count(), 1);
    }

    #[test]
    fn a_start_code_is_found_wherever_it_lies() {
        for before in 0..9 {
            let stream = [&vec![2; before][..], &[0, 0, 1, 7]].concat();
            assert_eq!(find_start_code(&stream), Some(before));
        }
        assert_eq!(find_start_code(&[0, 0, 2, 0, 0, 1]), Some(3));
    }

    #[test]
    fn h264_starts_at_an_idr_picture_behind_its_parameter_sets() {
        let sei: &[u8] = &[0x06, 5, 1];
        let aud: &[u8] = &[0x09, 0x10];
        assert!(format(H264, &[SPS, PPS, IDR]).is_some());
        assert!(format(H264, &[aud, SPS, PPS, sei, IDR, IDR]).is_some());
        assert!(format(H264, &[SPS, PPS, DELTA]).is_none(), "no IDR");
        assert!(format(H264, &[DELTA]).is_none());
        assert!(format(H264, &[IDR]).is_none(), "no sets");
        assert!(format(H264, &[SPS, IDR]).is_none(), "no picture set");
        assert!(format(H264, &[PPS, IDR]).is_none(), "no sequence set");
        assert!(format(H264, &[IDR, SPS, PPS]).is_none(), "sets too late");
        assert!(
            format(H264, &[SPS, PPS, DELTA, IDR]).is_none(),
            "the first slice"
        );
        assert!(format(H264, &[SPS, PPS]).is_none(), "no picture");
        assert!(
            format(H264, &[&SPS[..3], PPS, IDR]).is_none(),
            "a cut sequence set"
        );
        assert!(
            format(H264, &[SPS, PPS, &[0xe5, 0x88]]).is_none(),
            "a damaged header"
        );
    }

    #[test]
    fn h265_starts_at_an_irap_picture_behind_its_parameter_sets() {
        for kind in 0..64 {
            let starts = format(H265, &[VPS5, SPS5, PPS5, &slice5(kind)]).is_some();
            assert_eq!(starts, (16..=21).contains(&kind), "type {kind}");
        }
        let idr = slice5(19);
        assert!(format(H265, &[SPS5, PPS5, &idr]).is_none(), "no VPS");
        assert!(format(H265, &[VPS5, PPS5, &idr]).is_none(), "no SPS");
        assert!(format(H265, &[VPS5, SPS5, &idr]).is_none(), "no PPS");
        assert!(format(H265, &[&idr]).is_none());
        assert!(
            format(H265, &[VPS5, &SPS5[..17], PPS5, &idr]).is_none(),
            "a sequence set cut before its level"
        );
        let other_layer = [19 << 1, 1 << 3 | 1, 0xaf];
        assert!(format(H265, &[VPS5, SPS5, PPS5, &other_layer]).is_none());
        let high_layer = [19 << 1 | 1, 1, 0xaf];
        assert!(format(H265, &[VPS5, SPS5, PPS5, &high_layer]).is_none());
        assert!(
            format(H265, &[VPS5, SPS5, PPS5, &[], &idr]).is_some(),
            "an empty unit is not a slice of type 0"
        );
    }

    #[test]
    fn a_picture_says_what_a_decoder_that_starts_there_loses() {
        let picture = |codec, units: &[&[u8]]| AccessUnit::read(codec, HD, &annex_b(units)).picture;
        for kind in 0..32 {
            let expected = match kind {
                8 | 9 => Picture::Leading,
                16 | 17 | 18 | 21 => Picture::OpenKey,
                19 | 20 => Picture::Key,
                _ => Picture::Other,
            };
            assert_eq!(picture(H265, &[&slice5(kind)]), expected, "type {kind}");
        }
        assert_eq!(picture(H264, &[SPS, IDR]), Picture::Key, "sets or not");
        assert_eq!(picture(H264, &[SPS, PPS, DELTA, IDR]), Picture::Other);
        assert_eq!(picture(H264, &[SPS, PPS]), Picture::Other);
    }

    #[test]
    fn the_fixtures_start_where_an_encoder_says() {
        for (codec, stream) in [
            (H264, H264_HD),
            (H264, H264_720),
            (H264, H264_MAIN),
            (H264, H264_UHD),
            (H265, H265_HD),
            (H265, H265_UHD),
        ] {
            let format = start_at(codec, HD, stream).expect("a sync point");
            assert_eq!(
                (format.codec, format.width, format.height),
                (codec, 1920, 1080)
            );
            // Without its first picture's sets, the same stream is no place to start.
            let slices: Vec<&[u8]> = nal_units(stream)
                .filter(|unit| matches!(nal(codec, unit), Nal::Slice(_)))
                .collect();
            assert_eq!(slices.len() % 4, 0, "four pictures");
            assert_eq!(start_at(codec, HD, &annex_b(&slices)), None);
        }
        // x265's second picture is a delta, x264's (`keyint=1`) is not.
        let second = |codec, stream| {
            let slice = nal_units(stream)
                .filter(|unit| matches!(nal(codec, unit), Nal::Slice(_)))
                .nth(1)
                .expect("a second picture");
            nal(codec, slice)
        };
        assert_eq!(second(H265, H265_HD), Nal::Slice(Picture::Other));
        assert_eq!(second(H264, H264_HD), Nal::Slice(Picture::Key));
    }

    #[test]
    fn the_parameter_sets_come_out_as_android_takes_them() {
        let avc = format(H264, &[SPS, PPS, IDR]).unwrap();
        assert_eq!(
            avc.codec_specific_data(),
            [annex_b(&[SPS]), annex_b(&[PPS])]
        );
        let hevc = format(H265, &[VPS5, SPS5, PPS5, &slice5(19)]).unwrap();
        assert_eq!(
            hevc.codec_specific_data(),
            [annex_b(&[VPS5, SPS5, PPS5]), Vec::new()]
        );
        let two = format(H264, &[SPS, PPS, &[0x68, 1], IDR]).unwrap();
        assert_eq!(
            two.codec_specific_data()[1],
            annex_b(&[PPS, &[0x68, 1]]),
            "every picture set"
        );
    }

    #[test]
    fn the_level_is_read_past_the_emulation_prevention_bytes() {
        assert_eq!(level(H264, SPS).unwrap()[..3], [0x64, 0x10, 0x28]);
        assert_eq!(
            level(H265, SPS5).unwrap(),
            [1, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 0x78]
        );
        assert_eq!(level(H264, &[]), None);
        // One zero before a 3 is no prevention, and neither is a 3 after other bytes.
        assert_eq!(
            level(H264, &[0x67, 0x64, 0, 3, 9]).unwrap()[..3],
            [0x64, 0, 3]
        );
        let other = [0x67, 0x42, 0, 0x1f];
        let both = format(H264, &[SPS, &other, PPS, IDR]).unwrap();
        assert_eq!(both.level[0], 0x64, "the first set's");
    }

    #[test]
    fn a_new_codec_is_for_another_codec_size_profile_or_level_only() {
        let read = |codec, size, stream| start_at(codec, size, stream).unwrap();
        let hd = read(H264, HD, H264_HD);
        assert!(!hd.needs_new_codec(&hd.clone()));
        assert!(hd.needs_new_codec(&read(H265, HD, H265_HD)), "codec");
        assert!(
            hd.needs_new_codec(&read(H264, (1280, 1080), H264_HD)),
            "width"
        );
        assert!(
            hd.needs_new_codec(&read(H264, (1920, 720), H264_HD)),
            "height"
        );
        assert!(hd.needs_new_codec(&read(H264, HD, H264_MAIN)), "profile");
        let mut higher = SPS5.to_vec();
        higher[17] = 0x99;
        let hevc = |sps: &[u8]| format(H265, &[VPS5, sps, PPS5, &slice5(20)]).unwrap();
        assert!(hevc(SPS5).needs_new_codec(&hevc(&higher)), "level");

        let mut rest = SPS.to_vec();
        rest[4] ^= 1;
        let (before, after) = (
            format(H264, &[SPS, PPS, IDR]).unwrap(),
            format(H264, &[&rest, &[0x68, 1], IDR]).unwrap(),
        );
        assert_ne!(before.sets, after.sets);
        assert!(!before.needs_new_codec(&after), "in band");
    }

    #[test]
    fn a_picture_without_a_size_is_no_place_to_start() {
        let unit = annex_b(&[SPS, PPS, IDR]);
        for size in [(0, 0), (0, 1080), (1920, 0)] {
            assert_eq!(start_at(H264, size, &unit), None, "{size:?}");
        }
        assert!(start_at(H264, (1, 1), &unit).is_some());
    }

    #[test]
    fn a_unit_of_nothing_but_parameter_sets_is_not_copied_without_end() {
        let big = [&[0x68][..], &vec![1; MAX_PARAMETER_BYTES]].concat();
        assert_eq!(format(H264, &[SPS, &big, IDR]), None);
        let many: Vec<&[u8]> = std::iter::repeat_n(PPS, MAX_PARAMETER_BYTES).collect();
        assert_eq!(format(H264, &[&[SPS], &many[..], &[IDR]].concat()), None);
        assert!(format(H264, &[&[SPS], &many[..256], &[IDR]].concat()).is_some());
    }

    #[test]
    fn random_bytes_never_break_the_reader() {
        let mut rng = Rng::new(0x2480_acce);
        let mut starts = 0;
        for round in 0..20_000 {
            let codec = if rng.chance(2) { H264 } else { H265 };
            let data = match round % 4 {
                // Mostly zeros and ones, so that start codes turn up everywhere.
                0 => {
                    let length = rng.below(200);
                    (0..length)
                        .map(|_| [0, 0, 0, 1, 3, 0x65, 0x67, 0x68][rng.below(8)])
                        .collect()
                }
                1 => {
                    let length = rng.below(400);
                    rng.bytes(length)
                }
                _ => {
                    let seed = match codec {
                        H264 => annex_b(&[SPS, PPS, IDR, DELTA]),
                        H265 => annex_b(&[VPS5, SPS5, PPS5, &slice5(19), &slice5(1)]),
                    };
                    rng.mutate(&seed)
                }
            };
            let mut last_end = 0;
            for unit in nal_units(&data) {
                let start = unit.as_ptr() as usize - data.as_ptr() as usize;
                assert!(start >= last_end + 3, "each behind its start code");
                last_end = start + unit.len();
                assert!(last_end <= data.len());
                assert_eq!(find_start_code(unit), None);
                assert_ne!(unit.last(), Some(&0));
            }
            let Some(format) = start_at(codec, HD, &data) else {
                continue;
            };
            starts += 1;
            // The sets alone, ahead of any key slice, say the same.
            let csd = format.codec_specific_data().concat();
            assert!(csd.len() <= MAX_PARAMETER_BYTES);
            let slice = match codec {
                H264 => IDR.to_vec(),
                H265 => slice5(19),
            };
            let again = [csd, annex_b(&[&slice])].concat();
            let again = start_at(codec, HD, &again).expect("a sync point");
            assert_eq!(again.sets, format.sets);
            assert!(!again.needs_new_codec(&format));
        }
        assert!(starts > 1_000, "{starts} sync points");
    }

    #[test]
    fn timestamps_rise_and_are_unique_whatever_the_pts_does() {
        let now = Instant::now();
        let mut ledger = PtsLedger::with_capacity(16);
        let pts = [
            None,
            Some(5_000_000),
            Some(5_000_400),
            None,
            Some(1_000),
            Some(9_000_000),
        ];
        let keys: Vec<i64> = pts.map(|pts| ledger.stamp(pts, now)).to_vec();
        assert_eq!(keys, [0, 5_000, 5_001, 5_002, 5_003, 9_000]);
        for (key, pts_ns) in keys.into_iter().zip(pts).rev() {
            let stamp = Stamp {
                pts_ns,
                offered_at: now,
            };
            assert_eq!(ledger.take(key), Some(stamp), "in any order");
            assert_eq!(ledger.take(key), None, "once");
        }
        assert!(ledger.stamp(Some(u64::MAX), now) > 9_000);
    }

    #[test]
    fn input_buffers_are_asked_for_by_the_size_of_the_picture() {
        let asked = |size| {
            start_at(H264, size, &annex_b(&[SPS, PPS, IDR]))
                .unwrap()
                .max_input_size()
        };
        const FLOOR: i32 = 2 * 1024 * 1024;
        assert_eq!(asked((1280, 720)), FLOOR);
        assert_eq!(asked((1920, 1080)), FLOOR, "1566720 is less");
        assert_eq!(asked((3840, 2160)), 240 * 135 * 192);
        assert_eq!(asked((3841, 2161)), 241 * 136 * 192, "sides rounded up");
        assert_eq!(asked((u32::MAX, u32::MAX)), i32::MAX);
    }

    #[test]
    fn a_fixture_is_cut_into_its_four_pictures() {
        for (codec, stream) in [
            (H264, H264_HD),
            (H264, H264_720),
            (H264, H264_MAIN),
            (H264, H264_UHD),
            (H265, H265_HD),
            (H265, H265_UHD),
        ] {
            let units = access_units(codec, stream);
            assert_eq!(units.len(), 4, "{codec:?}, {} bytes", stream.len());
            assert!(AccessUnit::read(codec, HD, &units[0]).start.is_some());
            for unit in &units {
                let slices =
                    nal_units(unit).filter(|unit| matches!(nal(codec, unit), Nal::Slice(_)));
                assert_eq!(slices.count(), 1);
            }
            // Nothing is lost or moved.
            let cut = units.concat();
            assert!(nal_units(&cut).eq(nal_units(stream)));
        }
        assert!(access_units(H264, &[]).is_empty());
    }

    #[test]
    fn a_picture_of_several_slices_is_one_unit() {
        const FIRST: &[u8] = &[0x65, 0x88];
        const SECOND: &[u8] = &[0x65, 0x04];
        let stream = annex_b(&[SPS, PPS, FIRST, SECOND, FIRST, SECOND, SECOND, PPS, FIRST]);
        let expected = [
            annex_b(&[SPS, PPS, FIRST, SECOND]),
            annex_b(&[FIRST, SECOND, SECOND]),
            annex_b(&[PPS, FIRST]),
        ];
        assert_eq!(access_units(H264, &stream), expected);
    }

    #[test]
    fn the_shown_picture_is_the_part_the_decoder_names() {
        let hd = (1920, 1088);
        assert_eq!(picture_size(hd, Some([0, 0, 1919, 1079])), (1920, 1080));
        assert_eq!(picture_size(hd, Some([8, 4, 1287, 723])), (1280, 720));
        assert_eq!(picture_size(hd, None), (1920, 1088));
        // No part of the buffer.
        for crop in [[0, 0, 1920, 1079], [-1, 0, 9, 9], [9, 0, 8, 9], [0; 4]] {
            let expected = if crop == [0; 4] { (1, 1) } else { (1920, 1088) };
            assert_eq!(picture_size(hd, Some(crop)), expected, "{crop:?}");
        }
        assert_eq!(picture_size((-1, 0), None), (0, 0), "no picture");
    }

    #[test]
    fn the_ledger_forgets_the_oldest() {
        let now = Instant::now();
        let mut ledger = PtsLedger::with_capacity(2);
        let keys: Vec<i64> = (0..3)
            .map(|i| ledger.stamp(None, now + Duration::from_millis(i)))
            .collect();
        assert_eq!(ledger.take(keys[0]), None, "swallowed long ago");
        assert_eq!(
            ledger.take(keys[1]).map(|stamp| stamp.offered_at),
            Some(now + Duration::from_millis(1))
        );
        assert!(ledger.stamp(None, now) > keys[2], "still rising");

        let mut none = PtsLedger::with_capacity(0);
        let key = none.stamp(None, now);
        assert!(none.take(key).is_some(), "one at least");
    }
}
