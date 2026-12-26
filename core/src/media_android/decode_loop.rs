//! The decoder's states: what happens to a unit that arrives while there is no surface, no free
//! input buffer or no keyframe yet, when a codec is opened, replaced and given up, and how a
//! session that cannot show its picture ends. [`DecodeLoop`] is given the time and answers with
//! what to do; it has no thread, no lock and no codec.
//!
//! # For the engine
//!
//! [`decoder`](super::decoder) is the only caller, and one lock of its own holds the loop. **No call
//! into the codec is made with it held**, so a codec that hangs keeps nobody but its own thread, and
//! everybody else can say so. Four callers take the lock, each for a moment:
//!
//! - **The streaming thread** calls [`DecodeLoop::offer`] for every unit. The unit is held or dropped;
//!   it never gets to the codec from here. The thread sends the keyframe request when told to, and
//!   wakes the codec thread when a unit was [`Fed::Held`]. [`Unit::pts_us`] comes from
//!   `PtsLedger::stamp`: which frame pays for which keyframe is told by timestamps that rise, and the
//!   stream's own may not.
//! - **The codec thread** repeats [`DecodeLoop::step`] and does what the [`Action`] says. After `Wait`
//!   it gives a frame that came out to [`DecodeLoop::output`], and takes the next unit with
//!   [`DecodeLoop::take`]: the codec gets it with the lock free, and what became of it goes to
//!   [`DecodeLoop::queued`]. A frame always goes back to its codec, shown or not, whatever has happened
//!   meanwhile. Any other call that fails goes to [`DecodeLoop::failed`]. `Open` is answered with
//!   [`DecodeLoop::opened`], and `Close` with [`DecodeLoop::closed`] once the codec is deleted and a
//!   lease that is not current any more is dropped. After `End` it lets go of everything, then calls
//!   [`DecodeLoop::let_go`]; a codec may still be open then (`End` after [`DecodeLoop::overdue`] or
//!   [`DecodeLoop::abandon`]). With a codec open it must step again within [`OPEN_LIMIT`], whatever it
//!   does in between: a thread blocked for longer is reported as [`Outcome::CodecStuck`], and the
//!   session is over even if it then goes on.
//! - **The engine's statistics tick** (each second) calls [`DecodeLoop::overdue`], since a codec
//!   thread that hangs inside the NDK cannot say so itself. Whoever sends a keyframe request that this
//!   loop did not ask for calls [`DecodeLoop::asked`].
//! - **Teardown** calls [`DecodeLoop::stop`], and [`DecodeLoop::abandon`] if the thread has not
//!   ended when its own wait is over.
//!
//! **What is held is bounded.** The thread takes a unit as soon as it is woken, so the hold is empty
//! but for moments. While the codec has no free input buffer, [`HELD_UNITS`] may wait. While it is not
//! open yet, has not caught up, or the thread is busy, [`HOLD_TIME`] and [`HOLD_BYTES`] bound them. One
//! more, and all are dropped until the next keyframe.
//!
//! ```text
//!  no codec --Open--> opening --opened--> running --Close--> closing --closed--> no codec
//!     |                  |                   |                  |
//!     | stop, 3 errors,  | too long          | a call too long  | too long
//!     v no surface or    v                   v                  v
//!  Outcome  picture                     CodecStuck
//! ```
//!
//! **Every loop ends with one [`Outcome`], told once**, by whichever call sees it first. All but
//! `Stopped` are failures with words; the engine fails or rebuilds the session on them.
//!
//! **A keyframe is awaited** after the start, a new codec, an error, a lost unit, a hold given up
//! and a lost surface: units are dropped until a sync point, and the sender is asked at most every
//! [`KEYFRAME_EVERY`]. The host must answer with a real one (IDR, or IRAP): one that only ever
//! refreshes its picture step by step (intra refresh) never starts a decoder here.
//!
//! **A picture is owed** from each of those moments until a frame from that keyframe or later is
//! shown. Feeding a keyframe is not enough: some decoders keep a frame until the next unit comes,
//! and a host with a static screen sends no next unit. So while a picture is owed on a visible
//! surface, `step` goes on asking (from the codec thread: `offer` is not called when nothing
//! arrives), and after [`PICTURE_LIMIT`] with no frame at all the session ends as
//! [`Outcome::NoPicture`].
//!
//! **That limit comes after the connection's own recovery.** `telemetry::VideoWatch` restarts ICE
//! when units arrive undecoded for about 6 s, or when nothing is heard for 15 s; before the first
//! frame the engine does at 4 s (`STARTUP_VIDEO_RESTART_AFTER`) and at 12 s; policy's watch (#213)
//! reconnects at 20 s. All of those begin before 25 s, and while one is in flight
//! ([`Facts::recovering`]) the clock stands still. It goes on from where it stood: only a shown
//! picture sets it back, so recoveries that come again and again cannot put the end off for ever. A
//! path repaired at 20 s has 5 s left, with a keyframe asked for every half second. Policy's second
//! step, new peer connections 20 s later, is not waited for: the outcome lets the engine rebuild
//! sooner.
//!
//! **A decoder that goes mute** is told from a static screen by what it took, not by the time that
//! passes. Every decoder may keep a few frames until more units come, so a screen that stands still
//! for an hour with frames kept is healthy. But no stream lets a decoder keep more than
//! [`MAX_KEPT`]: once it has taken more units than that since its last frame, one is due, whether
//! more come or not, and [`MUTE_LIMIT`] later the session ends as [`Outcome::CodecFailed`]. The
//! time before that does not count, for at a low frame rate it is long. A codec that has no room
//! for a unit is as mute, if for [`MUTE_LIMIT`] it takes none and gives nothing. Units dropped
//! before the codec had them say nothing about it.
//!
//! So a dead decoder ends the session 10 s after its 17th unit: 10.3 s at 60 units a second. At the
//! start, or after a loss, a static screen sends only the keyframes `step` asks for, two a second,
//! and it takes 18.5 s from the codec's opening. In mid-stream at one unit in two seconds it takes
//! 44 s, with the last picture still there. These clocks run on through a recovery, for units that
//! arrive prove the path. What else would end or repair such a session, and would blame the
//! connection:
//!
//! - After the first frame, `VideoWatch` asks for an ICE restart 6 s into the stall and every 5 s
//!   from there. Three attempts are the budget, so its ladder ends after 21 s if each completes at
//!   once, and later if not.
//! - Before the first frame, the engine asks for one 4 s after signaling opened
//!   (`STARTUP_VIDEO_RESTART_AFTER`), and at 12, 24 and 36 s
//!   (`CandidateConfig::first_frame_timeout`). The ladder ends at 36 s if each completes at once,
//!   and at 43 s if none does (8 s for each attempt, 5 s and 10 s of back-off).
//! - Policy gives the first frame 20 s from the connection (`LaunchPolicy::decode`). That is the
//!   close one: on a static screen, a dead decoder that was also slow to open is reported by policy
//!   first, as a launch without a picture.
//!
//! **A unit that does not fit** into the decoder's input buffer is the stream's doing and not the
//! decoder's. It is dropped, and decoding goes on at the next keyframe, which is asked for. If those
//! are too large as well for [`TOO_LARGE_LIMIT`], the session ends as [`Outcome::TooLarge`]. This clock
//! runs on through a recovery too, for it goes only from one such unit to the next, and it ends before
//! the 21 s of `VideoWatch`, which sees no frames and would blame the connection.
//!
//! **Parked** ([`Phase::Parked`]) and **opening** ([`Phase::Opening`]) are no stalls, so
//! `VideoWatch` skips its keyframe rung in both. Both have ends of their own, before its ICE
//! restart: [`PARKED_LIMIT`] with the window visible is [`Outcome::NoSurface`], [`OPEN_LIMIT`] is
//! [`Outcome::CodecStuck`]. A hidden window waits for as long as it likes.
//!
//! **A codec that hangs** ends its session as [`Outcome::CodecStuck`] and keeps its surface. The
//! engine keeps one [`LeftBehind`] for the process, and it is the only way to a new loop: a
//! session on another surface gets a new codec, one on the same surface a [`Refusal`] with its
//! words. (A rebind to such a target finds no surface there and ends as `NoSurface`.)
//!
//! What a shown frame closes in the statistics is not decided here; the shared copy is #314.

