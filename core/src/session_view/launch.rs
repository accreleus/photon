//! The launch presentation's pure leaves, launch-following state machine, held card/toast owner,
//! and pre-absorption press/queued-launch state (U7, U9): what a launch asks core for
//! ([`LaunchChoice`]), the placeholder session shown from Play until core publishes one
//! ([`pending_session`]), whether core has answered a launch with its end ([`launch_answered`]),
//! the toast or failure card an ended launch shows ([`ending`], [`Ending`], [`HeldCard`],
//! [`ShownToast`]), the toast for a Play the shell refused itself ([`play_refused_toast`]), the
//! display name of an app in the library ([`app_name`]), the launch-following state machine
//! ([`Follow`], [`FollowState`], [`FollowPress`], [`FollowUpdate`], [`CancelPlan`]), the
//! pre-absorption press and queued-launch bookkeeping ([`Press`], [`QueuedPress`],
//! [`PendingLaunches`]), and the owner that coordinates the followed launch with any held card,
//! shown toast, shell-refused toast, and represented problem ([`Launches`], [`LoadingUpdate`],
//! [`Exit`], [`CardBack`], [`TakeBack`], [`ToastDismiss`], [`ToastActionPlan`]). Pure, GPUI-free
//! and unit-tested (`launch_tests.rs`).

use std::cell::Cell;

use uuid::Uuid;

use super::lifecycle::{rejoin_expired, Resume, CARD_ARM_MS};
use super::loader::{self, Failure, Loader, LoaderView, Toast, ToastAction, ToastVariant};
use super::CardKind;
use crate::player::{
    ActiveSession, AuthenticationState, LaunchProgress, LibraryState, PlaybackPhase, PlayerAction,
    PlayerCodec, PlayerProblem, PlayerState, ProblemKind,
};

/// What a launch asks core for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchChoice {
    /// No profile: the server starts its own pick (`PlayerAction::Launch { profile_id: None }`).
    ServerDefault,
    /// Ultra-low latency (PyroWave) with this profile: `pyrowave: true` and no codec
    /// (`PlayerAction::LaunchPyroWave`, amendment 58).
    PyroWave { profile_id: String },
    /// This profile, and this codec when one was chosen. A risky row with a codec goes as core's
    /// manual envelope (`LaunchManual`: the server's verdict is a warning there), a clean one as
    /// `LaunchWithCodec`, one with no codec as `Launch { profile_id }`.
    Profile {
        profile_id: String,
        codec: Option<PlayerCodec>,
        risky: bool,
    },
}

impl LaunchChoice {
    /// core's action for this choice. `microphone`: negotiate a microphone channel (U12: when
    /// this device can capture; the session starts with it off).
    pub fn action(&self, app_id: Uuid, microphone: bool) -> PlayerAction {
        match self {
            LaunchChoice::PyroWave { profile_id } => PlayerAction::LaunchPyroWave {
                app_id,
                profile_id: Some(profile_id.clone()),
                microphone,
            },
            LaunchChoice::ServerDefault => PlayerAction::Launch {
                app_id,
                profile_id: None,
                microphone,
            },
            LaunchChoice::Profile {
                profile_id,
                codec: None,
                ..
            } => PlayerAction::Launch {
                app_id,
                profile_id: Some(profile_id.clone()),
                microphone,
            },
            LaunchChoice::Profile {
                profile_id,
                codec: Some(codec),
                risky: true,
            } => PlayerAction::LaunchManual {
                app_id,
                profile_id: profile_id.clone(),
                microphone,
                codec: Some(codec.clone()),
            },
            LaunchChoice::Profile {
                profile_id,
                codec: Some(codec),
                risky: false,
            } => PlayerAction::LaunchWithCodec {
                app_id,
                profile_id: profile_id.clone(),
                microphone,
                codec: codec.clone(),
            },
        }
    }
}

/// A failure card held on screen until the person leaves it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldCard {
    pub app_id: Uuid,
    pub session_id: Option<Uuid>,
    pub failure: Failure,
    pub details_open: bool,
    pub choice: LaunchChoice,
    /// Copy details said "Copied" until then (the model's clock).
    pub copied_until: Option<u64>,
    /// Its actions take no press before then (the model's clock): a card that appears mid-game
    /// must not take the Return, Space or pad A the player was still holding for the game
    /// ([`super::lifecycle::CARD_ARM_MS`]).
    pub armed_at_ms: u64,
}

/// A toast over the frame: an info toast until its time is up, an error until the person
/// dismisses it (its close, Escape, B) or what it says is resolved (core's problem goes, another
/// launch starts, a sign-out).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownToast {
    pub toast: Toast,
    /// When an info toast goes; `None` for one that stays.
    pub until_ms: Option<u64>,
    pub details_open: bool,
    /// The launch it refused, for Try again.
    pub app_id: Uuid,
    pub choice: LaunchChoice,
    /// The running session a refusal named (`home_in_use`, the quota), for Go to your session.
    pub session_id: Option<Uuid>,
}

/// How a launch that ended without a cancel shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ending {
    Toast(ShownToast),
    Card(HeldCard),
}

/// The app's display name from `state`'s library, or `"the game"` when the library is not ready
/// or does not contain `app_id`.
pub fn app_name(state: &PlayerState, app_id: Uuid) -> String {
    match &state.library {
        LibraryState::Ready { items, .. } => items
            .iter()
            .find(|item| item.id == app_id)
            .map(|item| item.name.clone()),
        _ => None,
    }
    .unwrap_or_else(|| "the game".to_owned())
}

/// The session a launch shows before core has published one for it: launching, nothing reached.
pub fn pending_session(app_id: Uuid) -> ActiveSession {
    ActiveSession {
        id: None,
        app_id,
        phase: PlaybackPhase::Launching,
        server_state: None,
        stream: None,
        state_detail: None,
        reconnect_attempt: 0,
        next_attempt_at_ms: None,
        recovery: Default::default(),
        microphone: false,
        stream_health: Default::default(),
        background_media_active: false,
        audio_output: None,
        microphone_available: true,
        progress: LaunchProgress::default(),
        decoded_codec: None,
        transport_fallback: None,
        swap_target: None,
        started_at_unix_ms: None,
    }
}

/// Whether a launch or resume of `app_id` is over: core has finished its action, and no live
/// session came of it (`stale` was the session on record at the press).
///
/// Its action is known by its place in the queue: `sent_before` actions that start a session had
/// been sent when it was pressed, `finished` of them are done by this state
/// (`Player::starts_finished`), and core runs them in order. Until its own is done, no session and
/// no problem in the state says anything about it. Read straight off the published state, so it
/// holds before a refresh takes it in.
pub fn launch_answered(
    app_id: Uuid,
    sent_before: u64,
    stale: Option<&ActiveSession>,
    state: &PlayerState,
    finished: u64,
) -> bool {
    finished > sent_before
        && !state.session.as_ref().is_some_and(|session| {
            !of_earlier_start(session, sent_before)
                && stale.is_none_or(|stale| stale.progress.launch != session.progress.launch)
                && session.app_id == app_id
                && !session.phase.is_terminal()
        })
}

