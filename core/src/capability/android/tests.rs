use super::super::REPORT_BODY_LIMIT_BYTES;
use super::AndroidProofResult::{NoPicture, NotConfigured, NotStarted, Picture};
use super::*;
use crate::test_rng::Rng;
use crate::timing::Instant;
use serde_json::{json, Value};

const AVC: &str = "video/avc";
const HEVC: &str = "video/hevc";

/// What a decoder says of 1920x1080 and 1280x720 at 60, as `VideoCapabilities.supports` works it out
/// (AOSP `platform/frameworks/base`, `MediaCodecInfo.java`): the size within `width` by `height`, and
/// its blocks of `block` pixels within `blocks_per_second`.
fn sizes(
    (width, height): (u32, u32),
    block: u32,
    blocks_per_second: u32,
) -> [AndroidSizeSupport; 2] {
    [(1920, 1080), (1280, 720)].map(|(w, h): (u32, u32)| {
        let size = w <= width && h <= height;
        let blocks = w.div_ceil(block) * h.div_ceil(block);
        AndroidSizeSupport {
            size,
            at_60: size && blocks * 60 <= blocks_per_second,
        }
    })
}

const NEITHER: AndroidSizeSupport = AndroidSizeSupport {
    size: false,
    at_60: false,
};
const AT_30: AndroidSizeSupport = AndroidSizeSupport {
    size: true,
    at_60: false,
};
const AT_60: AndroidSizeSupport = AndroidSizeSupport {
    size: true,
    at_60: true,
};

fn decoder(name: &str, mime: &str) -> AndroidDecoderInfo {
    AndroidDecoderInfo {
        name: name.to_string(),
        canonical_name: Some(name.to_string()),
        mime: mime.to_string(),
        hardware: true,
        sizes: [AT_60, AT_60],
        low_latency: false,
        profiles: if mime == AVC {
            H264_PROFILES.map(str::to_string).to_vec()
        } else {
            Vec::new()
        },
        ten_bit: false,
    }
}

fn software(name: &str, mime: &str) -> AndroidDecoderInfo {
    AndroidDecoderInfo {
        hardware: false,
        ..decoder(name, mime)
    }
}

fn low_latency(name: &str, mime: &str) -> AndroidDecoderInfo {
    AndroidDecoderInfo {
        low_latency: true,
        ..decoder(name, mime)
    }
}

fn alias(name: &str, of: &AndroidDecoderInfo) -> AndroidDecoderInfo {
    AndroidDecoderInfo {
        name: name.to_string(),
        ..of.clone()
    }
}

/// Pixel 5: the entries for H.264 and HEVC in its `media_codecs_c2.xml` (AOSP
/// `device/google/redbull`, branch `main`, blob 6ed8eda0e64e9eff804b6c84c05160967b9fd1e2,
/// android.googlesource.com).
///
/// From the file: the names, their order, the aliases, the low-latency feature, and what the sizes
/// follow from (4096x2176, blocks of 16x16, 1958400 of them a second). From AOSP's
/// `android_media_MediaCodecList.cpp`: an alias is an entry of its own, right after its decoder.
/// **Assumed**, because the file does not say: `hardware`, `profiles`, `ten_bit` (left false), and
/// that the phone lists them in the file's order.
fn pixel_5() -> Vec<AndroidDecoderInfo> {
    let mut all = Vec::new();
    for (codec, mime) in [("avc", AVC), ("hevc", HEVC)] {
        for (suffix, low_latency, aliased) in [
            ("", false, true),
            (".low_latency", true, false),
            (".secure", false, true),
        ] {
            let one = AndroidDecoderInfo {
                low_latency,
                sizes: sizes((4096, 2176), 16, 1_958_400),
                ..decoder(&format!("c2.qti.{codec}.decoder{suffix}"), mime)
            };
            let old = format!("OMX.qcom.video.decoder.{codec}{suffix}");
            let old = aliased.then(|| alias(&old, &one));
            all.push(one);
            all.extend(old);
        }
    }
    all
}

/// Android's own software decoders, from `media_codecs_sw.xml` (AOSP `platform/frameworks/av`,
/// `media/libstagefright/data`, branch `main`, android.googlesource.com), in its two variants.
///
/// From the file: the names, the aliases, and what the sizes follow from (the greatest size, the
/// block, the blocks a second). **Assumed**: `profiles` (the file names High and Main, as a
/// comment), `ten_bit`, and no low-latency feature.
fn android_software(slow_cpu: bool) -> Vec<AndroidDecoderInfo> {
    let (avc, hevc) = if slow_cpu {
        (
            sizes((2048, 2048), 16, 491_520),
            sizes((2048, 2048), 8, 491_520),
        )
    } else {
        (
            sizes((4080, 4080), 16, 1_966_080),
            sizes((4096, 4096), 8, 2_000_000),
        )
    };
    let avc = AndroidDecoderInfo {
        sizes: avc,
        ..software("c2.android.avc.decoder", AVC)
    };
    let hevc = AndroidDecoderInfo {
        sizes: hevc,
        ..software("c2.android.hevc.decoder", HEVC)
    };
    let old = [
        alias("OMX.google.h264.decoder", &avc),
        alias("OMX.google.hevc.decoder", &hevc),
    ];
    let [old_avc, old_hevc] = old;
    vec![avc, old_avc, hevc, old_hevc]
}

