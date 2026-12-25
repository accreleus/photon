use super::*;
use crate::media_candidate::CandidateConfig;

const VIDEO: PeerConnection = PeerConnection::Video;

fn ladder(start: Instant) -> IceRecoveryLadder {
    let mut ladder = IceRecoveryLadder::new(CandidateConfig {
        ice_restart_attempts: 3,
        ice_restart_timeout: Duration::from_secs(8),
        ice_restart_backoff: Duration::from_secs(5),
        ..CandidateConfig::default()
    });
    assert!(ladder.on_signaling_opened(start).is_empty());
    ladder
}

fn at(start: Instant, ms: u64) -> Instant {
    start + Duration::from_millis(ms)
}

fn restarts(actions: &[IceRecoveryAction]) -> usize {
    actions
        .iter()
        .filter(|action| matches!(action, IceRecoveryAction::SendRestartIce(VIDEO)))
        .count()
}

fn exhausted(actions: &[IceRecoveryAction]) -> bool {
    actions.iter().any(|action| {
        matches!(
            action,
            IceRecoveryAction::Event(CandidateEvent::RecoveryExhausted { peer: VIDEO, .. })
        )
    })
}

fn recovered(actions: &[IceRecoveryAction]) -> bool {
    actions.iter().any(|action| {
        matches!(
            action,
            IceRecoveryAction::Event(CandidateEvent::Recovered { peer: VIDEO })
        )
    })
}

/// Runs the stall recovery for `secs`, media frozen at `count`, half-second samples as the page
/// sends them; returns every action produced.
fn run_silent(
    stall: &mut StallRecovery,
    ladder: &mut IceRecoveryLadder,
    start: Instant,
    from_ms: u64,
    to_ms: u64,
    count: u64,
) -> Vec<IceRecoveryAction> {
    let mut out = Vec::new();
    let mut ms = from_ms;
    while ms <= to_ms {
        let now = at(start, ms);
        out.extend(stall.media(ladder, count, now));
        let ticked = ladder.tick(now);
        out.extend(stall.tick(ladder, ticked, now, true));
        ms += 500;
    }
    out
}

#[test]
fn a_flowing_stream_never_stalls_even_with_a_static_picture() {
    // Packets (or input pongs) advance; frames are not consulted at all.
    let start = Instant::now();
    let mut ladder = ladder(start);
    let mut stall = StallRecovery::new(false);
    stall.connected(start);
    for step in 0..120u64 {
        let now = at(start, step * 500);
        assert!(stall.media(&mut ladder, 1_000 + step, now).is_empty());
        let ticked = ladder.tick(now);
        assert!(stall.tick(&mut ladder, ticked, now, true).is_empty());
    }
}

#[test]
fn nothing_is_watched_before_the_peer_connects() {
    let start = Instant::now();
    let mut ladder = ladder(start);
    let mut stall = StallRecovery::new(false);
    assert!(run_silent(&mut stall, &mut ladder, start, 0, 60_000, 0).is_empty());
}

#[test]
fn silence_on_a_connected_peer_asks_for_restart_ice_after_six_seconds() {
    // The lab retest: the host's side failed, Chrome kept reading `connected`, nothing arrived.
    let start = Instant::now();
    let mut ladder = ladder(start);
    let mut stall = StallRecovery::new(false);
    stall.connected(start);
    assert!(stall.media(&mut ladder, 500, start).is_empty());
    assert!(run_silent(&mut stall, &mut ladder, start, 500, 5_500, 500).is_empty());
    let actions = run_silent(&mut stall, &mut ladder, start, 6_000, 6_000, 500);
    assert_eq!(restarts(&actions), 1, "{actions:?}");
    assert!(actions.iter().any(|action| matches!(
        action,
        IceRecoveryAction::Event(CandidateEvent::RecoveryAttempt {
            peer: VIDEO,
            attempt: 1
        })
    )));
}

#[test]
fn silence_alone_never_rebuilds_while_the_peer_reads_connected() {
    let start = Instant::now();
    let mut ladder = ladder(start);
    let mut stall = StallRecovery::new(false);
    stall.connected(start);
    stall.media(&mut ladder, 500, start);
    let actions = run_silent(&mut stall, &mut ladder, start, 500, 120_000, 500);
    assert_eq!(restarts(&actions), 3, "the bounded ladder still runs");
    assert!(
        !exhausted(&actions),
        "no rebuild on silence alone: {actions:?}"
    );
}

