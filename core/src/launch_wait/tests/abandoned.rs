//! The abandoned launch (G6): what a give-up leaves behind, and what the next Press does.

use super::*;

/// CN-9 as a record carries it.
fn on(attached: Option<bool>, this_device: Option<bool>) -> Option<Attachment> {
    Some(Attachment {
        attached,
        this_device,
    })
}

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
    seen.attached = on(Some(true), Some(false));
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
    // Its release is out: a late `running` read offers no Rejoin, and no Press rejoins it or
    // asks about it again. Every Play queues behind it.
    abandoned.read(FollowRead::Record(&read(RecordState::Running)));
    assert_eq!(abandoned.primary(), None);
    for press in [
        NextPress::Play { app: APP },
        NextPress::Play { app: "another" },
        NextPress::LaunchAgain,
    ] {
        assert_eq!(
            abandoned.press(press),
            PressPlan::Queue { id: ID.to_owned() }
        );
    }
    abandoned.read(FollowRead::Failed);
    assert_eq!(
        abandoned.press(NextPress::Play { app: APP }),
        PressPlan::Queue { id: ID.to_owned() }
    );
    abandoned.read(FollowRead::Gone);
    assert!(
        abandoned.replacement_due(1_500),
        "the server ended it first"
    );
    assert_eq!(
        abandoned.press(NextPress::Play { app: APP }),
        PressPlan::Launch
    );
}

#[test]
fn a_rejoin_learns_its_game_from_the_record() {
    // A rejoin starts with an id and no app. Without the record's app, Play on the same game
    // after a give-up would ask "End G and play G?", and a yes would delete the player's own
    // session.
    let mut run = Run::rejoin();
    assert_eq!(run.launch.app(), None);
    run.waiting(RecordState::Assigned);
    assert_eq!(run.launch.app(), Some(APP), "H.1");
    while run.kind() == StateKind::H {
        run.tick_after(1_000);
        if run.kind() == StateKind::H {
            run.waiting(RecordState::Assigned);
        }
    }
    let abandoned = run.ended().abandoned.clone().expect("followed");
    assert_eq!(abandoned.app.as_deref(), Some(APP));
    assert_eq!(
        abandoned.press(NextPress::Play { app: APP }),
        PressPlan::Rejoin { id: ID.to_owned() }
    );
    // H.2 teaches it too.
    let mut run = Run::rejoin();
    run.running();
    assert_eq!(run.launch.app(), Some(APP), "H.2");
    // A give-up before any record has no app; the follow's first record supplies it.
    let mut run = Run::rejoin();
    run.tick_until_moved(1_000, 60_000);
    let mut abandoned = run.ended().abandoned.clone().expect("followed");
    assert_eq!(
        (abandoned.app.as_deref(), abandoned.followed),
        (None, Followed::Unknown)
    );
    abandoned.read(FollowRead::Record(&read(RecordState::Running)));
    assert_eq!(
        abandoned.press(NextPress::Play { app: APP }),
        PressPlan::Rejoin { id: ID.to_owned() }
    );
}

#[test]
fn a_401_or_a_426_keeps_the_session_to_follow_after_sign_in() {
    // Nothing a launch read is trusted once the server asks for a sign-in or an update, but the
    // session may well be live. It is kept as unknown, so the Play after the sign-in rejoins it
    // instead of making a second session.
    let update = Event::UpdateRequired {
        versions: Versions::default(),
    };
    for (event, cause) in [
        (Event::Unauthorized { session: None }, Cause::SignIn),
        (update, Cause::UpdateRequired),
    ] {
        for kind in [
            StateKind::H,
            StateKind::M,
            StateKind::R,
            StateKind::W,
            StateKind::A,
        ] {
            let mut run = Run::reach(kind);
            run.ev(event.clone());
            let ended = run.ended();
            assert_eq!((ended.outcome, ended.cause), (Outcome::GaveUp, cause));
            let abandoned = ended.abandoned.as_ref().expect("kept");
            assert_eq!(abandoned.followed, Followed::Unknown, "{}", kind.name());
            assert_eq!(
                abandoned.press(NextPress::Play { app: APP }),
                PressPlan::Rejoin { id: ID.to_owned() }
            );
            assert_eq!(run.count(|a| *a == Action::Follow { id: ID.to_owned() }), 1);
            // The card is still the sign-in or the update: those come before any Rejoin.
            assert_eq!(run.card().actions.len(), 1);
            assert!(run.releases().is_empty());
        }
        // No session yet: nothing to keep.
        let mut run = Run::reach(StateKind::P0);
        run.ev(event);
        assert!(run.ended().abandoned.is_none());
    }
}

