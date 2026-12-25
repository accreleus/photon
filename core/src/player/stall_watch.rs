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
//!    something, or the player ends it. The engine's own recovery running out while the ladder
//!    is being climbed is a step on it too ([`StallWatch::engine_exhausted`]): new peer
//!    connections if they were not tried, then nothing.
//!
//! ## What the two signals are
//!
//! - A **frame**: `CandidateEvent::FirstFrame`, or a per-frame video metric
//!   (`player::is_video_frame_metric`: `FramesDecoded`, `FramesPresented`, a present interval,
//!   `DecodeMs`, `FrameAgeMs`) observed after video last stopped. A frame from before the stop,
//!   or from peer connections a rebuild replaced, proves nothing about the video now
//!   (`Player::drain_media_events`).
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
//! static screen again), which is why being frameless costs at most the two recoveries and
//! never the session: not directly, and not through the ladder either. A rung's own re-attach
//! spends no attempt budget, and when it cannot be made for two minutes it stops being asked
//! for and the session is left as it is (`Player::begin_stall_rung`,
//! `Player::park_stall_reattach`). A path that is really dead still ends on the transport
//! failures that follow a rung, which have a budget of time (`Player::enter_reattach`).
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
//! - **A replaced peer** ([`StallWatch::peer_replaced`]): new peer connections have a new input
//!   channel, which has to answer before its silence means anything again. The rungs already
//!   climbed are kept.
//!
//! ## The limit of "heard", and the input left for it
//!
//! A host that stops producing video while the connection stays up answers its pings like a
//! host showing a static screen: with no interruption reported, rule 1 cannot tell the two
//! apart. Telling them apart takes the host saying whether it is producing video, which no
//! contract carries today. [`Seen::host_producing_video`] is the input for that fact and is
//! `None` everywhere: with `None` rule 1 is exactly the peer-heard rule above. Once a served
//! signal sets it:
//!
//! - `Some(true)`: the host is producing video, so a frame is expected. Rule 1 then times
//!   frames, not the peer: heard with no frame for [`PLAYING_STALL_AFTER_MS`] is
//!   [`StallVerdict::PlayingStalled`], the frame-owed path. It needs no `VideoPeerHeard` to
//!   arm, since the host's own word is the proof that silence means something.
//! - `Some(false)`: the host is producing none (the static screen, said outright). No frame is
//!   expected, and rule 1 is the peer-heard rule.
//!
//! ## Frames while a recovery is in flight
//!
//! [`FrameFlow`] answers one question for `Player::drain_media_events`: have fresh frames kept
//! arriving for [`FLOWING_FRAMES_PROOF_MS`]? While the engine reports a video recovery in
//! flight, one frame proves little (a buffered frame can still drain), but two seconds of them
//! is video flowing, whatever completion event is missing.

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

/// How long fresh frames must keep arriving, while the engine still reports a video recovery in
/// flight, before policy takes the video as flowing without the engine's `Recovered`. Longer
/// than any receive buffer holds, so frames draining from before the stop cannot fill it.
pub(crate) const FLOWING_FRAMES_PROOF_MS: u64 = 2_000;

/// The longest pause between two frames that still counts as the same flow. Three heartbeats:
/// a stream at one frame a second still flows.
pub(crate) const FLOWING_FRAMES_MAX_GAP_MS: u64 = 1_500;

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

/// What was reported since the last tick.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Seen {
    /// A `VideoPeerHeard` sample: the engine reports its video peer, and heard it.
    pub(crate) heard: bool,
    /// A video frame. It counts as the peer heard, but not as the engine reporting the peer.
    pub(crate) frame: bool,
    /// The session reads `Playing` on a frame it was just shown, watched or not (a hidden
    /// picture plays too): what forgives the rungs already climbed.
    pub(crate) played_on_frame: bool,
    /// Whether the host says it is producing video. `None`: nothing says (every engine today).
    /// See the module's "limit of heard".
    pub(crate) host_producing_video: Option<bool>,
}

