//! What Android's video probe (`android/src/video_probe.rs`, debug builds) feeds and paints, with
//! nothing of Android's in it: an H.264 clip cut into access units, the order they are fed in, and
//! moving bars. Compiled for that probe and for any target's tests.

/// What the probe puts on the video surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Moving bars painted by the CPU: the surface alone, no codec.
    Bars,
    /// A fixture clip decoded by `AMediaCodec` onto the surface.
    Codec,
}

impl Mode {
    /// The launch extra `photon.video_probe`: `1` (or `bars`), or `codec`. Anything else is no
    /// probe.
    pub fn from_extra(value: &str) -> Option<Self> {
        match value {
            "1" | "bars" => Some(Mode::Bars),
            "codec" => Some(Mode::Codec),
            _ => None,
        }
    }

    pub fn other(self) -> Self {
        match self {
            Mode::Bars => Mode::Codec,
            Mode::Codec => Mode::Bars,
        }
    }
}

/// Whether a device whose `ro.build.version.sdk` is `sdk` knows the `low-latency` format key
/// (`KEY_LOW_LATENCY`, API 30). Not one that does not say.
pub fn knows_low_latency(sdk: &str) -> bool {
    sdk.trim().parse::<u32>().is_ok_and(|level| level >= 30)
}

const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// H.264 NAL unit types (`nal_unit_type`).
const IDR_SLICE: u8 = 5;
const SPS: u8 = 7;
const PPS: u8 = 8;

/// The NAL units of an Annex B stream, without their start codes and trailing zeros.
fn nal_units(stream: &[u8]) -> Vec<&[u8]> {
    let mut units = Vec::new();
    let mut open: Option<usize> = None;
    let mut at = 0;
    let mut close = |open: Option<usize>, end: usize| {
        let Some(start) = open else { return };
        let unit = &stream[start..end];
        // The zero before a four-byte start code, and any padding, are not the unit's.
        let length = unit
            .iter()
            .rposition(|byte| *byte != 0)
            .map_or(0, |i| i + 1);
        if length > 0 {
            units.push(&unit[..length]);
        }
    };
    while at + 3 <= stream.len() {
        if stream[at..at + 3] == [0, 0, 1] {
            close(open, at);
            at += 3;
            open = Some(at);
        } else {
            at += 1;
        }
    }
    close(open, stream.len());
    units
}

fn nal_type(unit: &[u8]) -> u8 {
    unit[0] & 0x1f
}

/// A slice of a coded picture (types 1 to 5).
fn is_slice(unit: &[u8]) -> bool {
    (1..=5).contains(&nal_type(unit))
}

/// Whether `unit` opens a new access unit when a slice came before it: the parameter sets, SEI and
/// delimiter that precede a picture, or a slice whose `first_mb_in_slice` is 0 (`ue(v)`: a leading
/// one bit).
fn opens_picture(unit: &[u8]) -> bool {
    match nal_type(unit) {
        6..=9 | 14..=18 => true,
        _ => is_slice(unit) && unit.get(1).is_some_and(|byte| byte & 0x80 != 0),
    }
}

/// One coded picture.
#[derive(Debug, PartialEq, Eq)]
pub struct AccessUnit {
    /// Annex B, four-byte start codes.
    pub data: Vec<u8>,
    /// An IDR picture: a decoder can start here.
    pub key: bool,
}

/// An H.264 clip as `AMediaCodec` takes it.
#[derive(Debug, PartialEq, Eq)]
pub struct Clip {
    /// `csd-0`: the sequence parameter set, with its start code.
    pub sps: Vec<u8>,
    /// `csd-1`: the picture parameter set, with its start code.
    pub pps: Vec<u8>,
    units: Vec<AccessUnit>,
    /// The first unit a decoder can start at.
    first_key: usize,
}

impl Clip {
    pub fn parse(stream: &[u8]) -> Result<Self, &'static str> {
        let nals = nal_units(stream);
        let parameter_set = |kind: u8| {
            nals.iter()
                .find(|unit| nal_type(unit) == kind)
                .map(|unit| [&START_CODE, *unit].concat())
        };
        let sps = parameter_set(SPS).ok_or("no sequence parameter set")?;
        let pps = parameter_set(PPS).ok_or("no picture parameter set")?;
        let mut units: Vec<AccessUnit> = Vec::new();
        let mut has_slice = true;
        for unit in nals {
            if has_slice && (opens_picture(unit) || units.is_empty()) {
                units.push(AccessUnit {
                    data: Vec::new(),
                    key: false,
                });
                has_slice = false;
            }
            let picture = units.last_mut().ok_or("no access unit")?;
            picture.data.extend_from_slice(&START_CODE);
            picture.data.extend_from_slice(unit);
            picture.key |= nal_type(unit) == IDR_SLICE;
            has_slice |= is_slice(unit);
        }
        // Parameter sets after the last picture are no picture.
        if !has_slice {
            units.pop();
        }
        let first_key = units
            .iter()
            .position(|unit| unit.key)
            .ok_or("no picture a decoder can start at")?;
        Ok(Clip {
            sps,
            pps,
            units,
            first_key,
        })
    }

    pub fn units(&self) -> &[AccessUnit] {
        &self.units
    }
}

