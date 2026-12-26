//! Native capability report builder (`native-client.md`, P3/SPT-07 / P9-07).
//!
//! Produces the `capabilities` object the native client POSTs to `/v1/me/devices` at login,
//! so the control plane's SPT-07 launch envelope (safe_ceiling from downlink, RTT-class
//! playout0 bump) and the profile-eligibility gate can shape native sessions the same way they
//! shape the browser. The report is an **additive superset of the web probe**
//! (`web/src/webrtc/capability.ts` `probeCapabilities`) — see `protocol/native-client.md`.
//!
//! ## What lives here vs. the shell
//!
//! This module is **pure**: it assembles the report JSON from (a) the static decode truths a
//! macOS VideoToolbox client knows at build time and (b) measured network/display values the
//! *shell* supplies. The actual measurement I/O — the warm min-of-N RTT probe and the downlink
//! estimate — is platform networking and lives in the shell (Swift `URLSession`; `reqwest` in
//! the headless harness), because the core stays networking-free. The shell measures, calls
//! [`Capabilities::macos_videotoolbox`], and POSTs the result via
//! [`crate::control::Client::post_device_capabilities`].
//!
//! ## The "unmeasured → don't synthesize" rule (#146/#147)
//!
//! A number we could not measure is reported as JSON `null`, **never** a fabricated low value:
//! the server treats `null`/absent as "unmeasured → default tier", but a fake low number would
//! floor-tier the user. [`Measurements::new`] enforces this defensively — an implausibly low or
//! non-positive value is normalised to `None` (mirrors the server's `< 100 kbps` probe-artifact
//! guard in `LatestProbe` and the web probe's `null`-on-failure contract).

use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

use crate::control::DeviceUpsert;

/// Android's report (`Capabilities::android_mediacodec`), from what its decoders say and a decode
/// proved. A build without the engine reports no decoders ([`Capabilities::macos_videotoolbox`]).
#[cfg(any(target_os = "android", test))]
mod android;
#[cfg(any(target_os = "android", test))]
pub use android::{
    AndroidAttempt, AndroidCannot, AndroidChoice, AndroidCodecClaim, AndroidDecode,
    AndroidDecoderInfo, AndroidDecoders, AndroidProof, AndroidProofResult, AndroidQuestion,
    AndroidSizeSupport, AndroidWay, CHOICE_LIMIT as ANDROID_CHOICE_LIMIT,
    HEIGHTS as ANDROID_HEIGHTS, RENDER_PATH_ANDROID,
};

/// Append-only schema version of this report (`native-client.md` §Versioning). `1` for the
/// first native producer.
pub const REPORT_VERSION: u32 = 1;

/// The receive/decode/present path this client implements, reported in `metrics.render_path`.
///
/// Derived from the engine actually compiled in rather than hard-coded: with `gstreamer-macos`
/// the shipping path is GStreamer's `webrtcbin` answerer into VideoToolbox and Metal. A build
/// with neither macOS media feature compiled in reports a value that never claims a decode path
/// it cannot run — hard-coding the GStreamer string here once cost the server an untrue tiering
/// signal from a build that did not actually ship it (POL-33). [`Capabilities::with_render_path`]
/// overrides it when a shell knows better than the feature flags do.
pub const RENDER_PATH_MACOS: &str = if cfg!(feature = "gstreamer-macos") {
    "gstreamer+videotoolbox+metal"
} else {
    "none"
};

/// The receive/decode/present path the Linux client implements, reported in `metrics.render_path`.
pub const RENDER_PATH_LINUX: &str = "gstreamer+nvcodec-or-va+gtk4paintablesink";

/// Which codecs this machine can decode **in hardware**, as observed from the media engine's own
/// element registry rather than assumed from the platform.
///
/// The client refuses to decode a certified profile in software, so a codec that is `false` here
/// is a codec this device genuinely cannot play — reporting it as available would have the server
/// tier a session the client would then fail to start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HardwareDecode {
    pub h264: bool,
    pub hevc: bool,
    pub av1: bool,
    /// Tallest frame the client will accept. Not probed: it is the resolution the client has been
    /// validated at, which is the honest bound to advertise.
    pub max_height: u32,
}

/// Below this, a downlink estimate is a probe artifact, not a measurement — no client that can
/// run WebRTC at all sits under 100 kbps. Mirrors the server's `LatestProbe` guard so a bad
/// probe falls back to the default tier instead of floor-tiering the user (#146).
const MIN_PLAUSIBLE_BANDWIDTH_KBPS: i64 = 100;

/// The flat codec-acceptance map — the **eligibility surface** shared with the web probe
/// (`profile.Probe.Codecs`). A closed set of four keys by contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CodecMap {
    /// H.264 decodable. The only launchable codec today.
    pub h264: bool,
    /// HEVC decodable (VideoToolbox decodes HEVC on Apple Silicon).
    pub hevc: bool,
    /// AV1 decodable.
    ///
    /// **Kept `false` on macOS deliberately, not by neglect.** Apple Silicon from M3 up decodes
    /// AV1 in hardware (`VTIsHardwareDecodeSupported(av01)` is `true` on an M4 Pro), but the AV1
    /// path crashes: GStreamer 1.28.6's `libgstapplemedia.dylib` null-dereferences in
    /// `create_format_description_from_codec_data` on the first frame handed to `vtdec`, taking
    /// the process with it — and a SIGSEGV bypasses every cleanup path, so it leaks the server
    /// session too. Measured on gpu-test 2026-09-03; see
    /// `docs/evidence/ncr-07-codecs-gpu-test-2026-09-03.md`. Advertising AV1 here is what makes the
    /// host offer the rung, so this field is the thing standing between the fleet and that crash.
    ///
    /// The crash itself is now guarded — `guard_av1_codec_data` in the GStreamer candidate
    /// refuses the branch with a decode error instead of letting the process die — but a refused
    /// stream is still an unplayable one, so this stays `false` until AV1 can actually decode.
    /// See `docs/evidence/av1-vtdec-codec-data-2026-09-03.md` for what is missing.
    pub av1: bool,
    /// VP9 decodable.
    pub vp9: bool,
}

/// Whether a VideoToolbox client advertises HEVC (#116, ADR-0002): only with Photon's patched
/// `applemedia`, which sizes the HEVC reorder queue from the stream's SPS. The stock `vtdec_hw`
/// holds 16 frames before the first (267 ms at 60 fps), and the capability report is what makes
/// the host offer the rung, so a stock build reports no HEVC and the host sends H.264.
///
/// `PHOTON_ALLOW_STOCK_HEVC` advertises it on the stock plugin for an A/B run, in a debug build
/// only: a release build ignores it, so a signed release can never offer the stock hold.
pub fn hevc_advertised(
    patched_applemedia: bool,
    stock_override: bool,
    release_build: bool,
) -> bool {
    patched_applemedia || (stock_override && !release_build)
}

impl CodecMap {
    /// What the VideoToolbox client decodes whatever the engine says: H.264, the protocol's floor,
    /// and HEVC off tvOS (where the stock plugin's hold withholds it until a probe proves
    /// otherwise). AV1 and VP9 are `false` here: AV1 is a question for the engine
    /// ([`Capabilities::macos_videotoolbox`] asks it), VP9 is never claimed.
    ///
    /// A constant, so a shell can decide something from it (whether it offers Launch) before any
    /// engine exists, without building the capability report, which initializes GStreamer.
    pub const fn videotoolbox_floor() -> Self {
        CodecMap {
            h264: true,
            // Android: its engine reports what it proved (`android_mediacodec`). This is what the
            // fake engine's seeds claim there.
            hevc: !cfg!(any(
                target_os = "ios",
                target_os = "tvos",
                target_os = "android"
            )),
            av1: false,
            vp9: false,
        }
    }

    /// Nothing decodable (a build with no media engine).
    pub const fn none() -> Self {
        CodecMap {
            h264: false,
            hevc: false,
            av1: false,
            vp9: false,
        }
    }
}

/// One entry of the richer per-codec `decode` matrix — **forward-data only**, not an
/// eligibility gate (`native-client.md` §Decode capability).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DecodeCodec {
    /// Hardware decode available (the web probe cannot tell HW from SW; a native client can).
    pub hw: bool,
    /// Decodable profiles, e.g. `["constrained-baseline","main","high"]`.
    pub profiles: Vec<String>,
    /// Decodable levels, e.g. `["4.2","5.1"]`.
    pub levels: Vec<String>,
    /// Per-codec max decode height.
    pub max_height: u32,
}

/// Best-effort OS detail (`{ name, version, arch }`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OsInfo {
    /// e.g. `"macOS"`.
    pub name: String,
    /// e.g. `"15.5"`.
    pub version: String,
    /// CPU architecture, e.g. `"arm64"` / `"x86_64"`.
    pub arch: String,
}

