//! The decoder's states: what happens to a unit that arrives while there is no surface, no free
//! input buffer or no keyframe yet, when a codec is opened, replaced and given up, and how a
//! session that cannot show its picture ends. [`DecodeLoop`] is given the time and answers with
//! what to do; it has no thread, no lock and no codec.
//!
//! # For the engine
//!
//! One lock holds the loop and the open codec's input side. Four callers take it:
//!
//! - **The streaming thread** calls [`DecodeLoop::offer`] for every unit and never waits. It sends
//!   the keyframe request when told to, and wakes the codec thread when a unit was
//!   [`Fed::Held`].
//! - **The codec thread** repeats [`DecodeLoop::step`] and does what the [`Action`] says, outside
//!   the lock. After `Wait` it calls [`DecodeLoop::pump`], takes one output (20 ms at most; with
//!   no codec it waits that long for a surface or a wake) and gives it to [`DecodeLoop::output`].
//!   A call into the codec that fails goes to [`DecodeLoop::failed`].
//!   `Open` is answered with [`DecodeLoop::opened`] in the same locked section that puts the
//!   codec's input side in; `Close` takes the input side out before the codec is stopped, and is
//!   answered with [`DecodeLoop::closed`] once the codec is deleted and a lease that is not
//!   current any more is dropped.
//! - **The engine's statistics tick** (each second) calls [`DecodeLoop::overdue`], since a codec
//!   thread that hangs inside the NDK cannot say so itself.
//! - **Teardown** calls [`DecodeLoop::stop`], and [`DecodeLoop::abandon`] if the thread has not
//!   ended when its own wait is over.
//!
//! ```text
//!  no codec --Open--> opening --opened--> running --Close--> closing --closed--> no codec
//!     |                  |                                      |
//!     | stop, no surface | too long                             | too long
//!     v or 3 errors      v                                      v
//!  Outcome            CodecStuck                             CodecStuck
//! ```
//!
//! **Every loop ends with one [`Outcome`], told once**, by whichever call sees it first. All but
//! `Stopped` are failures with words; the engine fails or rebuilds the session on them.
//!
//! **A keyframe is awaited** after the start, a new codec, an error, an overflow of the hold and a
//! lost surface: units are dropped until a sync point, and the sender is asked at most every
//! [`KEYFRAME_EVERY`]. `step` asks too, for a host with a static screen sends no unit that `offer`
//! could answer: the request then leaves from the codec thread. A sender that ignores the requests
//! is the business of `telemetry::VideoWatch`, which knows whether packets arrive.
//!
//! **Parked** ([`Phase::Parked`]) is no stall, so `VideoWatch` skips its keyframe rung meanwhile.
//! It has an end of its own: [`PARKED_LIMIT`] with the window visible is [`Outcome::NoSurface`],
//! well before policy's 20 s watch (#213) would step in. A hidden window waits for as long as it
//! likes.
//!
//! **A codec that will not stop** ends its session as [`Outcome::CodecStuck`] and keeps its
//! surface. The engine keeps one [`LeftBehind`] for the process, and it is the only way to a new
//! loop: a session on another surface gets a new codec, one on the same surface a [`Refusal`] with
//! its words. (A rebind to such a target finds no surface there and ends as `NoSurface`.)
//!
//! What a shown frame closes in the statistics is not decided here; the shared copy is #314.

use std::collections::VecDeque;
use std::fmt::{self, Display};

use super::access_unit::StreamFormat;
use crate::timing::{Duration, Instant};

/// Units held for a free input buffer, or for a codec being opened (50 ms at 60 fps). One more and
/// the hold is given up: all of it dropped, a keyframe asked for.
pub(crate) const HELD_UNITS: usize = 3;

/// The least time between two keyframe requests.
pub(crate) const KEYFRAME_EVERY: Duration = Duration::from_millis(500);

/// How long there may be video and a visible window, but no surface.
pub(crate) const PARKED_LIMIT: Duration = Duration::from_secs(5);

