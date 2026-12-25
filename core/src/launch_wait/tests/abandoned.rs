//! The abandoned launch (G6): what a give-up leaves behind, and what the next Press does.

use super::*;

/// A launch that gave up on a wedged `assigned` and left its session to the server.
fn stalled() -> Abandoned {
    let mut run = Run::reach(StateKind::H);
    while run.kind() == StateKind::H {
        run.tick_after(1_000);
        if run.kind() == StateKind::H {
            run.waiting(RecordState::Assigned);
        }
    }
    let ended = run.ended();
    assert_eq!(
        (ended.outcome, ended.cause),
        (Outcome::GaveUp, Cause::ServerStalled)
    );
    assert!(run.releases().is_empty());
    assert_eq!(run.count(|a| *a == Action::Follow { id: ID.to_owned() }), 1);
    ended.abandoned.clone().expect("the give-up is followed")
}

fn read(state: RecordState) -> Record {
    record(state)
}

#[test]
fn a_give_up_then_a_late_running_offers_rejoin() {
    let mut abandoned = stalled();
    assert_eq!(
        (
            abandoned.id.as_str(),
            abandoned.app.as_deref(),
            abandoned.cause
        ),
        (ID, Some(APP), Cause::ServerStalled)
    );
    // Live at the last read, not running yet: the card keeps Keep waiting first.
    assert_eq!(abandoned.followed, Followed::Live { running: false });
    assert_eq!(abandoned.primary(), None);
    // The follow reads `running`: Rejoin becomes the card's primary action.
    abandoned.read(FollowRead::Record(&read(RecordState::Running)));
    assert_eq!(abandoned.primary(), Some(CardAction::Rejoin));
    // Play on the same game rejoins by id; a second `POST` would make a second session.
    assert_eq!(
        abandoned.press(NextPress::Play { app: APP }),
        PressPlan::Rejoin { id: ID.to_owned() }
    );
    // And that rejoin is the same machine from `start_rejoin`.
    let mut run = Run::rejoin();
    run.running();
    assert_eq!(
        (run.kind(), run.launch.origin()),
        (StateKind::M, Origin::Rejoin)
    );
}

#[test]
fn a_failed_read_marks_the_session_unknown_never_gone() {
    let mut abandoned = stalled();
    abandoned.read(FollowRead::Failed);
    assert_eq!(abandoned.followed, Followed::Unknown);
    assert_eq!(
        abandoned.press(NextPress::Play { app: APP }),
        PressPlan::Rejoin { id: ID.to_owned() }
    );
    abandoned.read(FollowRead::Record(&read(RecordState::Stopping)));
    assert_eq!(
        abandoned.press(NextPress::Play { app: "another" }),
        PressPlan::Queue { id: ID.to_owned() }
    );
    for ended in [
        FollowRead::Record(&read(RecordState::Stopped)),
        FollowRead::Record(&read(RecordState::Failed)),
        FollowRead::Gone,
    ] {
        abandoned.read(ended);
        assert_eq!(abandoned.followed, Followed::Ended);
        assert_eq!(
            abandoned.press(NextPress::Play { app: APP }),
            PressPlan::Launch
        );
        assert_eq!(abandoned.press(NextPress::LaunchAgain), PressPlan::Launch);
    }
    assert_eq!(Abandoned::follow_every_ms(true), 5_000);
    assert_eq!(Abandoned::follow_every_ms(false), 30_000);
}

#[test]
fn end_and_replace_asks_first() {
    let mut abandoned = stalled();
    // A different game: ask. Nothing is released without the answer, since another device may
    // have rejoined the session.
    assert_eq!(
        abandoned.press(NextPress::Play { app: "another" }),
        PressPlan::Ask {
            id: ID.to_owned(),
            elsewhere: None
        }
    );
    assert!(
        !abandoned.replacement_due(u64::MAX),
        "asking released nothing"
    );
    // CN-9, when the record carries it: the prompt can name the other device. It is shown
    // either way.
    let mut seen = read(RecordState::Running);
    seen.attached = Some(AttachedTo { this_device: false });
    abandoned.read(FollowRead::Record(&seen));
    assert_eq!(
        abandoned.press(NextPress::Play { app: "another" }),
        PressPlan::Ask {
            id: ID.to_owned(),
            elsewhere: Some(true)
        }
    );
    // Launch again on its own card is the explicit choice already.
    assert_eq!(
        abandoned.press(NextPress::LaunchAgain),
        PressPlan::EndAndReplace { id: ID.to_owned() }
    );
    // The answer: one release, then the Queued Play waits for the follow to read the end, 45 s
    // at most.
    assert_eq!(abandoned.end_and_replace(1_000), Some(ID.to_owned()));
    assert_eq!(abandoned.end_and_replace(2_000), None, "one release");
    assert!(!abandoned.replacement_due(1_000 + REPLACEMENT_WAIT_MS - 1));
    assert!(abandoned.replacement_due(1_000 + REPLACEMENT_WAIT_MS));
    abandoned.read(FollowRead::Gone);
    assert!(
        abandoned.replacement_due(1_500),
        "the server ended it first"
    );
}
