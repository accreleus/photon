//! The two clocks that bound a session that has played and stopped showing video (#172, #159).
//!
//! Sans-IO: [`StallWatch::tick`] is given the time, what the session is waiting on
//! ([`Watched`]) and what the engine reported since the last tick, and answers with at most one
//! [`StallVerdict`]. `Player::advance_stall_watch` decides the [`Watched`] and acts on the
//! verdict; nothing here reads a clock, the phase or the engine.
//!
//! ## The two rules
//!
//! 1. **`Playing` is heard.** While the session reads `Playing`, the video peer must be *heard*
//!    within [`PLAYING_STALL_AFTER_MS`]. If it is not, the session returns to `Reconnecting`
//!    owing a frame ([`StallVerdict::PlayingStalled`]).
//! 2. **A session that left `Playing` gets its picture back, or is escalated.** While the engine
//!    is attached, has nothing in flight for video and the session waits for a frame
//!    ([`Watched::AwaitingFrame`]), a *frame* must arrive within
//!    [`RECOVERY_FRAME_DEADLINE_MS`]. Each miss climbs one rung ([`Escalation`]): a full drop
//!    (fresh token, offers for both peers), then new peer connections. Both keep the session,
//!    and there is no third rung: neither clock ever ends a session. A session that has had
//!    both recoveries goes on waiting, not `Playing`, until a frame arrives, the engine reports
//!    something, or the player ends it.
//!
//! ## What the two signals are
//!
//! - A **frame**: `CandidateEvent::FirstFrame`, or a per-frame video metric
//!   (`player::is_video_frame_metric`: `FramesDecoded`, `FramesPresented`, a present interval,
//!   `DecodeMs`, `FrameAgeMs`).
//! - **Heard**: a frame, or a `MetricName::VideoPeerHeard` sample, the engine's own count of
//!   what the video peer receives (RTP, replies on the input channel, and in a browser the
//!   host's RTCP sender reports).
//!
//! Rule 1 cannot time frames. A static screen sends no RTP (`signaling.md`, amendment 110), so a
//! healthy session showing an unchanged picture decodes nothing for as long as the picture
//! stays unchanged; its input channel still answers, which is what `VideoPeerHeard` carries.
//! Rule 2 does time frames: there the session has already left `Playing` because video stopped
//! or was asked for again, and only a frame proves it is back (#151: ICE reconnecting, and so
//! the peer being heard, was not proof). A frame can be legitimately absent there too (the
//! static screen again, or a browser tab in the background, which may present nothing and does
//! not tell policy it is hidden), which is why being frameless costs at most the two
//! recoveries and never the session. A path that is really dead still ends the way it did
//! before: the engine's `RecoveryExhausted`, and the re-attach ladder's attempt budget.
//!
//! ## What holds the clocks
//!
//! - **An engine that does not report `VideoPeerHeard`** never arms rule 1: without it a quiet
//!   picture cannot be told from a dead one, so the rule stays off rather than guess (as the
//!   GStreamer engine's own silence check does until a pong has been seen).
//! - **Time policy did not observe.** A gap of more than [`STALL_CLOCK_MAX_GAP_MS`] between two
//!   ticks (the process was suspended, the machine slept, a control-plane call blocked the
//!   heartbeat) restarts the running clock instead of charging the gap to the stream.
//! - **Any change of what is watched** restarts the clock: a hidden picture, an app swap, a
//!   recovery the engine reports in flight and a `takeover_rate_limited` wait are all
//!   [`Watched::Off`] (see `Player::stall_watch_mode`).

/// How long a `Playing` session's video peer may go unheard before policy takes the picture as
/// stalled. Longer than every engine's own stall bound, so an engine that notices the stall
/// itself always reports it first (its `RecoveryAttempt` leaves `Playing` before this fires):
/// the browser candidate's `media_silence::MEDIA_STALL_AFTER` (6 s) and the GStreamer engine's
/// `VIDEO_SILENT_RESTART_AFTER` (15 s, pinned by a test beside it). This is the backstop for a
/// stall no engine reported.
pub(crate) const PLAYING_STALL_AFTER_MS: u64 = 20_000;

/// How long a session that has played may wait for a frame, attached and with no video recovery
/// in flight, before policy escalates. Longer than `CandidateConfig::first_frame_timeout`
/// (12 s) and the GStreamer engine's silence bound (15 s), for the reason the launch ladder's
/// decode budget is: the engine asks the host to renegotiate first, and that has to be allowed
/// to work. An engine that does so reports a `RecoveryAttempt`, which holds this clock.
pub(crate) const RECOVERY_FRAME_DEADLINE_MS: u64 = 20_000;

