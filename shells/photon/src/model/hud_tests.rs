//! The HUD's rules, with the web client's own cases (`hudAutoHide.test.ts`, `hudKeys.test.ts`,
//! `overlayPreferences.test.ts`, `swapOutcome.test.ts`, `RenderResolutionControl.test.tsx`).

use super::*;
use quasar_client_core::player::{
    SessionOverlayPreferences, StripItems, UiPreferences, VerdictFalsifier,
};

/// The window's drag strip: released and windowed only. Full screen and a capture both set
/// `bar_hidden` (as does the handoff's fade); the loader's and a card's stage have none. The
/// HUD's dock does not enter into it: the strip lies under the HUD on every dock.
#[test]
fn the_drag_strip_is_for_a_released_windowed_picture_only() {
    assert!(title_drag(false, false, false, false), "released, windowed");
    assert!(!title_drag(false, true, false, false), "full screen");
    assert!(!title_drag(true, true, false, false), "captured");
    assert!(
        !title_drag(true, false, false, false),
        "captured, before the cue follows"
    );
    assert!(!title_drag(false, false, true, false), "the loader");
    assert!(!title_drag(false, false, false, true), "a card");
}

/// On a narrow window the bar drops the app's name first, then the codec chip, so the focused
/// control's name and chord keep their room; an unknown width keeps the whole bar, and the item
/// set's own choice still holds.
#[test]
fn a_narrow_bar_drops_the_title_then_the_codec() {
    let mut view = crate::model::fixture::hud_view();
    let fit = |view: &HudView| (view.bar_shows().title, view.bar_shows().codec);
    assert_eq!(fit(&view), (true, true), "width unknown");
    view.region_w = Some(1280.0);
    assert_eq!(fit(&view), (true, true));
    view.region_w = Some(840.0);
    assert_eq!(
        fit(&view),
        (false, true),
        "840 pt: the name goes, the chip stays"
    );
    view.region_w = Some(720.0);
    assert_eq!(fit(&view), (false, false), "720 pt: both go");
    // A long notice holding the hint slot takes the chip's room too.
    view.region_w = Some(840.0);
    view.notice = Some("Couldn't save the layout: the server refused the change, try again".into());
    assert_eq!(fit(&view), (false, false));
    view.notice = None;
    // The pill (not summoned) has no sections: more room at the same width.
    view.level = Level::Pill;
    view.region_w = Some(720.0);
    assert!(view.bar_base_w() < 720.0);
    view.level = Level::Bar;
    view.region_w = Some(1280.0);
    view.prefs.items.codec = false;
    assert_eq!(fit(&view), (true, false));
}

/// `DisplayPane`'s notes: each control says what it changes, the ladder's chip while it owns the
/// size, and why there is nothing to pick.
#[test]
fn display_notes_say_what_each_control_changes() {
    let notes = display_notes((1280, 720), 3, true, true);
    assert_eq!(notes.stream_auto.as_deref(), Some("Auto · 1280×720"));
    assert_eq!(notes.stream, STREAM_RESOLUTION_NOTE);
    // The size encoded now, which the ladder moved from the launch size.
    assert!(notes.render.starts_with("Keeps the stream at 1280×720."));
    assert_eq!(notes.scale, UI_SCALE_NOTE);
    assert!(
        !notes.scale.contains("KDE"),
        "no host-specific name on this Mac"
    );
    let one = display_notes((1920, 1080), 1, true, false);
    assert_eq!(one.stream_auto, None);
    assert_eq!(one.stream, STREAM_ONE_RESOLUTION_NOTE);
    let fixed = display_notes((1920, 1080), 3, false, false);
    assert_eq!(fixed.stream, STREAM_RESIZE_UNSUPPORTED_NOTE);
}

#[test]
fn an_open_shelf_or_a_swap_pins_the_hud_under_every_preference() {
    for mode in AutoHide::ALL {
        assert!(rest_visible(mode, true, true, false, 60_000), "{mode:?}");
        assert!(rest_visible(mode, true, false, true, 60_000), "{mode:?}");
    }
}

#[test]
fn on_capture_hides_only_after_the_idle_grace_while_captured() {
    assert!(rest_visible(
        AutoHide::OnCapture,
        false,
        false,
        false,
        60_000
    ));
    assert!(rest_visible(
        AutoHide::OnCapture,
        true,
        false,
        false,
        IDLE_HIDE_MS
    ));
    assert!(!rest_visible(
        AutoHide::OnCapture,
        true,
        false,
        false,
        IDLE_HIDE_MS + 1
    ));
    assert!(rest_visible(
        AutoHide::AlwaysVisible,
        true,
        false,
        false,
        60_000
    ));
    assert!(!rest_visible(
        AutoHide::NeverVisible,
        false,
        false,
        false,
        0
    ));
}

#[test]
fn nothing_is_drawn_over_the_picture_while_captured() {
    let prefs = HudPrefs {
        auto_hide: AutoHide::AlwaysVisible,
        ..HudPrefs::default()
    };
    for open in [None, Some(Open::Bar), Some(Open::Shelf(HudTab::Stats))] {
        assert_eq!(level(open, &prefs, true, true), Level::Hidden, "{open:?}");
    }
    assert_eq!(level(None, &prefs, false, false), Level::Pill);
    assert_eq!(level(Some(Open::Bar), &prefs, false, false), Level::Bar);
    assert_eq!(
        level(Some(Open::Shelf(HudTab::Games)), &prefs, false, false),
        Level::Shelf
    );
    let never = HudPrefs {
        auto_hide: AutoHide::NeverVisible,
        ..HudPrefs::default()
    };
    assert_eq!(level(None, &never, false, false), Level::Hidden);
    assert_eq!(level(Some(Open::Bar), &never, false, false), Level::Bar);
    assert_eq!(
        level(None, &never, false, true),
        Level::Pill,
        "a swap pins it"
    );
}