impl AndroidDecode {
    /// The first choice of a process, with all the time there is (`choice` has the rest).
    fn choose(
        listed: &[AndroidDecoderInfo],
        software_allowed: bool,
        mut prove: impl FnMut(AndroidAttempt<'_>) -> AndroidProofResult,
    ) -> Self {
        let mut known = AndroidDecoders::default();
        let question = known.question().expect("nothing is known");
        let now = Instant::now();
        let prove = |attempt: AndroidAttempt<'_>, _| prove(attempt);
        known.learn(question.ask(listed, software_allowed, now, || now, prove));
        known.kept().clone()
    }
}

/// The names chosen, and those asked for a proof, in order. `works`: whose decode gives a picture.
fn chosen(
    listed: &[AndroidDecoderInfo],
    software_allowed: bool,
    works: impl Fn(&str) -> bool,
) -> ([Option<String>; 2], Vec<String>) {
    let mut asked = Vec::new();
    let decode = AndroidDecode::choose(listed, software_allowed, |attempt| {
        asked.push(attempt.decoder.to_string());
        if works(attempt.decoder) {
            Picture
        } else {
            NoPicture
        }
    });
    let name = |claim: Option<AndroidCodecClaim>| claim.map(|claim| claim.decoder);
    ([name(decode.h264), name(decode.hevc)], asked)
}

fn names(h264: Option<&str>, hevc: Option<&str>) -> [Option<String>; 2] {
    [h264, hevc].map(|name| name.map(str::to_string))
}

fn all_proved(listed: &[AndroidDecoderInfo]) -> AndroidDecode {
    AndroidDecode::choose(listed, true, |_| Picture)
}

fn os() -> OsInfo {
    OsInfo {
        name: "Android".to_string(),
        version: "14".to_string(),
        arch: "arm64".to_string(),
    }
}

fn report_with(engine: bool, decode: &AndroidDecode) -> Capabilities {
    Capabilities::android_report(
        engine,
        "photon".to_string(),
        os(),
        None,
        Measurements::new(Some(12), Some(50_000)),
        Vec::new(),
        decode,
    )
}

fn report(decode: &AndroidDecode) -> Value {
    report_with(true, decode).to_value()
}

fn claims_nothing(report: &Value) {
    assert_eq!(
        report["codecs"],
        json!({"h264": false, "hevc": false, "av1": false, "vp9": false})
    );
    assert_eq!(report["max_decode_height"], 0);
    assert_eq!(report["decode"], json!({}));
    assert_eq!(report["metrics"]["render_path"], "none");
    assert_eq!(report["audio"]["codecs"], json!([]));
}

// --- which decoder -------------------------------------------------------------------------------

#[test]
fn a_pixel_5_uses_its_low_latency_decoders_though_listed_later() {
    let (chosen, asked) = chosen(&pixel_5(), false, |_| true);
    let first = [
        "c2.qti.avc.decoder.low_latency",
        "c2.qti.hevc.decoder.low_latency",
    ];
    assert_eq!(chosen, names(Some(first[0]), Some(first[1])));
    assert_eq!(asked, first, "H.264 first, and nobody else is opened");
}

/// Every attempt for H.264, as name and key, when each fails.
fn attempts(listed: &[AndroidDecoderInfo], software_allowed: bool) -> Vec<(String, bool)> {
    let mut attempts = Vec::new();
    let decode = AndroidDecode::choose(listed, software_allowed, |attempt| {
        attempts.push((attempt.decoder.to_string(), attempt.low_latency));
        NoPicture
    });
    assert!(decode.is_empty());
    attempts
}

fn ways<const N: usize>(ways: [(&str, bool); N]) -> Vec<(String, bool)> {
    ways.map(|(name, key)| (name.to_string(), key)).to_vec()
}

/// A decoder that ends at 720 lines.
fn small(one: AndroidDecoderInfo) -> AndroidDecoderInfo {
    AndroidDecoderInfo {
        sizes: [NEITHER, AT_60],
        ..one
    }
}

#[test]
fn the_order_is_the_height_then_low_latency_then_as_listed_and_software_last() {
    let listed = [
        // The feature counts, not the name.
        decoder("plain.low_latency", AVC),
        decoder("plain", AVC),
        low_latency("quick", AVC),
    ];
    assert_eq!(
        attempts(&listed, true),
        ways([
            ("quick", true),
            ("plain.low_latency", false),
            ("plain", false),
            ("quick", false)
        ])
    );
    let small_plain = small(decoder("small.plain", AVC));
    let small_quick = small(low_latency("small.quick", AVC));
    let listed = [small_plain, small_quick, decoder("tall.plain", AVC)];
    assert_eq!(
        attempts(&listed, true),
        ways([
            ("tall.plain", false),
            ("small.quick", true),
            ("small.plain", false),
            ("small.quick", false)
        ])
    );
    // Software after any hardware, whatever it lists, and only if it is allowed.
    let mut soft = low_latency("soft", AVC);
    soft.hardware = false;
    let listed = [soft, small(decoder("small.plain", AVC))];
    let hardware = ("small.plain", false);
    assert_eq!(
        attempts(&listed, true),
        ways([hardware, ("soft", true), ("soft", false)])
    );
    assert_eq!(attempts(&listed, false), ways([hardware]));
}

#[test]
fn a_tall_plain_decoder_goes_before_a_low_latency_one_that_ends_at_720() {
    let listed = [
        small(low_latency("small.quick", AVC)),
        decoder("tall.plain", AVC),
    ];
    let claim = all_proved(&listed).h264.unwrap();
    assert_eq!(claim.decoder, "tall.plain");
    assert_eq!(claim.proof, AndroidProof::H264At1080);
    // At the same height low latency wins, listed later or not.
    let listed = [
        small(decoder("small.plain", AVC)),
        small(low_latency("small.quick", AVC)),
    ];
    let claim = all_proved(&listed).h264.unwrap();
    assert_eq!(
        (claim.decoder.as_str(), claim.low_latency),
        ("small.quick", true)
    );
    // And the tall one without the key goes before the small one with it.
    let listed = [
        small(low_latency("small.quick", AVC)),
        low_latency("tall.quick", AVC),
    ];
    assert_eq!(
        attempts(&listed, false),
        ways([
            ("tall.quick", true),
            ("tall.quick", false),
            ("small.quick", true),
            ("small.quick", false)
        ])
    );
}

#[test]
fn a_decoder_that_fails_with_the_key_is_asked_without_it() {
    // The one hardware decoder of the phone, and it lists the feature.
    let only = [low_latency("only", AVC), low_latency("only", HEVC)];
    for failure in [NotConfigured, NotStarted, NoPicture] {
        let fails_with_key = |attempt: AndroidAttempt<'_>| {
            if attempt.low_latency {
                failure
            } else {
                Picture
            }
        };
        let decode = AndroidDecode::choose(&only, false, fails_with_key);
        for claim in [decode.h264, decode.hevc] {
            let claim = claim.expect("the codec is not lost");
            assert_eq!(claim.decoder, "only");
            assert!(!claim.low_latency, "as proved, not as listed: {failure:?}");
        }
        // Both ways fail: asked once each, and the codec is not claimed.
        let mut asked = Vec::new();
        let decode = AndroidDecode::choose(&only, false, |attempt| {
            asked.push(attempt.low_latency);
            failure
        });
        assert!(decode.is_empty());
        assert_eq!(asked, [true, false, true, false]);
        // Where there is a plain decoder it comes before the other way.
        let decode = AndroidDecode::choose(&pixel_5(), false, fails_with_key);
        assert_eq!(decode.h264.unwrap().decoder, "c2.qti.avc.decoder");
        assert_eq!(decode.hevc.unwrap().decoder, "c2.qti.hevc.decoder");
    }
    let claim = all_proved(&only).h264.unwrap();
    assert!(claim.low_latency, "with the key where that works");
}

