//! The lifecycle's rules (U9), with the web client's cases where it has them.

use super::*;
use crate::player::{
    LaunchProgress, PlayerCodec, RecordLaunch, ServerSessionState, SessionRecord, StreamDescription,
};

/// A session past its first frame, playing (the shell's `model::fixture::active_session`).
fn active_session(app_id: Uuid) -> ActiveSession {
    ActiveSession {
        id: Some(Uuid::from_u128(0x5e55)),
        app_id,
        phase: PlaybackPhase::Playing,
        server_state: Some(ServerSessionState::Running),
        stream: Some(StreamDescription {
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 15_000,
            codec: Some(PlayerCodec::H264),
            microphone_granted: false,
            rungs: vec![(1920, 1080), (1600, 900), (1280, 720)],
            external_resize_supported: Some(true),
            external_width: Some(1920),
            external_height: Some(1080),
            external_owner: None,
            render_width: Some(1920),
            render_height: Some(1080),
            ui_scale: None,
        }),
        state_detail: None,
        reconnect_attempt: 0,
        next_attempt_at_ms: None,
        microphone: false,
        stream_health: Default::default(),
        background_media_active: false,
        audio_output: None,
        microphone_available: true,
        // Every launch step done: the loader has handed off to the stream.
        progress: LaunchProgress {
            signaling_open: true,
            peer_connected: true,
            first_frame: true,
            input_open: true,
            host_assigned: true,
            server_running: true,
            launch: 1,
            app_presented: true,
            ..Default::default()
        },
        decoded_codec: None,
        transport_fallback: None,
        swap_target: None,
    }
}

fn record(n: u128, app: u128) -> SessionRecord {
    SessionRecord {
        stream_profile_id: None,
        id: Uuid::from_u128(n),
        app_id: Uuid::from_u128(app),
        state: ServerSessionState::Running,
        state_detail: None,
        stream: StreamDescription {
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 15_000,
            codec: None,
            microphone_granted: false,
            rungs: Vec::new(),
            external_resize_supported: None,
            external_width: None,
            external_height: None,
            external_owner: None,
            render_width: None,
            render_height: None,
            ui_scale: None,
        },
        started_at_unix_ms: Some(0),
        host_id: None,
        end_reason: None,
        error_message: None,
        transport: None,
        launch: RecordLaunch::default(),
    }
}

#[test]
fn continue_playing_is_the_newest_live_session_of_a_game_in_the_library_not_one_ending() {
    let sessions = [record(1, 10), record(2, 20), record(3, 30)];
    // Not in the library: skipped.
    let target = continue_target(&sessions, |app| app != Uuid::from_u128(10), |_| false);
    assert_eq!(target.map(|r| r.id), Some(Uuid::from_u128(2)));
    // The one this player is ending: skipped.
    let target = continue_target(&sessions, |_| true, |id| id == Uuid::from_u128(1));
    assert_eq!(target.map(|r| r.id), Some(Uuid::from_u128(2)));
    assert!(continue_target(&[], |_| true, |_| false).is_none());
    // Two live: the newest started wins, whatever the list's order; a game page asks for its own.
    let mut older = record(4, 40);
    older.started_at_unix_ms = Some(1_000);
    let mut newer = record(5, 50);
    newer.started_at_unix_ms = Some(9_000);
    let two = [older, newer];
    assert_eq!(
        continue_target(&two, |_| true, |_| false).map(|r| r.id),
        Some(Uuid::from_u128(5))
    );
    assert_eq!(
        continue_target(&two, |app| app == Uuid::from_u128(40), |_| false).map(|r| r.id),
        Some(Uuid::from_u128(4))
    );

    let mut ending = active_session(Uuid::from_u128(10));
    ending.id = Some(Uuid::from_u128(1));
    // Asking to end it, or a failure, is not over: only the confirmed stop is.
    ending.phase = PlaybackPhase::Stopping;
    assert!(!session_gone(Some(&ending), Uuid::from_u128(1)));
    ending.phase = PlaybackPhase::Failed;
    assert!(!session_gone(Some(&ending), Uuid::from_u128(1)));
    ending.phase = PlaybackPhase::Stopped;
    assert!(session_gone(Some(&ending), Uuid::from_u128(1)));
    // Taken over: still live on the other device, so it is offered (Take back's way in).
    ending.phase = PlaybackPhase::TakenOver;
    assert!(!session_gone(Some(&ending), Uuid::from_u128(1)));
    assert!(!session_gone(None, Uuid::from_u128(1)));
}

