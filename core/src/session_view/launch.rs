//! The launch presentation's pure leaves (U7, U9): what a launch asks core for
//! ([`LaunchChoice`]), the placeholder session shown from Play until core publishes one
//! ([`pending_session`]), whether core has answered a launch with its end ([`launch_answered`]),
//! the toast or failure card an ended launch shows ([`ending`], [`Ending`], [`HeldCard`],
//! [`ShownToast`]), the toast for a Play the shell refused itself ([`play_refused_toast`]), and
//! the display name of an app in the library ([`app_name`]). Pure, GPUI-free and unit-tested
//! (`launch_tests.rs`).

use uuid::Uuid;

use super::lifecycle::rejoin_expired;
use super::loader::{self, Failure, Toast, ToastVariant};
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

#[cfg(test)]
#[path = "launch_tests.rs"]
mod tests;