/// Whether fresh frames have kept arriving ([`FLOWING_FRAMES_PROOF_MS`]), judged by when the
/// frames were observed (the samples' own times), not by when policy's heartbeat drained them: a
/// heartbeat held up for seconds delivers an unbroken run of frames all the same.
#[derive(Debug, Clone, Default)]
pub(crate) struct FrameFlow {
    since_ns: Option<u64>,
    last_ns: Option<u64>,
}

impl FrameFlow {
    /// Video stopped, or the engine was attached again: frames from before prove nothing.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Fresh frames observed at `observed_at_ns`, in ascending order. Whether frames have now
    /// flowed, with no pause over [`FLOWING_FRAMES_MAX_GAP_MS`] between two of them, for
    /// [`FLOWING_FRAMES_PROOF_MS`].
    pub(crate) fn frames(&mut self, observed_at_ns: &[u64]) -> bool {
        const NS_PER_MS: u64 = 1_000_000;
        for &at in observed_at_ns {
            let continues = self.last_ns.is_some_and(|last| {
                at >= last && at - last <= FLOWING_FRAMES_MAX_GAP_MS * NS_PER_MS
            });
            if !continues {
                self.since_ns = Some(at);
            }
            self.last_ns = Some(at);
        }
        match (self.since_ns, self.last_ns) {
            (Some(since), Some(last)) => {
                last.saturating_sub(since) >= FLOWING_FRAMES_PROOF_MS * NS_PER_MS
            }
            _ => false,
        }
    }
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

    /// The peer connections were replaced (a rebuild). What the old peer proved about being
    /// heard says nothing of the new one: until the new one is reported heard, rule 1 is off
    /// again. The rungs climbed are kept: they count this stall, not this peer.
    pub(crate) fn peer_replaced(&mut self) {
        self.reports_heard = false;
        self.watched = None;
    }

    /// The engine's own video recovery ran out while this stall was being climbed. It is the
    /// ladder's next step: new peer connections if they have not been tried
    /// ([`Escalation::Rebuild`], whatever rung came before: a full drop on peer connections the
    /// engine has just given up on would prove nothing), and after that nothing.
    pub(crate) fn engine_exhausted(&mut self) -> Option<Escalation> {
        let rebuild_untried = self.escalations < 2;
        self.escalations = if rebuild_untried { 2 } else { 3 };
        rebuild_untried.then_some(Escalation::Rebuild)
    }

