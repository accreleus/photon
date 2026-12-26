//! Android's capability report (ADR-0008 §2, #248): what the device's decoders say of themselves,
//! what a decode proved, which decoder is used, and the report made of it. Rules only: no NDK, no
//! JNI and no thread. `media_gstreamer::android::decode_support` asks for the proofs, and the shell
//! reports the result; a build without that engine reports no decoders.
//!
//! Two inputs, both from outside. The shell reads the list (`MediaCodecList` is Java, and core has
//! no JNI) into [`AndroidDecoderInfo`]s, in the system's order. The engine proves a decoder by
//! decoding a fixture of core's through it with no surface ([`AndroidProof`]).
//! [`AndroidQuestion::ask`] asks for a proof of one candidate after another and keeps the first
//! that gives a picture; [`Capabilities::android_mediacodec`] reports that and nothing else. The
//! engine opens the decoder that was kept. How long the asking may take, and what is kept when it
//! ends without an answer, is in [`choice`].
//!
//! **The height is a promise of 60 pictures a second.** The server and the launch options look at a
//! codec's height and at no rate or level, so the height reported is the tallest of [`HEIGHTS`] the
//! device says it decodes at 60. It says so for each size as a whole (`areSizeAndRateSupported`).
//! The limits of width and height taken one by one say less: many decoders swap the two, and most
//! also bound the blocks of a picture. A device that holds 60 at neither size gets no claim, for
//! H.264 either: the server has no step of 720p at 30 to offer it, and would offer 720p at 60.
//!
//! **The order departs from the approved design of #248**, which takes hardware decoders in the
//! system's order. Vendors list a low-latency decoder as one of its own, after the plain one (the
//! Pixel 5 does), so that order would never use it. Here the height reported comes first and low
//! latency second: hardware at 1080 with the `low-latency` key, at 1080 without it, at 720 with it,
//! at 720 without it, and then software in the same order, if it is allowed. Within each it is the
//! system's order.
//!
//! **The key is proved, not only listed.** On many phones the one hardware decoder has the feature
//! itself, and a decoder may list it and still fail with the key. So a decoder that lists it is
//! asked with the key first, and without it after the plain decoders of the same height. What is
//! claimed is what gave the picture. Of the [`MAX_PROOFS`] for each codec, one is kept for a proof
//! without the key.
//!
//! **A proof is the engine's own way of opening the decoder**, by the same name and with or without
//! the key as [`AndroidAttempt::low_latency`] says. A failed configure, a failed start and a decode
//! without a picture are all a failed proof ([`AndroidProofResult`]), and the next attempt in the
//! order is made. What a proof cannot show is the surface: it has none. A decoder that is proved and
//! then fails on the surface is the engine's to remember: the next choice puts it last
//! ([`AndroidDecoders::mark`]). Not out: with no other decoder it is still the best there is,
//! and what failed may have been the moment (another app that held the hardware).
//!
//! A list is what a vendor wrote. A name `AMediaCodec_createCodecByName` cannot take and a profile
//! nobody knows are left out, a decoder and its aliases are one, and a list that never ends costs
//! [`MAX_PROOFS`] decodes for each codec.

mod choice;
pub use choice::{AndroidCannot, AndroidChoice, AndroidDecoders, AndroidQuestion, CHOICE_LIMIT};

use std::cmp::Reverse;
use std::collections::BTreeMap;

use super::{
    AudioInfo, Capabilities, CodecMap, ControllerInfo, DecodeCodec, DecodeMatrix, DisplayInfo,
    InputInfo, Measurements, Metrics, OsInfo, REPORT_VERSION,
};

/// `metrics.render_path` of the Android engine.
pub const RENDER_PATH_ANDROID: &str = "gstreamer+mediacodec+surfaceview";

/// The heights a report may name, tallest first, each of a 16:9 picture. 1080 is the tallest the
/// Android client has been validated at, as on iOS and tvOS, whatever a device lists above it.
pub const HEIGHTS: [u32; 2] = [1080, 720];

/// Decoders asked for a proof, for each codec. Each is opened and decodes a fixture.
const MAX_PROOFS: usize = 4;

/// The longest decoder name taken. Real ones are under fifty bytes.
const MAX_NAME_BYTES: usize = 128;

/// The H.264 profiles a report names, in its spelling and order.
const H264_PROFILES: [&str; 3] = ["constrained-baseline", "main", "high"];

/// What a decoder says of one size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AndroidSizeSupport {
    /// `VideoCapabilities.isSizeSupported(width, height)`.
    pub size: bool,
    /// `VideoCapabilities.areSizeAndRateSupported(width, height, 60)`.
    pub at_60: bool,
}