#[test]
fn summon_toggles_escape_steps_back_and_a_section_toggles_itself() {
    assert_eq!(summon(None), Some(Open::Bar));
    assert_eq!(summon(Some(Open::Bar)), None);
    assert_eq!(summon(Some(Open::Shelf(HudTab::Input))), None);
    assert_eq!(escape(Some(Open::Shelf(HudTab::Input))), Some(Open::Bar));
    assert_eq!(escape(Some(Open::Bar)), None);
    assert_eq!(
        escape(None),
        None,
        "Escape at rest does nothing (and never ends a session)"
    );
    assert_eq!(
        press_tab(Some(Open::Bar), HudTab::Stats),
        Some(Open::Shelf(HudTab::Stats))
    );
    assert_eq!(
        press_tab(Some(Open::Shelf(HudTab::Stats)), HudTab::Stats),
        Some(Open::Bar)
    );
    assert_eq!(
        press_tab(Some(Open::Shelf(HudTab::Stats)), HudTab::Games),
        Some(Open::Shelf(HudTab::Games))
    );
}

#[test]
fn sections_step_and_wrap() {
    assert_eq!(HudTab::Games.step(1), HudTab::Input);
    assert_eq!(HudTab::Display.step(1), HudTab::Games);
    assert_eq!(HudTab::Games.step(-1), HudTab::Display);
    for tab in HudTab::ALL {
        assert_eq!(HudTab::parse(tab.name()), Some(tab));
    }
}

#[test]
fn presets_have_their_item_sets_and_an_edited_set_is_custom_until_undone() {
    assert_eq!(Items::of(Preset::Full).preset(), Preset::Full);
    let minimal = Items::of(Preset::Minimal);
    assert!(minimal.signal && minimal.capture && minimal.mic && minimal.exit);
    assert!(!minimal.identity && !minimal.metrics && !minimal.fullscreen);
    assert_eq!(minimal.preset(), Preset::Minimal);
    let metrics = Items::of(Preset::Metrics);
    assert!(metrics.metrics && metrics.hint && !metrics.signal && !metrics.codec);
    let mut edited = Items::of(Preset::Full);
    edited.codec = false;
    assert_eq!(edited.preset(), Preset::Custom);
    edited.codec = true;
    assert_eq!(edited.preset(), Preset::Full);
}

#[test]
fn server_preferences_are_read_defensively() {
    assert_eq!(
        HudPrefs::from_core(&UiPreferences::default()),
        HudPrefs::default()
    );
    let stored = UiPreferences {
        session_overlay: SessionOverlayPreferences {
            strip_preset: Some(StripPreset::Full),
            strip_items: Some(StripItems {
                identity: Some(false),
                codec: Some(false),
                metrics: Some(false),
                hint: Some(false),
                fullscreen: Some(false),
                ..StripItems::default()
            }),
            strip_position: Some(StripPosition::Unknown("diagonal".into())),
            strip_auto_hide: Some(StripAutoHide::NeverVisible),
        },
    };
    let prefs = HudPrefs::from_core(&stored);
    assert_eq!(
        prefs.preset,
        Preset::Minimal,
        "the item set wins over the name"
    );
    assert_eq!(prefs.dock, Dock::Bottom, "an unknown dock is the default");
    assert_eq!(prefs.auto_hide, AutoHide::NeverVisible);
    let named = UiPreferences {
        session_overlay: SessionOverlayPreferences {
            strip_preset: Some(StripPreset::Metrics),
            strip_position: Some(StripPosition::Left),
            ..SessionOverlayPreferences::default()
        },
    };
    let prefs = HudPrefs::from_core(&named);
    assert_eq!(prefs.items, Items::of(Preset::Metrics));
    assert_eq!(prefs.dock, Dock::Left);
}

#[test]
fn an_edit_names_every_field_so_core_sends_what_differs() {
    let prefs = HudPrefs::default().with_preset(Preset::Minimal);
    let edit = prefs.edit();
    assert_eq!(edit.strip_preset, Some(StripPreset::Minimal));
    assert_eq!(edit.strip_items.unwrap().identity, Some(false));
    assert_eq!(edit.strip_position, Some(StripPosition::Bottom));
    assert_eq!(edit.strip_auto_hide, Some(StripAutoHide::OnCapture));
}

#[test]
fn render_sizes_are_the_stream_and_the_ladder_below_it_at_its_aspect() {
    assert_eq!(
        render_options(1920, 1080),
        vec![(1920, 1080), (1600, 900), (1280, 720), (960, 540)]
    );
    assert_eq!(
        render_options(1920, 1200),
        vec![(1920, 1200)],
        "16:10 has no ladder"
    );
    assert!(render_options(0, 0).is_empty());
}

#[test]
fn the_session_s_own_scale_joins_the_steps_in_order() {
    let steps = scale_options(None);
    assert_eq!(steps.len(), UI_SCALE_STEPS.len());
    let odd = UiScale::from_f64(1.1).unwrap();
    let with = scale_options(Some(odd));
    assert_eq!(with.len(), UI_SCALE_STEPS.len() + 1);
    assert_eq!(with[1], odd);
    assert_eq!(scale_percent(with[2]), 125);
    assert_eq!(
        scale_options(Some(UiScale::from_f64(1.5).unwrap())).len(),
        7
    );
}

/// A session playing with `health` measured over a launch of 1920×1080 at 120 fps, 30 Mbps.
fn measured(
    health: quasar_client_core::stream_health::StreamHealth,
) -> (PlayerState, ActiveSession) {
    use quasar_client_core::player::{LaunchProgress, StreamDescription};
    let session = ActiveSession {
        id: Some(Uuid::from_u128(5)),
        app_id: Uuid::from_u128(1),
        phase: PlaybackPhase::Playing,
        server_state: None,
        stream: Some(StreamDescription {
            width: 1920,
            height: 1080,
            fps: 120,
            bitrate_kbps: 30_000,
            codec: Some(PlayerCodec::H265),
            microphone_granted: false,
            rungs: Vec::new(),
            external_resize_supported: None,
            external_width: None,
            external_height: None,
            external_owner: None,
            render_width: None,
            render_height: None,
            ui_scale: None,
            playout0_ms: None,
        }),
        progress: LaunchProgress {
            first_frame: true,
            ..LaunchProgress::default()
        },
        stream_health: health,
        ..crate::model::fixture::active_session(Uuid::from_u128(1))
    };
    (PlayerState::default(), session)
}

