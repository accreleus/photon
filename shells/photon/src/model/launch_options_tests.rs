//! The launch options' rules, with the web client's own cases (`launchOptionRules.test.ts`,
//! `launchOptions.test.ts`, `launchPlan.test.ts`) over core's profile shape.

use quasar_client_core::capability::CodecMap;
use quasar_client_core::player::{
    AppDetails, PlayerCodec, ProfileNominal, ProfileOption, ProfilePreferences, ProfileRung,
};

use super::*;

const ALL: CodecMap = CodecMap {
    h264: true,
    hevc: true,
    av1: true,
    vp9: false,
};

const NO_AV1: CodecMap = CodecMap {
    h264: true,
    hevc: true,
    av1: false,
    vp9: false,
};

#[allow(clippy::too_many_arguments)]
fn rung(
    codec: PlayerCodec,
    width: u32,
    height: u32,
    fps: u32,
    kbps: u32,
    eligibility: Eligibility,
    reasons: &[(&str, &str)],
    position: u64,
) -> ProfileRung {
    ProfileRung {
        position,
        codec: Some(codec),
        width,
        height,
        fps,
        bitrate_kbps: kbps,
        eligible: eligibility == Eligibility::Eligible,
        risky: eligibility == Eligibility::Risky,
        reasons: reasons.iter().map(|(_, m)| (*m).to_owned()).collect(),
        reason_codes: reasons.iter().map(|(c, _)| (*c).to_owned()).collect(),
    }
}

fn ok(codec: PlayerCodec, width: u32, height: u32, fps: u32, kbps: u32) -> ProfileRung {
    rung(
        codec,
        width,
        height,
        fps,
        kbps,
        Eligibility::Eligible,
        &[],
        1,
    )
}

fn profile(
    id: &str,
    rungs: Vec<ProfileRung>,
    eligibility: Eligibility,
    reasons: &[(&str, &str)],
    recommended: bool,
) -> ProfileOption {
    let first = rungs[0].clone();
    ProfileOption {
        id: id.to_owned(),
        name: id.to_owned(),
        eligible: eligibility == Eligibility::Eligible,
        risky: eligibility == Eligibility::Risky,
        reasons: reasons.iter().map(|(_, m)| (*m).to_owned()).collect(),
        reason_codes: reasons.iter().map(|(c, _)| (*c).to_owned()).collect(),
        nominal: ProfileNominal {
            width: first.width,
            height: first.height,
            fps: first.fps,
            bitrate_kbps: first.bitrate_kbps,
        },
        recommended,
        rungs,
        pyrowave: None,
    }
}

const BANDWIDTH: &[(&str, &str)] = &[(
    "bandwidth_too_low",
    "bandwidth is below the recommended headroom",
)];

/// The web client's fixture: AV1 1440p60 recommended, H.264 1080p60 eligible, HEVC 2160p60 risky.
fn response() -> Vec<ProfileOption> {
    vec![
        profile(
            "p-hevc",
            vec![rung(
                PlayerCodec::H265,
                3840,
                2160,
                60,
                18000,
                Eligibility::Risky,
                BANDWIDTH,
                1,
            )],
            Eligibility::Risky,
            BANDWIDTH,
            false,
        ),
        profile(
            "p-av1",
            vec![ok(PlayerCodec::Av1, 2560, 1440, 60, 12000)],
            Eligibility::Eligible,
            &[],
            true,
        ),
        profile(
            "p-h264",
            vec![ok(PlayerCodec::H264, 1920, 1080, 60, 8000)],
            Eligibility::Eligible,
            &[],
            false,
        ),
    ]
}

/// One profile whose chain drops to a 120 fps H.264 rung.
fn mixed_fps() -> Vec<ProfileOption> {
    vec![profile(
        "p-1",
        vec![
            ok(PlayerCodec::Av1, 2560, 1440, 60, 12000),
            rung(
                PlayerCodec::H264,
                1920,
                1080,
                120,
                14000,
                Eligibility::Eligible,
                &[],
                2,
            ),
        ],
        Eligibility::Eligible,
        &[],
        true,
    )]
}

fn draft(codec: DraftCodec, fps: u32, height: u32) -> Draft {
    Draft {
        codec,
        fps,
        height,
        pyrowave: false,
    }
}