/// The end of a session nothing connected to, in both forms a server serves: `stopped` with
/// `idle_timeout` and no error text (an older agent), and `failed` with `idle_timeout`, the
/// failure code `client_never_connected` and the error text (erratum to amendment 117).
pub(super) fn never_connected() -> [Record; 2] {
    let end = |state, failure_code: Option<&str>| Record {
        end: Some(ServerEnd {
            end_reason: Some("idle_timeout".to_owned()),
            failure_code: failure_code.map(str::to_owned),
            message: failure_code.map(|_| "idle: transport never established".to_owned()),
        }),
        ..record(state)
    };
    [
        end(RecordState::Stopped, None),
        end(RecordState::Failed, Some("client_never_connected")),
    ]
}

#[test]
fn the_follow_reads_failed_idle_timeout_as_it_reads_stopped_idle_timeout() {
    // The give-up left the session to the server, and about 2 min later the server ended it
    // because nothing connected. That is one end, whichever state carries it: keyed on
    // `end_reason`, never on `state`.
    let seen: Vec<Abandoned> = never_connected()
        .iter()
        .map(|ended| {
            let mut abandoned = stalled();
            abandoned.read(FollowRead::Record(ended));
            assert_eq!(abandoned.followed, Followed::Ended);
            assert_eq!(abandoned.primary(), None);
            let end = abandoned.end.as_ref().expect("the server's end is kept");
            assert!(end.nobody_connected(), "{end:?}");
            // Not something to retry by itself: the next Play is a plain launch, by the player.
            for press in [NextPress::Play { app: APP }, NextPress::LaunchAgain] {
                assert_eq!(abandoned.press(press), PressPlan::Launch);
            }
            abandoned
        })
        .collect();
    assert_eq!(seen[0].followed, seen[1].followed);
    assert_eq!(
        seen[0].end.as_ref().and_then(|e| e.end_reason.as_deref()),
        seen[1].end.as_ref().and_then(|e| e.end_reason.as_deref())
    );
    // A failure code this build does not know is tolerated: it classifies nothing.
    let mut abandoned = stalled();
    let mut unknown = record(RecordState::Failed);
    unknown.end = Some(ServerEnd {
        end_reason: Some("idle_timeout".to_owned()),
        failure_code: Some("a_code_from_the_future".to_owned()),
        message: None,
    });
    abandoned.read(FollowRead::Record(&unknown));
    assert_eq!(abandoned.followed, Followed::Ended);
    assert!(abandoned
        .end
        .as_ref()
        .is_some_and(ServerEnd::nobody_connected));
    // And with no `end_reason` at all it is still an end, just not this one.
    let mut abandoned = stalled();
    unknown.end = Some(ServerEnd {
        end_reason: None,
        failure_code: Some("a_code_from_the_future".to_owned()),
        message: None,
    });
    abandoned.read(FollowRead::Record(&unknown));
    assert_eq!(abandoned.followed, Followed::Ended);
    assert!(!abandoned
        .end
        .as_ref()
        .is_some_and(ServerEnd::nobody_connected));
    assert_eq!(
        abandoned.press(NextPress::Play { app: APP }),
        PressPlan::Launch
    );
}