/// How long a codec may take to open.
pub(crate) const OPEN_LIMIT: Duration = Duration::from_secs(5);

/// How long a codec may take to stop: the engine's own bound on a teardown.
pub(crate) const CLOSE_LIMIT: Duration = Duration::from_secs(2);

/// The most time one look at a clock adds to it: a process that was frozen in between has not
/// waited.
pub(crate) const MAX_GAP: Duration = Duration::from_secs(2);

/// Errors of the codec, one after another, that end the session.
pub(crate) const MAX_FAILURES: u32 = 3;

/// The wait before a codec is opened again after an error (another app may be letting go of it).
pub(crate) const REOPEN_AFTER: Duration = Duration::from_millis(500);

/// A codec that still gives out frames this long after it was opened has made up for the errors
/// before it.
pub(crate) const FORGIVE_AFTER: Duration = Duration::from_secs(5);

/// Codecs left behind in one process before it opens no more.
pub(crate) const MAX_LEFT_BEHIND: usize = 3;

/// The input side of a decoder: `AMediaCodec` on Android, a script in the tests.
pub(crate) trait CodecInput {
    type Error: Display;

    /// Give the decoder `unit`. `Ok(false)`: no input buffer is free now (never waits).
    fn queue(&mut self, unit: &[u8], pts_us: i64, key: bool) -> Result<bool, Self::Error>;
}

/// One surface: the shell's target, and which of its surfaces in turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SurfaceId {
    pub(crate) target: u64,
    pub(crate) generation: u64,
}

/// What the codec thread sees when it steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Facts {
    /// The surface leased, while it is current.
    pub(crate) surface: Option<SurfaceId>,
    /// The window is on the screen and the picture belongs in it. False for a session that has
    /// nowhere to show (the harness).
    pub(crate) visible: bool,
}

/// A unit offered.
#[derive(Debug)]
pub(crate) struct Unit<'a> {
    pub(crate) data: &'a [u8],
    pub(crate) pts_us: i64,
    /// [`StreamFormat::at_sync_point`]: `Some` for a unit a decoder can start at.
    pub(crate) start: Option<StreamFormat>,
}

/// What became of a unit offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fed {
    /// The decoder has it.
    Queued,
    /// Held, in order, until the decoder can take it.
    Held,
    /// Dropped. `ask_keyframe`: ask the sender for one now (already rate-limited).
    Dropped { ask_keyframe: bool },
}

/// What the codec thread does next.
#[derive(Debug, PartialEq)]
pub(crate) enum Action {
    /// Nothing new: go on taking output, or wait for a surface. `ask_keyframe`: ask the sender for
    /// one now (already rate-limited).
    Wait { ask_keyframe: bool },
    /// Create, configure and start a codec on this surface.
    Open { on: SurfaceId, format: StreamFormat },
    /// Stop and delete the codec.
    Close(Why),
    /// Let go of whatever is left and end the thread. `Some`: tell the engine; `None`: another
    /// caller was told.
    End(Option<Outcome>),
}

/// Why a codec is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Why {
    Stopped,
    SurfaceGone,
    Failed,
    /// The stream changed to something this codec was not configured for.
    NewFormat,
}

/// How a session's decoding ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// It was told to, and let go of everything.
    Stopped,
    /// The window was visible for [`PARKED_LIMIT`] with no surface to show the video on.
    NoSurface,
    /// The codec failed [`MAX_FAILURES`] times; the last error.
    CodecFailed(String),
    /// The codec hangs in its own code, and has this surface: [`LeftBehind::add`] it.
    CodecStuck { on: SurfaceId, opening: bool },
}

impl Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Outcome::Stopped => f.write_str("video decoding stopped"),
            Outcome::NoSurface => f.write_str("the window has no surface to show the video on"),
            Outcome::CodecFailed(error) => write!(f, "the video decoder keeps failing: {error}"),
            Outcome::CodecStuck { opening: true, .. } => {
                f.write_str("the video decoder does not start")
            }
            Outcome::CodecStuck { opening: false, .. } => {
                f.write_str("the video decoder does not stop")
            }
        }
    }
}

