//! Android's capability report (ADR-0008 §2, #248): what the device's decoders say of themselves,
//! what a decode proved, which decoder is used, and the report made of it. Rules only: no NDK, no
//! JNI, no thread, and **not wired**. Until the engine plays, an Android build reports no decoders.
//!
//! Two inputs, both from outside. The shell reads the list (`MediaCodecList` is Java, and core has
//! no JNI) into [`AndroidDecoderInfo`]s, in the system's order. The engine proves a decoder by
//! decoding core's fixture through it (`h264-high-1080.h264`, `hevc-main-1080.h265`) with no
//! surface. [`AndroidDecode::choose`] asks for a proof of one candidate after another and keeps the
//! first that gives a picture; [`Capabilities::android_mediacodec`] reports that and nothing else.
//! An empty result may only mean "not now", so the caller keeps it with
//! [`super::cache_unless_empty`], and the engine opens the decoder the kept result names.
//!
//! A list is what a vendor wrote. A size of nothing, a name `AMediaCodec_createCodecByName` cannot
//! take, a profile nobody knows and an entry that comes twice are left out, and one that never ends
//! costs [`MAX_PROOFS`] decodes for each codec.

use std::collections::BTreeMap;

use super::{
    AudioInfo, Capabilities, CodecMap, ControllerInfo, DecodeCodec, DecodeMatrix, DisplayInfo,
    InputInfo, Measurements, Metrics, OsInfo, REPORT_VERSION,
};

/// `metrics.render_path` of the Android engine.
pub const RENDER_PATH_ANDROID: &str = "gstreamer+mediacodec+surfaceview";

/// The tallest picture the Android client has been validated at. A device that lists more is still
/// reported at this, as iOS and tvOS are at 1080.
pub const ANDROID_VALIDATED_HEIGHT: u32 = 1080;

/// Decoders asked for a proof, for each codec. Each is opened and decodes a fixture.
const MAX_PROOFS: usize = 4;

/// The longest decoder name taken. Real ones are under fifty bytes.
const MAX_NAME_BYTES: usize = 128;

/// The H.264 profiles a report names, in its spelling and order.
const H264_PROFILES: [&str; 3] = ["constrained-baseline", "main", "high"];

/// One decoder for one MIME type, as `MediaCodecList` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndroidDecoderInfo {
    /// `MediaCodecInfo.getName()`, what `AMediaCodec_createCodecByName` takes.
    pub name: String,
    /// `video/avc` or `video/hevc`; any other is no codec of ours.
    pub mime: String,
    /// `isHardwareAccelerated()` (API 29); below that, the shell's reading of the name.
    pub hardware: bool,
    /// `VideoCapabilities.getSupportedWidths().getUpper()`.
    pub max_width: u32,
    /// `VideoCapabilities.getSupportedHeights().getUpper()`.
    pub max_height: u32,
    /// `getSupportedFrameRatesFor(1920, 1080).getUpper()`, rounded down; 0 when it cannot say.
    pub fps_at_1080: u32,
    /// `isFeatureSupported(FEATURE_LowLatency)` (API 30); false below it.
    pub low_latency: bool,
    /// The H.264 profiles it lists, in the report's spelling (`constrained-baseline`, `main`,
    /// `high`); empty for HEVC.
    pub profiles: Vec<String>,
    /// It lists a 10-bit profile (High 10, Main 10).
    pub ten_bit: bool,
}

/// What the report may say of one codec: the decoder chosen for it, after a decode proved it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndroidCodecClaim {
    /// The decoder the engine opens, by name.
    pub decoder: String,
    pub hardware: bool,
    /// The tallest 16:9 picture the decoder lists, [`ANDROID_VALIDATED_HEIGHT`] at most.
    pub max_height: u32,
    /// Its listed rate at 1920x1080. The report has no field for it; it is for the log and the
    /// launch envelope.
    pub fps: u32,
    /// The engine sets the `low-latency` format key for this decoder.
    pub low_latency: bool,
    /// As reported.
    pub profiles: Vec<String>,
    /// Listed, not proved (both fixtures are 8-bit), and so not reported.
    pub ten_bit: bool,
}

/// The device's decoders as the engine will use them. `Default` claims nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AndroidDecode {
    pub h264: Option<AndroidCodecClaim>,
    pub hevc: Option<AndroidCodecClaim>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Codec {
    H264,
    Hevc,
}

impl Codec {
    fn mime(self) -> &'static str {
        match self {
            Codec::H264 => "video/avc",
            Codec::Hevc => "video/hevc",
        }
    }
}

impl AndroidDecoderInfo {
    /// The tallest 16:9 picture it takes, [`ANDROID_VALIDATED_HEIGHT`] at most.
    fn height(&self) -> u32 {
        let by_width = u64::from(self.max_width) * 9 / 16;
        let by_width = u32::try_from(by_width).unwrap_or(u32::MAX);
        by_width.min(self.max_height).min(ANDROID_VALIDATED_HEIGHT)
    }

    fn lists_1080p60(&self) -> bool {
        self.height() >= 1080 && self.fps_at_1080 >= 60
    }

    /// A name the NDK takes as a C string, of a decoder that gives its pictures to anybody: a
    /// `.secure` one is for protected content on a protected surface only.
    fn can_be_opened(&self) -> bool {
        (1..=MAX_NAME_BYTES).contains(&self.name.len())
            && self.name.bytes().all(|byte| byte.is_ascii_graphic())
            && !self.name.ends_with(".secure")
    }