#[test]
fn rejoin_is_primary_only_once_the_follow_has_read_running() {
    // A launch that lost contact while minting had read `running`. Its card says "unknown;
    // Check again, Back" (G5), so Rejoin is not offered on what the launch read before.
    let mut run = Run::reach(StateKind::M);
    for _ in 0..3 {
        run.unanswered(SilenceCause::Timeout, 0);
    }
    run.pass(SILENCE_GUARD_MS).tick();
    assert_eq!(run.ended().cause, Cause::LostContact);
    let mut abandoned = run.ended().abandoned.clone().expect("followed");
    assert_eq!(abandoned.followed, Followed::Live { running: true });
    assert_eq!(abandoned.primary(), None);
    // The follow reads `running`: now it is.
    abandoned.read(FollowRead::Record(&read(RecordState::Running)));
    assert_eq!(abandoned.primary(), Some(CardAction::Rejoin));
    // And not after a read that failed, or that said something else.
    abandoned.read(FollowRead::Failed);
    assert_eq!(abandoned.primary(), None);
    abandoned.read(FollowRead::Record(&read(RecordState::Running)));
    abandoned.read(FollowRead::Record(&read(RecordState::Starting)));
    assert_eq!(abandoned.primary(), None);
    // Never where this device cannot play the session (G5: End session, Back).
    let mut run = Run::reach(StateKind::A);
    run.send(EventKind::Unplayable);
    let mut abandoned = run.ended().abandoned.clone().expect("followed");
    assert_eq!(abandoned.cause, Cause::Unplayable);
    abandoned.read(FollowRead::Record(&read(RecordState::Running)));
    assert_eq!(abandoned.primary(), None);
}

#[test]
fn end_session_on_an_ended_launchs_card_releases_once() {
    // G1: E ignores `End`, so the card's End session goes through the abandoned launch.
    let mut abandoned = stalled();
    assert_eq!(abandoned.end_session(1_000), Some(ID.to_owned()));
    assert_eq!(
        abandoned.end_session(2_000),
        None,
        "one release per session"
    );
    // It is leaving: nothing rejoins it, and a Play queues behind it.
    abandoned.read(FollowRead::Record(&read(RecordState::Running)));
    assert_eq!(abandoned.primary(), None);
    assert_eq!(
        abandoned.press(NextPress::Play { app: APP }),
        PressPlan::Queue { id: ID.to_owned() }
    );
    // End session is not a replacement: no Queued Play is waiting on it.
    assert!(!abandoned.replacement_due(u64::MAX));
    // End-and-replace after it releases nothing more, and its Play waits from the release.
    assert_eq!(abandoned.end_and_replace(5_000), None);
    assert!(!abandoned.replacement_due(1_000 + REPLACEMENT_WAIT_MS - 1));
    assert!(abandoned.replacement_due(1_000 + REPLACEMENT_WAIT_MS));
    // The other order: End-and-replace releases, End session then does not.
    let mut abandoned = stalled();
    assert_eq!(abandoned.end_and_replace(1_000), Some(ID.to_owned()));
    assert_eq!(abandoned.end_session(2_000), None);
}

#[test]
fn the_follow_keeps_what_a_later_record_lacks() {
    // CN-9's field is optional: a record without it does not erase what an earlier one said.
    let mut abandoned = stalled();
    let mut seen = read(RecordState::Running);
    seen.attached = on(Some(true), Some(false));
    abandoned.read(FollowRead::Record(&seen));
    abandoned.read(FollowRead::Record(&read(RecordState::Running)));
    assert_eq!(abandoned.attached, on(Some(true), Some(false)));
    assert_eq!(
        abandoned.press(NextPress::Play { app: "another" }),
        PressPlan::Ask {
            id: ID.to_owned(),
            elsewhere: Some(true)
        }
    );
    // A later one that carries it replaces it.
    seen.attached = on(Some(true), Some(true));
    abandoned.read(FollowRead::Record(&seen));
    assert_eq!(abandoned.attached, on(Some(true), Some(true)));
    // So does one that says nobody is attached, or that the server cannot tell now: the prompt
    // must not name a device that has left.
    for attachment in [on(Some(false), None), on(None, None)] {
        seen.attached = on(Some(true), Some(false));
        abandoned.read(FollowRead::Record(&seen));
        seen.attached = attachment;
        abandoned.read(FollowRead::Record(&seen));
        assert_eq!(
            abandoned.press(NextPress::Play { app: "another" }),
            PressPlan::Ask {
                id: ID.to_owned(),
                elsewhere: None
            },
            "{attachment:?}"
        );
    }
    // The server's end is kept the same way.
    let [stopped, _] = never_connected();
    abandoned.read(FollowRead::Record(&stopped));
    abandoned.read(FollowRead::Gone);
    assert!(abandoned
        .end
        .as_ref()
        .is_some_and(ServerEnd::nobody_connected));
}