fn auto(height: u32) -> Draft {
    draft(DraftCodec::Auto, 60, height)
}

fn labels(rows: &[OptionRow]) -> Vec<&str> {
    rows.iter().map(|row| row.label.as_str()).collect()
}

// --- the columns ---------------------------------------------------------------------------------

#[test]
fn offers_auto_and_every_codec_the_menu_has_and_the_device_decodes() {
    let space = build_option_space(&response(), ALL);
    let cols = option_columns(&space, &auto(1440), false);
    assert_eq!(
        labels(&cols.codec),
        [
            "Auto",
            "H.264",
            "HEVC",
            "AV1",
            "Ultra-low latency (PyroWave)"
        ]
    );
    assert!(cols.codec[..4].iter().all(|row| row.enabled));
    assert!(
        !cols.codec[4].enabled,
        "PyroWave is listed, never selectable"
    );
    assert_eq!(
        cols.codec[4].sub.as_deref(),
        Some("Needs WebTransport and a PyroWave decoder, which this app does not have yet"),
        "the disabled row says why on the row, the way the web client does"
    );
    let title = cols.codec[4]
        .title
        .as_deref()
        .expect("the PyroWave row has a title");
    assert!(title.contains("no network makes it available"), "{title}");
    assert_eq!(
        cols.codec.iter().find(|row| row.selected).map(|r| r.value),
        Some(RowValue::Codec(DraftCodec::Auto))
    );

    let space = build_option_space(&response(), NO_AV1);
    let cols = option_columns(&space, &draft(DraftCodec::H264, 60, 1080), false);
    assert_eq!(
        labels(&cols.codec),
        ["Auto", "H.264", "HEVC", "Ultra-low latency (PyroWave)"],
        "a codec this device cannot decode is never a row"
    );
}

#[test]
fn explains_disabled_frame_rates_once_and_says_nothing_when_all_are_offered() {
    let cols = option_columns(&build_option_space(&mixed_fps(), ALL), &auto(1440), false);
    let at120 = cols
        .fps
        .iter()
        .find(|r| r.value == RowValue::Fps(120))
        .unwrap();
    assert!(!at120.enabled);
    assert_eq!(
        at120.title.as_deref(),
        Some("Not available at 120 fps on this device")
    );
    assert_eq!(at120.sub.as_deref(), Some("Not available on this device"));
    assert_eq!(
        cols.fps_hint.as_deref(),
        Some("A frame rate this codec cannot reach is shown but cannot be picked.")
    );

    let cols = option_columns(&build_option_space(&response(), ALL), &auto(1440), false);
    assert!(cols.fps.iter().all(|r| r.enabled));
    assert_eq!(cols.fps_hint, None);
}

#[test]
fn prices_every_rate_at_the_drafted_height() {
    let menu = vec![
        profile(
            "p-60",
            vec![ok(PlayerCodec::Av1, 2560, 1440, 60, 12000)],
            Eligibility::Eligible,
            &[],
            true,
        ),
        profile(
            "p-120",
            vec![ok(PlayerCodec::Av1, 2560, 1440, 120, 20000)],
            Eligibility::Eligible,
            &[],
            false,
        ),
    ];
    let cols = option_columns(
        &build_option_space(&menu, ALL),
        &draft(DraftCodec::Av1, 60, 1440),
        false,
    );
    let subs: Vec<_> = cols.fps.iter().map(|r| r.sub.as_deref()).collect();
    assert_eq!(subs, [Some("12 Mbps at 1440p"), Some("20 Mbps at 1440p")]);
}

#[test]
fn rows_carry_pixels_bitrate_tags_and_a_risky_reason() {
    let space = build_option_space(&response(), ALL);
    let cols = option_columns(&space, &auto(1440), false);
    assert_eq!(labels(&cols.resolution), ["4K", "1440p", "1080p"]);
    let qhd = &cols.resolution[1];
    assert!(qhd.enabled && qhd.selected && qhd.recommended && !qhd.risky);
    assert_eq!(qhd.sub.as_deref(), Some("2560×1440 · 12 Mbps at 60 fps"));
    let uhd = &cols.resolution[0];
    assert!(uhd.enabled && uhd.risky);
    assert_eq!(uhd.sub.as_deref(), Some("3840×2160 · 18 Mbps at 60 fps"));
    assert!(uhd.why.as_deref().unwrap().contains("little room to spare"));
    assert!(cols.codec_hint.contains("Your host picks the codec"));
    assert!(cols.codec_hint.ends_with("Here it lands on AV1."));

    let cols = option_columns(&space, &draft(DraftCodec::Hevc, 60, 2160), false);
    assert_eq!(
        cols.codec_hint,
        "HEVC gives you the same picture as H.264 for noticeably less bandwidth."
    );
}

