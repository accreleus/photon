//! The session lifecycle around the stream (U9), the shell's half. The rules (the named states,
//! Continue playing, rejoining, the background grace, the end summary) are core's session
//! presentation model (ADR-0006, `quasar_client_core::session_view::lifecycle`), re-exported here
//! so the model and the view name them as before; this module only maps them to the shell's
//! controls: the control focus goes to in each named state ([`StateUi::focus`]), so a person on a
//! keyboard or a controller always lands on the thing that resolves it, and the control each card
//! action is ([`CardKindUi`], [`action_control`]).

pub use quasar_client_core::session_view::lifecycle::{
    back_within_grace, continue_target, countdown, end_summary_reason, kept_through_background,
    percentile, play_time, recommendation, rejoin_alert, rejoin_expired, rejoin_left_ms, rejoining,
    session_gone, EndSummary, Figure, State, Tracker, CARD_ARM_MS, CONNECTION_LOST,
    CONTINUE_PLAYING, ENDED_BY_ADMIN, ENDED_BY_SERVER, ENDED_BY_YOU, GAME_CLOSED, REJOIN_GRACE_MS,
    SAMPLES_MAX, SAMPLE_EVERY_MS,
};
pub use quasar_client_core::session_view::CardKind;
use quasar_client_core::ui::ActionId;

use crate::elements;

/// The shell's half of a named state: the control focus goes to in it.
pub trait StateUi {
    /// The control focus goes to in this state (`None`: none of its own; the frame's rules).
    fn focus(self, kind_primary: Option<&'static str>) -> Option<&'static str>;
}

impl StateUi for State {
    fn focus(self, kind_primary: Option<&'static str>) -> Option<&'static str> {
        match self {
            State::Idle => None,
            State::ContinuePlaying => Some(elements::HOME_HERO_LAUNCH),
            State::Launching => Some(elements::LOADER_CANCEL),
            State::Playing | State::Rejoining => Some(elements::SESSION_VIDEO),
            State::TakenOver | State::HostLost | State::RejoinExpired | State::Failed => {
                kind_primary
            }
            // The summary's Dismiss, so it is found and one press away; Dismiss gives focus back
            // to the control that launched the session (§3.3).
            State::Ended => Some(elements::SUMMARY_DISMISS),
        }
    }
}

/// The shell's half of a card: core decides the actions (registry [`ActionId`]s), their words and
/// the primary ([`CardKind::actions`]); this maps each to its control and names the state the
/// card is.
pub trait CardKindUi {
    /// The card's controls and their actions, the primary first.
    fn controls(self, retryable: bool) -> Vec<(&'static str, ActionId)>;
    /// The control focus goes to when the card shows.
    fn primary_control(self, retryable: bool) -> &'static str;
    /// The named state the card is.
    fn state(self) -> State;
}

/// The control each card action is: Try again / Launch again, Take back, and the way out
/// (Back to game, Back to library, Leave).
pub fn action_control(action: ActionId) -> &'static str {
    match action {
        ActionId::LaunchRetry => elements::LOADER_FAILURE_RETRY,
        ActionId::SessionTakeBack => elements::LOADER_FAILURE_TAKE_BACK,
        ActionId::CardBackToGame | ActionId::CardBackToLibrary | ActionId::SessionLeaveCard => {
            elements::LOADER_FAILURE_BACK
        }
        other => unreachable!("{other} is not a card action"),
    }
}

impl CardKindUi for CardKind {
    fn controls(self, retryable: bool) -> Vec<(&'static str, ActionId)> {
        self.actions(retryable)
            .into_iter()
            .map(|action| (action_control(action), action))
            .collect()
    }

    fn primary_control(self, retryable: bool) -> &'static str {
        action_control(self.primary(retryable))
    }

    fn state(self) -> State {
        match self {
            CardKind::Failure => State::Failed,
            CardKind::TakenOver => State::TakenOver,
            CardKind::HostLost => State::HostLost,
            CardKind::RejoinExpired => State::RejoinExpired,
        }
    }
}

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod tests;