use std::collections::VecDeque;
use std::fmt::{self, Display};

use super::access_unit::{AccessUnit, Picture, StreamFormat};
use crate::timing::{Duration, Instant};

/// Units held for a free input buffer (50 ms at 60 fps). One more and the hold is given up: all of
/// it dropped, a keyframe asked for.
pub(crate) const HELD_UNITS: usize = 3;

/// How long units are held for a codec that is not open yet, and again until it has caught up.
pub(crate) const HOLD_TIME: Duration = Duration::from_millis(500);

/// The most bytes held for a codec that is not open yet or a thread that is busy, behind the keyframe
/// that the hold starts with: that one is held whatever its size.
pub(crate) const HOLD_BYTES: usize = 8 * 1024 * 1024;

/// The least time between two keyframe requests.
pub(crate) const KEYFRAME_EVERY: Duration = Duration::from_millis(500);

/// How long there may be video and a visible window, but no surface.
pub(crate) const PARKED_LIMIT: Duration = Duration::from_secs(5);

/// How long a picture may be owed on a visible surface with no frame coming out. After every
/// recovery the connection has (the module docs).
pub(crate) const PICTURE_LIMIT: Duration = Duration::from_secs(25);

/// How long the open codec may owe a frame it cannot keep, or have no room for a unit: the
/// decoder's fault, and told before the connection's recoveries run out (the module docs).
pub(crate) const MUTE_LIMIT: Duration = Duration::from_secs(10);