fn health() -> quasar_client_core::stream_health::StreamHealth {
    quasar_client_core::stream_health::StreamHealth::default()
}

#[test]
fn fps_is_the_streams_decoded_rate_not_the_displays() {
    // A 120 fps stream on a 60 Hz panel: the decoder sees 120, the panel shows 60.
    let (state, session) = measured(quasar_client_core::stream_health::StreamHealth {
        decoded_fps: Some(120.0),
        present_fps: Some(60.0),
        ..health()
    });
    let readout = Readout::of(&state, &session);
    assert_eq!(readout.fps, Some(120.0));
    assert_eq!(readout.presented_fps, Some(60.0));
    assert_eq!(readout.presented_decoded_ratio, Some(0.5));
    assert_eq!(figures(&readout)[0].value, "120");
    let rows = stat_rows(&readout);
    assert_eq!(rows[2].value, "120 fps");
    assert_eq!(
        rows[3].value, "60 fps (50%)",
        "the panel's rate is its own row, with the share of decoded frames it presents"
    );
    assert_eq!(
        rows.len(),
        12,
        "no row of its own for the share: it would open a column of one"
    );
}

#[test]
fn bitrate_is_the_received_rate_not_the_launch_target() {
    let (state, session) = measured(quasar_client_core::stream_health::StreamHealth {
        bitrate_now_kbps: Some(18_400.0),
        ..health()
    });
    let readout = Readout::of(&state, &session);
    assert_eq!(readout.bitrate_mbps, Some(18.4));
    assert_eq!(readout.target_bitrate_mbps, Some(30.0));
    assert_eq!(figures(&readout)[2].value, "18.4");
    assert_eq!(stat_rows(&readout)[11].value, "18.4 of 30.0 Mbps");
    // Nothing received yet: a dash, never the target dressed as a measurement.
    let (state, session) = measured(health());
    assert_eq!(figures(&Readout::of(&state, &session))[2].value, "–");
}

#[test]
fn resolution_is_the_size_encoded_now() {
    let (state, mut session) = measured(health());
    let launch = Readout::of(&state, &session);
    assert_eq!((launch.width, launch.height), (Some(1920), Some(1080)));
    let stream = session.stream.as_mut().unwrap();
    stream.external_width = Some(1280);
    stream.external_height = Some(720);
    let adapted = Readout::of(&state, &session);
    assert_eq!(stat_rows(&adapted)[0].value, "1280×720 @ 120");
}

#[test]
fn codec_is_the_servers_resolved_codec() {
    let (state, session) = measured(health());
    assert_eq!(Readout::of(&state, &session).codec, Some("HEVC"));
}

#[test]
fn latency_is_the_round_trip_the_engine_measured() {
    let (mut state, session) = measured(quasar_client_core::stream_health::StreamHealth {
        input_rtt_p50_ms: Some(9.4),
        ..health()
    });
    assert_eq!(Readout::of(&state, &session).latency_ms, Some(9.4));
    // A shell's own measurement, when one is sent, comes first.
    state.round_trip_ms = Some(12.0);
    assert_eq!(Readout::of(&state, &session).latency_ms, Some(12.0));
}

#[test]
fn jitter_is_the_receive_buffer_held() {
    let (state, session) = measured(quasar_client_core::stream_health::StreamHealth {
        jitter_target_ms: Some(20.0),
        jitter_held_ms: Some(7.5),
        ..health()
    });
    let readout = Readout::of(&state, &session);
    assert_eq!(readout.jitter_ms, Some(7.5));
    assert_eq!(
        stat_cards(&readout, &StatsHistory::default())[3].value,
        "7.5"
    );
}

#[test]
fn decode_time_is_the_decoders_median() {
    use quasar_client_core::stream_health::Percentiles;
    let (state, session) = measured(quasar_client_core::stream_health::StreamHealth {
        decode_ms: Some(Percentiles {
            p50: 2.4,
            p95: 6.0,
            samples: 600,
        }),
        ..health()
    });
    let readout = Readout::of(&state, &session);
    assert_eq!(stat_rows(&readout)[6].value, "2.4 ms");
}

#[test]
fn frame_age_is_the_capture_to_display_median() {
    use quasar_client_core::stream_health::Percentiles;
    let (state, session) = measured(quasar_client_core::stream_health::StreamHealth {
        glass_to_glass_ms: Some(Percentiles {
            p50: 38.0,
            p95: 55.0,
            samples: 600,
        }),
        ..health()
    });
    assert_eq!(
        stat_rows(&Readout::of(&state, &session))[5].value,
        "38.0 ms"
    );
}

#[test]
fn pacing_jitter_is_the_newest_seconds_sigma() {
    use quasar_client_core::stream_health::PresentCadence;
    let (state, session) = measured(quasar_client_core::stream_health::StreamHealth {
        present_sigma_ms: Some(9.0),
        cadence: Some(PresentCadence {
            n: 60,
            median_ms: 16.7,
            fps_median: 60.0,
            p95_ms: 17.0,
            sigma_ms: Some(1.2),
            max_ms: 18.0,
            beat_fraction: 0.0,
            long_frames: 0,
        }),
        ..health()
    });
    assert_eq!(Readout::of(&state, &session).present_sigma_ms, Some(1.2));
}