/// `session` came of a start sent before the press, one the press's snapshot may not show yet.
fn of_earlier_start(session: &ActiveSession, sent_before: u64) -> bool {
    (1..=sent_before).contains(&session.progress.start)
}

/// The toast for a refusal, the card for a failure, nothing for a plain stop. `rejoin`: the
/// session was being rejoined, or was a resume that never played, so a failure that is not a
/// takeover or a lost host is a session that could not be rejoined (U9).
pub fn ending(
    state: &PlayerState,
    app_id: Uuid,
    session_id: Option<Uuid>,
    choice: &LaunchChoice,
    rejoin: bool,
) -> Option<Ending> {
    let problem = state.problem.as_ref()?;
    let phase = state.session.as_ref().map(|session| session.phase);
    let name = app_name(state, app_id);
    if loader::is_refusal(problem, phase) || problem.kind == ProblemKind::Compatibility {
        return Some(Ending::Toast(ShownToast {
            toast: loader::launch_toast(problem, &name),
            until_ms: None,
            details_open: false,
            app_id,
            choice: choice.clone(),
            session_id: problem.session_id,
        }));
    }
    let detail = || Some(problem.message.clone()).filter(|m| !m.trim().is_empty());
    let mut failure = match loader::failure_card(problem) {
        Some(failure) if rejoin && failure.kind == CardKind::Failure => rejoin_expired(detail()),
        Some(failure) => failure,
        // A resume core refused outright (the session is no longer offered): its card, not a
        // loader that goes with nothing said.
        None if rejoin => rejoin_expired(detail()),
        None => return None,
    };
    // The could-not-rejoin card says why too, when it was the codec and not the network.
    if failure.kind == CardKind::RejoinExpired {
        if let Some(cause) = loader::codec_cause(problem) {
            failure.message = format!("{cause} {}", failure.message);
        }
    }
    if let Some(note) = super::connection::failure_note(state) {
        failure.message = format!("{} {note}", failure.message);
    }
    // The Details (code, detail, log tail, Copy) start closed, however short the log.
    Some(Ending::Card(HeldCard {
        app_id,
        session_id,
        failure,
        details_open: false,
        choice: choice.clone(),
        copied_until: None,
        armed_at_ms: 0,
    }))
}

/// The toast for a tile's Play the shell refused itself (a launch already out, no runtime):
/// stays until it is dismissed.
pub fn play_refused_toast(app_name: &str, why: &str) -> Toast {
    let mut chars = why.chars();
    let body = match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    };
    Toast {
        variant: ToastVariant::Danger,
        title: format!("{app_name} didn't start"),
        body,
        action: None,
        detail: None,
    }
}

// --- the launch-following state machine ----------------------------------------------------------

/// Where a followed launch is in its lifecycle ([`Follow`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowState {
    /// Followed from the press, before core has published a session for this launch.
    Pending,
    /// A non-terminal session of this launch has been seen; the loader observes it.
    Bound,
    /// The loader revealed the stream at `at` (monotonic ms); its stage fades for `handoff_ms`.
    Revealed { at: u64 },
    /// The handoff's fade is over.
    HandoffOver,
    /// Cancelled (or ended / backgrounded): the loader is gone, waiting for the session to end.
    /// `bound` records whether a session of this launch has been seen.
    Cancelled { bound: bool },
    /// The followed launch has ended (`cancelled` records whether it ended after a cancel).
    Ended { cancelled: bool },
}

/// What one observation of a followed launch ([`Follow::observe`]) reports back to the shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FollowUpdate {
    /// Whether what the loader or handoff shows changed (or the launch ended).
    pub changed: bool,
    /// Whether the followed launch ended on this observation.
    pub ended: bool,
}

/// What cancelling a followed launch ([`Follow::cancel`]) asks the shell to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelPlan<O> {
    /// `true` for a Continue playing / resume (detach only, leaving the session running on the
    /// server); `false` for a launch (cancel in flight and stop).
    pub detach_only: bool,
    /// Where the launch was pressed, returned to the shell for navigation and focus.
    pub origin: O,
}

/// Inputs to start following a launch from a Play / Continue press ([`Follow::from_press`]).
#[derive(Debug, Clone)]
pub struct FollowPress<O> {
    pub app_id: Uuid,
    pub choice: LaunchChoice,
    /// A Continue playing (core's `ReattachTo`) or background rejoin (`RejoinTo`), not a fresh
    /// launch: a failure before it plays is a session that could not be rejoined (U9), and
    /// cancelling it only detaches.
    pub resume: bool,
    /// Opaque shell origin payload (route and focus targets), returned on [`Follow::cancel`].
    pub origin: O,
    /// How many actions that start a session had been sent before this one ([`launch_answered`]).
    pub sent_before: u64,
    /// The session the snapshot held at the press (an earlier launch's): never this launch's.
    pub stale: Option<ActiveSession>,
    /// When the loader's clock started (the first frame that drew the press, else `now_ms`).
    pub started_ms: u64,
    /// Current monotonic time (ms) at absorption.
    pub now_ms: u64,
    /// Deterministic seed for the loader's getting-ready phrases.
    pub seed: u64,
    /// How long the loader's stage fades over the first frames after reveal.
    pub handoff_ms: u64,
}

/// The launch being followed, from Play (or an already-running session) through the loader,
/// handoff fade, optional cancel, and end. `O` is an opaque origin payload owned by the shell
/// and returned by [`Follow::cancel`].
#[derive(Debug, Clone)]
pub struct Follow<O> {
    app_id: Uuid,
    session_id: Option<Uuid>,
    loader: Loader,
    choice: LaunchChoice,
    resume: bool,
    origin: Option<O>,
    sent_before: u64,
    stale: Option<ActiveSession>,
    handoff_ms: u64,
    state: FollowState,
    view: Option<LoaderView>,
}

impl<O> Follow<O> {
    /// Follow a launch absorbed from a press, starting in [`FollowState::Pending`]. When
    /// `initial_app_name` is `Some`, observes the pending placeholder session at `press.now_ms`
    /// so the loader view is populated immediately.
    pub fn from_press(press: FollowPress<O>, initial_app_name: Option<&str>) -> Self {
        let mut loader = Loader::new(press.started_ms, press.seed);
        let view = initial_app_name
            .map(|name| loader.observe(&pending_session(press.app_id), name, press.now_ms));
        Self {
            app_id: press.app_id,
            session_id: None,
            loader,
            choice: press.choice,
            resume: press.resume,
            origin: Some(press.origin),
            sent_before: press.sent_before,
            stale: press.stale,
            handoff_ms: press.handoff_ms,
            state: FollowState::Pending,
            view,
        }
    }

    /// Follow a session nobody pressed Play for (e.g. a debug launch or a session found running),
    /// starting in [`FollowState::Bound`] with no view until the first [`Self::observe`].
    pub fn from_session(
        session: &ActiveSession,
        finished: u64,
        origin: O,
        now_ms: u64,
        seed: u64,
        handoff_ms: u64,
    ) -> Self {
        Self {
            app_id: session.app_id,
            session_id: session.id,
            loader: Loader::new(now_ms, seed),
            choice: LaunchChoice::ServerDefault,
            resume: false,
            origin: Some(origin),
            sent_before: finished.saturating_sub(1),
            stale: None,
            handoff_ms,
            state: FollowState::Bound,
            view: None,
        }
    }

