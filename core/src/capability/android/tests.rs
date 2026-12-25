use super::super::{cache_unless_empty, REPORT_BODY_LIMIT_BYTES};
use super::*;
use crate::test_rng::Rng;
use serde_json::{json, Value};

const AVC: &str = "video/avc";
const HEVC: &str = "video/hevc";

fn decoder(name: &str, mime: &str) -> AndroidDecoderInfo {
    AndroidDecoderInfo {
        name: name.to_string(),
        mime: mime.to_string(),
        hardware: true,
        max_width: 4096,
        max_height: 2176,
        fps_at_1080: 240,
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

/// Pixel 5, the entries of `media_codecs_c2.xml` for H.264 and HEVC in their order: AOSP
/// `device/google/redbull`, branch `main`, blob 6ed8eda0e64e9eff804b6c84c05160967b9fd1e2
/// (android.googlesource.com). It gives the names, the size (4096x2176), the low-latency feature
/// and the rate: 1958400 blocks of 16x16 a second, and 1920x1080 is 8160 of them. The file names no
/// profiles; those here are assumed.
fn pixel_5() -> Vec<AndroidDecoderInfo> {
    let mut all = Vec::new();
    for (codec, mime) in [("avc", AVC), ("hevc", HEVC)] {
        for (suffix, low_latency) in [("", false), (".low_latency", true), (".secure", false)] {
            all.push(AndroidDecoderInfo {
                low_latency,
                fps_at_1080: 1_958_400 / 8_160,
                ..decoder(&format!("c2.qti.{codec}.decoder{suffix}"), mime)
            });
        }
    }
    all
}

/// Android's own software decoders, from `media_codecs_sw.xml`: AOSP `platform/frameworks/av`,
/// `media/libstagefright/data`, branch `main` (android.googlesource.com). Its two variants differ in
/// size and in blocks a second; HEVC counts blocks of 8x8, 32400 to a 1920x1080 picture.
fn android_software(slow_cpu: bool) -> Vec<AndroidDecoderInfo> {
    let (avc_size, hevc_size, avc_blocks, hevc_blocks) = if slow_cpu {
        (2048, 2048, 491_520, 491_520)
    } else {
        (4080, 4096, 1_966_080, 2_000_000)
    };
    vec![
        AndroidDecoderInfo {
            max_width: avc_size,
            max_height: avc_size,
            fps_at_1080: avc_blocks / 8_160,
            ..software("c2.android.avc.decoder", AVC)
        },
        AndroidDecoderInfo {
            max_width: hevc_size,
            max_height: hevc_size,
            fps_at_1080: hevc_blocks / 32_400,
            ..software("c2.android.hevc.decoder", HEVC)
        },
    ]
}

/// The names chosen, and those asked for a proof, in order. `works`: whose decode gives a picture.
fn chosen(
    listed: &[AndroidDecoderInfo],
    software_allowed: bool,
    works: impl Fn(&str) -> bool,
) -> ([Option<String>; 2], Vec<String>) {
    let mut asked = Vec::new();
    let decode = AndroidDecode::choose(listed, software_allowed, |decoder| {
        asked.push(decoder.name.clone());
        works(&decoder.name)
    });
    let name = |claim: Option<AndroidCodecClaim>| claim.map(|claim| claim.decoder);
    ([name(decode.h264), name(decode.hevc)], asked)
}

fn names(h264: Option<&str>, hevc: Option<&str>) -> [Option<String>; 2] {
    [h264, hevc].map(|name| name.map(str::to_string))
}

fn all_proved(listed: &[AndroidDecoderInfo]) -> AndroidDecode {
    AndroidDecode::choose(listed, true, |_| true)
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
fn a_pixel_5_uses_its_first_hardware_decoders() {
    let (chosen, asked) = chosen(&pixel_5(), false, |_| true);
    let first = ["c2.qti.avc.decoder", "c2.qti.hevc.decoder"];
    assert_eq!(chosen, names(Some(first[0]), Some(first[1])));
    assert_eq!(asked, first, "H.264 first, and nobody else is opened");
}

#[test]
fn a_decoder_that_gives_no_picture_is_passed_over_for_the_next() {
    let works = |name: &str| name.ends_with(".low_latency");
    let (picked, asked) = chosen(&pixel_5(), false, works);
    assert_eq!(
        picked,
        names(
            Some("c2.qti.avc.decoder.low_latency"),
            Some("c2.qti.hevc.decoder.low_latency")
        )
    );
    assert_eq!(asked.len(), 4);
    // One codec's failure says nothing of the other.
    let (picked, _) = chosen(&pixel_5(), false, |name| name.contains("avc"));
    assert_eq!(picked, names(Some("c2.qti.avc.decoder"), None));
    let (picked, _) = chosen(&pixel_5(), false, |name| name.contains("hevc"));
    assert_eq!(picked, names(None, Some("c2.qti.hevc.decoder")));
}

#[test]
fn a_secure_decoder_is_not_even_asked() {
    let (picked, asked) = chosen(&pixel_5(), true, |name| name.ends_with(".secure"));
    assert_eq!(picked, names(None, None));
    assert_eq!(asked.len(), 4);
    assert!(!asked.iter().any(|name| name.ends_with(".secure")));
}

#[test]
fn software_decoders_count_only_when_allowed_and_after_hardware() {
    let listed = [android_software(false), pixel_5()].concat();
    let (picked, asked) = chosen(&listed, false, |name| name.starts_with("c2.android"));
    assert_eq!(picked, names(None, None));
    assert!(!asked.iter().any(|name| name.starts_with("c2.android")));

    let (picked, _) = chosen(&listed, true, |_| true);
    assert_eq!(
        picked,
        names(Some("c2.qti.avc.decoder"), Some("c2.qti.hevc.decoder")),
        "though listed later"
    );
    let (picked, asked) = chosen(&listed, true, |name| name.starts_with("c2.android"));
    assert_eq!(
        picked,
        names(
            Some("c2.android.avc.decoder"),
            Some("c2.android.hevc.decoder")
        )
    );
    assert_eq!(asked[2], "c2.android.avc.decoder", "the last of three");
}

#[test]
fn hevc_is_asked_only_of_a_decoder_that_lists_1080p_at_60() {
    // AOSP's own numbers: 15 pictures a second on a slow CPU, 61 on another.
    let slow = android_software(true);
    assert_eq!((slow[0].fps_at_1080, slow[1].fps_at_1080), (60, 15));
    let (picked, asked) = chosen(&slow, true, |_| true);
    assert_eq!(picked, names(Some("c2.android.avc.decoder"), None));
    assert_eq!(asked, ["c2.android.avc.decoder"]);
    let quick = android_software(false);
    assert_eq!((quick[0].fps_at_1080, quick[1].fps_at_1080), (240, 61));
    assert!(all_proved(&quick).hevc.is_some());

    let with = |change: fn(&mut AndroidDecoderInfo)| {
        [AVC, HEVC].map(|mime| {
            let mut one = decoder("one", mime);
            change(&mut one);
            all_proved(&[one])
        })
    };
    let least: [fn(&mut AndroidDecoderInfo); 3] = [
        |one| one.fps_at_1080 = 60,
        |one| one.max_height = 1080,
        |one| one.max_width = 1920,
    ];
    for change in least {
        let [h264, hevc] = with(change);
        assert!(h264.h264.is_some() && hevc.hevc.is_some());
    }
    let less: [fn(&mut AndroidDecoderInfo); 3] = [
        |one| one.fps_at_1080 = 59,
        |one| one.max_height = 1079,
        |one| one.max_width = 1919,
    ];
    for change in less {
        let [h264, hevc] = with(change);
        assert!(h264.h264.is_some(), "H.264 is the floor, whatever the rate");
        assert!(hevc.hevc.is_none());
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

// --- hostile lists -------------------------------------------------------------------------------

#[test]
fn an_empty_list_claims_nothing_and_is_not_kept() {
    let nothing = all_proved(&[]);
    assert!(nothing.is_empty());
    assert_eq!(nothing, AndroidDecode::default());
    claims_nothing(&report(&nothing));

    let cell = crate::sync::Mutex::new(None);
    let probe = |listed: Vec<AndroidDecoderInfo>| {
        cache_unless_empty(&cell, AndroidDecode::is_empty, || all_proved(&listed))
    };
    assert!(probe(Vec::new()).is_empty());
    let kept = probe(pixel_5());
    assert!(kept.h264.is_some());
    assert_eq!(probe(Vec::new()), kept, "what was proved stays");
    // One codec alone is worth keeping.
    for mime in [AVC, HEVC] {
        assert!(!all_proved(&[decoder("one", mime)]).is_empty());
    }
}

#[test]
fn an_entry_that_makes_no_sense_is_left_out() {
    let long = "x".repeat(MAX_NAME_BYTES + 1);
    for name in ["", "a b", "a\0b", "a\n", "d\u{e9}codeur", &long, "x.secure"] {
        let listed = [decoder(name, AVC), decoder(name, HEVC)];
        let (picked, asked) = chosen(&listed, true, |_| true);
        assert_eq!((picked, asked.len()), (names(None, None), 0), "{name:?}");
    }
    assert!(all_proved(&[decoder(&long[1..], AVC)]).h264.is_some());
    for (width, height) in [(0, 0), (0, 1080), (1920, 0), (1, 1080)] {
        let mut nothing = decoder("nothing", AVC);
        (nothing.max_width, nothing.max_height) = (width, height);
        let good = decoder("good", AVC);
        let (picked, asked) = chosen(&[nothing, good], true, |_| true);
        assert_eq!(picked, names(Some("good"), None), "{width}x{height}");
        assert_eq!(asked, ["good"]);
    }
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
    let sizes = [
        0,
        1,
        720,
        1079,
        1080,
        1088,
        1280,
        1920,
        2160,
        4096,
        u32::MAX,
    ];
    let rates = [0, 1, 30, 59, 60, 240, u32::MAX];
    let mut claims = 0;
    for _ in 0..20_000 {
        let listed: Vec<_> = (0..rng.below(8))
            .map(|_| AndroidDecoderInfo {
                name: words[rng.below(words.len())].repeat(1 + rng.below(3) * 60),
                mime: mimes[rng.below(mimes.len())].to_string(),
                hardware: rng.chance(2),
                max_width: sizes[rng.below(sizes.len())],
                max_height: sizes[rng.below(sizes.len())],
                fps_at_1080: rates[rng.below(rates.len())],
                low_latency: rng.chance(2),
                profiles: (0..rng.below(40))
                    .map(|_| words[rng.below(words.len())].repeat(1 + rng.below(9)))
                    .collect(),
                ten_bit: rng.chance(2),
            })
            .collect();
        let software_allowed = rng.chance(2);
        let mut proved = Vec::new();
        let decode = AndroidDecode::choose(&listed, software_allowed, |decoder| {
            let works = !rng.chance(3);
            proved.extend(works.then(|| decoder.clone()));
            works
        });
        for (claim, mime) in [(&decode.h264, AVC), (&decode.hevc, HEVC)] {
            let Some(claim) = claim else { continue };
            claims += 1;
            let of = |decoder: &&AndroidDecoderInfo| {
                decoder.name == claim.decoder && decoder.mime.eq_ignore_ascii_case(mime)
            };
            let source = proved.iter().find(of).expect("a decode proved it");
            assert!(claim.hardware || software_allowed);
            assert!((1..=1080).contains(&claim.max_height));
            assert!(claim.max_height <= source.max_height);
            assert!(claim.max_height <= source.max_width);
            assert_eq!(claim.low_latency, source.low_latency);
            assert!(mime == AVC || (claim.max_height == 1080 && claim.fps >= 60));
        }
        let body = report_with(true, &decode).into_device_report("device");
        assert!(serde_json::to_vec(&body).unwrap().len() < REPORT_BODY_LIMIT_BYTES / 4);
        claims_nothing(&report_with(false, &decode).to_value());
    }
    assert!(claims > 1_000, "{claims} claims");
}

// --- what is claimed -----------------------------------------------------------------------------

#[test]
fn a_claim_says_what_the_decoder_lists_up_to_1080() {
    let mut listed = decoder("one", AVC);
    listed.low_latency = true;
    listed.ten_bit = true;
    let claim = all_proved(&[listed.clone()]).h264.unwrap();
    let expected = AndroidCodecClaim {
        decoder: "one".to_string(),
        hardware: true,
        max_height: 1080,
        fps: 240,
        low_latency: true,
        profiles: H264_PROFILES.map(str::to_string).to_vec(),
        ten_bit: true,
    };
    assert_eq!(claim, expected);
    for ((width, height), tallest) in [
        ((1920, 1080), 1080),
        ((1920, 1088), 1080),
        ((4096, 1079), 1079),
        ((1280, 720), 720),
        // A square of 1280 holds no picture taller than 720 at 16:9.
        ((1280, 1280), 720),
        ((u32::MAX, u32::MAX), 1080),
        // Nine times this is 5 in 32 bits.
        ((477_218_589, 2160), 1080),
    ] {
        (listed.max_width, listed.max_height) = (width, height);
        let claim = all_proved(&[listed.clone()]).h264.unwrap();
        assert_eq!(claim.max_height, tallest, "{width}x{height}");
    }
}

#[test]
fn the_low_latency_key_is_for_the_decoder_that_lists_it() {
    let plain = AndroidDecode::choose(&pixel_5(), false, |_| true);
    let quick = AndroidDecode::choose(&pixel_5(), false, |d| d.name.ends_with("low_latency"));
    let keys = |decode: AndroidDecode| [decode.h264, decode.hevc].map(|c| c.unwrap().low_latency);
    assert_eq!(keys(plain), [false, false]);
    assert_eq!(keys(quick), [true, true]);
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
    let decode = AndroidDecode::choose(&pixel_5(), false, |_| true);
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

#[test]
fn the_flat_height_is_the_least_and_a_level_needs_1080p_at_60() {
    let mut small = decoder("small", AVC);
    (small.max_width, small.max_height, small.fps_at_1080) = (1280, 720, 0);
    let small = report(&all_proved(&[small, decoder("tall", HEVC)]));
    assert_eq!(small["max_decode_height"], 720);
    assert_eq!(small["decode"]["h264"]["levels"], json!([]));
    assert_eq!(small["decode"]["hevc"]["levels"], json!(["4.1"]));
    assert_eq!(small["decode"]["hevc"]["max_height"], 1080);
    for (fps, height, levels) in [
        (59, 1080, json!([])),
        (60, 1080, json!(["4.2"])),
        (60, 1079, json!([])),
    ] {
        let mut one = decoder("one", AVC);
        (one.fps_at_1080, one.max_height) = (fps, height);
        assert_eq!(
            report(&all_proved(&[one]))["decode"]["h264"]["levels"],
            levels
        );
    }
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