/// What a decoder gives out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Output {
    /// Nothing within the wait.
    None,
    /// A decoded picture, in the decoder's buffer `index`, queued with `pts_us`.
    Frame { index: usize, pts_us: i64 },
    /// The pictures that follow are this size (the visible one, after cropping).
    Format { width: u32, height: u32 },
}

/// What to do with an output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Show {
    Nothing,
    /// Give buffer `index` back to the decoder, onto the surface if `render`.
    Frame {
        index: usize,
        pts_us: i64,
        render: bool,
    },
    /// Tell the shell the picture's size.
    Picture {
        width: u32,
        height: u32,
    },
}

/// Where the video is, for the engine's telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// No surface, so no decoder: units are dropped and counted. Not a stall.
    Parked,
    /// Delta units are dropped until a sync point.
    AwaitingKey,
    /// Units go to the decoder as they come.
    Decoding,
    /// Stopped, or over: units are dropped and not counted.
    Ended,
}

/// Units dropped so far, by reason.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Dropped {
    /// There was no surface.
    pub(crate) parked: u64,
    /// Delta units before a sync point.
    pub(crate) awaiting_key: u64,
    /// The decoder fell behind: the hold overflowed, or a new format overtook it.
    pub(crate) overflow: u64,
    /// The codec failed.
    pub(crate) failed: u64,
}

/// A unit waiting for the decoder.
#[derive(Debug)]
struct HeldUnit {
    data: Vec<u8>,
    pts_us: i64,
    key: bool,
}

/// Adds up the time between looks at it.
#[derive(Debug, Default)]
struct Clock {
    spent: Duration,
    last: Option<Instant>,
}

impl Clock {
    fn started(now: Instant) -> Self {
        Clock {
            spent: Duration::ZERO,
            last: Some(now),
        }
    }

    /// The time spent. The time since the last look is added if the clock ran at both (`runs`).
    fn look(&mut self, now: Instant, runs: bool) -> Duration {
        if let (Some(last), true) = (self.last, runs) {
            self.spent += now.saturating_duration_since(last).min(MAX_GAP);
        }
        // Two threads look, each with a `now` from before it had the lock.
        self.last = runs.then(|| self.last.map_or(now, |last| last.max(now)));
        self.spent
    }
}

#[derive(Debug)]
enum State {
    NoCodec,
    Opening {
        on: SurfaceId,
        format: StreamFormat,
        clock: Clock,
    },
    Running {
        on: SurfaceId,
        format: StreamFormat,
        since: Instant,
    },
    Closing {
        on: SurfaceId,
        clock: Clock,
    },
    /// The outcome was told.
    Ended,
}

/// One session's decoding. The module docs say who calls what.
#[derive(Debug)]
pub(crate) struct DecodeLoop {
    state: State,
    /// The surface as of the last step.
    surface: Option<SurfaceId>,
    /// At the newest sync point.
    format: Option<StreamFormat>,
    awaiting_key: bool,
    /// Starts with a sync point, or follows on from what the open codec was fed.
    held: VecDeque<HeldUnit>,
    asked_at: Option<Instant>,
    /// A unit has arrived: there is video to show.
    heard: bool,
    stopping: bool,
    /// Runs while there is video, a visible window and no surface.
    parked: Clock,
    /// The codec's last error and its surface, until a step has judged it.
    fault: Option<(SurfaceId, String)>,
    failures: u32,
    reopen_at: Option<Instant>,
    picture: Option<(u32, u32)>,
    dropped: Dropped,
}

impl DecodeLoop {
    /// Through [`LeftBehind::start`].
    fn new() -> Self {
        DecodeLoop {
            state: State::NoCodec,
            surface: None,
            format: None,
            awaiting_key: true,
            held: VecDeque::new(),
            asked_at: None,
            heard: false,
            stopping: false,
            parked: Clock::default(),
            fault: None,
            failures: 0,
            reopen_at: None,
            picture: None,
            dropped: Dropped::default(),
        }
    }