#[test]
fn a_plain_decoder_is_asked_whatever_is_listed_before_it() {
    for before in [3, 4, 9] {
        let mut listed: Vec<_> = (0..before)
            .map(|number| low_latency(&format!("quick.{number}"), AVC))
            .collect();
        listed.push(decoder("plain", AVC));
        let (picked, asked) = chosen(&listed, false, |name| name == "plain");
        assert_eq!(picked, names(Some("plain"), None));
        assert_eq!(asked, ["quick.0", "quick.1", "quick.2", "plain"]);
    }
    // With no plain one, the last proof is the first decoder's without the key.
    let listed = ["a", "b", "c", "d"].map(|name| low_latency(name, AVC));
    let expected = ways([("a", true), ("b", true), ("c", true), ("a", false)]);
    assert_eq!(attempts(&listed, false), expected);
}

#[test]
fn one_codec_s_failure_says_nothing_of_the_other() {
    let (picked, _) = chosen(&pixel_5(), false, |name| name == "c2.qti.avc.decoder");
    assert_eq!(picked, names(Some("c2.qti.avc.decoder"), None));
    let (picked, _) = chosen(&pixel_5(), false, |name| name == "c2.qti.hevc.decoder");
    assert_eq!(picked, names(None, Some("c2.qti.hevc.decoder")));
}

