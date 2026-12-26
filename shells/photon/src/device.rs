//! What a device tells the server about itself in the capability report: the platform half of
//! the macOS shell's `CapabilityProbe.swift`. The report's shape, its decode truths and the
//! "unmeasured is `None`" guard are core's (`quasar_client_core::capability`); the RTT is measured
//! by core's transport on the worker (`ControlTransport::measure_warm_rtt_ms`). Each platform
//! reads these facts its own way (`mac_device.rs` in the macOS binary, the Swift host on iOS and
//! tvOS), and says what it can decode ([`Decoders`]): that is the media engine it links, not the
//! model's to assume.

use quasar_client_core::capability::{
    Capabilities, CodecMap, DisplayInfo, HardwareDecode, Measurements, OsInfo,
};

/// Facts read on the main thread, handed to the worker with the report job.
#[derive(Debug, Clone)]
pub struct DeviceFacts {
    pub client_name: String,
    pub os: OsInfo,
    pub display: Option<DisplayInfo>,
}

/// What this build can decode, for the capability report's codecs and decode heights.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decoders {
    /// core's GStreamer + VideoToolbox engine (macOS; iOS and tvOS when it is linked there):
    /// core's decode truths (`Capabilities::macos_videotoolbox`; on iOS and tvOS the H.264 floor
    /// plus core's fixture decode probes).
    VideoToolbox,
    /// core's GStreamer engine with hardware decoders the machine is asked about (Linux: VA-API
    /// or NVDEC): the report carries what the probe decoded (`Capabilities::linux_gstreamer`).
    Hardware(HardwareProbe),
    /// core's GStreamer engine with the device's own decoders (Android: MediaCodec): the report
    /// carries what each has decoded (`Capabilities::android_mediacodec`).
    MediaCodec(MediaCodecReport),
    /// No media engine is linked (iOS and tvOS without `media-gstreamer-apple-mobile`): nothing is
    /// decodable (`Capabilities::without_decoders`).
    Nothing,
    /// The browser's own decoders behind WebRTC (the browser build, `shells/photon-web`): H.264,
    /// the protocol's floor, which every browser it targets decodes in hardware, and what else its
    /// WebRTC receives here (`RTCRtpReceiver.getCapabilities`).
    Browser(BrowserCodecs),
}

/// What a browser's WebRTC decodes well here beyond H.264, as its page found it: a codec its
/// receiver lists **and** `MediaCapabilities` calls smooth and power-efficient, and the tallest
/// picture H.264 is so at (1080 or 2160).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserCodecs {
    pub hevc: bool,
    pub av1: bool,
    pub max_height: u32,
    /// Whether the page's renderer probe obtained a WebGPU adapter and device.
    pub webgpu: bool,
}

impl Default for BrowserCodecs {
    fn default() -> Self {
        BrowserCodecs {
            hevc: false,
            av1: false,
            max_height: 1080,
            webgpu: false,
        }
    }
}

/// The engine's hardware decode probe (`media_gstreamer::linux::hardware_decode_support`), given
/// the tallest height to claim. It decodes a few frames per codec, so it runs only where the
/// report is built (the worker), never on the main thread.
#[derive(Clone, Copy)]
pub struct HardwareProbe(pub fn(u32) -> HardwareDecode);

impl HardwareProbe {
    /// The tallest stream claimed: the height the client has been validated at; the probe says
    /// which codecs reach it.
    pub const MAX_CLAIMED_HEIGHT: u32 = 2160;
}

impl std::fmt::Debug for HardwareProbe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HardwareProbe")
    }
}

/// A build has one probe, so any two are the same decoders.
impl PartialEq for HardwareProbe {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for HardwareProbe {}

/// Builds Android's report. It decodes a fixture with each decoder that is a candidate, so it runs
/// only where the report is built (the worker). Functions, since core has Android's rules on Android
/// alone.
#[derive(Clone, Copy)]
pub struct MediaCodecReport {
    /// Asks what is open first.
    pub first: fn(DeviceFacts, Measurements) -> Capabilities,
    /// Between two sessions, every few seconds: asks only now and then, and says what is known at once
    /// otherwise (`media_gstreamer::android::decode_support_again`).
    pub again: fn(DeviceFacts, Measurements) -> Capabilities,
}

impl std::fmt::Debug for MediaCodecReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MediaCodecReport")
    }
}