    pub fn app_id(&self) -> Uuid {
        self.app_id
    }

    pub fn session_id(&self) -> Option<Uuid> {
        self.session_id
    }

    pub fn choice(&self) -> &LaunchChoice {
        &self.choice
    }

    /// Whether this launch is a Continue playing / background rejoin (`ReattachTo` / `RejoinTo`).
    pub fn is_resume(&self) -> bool {
        self.resume
    }

    pub fn state(&self) -> FollowState {
        self.state
    }

    /// What the loader showed at the last observation (`None` once revealed, cancelled, or ended).
    pub fn view(&self) -> Option<&LoaderView> {
        self.view.as_ref()
    }

    /// When each loader step was first seen done, as milliseconds after Play.
    pub fn step_times(&self) -> [Option<u64>; loader::STEP_COUNT] {
        self.loader.step_times()
    }

    /// Followed from the press, not cancelled, and not yet bound to a published session.
    pub fn is_pending(&self) -> bool {
        self.state == FollowState::Pending
    }

    /// A non-terminal session of this launch has been seen (including a cancelled launch that was
    /// bound before or after the cancel).
    pub fn is_bound(&self) -> bool {
        matches!(
            self.state,
            FollowState::Bound
                | FollowState::Revealed { .. }
                | FollowState::HandoffOver
                | FollowState::Cancelled { bound: true }
        )
    }

    /// Cancel was pressed (or the session was ended / detached in the background).
    pub fn is_cancelled(&self) -> bool {
        matches!(
            self.state,
            FollowState::Cancelled { .. } | FollowState::Ended { cancelled: true }
        )
    }

    /// The followed launch has reached its end.
    pub fn is_ended(&self) -> bool {
        matches!(self.state, FollowState::Ended { .. })
    }

    /// The loader is on screen (a view is held and not revealed).
    pub fn loader_up(&self) -> bool {
        self.view.as_ref().is_some_and(|view| !view.revealed)
    }

    /// The handoff's fade is under way: the loader has revealed the stream and `handoff_ms` has
    /// not yet elapsed.
    pub fn handoff_active(&self) -> bool {
        matches!(self.state, FollowState::Revealed { .. })
    }

    /// Still covered by the launch loader (not cancelled, not ended, and not yet revealed): what
    /// holds the host's stream audio.
    pub fn covers_launch(&self) -> bool {
        !self.is_cancelled() && !self.is_ended() && !self.loader.revealed()
    }

    /// Whether `state`'s session is this launch's: core has finished its action, and the session is
    /// of this app, not the launch the press saw, and the same one once one was seen.
    pub fn owns<'a>(&self, state: &'a PlayerState, finished: u64) -> Option<&'a ActiveSession> {
        let session = state.session.as_ref()?;
        // Core numbers its launches (`LaunchProgress::launch`): a session of the launch the press
        // saw is never this one's, even when it ended the same way.
        let fresh = finished > self.sent_before
            && !of_earlier_start(session, self.sent_before)
            && self
                .stale
                .as_ref()
                .is_none_or(|stale| stale.progress.launch != session.progress.launch);
        let same = session.app_id == self.app_id
            && match (self.session_id, session.id) {
                (Some(old), Some(new)) => old == new,
                _ => true,
            };
        ((self.is_bound() || fresh) && same).then_some(session)
    }

    /// Whether this launch is over ([`launch_answered`]), whether or not an observation has taken
    /// that in.
    pub fn answered(&self, state: &PlayerState, finished: u64) -> bool {
        launch_answered(
            self.app_id,
            self.sent_before,
            self.stale.as_ref(),
            state,
            finished,
        )
    }

    /// Follow `state`, with `finished` session starts done, at monotonic time `now_ms` (`app_name` for the
    /// loader's copy).
    pub fn observe(
        &mut self,
        state: &PlayerState,
        finished: u64,
        app_name: &str,
        now_ms: u64,
    ) -> FollowUpdate {
        if matches!(self.state, FollowState::Ended { .. }) {
            return FollowUpdate::default();
        }
        let cancelled = matches!(self.state, FollowState::Cancelled { .. });
        let mut changed = false;
        match self.owns(state, finished).cloned() {
            Some(session) if !session.phase.is_terminal() => {
                self.session_id = session.id.or(self.session_id);
                if cancelled {
                    self.state = FollowState::Cancelled { bound: true };
                    return FollowUpdate::default();
                }
                if self.state == FollowState::Pending {
                    self.state = FollowState::Bound;
                }
                let view = Some(self.loader.observe(&session, app_name, now_ms))
                    .filter(|view| !view.revealed);
                if self.view != view {
                    self.view = view;
                    changed = true;
                }
                // The handoff: stamped once, at the refresh that revealed the stream; the screen
                // changes again when its fade is over.
                if self.loader.revealed() {
                    let at = match self.state {
                        FollowState::Revealed { at } => Some(at),
                        FollowState::HandoffOver => None,
                        _ => {
                            self.state = FollowState::Revealed { at: now_ms };
                            Some(now_ms)
                        }
                    };
                    if let Some(at) = at {
                        if now_ms.saturating_sub(at) >= self.handoff_ms {
                            self.state = FollowState::HandoffOver;
                            changed = true;
                        }
                    }
                }
                FollowUpdate {
                    changed,
                    ended: false,
                }
            }
            Some(_) => {
                self.state = FollowState::Ended { cancelled };
                self.view = None;
                FollowUpdate {
                    changed: true,
                    ended: true,
                }
            }
            // This launch's own session went away without a terminal state (the player let it go),
            // or the launch was answered with a problem and no session at all.
            None if self.is_bound() || self.answered(state, finished) => {
                self.state = FollowState::Ended { cancelled };
                self.view = None;
                FollowUpdate {
                    changed: true,
                    ended: true,
                }
            }
            // Not published yet: the loader runs on its clock from the press.
            None => {
                if !cancelled {
                    let view = Some(self.loader.observe(
                        &pending_session(self.app_id),
                        app_name,
                        now_ms,
                    ))
                    .filter(|view| !view.revealed);
                    if self.view != view {
                        self.view = view;
                        changed = true;
                    }
                }
                FollowUpdate {
                    changed,
                    ended: false,
                }
            }
        }
    }

    /// The stall's "Keep waiting": one more full budget on both stall clocks, and clear the stall
    /// from the held view immediately (including resetting any stalled rail step to active).
    /// Returns whether a stall with Keep waiting was active.
    pub fn keep_waiting(&mut self) -> bool {
        let Some(view) = self.view.as_mut().filter(|view| view.can_keep_waiting) else {
            return false;
        };
        self.loader.keep_waiting();
        view.stall = None;
        view.can_keep_waiting = false;
        view.details_open = false;
        for state in &mut view.rail {
            if *state == loader::StepState::Stalled {
                *state = loader::StepState::Active;
            }
        }
        true
    }

    /// The stall's Details: open or close the explanation under its sentence. Returns whether
    /// there was a stall to explain.
    pub fn toggle_details(&mut self) -> bool {
        let Some(view) = self.view.as_mut().filter(|view| view.stall.is_some()) else {
            return false;
        };
        view.details_open = self.loader.toggle_details();
        true
    }

    /// Cancel the launch while the loader is up: drops the view, moves to
    /// [`FollowState::Cancelled`], and returns the [`CancelPlan`] (detach vs stop and the origin
    /// payload). Returns `None` if already cancelled, ended, or past the loader handoff.
    pub fn cancel(&mut self) -> Option<CancelPlan<O>> {
        if self.is_cancelled() || self.is_ended() || self.view.is_none() {
            return None;
        }
        self.state = FollowState::Cancelled {
            bound: self.is_bound(),
        };
        self.view = None;
        let origin = self.origin.take().expect("origin present until cancelled");
        Some(CancelPlan {
            detach_only: self.resume,
            origin,
        })
    }

    /// Mark the followed launch as winding down without returning its origin: used when ending a
    /// live session (`End session`) or detaching in the background, when the loader may already
    /// have handed off. Returns whether the launch transitioned into [`FollowState::Cancelled`].
    pub fn mark_cancelled(&mut self) -> bool {
        if self.is_cancelled() || self.is_ended() {
            return false;
        }
        self.state = FollowState::Cancelled {
            bound: self.is_bound(),
        };
        self.view = None;
        true
    }
}

