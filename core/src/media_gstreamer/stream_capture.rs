//! A bounded capture of the host's H.265 elementary stream, for diagnosis (#370).
//!
//! Off unless `PHOTON_VIDEO_DUMP_DIR` names a directory. When it does, the access units leaving
//! the H.265 parser (exactly what the decoder is handed) are written there as an Annex B file,
//! `h265-<unix ms>.h265`, one per session, until `PHOTON_VIDEO_DUMP_MB` megabytes (default 16)
//! have been written. Annex B is what `ffprobe` and `ffmpeg -bsf:v trace_headers` read, so the
//! file answers the questions the decoder cannot: how many slices each picture has,
//! `sps_max_num_reorder_pics`, and whether the host refreshes with IDRs or intra refresh.
//!
//! The parser's output is `hvc1`/`hev1` (length-prefixed NAL units, the parameter sets in the
//! caps' `hvcC` record) or byte-stream; the length-prefixed form is rewritten with start codes and
//! the `hvcC` parameter sets are written first, so the file decodes on its own.

use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gst::prelude::*;

const START_CODE: [u8; 4] = [0, 0, 0, 1];
const DEFAULT_MB: u64 = 16;

/// The capture's settings from the environment; `None` when capture is off.
fn settings() -> Option<(PathBuf, u64)> {
    let dir = std::env::var_os("PHOTON_VIDEO_DUMP_DIR").filter(|dir| !dir.is_empty())?;
    let mb = std::env::var("PHOTON_VIDEO_DUMP_MB")
        .ok()
        .and_then(|mb| mb.trim().parse::<u64>().ok())
        .filter(|mb| *mb > 0)
        .unwrap_or(DEFAULT_MB);
    Some((PathBuf::from(dir), mb * 1024 * 1024))
}

/// How the parser frames its output.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Framing {
    /// Start codes already: written as they are.
    ByteStream,
    /// `length_size`-byte big-endian lengths before each NAL unit.
    LengthPrefixed { length_size: usize },
}

/// The parameter sets and NAL length size an `hvcC` record carries (ISO/IEC 14496-15 §8.3.3).
fn parse_hvcc(record: &[u8]) -> Option<(usize, Vec<Vec<u8>>)> {
    let length_size = usize::from(*record.get(21)? & 0x03) + 1;
    let arrays = *record.get(22)?;
    let mut at = 23;
    let mut nals = Vec::new();
    for _ in 0..arrays {
        let count = u16::from_be_bytes([*record.get(at + 1)?, *record.get(at + 2)?]);
        at += 3;
        for _ in 0..count {
            let len = usize::from(u16::from_be_bytes([*record.get(at)?, *record.get(at + 1)?]));
            at += 2;
            nals.push(record.get(at..at + len)?.to_vec());
            at += len;
        }
    }
    Some((length_size, nals))
}

/// Rewrite one length-prefixed access unit with start codes. `None` if the lengths overrun it.
fn to_annex_b(access_unit: &[u8], length_size: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(access_unit.len() + 16);
    let mut at = 0;
    while at < access_unit.len() {
        let len = access_unit
            .get(at..at + length_size)?
            .iter()
            .fold(0usize, |len, byte| (len << 8) | usize::from(*byte));
        at += length_size;
        out.extend_from_slice(&START_CODE);
        out.extend_from_slice(access_unit.get(at..at + len)?);
        at += len;
    }
    Some(out)
}

struct Capture {
    file: File,
    path: PathBuf,
    framing: Option<Framing>,
    written: u64,
    budget: u64,
    done: bool,
}

impl Capture {
    /// The framing (and, for `hvc1`/`hev1`, the parameter sets to write first) from the caps.
    fn start(&mut self, caps: Option<gst::Caps>) -> Option<Vec<u8>> {
        let structure = caps.as_ref()?.structure(0)?.to_owned();
        let format = structure.get::<String>("stream-format").unwrap_or_default();
        if format == "byte-stream" {
            self.framing = Some(Framing::ByteStream);
            return Some(Vec::new());
        }
        let record = structure.get::<gst::Buffer>("codec_data").ok()?;
        let map = record.map_readable().ok()?;
        let (length_size, nals) = parse_hvcc(map.as_slice())?;
        self.framing = Some(Framing::LengthPrefixed { length_size });
        Some(
            nals.iter()
                .flat_map(|nal| START_CODE.iter().chain(nal))
                .copied()
                .collect(),
        )
    }