/// The longest gap between two ticks that still counts as observed time. The session heartbeat
/// is 500 ms (`SESSION_HEARTBEAT_INTERVAL`); ten of them missed is not a slow tick.
pub(crate) const STALL_CLOCK_MAX_GAP_MS: u64 = 5_000;

/// What the session is waiting on, as far as these clocks care.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Watched {
    /// Nothing to time: not attached, never played, hidden, swapping, or the engine's own
    /// recovery is in flight.
    Off,
    /// The session reads `Playing` (rule 1).
    Playing,
    /// The session has played, is attached, and is waiting for a frame (rule 2).
    AwaitingFrame,
}

/// The rung a missed frame deadline climbs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Escalation {
    /// A fresh token and a replacement socket that asks for both peers' offers.
    FullDrop,
    /// The same, on new peer connections. The last rung.
    Rebuild,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StallVerdict {
    /// Rule 1: `Playing`, and the video peer unheard for [`PLAYING_STALL_AFTER_MS`].
    PlayingStalled,
    /// Rule 2: no frame for [`RECOVERY_FRAME_DEADLINE_MS`].
    FrameOverdue(Escalation),
}

#[derive(Debug, Clone, Default)]
pub(crate) struct StallWatch {
    /// The engine has reported `VideoPeerHeard` on this session, so its silence means something.
    reports_heard: bool,
    watched: Option<Watched>,
    /// When the running clock started: the last evidence, or when `watched` last changed.
    since_ms: u64,
    last_tick_ms: Option<u64>,
    /// Frame deadlines missed since the session last played with a frame.
    escalations: u8,
}