#[test]
fn a_row_the_codec_lacks_is_disabled_and_an_ineligible_row_keeps_its_reason() {
    let space = build_option_space(&response(), ALL);
    let cols = option_columns(&space, &draft(DraftCodec::H264, 60, 1080), false);
    let uhd = &cols.resolution[0];
    assert!(!uhd.enabled);
    assert_eq!(
        uhd.title.as_deref(),
        Some("Not available with H.264 on this device")
    );
    assert_eq!(
        uhd.sub.as_deref(),
        Some("3840×2160 · not available with H.264 at 60 fps")
    );

    let menu = vec![
        profile(
            "p-4k",
            vec![rung(
                PlayerCodec::H264,
                3840,
                2160,
                60,
                25000,
                Eligibility::Ineligible,
                &[(
                    "decode_height_too_low",
                    "client decode height is below the profile",
                )],
                1,
            )],
            Eligibility::Ineligible,
            &[],
            false,
        ),
        profile(
            "p-h264",
            vec![ok(PlayerCodec::H264, 1920, 1080, 60, 8000)],
            Eligibility::Eligible,
            &[],
            true,
        ),
    ];
    let cols = option_columns(
        &build_option_space(&menu, ALL),
        &draft(DraftCodec::H264, 60, 1080),
        false,
    );
    let uhd = &cols.resolution[0];
    assert!(!uhd.enabled);
    assert!(uhd
        .sub
        .as_deref()
        .unwrap()
        .contains("can't decode a picture this large"));
}

#[test]
fn a_pinned_app_freezes_rate_and_resolution_but_not_the_codec() {
    let space = build_option_space(&response(), ALL);
    let cols = option_columns(&space, &auto(1440), true);
    assert!(cols.fps.iter().all(|r| !r.enabled));
    assert!(cols.resolution.iter().all(|r| !r.enabled));
    assert!(cols.codec[..4].iter().all(|r| r.enabled));
    assert_eq!(cols.pinned_note.as_deref(), Some(PINNED_NOTE));
    assert_eq!(cols.resolution[0].title.as_deref(), Some(PINNED_NOTE));
    assert_eq!(cols.fps_hint.as_deref(), Some(PINNED_NOTE));
    assert_eq!(cols.resolution_hint.as_deref(), Some(PINNED_NOTE));
}

// --- the verdict ---------------------------------------------------------------------------------

#[test]
fn the_verdict_follows_the_web_clients_four_cases() {
    let space = build_option_space(&response(), ALL);
    assert_eq!(
        verdict(&space, &auto(1440), true),
        Verdict {
            tone: Tone::Ok,
            text: "Recommended for this device. Your measured network carries 1440p at 60 fps with room to spare.".into()
        }
    );
    assert_eq!(
        verdict(&space, &draft(DraftCodec::H264, 60, 1080), true).text,
        "1080p at 60 fps needs 8 Mbps, which your measured network carries comfortably."
    );
    assert_eq!(
        verdict(&space, &draft(DraftCodec::H264, 60, 1080), false).text,
        "1080p at 60 fps needs 8 Mbps. Your network has not been measured yet, so that is an estimate."
    );
    let risky = verdict(&space, &draft(DraftCodec::Hevc, 60, 2160), true);
    assert_eq!(risky.tone, Tone::Risky);
    assert!(risky.text.contains("little room to spare"));
    assert_eq!(
        verdict(&space, &draft(DraftCodec::H264, 60, 2160), true),
        Verdict {
            tone: Tone::Off,
            text:
                "4K is not available with H.264 at 60 fps. Pick a lower resolution or frame rate."
                    .into()
        }
    );
    let menu = vec![profile(
        "p-1080",
        vec![ok(PlayerCodec::Av1, 1920, 1080, 120, 12000)],
        Eligibility::Eligible,
        &[],
        true,
    )];
    assert_eq!(
        verdict(&build_option_space(&menu, ALL), &auto(2160), true).text,
        "4K is not available at 60 fps on this device. Pick a lower resolution or frame rate."
    );
}