// --- the pre-absorption press and queued-launch bookkeeping -------------------------------------

/// A launch or resume the launch guard let go, as the press left it: the app, the choice, its place
/// among the session starts sent, the session the snapshot held, when the model first drew its
/// loader, and whether it is a Continue playing / rejoin of a live session.
#[derive(Debug, Clone)]
pub struct Press {
    app_id: Uuid,
    choice: LaunchChoice,
    /// How many actions that start a session had been sent before it ([`launch_answered`]).
    sent_before: u64,
    stale: Option<ActiveSession>,
    /// When the model first drew this press's loader (monotonic ms): the loader built when the
    /// press is absorbed starts from the same moment, so its timeline does not restart.
    shown_ms: Cell<Option<u64>>,
    /// A Continue playing / rejoin (`ReattachTo` / `RejoinTo`) of this live session, not a launch.
    resume: Option<Uuid>,
}

impl Press {
    /// Record a Play press from the snapshot at press time.
    pub fn launch(
        app_id: Uuid,
        choice: LaunchChoice,
        sent_before: u64,
        state: &PlayerState,
    ) -> Self {
        Self {
            app_id,
            choice,
            sent_before,
            stale: state.session.clone(),
            shown_ms: Cell::new(None),
            resume: None,
        }
    }

    /// Record a Continue playing / rejoin press from the snapshot at press time.
    pub fn resume(session_id: Uuid, app_id: Uuid, sent_before: u64, state: &PlayerState) -> Self {
        Self {
            app_id,
            choice: LaunchChoice::ServerDefault,
            sent_before,
            stale: state.session.clone(),
            shown_ms: Cell::new(None),
            resume: Some(session_id),
        }
    }

    /// Whether this press is a Continue playing / background rejoin (`ReattachTo` / `RejoinTo`)
    /// rather than a fresh launch.
    pub fn is_resume(&self) -> bool {
        self.resume.is_some()
    }

    /// What a press not yet absorbed shows: its loader with `seed` and the start time stamped on
    /// the first draw (`shown_ms`), observed at `now_ms`.
    pub fn loader_view(&self, state: &PlayerState, now_ms: u64, seed: u64) -> LoaderView {
        let started = match self.shown_ms.get() {
            Some(at) => at,
            None => {
                self.shown_ms.set(Some(now_ms));
                now_ms
            }
        };
        Loader::new(started, seed).observe(
            &pending_session(self.app_id),
            &app_name(state, self.app_id),
            now_ms,
        )
    }

    /// Whether core has already answered this press with an ending (a refusal toast or failure
    /// card) before a refresh has absorbed it.
    pub fn ending(&self, state: &PlayerState, finished: u64) -> Option<Ending> {
        let answered = launch_answered(
            self.app_id,
            self.sent_before,
            self.stale.as_ref(),
            state,
            finished,
        );
        let rejoin = self.resume.is_some();
        answered
            .then(|| ending(state, self.app_id, self.resume, &self.choice, rejoin))
            .flatten()
    }

    /// Convert this press into [`FollowPress`] for [`Launches::follow_press`], carrying forward
    /// its first-draw start time (`shown_ms`, or `now_ms` if never drawn before absorb).
    pub(crate) fn into_follow_press<O>(
        self,
        origin: O,
        now_ms: u64,
        seed: u64,
        handoff_ms: u64,
    ) -> FollowPress<O> {
        FollowPress {
            app_id: self.app_id,
            choice: self.choice,
            resume: self.resume.is_some(),
            origin,
            sent_before: self.sent_before,
            stale: self.stale,
            started_ms: self.shown_ms.get().unwrap_or(now_ms),
            now_ms,
            seed,
            handoff_ms,
        }
    }
}

/// A Play pressed while a cancelled or ended session was still winding down, waiting to be sent
/// once that session has gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedPress {
    pub app_id: Uuid,
    pub choice: LaunchChoice,
}

/// Pre-absorption press and queued-launch bookkeeping that sits beside [`Launches`] behind the
/// shell's interior-mutable live state: owns the unabsorbed [`Press`], any [`QueuedPress`] waiting
/// for a cancelled/ended session to wind down, and the `winding_down` flag.
#[derive(Debug, Clone, Default)]
pub struct PendingLaunches {
    press: Option<Press>,
    queued: Option<QueuedPress>,
    winding_down: bool,
}

impl PendingLaunches {
    pub fn press(&self) -> Option<&Press> {
        self.press.as_ref()
    }

    pub fn has_press(&self) -> bool {
        self.press.is_some()
    }

    pub fn queued(&self) -> Option<&QueuedPress> {
        self.queued.as_ref()
    }

    pub fn is_winding_down(&self) -> bool {
        self.winding_down
    }

    /// Forget any unabsorbed press, queued launch, and wind-down state (on sign-out or server
    /// switch).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Record a Play press that passed the launch guard and return the [`PlayerAction`] for the
    /// shell to dispatch.
    pub fn press_launch(
        &mut self,
        app_id: Uuid,
        choice: LaunchChoice,
        microphone: bool,
        sent_before: u64,
        state: &PlayerState,
    ) -> PlayerAction {
        let action = choice.action(app_id, microphone);
        self.press = Some(Press::launch(app_id, choice, sent_before, state));
        action
    }

    /// Record a Continue playing / rejoin press that passed the launch guard and return the
    /// [`PlayerAction`]s for the shell to dispatch (`DiscoverSessions`, then `how.action`).
    pub fn press_resume(
        &mut self,
        session_id: Uuid,
        app_id: Uuid,
        how: Resume,
        sent_before: u64,
        state: &PlayerState,
    ) -> [PlayerAction; 2] {
        // Whatever was winding down is no longer followed, so nothing would say that it had gone.
        self.winding_down = false;
        self.press = Some(Press::resume(session_id, app_id, sent_before, state));
        [PlayerAction::DiscoverSessions, how.action(session_id)]
    }

