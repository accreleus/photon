//! The session presentation model (ADR-0006): what a shell shows for a session from Play to its
//! end, decided once here and drawn by every form. Pure: every rule takes the time as an
//! argument, and nothing here knows about a UI toolkit or a platform.
//!
//! [`loader`] is the launch loader (steps, stalls, waits, failure cards and toasts). [`launch`]
//! follows a launch from Play to its end: the press before core answers, a Play queued behind a
//! winding-down session, the followed launch, and the card or toast it leaves. [`lifecycle`] is
//! the session's life around the stream (Continue playing, rejoining, the background grace and the
//! end summary). [`switch`] is the game switcher. [`CardKind`]
//! names the card a session that ended badly holds, and its actions (registry [`ActionId`]s), the
//! primary first; a shell maps each action to its own control.

use crate::ui::{ActionId, LabelContext};

pub mod connection;
pub mod launch;
pub mod lifecycle;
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

impl CardKind {
    /// The card's actions, the primary first (§3.2 Failure card: "Primary: what to do"). Their
    /// role and words are the registry's (`ui::ActionId::spec`), in the context [`Self::words`]
    /// names.
    pub fn actions(self, retryable: bool) -> Vec<ActionId> {
        match self {
            CardKind::Failure if retryable => {
                vec![ActionId::LaunchRetry, ActionId::CardBackToGame]
            }
            CardKind::Failure => vec![ActionId::CardBackToGame],
            // Leave: back home, the other device keeps playing.
            CardKind::TakenOver => vec![ActionId::SessionTakeBack, ActionId::SessionLeaveCard],
            // The record is retryable (`loader::host_lost`), and launching again picks a healthy
            // host: that is what resolves the card, so it is the primary (council round 1).
            CardKind::HostLost => vec![ActionId::LaunchRetry, ActionId::CardBackToLibrary],
            CardKind::RejoinExpired => vec![ActionId::LaunchRetry, ActionId::CardBackToGame],
        }
    }

    /// Which of `action`'s labels this card shows: a session that is gone is launched again
    /// ("Launch again"), a failed launch tried again ("Try again").
    pub fn words(self, action: ActionId) -> LabelContext {
        match (self, action) {
            (CardKind::HostLost | CardKind::RejoinExpired, ActionId::LaunchRetry) => {
                LabelContext::Relaunch
            }
            _ => LabelContext::Default,
        }
    }

    /// `action`'s words on this card.
    pub fn label(self, action: ActionId) -> &'static str {
        action.spec().label_in(self.words(action))
    }

    /// The action focus goes to when the card shows.
    pub fn primary(self, retryable: bool) -> ActionId {
        self.actions(retryable)[0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Role;

    /// The view/model contract of #13: each card's actions, in order, and their words.
    #[test]
    fn each_card_names_its_registry_actions() {
        let words = |kind: CardKind, retryable| -> Vec<(ActionId, &str)> {
            kind.actions(retryable)
                .into_iter()
                .map(|id| (id, kind.label(id)))
                .collect()
        };
        assert_eq!(
            words(CardKind::Failure, true),
            [
                (ActionId::LaunchRetry, "Try again"),
                (ActionId::CardBackToGame, "Back to game")
            ]
        );
        assert_eq!(
            words(CardKind::Failure, false),
            [(ActionId::CardBackToGame, "Back to game")]
        );
        assert_eq!(
            words(CardKind::TakenOver, false),
            [
                (ActionId::SessionTakeBack, "Take back"),
                (ActionId::SessionLeaveCard, "Leave")
            ]
        );
        assert_eq!(
            words(CardKind::HostLost, true),
            [
                (ActionId::LaunchRetry, "Launch again"),
                (ActionId::CardBackToLibrary, "Back to library")
            ]
        );
        assert_eq!(
            words(CardKind::RejoinExpired, true),
            [
                (ActionId::LaunchRetry, "Launch again"),
                (ActionId::CardBackToGame, "Back to game")
            ]
        );
    }

    /// No card offers a destructive action: leaving a card never ends anything.
    #[test]
    fn no_card_action_is_destructive() {
        for kind in [
            CardKind::Failure,
            CardKind::TakenOver,
            CardKind::HostLost,
            CardKind::RejoinExpired,
        ] {
            for retryable in [false, true] {
                for id in kind.actions(retryable) {
                    assert_eq!(id.spec().role(), Role::Neutral, "{kind:?} {id}");
                }
                assert_eq!(kind.primary(retryable), kind.actions(retryable)[0]);
            }
        }
    }
}