/// Display geometry. Native-detectable `hdr`/`vrr` are optional forward-data; `refresh_hz` is
/// omitted when not measurable (the web rule).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct DisplayInfo {
    /// Physical pixel width.
    pub width: u32,
    /// Physical pixel height.
    pub height: u32,
    /// Backing scale factor.
    pub device_pixel_ratio: f64,
    /// Refresh rate; omitted when not measurable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_hz: Option<f64>,
    /// HDR-capable display (forward-data).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hdr: Option<bool>,
    /// Variable-refresh-rate display (forward-data).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vrr: Option<bool>,
}

/// The measured network values the shell probes at login. Construct via [`Measurements::new`]
/// so the "unmeasured → don't synthesize" guard is always applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Measurements {
    /// Round-trip time in ms (warm min-of-N), or `None` when unmeasured.
    pub rtt_ms: Option<i64>,
    /// Downstream bandwidth in kbps, or `None` when unmeasured.
    pub bandwidth_kbps: Option<i64>,
}

impl Measurements {
    /// Build from raw probe results, normalising implausible/non-positive values to `None`
    /// (the #146/#147 rule). A `bandwidth_kbps` below [`MIN_PLAUSIBLE_BANDWIDTH_KBPS`] and a
    /// non-positive `rtt_ms` are treated as **unmeasured**, never reported as a low number.
    pub fn new(rtt_ms: Option<i64>, bandwidth_kbps: Option<i64>) -> Self {
        Measurements {
            rtt_ms: rtt_ms.filter(|&r| r > 0),
            bandwidth_kbps: bandwidth_kbps.filter(|&b| b >= MIN_PLAUSIBLE_BANDWIDTH_KBPS),
        }
    }

    /// Both values unmeasured (e.g. the probe was skipped or failed entirely).
    pub fn unmeasured() -> Self {
        Measurements {
            rtt_ms: None,
            bandwidth_kbps: None,
        }
    }
}

/// The richer per-codec decode matrix (forward-data). H.264 is the only populated entry today.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct DecodeMatrix {
    #[serde(skip_serializing_if = "Option::is_none")]
    h264: Option<DecodeCodec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hevc: Option<DecodeCodec>,
}

/// Audio output capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct AudioInfo {
    channels: u32,
    sample_rate: u32,
    codecs: Vec<String>,
}

/// One connected controller entry in `input.controllers[]` (`native-client.md` §Input):
/// `{ type, rumble, haptics, player }`. Populated by the shell's `GCController` probe at
/// capability-report build time (`plan-2026-07-14-client-next.md` Track D step 3); this module
/// owns only the report *shape* — the probe (connect/disconnect, haptics support, player index)
/// is platform code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ControllerInfo {
    /// Controller product category / type string, e.g. `"xbox_one"` / `"dualsense"`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Dual-rumble actuator present (forward-data). Actuation ships only after the D5
    /// force-feedback amendment is signed off (`native-client-spec.md` §5.1); this field is
    /// advertisement only.
    pub rumble: bool,
    /// DualSense-style haptics/adaptive-trigger support present (forward-data, same D5 gate).
    pub haptics: bool,
    /// Player/slot index this controller is assigned (matches the `gp` wire message's `i`,
    /// `input.md`); `-1` when unassigned.
    pub player: i32,
}

/// The `input` capability sub-object (`native-client.md` §Input). Only `controllers[]` is
/// populated by this Track-D increment — `raw_mouse`/`keyboard`/`high_rate_input` are a
/// separate, not-yet-implemented increment and are deliberately left out rather than guessed at
/// here (unknown/absent fields round-trip fine per the sanitizer's additive contract).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct InputInfo {
    controllers: Vec<ControllerInfo>,
}

/// The static render-path metric reported at login (the live g2g/decode metrics stream later,
/// per-session, not from the login probe).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Metrics {
    render_path: String,
}

/// A complete native capability report (`native-client.md`). Serializes to the `capabilities`
/// object of `POST /v1/me/devices`. The flat [`CodecMap`] + `max_decode_height` are the stable
/// eligibility surface; `bandwidth_kbps`/`rtt_ms` feed the SPT-07 launch envelope; everything
/// else is forward-data.
/// Playback observations for a resolved rung. Unmeasured certification fields stay absent.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ProfileCertification {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub h264_profile_decoded: Option<String>,
    pub decode_pass: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub present_fps: Option<f64>,
    pub measured_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Capabilities {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    profiles: BTreeMap<String, ProfileCertification>,
    report_version: u32,
    client_type: &'static str,
    client_name: String,
    client_version: String,
    platform: String,
    os: OsInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    display: Option<DisplayInfo>,
    codecs: CodecMap,
    max_decode_height: u32,
    decode: DecodeMatrix,
    audio: AudioInfo,
    input: InputInfo,
    metrics: Metrics,
    /// `null` when unmeasured — never a synthesized number (#146/#147).
    bandwidth_kbps: Option<i64>,
    /// `null` when unmeasured.
    rtt_ms: Option<i64>,
    /// Amendment 54's probe keys, claimed only by [`Capabilities::with_webtransport`] (OF2-P).
    #[serde(skip_serializing_if = "Option::is_none")]
    webtransport: Option<WebTransportProbe>,
    #[serde(skip_serializing_if = "Option::is_none")]
    webcodecs: Option<WebCodecsProbe>,
    #[serde(skip_serializing_if = "Option::is_none")]
    webgpu: Option<WebGpuProbe>,
}

/// **The one switch for the WebTransport and PyroWave claims** (OF2-P,
/// `docs/spec/photon-pyrowave-webtransport.md` §8). It is on: the whole WebTransport path
/// (standard codec and PyroWave, fallback included) passed its Stage 3 gates. Turned off, no
/// report carries `webtransport`, `webcodecs` or `webgpu` and no WebTransport launch is played,
/// whatever the build can do, so the server plans every session onto WebRTC as before.
///
/// Code asks [`webtransport_ready`], which also checks this device, rather than the switch.
pub const WEBTRANSPORT_CLAIMS: bool = true;

/// Whether this client claims WebTransport and plays a session planned onto it: the switch is
/// on and [`WebTransportReadiness::ready`] holds here. The capability report and the launch
/// path both ask this, so a client that claims WebTransport always plays it, and one that
/// plays it has claimed it.
pub fn webtransport_ready() -> bool {
    WEBTRANSPORT_CLAIMS && WebTransportReadiness::probe().ready()
}

/// The browser build's claim (`claim_browser_webtransport`).
static BROWSER_WEBTRANSPORT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// The browser build claims WebTransport: its page proved `WebTransport` with datagrams and a
/// WebCodecs decoder for every codec this report claims, and its developer switch asked for it
/// (`?transport=webtransport`, as the web client's). The browser owns the connection, so this
/// is a runtime claim rather than a compiled-in one; a native build ignores it. With it on, the
/// report carries the WebTransport probe keys and a launch asks for WebTransport (the request's
/// `transport`, a developer switch per amendment 58), so an `opt_in` profile plans it there.
pub fn claim_browser_webtransport(on: bool) {
    BROWSER_WEBTRANSPORT.store(on, std::sync::atomic::Ordering::Release);
}

/// Whether the browser build has claimed WebTransport (`claim_browser_webtransport`).
pub fn browser_webtransport() -> bool {
    cfg!(target_family = "wasm") && BROWSER_WEBTRANSPORT.load(std::sync::atomic::Ordering::Acquire)
}

/// `webtransport` (`control-api.md` §The device probe).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct WebTransportProbe {
    pub available: bool,
    pub datagrams: bool,
}

/// `webcodecs`, catalog spelling: what the WebTransport path decodes. A native client decodes
/// with VideoToolbox, not WebCodecs; the keys mean the same thing for it (`native-client.md`'s
/// additive superset).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct WebCodecsProbe {
    pub h264: bool,
    pub hevc: bool,
    pub av1: bool,
    pub opus_decode: bool,
    pub opus_encode: bool,
}

/// `webgpu`: `available` is true when this client can present WebTransport frames and decode
/// PyroWave on the GPU (amendment 78 allows a native client to claim it so). `features` stays
/// empty: the server reads nothing from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WebGpuProbe {
    pub available: bool,
    pub features: Vec<String>,
}

/// What the WebTransport path can do on this device, as the engine found it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WebTransportReadiness {
    /// The `webtransport` feature is compiled in.
    pub transport: bool,
    /// The PyroWave decoder's pipelines built on this device's GPU.
    pub pyrowave_decoder: bool,
    /// The browser build claimed WebTransport ([`claim_browser_webtransport`]): its page
    /// carries the connection and decodes with WebCodecs, without PyroWave.
    pub browser: bool,
}

impl WebTransportReadiness {
    /// This build and device, probed once.
    pub fn probe() -> Self {
        WebTransportReadiness {
            transport: cfg!(all(
                feature = "webtransport",
                feature = "gstreamer-macos",
                target_os = "macos"
            )),
            pyrowave_decoder: pyrowave_decoder_ready(),
            browser: browser_webtransport(),
        }
    }

    /// The whole path runs here: the transport compiled in **and** the PyroWave decoder built,
    /// or the browser build's own path.
    pub fn ready(&self) -> bool {
        (self.transport && self.pyrowave_decoder) || self.browser
    }
}