/// Loss, drops and freezes are session totals in core; the web client reads the last second's
/// increase, and so does the signal. The 1 Hz history gives it.
#[test]
fn loss_drops_and_freezes_read_per_second_from_the_history() {
    let mut history = StatsHistory::default();
    let at = |lost: i64, dropped: u64, freezes: u32| Readout {
        packets_lost: Some(lost),
        frames_dropped: Some(dropped),
        freezes: Some(freezes),
        ..Readout::default()
    };
    assert!(history.observe(0, &at(100, 40, 1)));
    assert!(!history.observe(500, &at(104, 40, 1)), "once a second");
    assert!(history.observe(1_000, &at(105, 42, 1)));
    let readout = at(105, 42, 1).with_rates(&history);
    assert_eq!(readout.packets_lost_per_s, Some(5.0));
    assert_eq!(readout.frames_dropped_per_s, Some(2.0));
    assert_eq!(readout.freezes_per_s, Some(0.0));
    let rows = stat_rows(&readout);
    assert_eq!(rows[9].value, "5/s · 105");
    assert_eq!(rows[10].value, "2/s · 42 / 1");
    // An old total never reads as a live problem: a quiet second is zero.
    assert!(history.observe(2_000, &at(105, 42, 1)));
    assert_eq!(history.rates().packets_lost, Some(0.0));
    // A gap of more than two seconds is no per-second rate.
    assert!(history.observe(6_000, &at(200, 42, 1)));
    assert_eq!(history.rates(), Rates::default());
}

/// A total reported for the first time (core had none) is its own baseline: no N/s spike.
#[test]
fn a_total_appearing_for_the_first_time_is_no_spike() {
    let mut history = StatsHistory::default();
    history.observe(0, &Readout::default());
    history.observe(
        1_000,
        &Readout {
            packets_lost: Some(4_000),
            frames_dropped: Some(900),
            ..Readout::default()
        },
    );
    let rates = history.rates();
    assert_eq!(rates.packets_lost, Some(0.0));
    assert_eq!(rates.frames_dropped, Some(0.0));
}

#[test]
fn the_history_keeps_the_web_clients_window_for_each_card() {
    let mut history = StatsHistory::default();
    for second in 0..60u64 {
        history.observe(
            second * 1_000,
            &Readout {
                fps: Some(second as f64),
                latency_ms: (second % 2 == 0).then_some(10.0),
                ..Readout::default()
            },
        );
    }
    assert_eq!(history.len(), SERIES_LEN);
    let fps = history.series(Series::FrameRate);
    assert_eq!(fps.len(), SERIES_LEN);
    assert_eq!(fps[0], (60 - SERIES_LEN) as f64, "the oldest dropped first");
    assert_eq!(history.series(Series::Latency).len(), SERIES_LEN / 2);
    let cards = stat_cards(
        &Readout {
            fps: Some(59.0),
            ..Readout::default()
        },
        &history,
    );
    let labels: Vec<&str> = cards.iter().map(|card| card.label).collect();
    assert_eq!(
        labels,
        ["Frame rate", "Latency", "Bitrate", "Jitter buffer"]
    );
    assert_eq!(cards[0].samples.len(), SERIES_LEN);
}

#[test]
fn a_sparkline_spans_the_card_and_its_own_range() {
    assert!(spark_points(&[5.0]).is_empty());
    let points = spark_points(&[10.0, 20.0, 15.0]);
    assert_eq!(points, [(0.0, 0.9), (0.5, 0.1), (1.0, 0.5)]);
    // Flat: on the floor, not divided by zero.
    assert_eq!(spark_points(&[3.0, 3.0]), [(0.0, 0.9), (1.0, 0.9)]);
}

#[test]
fn figures_are_dashes_without_a_reading() {
    let none = figures(&Readout::default());
    assert!(none.iter().all(|f| f.value == "–"));
    let readout = Readout {
        fps: Some(59.6),
        latency_ms: Some(11.6),
        bitrate_mbps: Some(15.0),
        ..Readout::default()
    };
    let shown: Vec<String> = figures(&readout)
        .iter()
        .map(|f| format!("{} {}", f.value, f.unit))
        .collect();
    assert_eq!(shown, ["60 fps", "12 ms", "15.0 Mbps"]);
    assert_eq!(stat_cards(&readout, &StatsHistory::default())[3].value, "–");
}

/// `signalQuality.test.ts`'s cases, with the web client's thresholds, and the owner's colours.
#[test]
fn the_signal_reads_the_web_clients_thresholds() {
    let up = |f: fn(&mut Readout)| {
        let mut readout = Readout {
            media_up: true,
            delivered: true,
            fps: Some(60.0),
            present_sigma_ms: Some(2.0),
            packets_lost_per_s: Some(0.0),
            presented: true,
            ..Readout::default()
        };
        f(&mut readout);
        signal(&readout)
    };
    assert_eq!(signal(&Readout::default()), Signal::None, "no media path");
    assert_eq!(up(|_| {}), Signal::Excellent);
    assert_eq!(up(|r| r.packets_lost_per_s = Some(1.0)), Signal::Good);
    assert_eq!(up(|r| r.present_sigma_ms = Some(8.0)), Signal::Good);
    assert_eq!(up(|r| r.packets_lost_per_s = Some(3.0)), Signal::Fair);
    assert_eq!(up(|r| r.present_sigma_ms = Some(12.0)), Signal::Fair);
    assert_eq!(up(|r| r.packets_lost_per_s = Some(15.0)), Signal::Poor);
    assert_eq!(up(|r| r.present_sigma_ms = Some(18.0)), Signal::Poor);
    assert_eq!(up(|r| r.freezes_per_s = Some(1.0)), Signal::Poor);
    assert_eq!(up(|r| r.fps = Some(0.0)), Signal::Poor, "a dead media path");
    // Warm-up: nothing delivered yet is not a dead path.
    assert_eq!(
        up(|r| {
            r.fps = Some(0.0);
            r.delivered = false;
        }),
        Signal::Good
    );
    // Before the app has drawn, a clean stream is the compositor's empty scene: good.
    assert_eq!(up(|r| r.presented = false), Signal::Good);
    // A freeze long ago (a total) is not a live problem.
    assert_eq!(up(|r| r.freezes = Some(3)), Signal::Excellent);

    let shown: Vec<(usize, SignalTone)> =
        [Signal::Excellent, Signal::Good, Signal::Fair, Signal::Poor]
            .iter()
            .map(|s| (s.bars(), s.tone()))
            .collect();
    assert_eq!(
        shown,
        [
            (4, SignalTone::Success),
            (3, SignalTone::Success),
            (2, SignalTone::Warning),
            (1, SignalTone::Danger),
        ]
    );
}