#[test]
fn the_rejoin_counts_down_the_web_clients_budget_in_whole_seconds() {
    assert_eq!(REJOIN_GRACE_MS, 120_000);
    assert_eq!(rejoin_left_ms(1_000, 1_000), 120_000);
    assert_eq!(rejoin_left_ms(1_000, 5_500), 115_500);
    assert_eq!(rejoin_left_ms(0, 200_000), 0);
    assert_eq!(countdown(120_000), "2:00");
    assert_eq!(countdown(115_500), "1:56");
    assert_eq!(countdown(1), "0:01");
    assert_eq!(countdown(0), "0:00");
    let (title, _, figure) = rejoin_alert(65_000, true);
    assert_eq!(title, "Reconnecting to the control plane");
    assert_eq!(figure, "up to 1:05 left");
    assert_eq!(rejoin_alert(5_000, false).0, "Recovering connection");
}

#[test]
fn the_tracker_sees_a_rejoin_after_play_and_says_when_its_second_changes() {
    let mut tracker = Tracker::default();
    let mut session = active_session(Uuid::from_u128(7));
    // A recovery phase before the stream ever played is the loader's, not a rejoin.
    session.phase = PlaybackPhase::Reattaching;
    assert!(!tracker.observe(Some(&session), None, None, 0));
    assert!(tracker.rejoin().is_none());
    session.phase = PlaybackPhase::Playing;
    tracker.observe(Some(&session), Some(60.0), Some(10.0), 100);
    session.phase = PlaybackPhase::Reattaching;
    assert!(tracker.observe(Some(&session), None, None, 1_000));
    assert_eq!(tracker.rejoin(), Some((1_000, false)));
    // Within the same second, nothing new to draw; the next second is.
    assert!(!tracker.observe(Some(&session), None, None, 1_400));
    assert!(tracker.observe(Some(&session), None, None, 2_001));
    // It ends while rejoining: a rejoin that ran out.
    session.phase = PlaybackPhase::Failed;
    tracker.observe(Some(&session), None, None, 3_000);
    assert!(tracker.ended_rejoining(session.id));
    assert!(!tracker.ended_rejoining(None));
    assert!(!tracker.ended_rejoining(Some(Uuid::from_u128(99))));
    // Back to playing clears it.
    let mut again = Tracker::default();
    session.phase = PlaybackPhase::Playing;
    again.observe(Some(&session), None, None, 0);
    session.phase = PlaybackPhase::Reconnecting;
    again.observe(Some(&session), None, None, 10);
    session.phase = PlaybackPhase::Playing;
    again.observe(Some(&session), None, None, 20);
    assert!(again.rejoin().is_none());
    assert!(!again.ended_rejoining(session.id));
}

#[test]
fn the_summary_is_play_time_and_the_web_clients_percentiles() {
    let mut tracker = Tracker::default();
    let session = active_session(Uuid::from_u128(7));
    assert!(tracker.summary("x".into(), "Ended by you", 0).is_none());
    for (i, fps) in [60.0, 59.0, 58.0, 30.0].into_iter().enumerate() {
        let at = 10_000 + i as u64 * SAMPLE_EVERY_MS;
        tracker.observe(Some(&session), Some(fps), Some(10.0 + i as f64), at);
    }
    // A sample within the second is not taken.
    tracker.observe(Some(&session), Some(1.0), Some(1.0), 13_500);
    let summary = tracker
        .summary("Rally Forever".into(), "Ended by you", 72_000)
        .unwrap();
    assert_eq!(summary.play_ms, 62_000);
    assert_eq!(summary.fps_p50, Some(58.0));
    assert_eq!(summary.fps_p95, Some(60.0));
    assert_eq!(summary.latency_p50_ms, Some(11.0));
    assert_eq!(summary.latency_p95_ms, Some(13.0));
    assert_eq!(
        summary.figures()[0],
        Figure {
            label: "Played",
            value: "1m 02s".into()
        }
    );
    assert_eq!(summary.figures()[1].value, "58 / 60 fps");
    assert_eq!(summary.figures()[2].value, "11 / 13 ms");
    // 58 is under 90 % of 60? No (54): sustained.
    assert!(summary
        .recommendation
        .starts_with("This profile was sustained"));
}

#[test]
fn percentiles_play_time_and_advice_match_the_web_client() {
    assert_eq!(percentile(&[], 0.5), None);
    assert_eq!(percentile(&[3.0, 1.0, 2.0], 0.5), Some(2.0));
    assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0], 0.95), Some(4.0));
    assert_eq!(play_time(0), "0m 01s");
    assert_eq!(play_time(42_000), "0m 42s");
    assert_eq!(play_time(723_000), "12m 03s");
    assert_eq!(play_time(3_720_000), "1h 02m");
    assert!(recommendation(Some(50.0), Some(60)).starts_with("Try the next lower"));
    assert!(recommendation(None, Some(60)).starts_with("This profile was sustained"));
}