#[test]
fn a_secure_decoder_is_not_even_asked() {
    let (picked, asked) = chosen(&pixel_5(), true, |name| name.contains("secure"));
    assert_eq!(picked, names(None, None));
    assert_eq!(asked.len(), 6);
    assert!(!asked.iter().any(|name| name.contains("secure")));
    for name in [
        "a.decoder.secure",
        "a.decoder.Secure",
        "a.SECURE.low_latency",
        "a.secure-dec",
    ] {
        assert!(all_proved(&[decoder(name, AVC)]).is_empty(), "{name}");
        // Either name tells.
        let hidden = alias("a.decoder", &decoder(name, AVC));
        let shown = alias(name, &decoder("a.decoder", AVC));
        assert!(all_proved(&[hidden, shown]).is_empty(), "{name}");
    }
}

#[test]
fn a_decoder_and_its_aliases_are_asked_once_by_the_canonical_name() {
    let own = decoder("own", AVC);
    let listed = [
        alias("old.1", &own),
        alias("old.2", &own),
        own.clone(),
        alias("old.3", &own),
        alias("old.4", &own),
        decoder("other", AVC),
    ];
    let (picked, asked) = chosen(&listed, false, |name| name == "other");
    assert_eq!(picked, names(Some("other"), None));
    assert_eq!(asked, ["own", "other"]);
    let (picked, _) = chosen(&listed, false, |_| true);
    assert_eq!(
        picked,
        names(Some("own"), None),
        "not the alias listed first"
    );
    // Below API 29 there is only the one name.
    let mut old = decoder("old", AVC);
    old.canonical_name = None;
    let (picked, asked) = chosen(&[old.clone(), old], false, |name| name == "old");
    assert_eq!(
        (picked, asked),
        (names(Some("old"), None), vec!["old".to_string()])
    );
}

#[test]
fn software_decoders_count_only_when_allowed_and_after_hardware() {
    let listed = [android_software(false), pixel_5()].concat();
    let (picked, asked) = chosen(&listed, false, |name| name.starts_with("c2.android"));
    assert_eq!(picked, names(None, None));
    assert!(!asked.iter().any(|name| name.starts_with("c2.android")));
    let (picked, asked) = chosen(&listed, true, |name| name.starts_with("c2.android"));
    assert_eq!(
        picked,
        names(
            Some("c2.android.avc.decoder"),
            Some("c2.android.hevc.decoder")
        )
    );
    assert_eq!(asked[3], "c2.android.avc.decoder", "the last of four");
}

// --- the size ------------------------------------------------------------------------------------

/// The proof asked for and the height reported, for a decoder of `mime` with these sizes.
fn at(mime: &str, sizes: [AndroidSizeSupport; 2]) -> Option<(AndroidProof, u64)> {
    let mut one = decoder("one", mime);
    one.sizes = sizes;
    let mut asked = None;
    let decode = AndroidDecode::choose(&[one], false, |attempt| {
        assert_eq!(asked.replace(attempt.proof), None, "one proof");
        Picture
    });
    let report = report(&decode);
    let codec = if mime == AVC { "h264" } else { "hevc" };
    let height = report["max_decode_height"].as_u64().unwrap();
    assert_eq!(asked.is_some(), report["codecs"][codec] == true);
    asked.map(|proof| {
        assert_eq!(report["decode"][codec]["max_height"], height);
        (proof, height)
    })
}

#[test]
fn the_height_is_the_tallest_that_holds_60_and_is_what_is_proved() {
    let full = Some((AndroidProof::H264At1080, 1080));
    let small = Some((AndroidProof::H264At720, 720));
    assert_eq!(at(AVC, [AT_60, AT_60]), full);
    assert_eq!(at(AVC, [AT_30, AT_60]), small, "1080 at 30 is not 1080");
    assert_eq!(at(AVC, [NEITHER, AT_60]), small);
    assert_eq!(at(AVC, [AT_30, AT_30]), None);
    assert_eq!(at(AVC, [NEITHER, NEITHER]), None);
    // A vendor that contradicts itself, either way.
    assert_eq!(at(AVC, [AT_60, NEITHER]), full);
    let rate_alone = AndroidSizeSupport {
        size: false,
        at_60: true,
    };
    assert_eq!(at(AVC, [rate_alone, AT_60]), small);

    assert_eq!(
        at(HEVC, [AT_60, AT_60]),
        Some((AndroidProof::HevcAt1080, 1080))
    );
    for sizes in [[AT_30, AT_60], [NEITHER, AT_60], [rate_alone, AT_60]] {
        assert_eq!(at(HEVC, sizes), None, "HEVC is for 1080p at 60 only");
    }
}

