//! The session presentation model (ADR-0006): what a shell shows for a session from Play to its
//! end, decided once here and drawn by every form. Pure: every rule takes the time as an
//! argument, and nothing here knows about a UI toolkit or a platform.
//!
//! [`loader`] is the launch loader (steps, stalls, waits, failure cards and toasts). [`CardKind`]
//! names the card a session that ended badly holds, and [`CardAction`] its actions, the primary
//! first; a shell maps each action to its own control.

pub mod loader;
pub mod switch;

/// Which card a session that ended badly holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CardKind {
    /// A launch or stream failure (U7's card).
    #[default]
    Failure,
    /// Another device took the session (`4410`).
    TakenOver,
    /// The host went away.
    HostLost,
    /// The stream did not come back within the grace, or a resume was refused.
    RejoinExpired,
}

/// What a card's button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CardAction {
    /// Launch the app again (also the card's "Try again").
    Retry,
    /// Take the session back from the device that took it.
    TakeBack,
    /// Leave the card for where the person came from.
    Back,
}

impl CardKind {
    /// The card's actions and their words, the primary first (§3.2 Failure card: "Primary: what
    /// to do").
    pub fn actions(self, retryable: bool) -> Vec<(CardAction, &'static str)> {
        let back = (CardAction::Back, "Back to game");
        match self {
            CardKind::Failure if retryable => vec![(CardAction::Retry, "Try again"), back],
            CardKind::Failure => vec![back],
            CardKind::TakenOver => vec![
                (CardAction::TakeBack, "Take back"),
                (CardAction::Back, "Leave"),
            ],
            // The record is retryable (`loader::host_lost`), and launching again picks a healthy
            // host: that is what resolves the card, so it is the primary (council round 1).
            CardKind::HostLost => vec![
                (CardAction::Retry, "Launch again"),
                (CardAction::Back, "Back to library"),
            ],
            CardKind::RejoinExpired => vec![(CardAction::Retry, "Launch again"), back],
        }
    }

    /// The action focus goes to when the card shows.
    pub fn primary(self, retryable: bool) -> CardAction {
        self.actions(retryable)[0].0
    }
}