#[cfg(all(target_os = "macos", feature = "gstreamer-macos"))]
fn pyrowave_decoder_ready() -> bool {
    crate::pyrowave::metal::decoder_available()
}

#[cfg(not(all(target_os = "macos", feature = "gstreamer-macos")))]
fn pyrowave_decoder_ready() -> bool {
    false
}

/// `POST /v1/me/devices` caps the body at 8 KB (`native-client.md`).
pub const REPORT_BODY_LIMIT_BYTES: usize = 8 * 1024;

/// The `platform` an Apple build reports. The iOS shell reaches the same constructor as macOS and
/// tvOS, and used to be reported as `"macOS"`.
#[cfg(not(target_os = "android"))]
fn apple_platform_name() -> &'static str {
    if cfg!(target_os = "tvos") {
        "tvOS"
    } else if cfg!(target_os = "ios") {
        "iOS"
    } else {
        "macOS"
    }
}

/// Android reaches the same constructor in a build without the media engine, and with the fake one. The
/// media engine's report is [`Capabilities::android_mediacodec`].
#[cfg(target_os = "android")]
const fn apple_platform_name() -> &'static str {
    "Android"
}

// No CI job runs an Android binary, so `cargo check` proves these for that target.
#[cfg(target_os = "android")]
const _: () = {
    assert!(matches!(apple_platform_name().as_bytes(), b"Android"));
    assert!(!CodecMap::videotoolbox_floor().hevc);
};

/// Return the cached value, or run `probe` and cache what it returns unless `is_empty` says it
/// found nothing.
///
/// A decode probe that finds no decoder is as likely to mean "not now" (the app started in the
/// background, the decoder was busy, a probe timed out) as "never". Caching that answer for the
/// life of the process would report no codecs and refuse every codec launch until relaunch, so an
/// empty result is returned but not kept, and the next caller probes again. The lock is held
/// while probing so concurrent callers wait for one probe rather than starting their own.
#[cfg_attr(
    not(any(
        all(
            any(target_os = "ios", target_os = "tvos"),
            feature = "gstreamer-macos"
        ),
        test
    )),
    allow(dead_code)
)]
pub(crate) fn cache_unless_empty<T: Clone>(
    cell: &crate::sync::Mutex<Option<T>>,
    is_empty: impl Fn(&T) -> bool,
    probe: impl FnOnce() -> T,
) -> T {
    let mut cached = cell.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(value) = cached.as_ref() {
        return value.clone();
    }
    let value = probe();
    if !is_empty(&value) {
        *cached = Some(value.clone());
    }
    value
}

impl Capabilities {
    /// This report without its network figures. A refresh-only re-post must not resend an RTT or
    /// bandwidth measured at login: the server stamps `measured_at` at upsert, so they would
    /// read as fresh.
    pub(crate) fn without_network_measurements(mut self) -> Self {
        self.rtt_ms = None;
        self.bandwidth_kbps = None;
        self
    }

    pub(crate) fn with_certifications(
        mut self,
        profiles: BTreeMap<String, ProfileCertification>,
    ) -> Self {
        self.profiles = profiles;
        self
    }

    /// The decode surface this report claims, as the flat eligibility map.
    ///
    /// Exposed so policy can retain it: an SDP offer naming a codec outside this set cannot
    /// produce a frame, and the launch watchdog needs to say so at the signaling stage rather
    /// than let the decode deadline blame the decoder (NCR-11).
    pub fn codecs(&self) -> CodecMap {
        self.codecs
    }

    /// Both reports claim the same decoders. What else they say, the network's figures above all,
    /// may differ.
    pub fn decodes_like(&self, other: &Self) -> bool {
        (self.codecs, self.max_decode_height, &self.decode)
            == (other.codecs, other.max_decode_height, &other.decode)
    }

    /// The report claims `webtransport` (available, with datagrams), which PyroWave needs.
    pub fn claims_webtransport(&self) -> bool {
        self.webtransport
            .is_some_and(|probe| probe.available && probe.datagrams)
    }

    /// The report claims `webgpu.available`, which PyroWave needs.
    pub fn claims_webgpu(&self) -> bool {
        self.webgpu.as_ref().is_some_and(|probe| probe.available)
    }

    pub fn decode_heights(&self) -> [u32; 3] {
        [
            self.decode.h264.as_ref().map_or(
                if self.codecs.h264 {
                    self.max_decode_height
                } else {
                    0
                },
                |c| c.max_height,
            ),
            // Older native reports carry a flat accepted-codec map and global decode bound,
            // without a rich per-codec matrix. Reuse that reported bound, not an invented one.
            self.decode.hevc.as_ref().map_or(
                if self.codecs.hevc {
                    self.max_decode_height
                } else {
                    0
                },
                |c| c.max_height,
            ),
            if self.codecs.av1 {
                self.max_decode_height
            } else {
                0
            },
        ]
    }

    /// Build the report for the macOS GStreamer + VideoToolbox + Metal client.
    ///
    /// Fills the static decode truths this client knows (HW H.264 incl. Main/High — the whole
    /// point of P1 — to level 5.1 at up to 2160p, render path) and stamps the supplied `os`,
    /// optional `display`, measured network values, and connected controllers (Track D step 3).
    /// `client_name` lets the harness and the shell identify themselves distinctly (e.g.
    /// `"quasar-native-macos"`).
    /// Whether to advertise AV1, asked of the media engine rather than assumed.
    ///
    /// Two things have to be true and neither implies the other: this Mac must decode AV1 in
    /// hardware (M3 and later), and the loaded `applemedia` plugin must be the patched build that
    /// can construct an `av1C` record for a stream that carries none — which every WebRTC AV1
    /// stream does. On a stock plugin the first frame is a null dereference that takes the
    /// process down, so a build with no engine, or with the stock plugin, must not advertise AV1
    /// no matter what the silicon supports.
    fn av1_decode_available() -> bool {
        #[cfg(all(target_os = "macos", feature = "gstreamer-macos"))]
        {
            crate::media_gstreamer::apple::av1_decode_available()
        }
        #[cfg(not(all(target_os = "macos", feature = "gstreamer-macos")))]
        {
            false
        }
    }

    /// Whether the macOS report advertises HEVC (#116). The floor says VideoToolbox decodes it; in
    /// an engine build the loaded plugin must also decode it without the stock 16-frame hold
    /// ([`hevc_advertised`]). A build with no engine keeps the floor: it plays nothing.
    fn hevc_decode_advertised() -> bool {
        #[cfg(all(target_os = "macos", feature = "gstreamer-macos"))]
        {
            CodecMap::videotoolbox_floor().hevc
                && crate::media_gstreamer::apple::hevc_low_latency_available()
        }
        #[cfg(not(all(target_os = "macos", feature = "gstreamer-macos")))]
        {
            CodecMap::videotoolbox_floor().hevc
        }
    }

    /// The report for the GStreamer engine this build links, with nothing on screen: what a
    /// command-line client posts. On Linux it claims what the engine's own decode probe found;
    /// everywhere else it is [`Self::macos_videotoolbox`].
    pub fn headless(client_name: impl Into<String>, os_version: impl Into<String>) -> Self {
        let os = |name: &str| OsInfo {
            name: name.to_owned(),
            version: os_version.into(),
            arch: std::env::consts::ARCH.to_owned(),
        };
        #[cfg(all(target_os = "linux", feature = "gstreamer-linux"))]
        {
            Self::linux_gstreamer(
                client_name,
                os("Linux"),
                None,
                Measurements::unmeasured(),
                Vec::new(),
                crate::media_gstreamer::linux::hardware_decode_support(2160),
            )
        }
        #[cfg(not(all(target_os = "linux", feature = "gstreamer-linux")))]
        {
            Self::macos_videotoolbox(
                client_name,
                os("macOS"),
                None,
                Measurements::unmeasured(),
                Vec::new(),
            )
            .with_render_path("gstreamer+videotoolbox+headless-null-sink")
        }
    }