/// The order a clip is fed in: round and round, with timestamps that only ever grow, and from a
/// picture a decoder can start at whenever the decoder is a new one.
#[derive(Debug)]
pub struct Feeder {
    frame_us: u64,
    /// The unit to feed next; `None`: the clip's first key picture.
    next: Option<usize>,
    fed: u64,
}

impl Feeder {
    pub fn new(fps: u32) -> Self {
        Feeder {
            frame_us: 1_000_000 / u64::from(fps.max(1)),
            next: None,
            fed: 0,
        }
    }

    /// The surface was lost and another decoder starts on the next one.
    pub fn restart(&mut self) {
        self.next = None;
    }

    /// The unit to feed now and its presentation time (µs).
    pub fn feed<'a>(&mut self, clip: &'a Clip) -> (&'a AccessUnit, u64) {
        let at = self.next.unwrap_or(clip.first_key);
        self.next = Some(at + 1).filter(|next| *next < clip.units.len());
        let time = self.fed * self.frame_us;
        self.fed += 1;
        (&clip.units[at], time)
    }
}

/// The bars, in the order of a test card.
const BARS: [[u8; 4]; 8] = [
    [255, 255, 255, 255],
    [255, 255, 0, 255],
    [0, 255, 255, 255],
    [0, 255, 0, 255],
    [255, 0, 255, 255],
    [255, 0, 0, 255],
    [0, 0, 255, 255],
    [32, 32, 32, 255],
];