/// A build has one, so any two are the same decoders.
impl PartialEq for MediaCodecReport {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for MediaCodecReport {}

impl Decoders {
    /// The report for `facts`, with what the worker `measured`. No controllers: they are out of
    /// scope for this shell so far.
    pub fn report(self, facts: DeviceFacts, measured: Measurements) -> Capabilities {
        if let Decoders::Hardware(probe) = self {
            return Capabilities::linux_gstreamer(
                facts.client_name,
                facts.os,
                facts.display,
                measured,
                Vec::new(),
                (probe.0)(HardwareProbe::MAX_CLAIMED_HEIGHT),
            )
            .with_render_path("gstreamer+nvcodec-or-va+wl_subsurface-dmabuf");
        }
        if let Decoders::MediaCodec(report) = self {
            return (report.first)(facts, measured);
        }
        // The browser page reports this on the device row its shared token is bound to, so the
        // server plans its launches from what this page plays: a web client's report, not the
        // native one below.
        if let Decoders::Browser(codecs) = self {
            return Capabilities::browser_webrtc(
                facts.client_name,
                facts.os,
                facts.display,
                measured,
                codecs.hevc,
                codecs.av1,
                codecs.max_height,
                codecs.webgpu,
            );
        }
        let report = Capabilities::macos_videotoolbox(
            facts.client_name,
            facts.os,
            facts.display,
            measured,
            Vec::new(),
        );
        match self {
            // Hardware, MediaCodec and Browser returned their own reports above.
            Decoders::VideoToolbox
            | Decoders::Hardware(_)
            | Decoders::MediaCodec(_)
            | Decoders::Browser(_) => report,
            Decoders::Nothing => report.without_decoders(),
        }
    }

    /// The report again, if this device turns out to decode something else than `last` claims; `None`
    /// if not. The network is measured only for a report that is to be sent. On the worker, for asking
    /// the decoders may take as long as in [`Self::report`]. Only Android's answer can change in a
    /// process: the others say `None` and do nothing.
    pub fn changed_report(
        self,
        facts: &DeviceFacts,
        last: &Capabilities,
        measure: impl FnOnce() -> Measurements,
    ) -> Option<Capabilities> {
        let Decoders::MediaCodec(report) = self else {
            return None;
        };
        let known = (report.again)(facts.clone(), Measurements::unmeasured());
        (!known.decodes_like(last)).then(|| (report.again)(facts.clone(), measure()))
    }

    /// The codecs these decoders are known to decode without asking the engine, for core's
    /// `can_start_sessions` (whether the library offers Launch).
    ///
    /// A static mapping per variant, on purpose: the model asks it on the main thread while it is
    /// built, before the first frame, and the capability report (`Self::report`) asks the engine
    /// (GStreamer is initialized, its plugins are probed and logged), which belongs on the
    /// worker, where the report is built for the server. The report's claims about the same
    /// decoders come from the same constant (`CodecMap::videotoolbox_floor`).
    pub fn known_codecs(self) -> CodecMap {
        match self {
            Decoders::VideoToolbox => CodecMap::videotoolbox_floor(),
            // H.264 is the floor a hardware engine is offered on (the protocol's baseline); what
            // else decodes is the probe's answer, in the report.
            Decoders::Hardware(_) | Decoders::MediaCodec(_) => CodecMap {
                h264: true,
                hevc: false,
                av1: false,
                vp9: false,
            },
            // The page asked the browser already; under the WebTransport switch, H.264 alone,
            // as its report says.
            Decoders::Browser(codecs) => {
                let webrtc = !quasar_client_core::capability::browser_webtransport();
                CodecMap {
                    h264: true,
                    hevc: codecs.hevc && webrtc,
                    av1: codecs.av1 && webrtc,
                    vp9: false,
                }
            }
            Decoders::Nothing => CodecMap::none(),
        }
    }
}

/// What decodes PyroWave over WebTransport here (OF2-P): the platform layer's "PyroWave decoder"
/// piece (`platform::pyrowave_decoder`). Only a ready decoder lets the launch options offer
/// Ultra-low latency; the capability report claims WebTransport on the same condition (core's
/// `capability::webtransport_ready`), so a device that claims it can always play it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PyroWaveDecoder {
    /// core's Metal decoder, its pipelines built on this GPU, with core's `WEBTRANSPORT_CLAIMS`
    /// switch on (macOS).
    Metal,
    /// None on this platform or device yet: every session streams over WebRTC.
    NotYet,
}