#[test]
fn a_verdict_reads_its_word_and_marks_falsifiers_that_fail() {
    let verdict = SessionVerdict {
        session_id: Uuid::nil(),
        verdict: "likely_network".into(),
        reason: "Loss crossed the threshold.".into(),
        evidence_tier: "measured".into(),
        falsifiers: vec![
            VerdictFalsifier {
                name: "packet_loss".into(),
                estimator: "mean".into(),
                op: "<".into(),
                value: Some(0.042),
                threshold: 0.01,
                unit: "ratio".into(),
                holds: false,
                n: 120,
            },
            VerdictFalsifier {
                name: "present_sigma".into(),
                estimator: "p95".into(),
                op: "<".into(),
                value: None,
                threshold: 4.0,
                unit: "ms".into(),
                holds: true,
                n: 0,
            },
        ],
    };
    let readout = Readout {
        frames_dropped: Some(7),
        latency_ms: Some(48.2),
        ..Readout::default()
    };
    let line = verdict_line(&verdict, &readout);
    assert_eq!(line.word, "Likely network");
    assert_eq!(line.plain, "Network is struggling");
    assert_eq!(line.simple, "Network is struggling · 7 drops · 48 ms");
    assert!(line.likely);
    // The main column is in a player's words, without the sample count; the raw lines keep both.
    assert_eq!(line.rows[0].label, "Packet loss");
    assert_eq!(line.rows[0].value, "0.042 < 0.010");
    assert!(line.rows[0].warn);
    assert_eq!(line.rows[1].label, "Frame pacing jitter");
    assert_eq!(line.rows[1].value, "no samples");
    assert!(!line.rows[1].warn);
    assert_eq!(line.raw[0].label, "packet_loss · mean");
    assert_eq!(line.raw[0].value, "0.042 < 0.010 · n=120");
    assert_eq!(line.raw[1].value, "no samples · n=0");
}

#[test]
fn the_simple_line_names_what_was_measured_and_leaves_out_what_was_not() {
    let measured = Readout {
        frames_dropped: Some(0),
        latency_ms: Some(11.0),
        ..Readout::default()
    };
    assert_eq!(
        simple_verdict("Smooth", &measured),
        "Smooth · 0 drops · 11 ms"
    );
    let one = Readout {
        frames_dropped: Some(1),
        ..Readout::default()
    };
    assert_eq!(
        simple_verdict("Some stutter", &one),
        "Some stutter · 1 drop"
    );
    assert_eq!(simple_verdict("Smooth", &Readout::default()), "Smooth");
}

#[test]
fn a_measurement_not_in_the_list_is_made_readable() {
    assert_eq!(plain_falsifier("present_sigma"), "Frame pacing jitter");
    assert_eq!(plain_falsifier("some_new_check"), "Some new check");
}

#[test]
fn a_verdict_has_a_plain_short_reading() {
    let word = |verdict: &str| verdict.replace('_', " ");
    for (verdict, plain) in [
        ("healthy", "Smooth"),
        ("nominal", "Smooth"),
        ("likely_network_congestion", "Network is struggling"),
        ("likely_encoder_saturation", "The host is struggling"),
        (
            "likely_client_presentation_limit",
            "This device is struggling",
        ),
        ("likely_display_pacing", "Some stutter"),
        ("unknown", "Not enough data yet"),
        (
            "indeterminate_client_hidden",
            "Can't tell while the window is hidden",
        ),
    ] {
        assert_eq!(plain_verdict(verdict, &word(verdict)), plain, "{verdict}");
    }
    // An unnamed word of the open vocabulary is shown as it came.
    assert_eq!(
        plain_verdict("likely_gremlins", "Likely gremlins"),
        "Likely gremlins"
    );
}

#[test]
fn the_pill_keeps_the_actions_and_the_bar_adds_the_sections() {
    let mut view = crate::model::fixture::hud_view();
    view.level = Level::Pill;
    assert_eq!(
        view.bar_ids(),
        [
            elements::HUD_CAPTURE,
            elements::HUD_MIC,
            elements::HUD_FULLSCREEN,
            elements::HUD_EXIT,
            elements::HUD_MENU
        ]
    );
    view.level = Level::Bar;
    let ids = view.bar_ids();
    assert_eq!(ids.len(), 4 + 4 + 1);
    assert_eq!(ids[0], "hud.tab.games");
    assert!(view.shelf_rows().is_empty(), "no shelf on the bar alone");
    view.level = Level::Shelf;
    view.tab = Some(HudTab::Stats);
    assert_eq!(
        view.shelf_rows(),
        vec![vec![
            elements::HUD_STATS_SIMPLE.to_owned(),
            elements::HUD_STATS_DETAILED.to_owned()
        ]]
    );
    view.prefs = view.prefs.with_preset(Preset::Minimal);
    view.level = Level::Pill;
    assert!(!view
        .bar_ids()
        .contains(&elements::HUD_FULLSCREEN.to_owned()));
}