/// How long keyframes may be too large for the decoder, one after another.
pub(crate) const TOO_LARGE_LIMIT: Duration = Duration::from_secs(10);

/// The most that one of them adds to that time, instead of [`MAX_GAP`]: a host may take longer than a
/// second for each. With more than this between two, the connection may well be at fault.
pub(crate) const TOO_LARGE_GAP: Duration = Duration::from_secs(3);

/// The most frames a decoder may keep back: H.264 and H.265 both bound its picture buffer at 16.
pub(crate) const MAX_KEPT: u32 = 16;

/// How long a codec may take to open, or the codec thread between two steps while it is open.
pub(crate) const OPEN_LIMIT: Duration = Duration::from_secs(3);

/// How long a codec may take to stop: the engine's own bound on a teardown.
pub(crate) const CLOSE_LIMIT: Duration = Duration::from_secs(2);

/// The most time one look at a clock adds to it: a process that was frozen in between has not
/// waited. The engine's tick looks once a second.
pub(crate) const MAX_GAP: Duration = Duration::from_secs(1);

// A freeze alone never reaches a limit.
const _: () = assert!(
    MAX_GAP.as_millis() < CLOSE_LIMIT.as_millis()
        && MAX_GAP.as_millis() < OPEN_LIMIT.as_millis()
        && MAX_GAP.as_millis() < MUTE_LIMIT.as_millis()
        && TOO_LARGE_GAP.as_millis() < TOO_LARGE_LIMIT.as_millis()
        && MAX_GAP.as_millis() < PARKED_LIMIT.as_millis()
        && MAX_GAP.as_millis() < PICTURE_LIMIT.as_millis()
);

/// Errors of the codec, one after another, that end the session.
pub(crate) const MAX_FAILURES: u32 = 3;

/// The wait before a codec is opened again after an error (another app may be letting go of it).
pub(crate) const REOPEN_AFTER: Duration = Duration::from_millis(500);

/// A codec that still gives out frames this long after it was opened has made up for the errors
/// before it.
pub(crate) const FORGIVE_AFTER: Duration = Duration::from_secs(5);

/// Codecs left behind in one process before it opens no more.
pub(crate) const MAX_LEFT_BEHIND: usize = 3;

/// What became of a unit that was given to the decoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Queued {
    /// It has it.
    Taken,
    /// The unit does not fit into an input buffer, which has `space` bytes. It never will.
    TooLarge { space: usize },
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
    /// The window is on the screen, the picture belongs in it, and the system takes frames from the
    /// surface. It must be false whenever nothing does: the output then fills up, a healthy codec
    /// gives no frame and soon has no room for a unit, and that would count against it. False too
    /// for a session that has nowhere to show (the harness).
    pub(crate) visible: bool,
    /// The engine is repairing the connection: an ICE restart is in flight, or the signaling
    /// socket is being replaced.
    pub(crate) recovering: bool,
}

/// A unit offered.
#[derive(Debug)]
pub(crate) struct Unit<'a> {
    pub(crate) data: &'a [u8],
    pub(crate) pts_us: i64,
    pub(crate) read: AccessUnit,
    /// Something was lost right before it (the pipeline's `DISCONT` flag).
    pub(crate) discont: bool,
}