#[test]
fn an_unknown_code_speaks_with_the_servers_message_and_none_is_unexplained() {
    let reason = Reason {
        code: "future_code".into(),
        message: "host is warming up".into(),
    };
    assert_eq!(
        reason_sentence(&reason, Severity::Ineligible),
        "Host is warming up."
    );
    let bare = Reason {
        code: "future_code".into(),
        message: String::new(),
    };
    assert_eq!(reason_sentence(&bare, Severity::Risky), UNEXPLAINED);
    let twice = [reason.clone(), reason];
    assert_eq!(reason_sentences(&twice, Severity::Ineligible).len(), 1);
}

// --- the cascade ---------------------------------------------------------------------------------

#[test]
fn heal_snaps_to_the_recommendation_moves_the_rate_and_keeps_a_chosen_resolution() {
    let space = build_option_space(&response(), ALL);
    assert_eq!(
        heal(&space, draft(DraftCodec::H264, 60, 1440), Column::Codec),
        draft(DraftCodec::H264, 60, 1080),
        "H.264 has only 1080p"
    );
    assert_eq!(
        heal(&space, auto(1440), Column::Codec),
        auto(1440),
        "a legal draft stays"
    );

    let menu = vec![
        profile(
            "p-4k",
            vec![ok(PlayerCodec::Av1, 3840, 2160, 60, 25000)],
            Eligibility::Eligible,
            &[],
            false,
        ),
        profile(
            "p-1080",
            vec![ok(PlayerCodec::Av1, 1920, 1080, 60, 8000)],
            Eligibility::Eligible,
            &[],
            false,
        ),
        profile(
            "p-1440",
            vec![ok(PlayerCodec::Av1, 2560, 1440, 60, 12000)],
            Eligibility::Eligible,
            &[],
            true,
        ),
    ];
    assert_eq!(
        heal(&build_option_space(&menu, ALL), auto(720), Column::Codec).height,
        1440,
        "the recommendation when several rows would do"
    );

    let menu = vec![
        profile(
            "p-av1",
            vec![ok(PlayerCodec::Av1, 2560, 1440, 120, 20000)],
            Eligibility::Eligible,
            &[],
            true,
        ),
        profile(
            "p-h264",
            vec![ok(PlayerCodec::H264, 1920, 1080, 60, 8000)],
            Eligibility::Eligible,
            &[],
            false,
        ),
    ];
    assert_eq!(
        heal(
            &build_option_space(&menu, ALL),
            draft(DraftCodec::H264, 120, 1080),
            Column::Codec
        ),
        draft(DraftCodec::H264, 60, 1080),
        "the rate snaps when the new codec has no rung at it"
    );

    let menu = vec![
        profile(
            "p-4k",
            vec![ok(PlayerCodec::Av1, 3840, 2160, 60, 25000)],
            Eligibility::Eligible,
            &[],
            false,
        ),
        profile(
            "p-1080",
            vec![ok(PlayerCodec::Av1, 1920, 1080, 120, 12000)],
            Eligibility::Eligible,
            &[],
            true,
        ),
    ];
    assert_eq!(
        heal(
            &build_option_space(&menu, ALL),
            draft(DraftCodec::Av1, 120, 2160),
            Column::Resolution
        ),
        draft(DraftCodec::Av1, 60, 2160),
        "a resolution just chosen stays and the rate moves"
    );
}

#[test]
fn the_spec_reads_back_the_drafted_row_and_auto_names_its_codec() {
    let space = build_option_space(&response(), ALL);
    assert_eq!(
        launch_spec(&space, &auto(1440)),
        LaunchSpec {
            resolution: "2560×1440".into(),
            fps: "60 fps".into(),
            bitrate: "12 Mbps".into(),
            codec: "Auto · AV1".into(),
        }
    );
    assert_eq!(format_bitrate(800), "800 Kbps");
    assert_eq!(format_bitrate(12_500), "12.5 Mbps");
    assert_eq!(format_bitrate(15_000), "15 Mbps");
}

// --- the option space ----------------------------------------------------------------------------