#[test]
fn widened_silence_rebuilds_once_the_restarts_are_spent() {
    let start = Instant::now();
    let mut ladder = ladder(start);
    let mut stall = StallRecovery::new(true);
    stall.connected(start);
    stall.media(&mut ladder, 500, start);
    let actions = run_silent(&mut stall, &mut ladder, start, 500, 60_000, 500);
    assert_eq!(restarts(&actions), 3);
    assert!(exhausted(&actions));
}

#[test]
fn media_coming_back_after_a_stall_recovers_the_ladder() {
    let start = Instant::now();
    let mut ladder = ladder(start);
    let mut stall = StallRecovery::new(false);
    stall.connected(start);
    stall.media(&mut ladder, 500, start);
    let stalled = run_silent(&mut stall, &mut ladder, start, 500, 7_000, 500);
    assert_eq!(restarts(&stalled), 1);
    let back = stall.media(&mut ladder, 520, at(start, 7_500));
    assert!(recovered(&back), "{back:?}");
    assert!(!ladder.is_recovering(VIDEO));
}

#[test]
fn a_hidden_page_or_an_app_swap_is_not_a_stall() {
    let start = Instant::now();
    let mut ladder = ladder(start);
    let mut stall = StallRecovery::new(false);
    stall.connected(start);
    stall.media(&mut ladder, 500, start);
    for step in 1..=40u64 {
        let now = at(start, step * 500);
        let ticked = ladder.tick(now);
        assert!(stall.tick(&mut ladder, ticked, now, false).is_empty());
    }
    // Watched again: a fresh six seconds, not an instant stall.
    let now = at(start, 20_500);
    let ticked = ladder.tick(now);
    assert!(stall.tick(&mut ladder, ticked, now, true).is_empty());
    let later = run_silent(&mut stall, &mut ladder, start, 21_000, 26_000, 500);
    assert_eq!(restarts(&later), 0);
    let stalled = run_silent(&mut stall, &mut ladder, start, 26_500, 27_000, 500);
    assert_eq!(restarts(&stalled), 1);
}

#[test]
fn a_failed_connection_state_keeps_restart_ice_until_the_amendment_110_bound() {
    // Run 1 of the lab test: Chrome read `disconnected` at +6 s, then an aggregate `failed` with
    // ICE still `disconnected` at +16 s. Inside the bound that is an early `failed`: restart_ice.
    let start = Instant::now();
    let mut ladder = ladder(start);
    let mut stall = StallRecovery::new(false);
    stall.connected(start);
    stall.media(&mut ladder, 500, start);
    stall.ice_disconnected();
    ladder.on_ice_disconnected(VIDEO, at(start, 6_000));
    let early = stall.connection_failed(&mut ladder, at(start, 16_000));
    assert!(!exhausted(&early), "no rebuild inside the bound: {early:?}");
    let before = run_silent(&mut stall, &mut ladder, start, 16_000, 24_500, 500);
    assert!(!exhausted(&before), "{before:?}");
    let at_bound = run_silent(&mut stall, &mut ladder, start, 25_000, 25_000, 500);
    assert!(
        exhausted(&at_bound),
        "failed and 25 s without media rebuilds: {at_bound:?}"
    );
}

#[test]
fn media_before_the_bound_clears_the_failed() {
    let start = Instant::now();
    let mut ladder = ladder(start);
    let mut stall = StallRecovery::new(false);
    stall.connected(start);
    stall.media(&mut ladder, 500, start);
    stall.connection_failed(&mut ladder, at(start, 10_000));
    stall.media(&mut ladder, 510, at(start, 20_000));
    let after = run_silent(&mut stall, &mut ladder, start, 20_000, 44_000, 510);
    assert!(!exhausted(&after), "{after:?}");
}

#[test]
fn a_failed_peer_rebuilds_even_after_the_silence_restarts_were_held() {
    // Silence alone spent the restarts (exhaustion held); then the peer reads `failed`: once the
    // bound is met the held exhaustion goes out, so the rebuild still happens.
    let start = Instant::now();
    let mut ladder = ladder(start);
    let mut stall = StallRecovery::new(false);
    stall.connected(start);
    stall.media(&mut ladder, 500, start);
    let held = run_silent(&mut stall, &mut ladder, start, 500, 50_000, 500);
    assert!(!exhausted(&held));
    stall.connection_failed(&mut ladder, at(start, 50_500));
    let rebuilt = run_silent(&mut stall, &mut ladder, start, 50_500, 51_000, 500);
    assert!(exhausted(&rebuilt), "{rebuilt:?}");
}