    /// Queue a Play pressed while a cancelled/ended session is still winding down. Returns `true`
    /// if queued (`winding_down` was set), `false` otherwise.
    pub fn queue_if_winding_down(&mut self, app_id: Uuid, choice: LaunchChoice) -> bool {
        if !self.winding_down {
            return false;
        }
        self.queued = Some(QueuedPress { app_id, choice });
        true
    }

    /// Take the unabsorbed [`Press`] (for absorption into [`Launches`] or when a pending toast or
    /// card is held before the refresh).
    pub fn take_press(&mut self) -> Option<Press> {
        self.press.take()
    }

    /// Mark that a cancelled or ended session is winding down (so a Play pressed before core
    /// publishes it gone queues instead of being refused).
    pub fn begin_wind_down(&mut self) {
        self.winding_down = true;
    }

    /// Clear the wind-down flag once [`LoadingUpdate::wound_down`] reports the cancelled session
    /// has gone.
    pub fn wound_down(&mut self) {
        self.winding_down = false;
    }

    /// Drop a queued launch waiting for a winding-down session to end, returning its `app_id`.
    /// Leaves `winding_down` intact so any subsequent Play still waits for the earlier session.
    pub fn cancel_queued(&mut self) -> Option<Uuid> {
        self.queued.take().map(|queued| queued.app_id)
    }

    /// Take the queued launch once the cancelled/ended session has finished winding down (`None`
    /// while still winding down or when nothing is queued).
    pub fn take_ready_queued(&mut self) -> Option<QueuedPress> {
        if self.winding_down {
            return None;
        }
        self.queued.take()
    }
}

// --- the held card, toast and launch owner -------------------------------------------------------

/// What one refresh of [`Launches::follow`] reports back to the shell.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoadingUpdate {
    /// Whether what the loader, the card, or the toast shows changed.
    pub changed: bool,
    /// The toast or failure card newly held when the followed launch ended.
    pub held: Option<Ending>,
    /// Whether a cancelled launch just finished winding down (a queued Play may go now).
    pub wound_down: bool,
    /// Whether an expired toast's represented problem is still core's problem (dispatch
    /// [`PlayerAction::DismissProblem`]).
    pub dismiss_problem: bool,
}

/// Where leaving a held failure card goes ([`Launches::card_back`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// Return to `app_id`'s game page with Play focused (`Failure`, `RejoinExpired`).
    ReturnToGame(Uuid),
    /// Leave a takeover card: go Home with Continue playing focused (`TakenOver`).
    Home,
    /// Leave a lost-host card: go back to the Library (`HostLost`).
    Library,
}

/// The outcome of leaving a held failure card ([`Launches::card_back`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CardBack {
    /// Where the shell should navigate.
    pub exit: Exit,
    /// Whether the shell should dispatch [`PlayerAction::DismissProblem`].
    pub dismiss_problem: bool,
}

/// An opaque token for a failure card removed by [`Launches::card_retry`] or
/// [`Launches::take_back`], carrying the card and its `represented` problem so
/// [`Launches::restore_card`] puts both back intact if the launch guard refuses. Cannot be
/// constructed outside this module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakenCard {
    card: HeldCard,
    represented: Option<PlayerProblem>,
}

impl TakenCard {
    pub fn app_id(&self) -> Uuid {
        self.card.app_id
    }

    pub fn choice(&self) -> &LaunchChoice {
        &self.card.choice
    }
}

/// The outcome of beginning a take-back from a taken-over card ([`Launches::take_back`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakeBack {
    /// The session to resume via `ReattachTo`.
    pub session_id: Uuid,
    /// The app of that session.
    pub app_id: Uuid,
    /// The card removed, to pass to [`Launches::restore_card`] if the launch guard refuses.
    pub card: TakenCard,
    /// Whether the shell should dispatch [`PlayerAction::DismissProblem`] once the launch guard
    /// accepts the resume.
    pub dismiss_problem: bool,
}

/// What dismissing a toast ([`Launches::toast_dismiss`]) dismissed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToastDismiss {
    /// Whether a held launch toast or a shell-refused Play toast was dismissed.
    pub dismissed: bool,
    /// Whether the shell should dispatch [`PlayerAction::DismissProblem`] (only when a held
    /// launch toast was dismissed and core's problem still matches `represented`).
    pub dismiss_problem: bool,
}

/// An opaque token for a launch-refusal toast removed by [`Launches::toast_action`] (`TryAgain`).
/// Cannot be constructed outside this module; pass back to [`Launches::restore_toast`] if the
/// launch guard refuses the retry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakenToast(ShownToast);

/// What acting on the held toast ([`Launches::toast_action`]) asks the shell to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToastActionPlan {
    /// Try the refused launch again through the launch guard. The toast has been removed while
    /// `represented` is kept: call [`Launches::toast_retry_succeeded`] if the guard accepts it,
    /// or [`Launches::restore_toast`] with `toast` if the guard refuses it.
    TryAgain {
        app_id: Uuid,
        choice: LaunchChoice,
        toast: TakenToast,
    },
    /// Dismissed the toast and go to Home for the running session named by `session_id` (if any).
    OpenSession {
        session_id: Option<Uuid>,
        /// Whether the shell should dispatch [`PlayerAction::DismissProblem`].
        dismiss_problem: bool,
    },
}

/// The launch presentation owner (U7, U9): owns the followed launch, any held failure card, any
/// shown refusal toast, any shell-refused Play toast, the player's problem currently represented
/// by a card or toast, and the per-launch phrase seed counter.
///
/// `O` is the opaque shell origin payload carried through [`Follow`].
#[derive(Debug, Clone)]
pub struct Launches<O> {
    following: Option<Follow<O>>,
    card: Option<HeldCard>,
    toast: Option<ShownToast>,
    /// A tile's Play the shell refused itself (a launch already out, no runtime): said over the
    /// frame until dismissed.
    refused: Option<Toast>,
    /// The player's problem the toast or the card says (the frame's banner does not repeat it);
    /// dismissed in core once the toast goes or the card is left while core still holds it.
    represented: Option<PlayerProblem>,
    /// A loader's phrases differ launch to launch; XORed with the shell's base seed.
    launches: u64,
}

impl<O> Default for Launches<O> {
    fn default() -> Self {
        Self {
            following: None,
            card: None,
            toast: None,
            refused: None,
            represented: None,
            launches: 0,
        }
    }
}

impl<O> Launches<O> {
    pub fn following(&self) -> Option<&Follow<O>> {
        self.following.as_ref()
    }

    pub fn card(&self) -> Option<&HeldCard> {
        self.card.as_ref()
    }

    pub fn toast(&self) -> Option<&ShownToast> {
        self.toast.as_ref()
    }

    pub fn refused(&self) -> Option<&Toast> {
        self.refused.as_ref()
    }

    /// The loader is on screen (a launch followed, not revealed, not cancelled).
    pub fn loader_up(&self) -> bool {
        self.following.as_ref().is_some_and(Follow::loader_up)
    }

    /// The session on screen is being cancelled: the frame shows instead.
    pub fn cancelling(&self, session: &ActiveSession) -> bool {
        self.following.as_ref().is_some_and(|following| {
            following.is_cancelled() && following.app_id() == session.app_id
        })
    }