    fn write(&mut self, bytes: &[u8]) {
        if self.done {
            return;
        }
        if self.written + bytes.len() as u64 > self.budget || self.file.write_all(bytes).is_err() {
            self.done = true;
            crate::log_line!(
                "photon-gstreamer: stream capture closed at {} bytes: {}",
                self.written,
                self.path.display()
            );
            return;
        }
        self.written += bytes.len() as u64;
    }
}

/// Capture the H.265 access units leaving `parser_src`, when `PHOTON_VIDEO_DUMP_DIR` asks for it.
pub(super) fn attach_h265(parser_src: &gst::Pad) {
    let Some((dir, budget)) = settings() else {
        return;
    };
    let stamp = crate::timing::SystemTime::now()
        .duration_since(crate::timing::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    let path = dir.join(format!("h265-{stamp}.h265"));
    let file = match std::fs::create_dir_all(&dir).and_then(|()| File::create(&path)) {
        Ok(file) => file,
        Err(error) => {
            crate::log_line!(
                "photon-gstreamer: stream capture not started ({}): {error}",
                path.display()
            );
            return;
        }
    };
    crate::log_line!(
        "photon-gstreamer: stream capture on, up to {} MB: {}",
        budget / (1024 * 1024),
        path.display()
    );
    let capture = Arc::new(Mutex::new(Capture {
        file,
        path,
        framing: None,
        written: 0,
        budget,
        done: false,
    }));
    parser_src.add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
        let Some(buffer) = info.buffer() else {
            return gst::PadProbeReturn::Ok;
        };
        let Ok(mut capture) = capture.lock() else {
            return gst::PadProbeReturn::Ok;
        };
        if capture.done {
            return gst::PadProbeReturn::Ok;
        }
        if capture.framing.is_none() {
            match capture.start(pad.current_caps()) {
                Some(head) => capture.write(&head),
                None => {
                    capture.done = true;
                    crate::log_line!(
                        "photon-gstreamer: stream capture stopped: the parser's caps carry no \
                         usable stream-format/codec_data"
                    );
                    return gst::PadProbeReturn::Ok;
                }
            }
        }
        let Ok(map) = buffer.map_readable() else {
            return gst::PadProbeReturn::Ok;
        };
        match capture.framing.clone() {
            Some(Framing::ByteStream) => capture.write(map.as_slice()),
            Some(Framing::LengthPrefixed { length_size }) => {
                if let Some(annex_b) = to_annex_b(map.as_slice(), length_size) {
                    capture.write(&annex_b);
                }
            }
            None => {}
        }
        gst::PadProbeReturn::Ok
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal `hvcC`: the 22-byte fixed part (lengthSizeMinusOne 3), two arrays (VPS, SPS)
    /// with one NAL unit each.
    fn hvcc() -> Vec<u8> {
        let mut record = vec![0u8; 21];
        record[0] = 1;
        record.push(0xfc | 3);
        record.push(2);
        for (kind, nal) in [
            (32u8, vec![0x40, 0x01, 0xaa]),
            (33, vec![0x42, 0x01, 0xbb, 0xcc]),
        ] {
            record.push(0x80 | kind);
            record.extend_from_slice(&1u16.to_be_bytes());
            record.extend_from_slice(&(nal.len() as u16).to_be_bytes());
            record.extend_from_slice(&nal);
        }
        record
    }

    #[test]
    fn the_hvcc_record_gives_its_length_size_and_parameter_sets() {
        let (length_size, nals) = parse_hvcc(&hvcc()).unwrap();
        assert_eq!(length_size, 4);
        assert_eq!(nals, [vec![0x40, 0x01, 0xaa], vec![0x42, 0x01, 0xbb, 0xcc]]);
        assert!(
            parse_hvcc(&hvcc()[..25]).is_none(),
            "a truncated record is refused"
        );
    }

    #[test]
    fn a_length_prefixed_access_unit_becomes_annex_b() {
        // Two slices of one picture: the slice count survives the rewrite.
        let au = [0, 0, 0, 2, 0x26, 0x01, 0, 0, 0, 3, 0x02, 0x01, 0xd0];
        assert_eq!(
            to_annex_b(&au, 4).unwrap(),
            [0, 0, 0, 1, 0x26, 0x01, 0, 0, 0, 1, 0x02, 0x01, 0xd0]
        );
        assert!(
            to_annex_b(&au[..8], 4).is_none(),
            "an overrun length is refused"
        );
    }

    #[test]
    fn capture_is_off_unless_a_directory_is_named() {
        // The variable is unset in the test environment; nothing in the tests sets it.
        if std::env::var_os("PHOTON_VIDEO_DUMP_DIR").is_none() {
            assert!(settings().is_none());
        }
    }
}