    /// Advance to `now_ms` with what was reported since the last tick.
    pub(crate) fn tick(
        &mut self,
        now_ms: u64,
        watched: Watched,
        seen: Seen,
    ) -> Option<StallVerdict> {
        let Seen {
            heard,
            frame,
            played_on_frame,
            host_producing_video,
        } = seen;
        self.reports_heard |= heard;
        let unobserved = self
            .last_tick_ms
            .is_some_and(|last| now_ms.saturating_sub(last) > STALL_CLOCK_MAX_GAP_MS);
        self.last_tick_ms = Some(now_ms);
        // The picture came back and the session plays on it: a later stall is a new one. Shown
        // or hidden: a rung spent is forgiven by the playback, not by who was looking.
        if played_on_frame {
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
                // The host says it is producing video: a frame is expected, and only a frame
                // restarts the clock. Otherwise the peer being heard does, on an engine that
                // reports the peer.
                let alive = match host_producing_video {
                    Some(true) => frame,
                    Some(false) | None => heard || frame || !self.reports_heard,
                };
                if alive {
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

    /// One tick with no word from the host, as every engine reports today. A frame seen while
    /// `Playing` is the session playing on it.
    fn tick(
        watch: &mut StallWatch,
        now: u64,
        watched: Watched,
        heard: bool,
        frame: bool,
    ) -> Option<StallVerdict> {
        watch.tick(
            now,
            watched,
            Seen {
                heard,
                frame,
                played_on_frame: watched == Watched::Playing && frame,
                host_producing_video: None,
            },
        )
    }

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
            if let Some(verdict) = tick(watch, now, watched, heard, frame) {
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
        tick(&mut watch, at - STEP_MS, Watched::Playing, false, false);
        tick(&mut watch, at, Watched::Playing, true, false);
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
            tick(
                &mut watch,
                quiet_until + STEP_MS,
                Watched::Playing,
                true,
                false
            ),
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
        tick(&mut watch, 500, Watched::Playing, false, true);
        let verdicts = run(&mut watch, 500, 300_000, Watched::Playing, false, false);
        assert_eq!(verdicts, vec![]);
    }

    /// Suspend, sleep, a blocked heartbeat: time nobody observed is not charged to the stream.
    #[test]
    fn a_gap_between_ticks_restarts_the_clock_instead_of_firing() {
        let mut watch = playing_heard_at(1_000);
        run(&mut watch, 1_000, 15_000, Watched::Playing, false, false);
        let resumed = 15_000 + 3_600_000;
        assert_eq!(
            tick(&mut watch, resumed, Watched::Playing, false, false),
            None
        );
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
            fired = tick(&mut watch, now, Watched::Playing, false, false);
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
            tick(&mut watch, 500, Watched::Off, reports, false);
            tick(&mut watch, 1_000, Watched::AwaitingFrame, false, false);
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
        tick(&mut watch, 1_000, Watched::AwaitingFrame, false, false);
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
        tick(&mut watch, 52_500, Watched::Playing, true, true);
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

    /// The engine's own recovery running out while the ladder is being climbed is its next
    /// step: new peer connections whichever rung came before (a full drop on peers the engine
    /// has just given up on proves nothing), then nothing at all. Playing on a frame forgives
    /// it like any rung.
    #[test]
    fn the_engines_exhaustion_is_the_next_rung_and_then_nothing() {
        // After the first rung.
        let mut watch = StallWatch::default();
        let verdicts = run(
            &mut watch,
            0,
            RECOVERY_FRAME_DEADLINE_MS + STEP_MS,
            Watched::AwaitingFrame,
            false,
            false,
        );
        assert_eq!(
            verdicts.iter().map(|(_, v)| *v).collect::<Vec<_>>(),
            vec![StallVerdict::FrameOverdue(Escalation::FullDrop)]
        );
        assert_eq!(watch.engine_exhausted(), Some(Escalation::Rebuild));
        assert_eq!(watch.engine_exhausted(), None, "new peers were tried");
        assert_eq!(watch.engine_exhausted(), None);
        // The deadline has nothing left either, however long the wait.
        let from = RECOVERY_FRAME_DEADLINE_MS + STEP_MS;
        assert_eq!(
            run(
                &mut watch,
                from,
                from + 10 * RECOVERY_FRAME_DEADLINE_MS,
                Watched::AwaitingFrame,
                false,
                false
            ),
            vec![]
        );

        // Before any rung: still new peer connections, and the deadline's rebuild is spent.
        let mut watch = StallWatch::default();
        assert_eq!(watch.engine_exhausted(), Some(Escalation::Rebuild));
        assert_eq!(
            run(
                &mut watch,
                0,
                10 * RECOVERY_FRAME_DEADLINE_MS,
                Watched::AwaitingFrame,
                false,
                false
            ),
            vec![]
        );

        // After both rungs: nothing.
        let mut watch = StallWatch::default();
        run(
            &mut watch,
            0,
            3 * RECOVERY_FRAME_DEADLINE_MS,
            Watched::AwaitingFrame,
            false,
            false,
        );
        assert_eq!(watch.engine_exhausted(), None);

        // Playing on a frame forgives it: the next stall has both rungs again.
        let at = 3 * RECOVERY_FRAME_DEADLINE_MS + STEP_MS;
        assert_eq!(tick(&mut watch, at, Watched::Playing, true, true), None);
        let verdicts = run(
            &mut watch,
            at,
            at + 3 * RECOVERY_FRAME_DEADLINE_MS,
            Watched::AwaitingFrame,
            false,
            false,
        );
        assert_eq!(
            verdicts.iter().map(|(_, v)| *v).collect::<Vec<_>>(),
            vec![
                StallVerdict::FrameOverdue(Escalation::FullDrop),
                StallVerdict::FrameOverdue(Escalation::Rebuild)
            ]
        );
    }

    #[test]
    fn reset_forgets_the_engine_and_the_rungs() {
        let mut watch = playing_heard_at(1_000);
        watch.reset();
        let verdicts = run(&mut watch, 1_000, 100_000, Watched::Playing, false, false);
        assert_eq!(verdicts, vec![], "the next engine has not reported yet");
    }

    /// One tick while `Playing` with the host's word on whether it is producing video.
    fn tick_with_host(
        watch: &mut StallWatch,
        now: u64,
        heard: bool,
        frame: bool,
        host_producing_video: Option<bool>,
    ) -> Option<StallVerdict> {
        watch.tick(
            now,
            Watched::Playing,
            Seen {
                heard,
                frame,
                played_on_frame: frame,
                host_producing_video,
            },
        )
    }

    /// Heartbeats while `Playing`, the peer heard on each and no frame: when rule 1 fired.
    fn heard_and_frameless(host_producing_video: Option<bool>, armed: bool) -> Vec<u64> {
        let mut watch = StallWatch::default();
        tick_with_host(&mut watch, 500, armed, false, host_producing_video);
        let mut fired = Vec::new();
        let mut now = 500;
        while now < 500 + 3 * PLAYING_STALL_AFTER_MS {
            now += STEP_MS;
            if tick_with_host(&mut watch, now, armed, false, host_producing_video).is_some() {
                fired.push(now);
            }
        }
        fired
    }

    /// The input left for a served "host is producing video" fact, absent: exactly the
    /// peer-heard rule. A peer that is heard and shows no frame never stalls.
    #[test]
    fn with_no_word_from_the_host_a_heard_peer_without_frames_never_stalls() {
        assert_eq!(heard_and_frameless(None, true), Vec::<u64>::new());
        // And said outright that it is producing none: the same.
        assert_eq!(heard_and_frameless(Some(false), true), Vec::<u64>::new());
    }

    /// Present and true: the host is producing video, so a frame is expected. Heard and
    /// frameless for the bound is the stall, the frame-owed path, once per bound.
    #[test]
    fn a_host_producing_video_makes_a_heard_peer_without_frames_stall_at_the_bound() {
        assert_eq!(
            heard_and_frameless(Some(true), true),
            vec![
                500 + PLAYING_STALL_AFTER_MS,
                500 + 2 * PLAYING_STALL_AFTER_MS,
                500 + 3 * PLAYING_STALL_AFTER_MS
            ]
        );
        // It needs no `VideoPeerHeard` to arm: the host's word is the proof.
        assert_eq!(
            heard_and_frameless(Some(true), false).first(),
            Some(&(500 + PLAYING_STALL_AFTER_MS))
        );
    }

    /// A host producing video whose frames arrive plays on, and a host that says it produces
    /// none but goes unheard still stalls by the peer-heard rule.
    #[test]
    fn the_hosts_word_changes_what_is_expected_not_what_a_frame_or_silence_means() {
        let mut watch = StallWatch::default();
        tick_with_host(&mut watch, 500, true, true, Some(true));
        let mut now = 500;
        while now < 100_000 {
            now += STEP_MS;
            assert_eq!(
                tick_with_host(&mut watch, now, false, true, Some(true)),
                None
            );
        }

        let mut watch = StallWatch::default();
        tick_with_host(&mut watch, 500, true, false, Some(false));
        let mut fired = None;
        let mut now = 500;
        while fired.is_none() && now < 100_000 {
            now += STEP_MS;
            fired = tick_with_host(&mut watch, now, false, false, Some(false)).map(|_| now);
        }
        assert_eq!(fired, Some(500 + PLAYING_STALL_AFTER_MS));
    }

    /// New peer connections: what the old peer proved about being heard is forgotten, and the
    /// rungs climbed are kept.
    #[test]
    fn a_replaced_peer_must_be_heard_again_and_keeps_the_rungs_climbed() {
        let mut watch = StallWatch::default();
        tick(&mut watch, 1_000, Watched::AwaitingFrame, true, false);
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
        watch.peer_replaced();
        // The replacement shows a frame (hidden, so not `Watched::Playing`) and never answers a
        // ping: its silence proves nothing, so the static picture is left alone.
        watch.tick(
            21_500,
            Watched::Off,
            Seen {
                frame: true,
                ..Seen::default()
            },
        );
        assert_eq!(
            run(&mut watch, 21_500, 200_000, Watched::Playing, false, false),
            vec![]
        );
        // The rung was not forgiven by the replacement alone: the next miss is the rebuild.
        let next = run(
            &mut watch,
            200_000,
            221_000,
            Watched::AwaitingFrame,
            false,
            false,
        );
        assert_eq!(
            next,
            vec![(220_500, StallVerdict::FrameOverdue(Escalation::Rebuild))]
        );
    }

    /// Finding 7: rungs are forgiven by playing on a frame whether or not the picture is
    /// watched. A hidden picture that plays again starts the next stall from the first rung.
    #[test]
    fn playing_on_a_frame_while_hidden_forgives_the_rungs() {
        let mut watch = StallWatch::default();
        tick(&mut watch, 1_000, Watched::AwaitingFrame, false, false);
        let spent = run(
            &mut watch,
            1_000,
            41_000,
            Watched::AwaitingFrame,
            false,
            false,
        );
        assert_eq!(spent.len(), 2);
        // Hidden: `Watched::Off`, but the session plays on the frame.
        watch.tick(
            41_500,
            Watched::Off,
            Seen {
                frame: true,
                played_on_frame: true,
                ..Seen::default()
            },
        );
        run(&mut watch, 41_500, 50_000, Watched::Off, false, false);
        let again = run(
            &mut watch,
            50_000,
            71_000,
            Watched::AwaitingFrame,
            false,
            false,
        );
        assert_eq!(
            again,
            vec![(70_500, StallVerdict::FrameOverdue(Escalation::FullDrop))]
        );
    }

    #[test]
    fn frames_flow_only_after_two_unbroken_seconds_of_them() {
        let ms = |at: u64| at * 1_000_000;
        let mut flow = FrameFlow::default();
        assert!(!flow.frames(&[ms(1_000)]), "one frame is not a flow");
        assert!(!flow.frames(&[ms(1_500)]));
        assert!(!flow.frames(&[ms(2_500)]));
        assert!(flow.frames(&[ms(3_000)]), "two seconds without a pause");
        assert!(flow.frames(&[ms(3_500)]));

        // A pause longer than the gap starts over.
        assert!(!flow.frames(&[ms(3_500 + FLOWING_FRAMES_MAX_GAP_MS + 1)]));
        // So does a stop.
        let mut flow = FrameFlow::default();
        flow.frames(&[ms(1_000), ms(2_000)]);
        flow.reset();
        assert!(!flow.frames(&[ms(3_000)]));
        assert!(!flow.frames(&[ms(4_000)]));
        assert!(flow.frames(&[ms(5_000)]));
        // And a clock that steps back.
        assert!(!flow.frames(&[ms(100)]));
        // Nothing new observed: the answer stands on what was.
        assert!(!flow.frames(&[]));
    }

    /// #213 review, L2: the proof is in the frames' own times. One drain that delivers three
    /// seconds of frames (a heartbeat held up behind a slow poll) proves the flow at once; a
    /// drain every three seconds with one frame each never does; and a gap inside one drain
    /// starts the proof over.
    #[test]
    fn the_flow_is_timed_by_the_frames_not_by_the_heartbeats_that_deliver_them() {
        let ms = |at: u64| at * 1_000_000;
        let every_100_ms =
            |from: u64, to: u64| (from..=to).step_by(100).map(ms).collect::<Vec<u64>>();

        let mut flow = FrameFlow::default();
        assert!(flow.frames(&every_100_ms(10_000, 13_000)));

        let mut flow = FrameFlow::default();
        for beat in 0..20u64 {
            assert!(!flow.frames(&[ms(10_000 + beat * 3_000)]), "beat {beat}");
        }

        let mut flow = FrameFlow::default();
        let mut frames = every_100_ms(10_000, 11_900);
        frames.extend(every_100_ms(14_000, 15_000));
        assert!(!flow.frames(&frames), "a 2.1 s gap inside the drain");
        assert!(flow.frames(&every_100_ms(15_100, 16_000)));
    }
}