    /// The session the screen shows: core's session on screen, unless it is being cancelled.
    pub fn session_shown<'a>(&self, state: &'a PlayerState) -> Option<&'a ActiveSession> {
        state
            .session_on_screen()
            .filter(|session| !self.cancelling(session))
    }

    /// The handoff's fade is under way for `app_id`'s session.
    pub fn handoff_shown(&self, app_id: Uuid) -> bool {
        self.following
            .as_ref()
            .is_some_and(|following| following.app_id() == app_id && following.handoff_active())
    }

    /// Still covered by the launch loader (holds the host's stream audio).
    pub fn covers_launch(&self) -> bool {
        self.following.as_ref().is_some_and(Follow::covers_launch)
    }

    /// The followed launch's loader view when it is for `app_id`.
    pub fn loader_view_for(&self, app_id: Uuid) -> Option<&LoaderView> {
        self.following
            .as_ref()
            .filter(|following| following.app_id() == app_id)
            .and_then(Follow::view)
    }

    /// The loader's step times for the followed launch (ms after Play).
    pub fn loader_steps(&self) -> Option<(Uuid, [Option<u64>; loader::STEP_COUNT])> {
        let following = self.following.as_ref()?;
        Some((following.app_id(), following.step_times()))
    }

    /// Whether the frame's banner should leave out `problem` because a toast or card represents it.
    pub fn problem_represented(&self, problem: &PlayerProblem) -> bool {
        self.represented.as_ref() == Some(problem)
    }

    /// The seed the next launch's loader takes (its phrases differ launch to launch).
    pub fn next_loader_seed(&self, base_seed: u64) -> u64 {
        base_seed ^ (self.launches + 1)
    }

    /// The held card's details text, as Copy details puts them on the clipboard.
    pub fn failure_details(&self, state: &PlayerState) -> Option<String> {
        let card = self.card.as_ref()?;
        let name = app_name(state, card.app_id);
        let id = card.session_id.map(|id| id.to_string());
        Some(card.failure.details_text(&name, id.as_deref()))
    }

    /// What the followed launch's end shows before the next [`Self::follow`] takes it in.
    pub fn following_ending(
        &self,
        state: &PlayerState,
        finished: u64,
        rejoin_failed: impl FnOnce(Option<Uuid>, bool) -> bool,
    ) -> Option<Ending> {
        let following = self.following.as_ref().filter(|following| {
            !following.is_cancelled()
                && (following.is_bound() || following.answered(state, finished))
        })?;
        let ended = state
            .session
            .as_ref()
            .is_none_or(|session| session.phase.is_terminal());
        let rejoin = rejoin_failed(following.session_id(), following.is_resume());
        ended
            .then(|| {
                ending(
                    state,
                    following.app_id(),
                    following.session_id(),
                    following.choice(),
                    rejoin,
                )
            })
            .flatten()
    }

    /// What an unabsorbed press or followed launch's end shows before the next refresh takes it
    /// in: the screen never draws the frame (and its banner) for the one refresh between a session
    /// failing and its card or toast being held.
    pub fn ending_now(
        &self,
        pending: &PendingLaunches,
        state: &PlayerState,
        finished: u64,
        rejoin_failed: impl FnOnce(Option<Uuid>, bool) -> bool,
    ) -> Option<Ending> {
        if !matches!(state.authentication, AuthenticationState::SignedIn { .. }) {
            return None;
        }
        if let Some(press) = pending.press() {
            return press.ending(state, finished);
        }
        self.following_ending(state, finished, rejoin_failed)
    }

    /// The failure card to show: held, or about to be; never once signed out.
    pub fn card_shown(
        &self,
        pending: &PendingLaunches,
        state: &PlayerState,
        finished: u64,
        rejoin_failed: impl FnOnce(Option<Uuid>, bool) -> bool,
    ) -> Option<HeldCard> {
        if !matches!(state.authentication, AuthenticationState::SignedIn { .. }) {
            return None;
        }
        self.card.clone().or_else(|| {
            match self.ending_now(pending, state, finished, rejoin_failed) {
                Some(Ending::Card(card)) => Some(card),
                _ => None,
            }
        })
    }

    /// The loader for an unabsorbed press whose session core has already published for `app_id`:
    /// stamps `shown_ms` on first draw and uses [`Self::next_loader_seed`] so the view matches
    /// after [`Self::absorb`].
    pub fn press_loader_for(
        &self,
        pending: &PendingLaunches,
        state: &PlayerState,
        app_id: Uuid,
        now_ms: u64,
        base_seed: u64,
    ) -> Option<LoaderView> {
        let press = pending.press().filter(|press| press.app_id == app_id)?;
        Some(press.loader_view(state, now_ms, self.next_loader_seed(base_seed)))
    }

    /// The launch shown before core has published a session for it (a followed pending launch, a
    /// press queued behind a winding-down session, or an unabsorbed press): its app and loader
    /// view.
    pub fn pending_loader(
        &self,
        pending: &PendingLaunches,
        state: &PlayerState,
        finished: u64,
        now_ms: u64,
        base_seed: u64,
        rejoin_failed: impl FnOnce(Option<Uuid>, bool) -> bool,
    ) -> Option<(Uuid, LoaderView)> {
        if !matches!(state.authentication, AuthenticationState::SignedIn { .. })
            || self.session_shown(state).is_some()
        {
            return None;
        }
        if let Some(following) = self
            .following
            .as_ref()
            .filter(|following| following.is_pending())
        {
            // Answered meanwhile: its toast or card shows instead.
            if self
                .ending_now(pending, state, finished, rejoin_failed)
                .is_some()
            {
                return None;
            }
            return following
                .view()
                .cloned()
                .map(|view| (following.app_id(), view));
        }
        if let Some(queued) = pending.queued() {
            let view = Loader::new(now_ms, base_seed).observe(
                &pending_session(queued.app_id),
                &app_name(state, queued.app_id),
                now_ms,
            );
            return Some((queued.app_id, view));
        }
        if self
            .ending_now(pending, state, finished, rejoin_failed)
            .is_some()
        {
            return None;
        }
        pending.press().map(|press| {
            let seed = self.next_loader_seed(base_seed);
            (press.app_id, press.loader_view(state, now_ms, seed))
        })
    }

    /// Absorb an unabsorbed [`Press`] into this owner: clears any held card or toast, advances the
    /// launch counter, and starts following it with the same seed and start time the press's
    /// loader drew with.
    pub fn absorb(
        &mut self,
        press: Press,
        state: Option<&PlayerState>,
        origin: O,
        now_ms: u64,
        base_seed: u64,
        handoff_ms: u64,
    ) {
        let seed = self.next_loader_seed(base_seed);
        let initial_name = state.map(|state| app_name(state, press.app_id));
        self.follow_press(
            press.into_follow_press(origin, now_ms, seed, handoff_ms),
            initial_name.as_deref(),
        );
    }

    /// Forget every followed launch, card, toast, refusal toast, and represented problem (on
    /// sign-out or server switch), preserving the launch seed counter.
    pub fn reset(&mut self) {
        let launches = self.launches;
        *self = Self {
            launches,
            ..Self::default()
        };
    }

    /// [`Self::reset`] as the person signs out, except for a launch they have cancelled or a
    /// session they have ended that the player is still winding down: it stays followed to its
    /// end. It hides its session as before ([`Self::cancelling`]), also one the player has not
    /// published yet, and it ends without a card or a toast, whatever the player then says went
    /// wrong. It is one launch from the press to its end, and is not taken up again as a session
    /// found running.
    pub fn reset_at_sign_out(&mut self) {
        let launches = self.launches;
        let winding_down = self.following.take().filter(Follow::is_cancelled);
        *self = Self {
            launches,
            following: winding_down,
            ..Self::default()
        };
    }

    /// Start following a launch absorbed from a press: clears any held card or toast, advances the
    /// launch counter, and stores the new [`Follow`].
    pub fn follow_press(&mut self, press: FollowPress<O>, initial_app_name: Option<&str>) {
        self.card = None;
        self.toast = None;
        self.launches += 1;
        self.following = Some(Follow::from_press(press, initial_app_name));
    }

    /// Record a shell-refused tile Play toast (stays until dismissed or cleared by a successful
    /// tile Play).
    pub fn set_refused(&mut self, app_name: &str, why: &str) {
        self.refused = Some(play_refused_toast(app_name, why));
    }

    /// Clear any shell-refused tile Play toast (after a tile Play succeeds).
    pub fn clear_refused(&mut self) {
        self.refused = None;
    }

    /// Consume `represented` and report whether core's `state.problem` still matches it (meaning
    /// the shell should dispatch [`PlayerAction::DismissProblem`]).
    pub fn take_dismiss_problem(&mut self, state: &PlayerState) -> bool {
        let Some(problem) = self.represented.take() else {
            return false;
        };
        state.problem.as_ref() == Some(&problem)
    }

    /// Hold `toast`: an info toast without an action expires after [`loader::TOAST_MS`]; any
    /// error, warning, or actionable toast stays until dismissed or resolved.
    fn hold_toast(&mut self, mut toast: ShownToast, now_ms: u64) -> ShownToast {
        toast.until_ms = (!toast.toast.stays()).then(|| now_ms.saturating_add(loader::TOAST_MS));
        self.toast = Some(toast.clone());
        toast
    }

    /// Follow the published `state` on every refresh: expire timed or resolved toasts, expire
    /// "Copied" on a held card, adopt an unsolicited live session via [`Follow::from_session`]
    /// (clearing any held card), and observe the followed launch through its end.
    #[allow(clippy::too_many_arguments)]
    pub fn follow(
        &mut self,
        state: &PlayerState,
        finished: u64,
        now_ms: u64,
        base_seed: u64,
        handoff_ms: u64,
        unsolicited_origin: impl FnOnce() -> O,
        rejoin_failed: impl FnOnce(Option<Uuid>, bool) -> bool,
    ) -> LoadingUpdate {
        let mut update = LoadingUpdate::default();
        // An info toast's time is up; one that stays goes once what it says is resolved (core no
        // longer holds the problem it stands for).
        let resolved = self
            .represented
            .as_ref()
            .is_some_and(|problem| state.problem.as_ref() != Some(problem));
        if self.toast.as_ref().is_some_and(|toast| {
            toast.until_ms.is_some_and(|until| until <= now_ms)
                || (toast.until_ms.is_none() && resolved)
        }) {
            self.toast = None;
            update.dismiss_problem = self.take_dismiss_problem(state);
            update.changed = true;
        }
        // Copy details' "Copied" has had its moment.
        if let Some(card) = self.card.as_mut() {
            if card.copied_until.is_some_and(|until| until <= now_ms) {
                card.copied_until = None;
                update.changed = true;
            }
        }
        // A session nobody pressed Play for (the debug launch, a session found running): followed
        // from when it was first seen.
        if self.following.is_none() {
            if let Some(session) = state.session_on_screen() {
                self.launches += 1;
                self.following = Some(Follow::from_session(
                    session,
                    finished,
                    unsolicited_origin(),
                    now_ms,
                    base_seed ^ self.launches,
                    handoff_ms,
                ));
                self.card = None;
                update.changed = true;
            }
        }
        let Some(following) = self.following.as_mut() else {
            return update;
        };
        let name = app_name(state, following.app_id());
        let obs = following.observe(state, finished, &name, now_ms);
        update.changed |= obs.changed;
        if obs.ended {
            let following = self.following.take().expect("followed above");
            if following.is_cancelled() {
                update.wound_down = true;
            } else if let Some(problem) = state.problem.as_ref() {
                self.represented = Some(problem.clone());
                let rejoin = rejoin_failed(following.session_id(), following.is_resume());
                match ending(
                    state,
                    following.app_id(),
                    following.session_id(),
                    following.choice(),
                    rejoin,
                ) {
                    Some(Ending::Toast(toast)) => {
                        let held = self.hold_toast(toast, now_ms);
                        update.held = Some(Ending::Toast(held));
                    }
                    Some(Ending::Card(mut card)) => {
                        card.armed_at_ms = now_ms.saturating_add(CARD_ARM_MS);
                        update.held = Some(Ending::Card(card.clone()));
                        self.card = Some(card);
                    }
                    None => {}
                }
            }
        }
        update
    }

    /// Hold a pending toast (already shown before a refresh took it in): clears `following`,
    /// records `problem` as represented, stamps `until_ms` if timed, and stores the toast.
    /// Returns `false` if a toast was already held.
    pub fn hold_pending_toast(
        &mut self,
        toast: ShownToast,
        problem: Option<PlayerProblem>,
        now_ms: u64,
    ) -> bool {
        if self.toast.is_some() {
            return false;
        }
        self.following = None;
        self.represented = problem;
        self.hold_toast(toast, now_ms);
        true
    }

    /// Hold a pending failure card (already shown before a refresh took it in): clears
    /// `following`, records `problem` as represented, arms the card at `now_ms + CARD_ARM_MS`,
    /// and stores it. Returns `false` if a card was already held.
    pub fn hold_pending_card(
        &mut self,
        mut card: HeldCard,
        problem: Option<PlayerProblem>,
        now_ms: u64,
    ) -> bool {
        if self.card.is_some() {
            return false;
        }
        self.following = None;
        self.represented = problem;
        card.armed_at_ms = now_ms.saturating_add(CARD_ARM_MS);
        self.card = Some(card);
        true
    }

    /// Hold the could-not-rejoin card for `session_id` (of `app_id`), armed after [`CARD_ARM_MS`]
    /// with [`LaunchChoice::ServerDefault`]. Returns its [`Failure`] so the shell can focus its
    /// primary control.
    pub fn hold_rejoin_expired(&mut self, session_id: Uuid, app_id: Uuid, now_ms: u64) -> Failure {
        let failure = rejoin_expired(None);
        self.card = Some(HeldCard {
            app_id,
            session_id: Some(session_id),
            failure: failure.clone(),
            details_open: false,
            choice: LaunchChoice::ServerDefault,
            copied_until: None,
            armed_at_ms: now_ms.saturating_add(CARD_ARM_MS),
        });
        failure
    }

    // --- launch & loader actions -----------------------------------------------------------------

    /// Cancel the followed launch while its loader is up.
    pub fn cancel(&mut self) -> Option<(Uuid, CancelPlan<O>)> {
        self.following.as_mut().and_then(|following| {
            let app_id = following.app_id();
            following.cancel().map(|plan| (app_id, plan))
        })
    }

    /// Mark the followed launch as winding down when the person presses End session while
    /// `shown_app` is on screen. Returns `true` when the followed launch matched `shown_app` and
    /// transitioned into [`FollowState::Cancelled`].
    pub fn end_session(&mut self, shown_app: Option<Uuid>) -> bool {
        self.following.as_mut().is_some_and(|following| {
            Some(following.app_id()) == shown_app && following.mark_cancelled()
        })
    }

    /// Mark the followed launch as winding down when the app goes to the background with a
    /// running session.
    pub fn leave_running(&mut self) -> bool {
        self.following.as_mut().is_some_and(Follow::mark_cancelled)
    }

    /// The stall's Keep waiting: one more full budget.
    pub fn loader_keep_waiting(&mut self) -> bool {
        self.following.as_mut().is_some_and(Follow::keep_waiting)
    }

    /// The stall's Details toggle.
    pub fn loader_toggle_details(&mut self) -> bool {
        self.following.as_mut().is_some_and(Follow::toggle_details)
    }

    // --- card actions ----------------------------------------------------------------------------

    /// Whether the held card takes a press of its actions at `now_ms` (not during its first
    /// [`CARD_ARM_MS`]).
    pub fn card_armed(&self, now_ms: u64) -> Result<(), &'static str> {
        match &self.card {
            Some(card) if now_ms < card.armed_at_ms => {
                Err("the card has just appeared and takes no press yet")
            }
            _ => Ok(()),
        }
    }

    /// Leave the held failure card: removes it, consumes `represented`, and returns where to
    /// navigate and whether to dispatch [`PlayerAction::DismissProblem`].
    pub fn card_back(&mut self, state: Option<&PlayerState>) -> Option<CardBack> {
        let card = self.card.take()?;
        let dismiss_problem = state.is_some_and(|state| self.take_dismiss_problem(state));
        let exit = match card.failure.kind {
            CardKind::TakenOver => Exit::Home,
            CardKind::HostLost => Exit::Library,
            CardKind::Failure | CardKind::RejoinExpired => Exit::ReturnToGame(card.app_id),
        };
        Some(CardBack {
            exit,
            dismiss_problem,
        })
    }

    /// Begin retrying the held failure card: checks that a retryable card is held, removes it and
    /// `represented` into a [`TakenCard`], and returns the token so the shell can run the launch
    /// guard (calling [`Self::restore_card`] if the guard refuses, which restores both the card
    /// and `represented`).
    pub fn card_retry(&mut self) -> Result<TakenCard, &'static str> {
        let card = self.card.as_ref().ok_or("no failure card")?;
        if !card.failure.retryable {
            return Err("this failure cannot be retried");
        }
        let card = self.card.take().expect("checked above");
        let represented = self.represented.take();
        Ok(TakenCard { card, represented })
    }

    /// Begin taking back a taken-over session: validates the held card, moves it and `represented`
    /// into [`TakeBack::card`], and reports whether `state.problem` matched `represented` so the
    /// shell can dispatch [`PlayerAction::DismissProblem`] once the launch guard accepts (or call
    /// [`Self::restore_card`] if the guard refuses, restoring both the card and `represented`).
    pub fn take_back(&mut self, state: Option<&PlayerState>) -> Result<TakeBack, &'static str> {
        let card = self.card.as_ref().ok_or("no card")?;
        if card.failure.kind != CardKind::TakenOver {
            return Err("only a taken-over session can be taken back");
        }
        let session_id = card.session_id.ok_or("the card names no session")?;
        let card = self.card.take().expect("checked above");
        let represented = self.represented.take();
        let dismiss_problem = state.is_some_and(|state| {
            represented
                .as_ref()
                .is_some_and(|problem| state.problem.as_ref() == Some(problem))
        });
        Ok(TakeBack {
            session_id,
            app_id: card.app_id,
            card: TakenCard { card, represented },
            dismiss_problem,
        })
    }

    /// Put a failure card and its represented problem back after the launch guard refused a retry
    /// or take-back.
    pub fn restore_card(&mut self, taken: TakenCard) {
        self.card = Some(taken.card);
        self.represented = taken.represented;
    }

    /// Copy the held card's details text at `now_ms`, marking the card "Copied" until
    /// `now_ms + COPIED_MS`. Returns `None` when no card is held.
    pub fn copy_card_details(&mut self, state: &PlayerState, now_ms: u64) -> Option<String> {
        let text = self.failure_details(state)?;
        if let Some(card) = self.card.as_mut() {
            card.copied_until = Some(now_ms.saturating_add(loader::COPIED_MS));
        }
        Some(text)
    }

    /// Open or close the held card's Details. Returns whether a card was held.
    pub fn card_toggle_details(&mut self) -> bool {
        let Some(card) = self.card.as_mut() else {
            return false;
        };
        card.details_open = !card.details_open;
        true
    }

    // --- toast actions ---------------------------------------------------------------------------

    /// Dismiss the held launch toast (consuming `represented` and reporting whether core's
    /// problem still matches), or else any shell-refused Play toast.
    pub fn toast_dismiss(&mut self, state: Option<&PlayerState>) -> ToastDismiss {
        if self.toast.take().is_some() {
            let dismiss_problem = state.is_some_and(|state| self.take_dismiss_problem(state));
            return ToastDismiss {
                dismissed: true,
                dismiss_problem,
            };
        }
        if self.refused.take().is_some() {
            return ToastDismiss {
                dismissed: true,
                dismiss_problem: false,
            };
        }
        ToastDismiss {
            dismissed: false,
            dismiss_problem: false,
        }
    }

    /// Open or close the held toast's Details. Returns whether a toast with details was held.
    pub fn toast_toggle_details(&mut self) -> bool {
        match self.toast.as_mut() {
            Some(toast) if toast.toast.detail.is_some() => {
                toast.details_open = !toast.details_open;
                true
            }
            _ => false,
        }
    }

    /// Act on the held toast's single action (`Try again` or `Go to your session`).
    pub fn toast_action(
        &mut self,
        state: Option<&PlayerState>,
    ) -> Result<ToastActionPlan, &'static str> {
        let action = self
            .toast
            .as_ref()
            .ok_or("no toast")?
            .toast
            .action
            .ok_or("this refusal has no action")?;
        let toast = self.toast.take().expect("checked above");
        match action {
            ToastAction::TryAgain => Ok(ToastActionPlan::TryAgain {
                app_id: toast.app_id,
                choice: toast.choice.clone(),
                toast: TakenToast(toast),
            }),
            ToastAction::OpenSession => {
                let dismiss_problem = state.is_some_and(|state| self.take_dismiss_problem(state));
                Ok(ToastActionPlan::OpenSession {
                    session_id: toast.session_id,
                    dismiss_problem,
                })
            }
        }
    }

    /// Clear `represented` after a `TryAgain` toast action was accepted by the launch guard.
    pub fn toast_retry_succeeded(&mut self) {
        self.represented = None;
    }

    /// Put a toast back after the launch guard refused its `TryAgain` action.
    pub fn restore_toast(&mut self, toast: TakenToast) {
        self.toast = Some(toast.0);
    }
}

#[cfg(test)]
#[path = "launch_tests.rs"]
mod tests;