/// A shelf's remembered depth is keyed by the region's width (in steps) and what the section
/// holds, so a resize or a change of content never reuses a stale depth; the section itself
/// (what scrolls back to the top) ignores both (PR #389 review).
#[test]
fn a_shelf_key_follows_the_width_and_the_content() {
    let mut view = crate::model::fixture::hud_view();
    view.level = Level::Shelf;
    view.tab = Some(HudTab::Display);
    view.region_w = Some(1120.0);
    let key = view.shelf_key().expect("an open shelf");
    view.region_w = Some(1121.0);
    assert_eq!(view.shelf_key(), Some(key), "within a width step");
    view.region_w = Some(900.0);
    let narrow = view.shelf_key().expect("an open shelf");
    assert_ne!(narrow, key, "another width");
    assert!(narrow.same_section(&key));
    view.region_w = Some(1120.0);
    view.display_busy = !view.display_busy;
    let busy = view.shelf_key().expect("an open shelf");
    assert_ne!(busy, key, "other content");
    assert!(busy.same_section(&key));
    view.tab = Some(HudTab::Stats);
    assert!(!view.shelf_key().expect("an open shelf").same_section(&key));
    // A side dock's shelf keeps its width: no key.
    view.prefs.dock = Dock::Left;
    assert_eq!(view.shelf_key(), None);
}

/// OF2-P: the engine's fallback to WebRTC is said as a warning in this app's words (never the
/// contract's code), and says the stream carries on.
#[test]
fn a_transport_fallback_is_a_warning_in_words_that_say_the_stream_carries_on() {
    for reason in [
        "connect_timeout",
        "connect_failed",
        "auth_failed",
        "unsupported_version",
        "takeover_rate_limited",
        "decoder_unsupported",
        "decode_error",
        "stream_lost",
        "internal",
    ] {
        let alert = transport_fallback_alert(reason);
        assert_eq!(alert.kind, AlertKind::Transport);
        assert_eq!(alert.tone, Tone::Warning);
        assert_eq!(alert.title, "Switched to the standard connection");
        assert!(
            alert.message.ends_with("carries on over WebRTC."),
            "{reason}"
        );
        assert!(!alert.message.contains(reason), "no raw code: {reason}");
    }
    assert!(transport_fallback_alert("connect_failed")
        .message
        .starts_with("Ultra-low latency could not connect"));
}

/// A device offers only the HUD actions it has: the desktop all of them; a phone, a pad or a TV
/// no pointer capture and no full screen (always full screen), and the microphone only when the
/// platform can capture (an Apple TV cannot). End session is on every form, whatever the item
/// set, so a remote or a controller can always end a session.
#[test]
fn each_form_offers_only_the_hud_actions_it_has() {
    use crate::device::Form;
    for form in [Form::Mac, Form::Desktop] {
        for can_capture in [false, true] {
            assert_eq!(
                HudControls::of(form, can_capture),
                HudControls::ALL,
                "{form:?}"
            );
        }
    }
    for form in [Form::Phone, Form::Pad, Form::Tv] {
        let without = HudControls::of(form, false);
        assert!(
            !without.capture && !without.fullscreen && !without.mic,
            "{form:?}"
        );
        let with = HudControls::of(form, true);
        assert!(!with.capture && !with.fullscreen && with.mic, "{form:?}");
    }

    let mut view = crate::model::fixture::hud_view();
    view.level = Level::Pill;
    assert_eq!(
        view.action_ids(),
        [
            elements::HUD_CAPTURE,
            elements::HUD_MIC,
            elements::HUD_FULLSCREEN,
            elements::HUD_EXIT
        ]
    );
    view.controls = HudControls::of(Form::Tv, false);
    assert_eq!(view.action_ids(), [elements::HUD_EXIT]);
    assert_eq!(view.bar_ids(), [elements::HUD_EXIT, elements::HUD_MENU]);
    view.level = Level::Bar;
    let bar = view.bar_ids();
    assert!(bar.contains(&elements::HUD_EXIT.to_owned()), "{bar:?}");
    assert!(
        !bar.contains(&elements::HUD_FULLSCREEN.to_owned()),
        "{bar:?}"
    );
    // The item set still hides what the device has: an Apple TV with Minimal keeps End session.
    view.prefs.items = Items::of(Preset::Minimal);
    assert_eq!(view.action_ids(), [elements::HUD_EXIT]);
}

/// The Input shelf offers capture only with a pointer, and the A/B swap only where Photon reads
/// A and B in its menus: an Apple TV has neither (tvOS makes A and B Select and Menu itself).
#[test]
fn the_input_shelf_offers_only_what_the_form_reads() {
    use crate::device::Form;
    assert!(HudControls::of(Form::Phone, false).swap_ab);
    assert!(!HudControls::of(Form::Tv, true).swap_ab);
    let mut view = crate::model::fixture::hud_view();
    view.level = Level::Shelf;
    view.tab = Some(HudTab::Input);
    let rows = view.shelf_rows();
    assert_eq!(rows[0], [elements::HUD_INPUT_CAPTURE]);
    assert_eq!(rows[1], [elements::HUD_INPUT_SWAP_AB]);
    view.controls = HudControls::of(Form::Tv, false);
    let rows = view.shelf_rows().concat();
    assert!(
        !rows.contains(&elements::HUD_INPUT_CAPTURE.to_owned()),
        "{rows:?}"
    );
    assert!(
        !rows.contains(&elements::HUD_INPUT_SWAP_AB.to_owned()),
        "{rows:?}"
    );
}

// --- the device-health banner ----------------------------------------------------------------

/// A 120 fps session (as [`measured`]) whose window core classified `class`, with the decoder
/// delivering `decoded_fps`.
fn classified(class: ClientHealth, decoded_fps: Option<f64>) -> ActiveSession {
    measured(quasar_client_core::stream_health::StreamHealth {
        decoded_fps,
        health: Some(quasar_client_core::health::HealthResult {
            class,
            reason: String::new(),
        }),
        ..health()
    })
    .1
}

