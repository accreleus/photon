//! The launch presentation's pure leaves and launch-following state machine (U7, U9): what a
//! launch asks core for ([`LaunchChoice`]), the placeholder session shown from Play until core
//! publishes one ([`pending_session`]), whether core has answered a launch with its end
//! ([`launch_answered`]), the toast or failure card an ended launch shows ([`ending`], [`Ending`],
//! [`HeldCard`], [`ShownToast`]), the toast for a Play the shell refused itself
//! ([`play_refused_toast`]), the display name of an app in the library ([`app_name`]), and the
//! launch-following state machine ([`Follow`], [`FollowState`], [`FollowPress`], [`FollowUpdate`],
//! [`CancelPlan`]). Pure, GPUI-free and unit-tested (`launch_tests.rs`).

use uuid::Uuid;

use super::lifecycle::rejoin_expired;
use super::loader::{self, Failure, Loader, LoaderView, Toast, ToastVariant};
use super::CardKind;
use crate::player::{
    ActiveSession, LaunchProgress, LibraryState, PlaybackPhase, PlayerAction, PlayerCodec,
    PlayerProblem, PlayerState, ProblemKind,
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
        microphone: false,
        stream_health: Default::default(),
        background_media_active: false,
        audio_output: None,
        microphone_available: true,
        progress: LaunchProgress::default(),
        decoded_codec: None,
        transport_fallback: None,
        swap_target: None,
    }
}

/// Whether core has answered a launch of `app_id` pressed at publish `since` (when `stale` was
/// the session on record) with its end: a terminal session of that launch, or a problem and no
/// session. Read straight off the published state, so it holds before a refresh takes it in.
pub fn launch_answered(
    app_id: Uuid,
    since: u64,
    stale: Option<&ActiveSession>,
    problem_at_press: Option<&PlayerProblem>,
    state: &PlayerState,
    publishes: u64,
) -> bool {
    if publishes <= since {
        return false;
    }
    match state.session.as_ref() {
        // Still the session the press saw (core refused before it built one: a resume of a
        // session that is gone, a Take back too late): a new problem is the answer.
        Some(session)
            if stale.is_some_and(|stale| stale.progress.launch == session.progress.launch) =>
        {
            state.problem.is_some() && state.problem.as_ref() != problem_at_press
        }
        Some(session) => session.app_id == app_id && session.phase.is_terminal(),
        None => state.problem.is_some(),
    }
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
    let failure = match loader::failure_card(problem) {
        Some(failure) if rejoin && failure.kind == CardKind::Failure => rejoin_expired(detail()),
        Some(failure) => failure,
        // A resume core refused outright (the session is no longer offered): its card, not a
        // loader that goes with nothing said.
        None if rejoin => rejoin_expired(detail()),
        None => return None,
    };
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
    /// The runtime had published this many states at the press: anything about this launch comes
    /// later.
    pub since: u64,
    /// The session the snapshot held at the press (an earlier launch's): never this launch's.
    pub stale: Option<ActiveSession>,
    /// The player's problem at the press: a different one while the press's session is still the
    /// stale one is core's answer (a resume refused before it built a session).
    pub problem_at_press: Option<PlayerProblem>,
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
    since: u64,
    stale: Option<ActiveSession>,
    problem_at_press: Option<PlayerProblem>,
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
            since: press.since,
            stale: press.stale,
            problem_at_press: press.problem_at_press,
            handoff_ms: press.handoff_ms,
            state: FollowState::Pending,
            view,
        }
    }

    /// Follow a session nobody pressed Play for (e.g. a debug launch or a session found running),
    /// starting in [`FollowState::Bound`] with no view until the first [`Self::observe`].
    pub fn from_session(
        session: &ActiveSession,
        publishes: u64,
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
            since: publishes.saturating_sub(1),
            stale: None,
            problem_at_press: None,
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

    /// Whether `state`'s session is this launch's: published after the press, of this app, not
    /// the launch the press saw, and the same session once one was seen.
    pub fn owns<'a>(&self, state: &'a PlayerState, publishes: u64) -> Option<&'a ActiveSession> {
        let session = state.session.as_ref()?;
        // Core numbers its launches (`LaunchProgress::launch`): a session of the launch the press
        // saw is never this one's, even when it ended the same way.
        let fresh = publishes > self.since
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

    /// Whether core has answered this launch with its end (a terminal session of its own, or a
    /// problem and no session), whether or not an observation has taken the answer in.
    pub fn answered(&self, state: &PlayerState, publishes: u64) -> bool {
        launch_answered(
            self.app_id,
            self.since,
            self.stale.as_ref(),
            self.problem_at_press.as_ref(),
            state,
            publishes,
        )
    }

    /// Follow `state` at publish `publishes` and monotonic time `now_ms` (`app_name` for the
    /// loader's copy).
    pub fn observe(
        &mut self,
        state: &PlayerState,
        publishes: u64,
        app_name: &str,
        now_ms: u64,
    ) -> FollowUpdate {
        if matches!(self.state, FollowState::Ended { .. }) {
            return FollowUpdate::default();
        }
        let cancelled = matches!(self.state, FollowState::Cancelled { .. });
        let mut changed = false;
        match self.owns(state, publishes).cloned() {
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
            None if self.is_bound() || self.answered(state, publishes) => {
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

#[cfg(test)]
#[path = "launch_tests.rs"]
mod tests;
