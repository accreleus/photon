//! Launch-settings policy shared by every shell: which server rung a profile resolves to for a
//! codec choice, whether this device may select it, what warning it carries, and how a remembered
//! choice is validated before a one-interaction launch.
//!
//! This used to be written once per shell (macOS `ManualLaunchPolicy` + `AppDetailView`, tvOS
//! `TVLaunchPolicy` + `TVLaunchSettingsView`, macOS `AppState.rememberedProfile`), with the same
//! rules re-derived each time and one of them (tvOS quick launch) missing the validation step. It
//! lives here so Android, Windows and Linux shells get the same answers without a fourth copy.
//!
//! Everything here is a pure function of the server's profile list and the device's confirmed
//! decoder limits. Manual choices keep the server's advisory eligibility as a *warning*; the
//! confirmed decoder limit is the hard gate, and server authorization is still enforced at launch.

use crate::ffi_player::{FfiCodec, FfiProfileOption, FfiProfileRung};

/// One codec this device has confirmed it can decode, and the tallest stream it can decode in it.
///
/// A codec with no entry is not selectable. Shells that hold "supported codecs" and "max height per
/// codec" separately pass one entry per codec present in both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct FfiDecoderLimit {
    pub codec: FfiCodec,
    pub max_height: u32,
}

/// The rung `profile` resolves to for `codec`: the first rung in preference order, or the first
/// rung carrying `codec` when one is chosen.
#[uniffi::export]
pub fn launch_rung(profile: FfiProfileOption, codec: Option<FfiCodec>) -> Option<FfiProfileRung> {
    rung(&profile, codec).cloned()
}

fn rung(profile: &FfiProfileOption, codec: Option<FfiCodec>) -> Option<&FfiProfileRung> {
    let mut ordered: Vec<&FfiProfileRung> = profile.rungs.iter().collect();
    ordered.sort_by_key(|rung| rung.position);
    ordered
        .into_iter()
        .find(|rung| codec.is_none() || rung.codec == codec)
}

/// Whether this device may select `profile` with `codec`.
///
/// The server's own `eligible`/`risky` flags do not gate a manual choice (they become
/// [`launch_warning`]); the device's confirmed decoder limit does. `None` (Auto) is checked against
/// the H.264 limit, as both Apple shells did before this moved here.
#[uniffi::export]
pub fn launch_selectable(
    profile: FfiProfileOption,
    codec: Option<FfiCodec>,
    limits: Vec<FfiDecoderLimit>,
) -> bool {
    selectable(&profile, codec, &limits)
}

fn selectable(
    profile: &FfiProfileOption,
    codec: Option<FfiCodec>,
    limits: &[FfiDecoderLimit],
) -> bool {
    let Some(rung) = rung(profile, codec) else {
        return false;
    };
    let decode_codec = codec.unwrap_or(FfiCodec::H264);
    let Some(limit) = limits.iter().find(|limit| limit.codec == decode_codec) else {
        return false;
    };
    rung.width > 0 && rung.height > 0 && rung.fps > 0 && rung.height <= limit.max_height
}

/// The first server reason a manual choice is not recommended, or `None` when the server
/// considers it clean. A choice the server flags without a reason still gets a generic warning.
///
/// A launch profile's own verdict is its top rung's verdict (Quasar `EvaluateLaunchProfile`): a
/// 1080p60 chain whose top rung is AV1 or HEVC is `risky` with "client does not accept this rung's
/// codec" on a device that decodes neither. That reason describes the top rung, not an explicitly
/// chosen lower one, so a clean H.264 choice on such a chain carries no warning. A profile-level
/// reason that is not just the top rung's echo (a historical failure of the whole chain) still
/// warns.
#[uniffi::export]
pub fn launch_warning(profile: FfiProfileOption, codec: Option<FfiCodec>) -> Option<String> {
    let rung = rung(&profile, codec)?;
    let top = self::rung(&profile, None)?;
    let verdict_is_the_top_rungs = !std::ptr::eq(top, rung) && profile.reasons == top.reasons;
    if (profile.eligible || verdict_is_the_top_rungs) && rung.eligible && !rung.risky {
        return None;
    }
    Some(
        rung.reasons
            .iter()
            .chain(&profile.reasons)
            .next()
            .cloned()
            .unwrap_or_else(|| "Not recommended by automatic detection.".to_string()),
    )
}