#[test]
fn a_size_is_a_fact_of_its_own_and_not_two_limits() {
    // Width and height swap: up to 1920 each, and never 1920x1080, whose blocks are too many. The
    // two limits alone would say 1080.
    let blocks = 3_600 * 60;
    let swaps = AndroidSizeSupport {
        size: false,
        at_60: false,
    };
    let small = sizes((1920, 1920), 16, blocks)[1];
    assert_eq!(small, AT_60);
    assert_eq!(
        at(AVC, [swaps, small]),
        Some((AndroidProof::H264At720, 720))
    );
}

#[test]
fn android_s_own_decoders_hold_what_their_file_says() {
    // On a slow CPU 1080p is 60 pictures a second in H.264, just, and 15 in HEVC.
    let slow = android_software(true);
    assert_eq!(
        (slow[0].sizes, slow[2].sizes),
        ([AT_60, AT_60], [AT_30, AT_30])
    );
    let (picked, asked) = chosen(&slow, true, |_| true);
    assert_eq!(picked, names(Some("c2.android.avc.decoder"), None));
    assert_eq!(asked, ["c2.android.avc.decoder"]);
    let quick = android_software(false);
    assert_eq!(
        (quick[0].sizes, quick[2].sizes),
        ([AT_60, AT_60], [AT_60, AT_60])
    );
    assert!(all_proved(&quick).hevc.is_some());
}

#[test]
fn each_proof_names_its_fixture() {
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/decode");
    for proof in [
        AndroidProof::H264At1080,
        AndroidProof::HevcAt1080,
        AndroidProof::H264At720,
    ] {
        let path = std::path::Path::new(fixtures).join(proof.fixture());
        assert!(path.is_file(), "{}", proof.fixture());
        assert!(proof.fixture().contains(&proof.height().to_string()));
    }
}

#[test]
fn a_decoder_is_asked_only_for_the_codec_it_lists() {
    let listed = [
        decoder("vp9", "video/x-vnd.on2.vp9"),
        decoder("av1", "video/av01"),
        decoder("dolby", "video/dolby-vision"),
        decoder("none", ""),
    ];
    let (picked, asked) = chosen(&listed, true, |_| true);
    assert_eq!((picked, asked.len()), (names(None, None), 0));
    // MIME types have no case.
    let (picked, _) = chosen(&[decoder("a", "Video/AVC")], false, |_| true);
    assert_eq!(picked, names(Some("a"), None));
    // One name for both codecs is two decoders.
    let both = [decoder("both", AVC), decoder("both", HEVC)];
    let (picked, asked) = chosen(&both, false, |_| true);
    assert_eq!(picked, names(Some("both"), Some("both")));
    assert_eq!(asked, ["both", "both"]);
}

// --- the shell's list ----------------------------------------------------------------------------

#[test]
fn a_line_of_the_shell_s_list_is_a_decoder() {
    let line = "OMX.a\tc2.a\tvideo/avc\t1\t1\t0\t1\t1\t1\t0\tmain,high";
    let expected = AndroidDecoderInfo {
        name: "OMX.a".to_string(),
        canonical_name: Some("c2.a".to_string()),
        mime: AVC.to_string(),
        hardware: true,
        sizes: [AT_30, AT_60],
        low_latency: true,
        profiles: vec!["main".to_string(), "high".to_string()],
        ten_bit: false,
    };
    assert_eq!(AndroidDecoderInfo::from_line(line), Some(expected));
    let old = "a\t\tvideo/hevc\t0\t0\t0\t0\t0\t0\t1\t";
    let old = AndroidDecoderInfo::from_line(old).expect("Android 9 has no canonical name");
    assert_eq!((old.canonical_name, old.profiles), (None, Vec::new()));
    assert!(old.ten_bit && !old.hardware && old.sizes == [NEITHER, NEITHER]);
}

/// Android 9 leaves the field empty.
#[test]
fn before_android_10_the_name_tells_what_is_hardware() {
    let hardware = |name: &str| {
        let line = format!("{name}\t\tvideo/avc\t\t1\t1\t1\t1\t0\t0\thigh");
        AndroidDecoderInfo::from_line(&line).unwrap().hardware
    };
    for name in [
        "OMX.qcom.video.decoder.avc",
        "OMX.Exynos.avc.dec",
        "OMX.SEC.avc.dec",
        "c2.exynos.h264.decoder",
        "ARC.h264.decode",
    ] {
        assert!(hardware(name), "{name}");
    }
    for name in [
        "OMX.google.h264.decoder",
        "OMX.ffmpeg.h264.decoder",
        "c2.android.avc.decoder",
        "OMX.SEC.avc.sw.dec",
        "OMX.qcom.video.decoder.hevcswvdec",
        "some.decoder",
    ] {
        assert!(!hardware(name), "{name}");
    }
}