#[test]
fn an_explicit_codec_row_credits_the_natural_chain() {
    // Two chains reach H.264 1080p60: the 1440p chain falls to it, the 1080p chain is it.
    let menu = vec![
        profile(
            "p-1440",
            vec![
                ok(PlayerCodec::H265, 2560, 1440, 60, 12000),
                rung(
                    PlayerCodec::H264,
                    1920,
                    1080,
                    60,
                    8000,
                    Eligibility::Eligible,
                    &[],
                    2,
                ),
            ],
            Eligibility::Eligible,
            &[],
            false,
        ),
        profile(
            "p-1080",
            vec![ok(PlayerCodec::H264, 1920, 1080, 60, 8000)],
            Eligibility::Eligible,
            &[],
            true,
        ),
    ];
    let space = build_option_space(&menu, ALL);
    let resolved = resolve(&space, &draft(DraftCodec::H264, 60, 1080)).unwrap();
    assert_eq!(resolved.profile_id, "p-1080");
    assert_eq!(resolved.codec, Some(DraftCodec::H264));
    assert_eq!(
        resolve(&space, &auto(1080)).unwrap().codec,
        None,
        "Auto sends no codec"
    );
}

#[test]
fn without_h264_auto_is_ineligible_where_its_first_allowed_rung_does_not_decode() {
    let menu = vec![profile(
        "p",
        vec![ok(PlayerCodec::Av1, 1920, 1080, 60, 8000)],
        Eligibility::Eligible,
        &[],
        true,
    )];
    let only_hevc = CodecMap {
        h264: false,
        hevc: true,
        av1: false,
        vp9: false,
    };
    let space = build_option_space(&menu, only_hevc);
    let row = resolve(&space, &auto(1080)).unwrap();
    assert_eq!(row.eligibility, Eligibility::Ineligible);
    assert_eq!(row.reasons[0].code, "codec_not_supported");
    assert!(!row.recommended);
}

#[test]
fn the_seed_is_the_recommendation_then_the_first_usable_row_then_1080p60() {
    let space = build_option_space(&response(), ALL);
    assert_eq!(default_draft(&space, Some("p-av1")), auto(1440));
    assert_eq!(
        default_draft(&space, Some("gone")),
        auto(2160),
        "the first row that is not ineligible (risky counts)"
    );
    assert_eq!(
        default_draft(&OptionSpace::default(), None),
        auto(1080),
        "an empty menu"
    );
}

// --- what Play sends -----------------------------------------------------------------------------

fn prefs(own: Option<&str>, global: Option<&str>, overrides: Option<bool>) -> ProfilePreferences {
    ProfilePreferences {
        default_profile_id: own.map(str::to_owned),
        global_default_profile_id: global.map(str::to_owned),
        user_overrides_allowed: overrides,
        steam_dialogs: None,
    }
}

#[test]
fn the_plan_is_one_click_where_the_servers_pick_streams_cleanly() {
    let details = AppDetails::default();
    let model = options_for(&response(), true, &details, ALL);
    let plan = launch_plan(
        &details,
        &model,
        Some(&prefs(None, None, None)),
        true,
        false,
    );
    assert_eq!(plan.server_pick, None);
    assert!(plan.one_click, "the recommendation is eligible");
    assert_eq!(plan.locked, None);

    // The account's default, offered and eligible: still one click, and it seeds the panel.
    let plan = launch_plan(
        &details,
        &model,
        Some(&prefs(Some("p-h264"), None, None)),
        true,
        false,
    );
    assert_eq!(plan.server_pick.as_deref(), Some("p-h264"));
    assert!(plan.one_click && plan.picks_account_default);
    assert_eq!(plan.seed_id.as_deref(), Some("p-h264"));

    // A risky default is not one click: Play sends the selection.
    let plan = launch_plan(
        &details,
        &model,
        Some(&prefs(Some("p-hevc"), None, None)),
        true,
        false,
    );
    assert!(!plan.one_click);
    assert_eq!(plan.seed_id.as_deref(), Some("p-hevc"));

    // A default outside the app's menu is skipped for the instance's.
    let plan = launch_plan(
        &details,
        &model,
        Some(&prefs(Some("elsewhere"), Some("p-h264"), None)),
        true,
        false,
    );
    assert_eq!(plan.server_pick.as_deref(), Some("p-h264"));
    assert!(!plan.picks_account_default);

    // Remembered settings for this game are never one click.
    let plan = launch_plan(&details, &model, Some(&prefs(None, None, None)), true, true);
    assert!(!plan.one_click);
}