/// The owner's iPhone: a 120 fps stream decoded at 121 fps, which core called decode degrading
/// because VideoToolbox's latency passed 85% of the 8.3 ms frame. A decoder that delivers the
/// stream's rate is not struggling; one that falls behind is, and with no rate measured core's
/// verdict stands.
#[test]
fn a_slow_decode_that_keeps_the_stream_s_rate_is_not_struggling() {
    let keeps_up = classified(ClientHealth::DecodeDegrading, Some(121.0));
    assert_eq!(device_health(&keeps_up), Some(ClientHealth::Smooth));
    let behind = classified(ClientHealth::DecodeDegrading, Some(90.0));
    assert_eq!(device_health(&behind), Some(ClientHealth::DecodeDegrading));
    let unmeasured = classified(ClientHealth::DecodeDegrading, None);
    assert_eq!(
        device_health(&unmeasured),
        Some(ClientHealth::DecodeDegrading)
    );
    // Only the decode verdict reads the rate: judder is judder at any rate.
    let judder = classified(ClientHealth::PresentationDegrading, Some(120.0));
    assert_eq!(
        device_health(&judder),
        Some(ClientHealth::PresentationDegrading)
    );
    assert_eq!(device_health(&measured(health()).1), None);
}

/// Fed `class` once a second from `from` (inclusive) to `to` (exclusive), model clock in ms.
fn feed(banner: &mut HealthBanner, from: u64, to: u64, class: Option<ClientHealth>) {
    for at in (from..to).step_by(1_000) {
        banner.observe(at, class);
    }
}

const DECODE: Option<ClientHealth> = Some(ClientHealth::DecodeDegrading);
const SMOOTH: Option<ClientHealth> = Some(ClientHealth::Smooth);

/// The banner goes up only once the device has struggled for the raise delay, and one healthy
/// window in between starts the count again.
#[test]
fn the_banner_waits_for_a_sustained_struggle() {
    let mut banner = HealthBanner::default();
    assert!(!banner.observe(0, DECODE));
    assert!(!banner.observe(1_000, DECODE));
    assert!(!banner.observe(2_000, SMOOTH), "a hiccup");
    feed(&mut banner, 3_000, 3_000 + HEALTH_RAISE_MS, DECODE);
    assert_eq!(
        banner.shown(),
        None,
        "not yet the raise delay since the hiccup"
    );
    assert!(banner.observe(3_000 + HEALTH_RAISE_MS, DECODE), "raised");
    assert_eq!(banner.shown(), DECODE);
}

/// Up, the banner stays through a short recovery and comes down only after the clear delay of
/// healthy playback; nothing measured counts as healthy.
#[test]
fn the_banner_clears_once_playback_has_recovered_for_the_clear_delay() {
    let mut banner = HealthBanner::default();
    feed(&mut banner, 0, HEALTH_RAISE_MS + 1_000, DECODE);
    assert_eq!(banner.shown(), DECODE);
    let t = HEALTH_RAISE_MS + 1_000;
    feed(&mut banner, t, t + 2_000, SMOOTH);
    banner.observe(t + 2_000, DECODE);
    assert_eq!(banner.shown(), DECODE, "a short recovery keeps it up");
    let t = t + 3_000;
    feed(&mut banner, t, t + HEALTH_CLEAR_MS, None);
    assert_eq!(banner.shown(), DECODE, "not yet the clear delay");
    assert!(banner.observe(t + HEALTH_CLEAR_MS, SMOOTH), "cleared");
    assert_eq!(banner.shown(), None);
    assert_eq!(banner, HealthBanner::default());
}

/// A tap puts the banner away for the rest of its episode, through a change of class and a short
/// recovery; once the episode has cleared, the next struggle shows it again.
#[test]
fn a_dismissed_banner_stays_away_for_its_episode_only() {
    let mut banner = HealthBanner::default();
    assert!(!banner.dismiss(), "nothing up to dismiss");
    feed(&mut banner, 0, HEALTH_RAISE_MS + 1_000, DECODE);
    assert!(banner.dismiss());
    assert_eq!(banner.shown(), None);
    assert!(!banner.dismiss(), "already away");
    let t = HEALTH_RAISE_MS + 1_000;
    feed(
        &mut banner,
        t,
        t + 3_000,
        Some(ClientHealth::PresentationDegrading),
    );
    feed(&mut banner, t + 3_000, t + 5_000, SMOOTH);
    feed(&mut banner, t + 5_000, t + 10_000, DECODE);
    assert_eq!(banner.shown(), None, "the same episode");
    let t = t + 10_000;
    feed(&mut banner, t, t + HEALTH_CLEAR_MS + 1_000, SMOOTH);
    let t = t + HEALTH_CLEAR_MS + 1_000;
    feed(&mut banner, t, t + HEALTH_RAISE_MS + 1_000, DECODE);
    assert_eq!(banner.shown(), DECODE, "a new episode shows again");
}

/// #187: a struggle that never lets up does not keep its banner over the picture: it goes by itself
/// once it has been up for its time, for the rest of the episode as a tap does.
#[test]
fn the_banner_goes_by_itself_and_stays_away_for_its_episode() {
    let mut banner = HealthBanner::default();
    assert!(!banner.expire(HEALTH_SHOWN_MS), "nothing up");
    feed(&mut banner, 0, HEALTH_RAISE_MS + 1_000, DECODE);
    let up = HEALTH_RAISE_MS;
    assert!(!banner.expire(up + HEALTH_SHOWN_MS - 1));
    assert_eq!(banner.shown(), DECODE);
    assert!(banner.expire(up + HEALTH_SHOWN_MS), "its time is up");
    assert_eq!(banner.shown(), None);
    assert!(!banner.expire(up + HEALTH_SHOWN_MS + 1), "once");
    let t = up + HEALTH_SHOWN_MS + 1_000;
    feed(&mut banner, t, t + 60_000, DECODE);
    assert_eq!(banner.shown(), None, "the same struggle, still away");
    let t = t + 60_000;
    feed(&mut banner, t, t + HEALTH_CLEAR_MS + 1_000, SMOOTH);
    let t = t + HEALTH_CLEAR_MS + 1_000;
    feed(&mut banner, t, t + HEALTH_RAISE_MS + 1_000, DECODE);
    assert_eq!(banner.shown(), DECODE, "a new episode shows again");
    assert!(
        !banner.expire(t + HEALTH_RAISE_MS + 1_000),
        "for its own time"
    );
}