/// The shell's Java asks for the sizes this file reads, in the same order, at the rate promised.
#[test]
fn the_shell_asks_for_the_heights_core_reads() {
    let java = include_str!(
        "../../../../shells/photon/android/gradle/app/src/main/java/dev/accreleus/photon/DecoderList.java"
    );
    let sizes = HEIGHTS.map(|height| format!("{{{}, {height}}}", height * 16 / 9));
    let sizes = format!(" int[][] SIZES = {{{}}};\n", sizes.join(", "));
    assert!(java.contains(&sizes), "{sizes}");
    assert!(java.contains(" int RATE = 60;\n"));
}

#[test]
fn a_line_that_is_not_one_is_no_decoder() {
    let line = "a\ta\tvideo/avc\t1\t1\t1\t1\t1\t0\t0\thigh";
    assert!(AndroidDecoderInfo::from_line(line).is_some());
    let fields: Vec<&str> = line.split('\t').collect();
    for count in 0..fields.len() {
        let short = fields[..count].join("\t");
        assert_eq!(AndroidDecoderInfo::from_line(&short), None, "{short:?}");
    }
    assert_eq!(AndroidDecoderInfo::from_line(&format!("{line}\t")), None);
    for flag in 3..10 {
        let mut odd = fields.clone();
        odd[flag] = "true";
        assert_eq!(AndroidDecoderInfo::from_line(&odd.join("\t")), None);
    }
}

// --- hostile lists -------------------------------------------------------------------------------

#[test]
fn an_empty_list_proves_nothing() {
    let nothing = all_proved(&[]);
    assert!(nothing.is_empty());
    // No device has one, so it was not read, and H.264 is not given up.
    assert_eq!(nothing.h264_floor, Some(AndroidProof::H264At720));
    claims_nothing(&report(&AndroidDecode::default()));
    // One codec alone is something.
    for mime in [AVC, HEVC] {
        assert!(!all_proved(&[decoder("one", mime)]).is_empty());
    }
}

#[test]
fn a_name_the_ndk_cannot_take_is_left_out() {
    let long = "x".repeat(MAX_NAME_BYTES + 1);
    for name in ["", "a b", "a\0b", "a\n", "d\u{e9}codeur", &long] {
        let own = decoder("own", AVC);
        for bad in [
            decoder(name, AVC),
            alias(name, &own),
            alias("own", &decoder(name, AVC)),
        ] {
            let good = decoder("good", AVC);
            let (picked, asked) = chosen(&[bad, good], true, |_| true);
            assert_eq!(picked, names(Some("good"), None), "{name:?}");
            assert_eq!(asked, ["good"]);
        }
    }
    assert!(all_proved(&[decoder(&long[1..], AVC)]).h264.is_some());
}

#[test]
fn a_list_without_end_costs_four_decodes_for_each_codec() {
    let mut listed = Vec::new();
    for number in 0..10_000 {
        for mime in [AVC, HEVC] {
            // Each comes twice.
            listed.push(decoder(&format!("fake.{}", number / 2), mime));
        }
    }
    let (picked, asked) = chosen(&listed, true, |_| false);
    assert_eq!(picked, names(None, None));
    let four = ["fake.0", "fake.1", "fake.2", "fake.3"];
    assert_eq!(asked, [four, four].concat());
    let (picked, _) = chosen(&listed, true, |name| name == "fake.3");
    assert_eq!(
        picked,
        names(Some("fake.3"), Some("fake.3")),
        "the last asked"
    );
}