/// The grace on return from the background: up to and including [`REJOIN_GRACE_MS`] away is
/// inside it, a millisecond more is not, and a clock stepped back counts as no time away.
#[test]
fn the_background_grace_is_the_rejoin_grace() {
    let left = 1_800_000_000_000_i64;
    let grace = REJOIN_GRACE_MS as i64;
    assert!(back_within_grace(left, left));
    assert!(back_within_grace(left, left + 30_000));
    assert!(back_within_grace(left, left + grace));
    assert!(!back_within_grace(left, left + grace + 1));
    assert!(!back_within_grace(left, left + 3_600_000));
    assert!(back_within_grace(left, left - 5_000));
}

/// Only a session past its first frame with an id is kept through the background: a launch on
/// its way, an ended session, a lost host and a session with no id yet are not.
#[test]
fn only_a_reattachable_session_is_kept_through_the_background() {
    let with = |phase: PlaybackPhase, id: Option<u128>| {
        let mut session = active_session(Uuid::from_u128(3));
        session.phase = phase;
        session.id = id.map(Uuid::from_u128);
        PlayerState {
            session: Some(session),
            ..PlayerState::default()
        }
    };
    for phase in [
        PlaybackPhase::Playing,
        PlaybackPhase::Reconnecting,
        PlaybackPhase::Reattaching,
        PlaybackPhase::Swapping,
    ] {
        assert_eq!(
            kept_through_background(&with(phase, Some(7))),
            Some((Uuid::from_u128(7), Uuid::from_u128(3))),
            "{phase:?}"
        );
    }
    for phase in [
        PlaybackPhase::Launching,
        PlaybackPhase::Connecting,
        PlaybackPhase::WaitingForFirstFrame,
        PlaybackPhase::HostLost,
        PlaybackPhase::Stopping,
        PlaybackPhase::Stopped,
        PlaybackPhase::Failed,
        PlaybackPhase::TakenOver,
    ] {
        assert_eq!(
            kept_through_background(&with(phase, Some(7))),
            None,
            "{phase:?}"
        );
    }
    assert_eq!(
        kept_through_background(&with(PlaybackPhase::Playing, None)),
        None
    );
    assert_eq!(kept_through_background(&PlayerState::default()), None);
}

/// The could-not-rejoin card also follows a rejoin this device gave up on (its own media path
/// failed), so it must not say the server ended the session; Details carries the actual reason.
#[test]
fn the_could_not_rejoin_card_does_not_blame_the_server() {
    let card = rejoin_expired(Some("video: recovery exhausted".to_owned()));
    assert!(
        !card.message.to_lowercase().contains("server"),
        "{}",
        card.message
    );
    assert_eq!(card.detail.as_deref(), Some("video: recovery exhausted"));
}

/// #140: every non-card host/server end reason maps to its summary copy, unknown wire values map
/// through `Other` to the server copy, and `user_stopped` / card-raising reasons map to `None`.
#[test]
fn end_summary_reason_maps_every_session_end_reason() {
    assert_eq!(
        end_summary_reason(SessionEndReason::GameExited),
        Some(GAME_CLOSED)
    );
    assert_eq!(
        end_summary_reason(SessionEndReason::AppExited),
        Some(GAME_CLOSED)
    );
    assert_eq!(
        end_summary_reason(SessionEndReason::ClientDisconnected),
        Some(CONNECTION_LOST)
    );
    assert_eq!(
        end_summary_reason(SessionEndReason::IdleTimeout),
        Some(CONNECTION_LOST)
    );
    assert_eq!(
        end_summary_reason(SessionEndReason::AdminStopped),
        Some(ENDED_BY_ADMIN)
    );
    for reason in [
        SessionEndReason::HostDraining,
        SessionEndReason::AgentRestarted,
        SessionEndReason::SessionLost,
        SessionEndReason::Other,
    ] {
        assert_eq!(
            end_summary_reason(reason),
            Some(ENDED_BY_SERVER),
            "{reason:?}"
        );
    }
    let unknown_wire: crate::api::generated::SessionEndReason =
        serde_json::from_str(r#""future_end_reason""#).expect("unknown wire reason decodes");
    assert_eq!(
        end_summary_reason(SessionEndReason::from(&unknown_wire)),
        Some(ENDED_BY_SERVER)
    );
    for reason in [
        SessionEndReason::UserStopped,
        SessionEndReason::EntitlementRevoked,
        SessionEndReason::HostLost,
        SessionEndReason::StartTimedOut,
        SessionEndReason::LaunchFailed,
        SessionEndReason::SignalingFailed,
        SessionEndReason::StreamUnsustainable,
    ] {
        assert_eq!(end_summary_reason(reason), None, "{reason:?}");
    }
}
