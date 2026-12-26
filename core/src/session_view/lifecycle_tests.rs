//! The lifecycle's rules (U9), with the web client's cases where it has them.

use super::*;
use crate::player::{
    LaunchProgress, PlayerCodec, RecordLaunch, RecoveryStand, ServerSessionState, SessionRecord,
    StreamDescription,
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
            playout0_ms: None,
        }),
        state_detail: None,
        reconnect_attempt: 0,
        next_attempt_at_ms: None,
        recovery: Default::default(),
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
        started_at_unix_ms: None,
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
            playout0_ms: None,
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
    assert_eq!(summary.figures()[2].label, "Presented p50 / p95");
    assert_eq!(summary.figures()[2].value, "– / – fps");
    assert_eq!(summary.figures()[3].value, "11 / 13 ms");
    // 58 is under 90 % of 60? No (54): sustained.
    assert!(summary
        .recommendation
        .starts_with("This profile was sustained"));
}

#[test]
fn play_time_counts_from_server_session_start_across_rejoin() {
    let mut tracker = Tracker::default();
    let started_at: i64 = 1_800_000_000_000;
    let attach_unix_ms: i64 = started_at + 150_000;
    let end_unix_ms: i64 = started_at + 180_000;
    let mut session = active_session(Uuid::from_u128(7));
    session.started_at_unix_ms = Some(started_at);

    // Attached (rejoined) at T + 150 s (monotonic 1_000 ms), ended at T + 180 s (monotonic 31_000 ms).
    tracker.observe(Some(&session), Some(60.0), Some(10.0), 1_000);
    let summary = tracker
        .summary_at(
            "Rally Forever".into(),
            ENDED_BY_YOU,
            31_000,
            Some(end_unix_ms),
        )
        .expect("summary recorded");
    assert_eq!(attach_unix_ms - started_at, 150_000);
    assert_eq!(summary.play_ms, 180_000);
    assert_eq!(summary.figures()[0].value, "3m 00s");
}

#[test]
fn fresh_launch_play_time_uses_attach_duration_even_when_client_clock_is_ahead() {
    let mut tracker = Tracker::default();
    let server_started_at: i64 = 1_800_000_000_000;
    let mut session = active_session(Uuid::from_u128(7));
    session.id = None;
    session.phase = PlaybackPhase::Launching;
    session.started_at_unix_ms = None;

    // Fresh launch begins in Launching, then server assigns id + started_at and enters Playing.
    tracker.observe(Some(&session), None, None, 1_000);
    session.id = Some(Uuid::from_u128(0x5e55));
    session.started_at_unix_ms = Some(server_started_at);
    session.phase = PlaybackPhase::Playing;
    tracker.observe(Some(&session), Some(60.0), Some(10.0), 5_000);

    // 5 min monotonic play, client wall clock 1 h ahead of server.
    let end_monotonic = 5_000 + 300_000;
    let client_end_unix = server_started_at + 3_600_000 + 300_000;
    let summary = tracker
        .summary_at(
            "Rally Forever".into(),
            ENDED_BY_YOU,
            end_monotonic,
            Some(client_end_unix),
        )
        .expect("summary recorded");
    assert_eq!(summary.play_ms, 300_000);
    assert_eq!(summary.figures()[0].value, "5m 00s");
}

#[test]
fn fresh_launch_first_seen_playing_uses_attach_duration_not_started_at() {
    // `begin_launch`, then the first observation is already `Playing` with a server
    // `started_at` an hour behind the client's clock: without the fresh-launch gate the tracker
    // would take it for a rejoin and count the hour.
    let mut life = Life::default();
    life.begin_launch();
    let server_started_at: i64 = 1_800_000_000_000;
    let mut session = active_session(Uuid::from_u128(7));
    session.started_at_unix_ms = Some(server_started_at);
    life.tracker
        .observe(Some(&session), Some(60.0), Some(10.0), 1_000);

    let end_monotonic = 1_000 + 300_000;
    let client_end_unix = server_started_at + 3_600_000;
    let summary = life
        .tracker
        .summary_at(
            "Rally Forever".into(),
            ENDED_BY_YOU,
            end_monotonic,
            Some(client_end_unix),
        )
        .expect("summary recorded");
    assert_eq!(summary.play_ms, 300_000);
    assert_eq!(summary.figures()[0].value, "5m 00s");
}

#[test]
fn rejoin_play_time_caps_ahead_client_clock_at_24_hours() {
    let mut tracker = Tracker::default();
    let server_started_at: i64 = 1_800_000_000_000;
    let mut session = active_session(Uuid::from_u128(7));
    session.started_at_unix_ms = Some(server_started_at);

    // Rejoin/attach to an already-running session, play 5 min while client clock is 30 h fast.
    tracker.observe(Some(&session), Some(60.0), Some(10.0), 1_000);
    let end_monotonic = 1_000 + 300_000;
    let client_end_unix = server_started_at + 30 * 3_600_000 + 300_000;
    let summary = tracker
        .summary_at(
            "Rally Forever".into(),
            ENDED_BY_YOU,
            end_monotonic,
            Some(client_end_unix),
        )
        .expect("summary recorded");
    assert_eq!(summary.play_ms, 24 * 60 * 60 * 1_000);
    assert_eq!(summary.figures()[0].value, "24h 00m");

    // A ReattachTo/RejoinTo that passes through Launching with `progress.resumed = true` also
    // counts from server started_at (and applies the same 24 h cap).
    let mut resumed_tracker = Tracker::default();
    let mut resumed = active_session(Uuid::from_u128(7));
    resumed.phase = PlaybackPhase::Launching;
    resumed.progress.resumed = true;
    resumed.started_at_unix_ms = Some(server_started_at);
    resumed_tracker.observe(Some(&resumed), None, None, 1_000);
    resumed.phase = PlaybackPhase::Playing;
    resumed_tracker.observe(Some(&resumed), Some(60.0), Some(10.0), 2_000);
    let resumed_summary = resumed_tracker
        .summary_at(
            "Rally Forever".into(),
            ENDED_BY_YOU,
            32_000,
            Some(server_started_at + 180_000),
        )
        .expect("resumed summary recorded");
    assert_eq!(resumed_summary.play_ms, 180_000);
}