#[test]
fn whatever_is_listed_the_claims_hold_and_the_report_fits() {
    let mut rng = Rng::new(0x0248_cafe);
    let words = [
        "a",
        "b",
        "c",
        "",
        "c.secure",
        "d d",
        "\0",
        "\u{1f4a5}",
        "high",
        "main",
        "high10",
        "constrained-baseline",
    ];
    let mimes = [AVC, HEVC, "VIDEO/HEVC", "video/av01", ""];
    let mut claims = [0; 3];
    for _ in 0..20_000 {
        let listed: Vec<_> = (0..rng.below(8))
            .map(|_| AndroidDecoderInfo {
                name: words[rng.below(words.len())].repeat(1 + rng.below(3) * 60),
                canonical_name: rng
                    .chance(2)
                    .then(|| words[rng.below(words.len())].to_string()),
                mime: mimes[rng.below(mimes.len())].to_string(),
                hardware: rng.chance(2),
                sizes: [(); 2].map(|()| AndroidSizeSupport {
                    size: rng.chance(2),
                    at_60: rng.chance(2),
                }),
                low_latency: rng.chance(2),
                profiles: (0..rng.below(40))
                    .map(|_| words[rng.below(words.len())].repeat(1 + rng.below(9)))
                    .collect(),
                ten_bit: rng.chance(2),
            })
            .collect();
        let software_allowed = rng.chance(2);
        let mut asked = Vec::new();
        let decode = AndroidDecode::choose(&listed, software_allowed, |attempt| {
            let result = [Picture, Picture, NotConfigured, NotStarted, NoPicture][rng.below(5)];
            let AndroidAttempt {
                decoder,
                proof,
                low_latency,
            } = attempt;
            asked.push((decoder.to_string(), proof, low_latency, result));
            result
        });
        assert!(asked.len() <= 2 * MAX_PROOFS);
        for (claim, mime) in [(&decode.h264, AVC), (&decode.hevc, HEVC)] {
            let Some(claim) = claim else { continue };
            claims[claim.proof as usize] += 1;
            let AndroidCodecClaim {
                decoder,
                proof,
                low_latency,
                ..
            } = claim.clone();
            assert!(asked.contains(&(decoder.clone(), proof, low_latency, Picture)));
            let index = HEIGHTS.iter().position(|height| *height == proof.height());
            let index = index.expect("a height of the list");
            let source = listed.iter().find(|listed| {
                listed.decoder() == decoder
                    && listed.mime.eq_ignore_ascii_case(mime)
                    && (listed.low_latency || !low_latency)
                    && listed.hardware == claim.hardware
                    && listed.sizes[index] == AT_60
            });
            assert!(source.is_some(), "{claim:?} of {listed:?}");
            assert!(claim.hardware || software_allowed);
            assert!(mime == AVC || proof == AndroidProof::HevcAt1080);
        }
        let body = report_with(true, &decode).into_device_report("device");
        assert!(serde_json::to_vec(&body).unwrap().len() < REPORT_BODY_LIMIT_BYTES / 4);
        claims_nothing(&report_with(false, &decode).to_value());
    }
    assert!(claims.iter().all(|times| *times > 200), "{claims:?} claims");
}

// --- what is claimed -----------------------------------------------------------------------------

#[test]
fn a_claim_says_what_was_opened_and_what_it_lists() {
    let mut listed = low_latency("own", AVC);
    listed.name = "old".to_string();
    listed.ten_bit = true;
    let expected = AndroidCodecClaim {
        decoder: "own".to_string(),
        hardware: true,
        proof: AndroidProof::H264At1080,
        low_latency: true,
        profiles: H264_PROFILES.map(str::to_string).to_vec(),
        ten_bit: true,
    };
    assert_eq!(all_proved(&[listed]).h264, Some(expected));
}

#[test]
fn only_known_profiles_are_reported_once_and_in_order() {
    let mut listed = decoder("one", AVC);
    listed.profiles = ["high10", "high", "", "main", "high", "HIGH"]
        .map(str::to_string)
        .to_vec();
    let claim = all_proved(&[listed.clone()]).h264.unwrap();
    assert_eq!(claim.profiles, ["main", "high"]);
    listed.profiles = Vec::new();
    let claim = all_proved(&[listed.clone()]).h264.unwrap();
    assert!(claim.profiles.is_empty(), "none is made up");
    // HEVC's is what the fixture proved, whatever is listed.
    listed.mime = HEVC.to_string();
    listed.profiles = vec!["main10".to_string()];
    listed.ten_bit = true;
    let decode = all_proved(&[listed]);
    assert!(decode.hevc.as_ref().unwrap().ten_bit);
    assert_eq!(
        report(&decode)["decode"]["hevc"]["profiles"],
        json!(["main"])
    );
    assert!(!report(&decode).to_string().contains("10\""), "8 bit only");
}

// --- the report ----------------------------------------------------------------------------------

#[test]
fn the_report_of_a_pixel_5() {
    let decode = AndroidDecode::choose(&pixel_5(), false, |_| Picture);
    let controller = ControllerInfo {
        kind: "xbox_one".to_string(),
        rumble: true,
        haptics: false,
        player: 0,
    };
    let display = DisplayInfo {
        width: 2340,
        height: 1080,
        device_pixel_ratio: 2.75,
        refresh_hz: Some(90.0),
        hdr: None,
        vrr: None,
    };
    let report = Capabilities::android_report(
        true,
        "photon".to_string(),
        os(),
        Some(display),
        Measurements::new(Some(12), None),
        vec![controller],
        &decode,
    );
    assert_eq!(report.decode_heights(), [1080, 1080, 0]);
    assert!(!report.claims_webtransport() && !report.claims_webgpu());
    assert_eq!(
        report.to_value(),
        json!({
            "report_version": REPORT_VERSION,
            "client_type": "native",
            "client_name": "photon",
            "client_version": crate::CLIENT_VERSION,
            "platform": "Android",
            "os": {"name": "Android", "version": "14", "arch": "arm64"},
            "display": {
                "width": 2340, "height": 1080, "device_pixel_ratio": 2.75, "refresh_hz": 90.0
            },
            "codecs": {"h264": true, "hevc": true, "av1": false, "vp9": false},
            "max_decode_height": 1080,
            "decode": {
                "h264": {
                    "hw": true, "profiles": ["constrained-baseline", "main", "high"],
                    "levels": ["4.2"], "max_height": 1080
                },
                "hevc": {"hw": true, "profiles": ["main"], "levels": ["4.1"], "max_height": 1080}
            },
            "audio": {"channels": 2, "sample_rate": 48000, "codecs": ["opus"]},
            "input": {"controllers": [
                {"type": "xbox_one", "rumble": true, "haptics": false, "player": 0}
            ]},
            "metrics": {"render_path": "gstreamer+mediacodec+surfaceview"},
            "bandwidth_kbps": null,
            "rtt_ms": 12
        })
    );
}