/// Row `y` of frame `frame` of the moving bars, `width` RGBA pixels: eight bars that travel one
/// bar's width every 32 frames, and a white line that falls from the top to the bottom.
pub fn bars_row(frame: u64, y: usize, width: usize, height: usize, row: &mut Vec<u8>) {
    row.clear();
    let line = (frame as usize * 2) % height.max(1);
    let falling = y >= line && y < line + 4;
    let travelled = (frame % (32 * BARS.len() as u64)) as usize * width / (32 * BARS.len());
    for x in 0..width {
        let bar = ((x + travelled) % width) * BARS.len() / width;
        row.extend_from_slice(if falling { &BARS[0] } else { &BARS[bar] });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../core/fixtures/decode")
            .join(name);
        std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
    }

    #[test]
    fn the_extra_names_a_mode_or_nothing() {
        assert_eq!(Mode::from_extra("1"), Some(Mode::Bars));
        assert_eq!(Mode::from_extra("bars"), Some(Mode::Bars));
        assert_eq!(Mode::from_extra("codec"), Some(Mode::Codec));
        assert_eq!(Mode::from_extra("0"), None);
        assert_eq!(Mode::from_extra(""), None);
        assert_eq!(Mode::Bars.other().other(), Mode::Bars);
    }

    #[test]
    fn the_low_latency_key_is_for_api_30_and_later() {
        assert!(!knows_low_latency("28"));
        assert!(!knows_low_latency("29"));
        assert!(knows_low_latency("30"));
        assert!(knows_low_latency("35"));
        assert!(!knows_low_latency(""), "the property is missing");
    }

    #[test]
    fn nal_units_are_split_at_either_start_code() {
        let stream = [
            0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 0x88, 0, 0, 3, 1, 0, 0,
        ];
        assert_eq!(
            nal_units(&stream),
            [
                &[0x67, 1, 2][..],
                &[0x68, 3][..],
                // The escaped zeros inside stay, the padding after goes.
                &[0x65, 0x88, 0, 0, 3, 1][..],
            ]
        );
        assert!(nal_units(&[]).is_empty());
        assert!(nal_units(&[1, 2, 3, 4]).is_empty(), "no start code");
        assert!(nal_units(&[0, 0, 1]).is_empty(), "an empty unit");
    }

    fn annex_b(units: &[&[u8]]) -> Vec<u8> {
        units
            .iter()
            .flat_map(|unit| [&START_CODE[..], unit].concat())
            .collect()
    }

    /// A picture of two slices is one access unit; the parameter sets before a picture are its
    /// own; ones after the last picture are none.
    #[test]
    fn a_picture_is_all_its_slices_and_what_comes_before_them() {
        let (sps, pps, sei) = ([0x67, 1], [0x68, 1], [0x06, 1]);
        // `first_mb_in_slice` 0 is a leading one bit; the second slice's is not 0.
        let (idr, idr_rest) = ([0x65, 0x88], [0x65, 0x48]);
        let (inter, inter_rest) = ([0x41, 0x9a], [0x41, 0x5a]);
        let clip = Clip::parse(&annex_b(&[
            &sps,
            &pps,
            &idr,
            &idr_rest,
            &inter,
            &inter_rest,
            &sei,
            &inter,
            &sps,
        ]))
        .unwrap();
        assert_eq!(clip.sps, annex_b(&[&sps]));
        assert_eq!(clip.pps, annex_b(&[&pps]));
        let expected = [
            (annex_b(&[&sps, &pps, &idr, &idr_rest]), true),
            (annex_b(&[&inter, &inter_rest]), false),
            (annex_b(&[&sei, &inter]), false),
        ];
        assert_eq!(clip.units().len(), expected.len());
        for (unit, (data, key)) in clip.units().iter().zip(expected) {
            assert_eq!((&unit.data, unit.key), (&data, key));
        }
    }

    #[test]
    fn a_stream_no_decoder_can_start_is_refused() {
        assert!(Clip::parse(&[]).is_err());
        assert!(Clip::parse(&annex_b(&[&[0x68, 1], &[0x65, 0x88]])).is_err());
        assert!(Clip::parse(&annex_b(&[&[0x67, 1], &[0x65, 0x88]])).is_err());
        let no_key = annex_b(&[&[0x67, 1], &[0x68, 1], &[0x41, 0x9a]]);
        assert!(Clip::parse(&no_key).is_err());
    }

    /// The repo's own fixtures: four frames each (`core/fixtures/decode/README.md`).
    #[test]
    fn the_fixtures_are_four_pictures_each() {
        for name in [
            "h264-baseline-1080.h264",
            "h264-high-1080.h264",
            "h264-high-2160.h264",
        ] {
            let stream = fixture(name);
            let clip = Clip::parse(&stream).unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(clip.units().len(), 4, "{name}");
            assert!(clip.units()[0].key, "{name}");
            assert_eq!(clip.sps[4] & 0x1f, SPS, "{name}");
            assert_eq!(clip.pps[4] & 0x1f, PPS, "{name}");
        }
    }

    /// Round and round, time always forward; a new decoder starts at a key picture whatever was
    /// fed last.
    #[test]
    fn feeding_loops_forward_and_restarts_at_a_key_picture() {
        let (sps, pps) = ([0x67, 1], [0x68, 1]);
        // A clip that opens in the middle of something: its first picture is no place to start.
        let clip = Clip::parse(&annex_b(&[
            &sps,
            &pps,
            &[0x41, 0x9a, 1],
            &[0x65, 0x88, 2],
            &[0x41, 0x9a, 3],
        ]))
        .unwrap();
        let last = |unit: &AccessUnit| *unit.data.last().unwrap();
        let mut feeder = Feeder::new(30);
        let fed: Vec<_> = (0..4)
            .map(|_| {
                let (unit, time) = feeder.feed(&clip);
                (last(unit), time)
            })
            .collect();
        assert_eq!(fed, [(2, 0), (3, 33_333), (2, 66_666), (3, 99_999)]);
        feeder.feed(&clip);
        feeder.restart();
        let (unit, time) = feeder.feed(&clip);
        assert!(unit.key, "a new decoder was started on a delta picture");
        assert_eq!(time, 5 * 33_333, "time went back");
    }

    #[test]
    fn the_bars_fill_the_row_and_move() {
        let (width, height) = (640, 360);
        let row = |frame, y| {
            let mut row = Vec::new();
            bars_row(frame, y, width, height, &mut row);
            assert_eq!(row.len(), width * 4);
            row
        };
        let still = row(0, 100);
        for bar in BARS {
            assert!(still.chunks(4).any(|pixel| pixel == bar));
        }
        assert_ne!(still, row(8, 100), "the bars stand still");
        assert_eq!(still, row(32 * 8, 100), "one round");
        assert!(row(50, 100).chunks(4).all(|pixel| pixel == BARS[0]));
        assert!(row(0, 0).iter().all(|byte| *byte == 255), "the line");
        bars_row(3, 0, 0, 0, &mut Vec::new());
    }
}