#[test]
fn swap_inside_same_session_counts_play_time_from_swap_not_session_start() {
    let mut tracker = Tracker::default();
    let server_started_at: i64 = 1_800_000_000_000;
    let sid = Uuid::from_u128(0x5e55);
    let app_a = Uuid::from_u128(10);
    let app_b = Uuid::from_u128(20);

    // 30 min of app A.
    let mut session_a = active_session(app_a);
    session_a.id = Some(sid);
    session_a.started_at_unix_ms = Some(server_started_at);
    tracker.observe(Some(&session_a), Some(60.0), Some(10.0), 1_000);
    tracker.observe(Some(&session_a), Some(60.0), Some(10.0), 1_000 + 1_800_000);

    // Swap to app B inside the same session (same id and server started_at), then play 5 min.
    let mut session_b = active_session(app_b);
    session_b.id = Some(sid);
    session_b.started_at_unix_ms = Some(server_started_at);
    let swap_at = 1_000 + 1_800_000;
    tracker.observe(Some(&session_b), Some(60.0), Some(10.0), swap_at);

    let end_monotonic = swap_at + 300_000;
    let end_unix = server_started_at + 1_800_000 + 300_000;
    let summary = tracker
        .summary_at("App B".into(), ENDED_BY_YOU, end_monotonic, Some(end_unix))
        .expect("summary recorded");
    assert_eq!(summary.app_id, app_b);
    assert_eq!(summary.play_ms, 300_000);
    assert_eq!(summary.figures()[0].value, "5m 00s");
}