#[test]
fn one_codec_alone_is_reported_alone() {
    for (mime, own, other) in [(AVC, "h264", "hevc"), (HEVC, "hevc", "h264")] {
        let report = report(&all_proved(&[decoder("one", mime)]));
        assert_eq!(report["codecs"][own], true);
        assert_eq!(report["codecs"][other], false);
        assert_eq!(report["decode"][other], Value::Null);
        assert_eq!(report["max_decode_height"], 1080);
        assert_eq!(report["metrics"]["render_path"], RENDER_PATH_ANDROID);
        assert_eq!(report["audio"]["codecs"], json!(["opus"]));
        assert_eq!(report["bandwidth_kbps"], 50_000);
    }
}

/// H.264 while it has no decoder and may still get one: what the server needs to offer a session.
#[test]
fn h264_that_may_still_be_found_is_reported_like_one_that_was() {
    let listed = [decoder("avc", AVC), decoder("hevc", HEVC)];
    let busy = AndroidDecode::choose(&listed, false, |attempt| match attempt.decoder {
        "hevc" => Picture,
        _ => NotConfigured,
    });
    let with_hevc = report(&busy);
    assert_eq!(with_hevc["codecs"]["h264"], true);
    assert_eq!(with_hevc["codecs"]["hevc"], true);
    assert_eq!(with_hevc["max_decode_height"], 1080);
    assert_eq!(
        with_hevc["decode"]["h264"],
        json!({
            "hw": true,
            "profiles": ["constrained-baseline", "main", "high"],
            "levels": ["4.2"],
            "max_height": 1080,
        })
    );
    // Alone, at the height that the device lists.
    let mut small = decoder("avc", AVC);
    small.sizes = [AT_30, AT_60];
    let alone = report(&AndroidDecode::choose(&[small], false, |_| NoPicture));
    assert_eq!(alone["max_decode_height"], 720);
    assert_eq!(alone["metrics"]["render_path"], RENDER_PATH_ANDROID);
    assert_eq!(alone["audio"]["codecs"], json!(["opus"]));
    // A device that has none, and a build without the engine.
    let none = AndroidDecode::choose(&[decoder("vp9", "video/vp9")], false, |_| Picture);
    claims_nothing(&report(&none));
    claims_nothing(&report_with(false, &busy).to_value());
}

#[test]
fn the_flat_height_is_the_least_and_the_level_is_the_proof_s() {
    let mut small = decoder("small", AVC);
    small.sizes = [AT_30, AT_60];
    let small = report(&all_proved(&[small, decoder("tall", HEVC)]));
    assert_eq!(small["max_decode_height"], 720);
    assert_eq!(small["decode"]["h264"]["levels"], json!(["3.2"]));
    assert_eq!(small["decode"]["h264"]["max_height"], 720);
    assert_eq!(small["decode"]["hevc"]["levels"], json!(["4.1"]));
    assert_eq!(small["decode"]["hevc"]["max_height"], 1080);
}

#[test]
fn a_software_decoder_is_reported_as_one() {
    let report = report(&all_proved(&android_software(false)));
    assert_eq!(report["decode"]["h264"]["hw"], false);
    assert_eq!(report["decode"]["hevc"]["hw"], false);
}

#[test]
fn a_build_without_the_engine_claims_nothing_whatever_was_proved() {
    let decode = all_proved(&pixel_5());
    claims_nothing(&report_with(false, &decode).to_value());
    // The same shape as a report whose decoders were taken away.
    assert_eq!(
        report_with(false, &decode).to_value(),
        report_with(true, &decode).without_decoders().to_value()
    );
    // The public way asks the build.
    let engine = crate::server_player::platform_has_media_engine();
    let public = Capabilities::android_mediacodec(
        "photon",
        os(),
        None,
        Measurements::new(Some(12), Some(50_000)),
        Vec::new(),
        &decode,
    );
    assert_eq!(public, report_with(engine, &decode));
}