    pub(crate) fn phase(&self) -> Phase {
        if self.is_over() {
            Phase::Ended
        } else if self.surface.is_none() {
            Phase::Parked
        } else if self.awaiting_key {
            Phase::AwaitingKey
        } else {
            Phase::Decoding
        }
    }

    pub(crate) fn dropped(&self) -> Dropped {
        self.dropped
    }

    fn is_over(&self) -> bool {
        self.stopping || matches!(self.state, State::Ended)
    }

    // --- units in -------------------------------------------------------------------------------

    /// A unit arrived. `input`: the open codec, when there is one.
    pub(crate) fn offer<I: CodecInput>(
        &mut self,
        input: Option<&mut I>,
        unit: Unit<'_>,
        now: Instant,
    ) -> Fed {
        const DROPPED: Fed = Fed::Dropped {
            ask_keyframe: false,
        };
        if self.is_over() {
            return DROPPED;
        }
        self.heard = true;
        let Unit {
            data,
            pts_us,
            start,
        } = unit;
        let key = start.is_some();
        if let Some(start) = start {
            let before = self.format.replace(start);
            if before.is_some_and(|before| self.outdates(&before)) {
                // What is held is for a codec that will not see it.
                self.dropped.overflow += self.clear_held();
            }
        }
        if self.surface.is_none() {
            self.dropped.parked += 1;
            return DROPPED;
        }
        if self.awaiting_key && !key {
            self.dropped.awaiting_key += 1;
            return Fed::Dropped {
                ask_keyframe: self.ask(now),
            };
        }
        self.awaiting_key = false;
        if let Some(input) = input.filter(|_| self.feeds()) {
            self.pump(input);
            if self.held.is_empty() && self.feeds() {
                match input.queue(data, pts_us, key) {
                    Ok(true) => return Fed::Queued,
                    Ok(false) => {}
                    Err(error) => self.failed(&error),
                }
            }
            if !self.feeds() {
                self.dropped.failed += 1;
                return DROPPED;
            }
        }
        if self.held.len() == HELD_UNITS {
            self.dropped.overflow += self.clear_held();
            if !key {
                self.dropped.overflow += 1;
                self.awaiting_key = true;
                return Fed::Dropped {
                    ask_keyframe: self.ask(now),
                };
            }
        }
        self.held.push_back(HeldUnit {
            data: data.to_vec(),
            pts_us,
            key,
        });
        Fed::Held
    }

    /// Give the open codec what is held, oldest first, for as long as it takes it. How many it
    /// took.
    pub(crate) fn pump<I: CodecInput>(&mut self, input: &mut I) -> usize {
        let mut taken = 0;
        while self.feeds() {
            let Some(unit) = self.held.front() else {
                break;
            };
            match input.queue(&unit.data, unit.pts_us, unit.key) {
                Ok(true) => {
                    self.held.pop_front();
                    taken += 1;
                }
                Ok(false) => break,
                Err(error) => self.failed(&error),
            }
        }
        taken
    }

    /// Whether the codec open now is the one for what is held and what comes next.
    fn feeds(&self) -> bool {
        match &self.state {
            State::Running { format, .. } => self.fault.is_none() && !self.outdates(format),
            _ => false,
        }
    }

    /// Whether the newest format takes another codec than one for `format`.
    fn outdates(&self, format: &StreamFormat) -> bool {
        self.format
            .as_ref()
            .is_some_and(|newest| format.needs_new_codec(newest))
    }

    fn clear_held(&mut self) -> u64 {
        let held = self.held.len() as u64;
        self.held.clear();
        held
    }

    /// Whether to send a keyframe request now. Not while a codec is on its way: the answer would
    /// overflow the hold before the codec takes anything. `step` asks once it is open.
    fn ask(&mut self, now: Instant) -> bool {
        let answer_has_a_place = match self.state {
            State::Running { .. } => self.feeds(),
            // With no format yet, the answer is what tells it.
            State::NoCodec => self.format.is_none(),
            _ => false,
        };
        let due = self
            .asked_at
            .is_none_or(|at| now.saturating_duration_since(at) >= KEYFRAME_EVERY);
        let ask = answer_has_a_place && due;
        if ask {
            self.asked_at = Some(now);
        }
        ask
    }