/// The profile a frame-rate/resolution choice lands on. `None` for `fps` or `height` matches any.
///
/// Among profiles whose rung matches, prefers a selectable recommended one, then any selectable
/// one, then the first match (which the shell shows disabled, so the user sees why).
#[uniffi::export]
pub fn launch_match(
    profiles: Vec<FfiProfileOption>,
    codec: Option<FfiCodec>,
    fps: Option<u32>,
    height: Option<u32>,
    limits: Vec<FfiDecoderLimit>,
) -> Option<FfiProfileOption> {
    let matches: Vec<&FfiProfileOption> = profiles
        .iter()
        .filter(|profile| {
            rung(profile, codec).is_some_and(|rung| {
                fps.is_none_or(|fps| rung.fps == fps)
                    && height.is_none_or(|height| rung.height == height)
            })
        })
        .collect();
    let usable = |profile: &&&FfiProfileOption| selectable(profile, codec, &limits);
    matches
        .iter()
        .find(|profile| usable(profile) && profile.recommended)
        .or_else(|| matches.iter().find(usable))
        .or_else(|| matches.first())
        .map(|profile| (*profile).clone())
}

/// The profile to keep selected when the user switches to `codec`.
///
/// Keeps the previous frame rate and height when a selectable profile offers them in the new
/// codec, else the recommended selectable profile, else the first selectable one. `None` means no
/// profile is selectable in `codec`, and the shell falls back to Auto.
#[uniffi::export]
pub fn launch_codec_switch(
    profiles: Vec<FfiProfileOption>,
    codec: Option<FfiCodec>,
    previous_fps: Option<u32>,
    previous_height: Option<u32>,
    limits: Vec<FfiDecoderLimit>,
) -> Option<String> {
    let options: Vec<&FfiProfileOption> = profiles
        .iter()
        .filter(|profile| selectable(profile, codec, &limits))
        .collect();
    options
        .iter()
        .find(|profile| {
            rung(profile, codec).is_some_and(|rung| {
                Some(rung.fps) == previous_fps && Some(rung.height) == previous_height
            })
        })
        .or_else(|| options.iter().find(|profile| profile.recommended))
        .or_else(|| options.first())
        .map(|profile| profile.id.clone())
}

/// The user-facing codec name. `None` is the server-negotiated choice.
#[uniffi::export]
pub fn launch_codec_display_name(codec: Option<FfiCodec>) -> String {
    match codec {
        Some(FfiCodec::H264) => "H.264",
        Some(FfiCodec::H265) => "HEVC",
        Some(FfiCodec::Av1) => "AV1",
        None => "Auto codec",
    }
    .to_string()
}

/// The stored/wire spelling of a codec (`"h264"`, `"h265"`, `"av1"`), as shells persist it.
#[uniffi::export]
pub fn launch_codec_storage_value(codec: FfiCodec) -> String {
    match codec {
        FfiCodec::H264 => "h264",
        FfiCodec::H265 => "h265",
        FfiCodec::Av1 => "av1",
    }
    .to_string()
}

/// The codec a stored value names, or `None` for no value or one this build does not know.
#[uniffi::export]
pub fn launch_codec_from_storage(value: Option<String>) -> Option<FfiCodec> {
    match value.as_deref() {
        Some("h264") => Some(FfiCodec::H264),
        Some("h265") => Some(FfiCodec::H265),
        Some("av1") => Some(FfiCodec::Av1),
        _ => None,
    }
}

/// One line describing a launch choice before the stream exists, for the detail screen and the
/// session HUD's "requested" row.
///
/// Auto (`profile_id: None`) names the server's recommendation when there is one. Auto leaves the
/// choice to the server (app pin, then the user's preference, then the recommendation), so this is
/// what the server is expected to pick, not a promise.
#[uniffi::export]
pub fn launch_choice_summary(
    profile_id: Option<String>,
    codec: Option<FfiCodec>,
    profiles: Vec<FfiProfileOption>,
) -> String {
    let Some(profile_id) = profile_id else {
        let recommended = profiles
            .iter()
            .find(|profile| profile.recommended && profile.eligible)
            .and_then(|profile| rung(profile, None));
        return match recommended {
            Some(rung) => format!(
                "Auto · Server default · recommended {}×{} · {} fps",
                rung.width, rung.height, rung.fps
            ),
            None => "Auto · Server default".to_string(),
        };
    };
    let Some(rung) = profiles
        .iter()
        .find(|profile| profile.id == profile_id)
        .and_then(|profile| rung(profile, codec))
    else {
        return "Saved profile · Checking availability".to_string();
    };
    format!(
        "{}×{} · {} fps · {}",
        rung.width,
        rung.height,
        rung.fps,
        launch_codec_display_name(codec)
    )
}