#[test]
fn the_watch_resets_with_a_rebuild() {
    let start = Instant::now();
    let mut ladder = ladder(start);
    let mut stall = StallRecovery::new(false);
    stall.connected(start);
    stall.media(&mut ladder, 500, start);
    stall.reset();
    ladder.on_reattach_started(true, [true, true]);
    ladder.on_signaling_opened(at(start, 1_000));
    // A fresh peer connection's counter starts low; nothing watched until it connects.
    assert!(run_silent(&mut stall, &mut ladder, start, 1_000, 30_000, 3).is_empty());
}

#[test]
fn ice_failed_after_a_held_exhaustion_still_rebuilds_at_once() {
    // Review H1: silence spent the restarts (held); then the browser's own ICE reads `failed`.
    let start = Instant::now();
    let mut ladder = ladder(start);
    let mut stall = StallRecovery::new(false);
    stall.connected(start);
    stall.media(&mut ladder, 500, start);
    let held = run_silent(&mut stall, &mut ladder, start, 500, 50_000, 500);
    assert!(!exhausted(&held));
    let rebuilt = stall.ice_failed(&mut ladder);
    assert!(exhausted(&rebuilt), "{rebuilt:?}");
}

#[test]
fn ice_failed_rebuilds_at_once_without_a_stall_too() {
    let start = Instant::now();
    let mut ladder = ladder(start);
    let mut stall = StallRecovery::new(false);
    stall.connected(start);
    assert!(exhausted(&stall.ice_failed(&mut ladder)));
}

#[test]
fn an_in_place_reattach_with_a_video_offer_restarts_the_quiet_clock() {
    // Review M1: the ladder's attempts reset with the re-attach; a stall still on must be
    // noticed again, not left latched.
    let start = Instant::now();
    let mut ladder = ladder(start);
    let mut stall = StallRecovery::new(false);
    stall.connected(start);
    stall.media(&mut ladder, 500, start);
    let first = run_silent(&mut stall, &mut ladder, start, 500, 7_000, 500);
    assert_eq!(restarts(&first), 1);
    ladder.on_reattach_started(false, [true, false]);
    stall.reattach_started(false, true, at(start, 7_500));
    ladder.on_signaling_opened(at(start, 7_500));
    let quiet = run_silent(&mut stall, &mut ladder, start, 8_000, 13_000, 500);
    assert_eq!(restarts(&quiet), 0, "a fresh six seconds: {quiet:?}");
    let again = run_silent(&mut stall, &mut ladder, start, 13_500, 14_000, 500);
    assert_eq!(restarts(&again), 1, "{again:?}");
}

#[test]
fn reconnecting_clears_the_failed_so_a_recovered_peer_is_not_rebuilt() {
    // Review L2: ICE recovered (state connected) before any media counted.
    let start = Instant::now();
    let mut ladder = ladder(start);
    let mut stall = StallRecovery::new(false);
    stall.connected(start);
    stall.media(&mut ladder, 500, start);
    stall.connection_failed(&mut ladder, at(start, 10_000));
    stall.connected(at(start, 12_000));
    let later = run_silent(&mut stall, &mut ladder, start, 12_000, 40_000, 500);
    assert!(!exhausted(&later), "{later:?}");
}

#[test]
fn a_smaller_count_is_a_new_baseline_not_media() {
    // Review L3: a report that went away must not reset the quiet clock.
    let start = Instant::now();
    let mut ladder = ladder(start);
    let mut stall = StallRecovery::new(false);
    stall.connected(start);
    stall.media(&mut ladder, 500, start);
    assert!(stall.media(&mut ladder, 493, at(start, 3_000)).is_empty());
    let stalled = run_silent(&mut stall, &mut ladder, start, 3_500, 6_000, 493);
    assert_eq!(
        restarts(&stalled),
        1,
        "six seconds from the last increase: {stalled:?}"
    );
}

/// The rule a candidate's `MetricName::VideoPeerHeard` sample follows, shared with the watch:
/// only an increase of the count is media.
#[test]
fn a_media_count_is_heard_only_when_it_increases() {
    assert!(!media_count_advanced(None, 0), "no media yet");
    assert!(
        media_count_advanced(None, 3),
        "the first reading above zero"
    );
    assert!(media_count_advanced(Some(3), 4));
    assert!(
        !media_count_advanced(Some(4), 4),
        "a static count is silence"
    );
    assert!(
        !media_count_advanced(Some(4), 1),
        "a smaller count is a new counter (a rebuilt peer connection), a baseline"
    );
    assert!(media_count_advanced(Some(1), 2));
}