    /// Whether to ask it for a proof.
    fn is_candidate(&self, codec: Codec) -> bool {
        self.mime.eq_ignore_ascii_case(codec.mime())
            && self.can_be_opened()
            && match codec {
                Codec::H264 => self.height() > 0,
                Codec::Hevc => self.lists_1080p60(),
            }
    }

    fn claim(&self, codec: Codec) -> AndroidCodecClaim {
        let profiles = match codec {
            Codec::H264 => H264_PROFILES
                .into_iter()
                .filter(|known| self.profiles.iter().any(|listed| listed == known))
                .map(str::to_string)
                .collect(),
            // What the fixture is, and so what was proved.
            Codec::Hevc => vec!["main".to_string()],
        };
        AndroidCodecClaim {
            decoder: self.name.clone(),
            hardware: self.hardware,
            max_height: self.height(),
            fps: self.fps_at_1080,
            low_latency: self.low_latency,
            profiles,
            ten_bit: self.ten_bit,
        }
    }
}

impl AndroidDecode {
    /// Choose a decoder for each codec from `listed`, and keep it only if `proved` says a decode
    /// through it gave a picture; otherwise ask the next.
    ///
    /// Hardware decoders in the system's order. Software ones only if `software_allowed` (an
    /// emulator, in a debug build: it may have no other), and after every hardware one. H.264
    /// first. HEVC is asked only of a decoder that lists 1080p at 60.
    pub fn choose(
        listed: &[AndroidDecoderInfo],
        software_allowed: bool,
        mut proved: impl FnMut(&AndroidDecoderInfo) -> bool,
    ) -> Self {
        let mut pick = |codec: Codec| {
            let of = |hardware: bool| {
                listed.iter().filter(move |decoder| {
                    decoder.hardware == hardware && decoder.is_candidate(codec)
                })
            };
            let software = of(false).filter(|_| software_allowed);
            let mut asked: Vec<&str> = Vec::new();
            for decoder in of(true).chain(software) {
                if asked.contains(&decoder.name.as_str()) {
                    continue;
                }
                if asked.len() == MAX_PROOFS {
                    break;
                }
                asked.push(&decoder.name);
                if proved(decoder) {
                    return Some(decoder.claim(codec));
                }
            }
            None
        };
        AndroidDecode {
            h264: pick(Codec::H264),
            hevc: pick(Codec::Hevc),
        }
    }

    /// Nothing was proved. The probe may only have been early: do not cache this.
    pub fn is_empty(&self) -> bool {
        self.h264.is_none() && self.hevc.is_none()
    }
}

impl Capabilities {
    /// Build the report for the Android GStreamer + MediaCodec client from what `decode` proved.
    ///
    /// A build without the engine (`server_player::platform_has_media_engine`) claims no codec
    /// whatever the device can do, and neither does a device where nothing was proved: the report
    /// is what makes the host offer a rung.
    pub fn android_mediacodec(
        client_name: impl Into<String>,
        os: OsInfo,
        display: Option<DisplayInfo>,
        measured: Measurements,
        controllers: Vec<ControllerInfo>,
        decode: &AndroidDecode,
    ) -> Self {
        Self::android_report(
            crate::server_player::platform_has_media_engine(),
            client_name.into(),
            os,
            display,
            measured,
            controllers,
            decode,
        )
    }

    /// [`Capabilities::android_mediacodec`] for a build that has the engine or not, so that a host's
    /// test can ask both.
    fn android_report(
        engine: bool,
        client_name: String,
        os: OsInfo,
        display: Option<DisplayInfo>,
        measured: Measurements,
        controllers: Vec<ControllerInfo>,
        decode: &AndroidDecode,
    ) -> Self {
        let h264 = decode.h264.as_ref().filter(|_| engine);
        let hevc = decode.hevc.as_ref().filter(|_| engine);
        let any = h264.is_some() || hevc.is_some();
        // `level` is the one that holds 1080p at 60, and is said only of a decoder that lists that.
        let entry = |claim: &AndroidCodecClaim, level: &str| DecodeCodec {
            hw: claim.hardware,
            profiles: claim.profiles.clone(),
            levels: if claim.max_height >= 1080 && claim.fps >= 60 {
                vec![level.to_string()]
            } else {
                Vec::new()
            },
            max_height: claim.max_height,
        };
        Capabilities {
            profiles: BTreeMap::new(),
            report_version: REPORT_VERSION,
            client_type: "native",
            client_name,
            client_version: crate::CLIENT_VERSION.to_string(),
            platform: "Android".to_string(),
            os,
            display,
            codecs: CodecMap {
                h264: h264.is_some(),
                hevc: hevc.is_some(),
                av1: false,
                vp9: false,
            },
            // The flat bound applies to every advertised codec: never let one overstate another.
            max_decode_height: [h264, hevc]
                .into_iter()
                .flatten()
                .map(|claim| claim.max_height)
                .min()
                .unwrap_or(0),
            decode: DecodeMatrix {
                h264: h264.map(|claim| entry(claim, "4.2")),
                hevc: hevc.map(|claim| entry(claim, "4.1")),
            },
            audio: AudioInfo {
                channels: 2,
                sample_rate: 48000,
                codecs: if any {
                    vec!["opus".to_string()]
                } else {
                    Vec::new()
                },
            },
            input: InputInfo { controllers },
            metrics: Metrics {
                render_path: if any { RENDER_PATH_ANDROID } else { "none" }.to_string(),
            },
            bandwidth_kbps: measured.bandwidth_kbps,
            rtt_ms: measured.rtt_ms,
            webtransport: None,
            webcodecs: None,
            webgpu: None,
        }
    }
}

#[cfg(test)]
mod tests;