/// What became of a unit offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fed {
    /// Held, in order, until the codec thread takes it.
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
    /// The session ends; the next step says how.
    Ending,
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
    /// The codec failed [`MAX_FAILURES`] times (the last error), or went mute.
    CodecFailed(String),
    /// A picture was owed for [`PICTURE_LIMIT`]. `keyframe_came`: the host did its part, and the
    /// decoder made nothing of it or did not even take it.
    NoPicture { keyframe_came: bool },
    /// The same, and one of the units, of `unit` bytes, was more than the decoder takes at once: it is
    /// the stream that this decoder cannot be given. After [`TOO_LARGE_LIMIT`] if they keep coming.
    TooLarge { unit: usize, space: usize },
    /// The codec hangs in its own code, and keeps this surface.
    CodecStuck { on: SurfaceId, opening: bool },
}

impl Outcome {
    /// Whether the decoder is to blame, as far as can be told, so that another one is worth a try. Not
    /// for a stream that does not fit into it, a host that sends no keyframe or a missing surface.
    pub(crate) fn blames_decoder(&self) -> bool {
        match self {
            Outcome::CodecFailed(_)
            | Outcome::CodecStuck { .. }
            | Outcome::NoPicture {
                keyframe_came: true,
            } => true,
            Outcome::Stopped
            | Outcome::NoSurface
            | Outcome::TooLarge { .. }
            | Outcome::NoPicture {
                keyframe_came: false,
            } => false,
        }
    }

    /// Whether it is this device that could not show the video, and the network has no part in it: what
    /// the person is told to look at. That it is the decoder is not exact for a missing surface or for
    /// pictures that do not fit, but the connection would be the wrong place to look. A keyframe that
    /// never came is not this device's: the host did not send it, or it was lost on the way.
    pub(crate) fn is_this_device(&self) -> bool {
        match self {
            Outcome::CodecFailed(_)
            | Outcome::CodecStuck { .. }
            | Outcome::NoPicture {
                keyframe_came: true,
            }
            | Outcome::TooLarge { .. }
            | Outcome::NoSurface => true,
            // Nobody is told of the first one.
            Outcome::Stopped
            | Outcome::NoPicture {
                keyframe_came: false,
            } => false,
        }
    }
}

impl Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Outcome::Stopped => f.write_str("video decoding stopped"),
            Outcome::NoSurface => f.write_str("the window has no surface to show the video on"),
            Outcome::NoPicture {
                keyframe_came: false,
            } => f.write_str("the host sent no keyframe to start the video with"),
            Outcome::NoPicture {
                keyframe_came: true,
            } => f.write_str("the video decoder gives no picture"),
            Outcome::TooLarge { unit, space } => write!(
                f,
                "the video's pictures are too large for the decoder: one has {unit} bytes, and it \
                 takes {space} at once"
            ),
            Outcome::CodecFailed(error) => write!(f, "the video decoder failed: {error}"),
            Outcome::CodecStuck { opening: true, .. } => {
                f.write_str("the video decoder does not start")
            }
            Outcome::CodecStuck { opening: false, .. } => {
                f.write_str("the video decoder does not answer")
            }
        }
    }
}

/// What a decoder gives out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Output {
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
    /// A codec is on its way: units are held. Not a stall either.
    Opening,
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
    /// The hold was given up: the decoder fell behind, a unit was lost, or a keyframe overtook it.
    pub(crate) overflow: u64,
    /// Leading pictures of a keyframe decoding started at.
    pub(crate) leading: u64,
    /// The codec failed.
    pub(crate) failed: u64,
    /// It did not fit into the decoder's input buffer.
    pub(crate) too_large: u64,
}