#[test]
fn the_plan_locks_on_a_failed_read_an_unresolvable_force_pin_or_overrides_off() {
    let details = AppDetails::default();
    let model = options_for(&response(), true, &details, ALL);
    let plan = launch_plan(&details, &model, None, true, false);
    assert_eq!(plan.locked, Some(Lock::Prefs));
    assert!(plan.one_click);

    let plan = launch_plan(
        &details,
        &model,
        Some(&prefs(Some("p-h264"), None, Some(false))),
        true,
        false,
    );
    assert_eq!(plan.locked, Some(Lock::Overrides));
    assert_eq!(
        plan.server_pick, None,
        "the account default is not honoured"
    );

    let forced = AppDetails {
        profile_pin: Some("gone".into()),
        profile_forced: true,
        ..AppDetails::default()
    };
    let model = options_for(&response(), true, &forced, ALL);
    assert_eq!(model.pinned_profile_id, None);
    let plan = launch_plan(&forced, &model, Some(&prefs(None, None, None)), true, false);
    assert_eq!(plan.locked, Some(Lock::Forced));

    let pinned = AppDetails {
        profile_pin: Some("p-h264".into()),
        profile_forced: true,
        ..AppDetails::default()
    };
    let model = options_for(&response(), true, &pinned, ALL);
    assert_eq!(model.pinned_profile_id.as_deref(), Some("p-h264"));
    assert_eq!(model.seed, auto(1080), "a pinned app seeds from its pin");
    let plan = launch_plan(&pinned, &model, Some(&prefs(None, None, None)), true, false);
    assert_eq!(plan.locked, None, "a resolvable pin leaves the codec open");
}

#[test]
fn the_recommendation_line_names_the_committed_selection() {
    let space = build_option_space(&response(), ALL);
    let rec = recommended_shape(&space);
    assert_eq!(rec, Some((1440, 60)));
    let at = |d: Draft| resolve(&space, &d);
    assert_eq!(
        recommendation(false, at(auto(1440)).as_ref(), DraftCodec::Auto, rec).text,
        "Recommended for this device."
    );
    assert_eq!(
        recommendation(false, at(auto(2160)).as_ref(), DraftCodec::Auto, rec).tone,
        Tone::Risky
    );
    assert_eq!(
        recommendation(
            false,
            at(draft(DraftCodec::H264, 60, 1080)).as_ref(),
            DraftCodec::H264,
            rec
        )
        .text,
        "Custom setting. The recommendation is 1440p at 60 fps."
    );
    assert_eq!(
        recommendation(true, None, DraftCodec::Auto, rec).text,
        "Nothing in this list can stream to this device."
    );
}

#[test]
fn element_ids_round_trip() {
    for value in [
        RowValue::Codec(DraftCodec::Hevc),
        RowValue::PyroWave,
        RowValue::Fps(120),
        RowValue::Height(1440),
    ] {
        assert_eq!(row_value(&row_id(value)), Some(value));
    }
    assert_eq!(row_value("game.options.launch"), None);
    assert_eq!(row_value("game.options.codec.vp9"), None);
}

// --- Ultra-low latency (PyroWave), OF2-P ---------------------------------------------------------

fn with_pyrowave(mut p: ProfileOption, available: bool, reason: Option<&str>) -> ProfileOption {
    p.pyrowave = Some(quasar_client_core::player::ProfilePyroWave {
        mode: "allow".into(),
        available,
        reason: reason.map(str::to_owned),
        auto: false,
        auto_reason: None,
    });
    p
}