impl PyroWaveDecoder {
    /// Whether PyroWave over WebTransport plays here.
    pub fn ready(self) -> bool {
        matches!(self, PyroWaveDecoder::Metal)
    }
}

/// What a device is called in the screens' words ("Remember password on this Mac"), and so how
/// its input is described. Supplied by each platform backend (`model::Device::form`) and nowhere
/// else, with no default: the model and the screens take every platform word from here
/// ([`Form::noun`], [`form_text!`](crate::form_text)). macOS's words are the ones the screens
/// always had.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// macOS.
    Mac,
    /// A desktop computer that is not a Mac (Linux, Windows; the stub backend).
    Desktop,
    Phone,
    Pad,
    Tv,
}

impl Form {
    pub const ALL: [Form; 5] = [Form::Mac, Form::Desktop, Form::Phone, Form::Pad, Form::Tv];

    /// "this Mac", "this computer", "this iPhone", "this iPad", "this Apple TV"; on Android "this
    /// phone" and "this tablet".
    pub fn noun(self) -> &'static str {
        self.noun_on(crate::platform::android())
    }

    fn noun_on(self, android: bool) -> &'static str {
        match self {
            Form::Phone if android => "this phone",
            Form::Pad if android => "this tablet",
            Form::Mac => "this Mac",
            Form::Desktop => "this computer",
            Form::Phone => "this iPhone",
            Form::Pad => "this iPad",
            Form::Tv => "this Apple TV",
        }
    }

    /// [`Form::noun`] at the start of a sentence: "This Mac".
    pub fn noun_capitalised(self) -> &'static str {
        self.noun_capitalised_on(crate::platform::android())
    }

    fn noun_capitalised_on(self, android: bool) -> &'static str {
        match self {
            Form::Phone if android => "This phone",
            Form::Pad if android => "This tablet",
            Form::Mac => "This Mac",
            Form::Desktop => "This computer",
            Form::Phone => "This iPhone",
            Form::Pad => "This iPad",
            Form::Tv => "This Apple TV",
        }
    }

    /// The system this form runs, in the screens' words ("{os} asks for permission"): "macOS",
    /// "iOS", "iPadOS", "tvOS", "Android", and "the system" on a desktop that is not a Mac.
    pub fn os_name(self) -> &'static str {
        self.os_name_on(crate::platform::android())
    }

    fn os_name_on(self, android: bool) -> &'static str {
        match self {
            Form::Phone | Form::Pad if android => "Android",
            Form::Mac => "macOS",
            Form::Desktop => "the system",
            Form::Phone => "iOS",
            Form::Pad => "iPadOS",
            Form::Tv => "tvOS",
        }
    }

    /// [`Form::os_name`] at the start of a sentence.
    pub fn os_name_capitalised(self) -> &'static str {
        match self {
            Form::Desktop => "The system",
            form => form.os_name(),
        }
    }

    /// The pointer-and-keyboard desktop forms (macOS, Linux, Windows).
    pub fn is_desktop(self) -> bool {
        matches!(self, Form::Mac | Form::Desktop)
    }

    /// `text` in this form's words: `{this}` becomes [`Form::noun`], `{This}`
    /// [`Form::noun_capitalised`], `{os}` [`Form::os_name`] and `{OS}`
    /// [`Form::os_name_capitalised`]. [`form_text!`](crate::form_text) caches it per form.
    pub fn words(self, text: &str) -> String {
        text.replace("{this}", self.noun())
            .replace("{This}", self.noun_capitalised())
            .replace("{os}", self.os_name())
            .replace("{OS}", self.os_name_capitalised())
    }

    /// The monospace family the screens set figures and fingerprints in: Geist Mono (bundled) on
    /// macOS; Menlo on iOS and tvOS, which list it among
    /// their system families (probed on the iOS 27 and tvOS 27 simulators through GPUI's own text
    /// system, with Courier New the only other monospace family listed).
    pub fn monospace_family(self) -> &'static str {
        // Figures are Geist Mono (design language §1.4, delta 9): the settings line, the
        // history, the option rows, the tile captions and the HUD read the same face. The
        // iOS/tvOS host has not been shown to load the bundled faces yet, so it keeps Menlo. The
        // Android host adds the bundled faces itself, and Android has no Menlo.
        match self {
            Form::Phone | Form::Pad if crate::platform::android() => {
                crate::design::tokens::FACE_FIGURE
            }
            Form::Mac | Form::Desktop => crate::design::tokens::FACE_FIGURE,
            Form::Phone | Form::Pad | Form::Tv => "Menlo",
        }
    }

    /// What the summoned HUD's hint slot says on a form whose chords are not shown: how the
    /// session menu closes and comes back (`keys::session_menu_keys`, core's Start hold). `None`
    /// where the chords say it (the desktop) or nothing plain does yet (a phone or a pad, until
    /// touch summons it).
    pub fn hud_hint(self) -> Option<&'static str> {
        match self {
            Form::Tv => {
                Some("Menu or Play/Pause closes · either, or holding Start, opens it again")
            }
            Form::Mac | Form::Desktop | Form::Phone | Form::Pad => None,
        }
    }

    /// Whether this form is driven with a hardware keyboard, so the app's chords (⌘K, ⌘,) are
    /// shown beside what they do (`platform::keys::show_chords`). The desktop forms only: a TV is
    /// driven by its remote and controllers, a phone or a pad by touch (an iPad's keyboard still
    /// has the chords; they are just not advertised).
    pub fn shows_chords(self) -> bool {
        self.is_desktop()
    }
}