    // --- the codec thread -----------------------------------------------------------------------

    /// What to do next, now that the thread sees `facts`.
    pub(crate) fn step(&mut self, facts: Facts, now: Instant) -> Action {
        self.surface = facts.surface;
        let surface_gone = match &self.state {
            State::Running { on, .. } => facts.surface != Some(*on),
            _ => facts.surface.is_none(),
        };
        if surface_gone {
            self.dropped.parked += self.clear_held();
            self.awaiting_key = true;
        }
        let on = match &mut self.state {
            State::Ended => return Action::End(None),
            State::NoCodec => return self.step_without_codec(facts, now),
            State::Opening { .. } | State::Closing { .. } => {
                return Action::Wait {
                    ask_keyframe: false,
                }
            }
            State::Running { on, .. } => *on,
        };
        let why = if self.stopping {
            Why::Stopped
        } else if surface_gone {
            Why::SurfaceGone
        } else if self.fault.is_some() {
            Why::Failed
        } else if !self.feeds() {
            Why::NewFormat
        } else {
            return Action::Wait {
                ask_keyframe: self.awaiting_key && self.ask(now),
            };
        };
        self.state = State::Closing {
            on,
            clock: Clock::started(now),
        };
        Action::Close(why)
    }

    fn step_without_codec(&mut self, facts: Facts, now: Instant) -> Action {
        const WAIT: Action = Action::Wait {
            ask_keyframe: false,
        };
        if self.stopping {
            return self.end(Outcome::Stopped);
        }
        // An error on a surface that went is how losing one looks.
        if let Some((on, error)) = self.fault.take() {
            if facts.surface == Some(on) {
                self.failures += 1;
                if self.failures >= MAX_FAILURES {
                    return self.end(Outcome::CodecFailed(error));
                }
                self.reopen_at = Some(now + REOPEN_AFTER);
            }
        }
        let Some(on) = facts.surface else {
            if self.parked.look(now, facts.visible && self.heard) >= PARKED_LIMIT {
                return self.end(Outcome::NoSurface);
            }
            return WAIT;
        };
        self.parked = Clock::default();
        if self.reopen_at.is_some_and(|at| now < at) {
            return WAIT;
        }
        let Some(format) = self.format.clone() else {
            // Before the first unit the sender may not even be connected.
            return Action::Wait {
                ask_keyframe: self.heard && self.ask(now),
            };
        };
        self.reopen_at = None;
        self.picture = None;
        self.state = State::Opening {
            on,
            format: format.clone(),
            clock: Clock::started(now),
        };
        Action::Open { on, format }
    }

    /// [`Action::Open`] is done, or failed with an error.
    pub(crate) fn opened(&mut self, result: Result<(), String>, now: Instant) {
        self.state = match (std::mem::replace(&mut self.state, State::NoCodec), result) {
            (State::Opening { on, format, .. }, Ok(())) => State::Running {
                on,
                format,
                since: now,
            },
            // What is held waits for the next codec.
            (State::Opening { on, .. }, Err(error)) => {
                self.fault = Some((on, error));
                State::NoCodec
            }
            // Given up on already: `step` answers `End`.
            (state, _) => state,
        };
    }

    /// [`Action::Close`] is done.
    pub(crate) fn closed(&mut self) {
        if matches!(self.state, State::Closing { .. }) {
            self.state = State::NoCodec;
        }
    }

    /// A call into the open codec failed. It takes no more, and the next step closes it.
    pub(crate) fn failed(&mut self, error: &dyn Display) {
        if let State::Running { on, .. } = self.state {
            if self.fault.is_none() {
                self.fault = Some((on, error.to_string()));
            }
            self.dropped.failed += self.clear_held();
            self.awaiting_key = true;
        }
    }