impl StallWatch {
    /// A new session, or the engine was torn down: nothing is known about the next one.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Advance to `now_ms`. `heard` and `frame` are what the engine reported since the last
    /// tick: a `VideoPeerHeard` sample, and a frame. A frame counts as the peer heard, but only
    /// `heard` says the engine reports the peer at all.
    pub(crate) fn tick(
        &mut self,
        now_ms: u64,
        watched: Watched,
        heard: bool,
        frame: bool,
    ) -> Option<StallVerdict> {
        self.reports_heard |= heard;
        let unobserved = self
            .last_tick_ms
            .is_some_and(|last| now_ms.saturating_sub(last) > STALL_CLOCK_MAX_GAP_MS);
        self.last_tick_ms = Some(now_ms);
        // The picture came back and the session plays on it: a later stall is a new one.
        if watched == Watched::Playing && frame {
            self.escalations = 0;
        }
        if self.watched != Some(watched) || unobserved {
            self.watched = Some(watched);
            self.since_ms = now_ms;
            return None;
        }
        let quiet_ms = now_ms.saturating_sub(self.since_ms);
        match watched {
            Watched::Off => None,
            Watched::Playing => {
                if heard || frame || !self.reports_heard {
                    self.since_ms = now_ms;
                    return None;
                }
                if quiet_ms < PLAYING_STALL_AFTER_MS {
                    return None;
                }
                self.since_ms = now_ms;
                Some(StallVerdict::PlayingStalled)
            }
            Watched::AwaitingFrame => {
                if frame {
                    self.since_ms = now_ms;
                    return None;
                }
                if quiet_ms < RECOVERY_FRAME_DEADLINE_MS {
                    return None;
                }
                self.since_ms = now_ms;
                self.escalations = self.escalations.saturating_add(1).min(3);
                match self.escalations {
                    1 => Some(StallVerdict::FrameOverdue(Escalation::FullDrop)),
                    2 => Some(StallVerdict::FrameOverdue(Escalation::Rebuild)),
                    // Both recoveries are spent, and this clock ends no session.
                    _ => None,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP_MS: u64 = 500;

    /// Tick every 500 ms from `from` (exclusive) to `to` (inclusive) and collect the verdicts
    /// with the time each came at.
    fn run(
        watch: &mut StallWatch,
        from: u64,
        to: u64,
        watched: Watched,
        heard: bool,
        frame: bool,
    ) -> Vec<(u64, StallVerdict)> {
        let mut out = Vec::new();
        let mut now = from + STEP_MS;
        while now <= to {
            if let Some(verdict) = watch.tick(now, watched, heard, frame) {
                out.push((now, verdict));
            }
            now += STEP_MS;
        }
        out
    }

    /// The bounds are backstops: every engine-side clock that reports a stall itself is
    /// shorter, so the engine's `RecoveryAttempt` always comes first. (The GStreamer engine's
    /// silence rung is pinned beside it, in `media_gstreamer::telemetry`.)
    #[test]
    fn the_bounds_are_longer_than_the_engine_side_clocks() {
        let ms = |duration: crate::timing::Duration| u64::try_from(duration.as_millis()).unwrap();
        let browser_stall = ms(crate::media_silence::MEDIA_STALL_AFTER);
        let first_frame =
            ms(crate::media_candidate::CandidateConfig::default().first_frame_timeout);
        assert!(PLAYING_STALL_AFTER_MS > browser_stall);
        assert!(RECOVERY_FRAME_DEADLINE_MS > browser_stall);
        assert!(RECOVERY_FRAME_DEADLINE_MS > first_frame);
        // A missed heartbeat or two is observed time; the gap is well short of either bound.
        assert!(
            STALL_CLOCK_MAX_GAP_MS * 2 < PLAYING_STALL_AFTER_MS.min(RECOVERY_FRAME_DEADLINE_MS)
        );
    }

    /// A watch on a `Playing` session whose engine has reported the peer heard, last at `at`.
    fn playing_heard_at(at: u64) -> StallWatch {
        let mut watch = StallWatch::default();
        watch.tick(at - STEP_MS, Watched::Playing, false, false);
        watch.tick(at, Watched::Playing, true, false);
        watch
    }

    #[test]
    fn a_playing_session_unheard_for_the_bound_stalls_once_per_bound() {
        let mut watch = playing_heard_at(1_000);
        let verdicts = run(&mut watch, 1_000, 50_000, Watched::Playing, false, false);
        assert_eq!(
            verdicts,
            vec![
                (1_000 + PLAYING_STALL_AFTER_MS, StallVerdict::PlayingStalled),
                (
                    1_000 + 2 * PLAYING_STALL_AFTER_MS,
                    StallVerdict::PlayingStalled
                ),
            ]
        );
    }

    /// The static screen: no frame for minutes, but the input channel answers.
    #[test]
    fn a_static_picture_whose_peer_is_heard_never_stalls() {
        let mut watch = playing_heard_at(1_000);
        let verdicts = run(&mut watch, 1_000, 600_000, Watched::Playing, true, false);
        assert_eq!(verdicts, vec![]);
    }

    #[test]
    fn heard_just_inside_the_bound_restarts_the_clock() {
        let mut watch = playing_heard_at(1_000);
        let quiet_until = 1_000 + PLAYING_STALL_AFTER_MS - STEP_MS;
        assert_eq!(
            run(
                &mut watch,
                1_000,
                quiet_until,
                Watched::Playing,
                false,
                false
            ),
            vec![]
        );
        assert_eq!(
            watch.tick(quiet_until + STEP_MS, Watched::Playing, true, false),
            None
        );
        let verdicts = run(
            &mut watch,
            quiet_until + STEP_MS,
            quiet_until + STEP_MS + PLAYING_STALL_AFTER_MS,
            Watched::Playing,
            false,
            false,
        );
        assert_eq!(
            verdicts,
            vec![(
                quiet_until + STEP_MS + PLAYING_STALL_AFTER_MS,
                StallVerdict::PlayingStalled
            )]
        );
    }

    /// An engine that reports frames but never `VideoPeerHeard` cannot tell a static screen
    /// from a dead one: rule 1 stays off.
    #[test]
    fn an_engine_that_never_reports_the_peer_heard_does_not_arm_the_playing_rule() {
        let mut watch = StallWatch::default();
        watch.tick(500, Watched::Playing, false, true);
        let verdicts = run(&mut watch, 500, 300_000, Watched::Playing, false, false);
        assert_eq!(verdicts, vec![]);
    }

    /// Suspend, sleep, a blocked heartbeat: time nobody observed is not charged to the stream.
    #[test]
    fn a_gap_between_ticks_restarts_the_clock_instead_of_firing() {
        let mut watch = playing_heard_at(1_000);
        run(&mut watch, 1_000, 15_000, Watched::Playing, false, false);
        let resumed = 15_000 + 3_600_000;
        assert_eq!(watch.tick(resumed, Watched::Playing, false, false), None);
        let verdicts = run(
            &mut watch,
            resumed,
            resumed + PLAYING_STALL_AFTER_MS,
            Watched::Playing,
            false,
            false,
        );
        assert_eq!(
            verdicts,
            vec![(
                resumed + PLAYING_STALL_AFTER_MS,
                StallVerdict::PlayingStalled
            )],
            "the full bound again after the gap, not the remainder"
        );

        // The longest gap that still counts as observed does not restart it.
        let mut watch = playing_heard_at(1_000);
        let mut now = 1_000;
        let mut fired = None;
        while fired.is_none() && now < 100_000 {
            now += STALL_CLOCK_MAX_GAP_MS;
            fired = watch.tick(now, Watched::Playing, false, false);
        }
        assert_eq!(fired, Some(StallVerdict::PlayingStalled));
        assert_eq!(now, 1_000 + PLAYING_STALL_AFTER_MS);
    }

    #[test]
    fn hiding_the_picture_holds_the_clock_and_showing_it_starts_a_full_bound() {
        let mut watch = playing_heard_at(1_000);
        run(&mut watch, 1_000, 15_000, Watched::Playing, false, false);
        assert_eq!(
            run(&mut watch, 15_000, 200_000, Watched::Off, false, false),
            vec![]
        );
        let verdicts = run(&mut watch, 200_000, 240_000, Watched::Playing, false, false);
        assert_eq!(
            verdicts,
            vec![(
                200_500 + PLAYING_STALL_AFTER_MS,
                StallVerdict::PlayingStalled
            )]
        );
    }

    /// A frame wait escalates once per deadline, twice, and then waits: whether the peer is
    /// heard (not a frame, so it pays nothing), silent, or on an engine that reports nothing.
    #[test]
    fn a_frame_wait_gets_both_recoveries_a_deadline_apart_and_no_third_rung() {
        for (reports, heard) in [(true, true), (true, false), (false, false)] {
            let mut watch = StallWatch::default();
            watch.tick(500, Watched::Off, reports, false);
            watch.tick(1_000, Watched::AwaitingFrame, false, false);
            let verdicts = run(
                &mut watch,
                1_000,
                1_000 + 30 * RECOVERY_FRAME_DEADLINE_MS,
                Watched::AwaitingFrame,
                heard,
                false,
            );
            assert_eq!(
                verdicts,
                vec![
                    (
                        1_000 + RECOVERY_FRAME_DEADLINE_MS,
                        StallVerdict::FrameOverdue(Escalation::FullDrop)
                    ),
                    (
                        1_000 + 2 * RECOVERY_FRAME_DEADLINE_MS,
                        StallVerdict::FrameOverdue(Escalation::Rebuild)
                    ),
                ],
                "reports={reports} heard={heard}"
            );
        }
    }

    /// The engine's own recovery (`Watched::Off` while it is in flight) holds the deadline, and
    /// the rung reached is kept across it: only playing on a frame forgives it.
    #[test]
    fn rungs_are_kept_across_a_held_clock_and_forgiven_only_by_playing_on_a_frame() {
        let mut watch = StallWatch::default();
        watch.tick(1_000, Watched::AwaitingFrame, false, false);
        let first = run(
            &mut watch,
            1_000,
            21_000,
            Watched::AwaitingFrame,
            false,
            false,
        );
        assert_eq!(
            first,
            vec![(21_000, StallVerdict::FrameOverdue(Escalation::FullDrop))]
        );
        // The re-attach: nothing attached, then attached again.
        run(&mut watch, 21_000, 23_000, Watched::Off, false, false);
        // Frames that never bring the session back to `Playing` forgive nothing.
        let second = run(
            &mut watch,
            23_000,
            30_000,
            Watched::AwaitingFrame,
            false,
            true,
        );
        assert_eq!(second, vec![]);
        let second = run(
            &mut watch,
            30_000,
            51_000,
            Watched::AwaitingFrame,
            false,
            false,
        );
        assert_eq!(
            second,
            vec![(50_000, StallVerdict::FrameOverdue(Escalation::Rebuild))]
        );
        // It plays on a frame: the next stall starts from the first rung.
        run(&mut watch, 51_000, 52_000, Watched::Off, false, false);
        watch.tick(52_500, Watched::Playing, true, true);
        run(&mut watch, 52_500, 60_000, Watched::Off, false, false);
        let third = run(
            &mut watch,
            60_000,
            81_000,
            Watched::AwaitingFrame,
            false,
            false,
        );
        assert_eq!(
            third,
            vec![(80_500, StallVerdict::FrameOverdue(Escalation::FullDrop))]
        );
    }

    #[test]
    fn reset_forgets_the_engine_and_the_rungs() {
        let mut watch = playing_heard_at(1_000);
        watch.reset();
        let verdicts = run(&mut watch, 1_000, 100_000, Watched::Playing, false, false);
        assert_eq!(verdicts, vec![], "the next engine has not reported yet");
    }
}