    pub fn macos_videotoolbox(
        client_name: impl Into<String>,
        os: OsInfo,
        display: Option<DisplayInfo>,
        measured: Measurements,
        controllers: Vec<ControllerInfo>,
    ) -> Self {
        let report = Capabilities {
            profiles: BTreeMap::new(),
            report_version: REPORT_VERSION,
            client_type: "native",
            client_name: client_name.into(),
            client_version: crate::CLIENT_VERSION.to_string(),
            platform: apple_platform_name().to_string(),
            os,
            display,
            codecs: CodecMap {
                // AV1 and HEVC are the engine's to answer; the rest is static.
                av1: Self::av1_decode_available(),
                hevc: Self::hevc_decode_advertised(),
                ..CodecMap::videotoolbox_floor()
            },
            max_decode_height: if cfg!(any(target_os = "ios", target_os = "tvos")) {
                1080
            } else {
                2160
            },
            decode: DecodeMatrix {
                hevc: None,
                h264: Some(DecodeCodec {
                    hw: !cfg!(all(
                        any(target_os = "ios", target_os = "tvos"),
                        target_env = "sim"
                    )),
                    profiles: vec![
                        "constrained-baseline".to_string(),
                        "main".to_string(),
                        "high".to_string(),
                    ],
                    levels: vec!["4.2".to_string(), "5.1".to_string()],
                    max_height: if cfg!(any(target_os = "ios", target_os = "tvos")) {
                        1080
                    } else {
                        2160
                    },
                }),
            },
            audio: AudioInfo {
                channels: 2,
                sample_rate: 48000,
                codecs: vec!["opus".to_string()],
            },
            input: InputInfo { controllers },
            metrics: Metrics {
                render_path: if cfg!(target_os = "tvos") {
                    "gstreamer-metal-tvos"
                } else if cfg!(target_os = "ios") {
                    "gstreamer-metal-ios"
                } else {
                    RENDER_PATH_MACOS
                }
                .to_string(),
            },
            bandwidth_kbps: measured.bandwidth_kbps,
            rtt_ms: measured.rtt_ms,
            webtransport: None,
            webcodecs: None,
            webgpu: None,
        };
        let report = if webtransport_ready() {
            report.with_webtransport(WebTransportReadiness::probe())
        } else {
            report
        };
        #[cfg(all(
            any(target_os = "ios", target_os = "tvos"),
            feature = "gstreamer-macos"
        ))]
        {
            let evidence = crate::media_gstreamer::tvos_probe::evidence();
            // A decoder that works is not enough for HEVC: the stock plugin adds a 16-frame
            // hold (`hevc_low_latency_available`), so it is withheld and the host sends H.264.
            let hevc = if crate::media_gstreamer::apple::hevc_low_latency_available() {
                evidence.hevc
            } else {
                if evidence.hevc.is_some() {
                    crate::log_line!(
                        "photon-capability: HEVC withheld: stock applemedia holds 16 frames \
                         before the first decoded frame{}",
                        if cfg!(debug_assertions) {
                            " (PHOTON_ALLOW_STOCK_HEVC=1 overrides in a debug build)"
                        } else {
                            ""
                        }
                    );
                }
                None
            };
            return report.with_decode_evidence(evidence.h264, hevc);
        }
        // The static claims above are VideoToolbox's. An Android build that reports through here has
        // no engine to decode anything (`android_mediacodec` is the engine's report), so it must not
        // offer the server a codec.
        #[cfg(target_os = "android")]
        let report = report.without_decoders();
        #[cfg(not(all(
            any(target_os = "ios", target_os = "tvos"),
            feature = "gstreamer-macos"
        )))]
        report
    }

    /// Flat eligibility and richer decode data derive from the same successful decoder probes.
    ///
    /// The one exception is the H.264 floor. A probe that proves nothing about H.264 (a pull timed
    /// out, the decoder was busy, the app started in the background, `VTIsHardwareDecodeSupported`
    /// answered oddly) does not make an Apple TV unable to decode the protocol's mandatory codec:
    /// every Apple TV decodes H.264 in hardware, and the server treats H.264 as always decodable
    /// whatever the report says. Dropping it would leave a report with no video codec at all, which
    /// greys out every launch choice and fails any offer at signaling. So a missing H.264 result
    /// falls back to the static claim this report was built with (1080p, the conservative bound),
    /// loudly. HEVC has no such floor: it is advertised only when a decode proved it.
    #[cfg(any(
        all(
            any(target_os = "ios", target_os = "tvos"),
            feature = "gstreamer-macos"
        ),
        test
    ))]
    fn with_decode_evidence(
        mut self,
        h264: Option<DecodeCodec>,
        hevc: Option<DecodeCodec>,
    ) -> Self {
        let h264 = h264.or_else(|| {
            let floor = self.decode.h264.clone();
            crate::log_line!(
                "photon-capability: WARNING: the H.264 decode probe produced no evidence; \
                 advertising the static H.264 floor {floor:?} instead of a report with no H.264 \
                 (see the per-decode failures logged above)"
            );
            floor
        });
        self.codecs = CodecMap {
            h264: h264.is_some(),
            hevc: hevc.is_some(),
            av1: false,
            vp9: false,
        };
        // The flat bound applies to every advertised codec; never let one overstate another.
        self.max_decode_height = [h264.as_ref(), hevc.as_ref()]
            .into_iter()
            .flatten()
            .map(|c| c.max_height)
            .min()
            .unwrap_or(0);
        self.decode = DecodeMatrix { h264, hevc };
        self
    }

    /// Build the report for the Linux GStreamer + GTK4 client.
    ///
    /// Unlike the macOS constructor, the decode matrix is not a constant: on Linux "can this
    /// machine decode H.265?" is answered by which hardware decoder plugin registered, which
    /// depends on the GPU, the driver, and — inside a container — whether the driver volume was
    /// mounted. `hardware` carries that observation in from the engine
    /// (`media_gstreamer::linux::hardware_decode_support`), so the report describes the process
    /// that is running rather than the platform it was compiled for.
    ///
    /// A codec with no hardware decoder is reported as unsupported outright. There is no
    /// software entry, because the client will not build a software decode branch for a certified
    /// profile, and advertising one it would then refuse to use is worse than advertising none.
    pub fn linux_gstreamer(
        client_name: impl Into<String>,
        os: OsInfo,
        display: Option<DisplayInfo>,
        measured: Measurements,
        controllers: Vec<ControllerInfo>,
        hardware: HardwareDecode,
    ) -> Self {
        Capabilities {
            profiles: BTreeMap::new(),
            report_version: REPORT_VERSION,
            client_type: "native",
            client_name: client_name.into(),
            client_version: crate::CLIENT_VERSION.to_string(),
            platform: "Linux".to_string(),
            os,
            display,
            codecs: CodecMap {
                h264: hardware.h264,
                hevc: hardware.hevc,
                av1: hardware.av1,
                vp9: false,
            },
            max_decode_height: if hardware.h264 || hardware.hevc || hardware.av1 {
                hardware.max_height
            } else {
                0
            },
            decode: DecodeMatrix {
                hevc: None,
                h264: hardware.h264.then(|| DecodeCodec {
                    hw: true,
                    profiles: vec![
                        "constrained-baseline".to_string(),
                        "main".to_string(),
                        "high".to_string(),
                    ],
                    levels: vec!["4.2".to_string(), "5.1".to_string()],
                    max_height: hardware.max_height,
                }),
            },
            audio: AudioInfo {
                channels: 2,
                sample_rate: 48000,
                codecs: vec!["opus".to_string()],
            },
            input: InputInfo { controllers },
            metrics: Metrics {
                render_path: RENDER_PATH_LINUX.to_string(),
            },
            bandwidth_kbps: measured.bandwidth_kbps,
            rtt_ms: measured.rtt_ms,
            webtransport: None,
            webcodecs: None,
            webgpu: None,
        }
    }

    /// This report with HEVC advertised as `hevc` says, whatever the loaded plugin is (#116):
    /// for a test or a rig that models a client that decodes HEVC without the stock hold.
    pub fn with_hevc(mut self, hevc: bool) -> Self {
        self.codecs.hevc = hevc;
        // The WebTransport path decodes what the report decodes: never claim more there.
        if let Some(webcodecs) = self.webcodecs.as_mut() {
            webcodecs.hevc = webcodecs.hevc && hevc;
        }
        self
    }

    /// This report with AV1 claimed or not (and so not on the WebTransport path either).
    pub fn with_av1(mut self, av1: bool) -> Self {
        self.codecs.av1 = av1;
        if let Some(webcodecs) = self.webcodecs.as_mut() {
            webcodecs.av1 = webcodecs.av1 && av1;
        }
        self
    }

    /// The browser build's report (`shells/photon-web`): the page's own WebRTC, its codecs as the
    /// page measured them (`hevc`, `av1`; H.264 is the floor), the tallest picture it decodes
    /// smoothly (`max_height`), and whether its renderer probe obtained a WebGPU adapter and
    /// device (`webgpu`). A web client's identity (`client_type: "web"`), with no native decode
    /// matrix: the server keeps a web probe on its H.264 floor (constrained baseline), which every
    /// browser decodes. WebTransport and WebCodecs are claimed only while the page's developer
    /// switch claims WebTransport ([`claim_browser_webtransport`]), and then for H.264 alone;
    /// `webgpu` always reports the renderer probe's actual outcome.
    #[allow(clippy::too_many_arguments)]
    pub fn browser_webrtc(
        client_name: impl Into<String>,
        os: OsInfo,
        display: Option<DisplayInfo>,
        measured: Measurements,
        hevc: bool,
        av1: bool,
        max_height: u32,
        webgpu: bool,
    ) -> Self {
        let claimed = browser_webtransport();
        let report = Capabilities {
            profiles: BTreeMap::new(),
            report_version: REPORT_VERSION,
            client_type: "web",
            client_name: client_name.into(),
            client_version: crate::CLIENT_VERSION.to_string(),
            platform: "Web".to_string(),
            os,
            display,
            codecs: CodecMap {
                h264: true,
                hevc: hevc && !claimed,
                av1: av1 && !claimed,
                vp9: false,
            },
            max_decode_height: max_height,
            decode: DecodeMatrix {
                hevc: None,
                h264: None,
            },
            audio: AudioInfo {
                channels: 2,
                sample_rate: 48000,
                codecs: vec!["opus".to_string()],
            },
            input: InputInfo {
                controllers: Vec::new(),
            },
            metrics: Metrics {
                render_path: if claimed {
                    "browser+webtransport+webcodecs-canvas"
                } else {
                    "browser+webrtc+video-element"
                }
                .to_string(),
            },
            bandwidth_kbps: measured.bandwidth_kbps,
            rtt_ms: measured.rtt_ms,
            webtransport: None,
            webcodecs: None,
            webgpu: None,
        };
        let mut report = report.with_webtransport(WebTransportReadiness {
            transport: false,
            pyrowave_decoder: false,
            browser: claimed,
        });
        report.webgpu = webgpu.then(|| WebGpuProbe {
            available: true,
            features: Vec::new(),
        });
        report
    }

    /// This report with the WebTransport and PyroWave probe keys, when `ready` says the whole
    /// path runs here: the transport compiled in **and** the PyroWave decoder built on this
    /// device. Anything less claims nothing, so the server keeps the device on WebRTC
    /// (`device_no_webtransport`) rather than planning a session it would have to fall back
    /// from. The `webcodecs` codecs are the ones this report already decodes in hardware, which
    /// is what the WebTransport path decodes them with.
    ///
    /// Callers go through [`webtransport_ready`]; this takes the readiness as an argument so
    /// its shape is testable for any device.
    pub fn with_webtransport(mut self, ready: WebTransportReadiness) -> Self {
        if !ready.ready() {
            self.webtransport = None;
            self.webcodecs = None;
            self.webgpu = None;
            return self;
        }
        self.webtransport = Some(WebTransportProbe {
            available: true,
            datagrams: true,
        });
        self.webcodecs = Some(WebCodecsProbe {
            h264: self.codecs.h264,
            hevc: self.codecs.hevc,
            // The WebTransport path has no AV1 branch yet.
            av1: false,
            opus_decode: true,
            // The microphone over WebTransport (channel 0x05) is not built.
            opus_encode: false,
        });
        self.webgpu = Some(WebGpuProbe {
            available: true,
            features: Vec::new(),
        });
        self
    }

    /// Override the reported render path.
    ///
    /// The default is derived from the compiled-in engine; a shell that composes its own
    /// presentation path (a different sink, a headless harness run) says so here rather than
    /// letting the server infer a path the build does not have.
    pub fn with_render_path(mut self, render_path: impl Into<String>) -> Self {
        self.metrics.render_path = render_path.into();
        self
    }

    /// This report for a build with no media engine linked: nothing is decodable.
    ///
    /// The eligibility surface stays present, as `native-client.md` requires, and says so: every
    /// `codecs` entry `false` and `max_decode_height` 0, as [`Capabilities::linux_gstreamer`]
    /// reports a machine with no hardware decoder. The richer `decode` matrix and the audio codecs
    /// are emptied and the render path is `"none"`, so nothing claims a path the build cannot run.
    /// The server then refuses every rung for this device (`codec_not_supported`,
    /// `decode_height_too_low`) and its H.264 floor still resolves a launch to H.264, which the
    /// client cannot play: the launch ends at core's "no media engine" problem.
    pub fn without_decoders(mut self) -> Self {
        self.codecs = CodecMap {
            h264: false,
            hevc: false,
            av1: false,
            vp9: false,
        };
        self.max_decode_height = 0;
        self.decode = DecodeMatrix {
            h264: None,
            hevc: None,
        };
        self.audio.codecs = Vec::new();
        self.metrics.render_path = "none".to_string();
        self
    }

    /// Serialize to the `capabilities` JSON [`Value`].
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("Capabilities serializes (closed set of primitives)")
    }

    /// Wrap into a [`DeviceUpsert`] (`{ device_key, capabilities }`) ready for
    /// [`crate::control::Client::post_device_capabilities`] (the OpenAPI-generated
    /// `POST /v1/me/devices` request body, Track A3).
    pub fn into_device_report(mut self, device_key: impl Into<String>) -> DeviceUpsert {
        let device_key = device_key.into();
        // The server rejects a body over 8 KB, and a rejected report leaves the device with no
        // probe at all. The certifications are the only part that grows with use, so they are
        // what gives: shed them one at a time (last key first) until the body fits.
        loop {
            let report = DeviceUpsert::for_capabilities(device_key.clone(), self.to_value());
            let size = serde_json::to_vec(&report).map_or(0, |body| body.len());
            if size <= REPORT_BODY_LIMIT_BYTES || self.profiles.pop_last().is_none() {
                if size > REPORT_BODY_LIMIT_BYTES {
                    crate::log_line!(
                        "photon-capability: report is {size} bytes, over the \
                         {REPORT_BODY_LIMIT_BYTES} byte limit, with nothing left to trim"
                    );
                }
                return report;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::Mutex;
    use std::cell::Cell;

    /// A command-line client describes the system it was built for: the Linux engine's own probe
    /// on Linux, VideoToolbox elsewhere, and never a display.
    #[test]
    fn the_headless_report_is_this_systems_own() {
        let report = Capabilities::headless("harness", "1.0");
        let linux = cfg!(all(target_os = "linux", feature = "gstreamer-linux"));
        assert_eq!(report.os.name, if linux { "Linux" } else { "macOS" });
        assert_eq!(report.os.version, "1.0");
        assert!(report.display.is_none());
        #[cfg(all(target_os = "linux", feature = "gstreamer-linux"))]
        {
            let probed = crate::media_gstreamer::linux::hardware_decode_support(2160);
            assert_eq!(
                (report.codecs.h264, report.codecs.hevc, report.codecs.av1),
                (probed.h264, probed.hevc, probed.av1)
            );
        }
    }

    #[test]
    fn an_empty_probe_is_retried_rather_than_cached() {
        let cell: Mutex<Option<Vec<u32>>> = Mutex::new(None);
        let runs = Cell::new(0);
        let probe = |result: Vec<u32>| {
            runs.set(runs.get() + 1);
            result
        };
        assert!(cache_unless_empty(&cell, Vec::is_empty, || probe(vec![])).is_empty());
        assert!(cache_unless_empty(&cell, Vec::is_empty, || probe(vec![])).is_empty());
        assert_eq!(
            runs.get(),
            2,
            "an empty result must not stop the next probe"
        );
        assert_eq!(
            cache_unless_empty(&cell, Vec::is_empty, || probe(vec![1080])),
            vec![1080]
        );
        assert_eq!(runs.get(), 3);
    }

    #[test]
    fn a_probe_that_found_something_is_kept() {
        let cell: Mutex<Option<Vec<u32>>> = Mutex::new(None);
        assert_eq!(
            cache_unless_empty(&cell, Vec::is_empty, || vec![2160]),
            vec![2160]
        );
        assert_eq!(
            cache_unless_empty(&cell, Vec::is_empty, || panic!("must not probe again")),
            vec![2160]
        );
    }

    #[test]
    fn a_poisoned_cache_still_answers() {
        let cell: Mutex<Option<Vec<u32>>> = Mutex::new(Some(vec![1080]));
        let _ = std::panic::catch_unwind(|| {
            let _guard = cell.lock().unwrap();
            panic!("poison the cache");
        });
        assert_eq!(
            cache_unless_empty(&cell, Vec::is_empty, || panic!("must not probe again")),
            vec![1080]
        );
    }

    /// Runs on an Android device or emulator only; the host builds compile it out.
    #[cfg(target_os = "android")]
    #[test]
    fn an_android_build_names_itself_and_claims_no_decoder() {
        let report = Capabilities::macos_videotoolbox(
            "quasar-native-test",
            os(),
            None,
            Measurements::unmeasured(),
            vec![],
        );
        assert_eq!(report.platform, "Android");
        assert_eq!(report.codecs, CodecMap::none());
        assert_eq!(report.max_decode_height, 0);
        assert!(report.decode.h264.is_none() && report.decode.hevc.is_none());
        assert!(report.audio.codecs.is_empty());
        assert_eq!(report.metrics.render_path, "none");
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn the_host_build_reports_its_own_apple_platform() {
        let expected = if cfg!(target_os = "tvos") {
            "tvOS"
        } else if cfg!(target_os = "ios") {
            "iOS"
        } else {
            "macOS"
        };
        assert_eq!(apple_platform_name(), expected);
        let v = Capabilities::macos_videotoolbox(
            "quasar-native-test",
            os(),
            None,
            Measurements::unmeasured(),
            vec![],
        )
        .to_value();
        assert_eq!(v["platform"], expected);
    }

    /// ACC-41 / P06-015: the probe never claims WebTransport. A native client has no browser
    /// WebTransport, WebCodecs or WebGPU stack, and a key for any of them would let the server
    /// plan a WebTransport session this client cannot play (control-api.md amendment 54: the
    /// choice reads `webtransport.available` and `webcodecs.<codec>` from the device probe).
    /// Walks the whole value, so a key nested anywhere fails.
    fn assert_no_browser_probe_keys(name: &str, value: &Value) {
        const FORBIDDEN: [&str; 3] = ["webtransport", "webcodecs", "webgpu"];
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    assert!(
                        !FORBIDDEN.contains(&key.to_ascii_lowercase().as_str()),
                        "{name}: the report must not carry a `{key}` key"
                    );
                    assert_no_browser_probe_keys(name, child);
                }
            }
            Value::Array(items) => items
                .iter()
                .for_each(|item| assert_no_browser_probe_keys(name, item)),
            _ => {}
        }
    }

    /// The fixtures are checked on every platform, not only the one whose report is generated
    /// there, so a hand-edited golden cannot smuggle a browser key in on a different host.
    #[test]
    fn no_golden_capability_report_carries_a_webtransport_webcodecs_or_webgpu_key() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let mut checked = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if name.starts_with("capability-report-") && name.ends_with(".json") {
                let body: Value =
                    serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
                assert_no_browser_probe_keys(&name, &body);
                checked += 1;
            }
        }
        assert!(
            checked >= 3,
            "expected the golden report fixtures, saw {checked}"
        );
    }

    /// The browser build's own path claims WebTransport with neither the native transport nor
    /// a PyroWave decoder; the claim itself is the browser's, and a native build never makes it.
    #[test]
    fn the_browser_claim_alone_carries_the_probe_keys() {
        let ready = WebTransportReadiness {
            transport: false,
            pyrowave_decoder: false,
            browser: true,
        };
        assert!(ready.ready());
        let v = Capabilities::macos_videotoolbox(
            "photon-test",
            OsInfo {
                name: "Web".into(),
                version: "1".into(),
                arch: "wasm32".into(),
            },
            None,
            Measurements::unmeasured(),
            Vec::new(),
        )
        .with_webtransport(ready)
        // The order the browser report runs: the keys first (the constructor), then the codecs.
        .with_hevc(false)
        .with_av1(false)
        .to_value();
        assert_eq!(v["webtransport"]["datagrams"], true);
        assert_eq!(v["webcodecs"]["h264"], true);
        assert_eq!(v["webcodecs"]["hevc"], false);
        assert_eq!(v["codecs"]["av1"], false);
        assert!(!browser_webtransport(), "a native build never claims it");
    }

    #[test]
    fn browser_webrtc_webgpu_reflects_the_renderer_probe_outcome() {
        let os = OsInfo {
            name: "Web".into(),
            version: String::new(),
            arch: "wasm32".into(),
        };
        let with_gpu = Capabilities::browser_webrtc(
            "Photon (browser)",
            os.clone(),
            None,
            Measurements::unmeasured(),
            false,
            false,
            1080,
            true,
        );
        assert!(with_gpu.claims_webgpu());
        assert_eq!(with_gpu.to_value()["webgpu"]["available"], true);
        assert!(!with_gpu.claims_webtransport());

        let without_gpu = Capabilities::browser_webrtc(
            "Photon (browser)",
            os,
            None,
            Measurements::unmeasured(),
            false,
            false,
            1080,
            false,
        );
        assert!(!without_gpu.claims_webgpu());
        assert!(without_gpu.to_value().get("webgpu").is_none());
    }

    /// OF2-P: the report claims WebTransport exactly when the launch path plays it.
    #[test]
    fn the_claim_and_the_launch_path_share_one_predicate() {
        let report = Capabilities::macos_videotoolbox(
            "t",
            OsInfo {
                name: "macOS".into(),
                version: "26".into(),
                arch: "arm64".into(),
            },
            None,
            Measurements::unmeasured(),
            Vec::new(),
        )
        .to_value();
        assert_eq!(report.get("webtransport").is_some(), webtransport_ready());
        assert_eq!(crate::player::webtransport_playable(), webtransport_ready());
    }

    /// OF2-P: the claims appear only when the whole path is ready, and then mirror what the
    /// report decodes.
    #[test]
    fn webtransport_keys_are_claimed_only_when_the_transport_and_decoder_are_ready() {
        let base = || {
            Capabilities::macos_videotoolbox(
                "t",
                OsInfo {
                    name: "macOS".into(),
                    version: "26".into(),
                    arch: "arm64".into(),
                },
                None,
                Measurements::unmeasured(),
                Vec::new(),
            )
        };
        for ready in [
            WebTransportReadiness {
                transport: false,
                pyrowave_decoder: false,
                browser: false,
            },
            WebTransportReadiness {
                transport: true,
                pyrowave_decoder: false,
                browser: false,
            },
            WebTransportReadiness {
                transport: false,
                pyrowave_decoder: true,
                browser: false,
            },
        ] {
            let v = base().with_webtransport(ready).to_value();
            assert_no_browser_probe_keys("partial readiness", &v);
        }
        let v = base()
            .with_webtransport(WebTransportReadiness {
                transport: true,
                pyrowave_decoder: true,
                browser: false,
            })
            .to_value();
        assert_eq!(
            v["webtransport"],
            serde_json::json!({"available": true, "datagrams": true})
        );
        assert_eq!(v["webgpu"]["available"], true);
        assert_eq!(v["webcodecs"]["h264"], v["codecs"]["h264"]);
        assert_eq!(v["webcodecs"]["hevc"], v["codecs"]["hevc"]);
        assert_eq!(v["webcodecs"]["av1"], false);
        assert_eq!(v["webcodecs"]["opus_decode"], true);
        assert_eq!(v["webcodecs"]["opus_encode"], false);
        if !WEBTRANSPORT_CLAIMS {
            assert_no_browser_probe_keys("switch off", &base().to_value());
        }
    }

    #[test]
    fn the_key_walk_catches_a_nested_browser_key() {
        let nested = serde_json::json!({"a": [{"b": {"WebTransport": {"available": true}}}]});
        let caught = std::panic::catch_unwind(|| assert_no_browser_probe_keys("t", &nested));
        assert!(caught.is_err());
    }

    /// Compare a report body with its golden fixture. `client_version` changes with
    /// `CLIENT_VERSION`, so it is pinned before comparing. `UPDATE_GOLDEN=1` rewrites the fixture; CI must never set
    /// it, because the comparison then always passes.
    ///
    /// Fixtures show `codecs.hevc: true` with a `decode` entry for H.264 only. That is deliberate:
    /// `decode` carries per-codec profiles and levels, which the static probe does not know for
    /// HEVC or AV1, so none are invented. The flat `codecs` map is the eligibility surface.
    fn assert_golden(name: &str, report: Capabilities) {
        let mut body = serde_json::to_value(report.into_device_report("golden-device-key"))
            .expect("the report serializes");
        assert_no_browser_probe_keys(name, &body);
        let size = serde_json::to_vec(&body).unwrap().len();
        assert!(
            size <= REPORT_BODY_LIMIT_BYTES,
            "{name}: report body is {size} bytes, over the {REPORT_BODY_LIMIT_BYTES} byte limit"
        );
        body["capabilities"]["client_version"] = "GOLDEN".into();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        if std::env::var_os("UPDATE_GOLDEN").is_some() {
            let mut text = serde_json::to_string_pretty(&body).unwrap();
            text.push('\n');
            std::fs::write(&path, text).unwrap();
        }
        let golden: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap())
            .expect("the golden fixture is JSON");
        assert_eq!(
            body, golden,
            "{name} drifted; rerun with UPDATE_GOLDEN=1 if intended"
        );
    }

    fn golden_display() -> DisplayInfo {
        DisplayInfo {
            width: 3456,
            height: 2234,
            device_pixel_ratio: 2.0,
            refresh_hz: Some(120.0),
            hdr: Some(true),
            vrr: None,
        }
    }

    fn golden_controller() -> ControllerInfo {
        ControllerInfo {
            kind: "dualsense".into(),
            rumble: true,
            haptics: true,
            player: 0,
        }
    }

    /// Only the plain macOS build: tvOS/iOS and the GStreamer feature change the codec surface.
    #[test]
    #[cfg(all(target_os = "macos", not(feature = "gstreamer-macos")))]
    fn the_macos_report_matches_its_golden_fixture() {
        assert_golden(
            "capability-report-macos.json",
            Capabilities::macos_videotoolbox(
                "quasar-native-macos",
                os(),
                Some(golden_display()),
                Measurements::new(Some(6), None),
                vec![golden_controller()],
            ),
        );
    }

    /// Certifications grow with use. With far too many to fit, the production path sheds them
    /// until the body is under the cap, and what is left is pinned.
    #[test]
    fn a_report_with_too_many_certifications_is_trimmed_to_the_cap() {
        let profiles = (0..200)
            .map(|n| {
                (
                    format!("profile-{n:03}"),
                    ProfileCertification {
                        h264_profile_decoded: Some("high".into()),
                        decode_pass: true,
                        present_fps: Some(119.88),
                        measured_at: "2026-11-14T10:00:00Z".into(),
                    },
                )
            })
            .collect();
        let report = Capabilities::linux_gstreamer(
            "quasar-native-linux",
            linux_os(),
            Some(golden_display()),
            Measurements::new(Some(6), Some(250_000)),
            vec![golden_controller()],
            HardwareDecode {
                h264: true,
                hevc: true,
                av1: false,
                max_height: 2160,
            },
        )
        .with_certifications(profiles);
        let untrimmed = serde_json::to_vec(&report.to_value()).unwrap().len();
        assert!(
            untrimmed > REPORT_BODY_LIMIT_BYTES,
            "the fixture must overflow"
        );
        assert_golden("capability-report-linux-worst-case.json", report);
    }

    #[test]
    fn the_linux_report_matches_its_golden_fixture() {
        assert_golden(
            "capability-report-linux.json",
            Capabilities::linux_gstreamer(
                "quasar-native-linux",
                linux_os(),
                Some(golden_display()),
                Measurements::new(Some(6), Some(250_000)),
                vec![golden_controller()],
                HardwareDecode {
                    h264: true,
                    hevc: true,
                    av1: false,
                    max_height: 2160,
                },
            ),
        );
    }

    fn os() -> OsInfo {
        OsInfo {
            name: "macOS".into(),
            version: "15.5".into(),
            arch: "arm64".into(),
        }
    }

    fn linux_os() -> OsInfo {
        OsInfo {
            name: "Fedora Linux".into(),
            version: "44".into(),
            arch: "x86_64".into(),
        }
    }

    #[test]
    fn a_linux_report_names_linux_and_its_own_render_path() {
        let report = Capabilities::linux_gstreamer(
            "quasar-native-linux",
            linux_os(),
            None,
            Measurements::new(None, None),
            Vec::new(),
            HardwareDecode {
                h264: true,
                hevc: true,
                av1: true,
                max_height: 2160,
            },
        );
        let v = report.to_value();
        assert_eq!(v["platform"], "Linux");
        assert_eq!(v["metrics"]["render_path"], RENDER_PATH_LINUX);
        assert_eq!(v["codecs"]["h264"], true);
        assert_eq!(v["codecs"]["av1"], true);
        assert_eq!(v["decode"]["h264"]["hw"], true);
        assert_eq!(v["max_decode_height"], 2160);
        assert_eq!(report.decode_heights(), [2160, 2160, 2160]);
    }

    #[test]
    fn a_linux_report_with_no_hardware_decoder_advertises_no_codec_at_all() {
        // The client refuses to decode a certified profile in software, so "no hardware decoder"
        // must reach the server as "cannot play", not as a codec it would then fail to start.
        let report = Capabilities::linux_gstreamer(
            "quasar-native-linux",
            linux_os(),
            None,
            Measurements::new(None, None),
            Vec::new(),
            HardwareDecode {
                h264: false,
                hevc: false,
                av1: false,
                max_height: 2160,
            },
        );
        let v = report.to_value();
        assert_eq!(v["codecs"]["h264"], false);
        assert_eq!(v["max_decode_height"], 0);
        assert!(
            v["decode"].get("h264").is_none() || v["decode"]["h264"].is_null(),
            "a device with no hardware H.264 decoder must not publish a decode entry: {v}"
        );
    }

    /// A build with no media engine says it can decode nothing, with the eligibility surface
    /// still present (every `codecs` key, `max_decode_height`), and keeps everything else.
    #[test]
    fn a_report_without_decoders_claims_no_codec_and_no_render_path() {
        // A render path the build does not have, set first: without the macOS engine the default
        // is already "none", and the assertion below must not pass on that alone.
        let report = Capabilities::macos_videotoolbox(
            "photon-gpui-ios",
            os(),
            None,
            Measurements::new(Some(12), None),
            Vec::new(),
        )
        .with_render_path("metal");
        assert_eq!(report.to_value()["metrics"]["render_path"], "metal");
        let report = report.without_decoders();
        assert_eq!(
            report.codecs(),
            CodecMap {
                h264: false,
                hevc: false,
                av1: false,
                vp9: false
            }
        );
        assert_eq!(report.decode_heights(), [0, 0, 0]);
        let v = report.to_value();
        for codec in ["h264", "hevc", "av1", "vp9"] {
            assert_eq!(v["codecs"][codec], false, "{codec}: {v}");
        }
        assert_eq!(v["max_decode_height"], 0);
        assert_eq!(v["decode"], serde_json::json!({}));
        assert_eq!(v["audio"]["codecs"], serde_json::json!([]));
        assert_eq!(v["metrics"]["render_path"], "none");
        assert_eq!(v["client_name"], "photon-gpui-ios");
        assert_eq!(v["rtt_ms"], 12);
    }

    #[test]
    fn measurements_drop_implausible_bandwidth_as_unmeasured() {
        // A sub-100 kbps reading is a probe artifact (#146) → unmeasured, not a low number.
        let m = Measurements::new(Some(6), Some(42));
        assert_eq!(m.rtt_ms, Some(6));
        assert_eq!(m.bandwidth_kbps, None);
    }

    #[test]
    fn measurements_drop_nonpositive_rtt_as_unmeasured() {
        let m = Measurements::new(Some(0), Some(92_000));
        assert_eq!(m.rtt_ms, None);
        assert_eq!(m.bandwidth_kbps, Some(92_000));
    }

    #[test]
    fn measurements_keep_plausible_values() {
        let m = Measurements::new(Some(6), Some(92_000));
        assert_eq!(m.rtt_ms, Some(6));
        assert_eq!(m.bandwidth_kbps, Some(92_000));
    }

    #[test]
    fn report_advertises_native_high_decode_and_eligibility_surface() {
        let caps = Capabilities::macos_videotoolbox(
            "quasar-native-macos",
            os(),
            None,
            Measurements::new(Some(6), Some(92_000)),
            Vec::new(),
        );
        let v = caps.to_value();

        // Identity + version.
        assert_eq!(v["report_version"], 1);
        assert_eq!(v["client_type"], "native");
        assert_eq!(v["client_name"], "quasar-native-macos");

        // The eligibility surface: flat codecs map (gate) + max_decode_height.
        assert_eq!(v["codecs"]["h264"], true);
        assert_eq!(v["max_decode_height"], 2160);

        // The P1 payoff: native advertises HW H.264 Main/High decode (forward-data matrix).
        assert_eq!(v["decode"]["h264"]["hw"], true);
        let profiles = v["decode"]["h264"]["profiles"].as_array().unwrap();
        assert!(profiles.iter().any(|p| p == "high"));
        assert!(profiles.iter().any(|p| p == "main"));

        // The render path names the engine this build actually ships, not a fixed string
        // (POL-33): a build that did not compile in GStreamer must not claim it.
        assert_eq!(v["metrics"]["render_path"], RENDER_PATH_MACOS);
        let expected = if cfg!(feature = "gstreamer-macos") {
            "gstreamer+videotoolbox+metal"
        } else {
            "none"
        };
        assert_eq!(v["metrics"]["render_path"], expected);
    }

    /// What decides whether the app reports again: what the device decodes, and not how its network
    /// does at the moment.
    #[test]
    fn reports_are_told_apart_by_what_they_claim_to_decode() {
        let report = |measured| {
            Capabilities::macos_videotoolbox("photon", os(), None, measured, Vec::new())
                .with_hevc(true)
        };
        let first = report(Measurements::unmeasured());
        let measured = report(Measurements::new(Some(6), Some(92_000)));
        assert!(first.decodes_like(&measured));
        type Change = fn(&mut Capabilities);
        let changes: [(&str, Change); 7] = [
            ("codec", |report| report.codecs.av1 = !report.codecs.av1),
            ("height", |report| report.max_decode_height -= 1),
            ("no H.264", |report| report.decode.h264 = None),
            ("hw", |report| {
                let h264 = report.decode.h264.as_mut().unwrap();
                h264.hw = !h264.hw;
            }),
            ("profile", |report| {
                report.decode.h264.as_mut().unwrap().profiles.pop();
            }),
            ("level", |report| {
                report.decode.h264.as_mut().unwrap().levels.pop();
            }),
            ("H.264's height", |report| {
                report.decode.h264.as_mut().unwrap().max_height -= 1;
            }),
        ];
        for (what, change) in changes {
            let mut other = first.clone();
            change(&mut other);
            assert!(!first.decodes_like(&other), "{what}");
            assert!(!other.decodes_like(&first), "{what}");
        }
    }

    #[test]
    fn a_shell_can_override_the_render_path() {
        let caps = Capabilities::macos_videotoolbox(
            "quasar-native-macos",
            os(),
            None,
            Measurements::unmeasured(),
            Vec::new(),
        )
        .with_render_path("harness+null-sink");
        assert_eq!(
            caps.to_value()["metrics"]["render_path"],
            "harness+null-sink"
        );
    }

    #[test]
    fn unmeasured_network_serializes_as_null_not_a_number() {
        let caps = Capabilities::macos_videotoolbox(
            "quasar-native-macos",
            os(),
            None,
            Measurements::unmeasured(),
            Vec::new(),
        );
        let v = caps.to_value();
        // Keys present and explicitly null — the server reads null as "unmeasured → default tier".
        assert!(v.get("bandwidth_kbps").is_some());
        assert!(v["bandwidth_kbps"].is_null());
        assert!(v["rtt_ms"].is_null());
    }

    #[test]
    fn measured_network_serializes_as_numbers() {
        let caps = Capabilities::macos_videotoolbox(
            "quasar-native-macos",
            os(),
            None,
            Measurements::new(Some(6), Some(92_000)),
            Vec::new(),
        );
        let v = caps.to_value();
        assert_eq!(v["rtt_ms"], 6);
        assert_eq!(v["bandwidth_kbps"], 92_000);
    }

    #[test]
    fn display_is_omitted_when_absent_but_included_when_present() {
        let without = Capabilities::macos_videotoolbox(
            "c",
            os(),
            None,
            Measurements::unmeasured(),
            Vec::new(),
        )
        .to_value();
        assert!(without.get("display").is_none());

        let with = Capabilities::macos_videotoolbox(
            "c",
            os(),
            Some(DisplayInfo {
                width: 3456,
                height: 2234,
                device_pixel_ratio: 2.0,
                refresh_hz: Some(120.0),
                hdr: Some(true),
                vrr: Some(true),
            }),
            Measurements::unmeasured(),
            Vec::new(),
        )
        .to_value();
        assert_eq!(with["display"]["width"], 3456);
        assert_eq!(with["display"]["refresh_hz"], 120.0);
    }

    #[test]
    fn input_controllers_serialize_with_type_rumble_haptics_player() {
        let caps = Capabilities::macos_videotoolbox(
            "quasar-native-macos",
            os(),
            None,
            Measurements::unmeasured(),
            vec![
                ControllerInfo {
                    kind: "xbox_one".to_string(),
                    rumble: true,
                    haptics: false,
                    player: 0,
                },
                ControllerInfo {
                    kind: "dualsense".to_string(),
                    rumble: true,
                    haptics: true,
                    player: 1,
                },
            ],
        );
        let v = caps.to_value();
        let controllers = v["input"]["controllers"].as_array().unwrap();
        assert_eq!(controllers.len(), 2);
        assert_eq!(controllers[0]["type"], "xbox_one");
        assert_eq!(controllers[0]["rumble"], true);
        assert_eq!(controllers[0]["haptics"], false);
        assert_eq!(controllers[0]["player"], 0);
        assert_eq!(controllers[1]["type"], "dualsense");
        assert_eq!(controllers[1]["haptics"], true);
        assert_eq!(controllers[1]["player"], 1);
    }

    #[test]
    fn input_controllers_empty_when_none_connected() {
        let caps = Capabilities::macos_videotoolbox(
            "quasar-native-macos",
            os(),
            None,
            Measurements::unmeasured(),
            Vec::new(),
        );
        let v = caps.to_value();
        assert_eq!(v["input"]["controllers"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn into_device_report_wraps_device_key_and_fits_body_cap() {
        // 16 controllers — the native-client.md §Server-handling worst-case budget
        // (`input.controllers` ≈ 960 B) — so this test also re-verifies the ≈4.2 KB / 8 KB
        // total from the same section now that `input` is populated.
        let controllers: Vec<ControllerInfo> = (0..16)
            .map(|i| ControllerInfo {
                kind: "dualsense".to_string(),
                rumble: true,
                haptics: true,
                player: i,
            })
            .collect();
        let report = Capabilities::macos_videotoolbox(
            "quasar-native-macos",
            os(),
            Some(DisplayInfo {
                width: 3456,
                height: 2234,
                device_pixel_ratio: 2.0,
                refresh_hz: Some(120.0),
                hdr: Some(true),
                vrr: Some(true),
            }),
            Measurements::new(Some(6), Some(92_000)),
            controllers,
        )
        .into_device_report("dev-key-1");

        let body = serde_json::to_vec(&report).unwrap();
        // POST /v1/me/devices caps the body at 8 KB (native-client.md §Server handling).
        assert!(
            body.len() < 8 * 1024,
            "POST body {} bytes exceeds 8 KB cap",
            body.len()
        );

        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["device_key"], "dev-key-1");
        assert_eq!(v["capabilities"]["client_type"], "native");
    }
    #[test]
    fn real_decode_evidence_is_the_only_tvos_codec_and_height_claim() {
        let make = || {
            Capabilities::macos_videotoolbox(
                "photon-tvos",
                os(),
                None,
                Measurements::unmeasured(),
                vec![],
            )
        };
        let legacy = make();
        if legacy.codecs.hevc {
            assert_eq!(legacy.decode_heights()[1], legacy.max_decode_height,
                "a flat native HEVC claim uses its reported global bound when no richer matrix exists");
        }
        let h264 = DecodeCodec {
            hw: true,
            profiles: vec!["high".into()],
            levels: vec![],
            max_height: 1080,
        };
        let hevc = DecodeCodec {
            hw: true,
            profiles: vec!["main".into()],
            levels: vec![],
            max_height: 2160,
        };
        let proven = make()
            .with_decode_evidence(Some(h264), Some(hevc))
            .to_value();
        assert_eq!(proven["codecs"]["hevc"], true);
        assert_eq!(proven["codecs"]["av1"], false);
        assert_eq!(proven["max_decode_height"], 1080);
        assert_eq!(proven["decode"]["hevc"]["max_height"], 2160);
        assert_eq!(
            proven["decode"]["h264"]["profiles"],
            serde_json::json!(["high"])
        );
    }

    /// #116: HEVC is advertised only with the patched plugin; the stock-plugin override works in a
    /// debug build and never in a release build.
    #[test]
    fn hevc_is_advertised_only_with_the_patched_plugin_and_never_stock_in_release() {
        assert!(hevc_advertised(true, false, true), "patched, release");
        assert!(hevc_advertised(true, false, false), "patched, debug");
        assert!(!hevc_advertised(false, false, false), "stock, debug");
        assert!(!hevc_advertised(false, false, true), "stock, release");
        assert!(
            hevc_advertised(false, true, false),
            "stock, debug A/B override"
        );
        assert!(
            !hevc_advertised(false, true, true),
            "a release build ignores the override"
        );
    }

    /// The macOS report itself: with the engine linked, HEVC follows the loaded plugin, so a stock
    /// plugin reports none and the host sends H.264.
    #[cfg(all(target_os = "macos", feature = "gstreamer-macos"))]
    #[test]
    fn the_macos_report_withholds_hevc_on_a_stock_plugin() {
        let report = Capabilities::macos_videotoolbox(
            "photon-test",
            os(),
            None,
            Measurements::unmeasured(),
            vec![],
        );
        assert_eq!(
            report.codecs().hevc,
            crate::media_gstreamer::apple::hevc_low_latency_available()
        );
        if !crate::media_gstreamer::apple::patched_applemedia_available()
            && std::env::var_os("PHOTON_ALLOW_STOCK_HEVC").is_none()
        {
            assert!(!report.codecs().hevc, "stock applemedia: no HEVC");
            assert!(report.codecs().h264);
        }
    }

    /// PR #262 made HEVC the only thing between an Apple TV and a report with no video codec at
    /// all: when the H.264 probe came back empty on hardware, removing HEVC left nothing. A probe
    /// quirk must never take the protocol's mandatory codec out of the report.
    #[test]
    fn a_failed_h264_probe_falls_back_to_the_static_h264_floor() {
        let make = || {
            Capabilities::macos_videotoolbox(
                "photon-tvos",
                os(),
                None,
                Measurements::unmeasured(),
                vec![],
            )
        };
        let floor = make().decode.h264.expect("the static report claims H.264");

        let nothing = make().with_decode_evidence(None, None);
        assert!(nothing.codecs().h264, "H.264 stays advertised");
        assert!(
            !nothing.codecs().hevc,
            "HEVC is never claimed without a decode"
        );
        assert_eq!(nothing.decode.h264.as_ref(), Some(&floor));
        assert!(nothing.decode.hevc.is_none());
        assert_eq!(nothing.max_decode_height, floor.max_height);
        assert_eq!(nothing.decode_heights(), [floor.max_height, 0, 0]);

        let hevc = DecodeCodec {
            hw: true,
            profiles: vec!["main".into()],
            levels: vec![],
            max_height: 2160,
        };
        let hevc_only = make().with_decode_evidence(None, Some(hevc));
        assert!(hevc_only.codecs().h264 && hevc_only.codecs().hevc);
        assert_eq!(hevc_only.decode.h264.as_ref(), Some(&floor));
        assert_eq!(
            hevc_only.max_decode_height,
            floor.max_height.min(2160),
            "the flat bound never overstates the fallback"
        );

        // Where the probe works it stays the source of truth, including a lower bound.
        let measured = DecodeCodec {
            hw: true,
            profiles: vec!["main".into()],
            levels: vec![],
            max_height: 720,
        };
        let proven = make().with_decode_evidence(Some(measured.clone()), None);
        assert_eq!(proven.decode.h264, Some(measured));
        assert_eq!(proven.max_decode_height, 720);
    }
}