/// A gap in playback (reconnecting, swapping, backgrounded) pauses both timers: a struggle or a
/// recovery from before it does not count after it, while the episode and its dismissal stay.
#[test]
fn a_pause_restarts_the_timers_but_keeps_the_episode() {
    let mut banner = HealthBanner::default();
    feed(&mut banner, 0, HEALTH_RAISE_MS - 1_000, DECODE);
    banner.pause();
    let t = HEALTH_RAISE_MS + 60_000;
    assert!(!banner.observe(t, DECODE), "one bad window after the gap");
    feed(&mut banner, t, t + HEALTH_RAISE_MS, DECODE);
    assert_eq!(
        banner.shown(),
        None,
        "not yet the raise delay since the gap"
    );
    assert!(banner.observe(t + HEALTH_RAISE_MS, DECODE), "raised");

    let t = t + HEALTH_RAISE_MS + 1_000;
    assert!(banner.dismiss());
    feed(&mut banner, t, t + HEALTH_CLEAR_MS - 1_000, SMOOTH);
    banner.pause();
    let t = t + HEALTH_CLEAR_MS + 60_000;
    banner.observe(t, SMOOTH);
    assert_ne!(
        banner,
        HealthBanner::default(),
        "the clear counts from after the gap"
    );
    banner.observe(t + 1_000, DECODE);
    assert!(!banner.dismiss(), "the same episode, still away");
    feed(&mut banner, t + 2_000, t + 2_000 + HEALTH_CLEAR_MS, SMOOTH);
    assert_ne!(banner, HealthBanner::default(), "not yet the clear delay");
    banner.observe(t + 2_000 + HEALTH_CLEAR_MS, SMOOTH);
    assert_eq!(banner, HealthBanner::default(), "cleared");
}

/// The decode banners come from the banner's class, not core's raw one, and say they can be
/// dismissed; core's hard failure shows at once whatever the banner says, and cannot be.
#[test]
fn the_decode_alerts_follow_the_banner() {
    use crate::device::Form;
    let session = classified(ClientHealth::DecodeDegrading, Some(60.0));
    let state = PlayerState::default();
    let readout = Readout::of(&state, &session);
    let decode = |device| {
        alerts(&state, &session, &readout, device, Form::Phone)
            .into_iter()
            .filter(|alert| alert.kind == AlertKind::Decode)
            .collect::<Vec<_>>()
    };
    assert!(decode(None).is_empty(), "not raised (or dismissed)");
    let raised = decode(DECODE);
    assert_eq!(raised.len(), 1);
    assert!(
        raised[0].title.contains("struggling to decode"),
        "{raised:?}"
    );
    assert!(raised[0].dismissable);
    let judder = decode(Some(ClientHealth::PresentationDegrading));
    assert!(judder[0].title.contains("can't keep up"), "{judder:?}");
    assert!(judder[0].dismissable);
    // The remote cannot focus the banner on a TV: it only clears itself there.
    let tv = alerts(&state, &session, &readout, DECODE, Form::Tv);
    assert!(!tv[0].dismissable, "{tv:?}");

    let failed = classified(ClientHealth::ClientUnsupported, None);
    let alerts = alerts(&state, &failed, &readout, None, Form::Phone);
    assert_eq!(alerts[0].tone, Tone::Critical);
    assert!(!alerts[0].dismissable);
}

/// A mid-stream sign-in expiry or revocation shows one plain, dismissable warning banner — never a
/// permanent critical "The server reported a problem / authentication failed" card. Other control
/// problems keep their existing server banner.
#[test]
fn mid_stream_authentication_problem_shows_plain_dismissable_warning() {
    use crate::device::Form;
    use quasar_client_core::player::{PlayerProblem, ProblemKind};

    let problem = |kind: ProblemKind, message: &str| PlayerProblem {
        kind,
        message: message.into(),
        retryable: false,
        launch_failure: None,
        launch_refusal: None,
        home_in_use_reason: None,
        session_id: None,
        retry_after_secs: None,
        min_client_version: None,
        latest_client_version: None,
        server_failure: None,
    };

    let session = classified(ClientHealth::Smooth, Some(60.0));
    let mut state = PlayerState {
        problem: Some(problem(
            ProblemKind::Authentication,
            "authentication failed",
        )),
        ..PlayerState::default()
    };
    let readout = Readout::of(&state, &session);

    let desktop = alerts(&state, &session, &readout, None, Form::Desktop);
    assert_eq!(desktop.len(), 1, "{desktop:?}");
    assert_eq!(desktop[0].kind, AlertKind::Server);
    assert_eq!(desktop[0].tone, Tone::Warning);
    assert_eq!(desktop[0].title, "Your sign-in has expired");
    assert_eq!(
        desktop[0].message,
        "The game goes on; sign in again when you are done."
    );
    assert!(desktop[0].dismissable);
    assert!(!desktop[0].message.contains("authentication failed"));

    // On a TV the remote cannot focus the banner, so it clears itself on its timer instead.
    let tv = alerts(&state, &session, &readout, None, Form::Tv);
    assert_eq!(tv.len(), 1);
    assert!(!tv[0].dismissable);

    // At most one alert carries `dismissable: true` at once so `HUD_ALERT_DISMISS` stays unique.
    let with_decode = alerts(&state, &session, &readout, DECODE, Form::Desktop);
    assert_eq!(
        with_decode.iter().filter(|alert| alert.dismissable).count(),
        1,
        "{with_decode:?}"
    );

    // Non-auth control problems keep the existing server banner.
    state.problem = Some(problem(ProblemKind::Control, "unexpected server error"));
    let other = alerts(&state, &session, &readout, None, Form::Desktop);
    assert_eq!(other.len(), 1);
    assert_eq!(other[0].tone, Tone::Critical);
    assert_eq!(other[0].title, "The server reported a problem");
    assert!(!other[0].dismissable);
}