/// Whether a remembered choice may be launched without showing the settings screen.
///
/// A remembered "server default" (`profile_id: None`) always may. A remembered profile may only
/// when the profile list is loaded (`profiles: Some`), still contains it, its stored codec is one
/// this build knows, and this device can still decode it. Anything else routes the user through the
/// settings screen rather than sending a removed or newly unsupported profile.
#[uniffi::export]
pub fn launch_saved_choice_usable(
    profile_id: Option<String>,
    codec: Option<String>,
    profiles: Option<Vec<FfiProfileOption>>,
    limits: Vec<FfiDecoderLimit>,
) -> bool {
    let Some(profile_id) = profile_id else {
        return true;
    };
    let parsed = launch_codec_from_storage(codec.clone());
    if codec.is_some() && parsed.is_none() {
        return false;
    }
    let Some(profiles) = profiles else {
        return false;
    };
    profiles
        .iter()
        .find(|profile| profile.id == profile_id)
        .is_some_and(|profile| selectable(profile, parsed, &limits))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rung(position: u64, codec: FfiCodec, height: u32, fps: u32) -> FfiProfileRung {
        FfiProfileRung {
            position,
            codec: Some(codec),
            width: height * 16 / 9,
            height,
            fps,
            bitrate_kbps: 8000,
            eligible: true,
            risky: false,
            reasons: vec![],
        }
    }

    fn profile(id: &str, recommended: bool, rungs: Vec<FfiProfileRung>) -> FfiProfileOption {
        FfiProfileOption {
            id: id.to_string(),
            name: id.to_string(),
            eligible: true,
            reasons: vec![],
            recommended,
            rungs,
        }
    }

    fn limits(entries: &[(FfiCodec, u32)]) -> Vec<FfiDecoderLimit> {
        entries
            .iter()
            .map(|&(codec, max_height)| FfiDecoderLimit { codec, max_height })
            .collect()
    }

    fn full() -> Vec<FfiDecoderLimit> {
        limits(&[(FfiCodec::H264, 2160), (FfiCodec::H265, 2160)])
    }

    const HEVC: Option<FfiCodec> = Some(FfiCodec::H265);

    #[test]
    fn the_rung_follows_preference_order_and_the_chosen_codec() {
        let p = profile(
            "p",
            true,
            vec![
                rung(2, FfiCodec::H264, 1080, 60),
                rung(1, FfiCodec::H265, 1440, 60),
            ],
        );
        assert_eq!(launch_rung(p.clone(), None).unwrap().codec, HEVC);
        assert_eq!(
            launch_rung(p.clone(), Some(FfiCodec::H264)).unwrap().height,
            1080
        );
        assert!(launch_rung(p, Some(FfiCodec::Av1)).is_none());
    }

    // Ported from shells/tvos/Tests/TVLaunchPolicyTests.swift.
    #[test]
    fn advisory_ineligibility_is_a_warning_but_decoder_limits_gate() {
        let mut p = profile("1080p60", true, vec![rung(1, FfiCodec::H265, 1080, 60)]);
        assert!(launch_selectable(p.clone(), HEVC, full()));
        assert!(!launch_selectable(
            p.clone(),
            HEVC,
            limits(&[(FfiCodec::H264, 2160)])
        ));
        p.eligible = false;
        assert!(launch_selectable(
            p.clone(),
            HEVC,
            limits(&[(FfiCodec::H265, 2160)])
        ));
        p.eligible = true;
        p.rungs[0].risky = true;
        assert!(launch_selectable(
            p.clone(),
            HEVC,
            limits(&[(FfiCodec::H265, 2160)])
        ));
        assert!(launch_warning(p.clone(), HEVC).is_some());
        assert!(!launch_selectable(
            p,
            HEVC,
            limits(&[(FfiCodec::H265, 720)])
        ));
    }

    // Ported from shells/macos/Tests/ManualLaunchPolicyTests.swift.
    #[test]
    fn manual_choices_keep_warnings_and_enforce_real_decoder_bounds() {
        let mut r = rung(1, FfiCodec::H265, 1080, 120);
        r.eligible = false;
        r.risky = true;
        r.reasons = vec!["Display refresh is below the requested frame rate.".into()];
        let mut p = profile("1080p120", false, vec![r.clone()]);
        p.eligible = false;
        p.reasons = vec!["Previous performance failure".into()];
        let h264_limited = limits(&[(FfiCodec::H264, 1080), (FfiCodec::H265, 2160)]);
        let hevc_limited = limits(&[(FfiCodec::H264, 2160), (FfiCodec::H265, 720)]);
        assert!(launch_selectable(p.clone(), HEVC, h264_limited.clone()));
        assert_eq!(launch_warning(p.clone(), HEVC), r.reasons.first().cloned());
        assert!(!launch_selectable(
            p.clone(),
            HEVC,
            limits(&[(FfiCodec::H264, 1080)])
        ));
        assert!(!launch_selectable(p.clone(), HEVC, hevc_limited.clone()));
        assert!(!launch_selectable(
            p,
            Some(FfiCodec::Av1),
            h264_limited.clone()
        ));

        let auto = profile("auto-test", true, vec![rung(0, FfiCodec::H264, 1080, 60)]);
        assert!(launch_selectable(auto.clone(), None, h264_limited));
        assert!(!launch_selectable(
            auto,
            None,
            limits(&[(FfiCodec::H264, 720), (FfiCodec::H265, 2160)])
        ));

        let high = profile("1440p60", true, vec![rung(0, FfiCodec::H264, 1440, 60)]);
        assert!(launch_selectable(high, Some(FfiCodec::H264), hevc_limited));

        let av1 = profile("4k60-av1", true, vec![rung(0, FfiCodec::Av1, 2160, 60)]);
        let av1_limits = |height| {
            limits(&[
                (FfiCodec::H264, 2160),
                (FfiCodec::H265, 2160),
                (FfiCodec::Av1, height),
            ])
        };
        assert!(launch_selectable(
            av1.clone(),
            Some(FfiCodec::Av1),
            av1_limits(2160)
        ));
        assert!(!launch_selectable(
            av1,
            Some(FfiCodec::Av1),
            av1_limits(1080)
        ));
    }

    /// Quasar's 1080p60 chain is AV1 > HEVC > H.264. On a device that reports only H.264 the
    /// launch profile is `risky` with the top rung's codec reason; choosing H.264 explicitly must
    /// not show that reason, while Auto (which starts at the top rung) and a chain-wide historical
    /// failure still warn.
    #[test]
    fn a_clean_lower_rung_does_not_inherit_the_top_rungs_codec_warning() {
        const REFUSED: &str = "client does not accept this rung's codec";
        let mut av1 = rung(1, FfiCodec::Av1, 1080, 60);
        av1.eligible = false;
        av1.reasons = vec![REFUSED.into()];
        let mut hevc = rung(2, FfiCodec::H265, 1080, 60);
        hevc.eligible = false;
        hevc.reasons = vec![REFUSED.into()];
        let mut p = profile(
            "1080p60",
            false,
            vec![av1, hevc, rung(3, FfiCodec::H264, 1080, 60)],
        );
        p.eligible = false;
        p.reasons = vec![REFUSED.into()];

        assert_eq!(launch_warning(p.clone(), Some(FfiCodec::H264)), None);
        assert_eq!(launch_warning(p.clone(), HEVC).as_deref(), Some(REFUSED));
        assert_eq!(launch_warning(p.clone(), None).as_deref(), Some(REFUSED));

        p.reasons = vec!["this client previously failed performance certification".into()];
        assert_eq!(
            launch_warning(p, Some(FfiCodec::H264)).as_deref(),
            Some("this client previously failed performance certification")
        );
    }

    /// Characterization for ACC-141, not a regression test: nothing here changed. The ACC-141
    /// fix is in the player, which now hands this module the 1080p60 AV1 > HEVC > H.264 ladder as
    /// `eligible` on a device without AV1 (covered in `tests/player_policy.rs`). This pins down
    /// what the cascade then does with that input: HEVC and H.264 at that resolution, with no
    /// warning, and no AV1 because AV1 has no decoder limit. A device that *does* decode AV1
    /// would see the ineligible AV1 rung as selectable-with-a-warning, since server flags only
    /// warn here (see `advisory_ineligibility_is_a_warning_but_decoder_limits_gate`).
    #[test]
    fn characterize_a_resolved_risky_ladder_offers_its_decodable_codecs_only() {
        const REFUSED: &str = "client does not accept this rung's codec";
        let mut av1 = rung(1, FfiCodec::Av1, 1080, 60);
        av1.eligible = false;
        av1.reasons = vec![REFUSED.into()];
        let mut ladder = profile(
            "1080p60",
            false,
            vec![
                av1,
                rung(2, FfiCodec::H265, 1080, 60),
                rung(3, FfiCodec::H264, 1080, 60),
            ],
        );
        ladder.reasons = vec![REFUSED.into()];
        let low = profile("720p60", true, vec![rung(1, FfiCodec::H264, 720, 60)]);
        let all = vec![low, ladder.clone()];
        let no_av1 = full();

        for codec in [HEVC, Some(FfiCodec::H264)] {
            assert!(launch_selectable(ladder.clone(), codec, no_av1.clone()));
            assert_eq!(launch_warning(ladder.clone(), codec), None);
            assert_eq!(
                launch_match(all.clone(), codec, Some(60), Some(1080), no_av1.clone())
                    .map(|found| found.id)
                    .as_deref(),
                Some("1080p60")
            );
            assert_eq!(
                launch_codec_switch(all.clone(), codec, Some(60), Some(1080), no_av1.clone())
                    .as_deref(),
                Some("1080p60"),
                "switching codec keeps 1080p60"
            );
        }
        assert!(!launch_selectable(
            ladder.clone(),
            Some(FfiCodec::Av1),
            no_av1.clone()
        ));
        assert_eq!(
            launch_codec_switch(all, Some(FfiCodec::Av1), Some(60), Some(1080), no_av1),
            None,
            "AV1 is not offered"
        );
        assert_eq!(
            launch_warning(ladder, None).as_deref(),
            Some(REFUSED),
            "Auto starts at the refused top rung and still says so"
        );
    }

    #[test]
    fn a_rung_with_a_zero_dimension_is_never_selectable() {
        let mut r = rung(1, FfiCodec::H264, 1080, 60);
        r.fps = 0;
        assert!(!launch_selectable(
            profile("p", true, vec![r]),
            None,
            full()
        ));
    }

    #[test]
    fn a_clean_choice_has_no_warning_and_a_flagged_one_without_reasons_gets_the_generic_one() {
        let mut p = profile("p", true, vec![rung(1, FfiCodec::H264, 1080, 60)]);
        assert_eq!(launch_warning(p.clone(), None), None);
        p.eligible = false;
        assert_eq!(
            launch_warning(p, None).as_deref(),
            Some("Not recommended by automatic detection.")
        );
    }

    #[test]
    fn a_match_prefers_selectable_recommended_then_selectable_then_first() {
        let mut blocked = rung(1, FfiCodec::H265, 1080, 60);
        blocked.width = 0;
        let unselectable_recommended = profile("blocked", true, vec![blocked]);
        let plain = profile("plain", false, vec![rung(1, FfiCodec::H265, 1080, 60)]);
        let best = profile("best", true, vec![rung(1, FfiCodec::H265, 1080, 60)]);
        let ok = limits(&[(FfiCodec::H265, 2160)]);
        let id = |found: Option<FfiProfileOption>| found.map(|p| p.id);

        assert_eq!(
            id(launch_match(
                vec![plain.clone(), best.clone()],
                HEVC,
                Some(60),
                Some(1080),
                ok.clone()
            )),
            Some("best".into())
        );
        assert_eq!(
            id(launch_match(
                vec![unselectable_recommended.clone(), plain.clone()],
                HEVC,
                Some(60),
                None,
                ok.clone()
            )),
            Some("plain".into()),
            "a selectable profile beats a recommended one this device cannot select"
        );
        assert_eq!(
            id(launch_match(
                vec![plain.clone(), best],
                HEVC,
                None,
                Some(1080),
                limits(&[(FfiCodec::H265, 720)])
            )),
            Some("plain".into()),
            "nothing selectable: the first match is shown (disabled)"
        );
        // Ported from TVLaunchPolicyTests: no rung at the asked-for rate or codec.
        assert!(launch_match(vec![plain.clone()], None, Some(120), Some(1080), ok).is_none());
        assert!(launch_match(
            vec![plain],
            Some(FfiCodec::H264),
            Some(60),
            Some(1080),
            limits(&[(FfiCodec::H264, 2160)])
        )
        .is_none());
    }

    #[test]
    fn a_codec_switch_keeps_the_previous_shape_when_it_can() {
        let all = vec![
            profile("a-1080p60", false, vec![rung(1, FfiCodec::H265, 1080, 60)]),
            profile("b-1440p60", true, vec![rung(1, FfiCodec::H265, 1440, 60)]),
            profile("c-720p60", false, vec![rung(1, FfiCodec::H264, 720, 60)]),
        ];
        assert_eq!(
            launch_codec_switch(all.clone(), HEVC, Some(60), Some(1080), full()).as_deref(),
            Some("a-1080p60")
        );
        assert_eq!(
            launch_codec_switch(all.clone(), HEVC, Some(30), Some(1080), full()).as_deref(),
            Some("b-1440p60"),
            "no same-shape option: the recommended one"
        );
        assert_eq!(
            launch_codec_switch(all, Some(FfiCodec::Av1), Some(60), Some(1080), full()),
            None,
            "nothing selectable in the new codec: fall back to Auto"
        );
    }

    #[test]
    fn codec_spellings_round_trip_and_unknown_values_stay_unknown() {
        for codec in [FfiCodec::H264, FfiCodec::H265, FfiCodec::Av1] {
            assert_eq!(
                launch_codec_from_storage(Some(launch_codec_storage_value(codec))),
                Some(codec)
            );
        }
        assert_eq!(launch_codec_from_storage(Some("future".into())), None);
        assert_eq!(launch_codec_from_storage(None), None);
        assert_eq!(launch_codec_display_name(HEVC), "HEVC");
        assert_eq!(launch_codec_display_name(None), "Auto codec");
    }

    #[test]
    fn the_summary_names_the_choice_or_says_it_is_pending() {
        let p = profile("1080p60", true, vec![rung(1, FfiCodec::H265, 1080, 60)]);
        assert_eq!(
            launch_choice_summary(None, None, vec![p.clone()]),
            "Auto · Server default · recommended 1920×1080 · 60 fps"
        );
        let mut not_recommended = p.clone();
        not_recommended.recommended = false;
        assert_eq!(
            launch_choice_summary(None, None, vec![not_recommended]),
            "Auto · Server default"
        );
        assert_eq!(
            launch_choice_summary(Some("1080p60".into()), HEVC, vec![p.clone()]),
            "1920×1080 · 60 fps · HEVC"
        );
        assert_eq!(
            launch_choice_summary(Some("gone".into()), None, vec![p]),
            "Saved profile · Checking availability"
        );
    }

    #[test]
    fn a_saved_choice_is_only_quick_launched_while_it_is_still_valid() {
        let loaded = Some(vec![profile(
            "1080p60",
            true,
            vec![rung(1, FfiCodec::H265, 1080, 60)],
        )]);
        let id = || Some("1080p60".to_string());
        let hevc = || Some("h265".to_string());
        assert!(launch_saved_choice_usable(None, None, None, vec![]));
        assert!(launch_saved_choice_usable(
            id(),
            hevc(),
            loaded.clone(),
            full()
        ));
        assert!(
            !launch_saved_choice_usable(id(), hevc(), None, full()),
            "profiles not loaded"
        );
        assert!(!launch_saved_choice_usable(
            Some("removed".into()),
            hevc(),
            loaded.clone(),
            full()
        ));
        assert!(!launch_saved_choice_usable(
            id(),
            Some("future".into()),
            loaded.clone(),
            full()
        ));
        assert!(!launch_saved_choice_usable(
            id(),
            hevc(),
            loaded,
            limits(&[(FfiCodec::H265, 720)])
        ));
    }
}