#[test]
fn the_pyrowave_offer_prefers_an_available_profile_then_the_recommended_reason() {
    let a = profile(
        "a",
        vec![ok(PlayerCodec::H264, 1280, 720, 60, 8000)],
        Eligibility::Eligible,
        &[],
        true,
    );
    let b = profile(
        "b",
        vec![ok(PlayerCodec::H264, 1920, 1080, 60, 12000)],
        Eligibility::Eligible,
        &[],
        false,
    );
    assert_eq!(
        pyrowave_offer(&[a.clone(), b.clone()]),
        None,
        "a server without the entry offers nothing"
    );
    let offer = pyrowave_offer(&[
        with_pyrowave(a.clone(), false, Some("host_no_pyrowave")),
        with_pyrowave(b.clone(), true, None),
    ])
    .unwrap();
    assert_eq!((offer.profile_id.as_str(), offer.available), ("b", true));
    let offer = pyrowave_offer(&[
        with_pyrowave(a, false, Some("device_no_webgpu")),
        with_pyrowave(b, false, Some("profile_disallows")),
    ])
    .unwrap();
    assert_eq!(
        offer.profile_id, "a",
        "the recommended profile's reason is the one shown"
    );
    assert_eq!(offer.reason.as_deref(), Some("device_no_webgpu"));
}

/// A PyroWave launch uses the profile the panel's rate and resolution resolve to when it offers
/// PyroWave (review of #412: it always sent the menu's offer profile), else the offer's.
#[test]
fn a_pyrowave_launch_uses_the_drafted_rungs_profile() {
    let a = profile(
        "a",
        vec![ok(PlayerCodec::H264, 1280, 720, 60, 8000)],
        Eligibility::Eligible,
        &[],
        true,
    );
    let b = profile(
        "b",
        vec![ok(PlayerCodec::H264, 1920, 1080, 60, 12000)],
        Eligibility::Eligible,
        &[],
        false,
    );
    let both = [
        with_pyrowave(a.clone(), true, None),
        with_pyrowave(b.clone(), true, None),
    ];
    let model = options_for(&both, true, &AppDetails::default(), ALL);
    let at = |height| Draft {
        pyrowave: true,
        ..auto(height)
    };
    assert_eq!(pyrowave_profile(&model, &at(720)).as_deref(), Some("a"));
    assert_eq!(
        pyrowave_profile(&model, &at(1080)).as_deref(),
        Some("b"),
        "the drafted 1080p rung's profile, not the recommended offer"
    );

    let only_a = [
        with_pyrowave(a, true, None),
        with_pyrowave(b, false, Some("profile_disallows")),
    ];
    let model = options_for(&only_a, true, &AppDetails::default(), ALL);
    assert_eq!(
        pyrowave_profile(&model, &at(1080)).as_deref(),
        Some("a"),
        "a rung whose profile does not offer it falls back to the offer"
    );
}

#[test]
fn the_pyrowave_row_follows_the_offer_once_the_app_plays_it() {
    let available = PyroWaveOffer {
        profile_id: "b".into(),
        available: true,
        reason: None,
    };
    let refused = PyroWaveOffer {
        profile_id: "a".into(),
        available: false,
        reason: Some("host_no_pyrowave".into()),
    };
    // Without a decoder here, the row says so whatever the server offers.
    assert_eq!(
        pyrowave_row_for(false, Some(&available), true),
        pyrowave_row()
    );
    let row = pyrowave_row_for(true, Some(&available), true);
    assert!(row.enabled && row.selected && row.title.is_none());
    let row = pyrowave_row_for(true, Some(&refused), false);
    assert!(!row.enabled);
    assert_eq!(
        row.title.as_deref(),
        Some("Your host's GPU cannot encode it (host_no_pyrowave)")
    );
    assert_eq!(
        row.sub, row.title,
        "the code is on the row, not only in its title"
    );
    let row = pyrowave_row_for(true, None, false);
    assert!(!row.enabled);
    assert_eq!(row.sub.as_deref(), Some(PYROWAVE_NOT_OFFERED));
}

#[test]
fn pyrowave_reasons_read_as_this_app_words() {
    assert_eq!(
        pyrowave_reason(Some("profile_disallows")),
        "Your host's profiles do not offer it (profile_disallows)"
    );
    // The two device codes share their words; the code tells them apart.
    assert_eq!(
        pyrowave_reason(Some("device_no_webtransport")),
        "This device has not told your host it can play it yet (device_no_webtransport)"
    );
    assert_eq!(
        pyrowave_reason(Some("device_no_webgpu")),
        "This device has not told your host it can play it yet (device_no_webgpu)"
    );
    assert_eq!(pyrowave_reason(None), "Not available (no reason given)");
    assert_eq!(
        pyrowave_reason(Some("gpu_pyrowave_busy")),
        "Not available (gpu_pyrowave_busy)"
    );
}