    /// What to do with what the codec gave out.
    pub(crate) fn output(&mut self, output: Output, now: Instant) -> Show {
        match output {
            Output::None => Show::Nothing,
            Output::Frame { index, pts_us } => {
                let State::Running { since, .. } = self.state else {
                    return Show::Nothing;
                };
                if now.saturating_duration_since(since) >= FORGIVE_AFTER {
                    self.failures = 0;
                }
                Show::Frame {
                    index,
                    pts_us,
                    render: !self.stopping,
                }
            }
            Output::Format { width, height } => {
                let picture = Some((width, height));
                if self.is_over() || width == 0 || height == 0 || self.picture == picture {
                    return Show::Nothing;
                }
                self.picture = picture;
                Show::Picture { width, height }
            }
        }
    }

    // --- the end --------------------------------------------------------------------------------

    /// The session ends. No unit goes in from now on.
    pub(crate) fn stop(&mut self) {
        self.stopping = true;
        self.held.clear();
    }

    /// Whether the codec thread hangs in opening or closing its codec: the outcome, once.
    pub(crate) fn overdue(&mut self, now: Instant) -> Option<Outcome> {
        let (on, opening, late) = match &mut self.state {
            State::Opening { on, clock, .. } => (*on, true, clock.look(now, true) >= OPEN_LIMIT),
            State::Closing { on, clock } => (*on, false, clock.look(now, true) >= CLOSE_LIMIT),
            _ => return None,
        };
        if !late {
            return None;
        }
        self.state = State::Ended;
        Some(Outcome::CodecStuck { on, opening })
    }

    /// Nobody waits for the codec thread any longer. The outcome, if nobody was told: a codec it
    /// still has is stuck.
    pub(crate) fn abandon(&mut self) -> Option<Outcome> {
        match std::mem::replace(&mut self.state, State::Ended) {
            State::Ended => None,
            State::NoCodec => Some(Outcome::Stopped),
            State::Opening { on, .. } => Some(Outcome::CodecStuck { on, opening: true }),
            State::Running { on, .. } | State::Closing { on, .. } => {
                Some(Outcome::CodecStuck { on, opening: false })
            }
        }
    }

    fn end(&mut self, outcome: Outcome) -> Action {
        self.state = State::Ended;
        Action::End(Some(outcome))
    }
}

/// The codecs of this process that hang, by the target whose surface they still have, and so what
/// a new session may do. The engine keeps one, and changes it while it holds the loop's lock:
/// [`LeftBehind::add`] when a loop says [`Outcome::CodecStuck`], [`LeftBehind::came_back`] when
/// that loop's thread is told `End(None)` after all, once its codec and lease are gone.
#[derive(Debug, Default)]
pub(crate) struct LeftBehind {
    targets: Vec<u64>,
}

/// Why a session gets no codec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// A codec that hangs still has this target's surface.
    SurfaceTaken,
    /// [`MAX_LEFT_BEHIND`] codecs hang.
    TooMany,
}

impl Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Refusal::SurfaceTaken => {
                "the last session's video decoder does not stop and still has the surface"
            }
            Refusal::TooMany => "too many video decoders do not stop; restart the app",
        })
    }
}

impl LeftBehind {
    /// A new session on `target`: its loop, or why there is none.
    pub(crate) fn start(&self, target: u64) -> Result<DecodeLoop, Refusal> {
        if self.targets.contains(&target) {
            return Err(Refusal::SurfaceTaken);
        }
        if self.targets.len() >= MAX_LEFT_BEHIND {
            return Err(Refusal::TooMany);
        }
        Ok(DecodeLoop::new())
    }

    /// This surface's codec hangs.
    pub(crate) fn add(&mut self, on: SurfaceId) {
        if !self.targets.contains(&on.target) {
            self.targets.push(on.target);
        }
    }

    /// It let go of the surface after all.
    pub(crate) fn came_back(&mut self, on: SurfaceId) {
        self.targets.retain(|target| *target != on.target);
    }
}

#[cfg(test)]
mod tests;