/// One decoder for one MIME type, as `MediaCodecList` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndroidDecoderInfo {
    /// `MediaCodecInfo.getName()`.
    pub name: String,
    /// `getCanonicalName()` (API 29); `None` below that. Another name than `name` makes this entry
    /// an alias: the list has one for each older name of a decoder.
    pub canonical_name: Option<String>,
    /// `video/avc` or `video/hevc`; any other is no codec of ours.
    pub mime: String,
    /// `isHardwareAccelerated()` (API 29); below that, what the name tells ([`hardware_by_name`]).
    pub hardware: bool,
    /// Asked for 1920x1080 and 1280x720, in the order of [`HEIGHTS`].
    pub sizes: [AndroidSizeSupport; HEIGHTS.len()],
    /// `isFeatureSupported(FEATURE_LowLatency)` (API 30); false below it.
    pub low_latency: bool,
    /// The H.264 profiles it lists, in the report's spelling (`constrained-baseline`, `main`,
    /// `high`); empty for HEVC.
    pub profiles: Vec<String>,
    /// It lists a 10-bit profile (High 10, Main 10).
    pub ten_bit: bool,
}

/// The decode that proves a decoder: a fixture in `core/fixtures/decode`, of the size reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AndroidProof {
    H264At1080,
    H264At720,
    HevcAt1080,
}

/// One decoder to prove, as the engine would open it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AndroidAttempt<'a> {
    /// Its canonical name, for `AMediaCodec_createCodecByName`.
    pub decoder: &'a str,
    pub proof: AndroidProof,
    /// Set the `low-latency` format key.
    pub low_latency: bool,
}

impl AndroidAttempt<'_> {
    fn way(&self) -> AndroidWay {
        (self.decoder.to_string(), self.low_latency)
    }
}

/// How a proof ended. Only a picture proves anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AndroidProofResult {
    Picture,
    /// `AMediaCodec_createCodecByName` or `AMediaCodec_configure` failed.
    NotConfigured,
    /// `AMediaCodec_start` failed.
    NotStarted,
    /// It ran, and no picture came out in the probe's time.
    NoPicture,
    /// It did not come back in the time it had: it hangs, or the time was short.
    NoAnswer,
}

impl AndroidProof {
    pub fn fixture(self) -> &'static str {
        match self {
            AndroidProof::H264At1080 => "h264-high-1080.h264",
            AndroidProof::H264At720 => "h264-high-720.h264",
            AndroidProof::HevcAt1080 => "hevc-main-1080.h265",
        }
    }

    fn height(self) -> u32 {
        match self {
            AndroidProof::H264At1080 | AndroidProof::HevcAt1080 => 1080,
            AndroidProof::H264At720 => 720,
        }
    }

    /// The level that holds 60 pictures a second of this size.
    fn level(self) -> &'static str {
        match self {
            AndroidProof::H264At1080 => "4.2",
            AndroidProof::H264At720 => "3.2",
            AndroidProof::HevcAt1080 => "4.1",
        }
    }
}

/// What the report may say of one codec: the decoder chosen for it, after a decode proved it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndroidCodecClaim {
    /// The decoder the engine opens, by its canonical name.
    pub decoder: String,
    pub hardware: bool,
    /// What was decoded. The height and level reported are this proof's.
    pub proof: AndroidProof,
    /// It was proved with the `low-latency` format key, and the engine sets it.
    pub low_latency: bool,
    /// As reported.
    pub profiles: Vec<String>,
    /// Listed, not proved (the fixtures are 8-bit), and so not reported.
    pub ten_bit: bool,
}

/// The device's decoders as the engine will use them. `Default` claims nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AndroidDecode {
    pub h264: Option<AndroidCodecClaim>,
    pub hevc: Option<AndroidCodecClaim>,
    /// No decoder for H.264 yet, and one may still be found: what the report says of H.264
    /// meanwhile, unproved.
    pub h264_floor: Option<AndroidProof>,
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

/// Software or not, the height, and the way of opening it: the least is tried first.
type Place = (bool, Reverse<u32>, u8);

/// One way of opening one decoder: its canonical name, and whether the `low-latency` key is set.
pub type AndroidWay = (String, bool);

/// Whether a decoder is hardware by its name, for Android 9, which does not say. The names of the
/// software ones: Google's own, FFmpeg's in some vendors' builds, and two vendors' beside their
/// hardware. `arc.` is Chrome OS's, whose decoders are the machine's. A name of neither kind counts as
/// software.
fn hardware_by_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let starts = |prefixes: &[&str]| prefixes.iter().any(|prefix| name.starts_with(prefix));
    let software = starts(&["omx.google.", "omx.ffmpeg.", "c2.android.", "c2.google."])
        || name.contains(".sw.")
        || name.contains("swvdec");
    starts(&["omx.", "c2.", "arc."]) && !software
}