#[test]
fn summary_carries_presented_fps_and_ratio_next_to_decoded_fps() {
    let mut tracker = Tracker::default();
    let session = active_session(Uuid::from_u128(7));
    for (i, (decoded, presented)) in [(100.0, 50.0), (100.0, 50.0), (100.0, 50.0)]
        .into_iter()
        .enumerate()
    {
        let at = 1_000 + i as u64 * SAMPLE_EVERY_MS;
        tracker.observe_with_presented(
            Some(&session),
            Some(decoded),
            Some(presented),
            Some(10.0),
            at,
        );
    }
    let summary = tracker
        .summary("Rally Forever".into(), ENDED_BY_YOU, 5_000)
        .expect("summary recorded");
    assert_eq!(summary.fps_p50, Some(100.0));
    assert_eq!(summary.presented_fps_p50, Some(50.0));
    assert_eq!(summary.presented_fps_p95, Some(50.0));
    assert_eq!(summary.presented_decoded_ratio, Some(0.5));
    assert_eq!(summary.figures()[1].value, "100 / 100 fps");
    assert_eq!(summary.figures()[2].label, "Presented p50 / p95");
    assert_eq!(summary.figures()[2].value, "50 / 50 fps (50%)");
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

// --- Life state machine ------------------------------------------------------------------------

fn library_state(entries: &[(u128, &str)]) -> PlayerState {
    use crate::player::{AppDetails, LibraryItem, LibraryItemKind};
    PlayerState {
        library: LibraryState::Ready {
            items: entries
                .iter()
                .map(|(id, name)| LibraryItem {
                    id: Uuid::from_u128(*id),
                    name: (*name).to_owned(),
                    description: String::new(),
                    cover_url: None,
                    hero_url: None,
                    logo_url: None,
                    advertised_stream: None,
                    favourite: false,
                    kind: LibraryItemKind::Game,
                    genres: Vec::new(),
                    added_at_unix_ms: None,
                    external_source: String::new(),
                    parent_app_id: None,
                    details: AppDetails::default(),
                })
                .collect(),
            loaded_at_unix_ms: 0,
        },
        ..PlayerState::default()
    }
}

fn held_card(kind: CardKind, app_id: u128, session_id: Option<u128>) -> HeldCard {
    HeldCard {
        app_id: Uuid::from_u128(app_id),
        session_id: session_id.map(Uuid::from_u128),
        failure: Failure {
            title: "title".to_owned(),
            message: "message".to_owned(),
            detail: None,
            log_tail: None,
            retryable: true,
            kind,
        },
        details_open: false,
        choice: crate::session_view::launch::LaunchChoice::ServerDefault,
        copied_until: None,
        armed_at_ms: 0,
    }
}

#[test]
fn life_observe_marks_stopped_once_and_unmarks_only_sessions_in_a_fresh_list() {
    let mut life = Life::default();
    let s1 = Uuid::from_u128(0x1001);
    let s2 = Uuid::from_u128(0x1002);
    let mut r1 = record(0x1001, 1);
    r1.started_at_unix_ms = Some(2_000);
    let mut r2 = record(0x1002, 2);
    r2.started_at_unix_ms = Some(1_000);
    let both = vec![r1.clone(), r2.clone()];

    // Non-stopped phases do not mark a session ended.
    let mut stopping = library_state(&[(1, "Alpha"), (2, "Beta")]);
    let mut sess = active_session(Uuid::from_u128(1));
    sess.id = Some(s1);
    sess.phase = PlaybackPhase::Stopping;
    stopping.session = Some(sess.clone());
    stopping.resumable_sessions = both.clone();
    let update = life.observe(&stopping, None, None, false, false, 100);
    assert_eq!(update.ended, None);
    assert!(!life.is_ended(s1));

    // Confirmed Stopped marks s1 once, then s2 once.
    for (sid, app) in [(s1, 1_u128), (s2, 2_u128)] {
        let mut stopped = library_state(&[(1, "Alpha"), (2, "Beta")]);
        let mut s = active_session(Uuid::from_u128(app));
        s.id = Some(sid);
        s.phase = PlaybackPhase::Stopped;
        stopped.session = Some(s);
        stopped.resumable_sessions = both.clone();
        let u = life.observe(&stopped, None, None, false, false, 200);
        assert_eq!(u.ended, Some(sid));
        assert!(life.is_ended(sid));
        // Observing the same Stopped session again does not re-mark it.
        let again = life.observe(&stopped, None, None, false, false, 300);
        assert_eq!(again.ended, None);
    }
    let mut check = library_state(&[(1, "Alpha"), (2, "Beta")]);
    check.resumable_sessions = both;
    assert!(life.continue_target(&check, OfferScope::Home).is_none());

    // A fresh list differing from the list at mark unmarks only sessions it still lists (s2),
    // and keeping s2 published as Stopped does not re-mark s2 on the next tick.
    let mut fresh_r2 = r2;
    fresh_r2.state_detail = Some("app presented".into());
    let mut fresh = library_state(&[(1, "Alpha"), (2, "Beta")]);
    let mut s = active_session(Uuid::from_u128(2));
    s.id = Some(s2);
    s.phase = PlaybackPhase::Stopped;
    fresh.session = Some(s);
    fresh.resumable_sessions = vec![fresh_r2];
    let u = life.observe(&fresh, None, None, false, false, 400);
    assert_eq!(u.ended, None);
    assert!(!life.is_ended(s2));
    assert!(life.is_ended(s1));
    assert_eq!(
        life.continue_target(&fresh, OfferScope::Home).map(|r| r.id),
        Some(s2)
    );
    // Next tick with the same Stopped s2 does not re-mark it.
    life.observe(&fresh, None, None, false, false, 500);
    assert!(!life.is_ended(s2));

    // Once that fresh list has been applied, `list_at_mark` is cleared: a second differing list
    // containing `s1` must not unmark `s1` (mutation C06).
    let mut second_fresh = library_state(&[(1, "Alpha"), (2, "Beta")]);
    second_fresh.resumable_sessions = vec![r1];
    life.observe(&second_fresh, None, None, false, false, 600);
    assert!(
        life.is_ended(s1),
        "second fresh list after an unmark must leave list_at_mark cleared"
    );
}

#[test]
fn life_ended_ring_keeps_sixteen_fifo_and_ignores_duplicates() {
    let mut life = Life::default();
    let ids: Vec<Uuid> = (1_u128..=17).map(|n| Uuid::from_u128(0xee00 + n)).collect();
    for &id in &ids[..ENDED_KEPT] {
        life.note_ended(id);
    }
    // Re-noting an existing id does not evict anything.
    life.note_ended(ids[0]);
    for &id in &ids[..ENDED_KEPT] {
        assert!(life.is_ended(id));
    }
    assert!(!life.is_ended(ids[ENDED_KEPT]));

    // The 17th id evicts the oldest (ids[0]).
    life.note_ended(ids[ENDED_KEPT]);
    assert!(!life.is_ended(ids[0]));
    for &id in &ids[1..] {
        assert!(life.is_ended(id));
    }
}

#[test]
fn life_observe_records_ended_elsewhere_summary_and_honours_every_guard() {
    use crate::player::{PlayerProblem, ProblemKind};

    let play_then_stop = |reason: Option<SessionEndReason>,
                          existing_summary: bool,
                          card_shown: bool,
                          toast_shown: bool,
                          with_problem: bool| {
        let mut life = Life::default();
        let mut playing = library_state(&[(7, "Rally Forever")]);
        playing.session = Some(active_session(Uuid::from_u128(7)));
        life.observe(&playing, Some(60.0), Some(12.0), false, false, 1_000);
        if existing_summary {
            assert!(life.record_summary("Rally Forever".into(), ENDED_BY_YOU, 2_000));
        }

        let mut stopped = library_state(&[(7, "Rally Forever")]);
        let mut sess = active_session(Uuid::from_u128(7));
        sess.phase = PlaybackPhase::Stopped;
        stopped.session = Some(sess);
        stopped.session_end_reason = reason;
        if with_problem {
            stopped.problem = Some(PlayerProblem {
                kind: ProblemKind::Media,
                message: "boom".into(),
                retryable: true,
                session_id: None,
                retry_after_secs: None,
                min_client_version: None,
                latest_client_version: None,
                launch_failure: None,
                launch_refusal: None,
                server_failure: None,
                home_in_use_reason: None,
                cause: Default::default(),
            });
        }
        let update = life.observe(&stopped, None, None, card_shown, toast_shown, 43_000);
        (life, update)
    };

    // Unblocked host/game end reasons record the summary with their copy.
    for (reason, expected) in [
        (SessionEndReason::GameExited, GAME_CLOSED),
        (SessionEndReason::ClientDisconnected, CONNECTION_LOST),
        (SessionEndReason::AdminStopped, ENDED_BY_ADMIN),
        (SessionEndReason::HostDraining, ENDED_BY_SERVER),
    ] {
        let (life, update) = play_then_stop(Some(reason), false, false, false, false);
        assert!(update.summary_recorded, "{reason:?}");
        let summary = life.summary().expect("summary recorded");
        assert_eq!(summary.app_name, "Rally Forever");
        assert_eq!(summary.end_reason, expected);
        assert_eq!(summary.play_ms, 42_000);
    }

    // UserStopped and card-raising reasons record no summary here.
    for reason in [
        None,
        Some(SessionEndReason::UserStopped),
        Some(SessionEndReason::HostLost),
        Some(SessionEndReason::LaunchFailed),
    ] {
        let (life, update) = play_then_stop(reason, false, false, false, false);
        assert!(!update.summary_recorded, "{reason:?}");
        assert!(life.summary().is_none(), "{reason:?}");
    }

    // Guard 1: existing summary stands and summary_recorded is false.
    let (life, update) = play_then_stop(
        Some(SessionEndReason::GameExited),
        true,
        false,
        false,
        false,
    );
    assert!(!update.summary_recorded);
    assert_eq!(life.summary().unwrap().end_reason, ENDED_BY_YOU);

    // Guard 2: card shown blocks summary.
    let (life, update) = play_then_stop(
        Some(SessionEndReason::GameExited),
        false,
        true,
        false,
        false,
    );
    assert!(!update.summary_recorded);
    assert!(life.summary().is_none());

    // Guard 3: toast shown blocks summary.
    let (life, update) = play_then_stop(
        Some(SessionEndReason::GameExited),
        false,
        false,
        true,
        false,
    );
    assert!(!update.summary_recorded);
    assert!(life.summary().is_none());

    // Guard 4: problem on state blocks summary.
    let (life, update) = play_then_stop(
        Some(SessionEndReason::GameExited),
        false,
        false,
        false,
        true,
    );
    assert!(!update.summary_recorded);
    assert!(life.summary().is_none());

    // A session that never played produces no summary even on GameExited.
    let mut never_played = Life::default();
    let mut stopped = library_state(&[(7, "Rally Forever")]);
    let mut sess = active_session(Uuid::from_u128(7));
    sess.phase = PlaybackPhase::Stopped;
    stopped.session = Some(sess);
    stopped.session_end_reason = Some(SessionEndReason::GameExited);
    let u = never_played.observe(&stopped, None, None, false, false, 10_000);
    assert!(!u.summary_recorded);
    assert!(never_played.summary().is_none());
}

#[test]
fn life_discover_due_honours_interval_and_gates() {
    let mut life = Life::default();
    assert!(life.discover_due(0, true, true, true));
    assert!(!life.discover_due(0, false, true, true));
    assert!(!life.discover_due(0, true, false, true));
    assert!(!life.discover_due(0, true, true, false));

    life.discovered(1_000);
    assert!(!life.discover_due(1_000, true, true, true));
    assert!(!life.discover_due(1_000 + DISCOVER_EVERY_MS - 1, true, true, true));
    assert!(life.discover_due(1_000 + DISCOVER_EVERY_MS, true, true, true));
    assert!(!life.discover_due(1_000 + DISCOVER_EVERY_MS, false, true, true));
    assert!(!life.discover_due(1_000 + DISCOVER_EVERY_MS, true, false, true));
    assert!(!life.discover_due(1_000 + DISCOVER_EVERY_MS, true, true, false));
}

#[test]
fn life_suspended_background_and_reload_follow_grace_and_reset_rules() {
    let sid = Uuid::from_u128(0x5e55);
    let app = Uuid::from_u128(3);
    let left = 1_800_000_000_000_i64;

    // Backgrounded: waits for foreground(), resigned() undoes foreground(), window_key gates it,
    // and inside grace it waits for the detach (on_screen == false) before emitting Rejoin.
    let mut life = Life::default();
    life.leave_running(sid, app, left);
    assert_eq!(life.follow_suspended(true, left + 1_000, false), None);
    life.foreground();
    life.resigned();
    assert_eq!(life.follow_suspended(true, left + 1_000, false), None);
    life.foreground();
    assert_eq!(life.follow_suspended(false, left + 1_000, false), None);
    assert_eq!(life.follow_suspended(true, left + 1_000, true), None);
    assert_eq!(
        life.follow_suspended(true, left + 1_000, false),
        Some(Suspension::Rejoin {
            session_id: sid,
            app_id: app,
        })
    );
    // Consumed once acted on.
    assert_eq!(life.follow_suspended(true, left + 2_000, false), None);

    // Past grace: emits Expired immediately even while on_screen is still true.
    let mut expired = Life::default();
    expired.leave_running(sid, app, left);
    expired.foreground();
    assert_eq!(
        expired.follow_suspended(true, left + REJOIN_GRACE_MS as i64 + 1, true),
        Some(Suspension::Expired {
            session_id: sid,
            app_id: app,
        })
    );
    assert_eq!(
        expired.follow_suspended(true, left + REJOIN_GRACE_MS as i64 + 2, false),
        None
    );

    // Reload survives reset() while other state is cleared, promotes only once signed in.
    let mut reloaded = Life::default();
    reloaded.note_ended(sid);
    reloaded.discovered(500);
    reloaded.resume_after_reload(sid, app, left);
    reloaded.reset();
    assert!(!reloaded.is_ended(sid));
    assert!(reloaded.discover_due(600, true, true, true));

    reloaded.follow_reload(false);
    assert_eq!(reloaded.follow_suspended(true, left + 2_000, false), None);
    reloaded.follow_reload(true);
    assert_eq!(
        reloaded.follow_suspended(true, left + 2_000, false),
        Some(Suspension::Rejoin {
            session_id: sid,
            app_id: app,
        })
    );
    // Promote happens once only.
    reloaded.follow_reload(true);
    assert_eq!(reloaded.follow_suspended(true, left + 3_000, false), None);

    // Resume::action maps to the right PlayerAction.
    assert_eq!(Resume::Continue.action(sid), PlayerAction::ReattachTo(sid));
    assert_eq!(Resume::Rejoin.action(sid), PlayerAction::RejoinTo(sid));
}

#[test]
fn life_begin_launch_summary_rejoin_failed_and_rejoin_alert() {
    let mut life = Life::default();
    let sid = Uuid::from_u128(0x5e55);
    assert!(!life.record_summary("Rally".into(), ENDED_BY_YOU, 100));
    assert!(!life.dismiss_summary());
    assert!(life.rejoin_alert(100).is_none());

    // A resume that never played counts as rejoin_failed.
    assert!(life.rejoin_failed(Some(sid), true));
    assert!(!life.rejoin_failed(Some(sid), false));

    // Play, then drop into Reattaching.
    let mut state = library_state(&[(7, "Rally")]);
    state.session = Some(active_session(Uuid::from_u128(7)));
    life.observe(&state, Some(60.0), Some(10.0), false, false, 1_000);
    assert!(!life.rejoin_failed(Some(sid), true));
    assert!(life.rejoin_alert(1_000).is_none());

    let mut rejoining = active_session(Uuid::from_u128(7));
    rejoining.phase = PlaybackPhase::Reattaching;
    rejoining.background_media_active = true;
    state.session = Some(rejoining);
    let u = life.observe(&state, None, None, false, false, 5_000);
    assert!(u.changed);
    let (title, _, figure) = life.rejoin_alert(60_000).expect("rejoin alert up");
    assert_eq!(title, "Reconnecting to the control plane");
    assert_eq!(figure, "up to 1:05 left");
    assert!(life.rejoin_failed(Some(sid), false));

    assert!(life.record_summary("Rally".into(), ENDED_BY_YOU, 61_000));
    assert!(life.summary().is_some());
    assert!(life.dismiss_summary());
    assert!(!life.dismiss_summary());

    // begin_launch clears summary and tracker while keeping ended and discovery timestamp.
    assert!(life.record_summary("Rally".into(), ENDED_BY_YOU, 62_000));
    life.note_ended(sid);
    life.discovered(62_000);
    life.begin_launch();
    assert!(life.summary().is_none());
    assert!(life.rejoin_alert(62_000).is_none());
    assert!(!life.rejoin_failed(Some(sid), false));
    assert!(life.is_ended(sid));
    assert!(!life.discover_due(62_000, true, true, true));
}

#[test]
fn life_continue_target_scopes_home_and_game_and_requires_ready_library() {
    let mut life = Life::default();
    let mut r1 = record(1, 10);
    r1.started_at_unix_ms = Some(1_000);
    let mut r2 = record(2, 20);
    r2.started_at_unix_ms = Some(5_000);
    let mut r3 = record(3, 30);
    r3.started_at_unix_ms = Some(9_000);

    // Library not Ready: nothing offered.
    let unloaded = PlayerState {
        resumable_sessions: vec![r1.clone(), r2.clone()],
        ..PlayerState::default()
    };
    assert!(life.continue_target(&unloaded, OfferScope::Home).is_none());

    // Ready library with apps 10 and 20 (app 30 is not in the library).
    let mut state = library_state(&[(10, "A"), (20, "B")]);
    state.resumable_sessions = vec![r1, r2, r3];
    assert_eq!(
        life.continue_target(&state, OfferScope::Home).map(|r| r.id),
        Some(Uuid::from_u128(2))
    );
    assert_eq!(
        life.continue_target(&state, OfferScope::Game(Uuid::from_u128(10)))
            .map(|r| r.id),
        Some(Uuid::from_u128(1))
    );
    assert_eq!(
        life.continue_target(&state, OfferScope::Game(Uuid::from_u128(30))),
        None
    );
    life.note_ended(Uuid::from_u128(2));
    assert_eq!(
        life.continue_target(&state, OfferScope::Home).map(|r| r.id),
        Some(Uuid::from_u128(1))
    );
}

#[test]
fn life_view_derives_every_state_with_exact_precedence() {
    let mut life = Life::default();
    let mut state = library_state(&[(1, "Alpha"), (2, "Beta")]);
    state.resumable_sessions = vec![record(0xaa, 1)];

    // Idle when no offer scope.
    let idle = life.view(LifeInputs {
        state: &state,
        card_shown: None,
        loader_up: false,
        session_shown: None,
        offer_scope: None,
        now_ms: 0,
    });
    assert_eq!(idle.state, State::Idle);
    assert_eq!(idle.session_id, None);
    assert_eq!(idle.app_id, None);

    // ContinuePlaying on Home and matching Game, Idle on non-matching Game.
    let cont_home = life.view(LifeInputs {
        state: &state,
        card_shown: None,
        loader_up: false,
        session_shown: None,
        offer_scope: Some(OfferScope::Home),
        now_ms: 0,
    });
    assert_eq!(cont_home.state, State::ContinuePlaying);
    assert_eq!(cont_home.session_id, Some(Uuid::from_u128(0xaa)));
    assert_eq!(cont_home.app_id, Some(Uuid::from_u128(1)));

    let cont_other_game = life.view(LifeInputs {
        state: &state,
        card_shown: None,
        loader_up: false,
        session_shown: None,
        offer_scope: Some(OfferScope::Game(Uuid::from_u128(2))),
        now_ms: 0,
    });
    assert_eq!(cont_other_game.state, State::Idle);

    // Playing and Rejoining beat Ended and ContinuePlaying.
    let playing_sess = active_session(Uuid::from_u128(1));
    state.session = Some(playing_sess.clone());
    life.observe(&state, Some(60.0), Some(10.0), false, false, 1_000);
    let playing = life.view(LifeInputs {
        state: &state,
        card_shown: None,
        loader_up: false,
        session_shown: Some(&playing_sess),
        offer_scope: Some(OfferScope::Home),
        now_ms: 2_000,
    });
    assert_eq!(playing.state, State::Playing);
    assert_eq!(playing.session_id, playing_sess.id);
    assert_eq!(playing.app_id, Some(Uuid::from_u128(1)));
    assert_eq!(playing.rejoin_left_ms, None);

    let mut rejoining_sess = playing_sess.clone();
    rejoining_sess.phase = PlaybackPhase::Reconnecting;
    state.session = Some(rejoining_sess.clone());
    life.observe(&state, None, None, false, false, 10_000);
    let rejoining = life.view(LifeInputs {
        state: &state,
        card_shown: None,
        loader_up: false,
        session_shown: Some(&rejoining_sess),
        offer_scope: Some(OfferScope::Home),
        now_ms: 15_000,
    });
    assert_eq!(rejoining.state, State::Rejoining);
    assert_eq!(rejoining.rejoin_left_ms, Some(REJOIN_GRACE_MS - 5_000));

    // Summary yields Ended (beats ContinuePlaying).
    assert!(life.record_summary("Alpha".into(), ENDED_BY_YOU, 20_000));
    let ended = life.view(LifeInputs {
        state: &state,
        card_shown: None,
        loader_up: false,
        session_shown: None,
        offer_scope: Some(OfferScope::Home),
        now_ms: 20_000,
    });
    assert_eq!(ended.state, State::Ended);
    assert_eq!(ended.app_id, Some(Uuid::from_u128(1)));
    assert!(ended.summary.is_some());

    // A session on screen beats an existing summary: summary Some + session_shown Some -> Playing.
    state.session = Some(playing_sess.clone());
    life.observe(&state, Some(60.0), Some(10.0), false, false, 20_500);
    assert!(life.summary().is_some());
    let playing_over_summary = life.view(LifeInputs {
        state: &state,
        card_shown: None,
        loader_up: false,
        session_shown: Some(&playing_sess),
        offer_scope: Some(OfferScope::Home),
        now_ms: 21_000,
    });
    assert_eq!(playing_over_summary.state, State::Playing);
    assert_eq!(playing_over_summary.session_id, playing_sess.id);
    assert_eq!(playing_over_summary.app_id, Some(Uuid::from_u128(1)));
    assert_eq!(playing_over_summary.rejoin_left_ms, None);
    assert!(playing_over_summary.summary.is_some());

    // Loader beats session_shown, Ended and ContinuePlaying.
    let launching = life.view(LifeInputs {
        state: &state,
        card_shown: None,
        loader_up: true,
        session_shown: Some(&playing_sess),
        offer_scope: Some(OfferScope::Home),
        now_ms: 20_000,
    });
    assert_eq!(launching.state, State::Launching);
    assert_eq!(launching.session_id, None);
    assert_eq!(launching.app_id, None);

    // Every CardKind beats loader_up and everything below it.
    for (kind, expected) in [
        (CardKind::Failure, State::Failed),
        (CardKind::TakenOver, State::TakenOver),
        (CardKind::HostLost, State::HostLost),
        (CardKind::RejoinExpired, State::RejoinExpired),
    ] {
        let card = held_card(kind, 2, Some(0xbb));
        let v = life.view(LifeInputs {
            state: &state,
            card_shown: Some(&card),
            loader_up: true,
            session_shown: Some(&playing_sess),
            offer_scope: Some(OfferScope::Home),
            now_ms: 20_000,
        });
        assert_eq!(v.state, expected);
        assert_eq!(v.session_id, Some(Uuid::from_u128(0xbb)));
        assert_eq!(v.app_id, Some(Uuid::from_u128(2)));
    }
}

/// One look at `session` in `phase` at `now`, and the named state the screen shows then.
fn look(life: &mut Life, session: &ActiveSession, phase: PlaybackPhase, now: u64) -> LifeState {
    let mut session = session.clone();
    session.phase = phase;
    let state = PlayerState {
        session: Some(session.clone()),
        ..PlayerState::default()
    };
    life.observe(&state, None, None, false, false, now);
    life.view(LifeInputs {
        state: &state,
        card_shown: None,
        loader_up: false,
        session_shown: Some(&session),
        offer_scope: None,
        now_ms: now,
    })
}

/// #213 gates, L5, and gate 3, L3. Past the grace the words follow what core says it is doing
/// ([`RecoveryStand`]), not whether an attempt happens to be scheduled on this beat. While core
/// is bringing the stream back they say it is still trying; once it waits on the host with no
/// step of its own left, or has parked the re-attach, they say the stream "isn't coming back
/// on its own". The picture alone does not change them.
#[test]
fn the_stalled_words_say_whether_core_is_still_trying() {
    let mut session = active_session(Uuid::from_u128(1));
    let mut life = Life::default();
    look(&mut life, &session, PlaybackPhase::Playing, 1_000);
    look(&mut life, &session, PlaybackPhase::Reconnecting, 10_000);
    let past = 10_000 + REJOIN_GRACE_MS;
    let trying = "Photon is still trying to bring it back. You can end the session and start it \
                  again.";
    let stopped = "It isn't coming back on its own. End the session and start it again.";

    // Retrying: still asking for the stream.
    session.recovery = RecoveryStand::Retrying;
    session.next_attempt_at_ms = Some(past + 4_000);
    let view = look(&mut life, &session, PlaybackPhase::Reattaching, past);
    assert_eq!(view.state, State::RejoinStalled);
    let (title, message, figure) = life.rejoin_alert(past).expect("the alert");
    assert_eq!(title, "The stream hasn't come back");
    assert_eq!(message, trying);
    assert_eq!(figure, "still trying");

    // The attempt is being made, or was made a moment ago: nothing is scheduled on this beat
    // and core is retrying all the same. The schedule is not what the words read.
    session.next_attempt_at_ms = None;
    look(
        &mut life,
        &session,
        PlaybackPhase::WaitingForFirstFrame,
        past + 250,
    );
    let (_, message, figure) = life.rejoin_alert(past + 250).expect("the alert");
    assert_eq!(
        (message.as_str(), figure.as_str()),
        (trying, "still trying")
    );

    // Parked, and waiting on the host with no step left: core has stopped.
    for (at, stand, phase) in [
        (500, RecoveryStand::Parked, PlaybackPhase::Reattaching),
        (
            750,
            RecoveryStand::Waiting,
            PlaybackPhase::WaitingForFirstFrame,
        ),
        (900, RecoveryStand::Idle, PlaybackPhase::Reconnecting),
    ] {
        session.recovery = stand;
        look(&mut life, &session, phase, past + at);
        let (_, message, figure) = life.rejoin_alert(past + at).expect("the alert");
        assert_eq!(
            (message.as_str(), figure.as_str()),
            (stopped, "stalled"),
            "{stand:?}"
        );
    }
    // An attempt scheduled says nothing by itself.
    session.next_attempt_at_ms = Some(past + 5_000);
    look(&mut life, &session, PlaybackPhase::Reattaching, past + 950);
    assert_eq!(
        life.rejoin_alert(past + 950).expect("the alert").2,
        "stalled"
    );

    // Started again (a picture that came back): it says so again.
    session.recovery = RecoveryStand::Retrying;
    look(
        &mut life,
        &session,
        PlaybackPhase::Reattaching,
        past + 1_000,
    );
    let (_, _, figure) = life.rejoin_alert(past + 1_000).expect("the alert");
    assert_eq!(figure, "still trying");

    // Inside the grace the countdown is what is shown, trying or not.
    let mut life = Life::default();
    look(&mut life, &session, PlaybackPhase::Playing, 1_000);
    look(&mut life, &session, PlaybackPhase::Reattaching, 10_000);
    let (title, _, figure) = life.rejoin_alert(10_000).expect("the alert");
    assert_eq!(title, "Recovering connection");
    assert_eq!(figure, "up to 2:00 left");
    // And the free function a fixture calls keeps its meaning: not trying.
    assert_eq!(rejoin_alert(0, false).2, "stalled");
    assert_eq!(rejoin_alert_while(0, false, true).2, "still trying");
    assert_eq!(rejoin_alert_while(0, true, true), rejoin_alert(0, true));
}

/// #172 review, finding 6: a re-attach after the first frame walks `Connecting`, `Signaling`
/// and `WaitingForFirstFrame` before its picture is back, and core can stay in them for as long
/// as no frame arrives. They are still the rejoin: the alert stays up and counts from when the
/// stream dropped, instead of the screen reading `Playing` over a picture that is not there.
#[test]
fn a_rejoin_keeps_its_presentation_through_the_reattach_phases() {
    let session = active_session(Uuid::from_u128(1));
    let mut life = Life::default();
    assert_eq!(
        look(&mut life, &session, PlaybackPhase::Playing, 1_000).state,
        State::Playing
    );
    let mut now = 10_000;
    for phase in [
        PlaybackPhase::Reconnecting,
        PlaybackPhase::Reattaching,
        PlaybackPhase::Connecting,
        PlaybackPhase::Signaling,
        PlaybackPhase::WaitingForFirstFrame,
        PlaybackPhase::Connecting,
    ] {
        let view = look(&mut life, &session, phase, now);
        assert_eq!(view.state, State::Rejoining, "{phase:?}");
        assert_eq!(
            view.rejoin_left_ms,
            Some(REJOIN_GRACE_MS - (now - 10_000)),
            "{phase:?}: one countdown, from when the stream dropped"
        );
        assert!(life.rejoin_alert(now).is_some(), "{phase:?}");
        now += 5_000;
    }
    // The picture is back: no alert.
    let view = look(&mut life, &session, PlaybackPhase::Playing, now);
    assert_eq!(view.state, State::Playing);
    assert_eq!(life.rejoin_alert(now), None);
}

/// On a launch the same three phases are the loader's: a session that has not played is not
/// rejoining in them.
#[test]
fn the_reattach_phases_are_not_a_rejoin_before_the_first_frame() {
    let session = active_session(Uuid::from_u128(1));
    let mut life = Life::default();
    for (index, phase) in [
        PlaybackPhase::Connecting,
        PlaybackPhase::Signaling,
        PlaybackPhase::WaitingForFirstFrame,
    ]
    .into_iter()
    .enumerate()
    {
        let now = 1_000 * (index as u64 + 1);
        look(&mut life, &session, phase, now);
        assert_eq!(life.rejoin_alert(now), None, "{phase:?}");
    }
    assert!(!rejoining_after_play(PlaybackPhase::Playing));
    assert!(!rejoining_after_play(PlaybackPhase::Starting));
    assert!(!rejoining(PlaybackPhase::Connecting), "unchanged");
}

/// Finding 6, the stalled state: past the grace with the session still live and no picture,
/// the screen says so and names what the player can do, instead of a countdown stuck at 0:00.
#[test]
fn a_rejoin_past_its_grace_is_stalled_and_says_what_the_player_can_do() {
    let session = active_session(Uuid::from_u128(1));
    let mut life = Life::default();
    look(&mut life, &session, PlaybackPhase::Playing, 1_000);
    look(&mut life, &session, PlaybackPhase::Reconnecting, 10_000);

    let last = 10_000 + REJOIN_GRACE_MS - 1_000;
    let view = look(&mut life, &session, PlaybackPhase::Connecting, last);
    assert_eq!(view.state, State::Rejoining, "a second short of the grace");
    let (title, _, figure) = life.rejoin_alert(last).expect("the rejoin alert");
    assert_eq!(title, "Recovering connection");
    assert_eq!(figure, "up to 0:01 left");

    for at in [10_000 + REJOIN_GRACE_MS, 10_000 + REJOIN_GRACE_MS + 600_000] {
        let view = look(&mut life, &session, PlaybackPhase::Connecting, at);
        assert_eq!(view.state, State::RejoinStalled);
        assert_eq!(view.rejoin_left_ms, Some(0));
        assert_eq!(view.session_id, session.id);
        let (title, message, figure) = life.rejoin_alert(at).expect("the stalled alert");
        assert_eq!(title, "The stream hasn't come back");
        // What the player can do today, and nothing a shell has no control for.
        assert_eq!(
            message,
            "It isn't coming back on its own. End the session and start it again."
        );
        assert_eq!(figure, "stalled");
    }

    // A frame: it plays, and a later drop is a new rejoin with its whole grace.
    let back = 10_000 + REJOIN_GRACE_MS + 601_000;
    assert_eq!(
        look(&mut life, &session, PlaybackPhase::Playing, back).state,
        State::Playing
    );
    let view = look(
        &mut life,
        &session,
        PlaybackPhase::Reconnecting,
        back + 1_000,
    );
    assert_eq!(view.state, State::Rejoining);
    assert_eq!(view.rejoin_left_ms, Some(REJOIN_GRACE_MS));
}

/// A picture that still moves is only waiting for its signaling: never stalled, whatever the
/// clock says, and its alert keeps its own words.
#[test]
fn a_signaling_only_rejoin_is_never_stalled() {
    let mut session = active_session(Uuid::from_u128(1));
    let mut life = Life::default();
    look(&mut life, &session, PlaybackPhase::Playing, 1_000);
    session.background_media_active = true;
    let at = 10_000 + REJOIN_GRACE_MS + 60_000;
    look(&mut life, &session, PlaybackPhase::Reattaching, 10_000);
    let view = look(&mut life, &session, PlaybackPhase::Connecting, at);
    assert_eq!(view.state, State::Rejoining);
    let (title, ..) = life.rejoin_alert(at).expect("the rejoin alert");
    assert_eq!(title, "Reconnecting to the control plane");
}

/// What the stalled state offers, the primary first, and core's actions for each: a rejoin
/// leaves the stream without a `DELETE` and attaches afresh; End stops the session.
#[test]
fn the_stalled_actions_are_rejoin_then_end() {
    let id = Uuid::from_u128(0x5e55);
    assert_eq!(
        StalledAction::ALL,
        [StalledAction::Rejoin, StalledAction::End]
    );
    assert_eq!(StalledAction::Rejoin.label(), "Rejoin");
    assert_eq!(
        StalledAction::End.label(),
        crate::ui::ActionId::SessionEnd.spec().label()
    );
    assert_eq!(
        StalledAction::Rejoin.actions(id),
        vec![
            PlayerAction::Detach,
            PlayerAction::DiscoverSessions,
            PlayerAction::RejoinTo(id)
        ]
    );
    assert_eq!(StalledAction::End.actions(id), vec![PlayerAction::Stop]);
}