/// Text in a device's own words, made once per form per call site (a `&'static str`, so a model
/// constant that named the Mac keeps its type): `form_text!(form, "Kept on {this}.")`. `{this}`
/// and `{This}` are [`Form::noun`] and [`Form::noun_capitalised`]; any chords are put in first,
/// as [`chord_text!`](crate::chord_text) does (`{}` in the text, `{{this}}` for the noun then).
#[macro_export]
macro_rules! form_text {
    ($form:expr, $text:literal) => {{
        static TEXT: [::std::sync::OnceLock<String>; $crate::device::Form::ALL.len()] =
            [const { ::std::sync::OnceLock::new() }; $crate::device::Form::ALL.len()];
        let form: $crate::device::Form = $form;
        let index = $crate::device::Form::ALL
            .iter()
            .position(|known| *known == form)
            .unwrap_or_default();
        TEXT[index].get_or_init(|| form.words($text)).as_str()
    }};
    ($form:expr, $text:literal $(, $chord:ident)+ $(,)?) => {{
        static TEXT: [::std::sync::OnceLock<String>; $crate::device::Form::ALL.len()] =
            [const { ::std::sync::OnceLock::new() }; $crate::device::Form::ALL.len()];
        let form: $crate::device::Form = $form;
        let index = $crate::device::Form::ALL
            .iter()
            .position(|known| *known == form)
            .unwrap_or_default();
        TEXT[index]
            .get_or_init(|| {
                form.words(&format!(
                    $text
                    $(, $crate::platform::keys::shown($crate::platform::keys::Chord::$chord))+
                ))
            })
            .as_str()
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The browser page's report (on the device row its shared token is bound to) carries what its
    /// WebRTC receives, and no WebTransport, WebCodecs or WebGPU claim without the developer
    /// switch: the server plans its launches from it (`control-api.md` §The choice).
    #[test]
    fn a_browser_report_claims_what_its_webrtc_receives_and_no_webtransport() {
        let facts = DeviceFacts {
            client_name: "Photon (browser)".into(),
            os: OsInfo {
                name: "Web".into(),
                version: String::new(),
                arch: "wasm32".into(),
            },
            display: None,
        };
        let decoders = Decoders::Browser(BrowserCodecs {
            hevc: false,
            av1: true,
            max_height: 1080,
            webgpu: false,
        });
        let report = decoders.report(facts.clone(), Measurements::unmeasured());
        let codecs = report.codecs();
        assert!(codecs.h264 && codecs.av1 && !codecs.hevc, "{codecs:?}");
        assert_eq!(decoders.known_codecs(), codecs);
        assert!(!report.claims_webgpu());
        let value = report.to_value();
        for key in ["webtransport", "webcodecs", "webgpu"] {
            assert!(value.get(key).is_none(), "{key} claimed: {value}");
        }
        // A web client's identity and no native decode matrix: the server keeps a web probe on
        // its H.264 floor and gives it no native lift (control-api.md §`client_type`).
        assert_eq!(value["client_type"], "web", "{value}");
        assert_eq!(value["platform"], "Web", "{value}");
        assert!(value["decode"].get("h264").is_none(), "{value}");
        assert_eq!(value["max_decode_height"], 1080, "{value}");

        // When the browser's renderer probe chose WebGPU, the report carries `webgpu.available: true`
        // while keeping `webtransport` and `webcodecs` absent without the developer switch.
        let with_webgpu = Decoders::Browser(BrowserCodecs {
            hevc: false,
            av1: true,
            max_height: 1080,
            webgpu: true,
        })
        .report(facts, Measurements::unmeasured());
        assert!(with_webgpu.claims_webgpu());
        let gpu_value = with_webgpu.to_value();
        assert_eq!(gpu_value["webgpu"]["available"], true, "{gpu_value}");
        for key in ["webtransport", "webcodecs"] {
            assert!(gpu_value.get(key).is_none(), "{key} claimed: {gpu_value}");
        }
    }

    /// Android's phones and tablets are not iPhones and iPads; every other form, and every form
    /// anywhere else, keeps its words.
    #[test]
    fn android_names_its_own_devices() {
        assert_eq!(Form::Phone.noun_on(true), "this phone");
        assert_eq!(Form::Pad.noun_on(true), "this tablet");
        assert_eq!(Form::Phone.noun_capitalised_on(true), "This phone");
        assert_eq!(Form::Pad.noun_capitalised_on(true), "This tablet");
        assert_eq!(Form::Phone.os_name_on(true), "Android");
        assert_eq!(Form::Pad.os_name_on(true), "Android");
        for form in [Form::Mac, Form::Desktop, Form::Tv] {
            assert_eq!(form.noun_on(true), form.noun_on(false));
            assert_eq!(form.os_name_on(true), form.os_name_on(false));
        }
        assert_eq!(Form::Phone.noun_on(false), "this iPhone");
        assert_eq!(Form::Pad.os_name_on(false), "iPadOS");
    }

    /// What the model decides from (`known_codecs`) agrees with the report the worker builds from
    /// the same decoders, except what the report asks the engine: AV1, and HEVC, which the report
    /// may only withhold.
    #[test]
    fn the_static_codecs_agree_with_the_report() {
        let facts = DeviceFacts {
            client_name: "photon-test".into(),
            os: OsInfo {
                name: "macOS".into(),
                version: "27.0".into(),
                arch: "arm64".into(),
            },
            display: None,
        };
        // Beyond H.264 a hardware engine's codecs are the probe's to say (the report's), not
        // known up front: this probe decodes H.264 alone.
        fn probe(max_height: u32) -> HardwareDecode {
            HardwareDecode {
                h264: true,
                hevc: false,
                av1: false,
                max_height,
            }
        }
        fn report(facts: DeviceFacts, measured: Measurements) -> Capabilities {
            Decoders::Hardware(HardwareProbe(probe)).report(facts, measured)
        }
        for decoders in [
            Decoders::VideoToolbox,
            Decoders::Hardware(HardwareProbe(probe)),
            Decoders::MediaCodec(MediaCodecReport {
                first: report,
                again: report,
            }),
            Decoders::Nothing,
            Decoders::Browser(BrowserCodecs::default()),
        ] {
            let report = decoders
                .report(facts.clone(), Measurements::unmeasured())
                .codecs();
            let known = decoders.known_codecs();
            assert_eq!(
                (known.h264, known.vp9),
                (report.h264, report.vp9),
                "{decoders:?}"
            );
            assert!(!known.av1, "{decoders:?}: AV1 is the engine's to answer");
            // HEVC too: the report withholds it on the stock applemedia plugin (#116).
            assert!(
                !report.hevc || known.hevc,
                "{decoders:?}: more HEVC than known"
            );
        }
    }

    /// Whatever its last report said: nothing is probed or measured.
    #[test]
    fn only_android_ever_builds_its_report_again() {
        use std::sync::atomic::{AtomicU32, Ordering};
        static PROBES: AtomicU32 = AtomicU32::new(0);
        fn probe(max_height: u32) -> HardwareDecode {
            PROBES.fetch_add(1, Ordering::SeqCst);
            HardwareDecode {
                h264: true,
                hevc: true,
                av1: false,
                max_height,
            }
        }
        let facts = DeviceFacts {
            client_name: "test".into(),
            os: OsInfo {
                name: "Linux".into(),
                version: "6".into(),
                arch: "x86_64".into(),
            },
            display: None,
        };
        let hardware = Decoders::Hardware(HardwareProbe(probe));
        let last = hardware
            .report(facts.clone(), Measurements::unmeasured())
            .without_decoders();
        assert_eq!(PROBES.load(Ordering::SeqCst), 1);
        for decoders in [
            hardware,
            Decoders::VideoToolbox,
            Decoders::Nothing,
            Decoders::Browser(BrowserCodecs::default()),
        ] {
            let measure = || -> Measurements { panic!("{decoders:?} measured") };
            assert_eq!(decoders.changed_report(&facts, &last, measure), None);
        }
        assert_eq!(PROBES.load(Ordering::SeqCst), 1);
    }

    /// macOS keeps the words the screens always had; no other device is called a Mac.
    #[test]
    fn a_mac_keeps_its_words_and_nothing_else_is_called_a_mac() {
        assert_eq!(Form::Mac.noun(), "this Mac");
        assert_eq!(Form::Mac.noun_capitalised(), "This Mac");
        assert_eq!(Form::Mac.os_name(), "macOS");
        assert_eq!(Form::Mac.monospace_family(), "Geist Mono");
        assert_eq!(Form::Pad.monospace_family(), "Menlo");
        for (form, noun) in [
            (Form::Phone, "this iPhone"),
            (Form::Pad, "this iPad"),
            (Form::Tv, "this Apple TV"),
        ] {
            assert_eq!(form.noun(), noun);
            for words in [
                form.noun(),
                form.noun_capitalised(),
                form.os_name(),
                &form.words("{os} asks {this}"),
            ] {
                assert!(!words.contains("Mac"), "{form:?}: {words}");
            }
        }
        assert_eq!(Form::Phone.words("{OS} on {this}"), "iOS on this iPhone");
        assert_eq!(Form::Pad.os_name(), "iPadOS");
        assert_eq!(Form::Tv.os_name(), "tvOS");
        assert_eq!(Form::Desktop.noun(), "this computer");
        assert!(!Form::Desktop.noun_capitalised().contains("Mac"));
    }

    /// A TV says how its session menu is summoned (the remote's Menu and Play/Pause, a
    /// controller's Start hold) in the summoned HUD's hint slot; the desktop leaves that to its
    /// chords.
    #[test]
    fn a_tv_says_how_its_session_menu_is_summoned() {
        let slot = Form::Tv.hud_hint().expect("a TV's hint");
        assert!(slot.contains("Menu") && slot.contains("Start"), "{slot}");
        for form in [Form::Mac, Form::Desktop] {
            assert_eq!(form.hud_hint(), None, "{form:?}");
        }
    }

    /// `form_text!` puts the form's own noun in, once per form.
    #[test]
    fn form_text_names_each_form() {
        let say = |form: Form| crate::form_text!(form, "{This} keeps it on {this}.");
        assert_eq!(say(Form::Mac), "This Mac keeps it on this Mac.");
        assert_eq!(
            say(Form::Desktop),
            "This computer keeps it on this computer."
        );
        assert_eq!(say(Form::Tv), "This Apple TV keeps it on this Apple TV.");
        assert!(std::ptr::eq(say(Form::Mac), say(Form::Mac)), "made once");
    }
}