impl AndroidDecoderInfo {
    /// One line of the shell's list, its fields between tabs: the name, the canonical name (or
    /// nothing), the MIME type, then `1` or `0` for hardware (or nothing: Android does not say), for
    /// each of [`HEIGHTS`] the size and the size at 60, for low latency and for a 10-bit profile, and
    /// last the H.264 profiles between commas. `None`: it is not that.
    pub fn from_line(line: &str) -> Option<Self> {
        let flag = |field: &str| match field {
            "1" => Some(true),
            "0" => Some(false),
            _ => None,
        };
        let mut fields = line.split('\t');
        let [name, canonical, mime] = [fields.next()?, fields.next()?, fields.next()?];
        let hardware = match fields.next()? {
            "" => hardware_by_name(name),
            field => flag(field)?,
        };
        let mut sizes = [AndroidSizeSupport::default(); HEIGHTS.len()];
        for support in &mut sizes {
            support.size = flag(fields.next()?)?;
            support.at_60 = flag(fields.next()?)?;
        }
        let low_latency = flag(fields.next()?)?;
        let ten_bit = flag(fields.next()?)?;
        let profiles = fields.next()?.split(',').filter(|name| !name.is_empty());
        let profiles = profiles.map(str::to_string).collect();
        fields.next().is_none().then(|| AndroidDecoderInfo {
            name: name.to_string(),
            canonical_name: Some(canonical.to_string()).filter(|name| !name.is_empty()),
            mime: mime.to_string(),
            hardware,
            sizes,
            low_latency,
            profiles,
            ten_bit,
        })
    }

    /// The name of the decoder itself, which its aliases share.
    fn decoder(&self) -> &str {
        self.canonical_name.as_deref().unwrap_or(&self.name)
    }

    /// Whether it says it decodes a 16:9 picture of `height` lines at 60.
    fn holds_60_at(&self, height: u32) -> bool {
        HEIGHTS
            .into_iter()
            .zip(self.sizes)
            .any(|(listed, support)| listed == height && support.size && support.at_60)
    }

    /// Whether the NDK takes its name as a C string and it gives its pictures to anybody: a secure
    /// decoder (`….decoder.secure`, `….secure.low_latency`) is for protected content on a protected
    /// surface only. Either of its names tells.
    fn can_be_opened(&self) -> bool {
        let taken = |name: &str| {
            (1..=MAX_NAME_BYTES).contains(&name.len())
                && name.bytes().all(|byte| byte.is_ascii_graphic())
                && !name.to_ascii_lowercase().contains("secure")
        };
        taken(&self.name) && taken(self.decoder())
    }

    /// The proof to ask it for: at the tallest size it holds 60 at. `None`: it is no candidate.
    fn proof(&self, codec: Codec) -> Option<AndroidProof> {
        if !self.mime.eq_ignore_ascii_case(codec.mime()) || !self.can_be_opened() {
            return None;
        }
        let proofs: &[AndroidProof] = match codec {
            Codec::H264 => &[AndroidProof::H264At1080, AndroidProof::H264At720],
            Codec::Hevc => &[AndroidProof::HevcAt1080],
        };
        proofs
            .iter()
            .copied()
            .find(|proof| self.holds_60_at(proof.height()))
    }

    /// How to open it for `codec`, each way with its place in the order (the module docs). None: it
    /// is no candidate.
    fn attempts(&self, codec: Codec) -> impl Iterator<Item = (Place, AndroidAttempt<'_>)> {
        let ways: &[(u8, bool)] = if self.low_latency {
            &[(0, true), (2, false)]
        } else {
            &[(1, false)]
        };
        self.proof(codec).into_iter().flat_map(move |proof| {
            ways.iter().map(move |(way, low_latency)| {
                let attempt = AndroidAttempt {
                    decoder: self.decoder(),
                    proof,
                    low_latency: *low_latency,
                };
                ((!self.hardware, Reverse(proof.height()), *way), attempt)
            })
        })
    }

    fn claim(&self, codec: Codec, proved: AndroidAttempt<'_>) -> AndroidCodecClaim {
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
            decoder: proved.decoder.to_string(),
            hardware: self.hardware,
            proof: proved.proof,
            low_latency: proved.low_latency,
            profiles,
            ten_bit: self.ten_bit,
        }
    }
}

impl AndroidDecode {
    /// Nothing was proved. The probe may only have been early.
    pub fn is_empty(&self) -> bool {
        self.h264.is_none() && self.hevc.is_none()
    }
}

impl Capabilities {
    /// Build the report for the Android GStreamer + MediaCodec client from what `decode` proved.
    ///
    /// A build without the engine (`server_player::platform_has_media_engine`) claims no codec
    /// whatever the device can do, and neither does a device where nothing was proved: the report
    /// is what makes the host offer a rung. But for H.264 while a decoder may still be found
    /// ([`AndroidDecode::h264_floor`]), which is reported as Apple's is when its probe has no answer.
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
        let entry = |hw, profiles: Vec<String>, proof: AndroidProof| DecodeCodec {
            hw,
            profiles,
            levels: vec![proof.level().to_string()],
            max_height: proof.height(),
        };
        let claimed = |claim: &Option<AndroidCodecClaim>| {
            let claim = claim.as_ref().filter(|_| engine)?;
            Some(entry(claim.hardware, claim.profiles.clone(), claim.proof))
        };
        let floor = decode.h264_floor.filter(|_| engine);
        let floor = floor.map(|proof| entry(true, H264_PROFILES.map(str::to_string).into(), proof));
        let h264 = claimed(&decode.h264).or(floor);
        let hevc = claimed(&decode.hevc);
        let any = h264.is_some() || hevc.is_some();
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
            max_decode_height: [&h264, &hevc]
                .into_iter()
                .flatten()
                .map(|codec| codec.max_height)
                .min()
                .unwrap_or(0),
            decode: DecodeMatrix { h264, hevc },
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