/// A unit waiting for the decoder, or on its way into it.
#[derive(Debug)]
pub(crate) struct HeldUnit {
    pub(crate) data: Vec<u8>,
    pub(crate) pts_us: i64,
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
        self.look_within(MAX_GAP, now, runs)
    }

    /// The same, for a clock that is looked at less often: `gap` is the most that one look adds.
    fn look_within(&mut self, gap: Duration, now: Instant, runs: bool) -> Duration {
        if let (Some(last), true) = (self.last, runs) {
            self.spent += now.saturating_duration_since(last).min(gap);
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
        /// Since the codec thread's last step.
        clock: Clock,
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
    /// Likewise.
    visible: bool,
    /// At the newest sync point.
    format: Option<StreamFormat>,
    awaiting_key: bool,
    /// Decoding started at an open keyframe: its leading pictures cannot be decoded.
    skip_leading: bool,
    /// Starts with a sync point, or follows on from what the open codec was fed.
    held: VecDeque<HeldUnit>,
    /// When the hold's [`HOLD_TIME`] began.
    held_since: Option<Instant>,
    /// What was held for a codec being opened is not all in it yet.
    backlog: bool,
    /// The open codec had no free input buffer when the thread last looked.
    full: bool,
    asked_at: Option<Instant>,
    /// No frame shown yet from the keyframe that ends, or ended, the last wait.
    owed: bool,
    /// That keyframe's timestamp and when the codec got it.
    owed_from: Option<(i64, Instant)>,
    /// A keyframe arrived for the codec, or for the one on its way, since the picture is owed.
    keyframe_came: bool,
    /// The last unit that was too large, and the space there was, while a picture is owed.
    oversize: Option<(usize, usize)>,
    /// From one such unit to the next, since the last picture.
    oversized: Clock,
    /// Runs while a picture is owed and could be shown, since the last frame.
    starved: Clock,
    /// Units the open codec took since its last frame.
    unanswered: u32,
    /// Runs while they are more than it may keep.
    mute: Clock,
    /// From one refusal of the open codec to the next, since it last took a unit or gave a frame.
    refusing: Clock,
    /// A unit has arrived: there is video to show.
    heard: bool,
    /// How the session ends, once its codec is closed.
    ending: Option<Outcome>,
    /// Runs while there is video, a visible window and no surface.
    parked: Clock,
    /// The codec's last error and its surface, until a step has judged it.
    fault: Option<(SurfaceId, String)>,
    failures: u32,
    reopen_at: Option<Instant>,
    picture: Option<(u32, u32)>,
    dropped: Dropped,
    /// The surface this loop has among the [`LeftBehind`].
    left: Option<SurfaceId>,
}

impl DecodeLoop {
    /// Through [`LeftBehind::start`].
    fn new() -> Self {
        DecodeLoop {
            state: State::NoCodec,
            surface: None,
            visible: false,
            format: None,
            awaiting_key: true,
            skip_leading: false,
            held: VecDeque::new(),
            held_since: None,
            backlog: false,
            full: false,
            asked_at: None,
            owed: true,
            owed_from: None,
            keyframe_came: false,
            oversize: None,
            oversized: Clock::default(),
            starved: Clock::default(),
            unanswered: 0,
            mute: Clock::default(),
            refusing: Clock::default(),
            heard: false,
            ending: None,
            parked: Clock::default(),
            fault: None,
            failures: 0,
            reopen_at: None,
            picture: None,
            dropped: Dropped::default(),
            left: None,
        }
    }

    pub(crate) fn phase(&self) -> Phase {
        if self.is_over() {
            Phase::Ended
        } else if self.surface.is_none() {
            Phase::Parked
        } else if !self.feeds() && !self.lacks_format() {
            Phase::Opening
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
        self.ending.is_some() || matches!(self.state, State::Ended)
    }

    // --- units in -------------------------------------------------------------------------------

    /// A unit arrived.
    pub(crate) fn offer(&mut self, unit: Unit<'_>, now: Instant) -> Fed {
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
            read: AccessUnit { picture, start },
            discont,
        } = unit;
        let key = start.is_some();
        let mut follows_on = !self.awaiting_key && !discont;
        if start.is_some() {
            let flowed = self.flows();
            self.format = start;
            // The decoder can go on here at once, so what waits for it is left out. What only waits for
            // the thread is not.
            if !(flowed && self.flows() && self.has_room(data.len(), now)) {
                let overtaken = self.clear_held();
                self.dropped.overflow += overtaken;
                follows_on &= overtaken == 0 && self.feeds();
            }
        }
        if self.surface.is_none() {
            self.dropped.parked += 1;
            return DROPPED;
        }
        if discont {
            self.dropped.overflow += self.clear_held();
            self.resync();
        }
        if self.awaiting_key && !key {
            self.dropped.awaiting_key += 1;
            return Fed::Dropped {
                ask_keyframe: self.ask(now),
            };
        }
        self.awaiting_key = false;
        match picture {
            Picture::Key => self.skip_leading = false,
            Picture::OpenKey => self.skip_leading = !follows_on,
            Picture::Leading if self.skip_leading => {
                self.dropped.leading += 1;
                return DROPPED;
            }
            Picture::Leading | Picture::Other => {}
        }
        self.keyframe_came |= key && self.owed;
        if !self.has_room(data.len(), now) {
            self.dropped.overflow += self.clear_held() + 1;
            self.resync();
            return Fed::Dropped {
                ask_keyframe: self.ask(now),
            };
        }
        self.held_since.get_or_insert(now);
        self.held.push_back(HeldUnit {
            data: data.to_vec(),
            pts_us,
            key,
        });
        Fed::Held
    }

    /// Whether units go through the hold into the open codec as they come.
    fn flows(&self) -> bool {
        self.feeds() && !self.full && !self.backlog
    }

    /// Whether the hold takes another unit of `bytes`.
    fn has_room(&self, bytes: usize, now: Instant) -> bool {
        let Some(since) = self.held_since else {
            return true;
        };
        if self.feeds() && self.full && !self.backlog {
            return self.held.len() < HELD_UNITS;
        }
        let first = usize::from(self.held.front().is_some_and(|unit| unit.key));
        let behind = self.held.iter().skip(first);
        let behind: usize = behind.map(|unit| unit.data.len()).sum();
        now.saturating_duration_since(since) < HOLD_TIME && behind + bytes <= HOLD_BYTES
    }

    /// The codec has this unit. The first one it gets while a picture is owed is a sync point, unless
    /// the picture is owed for a loss since the unit was taken: its frame does not show what was lost.
    fn took(&mut self, unit: &HeldUnit, now: Instant) {
        self.unanswered = self.unanswered.saturating_add(1);
        self.refusing = Clock::default();
        if self.owed && self.owed_from.is_none() && unit.key && !self.awaiting_key {
            self.owed_from = Some((unit.pts_us, now));
        }
    }

    /// A unit is larger than an input buffer. No fault of the codec's, which has room: it goes on with
    /// a keyframe, which may well be smaller. What is held follows on from the lost unit.
    fn does_not_fit(&mut self, unit: usize, space: usize, now: Instant) {
        let visible = self.visible;
        self.oversized.look_within(TOO_LARGE_GAP, now, visible);
        self.refusing = Clock::default();
        self.oversize = Some((unit, space));
        self.dropped.too_large += 1;
        self.dropped.overflow += self.clear_held();
        self.resync();
    }

    /// Nothing goes in until a sync point, and nobody sees the picture until it is out.
    fn resync(&mut self) {
        self.awaiting_key = true;
        self.owe();
    }

    fn owe(&mut self) {
        self.owed = true;
        self.owed_from = None;
    }

    /// The next unit for the open codec, which has a free input buffer if `room`. The caller gives it
    /// to the codec with no lock held, and says what became of it ([`DecodeLoop::queued`]) before it
    /// takes another.
    pub(crate) fn take(&mut self, room: bool, now: Instant) -> Option<HeldUnit> {
        if room && std::mem::take(&mut self.full) {
            // What waited for the codec, however long, now waits for this thread alone.
            self.held_since = self.held_since.and(Some(now));
        }
        if !self.feeds() || self.held.is_empty() {
            return None;
        }
        if !room {
            self.full = true;
            self.refusing.look(now, self.visible);
            return None;
        }
        let unit = self.held.pop_front();
        if self.held.is_empty() {
            self.clear_held();
        }
        unit
    }

    /// What became of the unit that was taken.
    pub(crate) fn queued(
        &mut self,
        unit: &HeldUnit,
        result: Result<Queued, impl Display>,
        now: Instant,
    ) {
        if self.is_over() {
            return;
        }
        match result {
            Ok(Queued::Taken) => self.took(unit, now),
            Ok(Queued::TooLarge { space }) => self.does_not_fit(unit.data.len(), space, now),
            Err(error) => {
                self.dropped.failed += 1;
                self.failed(&error);
            }
        }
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
        self.held_since = None;
        self.backlog = false;
        held
    }

    /// No codec can be opened before the first sync point.
    fn lacks_format(&self) -> bool {
        self.format.is_none() && matches!(self.state, State::NoCodec)
    }

    /// The sender was asked for a keyframe by somebody else, or on this loop's word.
    pub(crate) fn asked(&mut self, now: Instant) {
        self.asked_at = self.asked_at.max(Some(now));
    }

    /// Whether to send a keyframe request now. Not while a codec is on its way: the answer would
    /// overflow the hold before the codec takes anything. `step` asks once it is open.
    fn ask(&mut self, now: Instant) -> bool {
        // With no format yet, the answer is what tells it.
        let answer_has_a_place = self.feeds() || self.lacks_format();
        let due = self
            .asked_at
            .is_none_or(|at| now.saturating_duration_since(at) >= KEYFRAME_EVERY);
        let ask = answer_has_a_place && due;
        if ask {
            self.asked(now);
        }
        ask
    }

    // --- the codec thread -----------------------------------------------------------------------

    /// When [`DecodeLoop::step`] has something to do though nothing happens until then: open a codec
    /// again, or repeat a keyframe request. The limits are not in it, which are seconds long.
    pub(crate) fn due(&self) -> Option<Instant> {
        self.surface?;
        if self.reopen_at.is_some() {
            return self.reopen_at;
        }
        let kept = self.owed_from.filter(|_| self.visible).map(|(_, at)| at);
        let asks = self.heard && self.owed && (self.awaiting_key || kept.is_some());
        let since = if self.awaiting_key {
            self.asked_at
        } else {
            self.asked_at.max(kept)
        };
        since.filter(|_| asks).map(|at| at + KEYFRAME_EVERY)
    }

    /// What to do next, now that the thread sees `facts`.
    pub(crate) fn step(&mut self, facts: Facts, now: Instant) -> Action {
        self.surface = facts.surface;
        self.visible = facts.visible;
        let surface_gone = match &self.state {
            State::Running { on, .. } => facts.surface != Some(*on),
            _ => facts.surface.is_none(),
        };
        if surface_gone {
            self.dropped.parked += self.clear_held();
            self.resync();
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
        let why = if self.ending.is_some() {
            Why::Ending
        } else if surface_gone {
            Why::SurfaceGone
        } else if self.fault.is_some() {
            Why::Failed
        } else if !self.feeds() {
            Why::NewFormat
        } else if let Some(outcome) = self
            .goes_mute(facts, now)
            .or_else(|| self.starves(facts, now))
        {
            self.ending = Some(outcome);
            Why::Ending
        } else {
            if let State::Running { clock, .. } = &mut self.state {
                *clock = Clock::started(now);
            }
            let kept = self.owed_from.is_some_and(|(_, fed_at)| {
                facts.visible && now.saturating_duration_since(fed_at) >= KEYFRAME_EVERY
            });
            return Action::Wait {
                ask_keyframe: self.owed && (self.awaiting_key || kept) && self.ask(now),
            };
        };
        self.state = State::Closing {
            on,
            clock: Clock::started(now),
        };
        Action::Close(why)
    }

    /// The end of a session whose decoder is fed and gives nothing.
    fn goes_mute(&mut self, facts: Facts, now: Instant) -> Option<Outcome> {
        let overfull = self.unanswered > MAX_KEPT;
        let mute = self.mute.look(now, overfull && facts.visible);
        if !facts.visible {
            // Every refusal looks at this one; here it only stands still.
            self.refusing.look(now, false);
        }
        (mute.max(self.refusing.spent) >= MUTE_LIMIT)
            .then(|| Outcome::CodecFailed("no picture comes out of it".to_owned()))
    }

    /// The end of a session that could show a picture, and gets none.
    fn starves(&mut self, facts: Facts, now: Instant) -> Option<Outcome> {
        let runs = self.owed && self.heard && facts.visible && !facts.recovering;
        let outcome = match self.oversize {
            Some((unit, space)) => Outcome::TooLarge { unit, space },
            None => Outcome::NoPicture {
                keyframe_came: self.keyframe_came,
            },
        };
        let starved = self.starved.look(now, runs) >= PICTURE_LIMIT;
        (starved || self.oversized.spent >= TOO_LARGE_LIMIT).then_some(outcome)
    }

    fn step_without_codec(&mut self, facts: Facts, now: Instant) -> Action {
        const WAIT: Action = Action::Wait {
            ask_keyframe: false,
        };
        if let Some(outcome) = self.ending.take() {
            return self.end(outcome);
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
        if let Some(outcome) = self.starves(facts, now) {
            return self.end(outcome);
        }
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
        self.owe();
        self.state = State::Opening {
            on,
            format: format.clone(),
            clock: Clock::started(now),
        };
        Action::Open { on, format }
    }

    /// [`Action::Open`] is done, or failed with an error.
    pub(crate) fn opened(&mut self, result: Result<(), String>, now: Instant) {
        let (on, format) = match std::mem::replace(&mut self.state, State::NoCodec) {
            State::Opening { on, format, .. } => (on, format),
            // Given up on already: `step` answers `End`.
            state => {
                self.state = state;
                return;
            }
        };
        // What the last codec got, or what was given up while this one opened, is not for it.
        self.keyframe_came = self.holds_key();
        self.full = false;
        self.hears_codec();
        if let Err(error) = result {
            // What is held waits for the next codec.
            self.fault = Some((on, error));
            return;
        }
        if self.held_since.is_some() {
            self.held_since = Some(now);
            self.backlog = true;
        }
        self.state = State::Running {
            on,
            format,
            since: now,
            clock: Clock::started(now),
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
            self.resync();
        }
    }

    /// The codec is new, or gave out a frame: nothing it was fed counts against it.
    fn hears_codec(&mut self) {
        self.unanswered = 0;
        self.mute = Clock::default();
        self.refusing = Clock::default();
    }

    fn holds_key(&self) -> bool {
        self.held.iter().any(|unit| unit.key)
    }

    /// Whether the open codec has units it gave no frame for. It may keep some for good.
    pub(crate) fn owes_frames(&self) -> bool {
        self.feeds() && self.unanswered > 0
    }

    /// What to do with what the codec gave out.
    pub(crate) fn output(&mut self, output: Output, now: Instant) -> Show {
        match output {
            Output::Frame { index, pts_us } => {
                // It goes back to the codec even when nobody waits for it any more.
                let mut render = false;
                if let (State::Running { since, .. }, None) = (&self.state, &self.ending) {
                    render = true;
                    if now.saturating_duration_since(*since) >= FORGIVE_AFTER {
                        self.failures = 0;
                    }
                    self.starved = Clock::default();
                    self.hears_codec();
                    let later = self.owed_from.is_some_and(|(from, _)| pts_us < from);
                    if self.owed_from.is_some() && !later {
                        self.owed = false;
                        self.oversize = None;
                        self.oversized = Clock::default();
                    }
                    // Unless a picture is still owed, from a keyframe the codec has or is about to
                    // get, it did its part with all the host sent.
                    self.keyframe_came = self.owed && (later || self.holds_key());
                }
                Show::Frame {
                    index,
                    pts_us,
                    render,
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

    /// The session ends. No unit goes in from now on. An outcome that nobody was told yet stays.
    pub(crate) fn stop(&mut self) {
        self.ending.get_or_insert(Outcome::Stopped);
        self.clear_held();
    }

    /// Whether the codec thread hangs in its codec: the outcome, once.
    pub(crate) fn overdue(&mut self, left: &mut LeftBehind, now: Instant) -> Option<Outcome> {
        let late = match &mut self.state {
            State::Opening { clock, .. } | State::Running { clock, .. } => {
                clock.look(now, true) >= OPEN_LIMIT
            }
            State::Closing { clock, .. } => clock.look(now, true) >= CLOSE_LIMIT,
            State::NoCodec | State::Ended => false,
        };
        if late {
            self.abandon(left)
        } else {
            None
        }
    }

    /// Nobody waits for the codec thread any longer. The outcome, if nobody was told: a codec it
    /// still has is stuck, and left behind.
    pub(crate) fn abandon(&mut self, left: &mut LeftBehind) -> Option<Outcome> {
        let (on, opening) = match std::mem::replace(&mut self.state, State::Ended) {
            State::Ended => return None,
            State::NoCodec => return Some(self.ending.take().unwrap_or(Outcome::Stopped)),
            State::Opening { on, .. } => (on, true),
            State::Running { on, .. } | State::Closing { on, .. } => (on, false),
        };
        self.left = Some(on);
        left.targets.push(on.target);
        Some(Outcome::CodecStuck { on, opening })
    }

    /// The codec thread has nothing any more: no codec, no lease. The last call it makes; if it was
    /// given up on, its surface is free again.
    pub(crate) fn let_go(&mut self, left: &mut LeftBehind) {
        if let Some(on) = self.left.take() {
            left.targets.retain(|target| *target != on.target);
        }
    }

    fn end(&mut self, outcome: Outcome) -> Action {
        self.state = State::Ended;
        Action::End(Some(outcome))
    }
}

/// The codecs of this process that hang, by the target whose surface they still have, and so what
/// a new session may do. The engine keeps one and passes it to the calls that change it, so that a
/// codec is on the list exactly while its loop has given it up and its thread has not let go.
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
    pub(crate) const fn none() -> Self {
        LeftBehind {
            targets: Vec::new(),
        }
    }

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
}

#[cfg(test)]
mod tests;
