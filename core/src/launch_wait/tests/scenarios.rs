//! One scenario per walk the two reviews of ADR-0007 used, each asserting the rule-id trace and
//! the outcome.

use super::*;

fn offer(run: &mut Run) -> Actions {
    let stamp = run.stamp();
    run.ev(Event::OfferSeen { stamp })
}

fn socket_open(run: &mut Run) -> Actions {
    let stamp = run.stamp();
    run.ev(Event::SocketOpen { stamp })
}

fn connected(run: &mut Run) -> Actions {
    let stamp = run.stamp();
    run.ev(Event::VideoConnected { stamp })
}

fn decoded(run: &mut Run) -> Actions {
    let stamp = run.stamp();
    run.ev(Event::Decoded { stamp })
}

fn mint_503(run: &mut Run) -> Actions {
    run.ev(Event::MintRetry {
        id: ID.to_owned(),
        error: answer(503, "agent_not_connected"),
        route: run.launch.want().token(),
        retry_after_ms: None,
    })
}

fn stateless(run: &mut Run, retry_after_ms: Option<Ms>) -> Actions {
    run.ev(Event::Stateless {
        id: ID.to_owned(),
        answer: answer(503, "unavailable"),
        retry_after_ms,
    })
}

fn attaches(run: &Run) -> Vec<Transport> {
    run.actions
        .iter()
        .filter_map(|a| match a {
            Action::Attach { transport, .. } => Some(*transport),
            _ => None,
        })
        .collect()
}

fn asked(list: &[Action]) -> Vec<Pc> {
    list.iter()
        .filter_map(|a| match a {
            Action::AskForOffer { pc } => Some(*pc),
            _ => None,
        })
        .collect()
}

fn fallbacks(run: &Run) -> Vec<&'static str> {
    run.actions
        .iter()
        .filter_map(|a| match a {
            Action::ReportFallback { reason } => Some(reason.wire()),
            _ => None,
        })
        .collect()
}

fn minted(list: &[Action]) -> Option<TokenKind> {
    list.iter().find_map(|a| match a {
        Action::Mint { kind, .. } => Some(*kind),
        _ => None,
    })
}

fn polls(list: &[Action]) -> usize {
    list.iter()
        .filter(|a| matches!(a, Action::Poll { .. }))
        .count()
}

fn gave_up(run: &Run, cause: Cause) {
    let ended = run.ended();
    assert_eq!((ended.outcome, ended.cause), (Outcome::GaveUp, cause));
    assert!(
        !ended.released && run.releases().is_empty(),
        "a give-up releases nothing"
    );
    assert_eq!(run.count(|a| *a == Action::StopEngine), 1);
}

/// From M: wait out the backoff, mint, and take the token.
fn mint(run: &mut Run) {
    while minted(&run.tick().list).is_none() {
        assert_eq!(run.kind(), StateKind::M, "{}", run.ids());
        run.pass(250);
    }
    run.mint_token();
    assert_eq!(run.kind(), StateKind::R);
}

/// From R: the attach beat, answered.
fn attach(run: &mut Run, video: bool, audio: bool) -> Actions {
    while !run
        .tick()
        .list
        .iter()
        .any(|a| matches!(a, Action::Attach { .. }))
    {
        assert_eq!(run.kind(), StateKind::R, "{}", run.ids());
        run.pass(250);
    }
    run.attached(video, audio)
}

#[test]
fn a_healthy_launch_walks_the_adrs_path() {
    let mut run = Run::launch();
    run.created(record(RecordState::Pending));
    for state in [RecordState::Assigned, RecordState::Starting] {
        run.tick_after(500);
        run.waiting(state);
    }
    run.tick_after(500);
    run.running();
    run.tick();
    let on_attach = run.attached(false, false);
    socket_open(&mut run);
    offer(&mut run);
    connected(&mut run);
    decoded(&mut run);
    run.first_frame();
    // ADR §2: P0.1, H.1 (repeated), H.2, R.14, R.1, W.2, W.1, A.1, A.2, A.3; the H.7s are the
    // polls between the records.
    assert_eq!(
        run.ids(),
        "P0.1 H.7 H.1 H.7 H.1 H.7 H.2 R.14 R.1 W.2 W.1 A.1 A.2 A.3"
    );
    assert_eq!(run.ended().outcome, Outcome::Playing);
    // One `POST`, three polls, one attach on the launch token, offers asked for both `pc`s, and
    // nothing else: no mint, no release, no stop.
    assert_eq!(asked(&on_attach.list), [Pc::Video, Pc::Audio]);
    assert_eq!(attaches(&run), [Transport::WebRtc]);
    assert_eq!(run.actions.len(), 1 + 3 + 1 + 2, "{:#?}", run.actions);
    assert_eq!(run.launch.attaches(), 1);
}

#[test]
fn the_first_mint_after_a_long_wait_rides_out_a_503_a_timeout_and_a_truncated_201() {
    // #113: 85 s in `assigned`, then 45 s in `starting`. Each state has its own ceiling, so both
    // are waited out; the launch tokens are long past 55 s when `running` arrives.
    let mut run = Run::launch();
    run.created(record(RecordState::Assigned));
    for second in 0..130 {
        run.tick_after(1_000);
        run.waiting(if second < 85 {
            RecordState::Assigned
        } else {
            RecordState::Starting
        });
        assert_eq!(run.kind(), StateKind::H);
    }
    run.tick_after(1_000);
    let from = run.trace.len();
    run.running();
    assert_eq!(run.kind(), StateKind::M, "the launch token aged out: mint");
    // 503 agent_not_connected.
    assert_eq!(minted(&run.tick().list), Some(TokenKind::Signaling));
    mint_503(&mut run);
    // A timeout.
    assert_eq!(
        minted(&run.tick_after(500).list),
        Some(TokenKind::Signaling)
    );
    run.pass(10_000);
    run.mint_unanswered(SilenceCause::Timeout, 10_000);
    // A 201 whose body was cut: `MintRetry`, the lost token is unused and expires.
    assert_eq!(
        minted(&run.tick_after(1_000).list),
        Some(TokenKind::Signaling)
    );
    run.ev(Event::MintRetry {
        id: ID.to_owned(),
        error: answer(201, "unreadable"),
        route: TokenKind::Signaling,
        retry_after_ms: None,
    });
    assert_eq!(
        run.launch.contact().unanswered,
        0,
        "a status line is contact"
    );
    assert_eq!(
        minted(&run.tick_after(2_000).list),
        Some(TokenKind::Signaling)
    );
    run.mint_token();
    run.tick();
    run.attached(false, false);
    offer(&mut run);
    run.first_frame();
    assert_eq!(
        ids(&run.trace[from..]),
        "H.2 M.16 M.2 M.16 M.3 M.16 M.2 M.16 M.1 R.14 R.1 W.1 A.3"
    );
    assert_eq!(run.ended().outcome, Outcome::Playing);
    // Three failed mints cost no attach, and nothing was released.
    assert_eq!(run.launch.attaches(), 1);
    assert!(run.releases().is_empty());
}

#[test]
fn five_fast_503_agent_not_connected_spend_no_attach() {
    // Review 1, finding 2: five quick 503s once spent the whole ladder in 15.5 s. Mints are
    // bounded by time; M.2 keeps the error.
    let mut run = Run::reach(StateKind::M);
    let entered = run.clock.awake_ms;
    for _ in 0..5 {
        run.tick_after(100);
        mint_503(&mut run);
    }
    assert_eq!((run.kind(), run.launch.attaches()), (StateKind::M, 0));
    // The agent never reconnects: the mint wait ends it at 150 s, with the last mint error.
    while run.kind() == StateKind::M {
        if minted(&run.tick_after(1_000).list).is_some() {
            mint_503(&mut run);
        }
    }
    let waited = run.clock.awake_ms - entered;
    assert!(
        (MINT_WAIT_MS..MINT_WAIT_MS + 1_500).contains(&waited),
        "{waited}"
    );
    gave_up(&run, Cause::CouldNotConnect(Stage::Mint));
    assert_eq!(run.ended().rule, Rule::M16);
    assert_eq!(run.ended().answer, Some(answer(503, "agent_not_connected")));
    assert_eq!(
        run.card().actions,
        [CardAction::Rejoin, CardAction::EndSession]
    );
    assert_eq!(run.launch.attaches(), 0);
}

#[test]
fn a_repeated_4409_backs_off_and_the_third_ends() {
    let mut run = Run::reach(StateKind::A);
    let from = run.trace.len();
    // The first: H, a fresh record owed, and the next attach waits its backoff.
    run.send(EventKind::NotAssigned);
    assert_eq!(
        run.launch.state(),
        &State::H {
            held: Held::FreshOwed
        }
    );
    assert_eq!(polls(&run.tick().list), 1, "H polls; it attaches nothing");
    run.running();
    assert_eq!(run.kind(), StateKind::M, "the attach spent the token");
    mint(&mut run);
    attach(&mut run, false, false);
    assert_eq!((run.kind(), run.launch.attaches()), (StateKind::W, 2));
    // The second, in W. A token that arrives at once still waits out the 1 s backoff in R.
    run.send(EventKind::NotAssigned);
    let closed = run.clock.awake_ms;
    run.running();
    run.mint_token();
    assert_eq!(run.kind(), StateKind::R);
    let waiting = run.tick();
    assert_eq!(
        (attaches(&run).len(), polls(&waiting.list)),
        (2, 1),
        "wait, and poll"
    );
    attach(&mut run, false, false);
    assert_eq!(run.clock.awake_ms - closed, 1_000, "0.5 s doubled");
    offer(&mut run);
    // The third ends the launch here and releases nothing.
    run.send(EventKind::NotAssigned);
    gave_up(&run, Cause::CouldNotConnect(Stage::NotAssigned));
    assert_eq!(run.launch.closes_4409(), 3);
    assert_eq!(
        ids(&run.trace[from..]),
        "A.8 H.7 H.2 M.16 M.16 M.16 M.1 R.14 R.1 W.6 H.2 M.1 R.14 R.14 R.14 R.14 R.14 R.14 R.1 W.1 A.8"
    );
}

#[test]
fn a_client_clock_56_s_fast_still_launches() {
    // Review 2, H1: comparing the server's `expires_at` with a fast client clock would mint for
    // ever. A token's age is two readings of the client's own clock, whatever it says.
    for skew in [56_000, 3_600_000] {
        let mut run = Run::launch();
        run.clock.wall_ms += skew;
        run.created(record(RecordState::Running));
        assert_eq!(run.kind(), StateKind::R);
        let beat = run.tick();
        assert_eq!(attaches(&run), [Transport::WebRtc], "{:?}", beat.list);
        assert_eq!(run.ids(), "P0.1 R.14");
    }
    // Sleep counts: 56 s on the wall clock between receipt and use is too old, awake or not.
    let mut run = Run::launch();
    run.created(record(RecordState::Running));
    run.asleep(56_000);
    run.tick();
    assert_eq!((run.kind(), attaches(&run).len()), (StateKind::M, 0));
    // A wall clock that stepped back does not make a token unusable.
    let mut run = Run::launch();
    run.created(record(RecordState::Running));
    run.clock.wall_ms -= 600_000;
    run.tick();
    assert_eq!(attaches(&run).len(), 1);
}

#[test]
fn a_first_frame_in_w_and_in_h_after_kept_peers_plays() {
    // Review 2, H2. In W: a frame from a peer the engine still has.
    let mut run = Run::reach(StateKind::W);
    assert_eq!(run.first_frame().rule, Rule::W10);
    assert!(run.launch.is_playing());

    // In H: the video peer connected, the socket dropped, the wake sent R back to H, and the
    // kept peer's frame arrives there. The epoch never closed, so the frame is current.
    let mut run = Run::reach(StateKind::A);
    let from = run.trace.len();
    let epoch = run.launch.epoch();
    connected(&mut run);
    run.send(EventKind::SocketLost);
    run.mint_token();
    run.ev(Event::Resumed);
    assert_eq!(
        run.launch.state(),
        &State::H {
            held: Held::FreshOwed
        }
    );
    assert_eq!(run.launch.epoch(), epoch);
    run.first_frame();
    assert_eq!(ids(&run.trace[from..]), "A.1 A.5 M.1 X12 H.5");
    assert!(run.launch.is_playing());
    assert_eq!(run.count(|a| *a == Action::StopEngine), 0);

    // In M and in R, the same frame.
    let mut run = Run::reach(StateKind::A);
    connected(&mut run);
    run.send(EventKind::SocketLost);
    assert_eq!(run.clone().first_frame().rule, Rule::M8);
    run.mint_token();
    assert_eq!(run.first_frame().rule, Rule::R7);
    assert!(run.launch.is_playing());

    // With no kept peer alive there is nothing to play: ignored.
    for kind in [StateKind::H, StateKind::M, StateKind::R] {
        let mut run = Run::reach(kind);
        run.first_frame();
        assert_eq!(run.kind(), kind);
    }
    // Nor after the kept peer was reported lost.
    let mut run = Run::reach(StateKind::A);
    connected(&mut run);
    run.send(EventKind::SocketLost);
    let stamp = run.stamp();
    run.ev(Event::PeersLost { stamp });
    run.first_frame();
    assert_eq!(run.kind(), StateKind::M);
}

#[test]
fn a_rejoin_whose_every_poll_is_answered_503_is_bounded() {
    // Review 2, H3: H entered with no deadline. A rejoin has the no-record ceiling.
    let mut run = Run::rejoin();
    assert_eq!(run.actions, [Action::Poll { id: ID.to_owned() }]);
    let started = run.clock.awake_ms;
    while run.kind() == StateKind::H {
        stateless(&mut run, None);
        run.tick_after(1_000);
    }
    assert_eq!(run.clock.awake_ms - started, NO_RECORD_CEILING_MS);
    gave_up(&run, Cause::NoRecord);
    assert!(run.trace.iter().all(|r| matches!(r, Rule::X9 | Rule::H7)));
    // A 503 is an answer: this is not the silence guard, and the card quotes the answer.
    assert_eq!(run.launch.contact().unanswered, 0);
    assert_eq!(run.ended().answer, Some(answer(503, "unavailable")));
    assert_eq!(
        run.card().actions,
        [CardAction::CheckAgain, CardAction::Back]
    );
    assert_eq!(run.card().claim, Claim::Unknown);
}

/// How long a launch is held on one waiting record that never changes.
fn held_for(seen: Record) -> (Ms, Run) {
    let mut run = Run::launch();
    let started = run.clock.awake_ms;
    run.created(seen.clone());
    loop {
        run.tick_after(1_000);
        if run.kind() != StateKind::H {
            return (run.clock.awake_ms - started, run);
        }
        run.ev(Event::RecordWaiting {
            record: seen.clone(),
        });
    }
}

#[test]
fn each_waiting_state_has_its_own_ceiling_and_an_unknown_state_gets_assigneds() {
    let with = |state, start: Option<u64>, assign: Option<u64>| Record {
        start_timeout_s: start,
        assign_timeout_s: assign,
        ..record(state)
    };
    let cases = [
        // `assigned`: 300 s with no served bound; the served bound plus 60 s when there is one.
        (with(RecordState::Assigned, None, None), 300_000),
        (with(RecordState::Assigned, None, Some(100)), 160_000),
        // A state this build does not know gets the `assigned` ceiling.
        (with(RecordState::Unknown, None, None), 300_000),
        (with(RecordState::Unknown, Some(10), Some(100)), 160_000),
        // `starting`: `start_timeout_s` (90 s when absent) plus 60 s, clamped to 30 s..900 s.
        (with(RecordState::Starting, None, None), 150_000),
        (with(RecordState::Starting, Some(200), None), 260_000),
        (with(RecordState::Starting, Some(1), None), 90_000),
        (with(RecordState::Starting, Some(u64::MAX), None), 960_000),
        (with(RecordState::Assigned, None, Some(u64::MAX)), 960_000),
        // `pending` keeps the admission budget, from the Press.
        (with(RecordState::Pending, None, None), 150_000),
    ];
    for (seen, ceiling) in cases {
        let (held, run) = held_for(seen.clone());
        assert_eq!(held, ceiling, "{seen:?}");
        gave_up(&run, Cause::ServerStalled);
        assert_eq!(
            run.card().actions,
            [CardAction::KeepWaiting, CardAction::EndSession]
        );
    }

    // None is shared: 85 s of `assigned` takes nothing from `starting`, and a state that comes
    // back does not get a new ceiling.
    let mut run = Run::launch();
    run.created(record(RecordState::Assigned));
    run.pass(85_000).waiting(RecordState::Assigned);
    run.pass(1_000).waiting(RecordState::Starting);
    run.tick_after(149_000);
    assert_eq!(run.kind(), StateKind::H, "149 s of `starting`");
    run.waiting(RecordState::Assigned);
    run.pass(1_000).waiting(RecordState::Starting);
    run.tick();
    gave_up(&run, Cause::ServerStalled);

    // A rejoin has no admission deadline: `pending` gets 150 s from its first such record.
    let mut run = Run::rejoin();
    run.pass(20_000).waiting(RecordState::Pending);
    run.tick_after(149_000);
    assert_eq!(run.kind(), StateKind::H);
    run.tick_after(1_000);
    gave_up(&run, Cause::ServerStalled);
}

#[test]
fn a_post_whose_answer_was_lost_then_cancel_releases_only_with_the_key() {
    // Without the key: the POST committed, its answer was lost, the player cancelled. Discovery
    // finds a session of this app that the Press's list did not have. That is a guess: it may be
    // another device's. Unconfirmed, no release, and the card offers End session for that id.
    let mut run = Run::launch();
    run.ev(Event::LaunchUnknown);
    run.ev(Event::Cancel);
    assert_eq!(run.kind(), StateKind::K);
    run.tick_after(2_000);
    run.ev(Event::Found {
        record: record(RecordState::Running),
        exact: false,
    });
    assert_eq!(run.ids(), "P0.4 X10 K.11 K.6");
    let ended = run.ended();
    assert_eq!(
        (ended.outcome, ended.cause),
        (Outcome::GaveUp, Cause::UnconfirmedGuess)
    );
    assert!(run.releases().is_empty());
    assert!(run.card().actions.contains(&CardAction::EndSession));
    assert_eq!(run.card().id.as_deref(), Some(ID));
    assert_eq!(run.count(|a| matches!(a, Action::Follow { .. })), 1);

    // With the key the match is exact, the session is this Press's, and K releases exactly it.
    let mut run = Run::launch_with(press(true, true));
    run.ev(Event::Cancel);
    run.ev(Event::LaunchUnknown);
    assert_eq!(run.actions.last(), Some(&Action::Discover));
    run.ev(Event::Found {
        record: record(RecordState::Running),
        exact: true,
    });
    assert_eq!(run.ids(), "X10 K.5 K.6");
    assert_eq!(run.ended().outcome, Outcome::UserCancel);
    assert_eq!(run.releases(), [ID]);

    // A driver that says `exact` for a Press that sent no key is not believed.
    let mut run = Run::launch();
    run.ev(Event::Cancel);
    run.ev(Event::LaunchUnknown);
    run.ev(Event::Found {
        record: record(RecordState::Running),
        exact: true,
    });
    assert!(run.releases().is_empty());

    // The POST's own answer names the session: one release.
    let mut run = Run::launch();
    run.ev(Event::Cancel);
    run.created(record(RecordState::Assigned));
    assert_eq!((run.ids().as_str(), run.releases()), ("X10 K.1", vec![ID]));

    // Nothing found: 10 s and 3 lists, then a note that it could not be confirmed. No release.
    let mut run = Run::launch_with(press(true, true));
    run.ev(Event::Cancel);
    run.ev(Event::LaunchUnknown);
    let started = run.clock.awake_ms;
    while run.kind() == StateKind::K {
        if run.tick_after(1_000).list.contains(&Action::Discover) {
            run.ev(Event::NotFound);
        }
    }
    assert_eq!(run.clock.awake_ms - started, RECONCILE_WINDOW_MS);
    assert_eq!(run.ended().cause, Cause::CancelUnconfirmed);
    assert!(run.releases().is_empty());
    assert!(run
        .actions
        .contains(&Action::Publish(Notice::Note(Cause::CancelUnconfirmed))));
}

#[test]
fn another_devices_same_game_session_is_never_adopted_for_release() {
    // Review 2, H4. A guessed match is adopted as `Adopted`: Cancel detaches, only End releases,
    // and no give-up releases.
    let adopted = || {
        let mut run = Run::launch();
        run.ev(Event::LaunchUnknown);
        run.ev(Event::Found {
            record: record(RecordState::Assigned),
            exact: false,
        });
        assert_eq!(
            (run.kind(), run.launch.origin()),
            (StateKind::H, Origin::Adopted)
        );
        run
    };
    let mut run = adopted();
    run.ev(Event::Cancel);
    assert_eq!(run.ids(), "P0.4 P2.1 X10");
    assert_eq!(run.ended().outcome, Outcome::Detached);
    assert!(run.releases().is_empty());
    assert_eq!(run.count(|a| *a == Action::Detach { id: ID.to_owned() }), 1);

    let mut run = adopted();
    run.ev(Event::End);
    assert_eq!(run.releases(), [ID], "End session is explicit");

    let mut run = adopted();
    run.tick_until_moved(1_000, 400_000);
    gave_up(&run, Cause::ServerStalled);

    // The key makes it this Press's own: Cancel releases it.
    let mut run = Run::launch_with(press(true, false));
    run.ev(Event::LaunchUnknown);
    run.ev(Event::Found {
        record: record(RecordState::Assigned),
        exact: true,
    });
    assert_eq!(run.launch.origin(), Origin::Launch);
    run.ev(Event::Cancel);
    assert_eq!(run.releases(), [ID]);
}

#[test]
fn an_unanswered_post_is_never_resubmitted_blind() {
    // Nothing to compare with: no good list and no key. It ends at once, with no second
    // `POST`, on a card that does not offer to check what cannot be found.
    let mut run = Run::launch_with(press(false, false));
    run.ev(Event::LaunchUnknown);
    gave_up(&run, Cause::NothingToCompare);
    assert_eq!(run.card().actions, [CardAction::Back]);
    // With a list: P2 follows discovery, and only after 10 s and 3 lists with no match does the
    // POST go again.
    let mut run = Run::launch();
    run.ev(Event::LaunchUnknown);
    let started = run.clock.awake_ms;
    while run.kind() == StateKind::P2 {
        if run.tick_after(1_000).list.contains(&Action::Discover) {
            run.ev(Event::NotFound);
        }
    }
    assert_eq!(run.kind(), StateKind::P0);
    assert_eq!(run.clock.awake_ms - started, RECONCILE_WINDOW_MS);
    assert_eq!(run.count(|a| *a == Action::Post), 2);
    assert_eq!(run.trace.last(), Some(&Rule::P2_2));
}

#[test]
fn a_hung_dial_in_w_is_a_counted_reattach_not_an_end() {
    // Review 2, H5. The engine's dial limit is 10 s; a failed dial is `SocketLost`.
    let mut run = Run::reach(StateKind::W);
    run.pass(10_000);
    assert_eq!(run.send(EventKind::SocketLost).rule, Rule::W3);
    assert_eq!((run.kind(), run.launch.attaches()), (StateKind::M, 1));
    mint(&mut run);
    attach(&mut run, false, false);
    assert_eq!((run.kind(), run.launch.attaches()), (StateKind::W, 2));

    // The socket opened and no offer came: 10 s from `SocketOpen`, then the same reattach.
    let mut run = Run::reach(StateKind::W);
    run.pass(3_000);
    socket_open(&mut run);
    let waited = run.tick_until_moved(500, 60_000);
    assert_eq!((waited, run.kind()), (NO_OFFER_MS, StateKind::M));
    assert_eq!(run.trace.last(), Some(&Rule::W17));
    assert!(run.launch.ended().is_none());
    // Five attaches that never see an offer spend the ladder; that is the end, with no release.
    while run.launch.ended().is_none() {
        match run.kind() {
            StateKind::M => {
                if minted(&run.tick_after(250).list).is_some() {
                    run.mint_token();
                }
            }
            StateKind::R => {
                attach(&mut run, false, false);
                socket_open(&mut run);
            }
            _ => {
                run.tick_after(500);
            }
        }
    }
    gave_up(&run, Cause::CouldNotConnect(Stage::Ladder));
    assert_eq!(run.ended().rule, Rule::M16);
    assert_eq!(run.launch.attaches(), ATTACHES);
}

/// A healthy server and host from wherever the launch is: `true` once it plays.
fn plays_from_here(run: &mut Run) -> bool {
    for _ in 0..200 {
        match run.kind() {
            StateKind::P0 => {
                run.created(record(RecordState::Running));
            }
            StateKind::P1 => {
                run.tick_after(500);
            }
            StateKind::P2 => {
                run.ev(Event::Found {
                    record: record(RecordState::Running),
                    exact: false,
                });
            }
            StateKind::H => {
                run.tick();
                run.running();
            }
            StateKind::M => mint(run),
            StateKind::R => {
                attach(run, false, false);
            }
            StateKind::W => {
                offer(run);
            }
            StateKind::A => {
                run.first_frame();
            }
            StateKind::C | StateKind::K | StateKind::E => break,
        }
    }
    run.launch.is_playing()
}

#[test]
fn a_20_s_and_a_10_min_sleep_in_each_state_on_both_clocks() {
    // The awake clock barely moves across a sleep (Q1), by nothing where the platform reports the
    // suspension and by the undetected part of the gap where the driver had to infer it (Q2).
    // The wall clock moves by all of it, and only a token's age reads that.
    let live = StateKind::ALL.iter().filter(|&&s| s != StateKind::E);
    for &kind in live {
        for sleep in [20_000, 600_000] {
            for inferred in [0, DISCONTINUITY_GAP_MS] {
                let mut run = Run::reach(kind);
                let before = run.launch.clone();
                run.asleep(sleep).pass(inferred);
                let woke = run.ev(Event::Resumed);
                let what = format!("{} after {sleep} ms (+{inferred})", kind.name());
                assert_eq!(woke.rule, Rule::X12, "{what}");
                assert!(
                    run.launch.ended().is_none(),
                    "{what}: a wake ended the launch"
                );
                // R goes back to H for a fresh record and keeps its peers; the rest stay.
                let expected = if kind == StateKind::R {
                    StateKind::H
                } else {
                    kind
                };
                assert_eq!(run.kind(), expected, "{what}");
                assert_eq!(run.launch.epoch(), before.epoch(), "{what}");
                // Every armed deadline is at least 5 s away, and none moved by more than 30 s.
                if let Some(deadline) = run.launch.deadline() {
                    assert!(deadline >= run.clock.awake_ms + WAKE_FLOOR_MS, "{what}");
                    if let Some(was) = before.deadline() {
                        assert!(deadline <= was + WAKE_PUSH_CAP_MS, "{what}");
                    }
                }
                assert!(run.releases().is_empty(), "{what}");
                // M mints from the wake itself.
                assert_eq!(minted(&woke.list).is_some(), kind == StateKind::M, "{what}");
                // A token is as old as the wall clock says: after 10 min the launch token is not
                // used, after 20 s it still is.
                if kind == StateKind::R {
                    run.tick();
                    run.running();
                    let fresh = sleep < TOKEN_USABLE_MS;
                    let next = if fresh { StateKind::R } else { StateKind::M };
                    assert_eq!(run.kind(), next, "{what}");
                }
                // And the launch goes on to play.
                let ends_itself = matches!(kind, StateKind::C | StateKind::K);
                assert_eq!(plays_from_here(&mut run), !ends_itself, "{what}");
            }
        }
    }
}

#[test]
fn a_rung_with_1_s_left_does_not_expire_on_wake_and_wakes_cannot_postpone_it_for_ever() {
    let mut run = Run::reach(StateKind::A);
    let attached = run.clock.awake_ms;
    run.pass(RUNG_SIGNALING_MS - 1_000);
    run.asleep(600_000).ev(Event::Resumed);
    run.tick_after(4_500);
    assert_eq!(run.kind(), StateKind::A, "4.5 s after the wake");
    run.tick_after(500);
    gave_up(&run, Cause::CouldNotConnect(Stage::Signaling));
    assert_eq!(run.clock.awake_ms - attached, RUNG_SIGNALING_MS + 4_000);

    // A wake every 4 s: the deadline is pushed 30 s in total and no further.
    let mut run = Run::reach(StateKind::A);
    let attached = run.clock.awake_ms;
    while run.launch.ended().is_none() {
        run.pass(4_000).asleep(60_000);
        run.ev(Event::Resumed);
        run.tick();
    }
    gave_up(&run, Cause::CouldNotConnect(Stage::Signaling));
    assert_eq!(
        run.clock.awake_ms - attached,
        RUNG_SIGNALING_MS + WAKE_PUSH_CAP_MS
    );
}

#[test]
fn a_wake_clears_the_silence_run() {
    // Review 1: the silence guard fired on the first failed poll after a resume.
    let mut run = Run::reach(StateKind::H);
    run.tick();
    run.unanswered(SilenceCause::Timeout, 0);
    run.pass(44_000);
    run.unanswered(SilenceCause::Timeout, 10_000);
    run.asleep(600_000).ev(Event::Resumed);
    assert_eq!(run.launch.contact().unanswered, 0);
    run.pass(2_000);
    run.unanswered(SilenceCause::Unreachable, 1_000);
    run.tick();
    assert_eq!(run.kind(), StateKind::H, "one failed poll after the wake");
    assert_eq!(run.launch.contact().unanswered, 1);
    // Without the wake the same third failure is the guard.
    let mut run = Run::reach(StateKind::H);
    run.unanswered(SilenceCause::Timeout, 0);
    run.pass(44_000);
    run.unanswered(SilenceCause::Timeout, 10_000);
    run.pass(2_000);
    run.unanswered(SilenceCause::Unreachable, 1_000);
    run.tick();
    gave_up(&run, Cause::LostContact);
}

/// A control plane that accepts connections and answers nothing: every request runs to its limit.
/// Its own blocking call explains the gap, so there is no `Resumed` (Q2). Returns the awake time
/// until the launch ended.
fn hang(run: &mut Run) -> Ms {
    let started = run.clock.awake_ms;
    let mut from = run.actions.len();
    let in_flight = matches!(
        run.launch.state(),
        State::P0
            | State::K {
                post_in_flight: true,
                ..
            }
    );
    if in_flight {
        run.pass(POST_LIMIT_MS).ev(Event::LaunchUnknown);
    }
    while run.launch.ended().is_none() {
        assert!(run.clock.awake_ms - started < 600_000, "{}", run.ids());
        let asked: Vec<Action> = run.actions[from..].to_vec();
        from = run.actions.len();
        let mut waited = false;
        for action in asked {
            let silence = Silence {
                sent_awake_ms: run.clock.awake_ms,
                cause: SilenceCause::Timeout,
            };
            waited = true;
            match action {
                Action::Poll { .. } | Action::Mint { .. } => {
                    let of = match action {
                        Action::Mint { kind, .. } => Asked::Mint(kind),
                        _ => Asked::Read,
                    };
                    run.pass(REQUEST_LIMIT_MS).ev(Event::Unanswered {
                        id: ID.to_owned(),
                        of,
                        silence,
                    });
                }
                Action::Discover => {
                    run.pass(REQUEST_LIMIT_MS).ev(Event::DiscoveryFailed {
                        silence: Some(silence),
                    });
                }
                Action::Post => {
                    run.pass(POST_LIMIT_MS).ev(Event::LaunchUnknown);
                }
                // The engine takes the command; its dial to the control plane hangs.
                Action::Attach { .. } => {
                    run.attached(false, false);
                    run.pass(REQUEST_LIMIT_MS).send(EventKind::SocketLost);
                }
                _ => waited = false,
            }
        }
        if !waited {
            run.pass(500);
        }
        run.tick();
    }
    run.clock.awake_ms - started
}

#[test]
fn a_hung_control_plane_ends_every_state_and_releases_nothing() {
    use StateKind as S;
    let lost = Cause::LostContact;
    let rung = Cause::CouldNotConnect(Stage::Signaling);
    // (state, how it ends, by when). H and M check the guard on every Tick: three requests and
    // 45 s, so a hung control plane ends inside 60 s (L16), and the card names the link, not the
    // mint. W and A are bounded by their rung. C by its 2 s, K by its 30 s.
    let cases = [
        (S::P0, Outcome::GaveUp, lost, 90_000),
        (S::P1, Outcome::GaveUp, lost, 95_000),
        (S::P2, Outcome::GaveUp, lost, 60_000),
        (S::H, Outcome::GaveUp, lost, 60_000),
        (S::M, Outcome::GaveUp, lost, 60_000),
        (S::R, Outcome::GaveUp, lost, 70_000),
        (S::W, Outcome::GaveUp, rung, 31_000),
        (S::A, Outcome::GaveUp, rung, 31_000),
        (
            S::C,
            Outcome::GaveUp,
            Cause::HostClosed(Read::Unknown),
            2_500,
        ),
        (S::K, Outcome::UserCancel, Cause::CancelUnconfirmed, 61_000),
    ];
    for (kind, outcome, cause, within) in cases {
        let mut run = Run::reach(kind);
        let took = hang(&mut run);
        let ended = run.ended();
        assert_eq!(
            (ended.outcome, ended.cause),
            (outcome, cause),
            "{}",
            kind.name()
        );
        assert!(took <= within, "{} took {took} ms", kind.name());
        assert!(run.releases().is_empty(), "{}", kind.name());
    }
    // In H the two guards are both needed: three requests are not enough before 45 s.
    let mut run = Run::reach(S::H);
    let took = hang(&mut run);
    assert!((50_000..=50_500).contains(&took), "{took}");
    assert_eq!(run.launch.contact().unanswered, 5);
    assert_eq!(run.ended().rule, Rule::H7);
    assert_eq!(run.ended().silence, Some(SilenceCause::Timeout));
}

#[test]
fn two_certificate_failures_in_a_row_are_the_trust_problem() {
    for kind in [StateKind::H, StateKind::M] {
        let mut run = Run::reach(kind);
        run.unanswered(SilenceCause::Certificate, 0);
        run.tick();
        assert_eq!(run.kind(), kind, "one is not enough");
        run.unanswered(SilenceCause::Timeout, 0);
        run.unanswered(SilenceCause::Certificate, 0);
        run.tick();
        assert_eq!(run.kind(), kind, "not in a row");
        run.unanswered(SilenceCause::Certificate, 0);
        run.tick();
        gave_up(&run, Cause::Trust);
        assert_eq!(
            run.card().actions,
            [CardAction::CheckAgain, CardAction::Back]
        );
    }
    // In P1 a `POST` that could not be sent twice for the certificate.
    let mut run = Run::launch();
    for _ in 0..2 {
        run.ev(Event::LaunchNotSent {
            cause: SilenceCause::Certificate,
        });
        run.tick_after(500);
    }
    // No session was made, so the card says so; the certificate is the cause it words.
    assert_eq!(run.ended().cause, Cause::NotSent);
    assert_eq!(run.ended().silence, Some(SilenceCause::Certificate));
}

#[test]
fn a_control_plane_restart_while_held_asks_offers_only_for_a_pc_with_no_live_peer() {
    // The restart is shorter than the guard: ridden out, nothing released.
    let mut run = Run::reach(StateKind::H);
    for _ in 0..2 {
        run.tick_after(5_000);
        run.unanswered(SilenceCause::Unreachable, 0);
    }
    run.tick_after(5_000);
    run.waiting(RecordState::Starting);
    assert_eq!(run.launch.contact().unanswered, 0);
    // `running`, long after the launch token: the mint answers 503 while the agent reconnects.
    run.pass(60_000).tick();
    run.running();
    run.tick();
    mint_503(&mut run);
    mint(&mut run);
    assert!(
        asked(&run.actions).is_empty(),
        "nothing is asked before the attach"
    );
    // The kept offers were lost with the restart: `restart_ice` at attach, for each `pc`.
    assert_eq!(
        asked(&attach(&mut run, false, false).list),
        [Pc::Video, Pc::Audio]
    );
    assert_eq!(run.kind(), StateKind::W);
    assert!(run.releases().is_empty());

    // A reattach that kept a live audio peer asks for video only.
    let mut run = Run::reach(StateKind::A);
    run.send(EventKind::SocketLost);
    mint(&mut run);
    assert_eq!(asked(&attach(&mut run, false, true).list), [Pc::Video]);

    // A reattach that kept a connected video peer asks nothing (`signaling.md`: a client MUST NOT
    // send `restart_ice` on that attach), stays in its epoch and goes straight to A, on Decode.
    let mut run = Run::reach(StateKind::A);
    connected(&mut run);
    let epoch = run.launch.epoch();
    run.send(EventKind::SocketLost);
    mint(&mut run);
    let on_attach = attach(&mut run, true, true);
    assert!(asked(&on_attach.list).is_empty());
    assert_eq!((run.kind(), run.launch.epoch()), (StateKind::A, epoch));
    assert!(matches!(
        run.launch.state(),
        State::A {
            rung: Rung::Decode,
            ..
        }
    ));

    // The engine kept a video peer the machine saw die: not live, so it is asked.
    let mut run = Run::reach(StateKind::A);
    connected(&mut run);
    let stamp = run.stamp();
    run.ev(Event::PeersLost { stamp });
    mint(&mut run);
    let on_attach = attach(&mut run, true, true);
    assert_eq!(asked(&on_attach.list), [Pc::Video]);
    assert_eq!((run.kind(), run.launch.epoch()), (StateKind::W, epoch + 1));
}

#[test]
fn a_401_403_404_and_426_mean_what_their_route_says() {
    use Cause as C;
    use Outcome as O;
    use StateKind as S;
    let refusal = |status| Event::LaunchFinal {
        refusal: answer(status, "refused"),
    };
    let mint_403 = Event::MintRetry {
        id: ID.to_owned(),
        error: answer(403, "forbidden"),
        route: TokenKind::Signaling,
        retry_after_ms: None,
    };
    let update = || Event::UpdateRequired {
        versions: Versions::default(),
    };
    let failed = || Event::DiscoveryFailed { silence: None };
    // (the state the route is asked from, its answer as C3 maps it, the rule, the end if any).
    type Case = (S, Event, Rule, Option<(O, C)>);
    let cases: Vec<Case> = vec![
        // POST /v1/sessions
        (
            S::P0,
            Event::Unauthorized { session: None },
            Rule::X4,
            Some((O::GaveUp, C::SignIn)),
        ),
        (
            S::P0,
            refusal(403),
            Rule::P0_3,
            Some((O::Rejected, C::Rejected)),
        ),
        (
            S::P0,
            refusal(404),
            Rule::P0_3,
            Some((O::Rejected, C::Rejected)),
        ),
        (
            S::P0,
            update(),
            Rule::X3,
            Some((O::GaveUp, C::UpdateRequired)),
        ),
        // GET /v1/sessions/{id}
        (
            S::H,
            Event::Unauthorized { session: None },
            Rule::X4,
            Some((O::GaveUp, C::SignIn)),
        ),
        (
            S::H,
            Event::PollForbidden { id: ID.to_owned() },
            Rule::X8,
            Some((O::GaveUp, C::AccessRefused)),
        ),
        (
            S::H,
            Event::Gone { id: ID.to_owned() },
            Rule::X6,
            Some((O::ServerEnd, C::Gone)),
        ),
        (
            S::H,
            update(),
            Rule::X3,
            Some((O::GaveUp, C::UpdateRequired)),
        ),
        // the token routes
        (
            S::M,
            Event::Unauthorized { session: None },
            Rule::X4,
            Some((O::GaveUp, C::SignIn)),
        ),
        // A `403` on the signaling mint is no state a retry can mend: it fails at once.
        (
            S::M,
            mint_403,
            Rule::M2,
            Some((O::GaveUp, C::CouldNotConnect(Stage::Mint))),
        ),
        (
            S::M,
            Event::Gone { id: ID.to_owned() },
            Rule::X6,
            Some((O::ServerEnd, C::Gone)),
        ),
        (
            S::M,
            update(),
            Rule::X3,
            Some((O::GaveUp, C::UpdateRequired)),
        ),
        // GET /v1/sessions, in P2…
        (
            S::P2,
            Event::Unauthorized { session: None },
            Rule::X4,
            Some((O::GaveUp, C::SignIn)),
        ),
        (S::P2, failed(), Rule::P2_3, None),
        (
            S::P2,
            update(),
            Rule::X3,
            Some((O::GaveUp, C::UpdateRequired)),
        ),
        // …and in K, where the player has already left: the problem is shown, nothing more.
        (
            S::K,
            Event::Unauthorized { session: None },
            Rule::K9,
            Some((O::UserCancel, C::SignIn)),
        ),
        (S::K, failed(), Rule::K8, None),
        (
            S::K,
            update(),
            Rule::K10,
            Some((O::UserCancel, C::UpdateRequired)),
        ),
    ];
    for (kind, event, rule, end) in cases {
        let mut run = Run::reach(kind);
        let what = format!("{} {:?}", kind.name(), event);
        assert_eq!(run.ev(event).rule, rule, "{what}");
        let ended = run.launch.ended().map(|e| (e.outcome, e.cause));
        assert_eq!(ended, end, "{what}");
        assert!(run.releases().is_empty(), "{what}");
    }
    // The cards: sign in and update first; a 403 on the read offers no Rejoin.
    let mut run = Run::reach(S::A);
    run.send(EventKind::PollForbidden);
    assert_eq!(run.card().actions, [CardAction::Back]);
    // A 404 on a mint is the session's end, in any state that has an id.
    for kind in [S::H, S::M, S::R, S::W, S::A, S::C] {
        let mut run = Run::reach(kind);
        assert_eq!(run.send(EventKind::Gone).rule, Rule::X6);
        assert_eq!(run.card().actions, [CardAction::TryAgain]);
    }
}

#[test]
fn a_409_transport_unavailable_before_and_after_running() {
    // Before `running` the same 409 can be temporary (CN-1), so M is never entered there: a held
    // launch mints nothing, and the answer, if one arrived anyway, changes nothing.
    let mut run = Run::launch();
    run.created(webtransport(RecordState::Assigned));
    for _ in 0..60 {
        run.tick_after(1_000);
        run.waiting(RecordState::Starting);
    }
    assert!(run
        .actions
        .iter()
        .all(|a| matches!(a, Action::Post | Action::Poll { .. })));
    let early = run.ev(Event::MintTransportUnavailable {
        id: ID.to_owned(),
        error: answer(409, "transport_unavailable"),
    });
    assert_eq!(early.rule, Rule::Default(StateKind::H));
    assert_eq!(run.launch.want(), Transport::WebTransport);
    // At `running` the transport token is minted, and there the 409 means: use WebRTC.
    run.running();
    assert_eq!(minted(&run.tick().list), Some(TokenKind::Transport));
    let late = run.ev(Event::MintTransportUnavailable {
        id: ID.to_owned(),
        error: answer(409, "transport_unavailable"),
    });
    assert_eq!((late.rule, run.kind()), (Rule::M5, StateKind::M));
    assert_eq!(run.launch.want(), Transport::WebRtc);
    // WebTransport was wanted and is given up: that is a fallback, and it is reported.
    assert_eq!(fallbacks(&run), ["connect_failed"]);
    // The launch's signaling token is long past 55 s: mint one.
    assert_eq!(minted(&run.tick().list), Some(TokenKind::Signaling));
    run.mint_token();
    run.tick();
    assert_eq!(attaches(&run), [Transport::WebRtc]);
    // A second such answer, for a mint the launch no longer waits on, reports nothing more.
    let mut again = Run::reach(StateKind::M);
    again.ev(Event::MintTransportUnavailable {
        id: ID.to_owned(),
        error: answer(409, "transport_unavailable"),
    });
    assert!(fallbacks(&again).is_empty());
    assert_eq!(again.kind(), StateKind::M);
}

#[test]
fn a_usable_launch_token_is_used_when_the_transport_mint_is_given_up() {
    // `running` 52 s after the launch answer: the transport token has under 5 s left, so a fresh
    // one is minted; the signaling token is still usable.
    let held = || {
        let mut run = Run::launch();
        run.created(webtransport(RecordState::Assigned));
        run.pass(52_000).running();
        assert_eq!(minted(&run.tick().list), Some(TokenKind::Transport));
        run
    };
    // M.5: `409 transport_unavailable`. No signaling mint: R on the launch token.
    let mut run = held();
    let done = run.ev(Event::MintTransportUnavailable {
        id: ID.to_owned(),
        error: answer(409, "transport_unavailable"),
    });
    assert_eq!((done.rule, run.kind()), (Rule::M5, StateKind::R));
    run.tick();
    assert_eq!(attaches(&run), [Transport::WebRtc]);
    assert_eq!(run.count(|a| matches!(a, Action::Mint { .. })), 1);
    assert_eq!(fallbacks(&run), ["connect_failed"]);
    // M.16: the mint has not answered with a token in 10 s... but the launch token is 62 s old by
    // then, so that path mints. With a mint that starts late it is still usable:
    let mut run = Run::launch();
    run.created(webtransport(RecordState::Assigned));
    run.pass(40_000).running();
    assert_eq!(
        run.kind(),
        StateKind::R,
        "the transport token has 15 s left"
    );
    attach(&mut run, false, false);
    run.wt_retryable(WtRetry::StreamLost);
    assert_eq!(run.kind(), StateKind::M, "one fresh transport token");
    while run.kind() == StateKind::M {
        if minted(&run.tick_after(500).list) == Some(TokenKind::Transport) {
            mint_503(&mut run);
        }
    }
    assert_eq!(
        (run.trace.last(), run.kind()),
        (Some(&Rule::M16), StateKind::R)
    );
    assert_eq!(fallbacks(&run), ["connect_timeout"]);
    assert_eq!(
        run.count(|a| matches!(
            a,
            Action::Mint {
                kind: TokenKind::Signaling,
                ..
            }
        )),
        0
    );
    run.tick();
    assert_eq!(attaches(&run), [Transport::WebTransport, Transport::WebRtc]);
}

#[test]
fn a_transport_mint_that_fails_for_10_s_falls_back_to_webrtc() {
    // Review 2, M4.
    let mut run = Run::launch();
    run.created(webtransport(RecordState::Assigned));
    run.pass(60_000).running();
    let entered = run.clock.awake_ms;
    while fallbacks(&run).is_empty() {
        let beat = run.tick_after(250);
        match minted(&beat.list) {
            Some(TokenKind::Transport) => {
                mint_503(&mut run);
            }
            Some(TokenKind::Signaling) => break,
            None => {}
        }
    }
    assert_eq!(run.clock.awake_ms - entered, TRANSPORT_MINT_FALLBACK_MS);
    assert_eq!(fallbacks(&run), ["connect_timeout"]);
    assert_eq!(run.launch.want(), Transport::WebRtc);
    assert_eq!(run.trace.last(), Some(&Rule::M16));
    assert_eq!(
        minted(&run.actions[run.actions.len() - 1..]),
        Some(TokenKind::Signaling)
    );
    run.mint_token();
    run.tick();
    assert_eq!(attaches(&run), [Transport::WebRtc]);
    assert_eq!(run.launch.attaches(), 0, "no attach was spent on the way");
}

#[test]
fn a_slow_session_not_ready_falls_back_inside_the_rung_and_reports_connect_timeout() {
    // Review 1, finding 5: slow `session_not_ready` once lost to the Signaling rung.
    let mut run = Run::launch();
    run.created(webtransport(RecordState::Running));
    let beat = run.tick();
    assert!(matches!(
        beat.list[..],
        [Action::Attach {
            transport: Transport::WebTransport,
            connect_within_ms: Some(WEBTRANSPORT_CONNECT_MS),
            ..
        }]
    ));
    let attached = run.clock.awake_ms;
    let media = run.launch.media_deadline();
    assert!(
        asked(&run.attached(false, false).list).is_empty(),
        "no offers on WebTransport"
    );
    assert_eq!(run.kind(), StateKind::A);
    // The retries are inside the engine's 15 s and are `Minor` here: not counted.
    for _ in 0..14 {
        run.pass(1_000).ev(Event::Minor);
        run.tick();
    }
    // The engine's deadline passes; it closes WebTransport, then reports. A spent retry budget
    // reports `connect_timeout` too (CN-6).
    run.pass(1_000)
        .wt_fallback(FallbackReason::RetryBudgetSpent);
    assert_eq!(fallbacks(&run), ["connect_timeout"]);
    assert_eq!(FallbackReason::DeadlinePassed.wire(), "connect_timeout");
    // The launch's signaling token is 15 s old and unused: R, and the WebRTC attach gets a fresh
    // Signaling rung under the same media deadline.
    assert_eq!(
        (run.kind(), run.launch.want()),
        (StateKind::R, Transport::WebRtc)
    );
    attach(&mut run, false, false);
    run.tick_after(RUNG_SIGNALING_MS - 15_000);
    assert_eq!(run.kind(), StateKind::W, "30 s after the first attach");
    assert_eq!(run.clock.awake_ms - attached, RUNG_SIGNALING_MS);
    assert_eq!(run.launch.media_deadline(), media);
    assert_eq!(attaches(&run), [Transport::WebTransport, Transport::WebRtc]);
    assert!(plays_from_here(&mut run));
    assert!(
        run.ids().starts_with("P0.1 R.14 R.1 X2 A.19"),
        "{}",
        run.ids()
    );
    assert!(
        run.ids().contains("A.15 R.14 R.1 W.17 W.1 A.3"),
        "{}",
        run.ids()
    );

    // What is left of the token bounds the handshake when that is less than 15 s (D6).
    let mut run = Run::launch();
    run.created(webtransport(RecordState::Assigned));
    run.pass(49_000).running();
    let beat = run.tick();
    assert!(
        matches!(
            beat.list[..],
            [Action::Attach {
                connect_within_ms: Some(6_000),
                ..
            }]
        ),
        "{:?}",
        beat.list
    );
}

#[test]
fn a_transport_token_with_under_5_s_left_is_not_attached() {
    // A 54.5 s old token would get 500 ms to connect and then lose WebTransport for the whole
    // launch. It is not usable: a fresh one is minted.
    for (age, usable) in [(49_999, true), (50_000, false), (54_500, false)] {
        let mut run = Run::launch();
        run.created(webtransport(RecordState::Assigned));
        run.pass(age).running();
        let expected = if usable { StateKind::R } else { StateKind::M };
        assert_eq!(run.kind(), expected, "a transport token {age} ms old");
        if !usable {
            assert_eq!(minted(&run.tick().list), Some(TokenKind::Transport));
            assert!(fallbacks(&run).is_empty());
        }
    }
    // A token that ages past the limit while R waits out a backoff goes back to M at R.14.
    let mut run = Run::launch();
    run.created(webtransport(RecordState::Running));
    run.pass(WEBTRANSPORT_TOKEN_MIN_LEFT_MS * 10).tick();
    assert_eq!(
        (run.trace.last(), run.kind()),
        (Some(&Rule::R14), StateKind::M)
    );
}

#[test]
fn a_token_is_unusable_at_55_s_exactly() {
    // D2: usable while it was received less than 55 s ago.
    for (age, usable) in [(TOKEN_USABLE_MS - 1, true), (TOKEN_USABLE_MS, false)] {
        let mut run = Run::launch();
        run.created(record(RecordState::Assigned));
        run.pass(age).running();
        let expected = if usable { StateKind::R } else { StateKind::M };
        assert_eq!(run.kind(), expected, "a signaling token {age} ms old");
    }
}

#[test]
fn an_auth_failed_webtransport_gets_one_fresh_token_then_falls_back() {
    let mut run = Run::launch();
    run.created(webtransport(RecordState::Running));
    attach(&mut run, false, false);
    let first = run.launch.epoch();
    // `auth_failed`: mint a transport token, once per launch.
    run.wt_retryable(WtRetry::AuthFailed);
    assert_eq!(run.kind(), StateKind::M);
    assert_eq!(minted(&run.tick().list), Some(TokenKind::Transport));
    run.mint_token();
    attach(&mut run, false, false);
    // A new WebTransport connection is a new peer generation (Q7): the first one's late events
    // are stale and cannot advance this attach's rung.
    assert_eq!(run.launch.epoch(), first + 1);
    let late = Stamp {
        epoch: first,
        queued_awake_ms: run.clock.awake_ms,
    };
    assert_eq!(run.ev(Event::VideoConnected { stamp: late }).rule, Rule::X1);
    assert!(matches!(
        run.launch.state(),
        State::A {
            rung: Rung::Signaling,
            ..
        }
    ));
    // The second time: fall back, and say why.
    run.wt_retryable(WtRetry::AuthFailed);
    assert_eq!(fallbacks(&run), ["auth_failed"]);
    assert_eq!(
        (run.kind(), run.launch.want()),
        (StateKind::R, Transport::WebRtc)
    );
    attach(&mut run, false, false);
    offer(&mut run);
    // A late report about the closed WebTransport must not drop the WebRTC attach.
    let state = run.launch.state().clone();
    let stamp = run.stamp();
    for event in [
        Event::WtFallback {
            reason: FallbackReason::StreamLost,
            stamp,
        },
        Event::WtRetryable {
            cause: WtRetry::StreamLost,
            stamp,
        },
    ] {
        run.ev(event);
        assert_eq!(run.launch.state(), &state);
    }
    assert_eq!(fallbacks(&run).len(), 1);
    assert_eq!(
        run.ids(),
        "P0.1 R.14 R.1 A.14 M.16 M.1 R.14 R.1 X1 A.14 R.14 R.1 W.1 A.15 A.14"
    );
}

#[test]
fn takeover_refusals_hold_video_and_the_sixth_ends() {
    // In A: each refusal holds video for 60 s and stops the rung clock and the media deadline
    // with it. The Signaling rung (30 s) would have expired five times over.
    let mut run = Run::reach(StateKind::A);
    let media = run.launch.media_deadline().expect("armed");
    for refusal in 1..=5 {
        let held = run.send(EventKind::VideoRefused);
        assert_eq!(held.rule, Rule::A10);
        let until = run.clock.awake_ms + VIDEO_HOLD_MS;
        assert_eq!(
            held.list,
            [Action::HoldVideoRestarts {
                until_awake_ms: until
            }]
        );
        assert_eq!(
            run.launch.media_deadline(),
            Some(media + refusal * VIDEO_HOLD_MS)
        );
        run.tick_after(VIDEO_HOLD_MS - 1_000);
        assert_eq!(run.kind(), StateKind::A);
        assert_eq!(
            run.count(|a| *a == Action::RequestVideoOffer),
            refusal as usize - 1
        );
        // The hold is due: the video offer is asked once and the clock resumes.
        run.tick_after(1_000);
        run.tick_after(1_000);
        assert_eq!(
            run.count(|a| *a == Action::RequestVideoOffer),
            refusal as usize
        );
        // Audio refusals are the audio path's and `Minor` here: they count for nothing.
        run.ev(Event::Minor);
        assert_eq!(run.launch.refusals(), refusal as u32);
    }
    // The sixth: the host would not hand it over. The session keeps running; nothing is released.
    run.send(EventKind::VideoRefused);
    gave_up(&run, Cause::TakeoverRefused);
    assert_eq!(run.card().actions, [CardAction::Rejoin, CardAction::Back]);
    assert_eq!(run.card().claim, Claim::Live);

    // In M and in R: as A.10, and no attach goes out before the hold is due.
    for kind in [StateKind::M, StateKind::R] {
        let mut run = Run::reach(kind);
        let rule = run.send(EventKind::VideoRefused).rule;
        assert_eq!(
            rule,
            if kind == StateKind::M {
                Rule::M13
            } else {
                Rule::R12
            }
        );
        let held = run.clock.awake_ms;
        while attaches(&run).is_empty() {
            match run.kind() {
                StateKind::M => mint(&mut run),
                _ => {
                    run.tick_after(500);
                }
            }
        }
        let waited = run.clock.awake_ms - held;
        assert!(
            (VIDEO_HOLD_MS..=VIDEO_HOLD_MS + 500).contains(&waited),
            "{}: attached {waited} ms after the refusal",
            kind.name()
        );
        assert!(run.launch.ended().is_none());
    }

    // Abandoned: this device's answer was not usable; not retried.
    for kind in [StateKind::M, StateKind::R, StateKind::A] {
        let mut run = Run::reach(kind);
        run.send(EventKind::VideoAbandoned);
        gave_up(&run, Cause::TakeoverAbandoned);
    }
}

#[test]
fn a_frame_on_the_deadline_beat_and_on_a_reattach_beat_wins() {
    // Q3: the media drain is stepped before `Tick`, so a frame queued in budget wins the beat on
    // which its rung expires.
    let mut run = Run::reach(StateKind::A);
    run.pass(RUNG_SIGNALING_MS);
    let mut late = run.clone();
    run.first_frame();
    run.tick();
    assert!(run.launch.is_playing());
    assert!(run.ids().ends_with("A.3 ·"));
    // The other order is the give-up, which is why the order is fixed.
    late.tick();
    late.first_frame();
    gave_up(&late, Cause::CouldNotConnect(Stage::Signaling));

    // The same on the media deadline, in H.
    let mut run = Run::reach(StateKind::A);
    connected(&mut run);
    run.send(EventKind::SocketLost);
    run.mint_token();
    run.ev(Event::Resumed);
    run.pass(MEDIA_DEADLINE_MS + WAKE_PUSH_CAP_MS);
    run.first_frame();
    run.tick();
    assert!(run.launch.is_playing());

    // A reattach beat: `Tick` asks for the attach, the fence drain finds the kept peer's frame,
    // and the launch is no longer in R, so the driver drops the attach (Q3).
    let mut run = Run::reach(StateKind::A);
    connected(&mut run);
    run.send(EventKind::SocketLost);
    mint(&mut run);
    while attaches(&run).len() < 2 {
        run.tick_after(250);
    }
    assert_eq!(run.first_frame().rule, Rule::R7);
    assert!(run.launch.is_playing());
    // An answer to an attach that went out anyway is absorbed.
    assert_eq!(run.attached(true, true).rule, Rule::Default(StateKind::E));
    assert_eq!(run.launch.attaches(), 1);
}

#[test]
fn cancel_and_backgrounding_in_every_state_for_a_launch_and_for_a_rejoin() {
    use StateKind as S;
    // Escape, loader Cancel, Leave, quit, window close, sign-out and backgrounding are one
    // event, `Cancel` (G4): they release a session this Press created, in every state.
    for &kind in StateKind::ALL {
        for event in [Event::Cancel, Event::End] {
            let mut run = Run::reach(kind);
            let stopped = run.count(|a| *a == Action::StopEngine);
            let done = run.ev(event.clone());
            let what = format!("{} {:?}", kind.name(), event);
            match kind {
                // The POST is unresolved: K finds out what it made.
                S::P0 | S::P2 => {
                    assert_eq!(run.kind(), S::K, "{what}");
                    assert!(done.list.is_empty(), "{what}");
                }
                // No session was created: nothing to release.
                S::P1 => {
                    assert_eq!(run.ended().outcome, Outcome::UserCancel, "{what}");
                    assert!(run.releases().is_empty(), "{what}");
                }
                S::K | S::E => {
                    assert_eq!(run.kind(), kind, "{what}");
                    assert!(done.list.is_empty(), "{what}");
                }
                _ => {
                    assert_eq!(run.ended().outcome, Outcome::UserCancel, "{what}");
                    assert_eq!(run.releases(), [ID], "{what}");
                    assert!(run.ended().released, "{what}");
                    // The engine is stopped once: C had already stopped it.
                    assert_eq!(run.count(|a| *a == Action::StopEngine), 1, "{what}");
                    assert_eq!(stopped, usize::from(kind == S::C), "{what}");
                    // The player's own end shows nothing.
                    assert!(!run.actions.iter().any(|a| matches!(a, Action::Publish(_))));
                }
            }
        }
    }
    // On a rejoin they detach, in every state before the first frame. Only End session releases.
    for kind in [S::H, S::M, S::R, S::W, S::A, S::C] {
        let mut run = Run::reach_rejoined(kind);
        assert_eq!(run.ev(Event::Cancel).rule, Rule::X10);
        assert_eq!(run.ended().outcome, Outcome::Detached, "{}", kind.name());
        assert!(run.releases().is_empty(), "{}", kind.name());
        assert_eq!(run.count(|a| *a == Action::Detach { id: ID.to_owned() }), 1);
        assert_eq!(run.count(|a| *a == Action::StopEngine), 1);

        let mut run = Run::reach_rejoined(kind);
        assert_eq!(run.ev(Event::End).rule, Rule::X11);
        assert_eq!(run.ended().outcome, Outcome::UserCancel);
        assert_eq!(run.releases(), [ID], "{}", kind.name());
    }
    // A second Cancel, or an End after a Cancel, releases nothing more: E absorbs it. The card of
    // an ended launch reaches the release executor another way (G1).
    let mut run = Run::reach(S::A);
    run.ev(Event::Cancel);
    run.ev(Event::End);
    run.ev(Event::Cancel);
    assert_eq!(run.releases(), [ID]);
}

#[test]
fn a_rejoin_attaches_the_webrtc_tail_to_any_session_and_reports_no_fallback() {
    // D7: a WebTransport session is rejoined over WebRTC.
    let mut run = Run::rejoin();
    run.ev(Event::RecordRunning {
        record: webtransport(RecordState::Running),
    });
    assert_eq!(minted(&run.tick().list), Some(TokenKind::Signaling));
    run.mint_token();
    run.tick();
    assert_eq!(attaches(&run), [Transport::WebRtc]);
    assert!(fallbacks(&run).is_empty());
    assert_eq!(run.ids(), "H.2 M.16 M.1 R.14");
    // A launch whose `transport` this build cannot play does the same, and releases nothing
    // (G3: ACC-41's automatic release goes).
    let mut run = Run::launch();
    run.created(Record {
        transport: Served::Unplayable,
        ..record(RecordState::Running)
    });
    run.tick();
    assert_eq!(attaches(&run), [Transport::WebRtc]);
    assert!(run.releases().is_empty() && fallbacks(&run).is_empty());
}

#[test]
fn running_arms_one_media_deadline_wherever_it_arrives_and_it_survives_a_hold() {
    // P0.1, P2.1 and H.2 each arm it.
    let mut by_post = Run::launch();
    by_post.created(record(RecordState::Running));
    let mut by_discovery = Run::launch();
    by_discovery.ev(Event::LaunchUnknown);
    by_discovery.ev(Event::Found {
        record: record(RecordState::Running),
        exact: false,
    });
    assert_eq!(by_discovery.kind(), StateKind::M, "there is no token");
    let mut by_poll = Run::rejoin();
    by_poll.running();
    for run in [&by_post, &by_discovery, &by_poll] {
        assert_eq!(
            run.launch.media_deadline(),
            Some(run.clock.awake_ms + MEDIA_DEADLINE_MS)
        );
        assert_eq!(run.launch.attaches(), 0, "a full ladder");
    }
    // A return to a held state keeps it (M.6), and a later `running` does not re-arm it.
    let mut run = by_poll;
    let armed = run.launch.media_deadline();
    run.pass(20_000).waiting(RecordState::Starting);
    assert_eq!(
        (run.trace.last(), run.kind()),
        (Some(&Rule::M6), StateKind::H)
    );
    run.pass(20_000).running();
    assert_eq!(run.launch.media_deadline(), armed);
    // It ends a launch that never connects, from whichever state holds it then: here M, whose
    // own mint wait was armed 40 s later and would have run 10 s longer.
    let waited = run.tick_until_moved(1_000, 400_000);
    assert_eq!(waited, MEDIA_DEADLINE_MS - 40_000);
    gave_up(&run, Cause::CouldNotConnect(Stage::MediaDeadline));
    assert_eq!(run.ended().rule, Rule::M16);
    let mut run = Run::reach(StateKind::R);
    run.ev(Event::Resumed);
    run.tick_until_moved(1_000, 400_000);
    gave_up(&run, Cause::CouldNotConnect(Stage::MediaDeadline));
    assert_eq!(run.ended().rule, Rule::H7);
}

#[test]
fn a_blip_keeps_rung_and_clock_and_a_closed_epoch_cannot_advance_the_rung() {
    let mut run = Run::reach(StateKind::A);
    connected(&mut run);
    let state = run.launch.state().clone();
    assert!(matches!(
        state,
        State::A {
            rung: Rung::Decode,
            ..
        }
    ));
    // ICE blips and recoveries, audio, trickle: `Minor`. Repeats change nothing (Q8).
    run.pass(5_000).ev(Event::Minor);
    connected(&mut run);
    assert_eq!(run.launch.state(), &state);
    // Old decode metrics from a retired pipeline (#126).
    let stale = Stamp {
        epoch: run.launch.epoch() - 1,
        queued_awake_ms: run.clock.awake_ms,
    };
    let done = run.ev(Event::Decoded { stamp: stale });
    assert_eq!((done.rule, done.stale_epoch), (Rule::X1, Some(stale.epoch)));
    assert_eq!(run.launch.state(), &state);
    // The Decode rung runs from the connection's queue time: 20 s.
    run.tick_after(14_999);
    assert_eq!(run.kind(), StateKind::A);
    run.tick_after(1);
    gave_up(&run, Cause::CouldNotConnect(Stage::Decode));

    // A decode sample implies the connection: Presentation, 5 s from its queue time (Q4).
    let mut run = Run::reach(StateKind::A);
    run.pass(3_000);
    let queued = Stamp {
        epoch: run.launch.epoch(),
        queued_awake_ms: run.clock.awake_ms - 2_000,
    };
    run.ev(Event::Decoded { stamp: queued });
    assert!(run.launch.peers_alive());
    run.tick_after(2_999);
    assert_eq!(run.kind(), StateKind::A);
    run.tick_after(1);
    gave_up(&run, Cause::CouldNotConnect(Stage::Presentation));
    assert_eq!(run.ids(), "P0.1 R.14 R.1 W.1 A.2 A.19 A.19");
}

#[test]
fn a_retry_after_and_any_status_are_contact_not_silence() {
    // Review 1 and 2: `Retry-After`, and HTTP errors without it, were counted as silence.
    let mut run = Run::reach(StateKind::H);
    run.unanswered(SilenceCause::Timeout, 0);
    run.pass(50_000);
    run.unanswered(SilenceCause::Timeout, 0);
    stateless(&mut run, Some(5_000));
    assert_eq!(run.launch.contact(), Contact::default());
    // The next poll waits the server's `Retry-After`…
    assert_eq!(polls(&run.tick_after(4_999).list), 0);
    assert_eq!(polls(&run.tick_after(1).list), 1);
    // …60 s at most, however long it asks for.
    stateless(&mut run, Some(3_600_000));
    assert_eq!(polls(&run.tick_after(RETRY_AFTER_CAP_MS - 1).list), 0);
    assert_eq!(polls(&run.tick_after(1).list), 1);
    assert_eq!(run.kind(), StateKind::H);
    // Any status line is contact, whatever the status: a mint error too.
    let mut run = Run::reach(StateKind::M);
    run.unanswered(SilenceCause::Timeout, 0);
    run.unanswered(SilenceCause::Timeout, 0);
    run.ev(Event::MintRetry {
        id: ID.to_owned(),
        error: answer(500, "internal"),
        route: TokenKind::Signaling,
        retry_after_ms: None,
    });
    assert_eq!(run.launch.contact(), Contact::default());
}

#[test]
fn a_refusal_is_waited_out_inside_the_admission_deadline() {
    let refused = |run: &mut Run, retry_after_ms| {
        run.ev(Event::LaunchRetryable {
            refusal: answer(503, "capacity_exhausted"),
            retry_after_ms,
        })
    };
    // With the server's `Retry-After`: the wait is the server's, and the deadline grows by it.
    let mut run = Run::launch();
    let admission = run.launch.admission_deadline().expect("armed by the Press");
    refused(&mut run, Some(20_000));
    assert_eq!(run.launch.admission_deadline(), Some(admission + 20_000));
    assert_eq!(run.tick_until_moved(500, 60_000), 20_000);
    assert_eq!(
        (run.kind(), run.count(|a| *a == Action::Post)),
        (StateKind::P0, 2)
    );
    // An absurd hint buys 10 min of grace at most and waits 60 s at most.
    refused(&mut run, Some(u64::MAX));
    assert_eq!(
        run.launch.admission_deadline(),
        Some(admission + ADMISSION_GRACE_CAP_MS)
    );
    assert_eq!(run.tick_until_moved(500, 600_000), RETRY_AFTER_CAP_MS);
    // Without one: 0.5 s, doubling to 8 s. The deadline ends it with the last refusal, as the
    // toast it has today, and with no release: there is no session.
    let mut run = Run::launch();
    let started = run.clock.awake_ms;
    let mut waits = Vec::new();
    while run.launch.ended().is_none() {
        refused(&mut run, None);
        waits.push(run.tick_until_moved(500, 60_000));
    }
    assert_eq!(waits[..6], [500, 1_000, 2_000, 4_000, 8_000, 8_000]);
    assert_eq!(run.clock.awake_ms - started, ADMISSION_MS);
    let ended = run.ended();
    assert_eq!(
        (ended.outcome, ended.cause, ended.rule),
        (Outcome::Rejected, Cause::Rejected, Rule::P1_1)
    );
    assert_eq!(ended.answer, Some(answer(503, "capacity_exhausted")));
    assert!(run.releases().is_empty());
    assert!(run
        .actions
        .contains(&Action::Publish(Notice::Toast(ended.answer.clone()))));
    // A final refusal ends at once.
    let mut run = Run::launch();
    run.ev(Event::LaunchFinal {
        refusal: answer(409, "home_in_use"),
    });
    assert_eq!(
        (run.ids().as_str(), run.ended().outcome),
        ("P0.3", Outcome::Rejected)
    );
}

#[test]
fn a_close_that_said_ended_is_confirmed_by_the_record_and_releases_nothing() {
    // Review round 4: a normal signaling close once sent a DELETE for a held launch.
    // A host `bye`: read the record for up to 2 s.
    let mut run = Run::reach(StateKind::A);
    let closed = run.send(EventKind::HostBye);
    assert_eq!(closed.rule, Rule::A13);
    assert_eq!(
        closed.list,
        [Action::Poll { id: ID.to_owned() }, Action::StopEngine]
    );
    let mut silent = run.clone();
    run.running();
    assert_eq!(
        run.kind(),
        StateKind::C,
        "one live read is not the answer yet"
    );
    // The record's end arrives inside the window: the server's end, in its words.
    let mut ends = run.clone();
    ends.ev(Event::RecordEnded {
        record: Record {
            end: Some(ServerEnd {
                end_reason: Some("idle_timeout".to_owned()),
                ..ServerEnd::default()
            }),
            ..record(RecordState::Stopped)
        },
    });
    assert_eq!(ends.ended().outcome, Outcome::ServerEnd);
    assert_eq!(
        ends.ended()
            .server
            .as_ref()
            .and_then(|s| s.end_reason.as_deref()),
        Some("idle_timeout")
    );
    assert_eq!(ends.card().actions, [CardAction::TryAgain]);
    // No end inside the 2 s: the card says what the last read said (G5, "as read"). It read
    // `running`, so Rejoin, which is also what the follow's primary action says.
    assert_eq!(run.tick_until_moved(500, 10_000), CONFIRM_MS);
    gave_up(&run, Cause::HostClosed(Read::Live));
    assert_eq!(run.card().actions, [CardAction::Rejoin]);
    assert_eq!(run.ids(), "P0.1 R.14 R.1 W.1 A.13 C.1 C.5 C.5 C.5 C.5");
    // The card offers Rejoin on what the launch read; the follow has read nothing yet.
    let abandoned = run.ended().abandoned.as_ref().expect("followed");
    assert_eq!(abandoned.followed, Followed::Live { running: true });
    assert_eq!(abandoned.primary(), None);
    // Four live reads spend C before its 2 s, and end the same way.
    let mut run = Run::reach(StateKind::A);
    run.send(EventKind::HostBye);
    for _ in 0..4 {
        run.running();
    }
    run.tick();
    gave_up(&run, Cause::HostClosed(Read::Live));
    // No read answered with a record: unknown.
    assert_eq!(silent.tick_until_moved(500, 10_000), CONFIRM_MS);
    gave_up(&silent, Cause::HostClosed(Read::Unknown));
    assert_eq!(silent.card().actions, [CardAction::CheckAgain]);

    // The agent said `session_ended` (or `4404`) and the record lags: the first live read does
    // not end C as "live". After the window the card is as read.
    let mut run = Run::reach(StateKind::A);
    run.send(EventKind::SessionClosed);
    run.running();
    assert_eq!(run.kind(), StateKind::C);
    run.tick_after(500);
    let mut caught_up = run.clone();
    caught_up.ev(Event::RecordEnded {
        record: record(RecordState::Stopping),
    });
    assert_eq!(caught_up.ended().outcome, Outcome::ServerEnd);
    run.tick_until_moved(500, 10_000);
    gave_up(&run, Cause::HostClosed(Read::Live));

    // Four failed reads spend C before its 2 s.
    let mut run = Run::reach(StateKind::C);
    for _ in 0..2 {
        stateless(&mut run, None);
        run.unanswered(SilenceCause::Timeout, 0);
    }
    run.tick();
    gave_up(&run, Cause::HostClosed(Read::Unknown));
}

#[test]
fn a_signaling_mint_409_means_the_session_ended_whatever_a_lagging_read_says() {
    // Any `409` from the signaling-token mint is `MintNotReconnectable`, whatever its code
    // (older control planes send `conflict`). C reads for its 2 s; a lagging `running` read
    // must not offer Rejoin on a session the server has ended.
    for code in ["session_not_reconnectable", "conflict"] {
        let mut run = Run::reach(StateKind::M);
        let done = run.ev(not_reconnectable(code));
        assert_eq!((done.rule, run.kind()), (Rule::M4, StateKind::C));
        run.running();
        run.waiting(RecordState::Starting);
        assert_eq!(run.kind(), StateKind::C, "{code}: live reads do not end C");
        assert_eq!(run.tick_until_moved(500, 10_000), CONFIRM_MS);
        gave_up(&run, Cause::ReconnectRefused);
        assert_eq!(run.card().actions, [CardAction::TryAgain]);
        assert_eq!(run.card().claim, Claim::Ended);
        assert_eq!(run.ended().answer, Some(answer(409, code)));
        // Ended: nothing is followed, so the next Play is a plain launch.
        assert!(run.ended().abandoned.is_none());
        assert_eq!(run.count(|a| matches!(a, Action::Follow { .. })), 0);
    }
    // The record's own end is better still: its reason is shown.
    let mut run = Run::reach(StateKind::M);
    run.ev(not_reconnectable("conflict"));
    run.ev(Event::RecordEnded {
        record: record(RecordState::Stopped),
    });
    assert_eq!(run.ended().outcome, Outcome::ServerEnd);
}

#[test]
fn a_late_signaling_mint_409_ends_the_wait_in_every_state_that_has_a_session() {
    // The amendment 111 erratum, C14b: any `409` on the signaling-token mint means the session
    // ended, whichever mint it answers, a late answer of an abandoned mint included. So it is a
    // global rule, X13, and no state's default swallows it.
    let late = || not_reconnectable("conflict");
    for kind in [StateKind::H, StateKind::R, StateKind::W, StateKind::A] {
        let mut run = Run::reach(kind);
        let done = run.ev(late());
        assert_eq!(
            (done.rule, run.kind()),
            (Rule::X13, StateKind::C),
            "{}",
            kind.name()
        );
        // C reads the record, the engine is stopped, and nothing is released.
        assert_eq!(
            done.list,
            [Action::Poll { id: ID.to_owned() }, Action::StopEngine]
        );
        // A lagging `running` read does not bring Rejoin back.
        run.running();
        run.tick_until_moved(500, 10_000);
        gave_up(&run, Cause::ReconnectRefused);
        assert_eq!(run.card().actions, [CardAction::TryAgain]);
        assert_eq!(run.ended().answer, Some(answer(409, "conflict")));
    }
    // In A with the video connected and decoding, no frame shown yet: the same, and a frame the
    // stopped engine had queued does not play a session the server has ended.
    let mut run = Run::reach(StateKind::A);
    connected(&mut run);
    decoded(&mut run);
    let stamp = run.stamp();
    assert_eq!(run.ev(late()).rule, Rule::X13);
    let frame = run.ev(Event::FirstFrame { stamp });
    assert_eq!((frame.rule, run.kind()), (Rule::X1, StateKind::C));
    run.tick_until_moved(500, 10_000);
    gave_up(&run, Cause::ReconnectRefused);
    // A rejoin too.
    let mut run = Run::reach_rejoined(StateKind::W);
    assert_eq!(run.ev(late()).rule, Rule::X13);
    assert_eq!(run.kind(), StateKind::C);
    // Already in C for a host `bye`, with a live read in hand: the 409 is the better fact.
    let mut run = Run::reach(StateKind::A);
    run.send(EventKind::HostBye);
    run.running();
    let done = run.ev(late());
    assert_eq!(
        (done.rule, run.kind(), done.list.len()),
        (Rule::X13, StateKind::C, 0)
    );
    run.tick_until_moved(500, 10_000);
    gave_up(&run, Cause::ReconnectRefused);
    // M keeps its own rule for the mint it waits on.
    let mut run = Run::reach(StateKind::M);
    assert_eq!(run.ev(late()).rule, Rule::M4);

    // A late `409` from the transport-token route is not this fact: ignored.
    for kind in [
        StateKind::H,
        StateKind::R,
        StateKind::W,
        StateKind::A,
        StateKind::C,
    ] {
        let mut run = Run::reach(kind);
        let state = run.launch.state().clone();
        let done = run.ev(Event::MintNotReconnectable {
            error: answer(409, "session_not_reconnectable"),
            route: TokenKind::Transport,
            id: ID.to_owned(),
        });
        assert_eq!(done.rule, Rule::X13);
        assert!(done.list.is_empty());
        assert_eq!(run.launch.state(), &state, "{}", kind.name());
    }
    // A `409` for another session's mint is not this launch's: `Stale`, in every state, M
    // included.
    for kind in [
        StateKind::H,
        StateKind::M,
        StateKind::R,
        StateKind::W,
        StateKind::A,
        StateKind::C,
    ] {
        let mut run = Run::reach(kind);
        let state = run.launch.state().clone();
        let done = run.ev(Event::MintNotReconnectable {
            error: answer(409, "conflict"),
            route: TokenKind::Signaling,
            id: "another-session".to_owned(),
        });
        assert_eq!(done.rule, Rule::X1, "{}", kind.name());
        assert_eq!(run.launch.state(), &state);
    }
    // Before a session exists there is no mint to answer: it is another launch's (Q6).
    for kind in [StateKind::P0, StateKind::P1, StateKind::P2, StateKind::K] {
        let mut run = Run::reach(kind);
        let done = run.ev(late());
        assert_eq!((done.rule, run.kind()), (Rule::X1, kind));
    }
}

#[test]
fn a_401_outranks_a_first_frame_on_its_heartbeat_and_a_server_end_wins_everywhere() {
    // Q3 steps the control answer before the media drain; the machine then absorbs the frame.
    let mut run = Run::reach(StateKind::A);
    run.send(EventKind::Unauthorized);
    run.first_frame();
    assert_eq!(run.ended().cause, Cause::SignIn);
    assert_eq!(run.card().actions, [CardAction::SignIn]);
    assert!(run.releases().is_empty());
    // `stopping` while the record was `starting`: the server's end, and no DELETE.
    for kind in [
        StateKind::H,
        StateKind::M,
        StateKind::R,
        StateKind::W,
        StateKind::A,
        StateKind::C,
    ] {
        let mut run = Run::reach(kind);
        let done = run.ev(Event::RecordEnded {
            record: record(RecordState::Stopping),
        });
        assert_eq!(done.rule, Rule::X5);
        assert_eq!(run.ended().outcome, Outcome::ServerEnd);
        assert!(run.releases().is_empty());
        let taken = Run::reach(kind).send(EventKind::TakenOver);
        assert_eq!(taken.rule, Rule::X7);
    }
    let mut run = Run::reach(StateKind::W);
    run.send(EventKind::TakenOver);
    assert_eq!(
        run.card().actions,
        [CardAction::TakeBack, CardAction::Leave]
    );
    assert!(run.releases().is_empty());
}

#[test]
fn a_host_lost_close_before_the_first_frame_is_a_reattach_with_copy() {
    // Review rounds 2 and 3: `4500` once bypassed the hold and released.
    for (kind, rule) in [(StateKind::W, Rule::W4), (StateKind::A, Rule::A6)] {
        let mut run = Run::reach(kind);
        let done = run.send(EventKind::HostAway);
        assert_eq!((done.rule, run.kind()), (rule, StateKind::M));
        assert_eq!(done.list, [Action::Publish(Notice::HostLost)]);
        assert!(!run.launch.peers_alive());
    }
    // An older server's lingering `host_lost` detail on a held launch is copy only (#138): no
    // attach goes out and the record decides.
    let mut run = Run::reach(StateKind::H);
    let done = run.ev(Event::LegacyHostLost);
    assert_eq!((done.rule, run.kind()), (Rule::H4, StateKind::H));
    assert_eq!(done.list, [Action::Publish(Notice::HostLost)]);
}

/// How long a launch (or a rejoin) is held while every read, one a second, is the record `at`
/// gives for the time since the start.
fn held_on(rejoin: bool, at: &dyn Fn(Ms) -> Record) -> Ms {
    let mut run = if rejoin { Run::rejoin() } else { Run::launch() };
    let started = run.clock.awake_ms;
    if !rejoin {
        run.created(at(0));
    }
    loop {
        run.tick_after(1_000);
        let elapsed = run.clock.awake_ms - started;
        if run.kind() != StateKind::H {
            gave_up(&run, Cause::ServerStalled);
            assert_eq!(
                run.card().actions,
                [CardAction::KeepWaiting, CardAction::EndSession]
            );
            return elapsed;
        }
        run.ev(Event::RecordWaiting {
            record: at(elapsed),
        });
    }
}

/// The same in one waiting state, while the record's `budgets.assign_timeout_s` and
/// `start_timeout_s` change as `served` says: (from this many ms after the start, assign bound,
/// start bound).
fn held_while(state: RecordState, rejoin: bool, served: &[(Ms, Option<u64>, Option<u64>)]) -> Ms {
    held_on(rejoin, &|elapsed| {
        let (_, assign, start) = served
            .iter()
            .rev()
            .find(|(from, _, _)| elapsed >= *from)
            .expect("a first entry from 0");
        Record {
            assign_timeout_s: *assign,
            start_timeout_s: *start,
            ..record(state)
        }
    })
}

#[test]
fn an_assign_bound_runs_from_the_first_read_that_serves_it_and_is_never_replaced() {
    use RecordState::{Assigned, Starting, Unknown};
    // Amendment 118. Null while the host builds or pulls its image, 200 s here, then 110: one
    // clock, started by the first read that carries an integer. 200 + 110 + 60, not the local
    // 300 s ceiling.
    let build = [(0, None, None), (200_000, Some(110), None)];
    assert_eq!(held_while(Assigned, false, &build), 370_000);
    // Null or absent throughout (an older control plane): no bound. The local 300 s, from the
    // first `assigned` read.
    assert_eq!(held_while(Assigned, false, &[(0, None, None)]), 300_000);
    // An integer, then a different one: the clock is never restarted and the bound not moved.
    let longer = [(0, Some(110), None), (50_000, Some(600), None)];
    assert_eq!(held_while(Assigned, false, &longer), 170_000);
    let shorter = [(0, Some(600), None), (50_000, Some(30), None)];
    assert_eq!(held_while(Assigned, false, &shorter), 660_000);
    // The integer would arrive after the 300 s: it cannot, the ceiling ended the wait.
    let late = [(0, None, None), (300_000, Some(110), None)];
    assert_eq!(held_while(Assigned, false, &late), 300_000);

    // Null is no bound: an integer that turns null withdraws it. While the record still reads
    // `assigned` the local ceiling, from the first `assigned` read, is the backstop again.
    let withdrawn = [(0, Some(110), None), (50_000, None, None)];
    assert_eq!(held_while(Assigned, false, &withdrawn), 300_000);
    // Withdrawn after the bound's own ceiling would have fired? It cannot be: 170 s ended it.
    let too_late = [(0, Some(110), None), (170_000, None, None)];
    assert_eq!(held_while(Assigned, false, &too_late), 170_000);
    // Withdrawn when the local ceiling is already past: the read that withdrew the bound does
    // not give up. One silence window from that read first.
    let past = [(0, Some(600), None), (400_000, None, None)];
    assert_eq!(
        held_while(Assigned, false, &past),
        400_000 + SILENCE_GUARD_MS
    );
    let just = [(0, Some(600), None), (280_000, None, None)];
    assert_eq!(
        held_while(Assigned, false, &just),
        280_000 + SILENCE_GUARD_MS
    );
    // No integer returns for the session after that: one that does is not read.
    let returns = [
        (0, Some(110), None),
        (50_000, None, None),
        (60_000, Some(600), None),
    ];
    assert_eq!(held_while(Assigned, false, &returns), 300_000);

    // A control-plane restart: the integer, then null while still `assigned`, then `starting`.
    // The withdrawn bound does not end the wait at 170 s, and `starting` has its own ceiling
    // from its first read: 100 + 90 + 60.
    let restart = |elapsed: Ms| match elapsed {
        0..=49_999 => Record {
            assign_timeout_s: Some(110),
            ..record(Assigned)
        },
        50_000..=99_999 => record(Assigned),
        _ => record(Starting),
    };
    assert_eq!(held_on(false, &restart), 250_000);
    // And the ordinary way out of `assigned`: null once the session has left it.
    let started = |elapsed: Ms| match elapsed {
        0..=59_999 => Record {
            assign_timeout_s: Some(110),
            ..record(Assigned)
        },
        _ => record(Starting),
    };
    assert_eq!(held_on(false, &started), 60_000 + 150_000);

    // On a rejoin: the first read is a second in, the integer comes at 100 s.
    let rejoined = [(0, None, None), (100_000, Some(110), None)];
    assert_eq!(held_while(Assigned, true, &rejoined), 270_000);
    assert_eq!(held_while(Assigned, true, &[(0, None, None)]), 301_000);
    let rejoin_withdrawn = [(0, Some(110), None), (50_000, None, None)];
    assert_eq!(held_while(Assigned, true, &rejoin_withdrawn), 301_000);
    // A state this build does not know is held the same way.
    assert_eq!(held_while(Unknown, false, &build), 370_000);
    assert_eq!(held_while(Unknown, true, &rejoined), 270_000);
    assert_eq!(held_while(Unknown, false, &withdrawn), 300_000);
    assert_eq!(
        held_while(Unknown, false, &past),
        400_000 + SILENCE_GUARD_MS
    );
    // The clamp: 30 s through 900 s, then the client's own 60 s margin, since the control
    // plane's work between its waits is not in the bound.
    let absurd = [(0, Some(u64::MAX), None)];
    assert_eq!(held_while(Assigned, false, &absurd), 960_000);
    assert_eq!(held_while(Assigned, false, &[(0, Some(1), None)]), 90_000);

    // `start_timeout_s`: the first value a `starting` read served is kept, and its clock is the
    // first `starting` read.
    let first = [(0, None, Some(200)), (50_000, None, Some(30))];
    assert_eq!(held_while(Starting, false, &first), 260_000);
    let grows = [(0, None, Some(30)), (50_000, None, Some(u64::MAX))];
    assert_eq!(held_while(Starting, false, &grows), 90_000);
    let appears = [(0, None, None), (100_000, None, Some(200))];
    assert_eq!(held_while(Starting, false, &appears), 260_000);
    assert_eq!(held_while(Starting, false, &[(0, None, None)]), 150_000);
    // Nor is one on a `pending` read: the clock starts at the first `assigned` read that
    // carries an integer, 10 s in here, and it is that read's integer.
    let mut run = Run::launch();
    run.created(Record {
        assign_timeout_s: Some(600),
        ..record(RecordState::Pending)
    });
    run.pass(10_000).ev(Event::RecordWaiting {
        record: Record {
            assign_timeout_s: Some(30),
            ..record(RecordState::Assigned)
        },
    });
    run.tick_after(89_999);
    assert_eq!(run.kind(), StateKind::H);
    run.tick_after(1);
    gave_up(&run, Cause::ServerStalled);
    // An assign bound on a `starting` read is not an assign in progress: not read.
    let mut run = Run::launch();
    run.created(Record {
        assign_timeout_s: Some(30),
        ..record(RecordState::Starting)
    });
    run.pass(100_000).waiting(RecordState::Assigned);
    run.tick_after(199_000);
    assert_eq!(run.kind(), StateKind::H, "299 s of the local ceiling");
}

#[test]
fn a_kept_video_peer_with_dead_audio_asks_for_audio_only() {
    // D8: an attach asks each `pc` that has no live peer. Video is kept and carries media, so it
    // is never asked (`signaling.md`); audio is dead, and unasked it would stay silent.
    let mut run = Run::reach(StateKind::A);
    let from = run.trace.len();
    let epoch = run.launch.epoch();
    connected(&mut run);
    run.send(EventKind::SocketLost);
    run.mint_token();
    let on_attach = attach(&mut run, true, false);
    assert_eq!(asked(&on_attach.list), [Pc::Audio]);
    assert_eq!((run.kind(), run.launch.epoch()), (StateKind::A, epoch));
    assert!(ids(&run.trace[from..]).starts_with("A.1 A.5 M.1 R.14"));
    assert_eq!(run.trace.last(), Some(&Rule::R1));
    // Both kept: nothing asked. Neither: both, and W.
    let mut both = Run::reach(StateKind::A);
    connected(&mut both);
    both.send(EventKind::SocketLost);
    both.mint_token();
    assert!(asked(&attach(&mut both, true, true).list).is_empty());
    // R.1 does not take the engine's word alone. A video peer the machine saw die is not kept,
    // whatever `Attached` reports: a new epoch, and its offer is asked.
    let mut dead = Run::reach(StateKind::A);
    connected(&mut dead);
    dead.send(EventKind::SocketLost);
    let stamp = dead.stamp();
    assert_eq!(dead.ev(Event::PeersLost { stamp }).rule, Rule::M9);
    dead.mint_token();
    assert_eq!(asked(&attach(&mut dead, true, true).list), [Pc::Video]);
    assert_eq!(
        (dead.kind(), dead.launch.epoch()),
        (StateKind::W, epoch + 1)
    );
    // Nor one that never connected, nor in an epoch that has no peers at all.
    let mut fresh = Run::reach(StateKind::R);
    assert_eq!(fresh.launch.peers(), Peers::None);
    assert_eq!(
        asked(&attach(&mut fresh, true, false).list),
        [Pc::Video, Pc::Audio]
    );
    assert_eq!(fresh.kind(), StateKind::W);
}

#[test]
fn a_refusal_survives_a_post_that_could_not_be_sent() {
    // A 503 refusal, then the retry cannot be sent. The admission deadline still ends the launch
    // with the refusal the server gave, not as lost contact.
    let mut run = Run::launch();
    run.ev(Event::LaunchRetryable {
        refusal: answer(503, "capacity_exhausted"),
        retry_after_ms: None,
    });
    run.tick_until_moved(500, 10_000);
    run.ev(Event::LaunchNotSent {
        cause: SilenceCause::Unreachable,
    });
    run.pass(ADMISSION_MS).tick();
    let ended = run.ended();
    assert_eq!(
        (ended.outcome, ended.cause, ended.rule),
        (Outcome::Rejected, Cause::Rejected, Rule::P1_1)
    );
    assert_eq!(ended.answer, Some(answer(503, "capacity_exhausted")));
    assert_eq!(run.ids(), "P0.2 P1.1 P0.5 P1.1");
}

#[test]
fn the_admission_deadline_with_nothing_sent_claims_no_session() {
    // One `POST` that could not be sent is not the silence guard (three requests). The
    // admission deadline ends the launch, and with no refusal to show it says nothing was sent.
    let mut run = Run::launch();
    run.ev(Event::LaunchNotSent {
        cause: SilenceCause::Unreachable,
    });
    run.pass(ADMISSION_MS - 1).tick();
    assert_eq!(
        run.kind(),
        StateKind::P0,
        "the wait was over: the POST went again"
    );
    let mut run = Run::launch();
    run.ev(Event::LaunchNotSent {
        cause: SilenceCause::Unreachable,
    });
    run.pass(ADMISSION_MS).tick();
    let ended = run.ended();
    assert_eq!(
        (ended.outcome, ended.cause, ended.rule),
        (Outcome::GaveUp, Cause::NotSent, Rule::P1_1)
    );
    assert_eq!(run.launch.contact().unanswered, 1);
    assert_eq!(run.card().actions, [CardAction::TryAgain, CardAction::Back]);
    assert_eq!(run.card().claim, Claim::NoSession);
    assert_eq!(ended.silence, Some(SilenceCause::Unreachable));
    assert!(ended.abandoned.is_none() && run.releases().is_empty());
}

#[test]
fn no_post_goes_out_after_the_admission_deadline() {
    // `NotFound` is stepped before `Tick` (Q3). The third list with no match, past the
    // admission deadline, must not send the `POST` again.
    let mut run = Run::launch();
    run.ev(Event::LaunchUnknown);
    run.ev(Event::NotFound);
    run.ev(Event::NotFound);
    run.pass(ADMISSION_MS);
    assert_eq!(run.ev(Event::NotFound).rule, Rule::P2_2);
    assert_eq!(
        (run.kind(), run.count(|a| *a == Action::Post)),
        (StateKind::P2, 1)
    );
    run.tick();
    gave_up(&run, Cause::Unconfirmed);
    assert_eq!(run.ended().rule, Rule::P2_4);
    // A second before the deadline the same third list does send it.
    let mut run = Run::launch();
    run.ev(Event::LaunchUnknown);
    run.ev(Event::NotFound);
    run.ev(Event::NotFound);
    run.pass(ADMISSION_MS - 1_000).ev(Event::NotFound);
    assert_eq!(
        (run.kind(), run.count(|a| *a == Action::Post)),
        (StateKind::P0, 2)
    );
}

#[test]
fn a_card_quotes_the_last_mint_error_and_no_withdrawn_poll_error() {
    let bad_gateway = || Event::Stateless {
        id: ID.to_owned(),
        answer: answer(502, "bad_gateway"),
        retry_after_ms: None,
    };
    // The mint wait ends with the last mint error, even when a poll answered 502 after it.
    let mut run = Run::reach(StateKind::M);
    run.tick();
    mint_503(&mut run);
    run.ev(bad_gateway());
    run.tick_until_moved(1_000, 400_000);
    gave_up(&run, Cause::CouldNotConnect(Stage::Mint));
    assert_eq!(run.ended().answer, Some(answer(503, "agent_not_connected")));
    // A 502 while `starting` is withdrawn by the next record (C7): it is not on the card of a
    // Decode rung that expires much later.
    let mut run = Run::launch();
    run.created(record(RecordState::Starting));
    run.ev(bad_gateway());
    run.running();
    attach(&mut run, false, false);
    offer(&mut run);
    connected(&mut run);
    run.tick_after(RUNG_DECODE_MS);
    gave_up(&run, Cause::CouldNotConnect(Stage::Decode));
    assert_eq!(run.ended().answer, None);
    // One that is still the latest answer is quoted.
    let mut run = Run::reach(StateKind::A);
    run.ev(bad_gateway());
    run.tick_after(RUNG_SIGNALING_MS);
    gave_up(&run, Cause::CouldNotConnect(Stage::Signaling));
    assert_eq!(run.ended().answer, Some(answer(502, "bad_gateway")));
    // A minted token withdraws the mint error.
    let mut run = Run::reach(StateKind::M);
    mint_503(&mut run);
    run.mint_token();
    run.ev(Event::AttachFailed);
    run.tick_until_moved(1_000, 400_000);
    gave_up(&run, Cause::CouldNotConnect(Stage::Mint));
    assert_eq!(run.ended().answer, None);
}

#[test]
fn the_trust_problem_and_the_silence_guard_come_before_a_ceiling() {
    // H.7's order. On the `Tick` where the `assigned` ceiling and the silence guard both hold,
    // the card names the link: the server may be fine and unreachable.
    let mut run = Run::reach(StateKind::H);
    run.pass(ASSIGNED_CEILING_MS - 50_000);
    for _ in 0..3 {
        run.unanswered(SilenceCause::Timeout, 0);
    }
    run.pass(50_000).tick();
    gave_up(&run, Cause::LostContact);
    // And trust before both.
    let mut run = Run::reach(StateKind::H);
    run.pass(ASSIGNED_CEILING_MS - 50_000);
    run.unanswered(SilenceCause::Timeout, 0);
    run.unanswered(SilenceCause::Certificate, 0);
    run.unanswered(SilenceCause::Certificate, 0);
    run.pass(50_000).tick();
    gave_up(&run, Cause::Trust);
    // The same against the no-record ceiling of a rejoin.
    let mut run = Run::rejoin();
    for _ in 0..3 {
        run.unanswered(SilenceCause::Unreachable, 0);
    }
    run.pass(SILENCE_GUARD_MS).tick();
    gave_up(&run, Cause::LostContact);
    // With neither, the ceiling.
    let mut run = Run::reach(StateKind::H);
    run.pass(ASSIGNED_CEILING_MS).tick();
    gave_up(&run, Cause::ServerStalled);
}

#[test]
fn a_wake_keeps_the_certificate_count() {
    // A wake clears the silence run, because requests in flight across a sleep fail for no
    // reason. A certificate failure is not that kind of failure: the count is kept.
    for kind in [StateKind::H, StateKind::M] {
        let mut run = Run::reach(kind);
        run.unanswered(SilenceCause::Certificate, 0);
        run.asleep(600_000).ev(Event::Resumed);
        assert_eq!(run.launch.contact().unanswered, 0);
        assert_eq!(run.launch.contact().certificate_failures, 1);
        run.unanswered(SilenceCause::Certificate, 0);
        run.tick();
        gave_up(&run, Cause::Trust);
    }
}

#[test]
fn an_offer_after_the_connection_enters_a_on_the_rung_w_kept() {
    // W.11 keeps the connection's queue time; W.1 then enters A on Decode, 20 s from it.
    let mut run = Run::reach(StateKind::W);
    run.pass(2_000);
    let seen = run.clock.awake_ms;
    assert_eq!(connected(&mut run).rule, Rule::W11);
    run.pass(1_000);
    connected(&mut run);
    run.pass(2_000);
    offer(&mut run);
    assert_eq!(
        run.launch.state(),
        &State::A {
            transport: Transport::WebRtc,
            rung: Rung::Decode,
            due: Deadline::at(seen + RUNG_DECODE_MS),
            connected_at: Some(seen),
            decoded_at: None,
            hold: None,
        }
    );
    run.tick_after(RUNG_DECODE_MS - 3_001);
    assert_eq!(run.kind(), StateKind::A);
    run.tick_after(1);
    gave_up(&run, Cause::CouldNotConnect(Stage::Decode));
    // W.12 the same, for Presentation.
    let mut run = Run::reach(StateKind::W);
    let seen = run.clock.awake_ms;
    assert_eq!(decoded(&mut run).rule, Rule::W12);
    run.pass(1_000);
    offer(&mut run);
    assert!(matches!(
        run.launch.state(),
        State::A {
            rung: Rung::Presentation,
            decoded_at: Some(at),
            ..
        } if *at == seen
    ));
    run.tick_after(RUNG_PRESENTATION_MS - 1_000);
    gave_up(&run, Cause::CouldNotConnect(Stage::Presentation));
    // With no milestone the Signaling rung goes on from the attach.
    let mut run = Run::reach(StateKind::W);
    run.pass(10_000);
    offer(&mut run);
    run.tick_after(RUNG_SIGNALING_MS - 10_000);
    gave_up(&run, Cause::CouldNotConnect(Stage::Signaling));
}

#[test]
fn a_lost_socket_in_w_backs_off_the_next_attach() {
    let mut run = Run::reach(StateKind::W);
    assert_eq!(run.send(EventKind::SocketLost).rule, Rule::W3);
    run.mint_token();
    assert_eq!(polls(&run.tick().list), 1, "0.5 s to wait: poll, no attach");
    run.tick_after(BACKOFF_BASE_MS - 1);
    assert_eq!(attaches(&run).len(), 1);
    run.tick_after(1);
    assert_eq!(attaches(&run).len(), 2);
}

#[test]
fn a_hold_keeps_the_rung_time_already_spent() {
    // Q8: a video hold stops the rung clock and the elapsed time is kept. 20 s of Signaling,
    // a 60 s hold, then the 10 s that were left: not a fresh 30 s.
    let mut run = Run::reach(StateKind::A);
    let attached = run.clock.awake_ms;
    run.pass(20_000).send(EventKind::VideoRefused);
    run.tick_after(VIDEO_HOLD_MS);
    assert_eq!(run.count(|a| *a == Action::RequestVideoOffer), 1);
    run.tick_after(9_999);
    assert_eq!(run.kind(), StateKind::A);
    run.tick_after(1);
    gave_up(&run, Cause::CouldNotConnect(Stage::Signaling));
    assert_eq!(
        run.clock.awake_ms - attached,
        RUNG_SIGNALING_MS + VIDEO_HOLD_MS
    );
    // A second refusal during the hold keeps the same remainder.
    let mut run = Run::reach(StateKind::A);
    run.pass(20_000).send(EventKind::VideoRefused);
    run.pass(30_000).send(EventKind::VideoRefused);
    run.tick_after(VIDEO_HOLD_MS);
    run.tick_after(9_999);
    assert_eq!(run.kind(), StateKind::A);
    run.tick_after(1);
    gave_up(&run, Cause::CouldNotConnect(Stage::Signaling));
}

#[test]
fn peers_reported_lost_in_w_are_dead() {
    // W.13: noted. The peer that connected and was then lost is not a kept peer whose frame
    // could play later, and the next attach asks for it again.
    let mut run = Run::reach(StateKind::W);
    connected(&mut run);
    assert!(run.launch.peers_alive());
    let stamp = run.stamp();
    assert_eq!(run.ev(Event::PeersLost { stamp }).rule, Rule::W13);
    assert!(!run.launch.peers_alive());
    run.send(EventKind::SocketLost);
    run.first_frame();
    assert_eq!(run.kind(), StateKind::M, "no frame from a dead peer");
    mint(&mut run);
    assert_eq!(asked(&attach(&mut run, true, true).list), [Pc::Video]);
}

#[test]
fn the_follow_starts_from_the_last_read() {
    // G6: core keeps the last known state with the abandoned session.
    let mut run = Run::reach(StateKind::A);
    run.running();
    run.tick_after(RUNG_SIGNALING_MS);
    let abandoned = run.ended().abandoned.clone().expect("followed");
    assert_eq!(abandoned.followed, Followed::Live { running: true });
    // Held on `starting` to its ceiling: live, not running.
    let mut run = Run::launch();
    run.created(record(RecordState::Starting));
    run.tick_until_moved(1_000, 400_000);
    let abandoned = run.ended().abandoned.clone().expect("followed");
    assert_eq!(abandoned.followed, Followed::Live { running: false });
    // The launch answer said `running` and nothing was read after it.
    let mut run = Run::launch();
    run.created(record(RecordState::Running));
    run.send(EventKind::VideoAbandoned);
    let abandoned = run.ended().abandoned.clone().expect("followed");
    assert_eq!(abandoned.followed, Followed::Live { running: true });
    // A waiting read in A is logged, not acted on, and is still the last read.
    let mut run = Run::reach(StateKind::A);
    run.waiting(RecordState::Starting);
    run.tick_after(RUNG_SIGNALING_MS);
    let abandoned = run.ended().abandoned.clone().expect("followed");
    assert_eq!(abandoned.followed, Followed::Live { running: false });
}

#[test]
fn failed_idle_timeout_is_the_same_end_as_stopped_idle_timeout() {
    // A session no client connected to ends as `stopped` on today's servers and as `failed`
    // with the failure code `client_never_connected` on coming ones, both with
    // `end_reason: idle_timeout`. It is one end: the server's, shown as "nothing connected" with
    // Try again; not a host fault, nothing retried, nothing released, nothing followed.
    let with_code = |code: &str| {
        let [_, mut failed] = super::abandoned::never_connected();
        if let Some(end) = &mut failed.end {
            end.failure_code = Some(code.to_owned());
        }
        failed
    };
    let [stopped, failed] = super::abandoned::never_connected();
    let forms = [stopped, failed, with_code("a_code_from_the_future")];
    let id_states = [
        StateKind::H,
        StateKind::M,
        StateKind::R,
        StateKind::W,
        StateKind::A,
        StateKind::C,
    ];
    for kind in id_states {
        let mut seen = Vec::new();
        for form in &forms {
            let mut run = Run::reach(kind);
            let before = run.actions.len();
            let done = run.ev(Event::RecordEnded {
                record: form.clone(),
            });
            assert_eq!(done.rule, Rule::X5, "{}", kind.name());
            let ended = run.ended();
            let end = ended.server.as_ref().expect("the server's end");
            assert!(end.nobody_connected());
            assert!(ended.abandoned.is_none() && !ended.released);
            // What the step did, apart from the failure code it carries for the card's detail.
            seen.push((
                ended.outcome,
                ended.cause,
                end.end_reason.clone(),
                run.card().clone(),
                run.actions[before..].to_vec(),
            ));
        }
        assert_eq!(seen[0].0, Outcome::ServerEnd);
        assert_eq!(seen[0].1, Cause::ServerEnd);
        assert_eq!(seen[0].3.actions, [CardAction::TryAgain]);
        assert_eq!(seen[0].3.claim, Claim::Ended);
        assert!(seen[0].4.iter().all(|a| !matches!(
            a,
            Action::Post
                | Action::Mint { .. }
                | Action::Attach { .. }
                | Action::Release { .. }
                | Action::Follow { .. }
        )));
        assert_eq!(seen[0], seen[1], "{}: stopped and failed", kind.name());
        assert_eq!(seen[0], seen[2], "{}: an unknown failure code", kind.name());
    }
    // The same in the answers that first name a session: the `POST`'s and discovery's.
    for form in &forms {
        let mut run = Run::launch();
        run.created(form.clone());
        assert_eq!(run.ids(), "P0.1");
        assert_eq!(run.ended().outcome, Outcome::ServerEnd);
        assert!(run
            .ended()
            .server
            .as_ref()
            .is_some_and(ServerEnd::nobody_connected));
        assert_eq!(run.count(|a| *a == Action::Post), 1, "nothing is retried");
        let mut run = Run::reach(StateKind::P2);
        run.ev(Event::Found {
            record: form.clone(),
            exact: false,
        });
        assert_eq!(run.ended().outcome, Outcome::ServerEnd);
        assert_eq!(run.card().actions, [CardAction::TryAgain]);
    }
    // The erratum's sequence: the row reads `running` while the agent tears the session down,
    // then `failed` with no `stopping` in between. The server's words are carried for the card.
    let [_, failed] = super::abandoned::never_connected();
    let mut run = Run::reach(StateKind::A);
    assert_eq!(run.running().rule, Rule::A16);
    assert_eq!(run.ev(Event::RecordEnded { record: failed }).rule, Rule::X5);
    let end = run.ended().server.clone().expect("the server's end");
    assert_eq!(end.failure_code.as_deref(), Some("client_never_connected"));
    assert_eq!(
        end.message.as_deref(),
        Some("idle: transport never established")
    );
    assert_eq!(run.card().actions, [CardAction::TryAgain]);
    // Keyed on `end_reason` alone: `failed` with another reason, or with only a code this build
    // does not know, is still the server's end with Try again, and is not "nothing connected".
    for (reason, code) in [
        (Some("host_error"), Some("gpu_lost")),
        (None, Some("a_code_from_the_future")),
        (None, None),
    ] {
        let mut run = Run::reach(StateKind::H);
        run.ev(Event::RecordEnded {
            record: Record {
                end: Some(ServerEnd {
                    end_reason: reason.map(str::to_owned),
                    failure_code: code.map(str::to_owned),
                    message: None,
                }),
                ..record(RecordState::Failed)
            },
        });
        assert_eq!(run.ended().outcome, Outcome::ServerEnd);
        assert_eq!(run.card().actions, [CardAction::TryAgain]);
        assert!(!run
            .ended()
            .server
            .as_ref()
            .is_some_and(ServerEnd::nobody_connected));
    }
    assert!(ServerEnd {
        end_reason: Some("client_disconnected".to_owned()),
        ..ServerEnd::default()
    }
    .nobody_connected());
}

/// A launch whose video peer was still connecting when its signaling socket dropped: A.5 keeps
/// the peer and its epoch, and the launch is in M.
fn socket_lost_while_connecting() -> Run {
    let mut run = Run::reach(StateKind::W);
    socket_open(&mut run);
    offer(&mut run);
    run.send(EventKind::SocketLost);
    assert_eq!(run.ids(), "P0.1 R.14 R.1 W.2 W.1 A.5");
    assert!(!run.launch.peers_alive(), "it has not connected yet");
    run
}

#[test]
fn a_kept_peer_that_connects_after_its_socket_dropped_is_alive_in_h_m_and_r() {
    // Q7: a reattach that keeps its peers stays in their epoch, so their events are current in
    // M, R and H. The peer connects, decodes and shows a frame while the launch mints.
    let epoch = socket_lost_while_connecting().launch.epoch();
    // In M.
    let mut run = socket_lost_while_connecting();
    assert_eq!(connected(&mut run).rule, Rule::M17);
    assert!(run.launch.peers_alive());
    assert_eq!(decoded(&mut run).rule, Rule::M18);
    assert!(run.launch.peers_alive());
    assert_eq!(run.first_frame().rule, Rule::M8);
    assert!(run.launch.is_playing());
    assert_eq!(run.count(|a| *a == Action::StopEngine), 0);
    assert!(run.ids().ends_with("A.5 M.17 M.18 M.8"));
    // A decode sample alone implies the connection.
    let mut run = socket_lost_while_connecting();
    decoded(&mut run);
    assert!(run.launch.peers_alive());
    run.first_frame();
    assert!(run.launch.is_playing());
    // In R: the token came first.
    let mut run = socket_lost_while_connecting();
    run.mint_token();
    assert_eq!(connected(&mut run).rule, Rule::R15);
    assert!(run.launch.peers_alive());
    assert_eq!(decoded(&mut run).rule, Rule::R16);
    assert_eq!(run.first_frame().rule, Rule::R7);
    assert!(run.launch.is_playing());
    // In R on a decode sample alone: alive, so the attach keeps the peer and opens no epoch.
    let mut run = socket_lost_while_connecting();
    run.mint_token();
    assert_eq!(decoded(&mut run).rule, Rule::R16);
    assert!(run.launch.peers_alive());
    assert!(asked(&attach(&mut run, true, true).list).is_empty());
    assert_eq!((run.kind(), run.launch.epoch()), (StateKind::A, epoch));
    // In R with no frame yet: the attach keeps the working peer, asks it for nothing, and does
    // not open a new epoch.
    let mut run = socket_lost_while_connecting();
    run.mint_token();
    connected(&mut run);
    let on_attach = attach(&mut run, true, true);
    assert!(asked(&on_attach.list).is_empty());
    assert_eq!((run.kind(), run.launch.epoch()), (StateKind::A, epoch));
    // In H: a wake sent R back for a fresh record.
    let mut run = socket_lost_while_connecting();
    run.mint_token();
    run.ev(Event::Resumed);
    assert_eq!(connected(&mut run).rule, Rule::H8);
    assert!(run.launch.peers_alive());
    assert_eq!(decoded(&mut run).rule, Rule::H9);
    assert_eq!(run.first_frame().rule, Rule::H5);
    assert!(run.launch.is_playing());
    let mut run = socket_lost_while_connecting();
    run.mint_token();
    run.ev(Event::Resumed);
    assert_eq!(decoded(&mut run).rule, Rule::H9);
    assert!(run.launch.peers_alive());
    run.first_frame();
    assert!(run.launch.is_playing());

    // The control: with neither event the peer is not alive, in each state, and the attach
    // does not keep it: a new epoch, and the video offer is asked.
    let mut run = socket_lost_while_connecting();
    assert!(!run.launch.peers_alive());
    run.mint_token();
    assert!(!run.launch.peers_alive());
    assert_eq!(asked(&attach(&mut run, true, true).list), [Pc::Video]);
    assert_eq!((run.kind(), run.launch.epoch()), (StateKind::W, epoch + 1));
    let mut run = socket_lost_while_connecting();
    run.mint_token();
    run.ev(Event::Resumed);
    assert!(!run.launch.peers_alive());
    // A connection reported by a closed epoch is not this one's.
    let mut run = socket_lost_while_connecting();
    let old = Stamp {
        epoch: epoch - 1,
        queued_awake_ms: run.clock.awake_ms,
    };
    assert_eq!(run.ev(Event::VideoConnected { stamp: old }).rule, Rule::X1);
    assert!(!run.launch.peers_alive());
    // And a peer that connects and is then lost is dead again.
    let mut run = socket_lost_while_connecting();
    connected(&mut run);
    let stamp = run.stamp();
    run.ev(Event::PeersLost { stamp });
    run.first_frame();
    assert_eq!(run.kind(), StateKind::M);
}

#[test]
fn a_key_the_server_may_not_honour_is_not_a_reason_to_post_again() {
    // G2: never resubmit blind. A key on a server that may not honour it is no way to find the
    // session, and a second `POST` with it would make a second session.
    let unsure = Press {
        key_honoured: false,
        ..press(true, false)
    };
    let mut run = Run::launch_with(unsure.clone());
    run.ev(Event::LaunchUnknown);
    gave_up(&run, Cause::NothingToCompare);
    assert_eq!(
        (run.ids().as_str(), run.count(|a| *a == Action::Post)),
        ("P0.4", 1)
    );
    // The server is known to honour the key: discovery can match by it, and the second
    // `POST` carries the same key.
    let mut run = Run::launch_with(press(true, false));
    run.ev(Event::LaunchUnknown);
    assert_eq!(run.kind(), StateKind::P2);
    while run.kind() == StateKind::P2 {
        if run.tick_after(1_000).list.contains(&Action::Discover) {
            run.ev(Event::NotFound);
        }
    }
    assert_eq!(
        (run.kind(), run.count(|a| *a == Action::Post)),
        (StateKind::P0, 2)
    );
    // With a good list the guess still works without any key (G2, as before).
    let mut run = Run::launch_with(Press {
        list: press(false, true).list,
        ..unsure
    });
    run.ev(Event::LaunchUnknown);
    assert_eq!(run.kind(), StateKind::P2);
}

#[test]
fn keep_waiting_goes_on_with_the_same_launch_and_a_fresh_window() {
    // A 14 min image build: `assigned`, the bound null throughout. The local ceiling ends the
    // wait every 300 s with the stalled card; Keep waiting goes on with the same launch.
    let mut run = Run::launch();
    let started = run.clock.awake_ms;
    run.created(record(RecordState::Assigned));
    let mut kept = Vec::new();
    while run.clock.awake_ms - started < 840_000 {
        run.tick_after(1_000);
        if let Some(ended) = run.launch.ended() {
            // The card says what the server is doing from the record, not from a guess.
            assert_eq!(ended.cause, Cause::ServerStalled);
            assert_eq!(ended.last_read, Some(RecordState::Assigned));
            assert!(run.keep_waiting());
            assert_eq!(
                run.actions.last(),
                Some(&Action::Poll { id: ID.to_owned() })
            );
            kept.push(run.clock.awake_ms - started);
        } else {
            run.waiting(RecordState::Assigned);
        }
    }
    assert_eq!(kept, [300_000, 600_000], "the card recurs each 300 s");
    assert_eq!(
        (run.kind(), run.launch.origin()),
        (StateKind::H, Origin::Launch)
    );
    // The build ends: the assign, the start, `running`, and it plays.
    run.waiting(RecordState::Starting);
    assert!(plays_from_here(&mut run));
    assert!(run.releases().is_empty());
    assert_eq!(
        run.count(|a| *a == Action::StopEngine),
        2,
        "one per give-up"
    );

    // The origin is unchanged: Cancel after Keep waiting still releases a session this Press
    // created, once, and still only detaches a rejoin.
    let stalled = |mut run: Run| {
        while run.launch.ended().is_none() {
            run.tick_after(1_000);
            if run.launch.ended().is_none() {
                run.waiting(RecordState::Assigned);
            }
        }
        gave_up(&run, Cause::ServerStalled);
        assert!(run.keep_waiting());
        run
    };
    let mut own = Run::launch();
    own.created(record(RecordState::Assigned));
    let mut own = stalled(own);
    own.ev(Event::Cancel);
    assert_eq!(own.ended().outcome, Outcome::UserCancel);
    assert_eq!(own.releases(), [ID]);
    let mut rejoined = stalled(Run::rejoin());
    assert_eq!(rejoined.launch.origin(), Origin::Rejoin);
    rejoined.ev(Event::Cancel);
    assert_eq!(rejoined.ended().outcome, Outcome::Detached);
    assert!(rejoined.releases().is_empty());

    // A served assign bound is not restarted: it has passed, and Keep waiting gets the local
    // 300 s. The integer the server still serves is not read again.
    let bound = Record {
        assign_timeout_s: Some(110),
        ..record(RecordState::Assigned)
    };
    let (first, mut run) = held_for(bound.clone());
    assert_eq!(first, 170_000);
    assert!(run.keep_waiting());
    let again = run.clock.awake_ms;
    while run.launch.ended().is_none() {
        run.ev(Event::RecordWaiting {
            record: bound.clone(),
        });
        run.tick_after(1_000);
    }
    assert_eq!(run.clock.awake_ms - again, ASSIGNED_CEILING_MS);
    // `starting` and `pending` get their own window again.
    for (state, window) in [
        (RecordState::Starting, 150_000),
        (RecordState::Pending, ADMISSION_MS),
        (RecordState::Unknown, ASSIGNED_CEILING_MS),
    ] {
        let (_, mut run) = held_for(record(state));
        assert!(run.keep_waiting());
        assert_eq!(run.tick_until_moved(1_000, 2_000_000), window, "{state:?}");
        assert_eq!(run.ended().cause, Cause::ServerStalled);
    }
    // It is the stalled card's action and no other's.
    let mut live = Run::reach(StateKind::H);
    assert!(!live.keep_waiting());
    let mut lost = Run::reach(StateKind::H);
    hang(&mut lost);
    assert_eq!(lost.ended().cause, Cause::LostContact);
    assert!(!lost.keep_waiting());
}

#[test]
fn check_again_reads_once_and_shows_the_card_for_what_it_read() {
    // A launch that lost contact while the session was starting.
    let lost = || {
        let mut run = Run::reach(StateKind::H);
        hang(&mut run);
        assert_eq!(run.ended().cause, Cause::LostContact);
        assert!(run.check_again());
        assert_eq!(
            run.actions.last(),
            Some(&Action::Poll { id: ID.to_owned() })
        );
        assert_eq!(
            (run.kind(), run.launch.origin()),
            (StateKind::C, Origin::Launch)
        );
        run
    };
    // `running`: Rejoin is offered.
    let mut run = lost();
    assert_eq!(run.running().rule, Rule::C1);
    let ended = run.ended();
    assert_eq!(
        (ended.outcome, ended.cause),
        (Outcome::GaveUp, Cause::StillRunning)
    );
    let card = run.actions.iter().rev().find_map(|a| match a {
        Action::Publish(Notice::Card(card)) => Some(card),
        _ => None,
    });
    let card = card.expect("a card");
    assert_eq!(card.actions, [CardAction::Rejoin, CardAction::EndSession]);
    assert_eq!(card.claim, Claim::Live);
    // Still waiting: the stalled card again, and Keep waiting works from it.
    let mut run = lost();
    assert_eq!(run.waiting(RecordState::Starting).rule, Rule::C2);
    assert_eq!(run.ended().cause, Cause::ServerStalled);
    assert!(run.keep_waiting());
    assert_eq!(run.kind(), StateKind::H);
    assert!(plays_from_here(&mut run));
    // Ended: the end's card.
    let mut run = lost();
    run.ev(Event::RecordEnded {
        record: record(RecordState::Stopped),
    });
    assert_eq!(run.ended().outcome, Outcome::ServerEnd);
    // Nothing read: unknown, as before it. An answer with no record says so.
    let mut run = lost();
    assert_eq!(run.tick_until_moved(500, 10_000), CONFIRM_MS);
    assert_eq!(
        (run.ended().cause, run.ended().rule),
        (Cause::LostContact, Rule::C5)
    );
    assert!(run.check_again(), "and it can be checked again");
    stateless(&mut run, None);
    run.tick_until_moved(500, 10_000);
    assert_eq!(run.ended().cause, Cause::NoRecord);
    // The engine was stopped by the give-up, once; a check stops nothing and releases nothing.
    assert_eq!(run.count(|a| *a == Action::StopEngine), 1);
    assert!(run.releases().is_empty());

    // The origin is unchanged: Cancel while checking releases a session this Press created and
    // detaches from a rejoin.
    let mut run = lost();
    run.ev(Event::Cancel);
    assert_eq!(run.releases(), [ID]);
    let mut run = Run::rejoin();
    run.tick_until_moved(1_000, 60_000);
    assert_eq!(run.ended().cause, Cause::NoRecord);
    assert!(run.check_again());
    assert_eq!(run.launch.origin(), Origin::Rejoin);
    run.ev(Event::Cancel);
    assert_eq!(run.ended().outcome, Outcome::Detached);
    assert!(run.releases().is_empty());
    // A guess K left behind is checked as an adopted session: Cancel never releases it.
    let mut run = Run::launch();
    run.ev(Event::Cancel);
    run.ev(Event::LaunchUnknown);
    run.ev(Event::Found {
        record: record(RecordState::Running),
        exact: false,
    });
    assert_eq!(run.ended().cause, Cause::UnconfirmedGuess);
    assert!(run.check_again());
    assert_eq!(
        (run.launch.origin(), run.launch.id()),
        (Origin::Adopted, Some(ID))
    );
    run.running();
    assert_eq!(run.ended().cause, Cause::StillRunning);
    assert!(run.releases().is_empty());
    // Not on a card that does not offer it, and not without a session.
    let (_, mut stalled) = held_for(record(RecordState::Assigned));
    assert!(!stalled.check_again());
    let mut unconfirmed = Run::launch_with(press(false, false));
    unconfirmed.ev(Event::LaunchUnknown);
    assert!(!unconfirmed.check_again());
}

#[test]
fn an_unconfirmed_launch_is_reconciled_before_any_new_post() {
    // A 401 while discovery was looking for what the `POST` made. Nothing has an id to follow,
    // so the Press is kept: after the sign-in the next Play of that game starts at P2.
    let update = Event::UpdateRequired {
        versions: Versions::default(),
    };
    for event in [Event::Unauthorized { session: None }, update] {
        let mut run = Run::reach(StateKind::P2);
        run.ev(event);
        assert_eq!(run.ended().unconfirmed, Some(press(false, true)));
        assert!(run.ended().abandoned.is_none());
    }
    // So does the admission deadline's "unconfirmed".
    let mut run = Run::reach(StateKind::P2);
    run.pass(ADMISSION_MS).tick();
    gave_up(&run, Cause::Unconfirmed);
    let kept = run.ended().unconfirmed.clone().expect("the Press is kept");
    // A launch that never reconciled keeps none, and nor does one that found its session.
    assert!(Run::reach(StateKind::E).ended().unconfirmed.is_none());
    let mut run = Run::reach(StateKind::P2);
    run.ev(Event::Found {
        record: record(RecordState::Stopped),
        exact: false,
    });
    assert!(run.ended().unconfirmed.is_none());

    // The next Play: discovery first. Found: that session, and no `POST`.
    let mut run = Run::reconcile(kept.clone(), true);
    assert_eq!(
        (run.kind(), run.actions.as_slice()),
        (StateKind::P2, &[Action::Discover][..])
    );
    run.ev(Event::Found {
        record: record(RecordState::Running),
        exact: false,
    });
    assert_eq!(
        (run.kind(), run.launch.origin()),
        (StateKind::M, Origin::Adopted)
    );
    assert!(plays_from_here(&mut run));
    assert_eq!(run.count(|a| *a == Action::Post), 0);
    // Not found after 10 s and 3 lists: now the `POST` goes.
    let mut run = Run::reconcile(kept.clone(), true);
    while run.kind() == StateKind::P2 {
        if run.tick_after(1_000).list.contains(&Action::Discover) {
            run.ev(Event::NotFound);
        }
    }
    assert_eq!(
        (run.kind(), run.count(|a| *a == Action::Post)),
        (StateKind::P0, 1)
    );
    // Check again on the unconfirmed card only looks: no `POST`, and unconfirmed again.
    let mut run = Run::reconcile(kept, false);
    let started = run.clock.awake_ms;
    while run.kind() == StateKind::P2 {
        if run.tick_after(1_000).list.contains(&Action::Discover) {
            run.ev(Event::NotFound);
        }
    }
    gave_up(&run, Cause::Unconfirmed);
    assert_eq!(run.ended().rule, Rule::P2_4);
    assert_eq!(run.clock.awake_ms - started, RECONCILE_WINDOW_MS);
    assert_eq!(run.count(|a| *a == Action::Post), 0);
    assert!(run.ended().unconfirmed.is_some());
    // Nor when the third empty list lands after the window and before the `Tick` (Q3 steps the
    // answer first): P2.2 itself must not send it.
    let mut run = Run::reconcile(press(false, true), false);
    run.ev(Event::NotFound);
    run.ev(Event::NotFound);
    run.pass(RECONCILE_WINDOW_MS + 200);
    let done = run.ev(Event::NotFound);
    assert_eq!((done.rule, run.kind()), (Rule::P2_2, StateKind::P2));
    assert!(done.list.is_empty());
    run.tick();
    gave_up(&run, Cause::Unconfirmed);
    assert_eq!(run.count(|a| *a == Action::Post), 0);
    // The same list on a Play does send it.
    let mut run = Run::reconcile(press(false, true), true);
    run.ev(Event::NotFound);
    run.ev(Event::NotFound);
    run.pass(RECONCILE_WINDOW_MS + 200);
    assert_eq!(run.ev(Event::NotFound).list, [Action::Post]);
}

#[test]
fn an_answer_about_another_session_is_not_this_launchs() {
    // Q6, in the machine: a late answer of an earlier launch's request must not act on this
    // one. A late `404` would end it through X6, a late token would be attached with.
    let other = || "another-session".to_owned();
    let elsewhere = |state| Record {
        id: other(),
        ..record(state)
    };
    let silence = Silence {
        sent_awake_ms: 0,
        cause: SilenceCause::Certificate,
    };
    let foreign = |run: &Run| {
        vec![
            Event::Gone { id: other() },
            Event::PollForbidden { id: other() },
            Event::Stateless {
                id: other(),
                answer: answer(503, "unavailable"),
                retry_after_ms: Some(60_000),
            },
            Event::Unanswered {
                id: other(),
                of: Asked::Read,
                silence,
            },
            Event::MintToken {
                id: other(),
                token: run.token(TokenKind::Signaling),
            },
            Event::MintRetry {
                id: other(),
                error: answer(503, "agent_not_connected"),
                route: TokenKind::Signaling,
                retry_after_ms: None,
            },
            Event::MintTransportUnavailable {
                id: other(),
                error: answer(409, "transport_unavailable"),
            },
            Event::Unauthorized {
                session: Some(other()),
            },
            Event::RecordEnded {
                record: elsewhere(RecordState::Stopped),
            },
            Event::RecordRunning {
                record: elsewhere(RecordState::Running),
            },
            Event::RecordWaiting {
                record: elsewhere(RecordState::Starting),
            },
        ]
    };
    for kind in [
        StateKind::H,
        StateKind::M,
        StateKind::R,
        StateKind::W,
        StateKind::A,
        StateKind::C,
    ] {
        let mut run = Run::reach(kind);
        let before = run.launch.clone();
        for event in foreign(&run) {
            let done = run.ev(event.clone());
            assert_eq!(done.rule, Rule::X1, "{} {event:?}", kind.name());
            assert!(done.list.is_empty());
        }
        // Nothing moved: not the state, not the silence run, not the poll's deferral.
        assert_eq!(run.launch, before, "{}", kind.name());
    }
    // The launch's own are taken as before.
    let mut run = Run::reach(StateKind::A);
    assert_eq!(run.send(EventKind::Gone).rule, Rule::X6);
    let mut run = Run::reach(StateKind::A);
    let own = Event::Unauthorized {
        session: Some(ID.to_owned()),
    };
    assert_eq!(run.ev(own).rule, Rule::X4);
    // A launch with no session yet: a 401 about one is another launch's; one about none (the
    // `POST`, discovery) is its own.
    for kind in [StateKind::P0, StateKind::P1, StateKind::P2] {
        let mut run = Run::reach(kind);
        let late = Event::Unauthorized {
            session: Some(other()),
        };
        assert_eq!((run.ev(late).rule, run.kind()), (Rule::X1, kind));
        assert_eq!(run.send(EventKind::Unauthorized).rule, Rule::X4);
    }
}

#[test]
fn before_a_launch_has_a_session_no_answer_about_one_is_its_own() {
    // Q6. P0, P1, P2 and K ask for no session read and no mint, so every answer about a session
    // is a late one of an earlier launch: `Stale`, whatever id it names.
    for kind in [StateKind::P0, StateKind::P1, StateKind::P2, StateKind::K] {
        let mut run = Run::reach(kind);
        let before = run.launch.clone();
        // Two certificate failures of another launch's polls are not this launch's trust
        // problem, and they start no silence run.
        for _ in 0..2 {
            let done = run.unanswered(SilenceCause::Certificate, 0);
            assert_eq!(done.rule, Rule::X1, "{}", kind.name());
        }
        for event in [
            EventKind::RecordWaiting,
            EventKind::RecordRunning,
            EventKind::RecordEnded,
            EventKind::Gone,
            EventKind::PollForbidden,
            EventKind::Stateless,
            EventKind::MintToken,
            EventKind::MintRetry,
            EventKind::MintNotReconnectable,
            EventKind::MintTransportUnavailable,
        ] {
            assert_eq!(run.send(event).rule, Rule::X1, "{} {event:?}", kind.name());
        }
        assert_eq!(run.launch, before, "{}", kind.name());
        run.tick();
        assert_eq!(run.kind(), kind, "{}", kind.name());
    }
    // And a foreign status line does not clear the launch's own silence run.
    let mut run = Run::reach(StateKind::P2);
    let silence = Silence {
        sent_awake_ms: run.clock.awake_ms,
        cause: SilenceCause::Timeout,
    };
    for _ in 0..2 {
        run.ev(Event::DiscoveryFailed {
            silence: Some(silence),
        });
    }
    assert_eq!(run.launch.contact().unanswered, 2);
    run.send(EventKind::Stateless);
    run.send(EventKind::RecordRunning);
    assert_eq!(run.launch.contact().unanswered, 2);
    // Its own answer does.
    run.ev(Event::NotFound);
    assert_eq!(run.launch.contact().unanswered, 0);
}

#[test]
fn a_close_a_refusal_or_a_fallback_from_a_closed_epoch_is_stale() {
    // Every engine event carries its epoch. A `4410` the first socket's peers queued must not
    // end, as taken over, a launch that has since built new ones.
    let mut run = Run::reach(StateKind::A);
    let old = run.stamp();
    run.send(EventKind::SocketLost);
    mint(&mut run);
    attach(&mut run, false, false);
    offer(&mut run);
    assert_eq!(run.launch.epoch(), old.epoch + 1);
    let state = run.launch.state().clone();
    let late = [
        Event::TakenOver {
            code: Some(4410),
            stamp: old,
        },
        Event::SocketLost {
            code: Some(1006),
            stamp: old,
        },
        Event::HostAway {
            code: Some(4500),
            stamp: old,
        },
        Event::NotAssigned {
            code: Some(4409),
            stamp: old,
        },
        Event::SessionClosed {
            code: Some(4404),
            stamp: old,
        },
        Event::HostBye {
            code: Some(1000),
            stamp: old,
        },
        Event::VideoRefused { stamp: old },
        Event::VideoAbandoned { stamp: old },
        Event::WtRetryable {
            cause: WtRetry::AuthFailed,
            stamp: old,
        },
        Event::WtFallback {
            reason: FallbackReason::StreamLost,
            stamp: old,
        },
    ];
    for event in late {
        let done = run.ev(event.clone());
        assert_eq!(
            (done.rule, done.stale_epoch),
            (Rule::X1, Some(old.epoch)),
            "{event:?}"
        );
        assert_eq!(run.launch.state(), &state);
    }
    assert_eq!((run.launch.closes_4409(), run.launch.refusals()), (0, 0));
    // The open epoch's are taken.
    assert_eq!(run.send(EventKind::TakenOver).rule, Rule::X7);
    assert_eq!(run.ended().outcome, Outcome::TakenOver);
}

#[test]
fn a_mint_retry_after_waits_half_a_second_at_least_and_a_minute_at_most() {
    let retry = |run: &mut Run, retry_after_ms| {
        run.ev(Event::MintRetry {
            id: ID.to_owned(),
            error: answer(429, "rate_limited"),
            route: TokenKind::Signaling,
            retry_after_ms,
        })
    };
    // `Retry-After: 0` is not "at once": 40 mints in 10 s otherwise. The floor P0.2 has.
    let mut run = Run::reach(StateKind::M);
    assert!(minted(&run.tick().list).is_some());
    for _ in 0..3 {
        retry(&mut run, Some(0));
        assert!(minted(&run.tick_after(BACKOFF_BASE_MS - 1).list).is_none());
        assert!(minted(&run.tick_after(1).list).is_some());
    }
    // An absurd one waits 60 s, inside the 150 s mint wait.
    retry(&mut run, Some(3_600_000));
    assert!(minted(&run.tick_after(RETRY_AFTER_CAP_MS - 1).list).is_none());
    assert!(minted(&run.tick_after(1).list).is_some());
    assert_eq!(run.kind(), StateKind::M);
}

#[test]
fn a_late_transport_409_after_m_turned_to_the_signaling_mint_is_ignored() {
    let late = || Event::MintNotReconnectable {
        error: answer(409, "session_not_reconnectable"),
        route: TokenKind::Transport,
        id: ID.to_owned(),
    };
    // While M mints a transport token that answer is its own: the session has ended.
    let mut run = Run::launch();
    run.created(webtransport(RecordState::Assigned));
    run.pass(60_000).running();
    assert_eq!(minted(&run.tick().list), Some(TokenKind::Transport));
    let mut own = run.clone();
    assert_eq!((own.ev(late()).rule, own.kind()), (Rule::M4, StateKind::C));
    // M.5 turned M to the signaling mint: the transport route's answer is a left mint's (C3).
    run.ev(Event::MintTransportUnavailable {
        id: ID.to_owned(),
        error: answer(409, "transport_unavailable"),
    });
    assert_eq!(minted(&run.tick().list), Some(TokenKind::Signaling));
    let state = run.launch.state().clone();
    let done = run.ev(late());
    assert_eq!((done.rule, done.list.len()), (Rule::M4, 0));
    assert_eq!(run.launch.state(), &state);
    // The signaling route's is still the end.
    assert_eq!(run.ev(not_reconnectable("conflict")).rule, Rule::M4);
    assert_eq!(run.kind(), StateKind::C);
}

#[test]
fn a_wake_floors_every_deadline_it_can_reach() {
    let wake = |run: &mut Run| {
        run.asleep(600_000).ev(Event::Resumed);
    };
    // The admission deadline, with 1 s left in P2.
    let mut run = Run::reach(StateKind::P2);
    run.pass(ADMISSION_MS - 1_000);
    wake(&mut run);
    run.tick_after(WAKE_FLOOR_MS - 1);
    assert_eq!(run.kind(), StateKind::P2);
    run.tick_after(1);
    gave_up(&run, Cause::Unconfirmed);
    // M's 10 s before it gives up the transport mint.
    let mut run = Run::launch();
    run.created(webtransport(RecordState::Assigned));
    run.pass(60_000).running();
    run.pass(TRANSPORT_MINT_FALLBACK_MS - 1_000);
    wake(&mut run);
    run.tick_after(WAKE_FLOOR_MS - 1);
    assert!(fallbacks(&run).is_empty());
    run.tick_after(1);
    assert_eq!(fallbacks(&run), ["connect_timeout"]);
    // W's 10 s for an offer.
    let mut run = Run::reach(StateKind::W);
    socket_open(&mut run);
    run.pass(NO_OFFER_MS - 1_000);
    wake(&mut run);
    run.tick_after(WAKE_FLOOR_MS - 1);
    assert_eq!(run.kind(), StateKind::W);
    run.tick_after(1);
    assert_eq!(
        (run.kind(), run.trace.last()),
        (StateKind::M, Some(&Rule::W17))
    );
    // K's 30 s cap.
    let mut run = Run::launch();
    run.ev(Event::Cancel);
    run.ev(Event::LaunchUnknown);
    run.pass(CLOSING_RECONCILE_CAP_MS - 1_000);
    wake(&mut run);
    run.tick_after(WAKE_FLOOR_MS - 1);
    assert_eq!(run.kind(), StateKind::K);
    run.tick_after(1);
    assert_eq!(run.ended().cause, Cause::CancelUnconfirmed);
}

#[test]
fn a_missing_offer_backs_off_the_next_attach() {
    let mut run = Run::reach(StateKind::W);
    socket_open(&mut run);
    run.tick_until_moved(500, 60_000);
    assert_eq!(run.trace.last(), Some(&Rule::W17));
    run.mint_token();
    run.tick();
    assert_eq!(attaches(&run).len(), 1, "0.5 s to wait: no attach yet");
    run.tick_after(BACKOFF_BASE_MS - 1);
    assert_eq!(attaches(&run).len(), 1);
    run.tick_after(1);
    assert_eq!(attaches(&run).len(), 2);
}

#[test]
fn the_silence_guard_comes_before_the_admission_deadline_in_p1() {
    // P1.1's order. A refusal, then three `POST`s that could not be sent: on the `Tick` where
    // the guard and the admission deadline both hold, the card names the link, not the refusal.
    let mut run = Run::launch();
    run.ev(Event::LaunchRetryable {
        refusal: answer(503, "capacity_exhausted"),
        retry_after_ms: None,
    });
    for _ in 0..3 {
        run.tick_until_moved(500, 60_000);
        run.ev(Event::LaunchNotSent {
            cause: SilenceCause::Unreachable,
        });
    }
    assert_eq!(run.launch.contact().unanswered, 3);
    run.pass(ADMISSION_MS).tick();
    gave_up(&run, Cause::NotSent);
    assert_eq!(run.ended().rule, Rule::P1_1);
}

#[test]
fn a_failed_attach_spends_its_token() {
    // R.2: the engine refused the command, and the token may have been redeemed. It is not
    // offered again, however young: a record that sends the launch round through H mints.
    let mut run = Run::reach(StateKind::R);
    run.tick();
    assert_eq!(run.ev(Event::AttachFailed).rule, Rule::R2);
    run.waiting(RecordState::Starting);
    run.running();
    assert_eq!((run.kind(), run.launch.attaches()), (StateKind::M, 1));
    assert_eq!(run.ids(), "P0.1 R.14 R.2 M.6 H.2");
}

/// Discovery finds nothing: every list is empty until P2 is left.
fn nothing_found(run: &mut Run) {
    while run.kind() == StateKind::P2 {
        if run.tick_after(1_000).list.contains(&Action::Discover) {
            run.ev(Event::NotFound);
        }
    }
}

fn posts(run: &Run) -> usize {
    run.count(|a| *a == Action::Post)
}

#[test]
fn a_card_never_offers_an_action_that_does_nothing() {
    // P0.4 with nothing to compare: the `POST` went unanswered, the Press saw no list and the
    // server is not known to honour its key. There is nothing to check again, so the card does not say
    // there is.
    let mut run = Run::launch_with(Press {
        key_honoured: false,
        ..press(true, false)
    });
    run.ev(Event::LaunchUnknown);
    gave_up(&run, Cause::NothingToCompare);
    assert_eq!(run.card().actions, [CardAction::Back]);
    assert_eq!(run.card().claim, Claim::Unknown);
    assert!(run.ended().unconfirmed.is_none() && run.ended().abandoned.is_none());
    assert!(!run.check_again() && !run.keep_waiting());

    // P1 after `POST`s that were never written: the silence guard ends it, and its card claims
    // no session and offers to try again, not to check one.
    let not_sent = |run: &mut Run, cause| run.ev(Event::LaunchNotSent { cause });
    let mut run = Run::launch();
    for _ in 0..2 {
        not_sent(&mut run, SilenceCause::Unreachable);
        run.tick_until_moved(500, 60_000);
        assert_eq!(run.kind(), StateKind::P0);
    }
    not_sent(&mut run, SilenceCause::Unreachable);
    run.pass(SILENCE_GUARD_MS).tick();
    gave_up(&run, Cause::NotSent);
    assert_eq!(run.ended().rule, Rule::P1_1);
    assert_eq!(run.card().actions, [CardAction::TryAgain, CardAction::Back]);
    assert_eq!(run.card().claim, Claim::NoSession);
    assert_eq!(run.ended().silence, Some(SilenceCause::Unreachable));
    assert!(run.ended().unconfirmed.is_none() && run.ended().abandoned.is_none());
    assert!(!run.check_again());
    // Two certificate failures: the same card, and the cause is kept for its words.
    let mut run = Run::launch();
    not_sent(&mut run, SilenceCause::Certificate);
    run.tick_until_moved(500, 60_000);
    not_sent(&mut run, SilenceCause::Certificate);
    run.tick();
    gave_up(&run, Cause::NotSent);
    assert_eq!(run.ended().silence, Some(SilenceCause::Certificate));
    assert_eq!(run.card().claim, Claim::NoSession);
    // After a refusal the guard says the same: a refusal made no session either.
    let mut run = Run::reach(StateKind::P1);
    for _ in 0..3 {
        run.tick_until_moved(500, 60_000);
        not_sent(&mut run, SilenceCause::Timeout);
    }
    run.pass(SILENCE_GUARD_MS).tick();
    gave_up(&run, Cause::NotSent);

    // Every other card that offers Check again has something to check: a session to read, or a
    // Press to reconcile. (`Watch` asserts this on every end of every walk.)
    let mut run = Run::reach(StateKind::P2);
    run.pass(ADMISSION_MS).tick();
    gave_up(&run, Cause::Unconfirmed);
    assert!(run.card().actions.contains(&CardAction::CheckAgain));
    assert!(run.ended().unconfirmed.is_some());
}

#[test]
fn a_released_session_is_not_followed_or_rejoined_again() {
    // G6: once the release is out the session is leaving, and nothing rejoins it or asks about
    // it again. (a) The stalled card: End session, then Keep waiting must not go on to attach.
    let (_, mut run) = held_for(record(RecordState::Assigned));
    gave_up(&run, Cause::ServerStalled);
    let now = run.clock.awake_ms;
    let left = run.launch.abandoned_mut().expect("the session is followed");
    assert!(!left.released());
    assert_eq!(left.end_session(now), Some(ID.to_owned()));
    assert!(left.released());
    assert_eq!(left.released_at(), Some(now));
    assert!(!run.keep_waiting(), "Keep waiting after End session");
    assert!(!run.check_again());
    assert_eq!(run.kind(), StateKind::E);
    // The same card with no release: Keep waiting goes on.
    let (_, mut run) = held_for(record(RecordState::Assigned));
    assert!(run.keep_waiting());

    // (b) The lost-contact card: End-and-play, then Check again must not read `running` and
    // offer Rejoin and End session for the session a second time.
    let lost = || {
        let mut run = Run::reach(StateKind::H);
        hang(&mut run);
        assert_eq!(run.ended().cause, Cause::LostContact);
        run
    };
    let mut run = lost();
    let now = run.clock.awake_ms;
    let left = run.launch.abandoned_mut().expect("the session is followed");
    assert_eq!(left.end_and_replace(now), Some(ID.to_owned()));
    assert!(!run.check_again(), "Check again after End-and-play");
    assert_eq!(run.kind(), StateKind::E);
    assert!(lost().check_again());

    // The launch keeps the release across an end, so even an entry that did go on could not
    // bring Rejoin or a second End session back.
    let mut run = Run::reach(StateKind::H);
    run.launch.released_at = Some(run.clock.awake_ms);
    hang(&mut run);
    let now = run.clock.awake_ms;
    let left = run.launch.abandoned_mut().expect("the session is followed");
    assert!(left.released());
    left.read(FollowRead::Record(&record(RecordState::Running)));
    assert_eq!(left.primary(), None);
    assert_eq!(left.end_session(now), None);
    assert_eq!(
        left.press(NextPress::Play { app: APP }),
        PressPlan::Queue { id: ID.to_owned() }
    );
    // A live launch has no abandoned session to act on.
    assert!(Run::reach(StateKind::H).launch.abandoned_mut().is_none());
}

#[test]
fn only_an_exact_match_of_a_keyed_press_is_this_presss_session() {
    // P2.1, G2. The session is this Press's only when discovery matched it by this Press's key.
    // Anything else is a guess: adopted, so Cancel detaches and never releases what may be
    // another device's game.
    for (keyed, exact) in [(true, true), (true, false), (false, true), (false, false)] {
        // A key the server is not known to honour: the guess is all there is (amendment 120
        // has its own test for the server that honours it).
        let mut run = Run::launch_with(if keyed {
            unhonoured()
        } else {
            press(false, true)
        });
        run.ev(Event::LaunchUnknown);
        let done = run.ev(Event::Found {
            record: record(RecordState::Assigned),
            exact,
        });
        let origin = if keyed && exact {
            Origin::Launch
        } else {
            Origin::Adopted
        };
        assert_eq!(
            (done.rule, run.kind(), run.launch.origin()),
            (Rule::P2_1, StateKind::H, origin),
            "keyed {keyed}, exact {exact}"
        );
        run.ev(Event::Cancel);
        if origin == Origin::Launch {
            assert_eq!(run.ended().outcome, Outcome::UserCancel);
            assert_eq!(run.releases(), [ID]);
        } else {
            assert_eq!(run.ended().outcome, Outcome::Detached, "{keyed} {exact}");
            assert!(run.releases().is_empty(), "keyed {keyed}, exact {exact}");
            assert_eq!(run.count(|a| matches!(a, Action::Detach { .. })), 1);
        }
    }
}

#[test]
fn nobody_connected_is_read_from_the_end_reason_never_from_the_failure_code() {
    let end = |reason: Option<&str>, code: Option<&str>| ServerEnd {
        end_reason: reason.map(str::to_owned),
        failure_code: code.map(str::to_owned),
        message: None,
    };
    assert!(end(Some("idle_timeout"), None).nobody_connected());
    assert!(end(Some("idle_timeout"), Some("client_never_connected")).nobody_connected());
    assert!(end(
        Some("idle_timeout"),
        Some("a_code_this_build_does_not_know")
    )
    .nobody_connected());
    assert!(end(Some("client_disconnected"), None).nobody_connected());
    // The failure code decides nothing, with another reason or with none.
    assert!(!end(Some("host_error"), Some("client_never_connected")).nobody_connected());
    assert!(!end(None, Some("client_never_connected")).nobody_connected());
    assert!(!end(None, Some("idle_timeout")).nobody_connected());
    assert!(!end(None, None).nobody_connected());
}

#[test]
fn an_unanswered_post_goes_again_once_a_launch_at_most() {
    // G2, lead decision: a guess by list cannot rule out that each `POST` made a session, so a
    // launch sends one more and then ends on the unconfirmed card. Every answer is lost here.
    let mut run = Run::launch();
    run.ev(Event::LaunchUnknown);
    nothing_found(&mut run);
    assert_eq!((run.kind(), posts(&run)), (StateKind::P0, 2));
    run.ev(Event::LaunchUnknown);
    assert_eq!(run.kind(), StateKind::P2, "discovery looks again");
    let looked_from = run.clock.awake_ms;
    nothing_found(&mut run);
    gave_up(&run, Cause::Unconfirmed);
    assert_eq!(run.ended().rule, Rule::P2_4);
    assert_eq!(posts(&run), 2, "one re-POST, no more");
    assert_eq!(run.clock.awake_ms - looked_from, RECONCILE_WINDOW_MS);
    assert_eq!(
        run.card().actions,
        [CardAction::CheckAgain, CardAction::Back]
    );
    let kept = run.ended().unconfirmed.clone().expect("the Press is kept");
    assert_eq!(REPOSTS, 1);

    // A `POST` that was never written, or was refused, made no session: sending it again is
    // not a re-POST and does not spend the one.
    let mut run = Run::launch();
    run.ev(Event::LaunchNotSent {
        cause: SilenceCause::Unreachable,
    });
    run.tick_until_moved(500, 60_000);
    run.ev(Event::LaunchRetryable {
        refusal: answer(503, "capacity_exhausted"),
        retry_after_ms: None,
    });
    run.tick_until_moved(500, 60_000);
    assert_eq!((run.kind(), posts(&run)), (StateKind::P0, 3));
    run.ev(Event::LaunchUnknown);
    nothing_found(&mut run);
    assert_eq!((run.kind(), posts(&run)), (StateKind::P0, 4));
    run.ev(Event::LaunchUnknown);
    nothing_found(&mut run);
    gave_up(&run, Cause::Unconfirmed);
    assert_eq!(posts(&run), 4);

    // A server that honours the key: a second `POST` with the same key cannot make a second
    // session, so the launch goes on until its admission deadline.
    let mut run = Run::launch_with(press(true, false));
    while run.launch.ended().is_none() {
        run.ev(Event::LaunchUnknown);
        nothing_found(&mut run);
    }
    gave_up(&run, Cause::Unconfirmed);
    assert!(posts(&run) > 2, "{} POSTs", posts(&run));

    // The next Play is the player's own choice: it looks first, then sends one.
    let mut run = Run::reconcile(kept, true);
    nothing_found(&mut run);
    assert_eq!((run.kind(), posts(&run)), (StateKind::P0, 1));
    run.ev(Event::LaunchUnknown);
    nothing_found(&mut run);
    gave_up(&run, Cause::Unconfirmed);
    assert_eq!(posts(&run), 1);
}

#[test]
fn a_press_is_kept_until_its_session_is_found() {
    // G2. A `POST` went unanswered, discovery found nothing and the `POST` went again. However
    // the launch ends from here, the first one may have made a session: the Press is kept, so
    // the next Play looks before it sends a third.
    let reposted = || {
        let mut run = Run::launch();
        run.ev(Event::LaunchUnknown);
        nothing_found(&mut run);
        assert_eq!((run.kind(), posts(&run)), (StateKind::P0, 2));
        run
    };
    let mine = Some(press(false, true));
    // A `401` or a `426` on the second `POST`.
    let update = Event::UpdateRequired {
        versions: Versions::default(),
    };
    for event in [Event::Unauthorized { session: None }, update] {
        let mut run = reposted();
        run.ev(event);
        assert_eq!(run.ended().unconfirmed, mine);
    }
    // It could not be sent, and the launch ends waiting in P1: unconfirmed, not "not sent".
    let mut run = reposted();
    run.ev(Event::LaunchNotSent {
        cause: SilenceCause::Unreachable,
    });
    run.pass(ADMISSION_MS).tick();
    gave_up(&run, Cause::Unconfirmed);
    assert_eq!(run.ended().rule, Rule::P1_1);
    assert_eq!(run.ended().unconfirmed, mine);
    assert_eq!(
        run.card().actions,
        [CardAction::CheckAgain, CardAction::Back]
    );
    assert_eq!(run.card().claim, Claim::Unknown);
    // The same when the silence guard ends that wait, and when the second was refused first.
    let mut run = reposted();
    for _ in 0..3 {
        run.ev(Event::LaunchNotSent {
            cause: SilenceCause::Unreachable,
        });
        run.tick_until_moved(500, 60_000);
    }
    run.ev(Event::LaunchNotSent {
        cause: SilenceCause::Unreachable,
    });
    run.pass(SILENCE_GUARD_MS).tick();
    gave_up(&run, Cause::Unconfirmed);
    let mut run = reposted();
    run.ev(Event::LaunchRetryable {
        refusal: answer(503, "capacity_exhausted"),
        retry_after_ms: None,
    });
    run.pass(ADMISSION_MS).tick();
    gave_up(&run, Cause::Unconfirmed);
    assert_eq!(run.ended().unconfirmed, mine);
    // Refused for good on the second: the refusal is shown, and the Press is still kept.
    let mut run = reposted();
    run.ev(Event::LaunchFinal {
        refusal: answer(403, "forbidden"),
    });
    assert_eq!(run.ended().outcome, Outcome::Rejected);
    assert_eq!(run.ended().unconfirmed, mine);

    // Once a session is known the Press is not kept: the session is what is followed.
    let own_401 = || Event::Unauthorized {
        session: Some(ID.to_owned()),
    };
    let mut run = reposted();
    run.created(record(RecordState::Assigned));
    run.ev(own_401());
    assert!(run.ended().unconfirmed.is_none() && run.ended().abandoned.is_some());
    let mut run = Run::reach(StateKind::P2);
    run.ev(Event::Found {
        record: record(RecordState::Assigned),
        exact: false,
    });
    run.ev(own_401());
    assert!(run.ended().unconfirmed.is_none() && run.ended().abandoned.is_some());
    // And a launch whose `POST` was always answered never keeps one.
    let mut run = Run::reach(StateKind::P1);
    run.pass(ADMISSION_MS + ADMISSION_GRACE_CAP_MS).tick();
    assert_eq!(run.ended().outcome, Outcome::Rejected);
    assert!(run.ended().unconfirmed.is_none());
}

#[test]
fn no_attach_goes_out_while_the_last_record_read_is_not_running() {
    // D1. A waiting record in W or A is only logged (W.15, A.17), so R can be entered with it
    // as the last read. R.14 then owes a fresh record first.
    let mut run = Run::launch();
    run.created(webtransport(RecordState::Running));
    attach(&mut run, false, false);
    assert_eq!(attaches(&run), [Transport::WebTransport]);
    assert_eq!(run.waiting(RecordState::Starting).rule, Rule::A17);
    assert_eq!(
        run.wt_fallback(FallbackReason::ConnectFailed).rule,
        Rule::A15
    );
    assert_eq!(run.kind(), StateKind::R, "the launch token is still usable");
    let done = run.tick();
    assert_eq!(done.rule, Rule::R14);
    assert_eq!(
        run.launch.state(),
        &State::H {
            held: Held::FreshOwed
        }
    );
    assert_eq!(attaches(&run).len(), 1, "no attach on a `starting` record");
    // H reads the record: still waiting holds, `running` lets the attach go.
    assert_eq!(polls(&run.tick_after(1_000).list), 1);
    run.waiting(RecordState::Starting);
    run.tick_after(1_000);
    assert_eq!(attaches(&run).len(), 1);
    run.running();
    attach(&mut run, false, false);
    assert_eq!(attaches(&run), [Transport::WebTransport, Transport::WebRtc]);
    assert!(run.ids().contains("A.17 A.15 R.14 H.7"));

    // The same through M: W.15, a lost socket, a mint, and R.
    let mut run = Run::reach(StateKind::W);
    assert_eq!(run.waiting(RecordState::Starting).rule, Rule::W15);
    assert_eq!(run.send(EventKind::SocketLost).rule, Rule::W3);
    mint(&mut run);
    let before = attaches(&run).len();
    run.tick_after(BACKOFF_MAX_MS);
    assert_eq!((run.kind(), attaches(&run).len()), (StateKind::H, before));
    // A `running` read in R keeps it there: the control.
    let mut run = Run::reach(StateKind::W);
    run.send(EventKind::SocketLost);
    mint(&mut run);
    attach(&mut run, false, false);
    assert_eq!(attaches(&run).len(), before + 1);
}

#[test]
fn an_assign_bound_of_zero_is_no_bound() {
    use RecordState::Assigned;
    // The contract: zero is no bound, as null is. Read as an integer it would be clamped to
    // 30 s and give up at 90 s, and no later integer would be read.
    let zero = Record {
        assign_timeout_s: Some(0),
        ..record(Assigned)
    };
    assert_eq!(held_for(zero).0, ASSIGNED_CEILING_MS);
    // The first real integer after it is the bound: 110 s and the margin from its receipt.
    assert_eq!(
        held_while(
            Assigned,
            false,
            &[(0, Some(0), None), (20_000, Some(110), None)]
        ),
        20_000 + 110_000 + SERVED_CLOCK_MARGIN_MS
    );
    // And a zero after an integer withdraws it, as a null does: the local 300 s again.
    assert_eq!(
        held_while(
            Assigned,
            false,
            &[(0, Some(110), None), (20_000, Some(0), None)]
        ),
        ASSIGNED_CEILING_MS
    );
}

#[test]
fn a_wake_does_not_add_a_second_mint_to_the_one_in_flight() {
    let mints = |run: &Run| run.count(|a| matches!(a, Action::Mint { .. }));
    let mut run = Run::reach(StateKind::M);
    assert!(minted(&run.tick().list).is_some());
    // 200 wakes while that mint is out.
    for _ in 0..200 {
        let done = run.ev(Event::Resumed);
        assert_eq!(done.rule, Rule::X12);
        assert!(done.list.is_empty());
    }
    assert_eq!(mints(&run), 1);
    // Its request limit passes with no answer: M.16 asks again, once.
    assert!(minted(&run.tick_after(REQUEST_LIMIT_MS - 1).list).is_none());
    assert!(minted(&run.tick_after(1).list).is_some());
    assert!(run.ev(Event::Resumed).list.is_empty());
    // Answered with an error: nothing is in flight, so a wake mints now and does not wait out
    // the backoff. The second wake finds that mint out.
    mint_503(&mut run);
    assert!(minted(&run.ev(Event::Resumed).list).is_some());
    assert!(run.ev(Event::Resumed).list.is_empty());
    assert_eq!(mints(&run), 3);
    // No answer at all frees it the same way.
    run.mint_unanswered(SilenceCause::Timeout, 0);
    assert!(minted(&run.ev(Event::Resumed).list).is_some());
    // Before M has asked for anything, the wake's mint is the first.
    let mut run = Run::reach(StateKind::M);
    assert!(minted(&run.ev(Event::Resumed).list).is_some());
    assert!(minted(&run.tick().list).is_none());
    assert_eq!(mints(&run), 1);
}

#[test]
fn a_frame_of_the_open_epoch_plays_without_a_connection_reported_first() {
    // A.3 and W.10 play a first frame whatever came before it. H.5, M.8 and R.7 do the same
    // for a peer the launch kept: the frame is the proof, and dropping it would make R.1
    // rebuild a peer that is showing video.
    let mut run = socket_lost_while_connecting();
    assert_eq!(run.launch.peers(), Peers::Built);
    assert_eq!(run.first_frame().rule, Rule::M8);
    assert!(run.launch.is_playing());
    assert_eq!(run.count(|a| *a == Action::StopEngine), 0);
    let mut run = socket_lost_while_connecting();
    run.mint_token();
    assert_eq!(run.first_frame().rule, Rule::R7);
    assert!(run.launch.is_playing());
    let mut run = socket_lost_while_connecting();
    run.mint_token();
    run.ev(Event::Resumed);
    assert_eq!(run.first_frame().rule, Rule::H5);
    assert!(run.launch.is_playing());

    // Not from peers that were reported dead, in any of the three.
    let mut run = socket_lost_while_connecting();
    let stamp = run.stamp();
    assert_eq!(run.ev(Event::PeersLost { stamp }).rule, Rule::M9);
    assert_eq!(run.launch.peers(), Peers::Dead);
    run.first_frame();
    assert_eq!(run.kind(), StateKind::M);
    run.mint_token();
    run.first_frame();
    assert_eq!(run.kind(), StateKind::R);
    run.ev(Event::Resumed);
    run.first_frame();
    assert_eq!(run.kind(), StateKind::H);
    // Nor in an epoch that has no peers: nothing was attached yet, or the engine was stopped.
    for kind in [StateKind::H, StateKind::M, StateKind::R] {
        let mut run = Run::reach(kind);
        assert_eq!(run.launch.peers(), Peers::None);
        run.first_frame();
        assert_eq!(run.kind(), kind);
    }
    let run = Run::reach(StateKind::C);
    assert_eq!(
        run.launch.peers(),
        Peers::None,
        "StopEngine closed the epoch"
    );
    // What each report makes of the peers.
    let mut run = Run::reach(StateKind::W);
    assert_eq!(run.launch.peers(), Peers::Built);
    connected(&mut run);
    assert_eq!(run.launch.peers(), Peers::Alive);
    run.send(EventKind::HostAway);
    assert_eq!(run.launch.peers(), Peers::Dead);
}

#[test]
fn the_first_offer_is_remembered_until_the_launch_ends() {
    // The second erratum to amendment 111: an attach retried before this client's first offer
    // for the session is not a rebuild. W.1 is the boundary, and the launch keeps it.
    let mut run = Run::reach(StateKind::W);
    assert!(!run.launch.offer_seen());
    // Retries before any offer leave it unset: a lost socket, then no offer for 10 s.
    assert_eq!(run.send(EventKind::SocketLost).rule, Rule::W3);
    mint(&mut run);
    attach(&mut run, false, false);
    socket_open(&mut run);
    run.tick_until_moved(1_000, 60_000);
    assert_eq!(run.trace.last(), Some(&Rule::W17));
    assert_eq!((run.kind(), run.launch.offer_seen()), (StateKind::M, false));
    mint(&mut run);
    attach(&mut run, false, false);
    assert_eq!((run.kind(), run.launch.attaches()), (StateKind::W, 3));
    assert!(!run.launch.offer_seen());
    // The first offer.
    assert_eq!(offer(&mut run).rule, Rule::W1);
    assert!(run.launch.offer_seen());
    // It is kept through a reattach that builds new peers in a new epoch: this launch is not
    // equal to one that never saw an offer.
    let epoch = run.launch.epoch();
    assert_eq!(run.send(EventKind::SocketLost).rule, Rule::A5);
    assert!(run.launch.offer_seen());
    mint(&mut run);
    attach(&mut run, false, false);
    assert_eq!((run.kind(), run.launch.epoch()), (StateKind::W, epoch + 1));
    assert!(run.launch.offer_seen());
    // And to the end.
    offer(&mut run);
    run.first_frame();
    assert!(run.launch.is_playing() && run.launch.offer_seen());
    // A give-up keeps it too; a WebTransport attach sees no offer.
    let mut run = Run::reach(StateKind::A);
    run.send(EventKind::Unplayable);
    assert!(run.launch.offer_seen());
    let mut run = Run::launch();
    run.created(webtransport(RecordState::Running));
    attach(&mut run, false, false);
    connected(&mut run);
    assert!(!run.launch.offer_seen());
}

#[test]
fn a_signaling_mint_is_retried_only_where_a_retry_can_help() {
    // The contract owner's ruling: retried on a network error, an empty or unreadable answer,
    // a `5xx` or a `429`; `409` means the session ended; any other `4xx` fails at once.
    let answered = |status: u16| {
        let mut run = Run::reach(StateKind::M);
        assert_eq!(minted(&run.tick().list), Some(TokenKind::Signaling));
        let done = run.ev(Event::MintRetry {
            id: ID.to_owned(),
            error: answer(status, "mint_error"),
            route: TokenKind::Signaling,
            retry_after_ms: None,
        });
        assert_eq!(done.rule, Rule::M2, "{status}");
        run
    };
    for status in [503, 500, 502, 429, 201] {
        let mut run = answered(status);
        assert_eq!(run.kind(), StateKind::M, "{status}");
        assert!(
            minted(&run.tick_after(BACKOFF_BASE_MS).list).is_some(),
            "{status}"
        );
    }
    // A network error.
    let mut run = Run::reach(StateKind::M);
    run.tick();
    assert_eq!(
        run.mint_unanswered(SilenceCause::Unreachable, 0).rule,
        Rule::M3
    );
    assert_eq!(run.kind(), StateKind::M);
    assert!(minted(&run.tick_after(BACKOFF_BASE_MS).list).is_some());
    // Fails at once, with the error on the card.
    for status in [403, 400, 422] {
        let run = answered(status);
        gave_up(&run, Cause::CouldNotConnect(Stage::Mint));
        assert_eq!(run.ended().answer, Some(answer(status, "mint_error")));
        assert_eq!(
            run.card().actions,
            [CardAction::Rejoin, CardAction::EndSession]
        );
    }
    // Unless the `4xx` has no code: then it is not the control plane's, and is an answer that
    // could not be read.
    for status in [400, 403, 404, 409, 426] {
        let mut run = Run::reach(StateKind::M);
        run.tick();
        run.ev(Event::MintRetry {
            id: ID.to_owned(),
            error: Answer {
                status,
                code: None,
                message: None,
            },
            route: TokenKind::Signaling,
            retry_after_ms: None,
        });
        assert_eq!(run.kind(), StateKind::M, "{status}");
        assert!(minted(&run.tick_after(BACKOFF_BASE_MS).list).is_some());
    }
    // `404`, `401` and `409` arrive as their own events (C3) and end the wait their own way.
    let mut run = Run::reach(StateKind::M);
    assert_eq!(run.send(EventKind::Gone).rule, Rule::X6);
    assert_eq!(run.ended().cause, Cause::Gone);
    let mut run = Run::reach(StateKind::M);
    run.ev(Event::Unauthorized {
        session: Some(ID.to_owned()),
    });
    assert_eq!(run.ended().cause, Cause::SignIn);
    let mut run = Run::reach(StateKind::M);
    assert_eq!(run.ev(not_reconnectable("conflict")).rule, Rule::M4);
    assert_eq!(run.kind(), StateKind::C);

    // The transport-token route: the same answers are retried, and any other ends that mint at
    // once too, which leaves WebTransport for WebRTC and does not end the launch.
    let transport = |run: &mut Run, status: u16| {
        run.ev(Event::MintRetry {
            id: ID.to_owned(),
            error: answer(status, "mint_error"),
            route: TokenKind::Transport,
            retry_after_ms: None,
        })
    };
    let minting_transport = || {
        let mut run = Run::launch();
        run.created(webtransport(RecordState::Assigned));
        run.pass(60_000);
        run.ev(Event::RecordRunning {
            record: webtransport(RecordState::Running),
        });
        assert_eq!(minted(&run.tick().list), Some(TokenKind::Transport));
        run
    };
    let mut run = minting_transport();
    assert_eq!(transport(&mut run, 503).rule, Rule::M2);
    assert_eq!(
        (run.kind(), run.launch.want()),
        (StateKind::M, Transport::WebTransport)
    );
    assert!(fallbacks(&run).is_empty());
    assert_eq!(
        minted(&run.tick_after(BACKOFF_BASE_MS).list),
        Some(TokenKind::Transport)
    );
    assert_eq!(transport(&mut run, 403).rule, Rule::M2);
    assert_eq!(
        (run.kind(), run.launch.want()),
        (StateKind::M, Transport::WebRtc)
    );
    assert_eq!(fallbacks(&run), ["connect_failed"]);
    assert_eq!(minted(&run.tick().list), Some(TokenKind::Signaling));
    // A launch token that is still usable is used instead of a mint (as M.5).
    let mut run = Run::launch();
    run.created(webtransport(RecordState::Running));
    attach(&mut run, false, false);
    run.wt_retryable(WtRetry::AuthFailed);
    assert_eq!(minted(&run.tick().list), Some(TokenKind::Transport));
    assert_eq!(transport(&mut run, 403).rule, Rule::M2);
    assert_eq!(
        (run.kind(), run.launch.want()),
        (StateKind::R, Transport::WebRtc)
    );
    // A late answer of the transport mint, once M has turned to the signaling mint, is of a
    // mint the launch left: ignored, and it does not free the mint that is in flight.
    let mut run = minting_transport();
    transport(&mut run, 403);
    assert_eq!(minted(&run.tick().list), Some(TokenKind::Signaling));
    let before = run.launch.clone();
    assert_eq!(transport(&mut run, 403).rule, Rule::M2);
    assert_eq!(run.launch, before);
    // The signaling mint's own `403` then ends it.
    run.ev(Event::MintRetry {
        id: ID.to_owned(),
        error: answer(403, "forbidden"),
        route: TokenKind::Signaling,
        retry_after_ms: None,
    });
    gave_up(&run, Cause::CouldNotConnect(Stage::Mint));
}

#[test]
fn try_again_during_the_reaps_teardown_waits_out_home_in_use() {
    // Erratum to amendment 117, known edge: while the agent tears down a session nobody
    // connected to, its row still reads `running`, so a new launch is refused
    // `409 home_in_use` until the `failed` report. Mapped as retryable (C3), that is a short
    // wait, not a hard refusal: the `POST` goes again with the back-off until it is taken.
    let in_use = |run: &mut Run| {
        run.ev(Event::LaunchRetryable {
            refusal: answer(409, "home_in_use"),
            retry_after_ms: None,
        })
    };
    let mut run = Run::launch();
    let started = run.clock.awake_ms;
    let mut waits = Vec::new();
    for _ in 0..5 {
        assert_eq!(in_use(&mut run).rule, Rule::P0_2);
        assert!(run.launch.ended().is_none(), "not a hard refusal");
        waits.push(run.tick_until_moved(500, 60_000));
        assert_eq!(run.kind(), StateKind::P0);
    }
    assert_eq!(waits, [500, 1_000, 2_000, 4_000, 8_000]);
    assert_eq!(run.count(|a| *a == Action::Post), 6);
    // The teardown is over: the launch is taken, and it plays.
    run.created(record(RecordState::Assigned));
    assert!(plays_from_here(&mut run));
    assert!(run.releases().is_empty());
    assert!(run.clock.awake_ms - started < 20_000);
    // A holder that never goes away: bounded by the admission deadline, then the server's own
    // refusal is what is shown, on the toast, and no session is claimed or followed.
    let mut run = Run::launch();
    let started = run.clock.awake_ms;
    while run.launch.ended().is_none() {
        in_use(&mut run);
        run.tick_until_moved(500, 60_000);
    }
    assert_eq!(run.clock.awake_ms - started, ADMISSION_MS);
    assert_eq!(run.ended().outcome, Outcome::Rejected);
    assert_eq!(run.ended().answer, Some(answer(409, "home_in_use")));
    assert!(run.ended().abandoned.is_none() && run.ended().unconfirmed.is_none());
    // The mapping is what makes it tolerant: as a final refusal the same 409 ends at once.
    let mut run = Run::launch();
    run.ev(Event::LaunchFinal {
        refusal: answer(409, "home_in_use"),
    });
    assert_eq!(run.ended().rule, Rule::P0_3);
}

/// A Press that sends a key to a server that advertised `launch_idempotency_v1`.
fn honoured() -> Press {
    press(true, true)
}

/// The same key on a server that does not honour it, or was not asked yet.
fn unhonoured() -> Press {
    Press {
        key_honoured: false,
        ..press(true, true)
    }
}

/// A launch whose `POST` was lost, discovery found nothing, and the one repeat is in flight.
fn repeating(press: Press) -> Run {
    let mut run = Run::launch_with(press);
    run.ev(Event::LaunchUnknown);
    nothing_found(&mut run);
    assert_eq!((run.kind(), posts(&run)), (StateKind::P0, 2));
    run
}

fn refused(run: &mut Run, retry_after_ms: Option<Ms>) -> Actions {
    run.ev(Event::LaunchRetryable {
        refusal: answer(503, "capacity_exhausted"),
        retry_after_ms,
    })
}

#[test]
fn a_refused_repeat_does_not_buy_another() {
    // One repeat of a launch whose answer was lost. Refused, it is not sent again: the wait in
    // P1 ends the launch unconfirmed on its first `Tick`, whatever `Retry-After` said.
    for hint in [None, Some(0), Some(600_000)] {
        let mut run = repeating(press(false, true));
        assert_eq!(refused(&mut run, hint).rule, Rule::P0_2);
        assert_eq!(run.kind(), StateKind::P1);
        run.tick_after(250);
        gave_up(&run, Cause::Unconfirmed);
        assert_eq!(run.ended().rule, Rule::P1_1);
        assert_eq!(posts(&run), 2, "{hint:?}: one repeat");
        assert_eq!(run.ended().unconfirmed, Some(press(false, true)));
        assert_eq!(
            run.card().actions,
            [CardAction::CheckAgain, CardAction::Back]
        );
    }
    // The same for a key the server does not honour.
    let mut run = repeating(unhonoured());
    refused(&mut run, Some(0));
    run.tick();
    gave_up(&run, Cause::Unconfirmed);
    assert_eq!(posts(&run), 2);
    // A repeat that was never written was no repeat: it is sent, and its refusal then ends it.
    let mut run = repeating(press(false, true));
    run.ev(Event::LaunchNotSent {
        cause: SilenceCause::Unreachable,
    });
    run.tick_until_moved(500, 60_000);
    assert_eq!((run.kind(), posts(&run)), (StateKind::P0, 3));
    refused(&mut run, None);
    run.tick();
    gave_up(&run, Cause::Unconfirmed);
    assert_eq!(posts(&run), 3);
    // A launch whose answer was never lost is refused and retried as before.
    let mut run = Run::launch();
    for _ in 0..4 {
        refused(&mut run, None);
        run.tick_until_moved(500, 60_000);
        assert_eq!(run.kind(), StateKind::P0);
    }
    assert_eq!(posts(&run), 5);
    // Where the server honours the key the repeat is free: a refusal that made no record leaves
    // the key usable, through `Retry-After` waits too, until the admission deadline.
    let mut run = repeating(honoured());
    for hint in [None, Some(2_000), None] {
        refused(&mut run, hint);
        run.tick_until_moved(500, 60_000);
        assert_eq!(run.kind(), StateKind::P0);
    }
    assert_eq!(posts(&run), 5);
}

#[test]
fn leaving_after_an_unanswered_post_looks_for_its_session() {
    // The first `POST` may have made a session. Cancel must not end as if there were none:
    // K looks for it, says so when it cannot tell, and the Press is kept for the next Play.
    let unconfirmed_cancel = |run: &mut Run| {
        assert_eq!(run.kind(), StateKind::K);
        while run.kind() == StateKind::K {
            if run.tick_after(1_000).list.contains(&Action::Discover) {
                run.ev(Event::NotFound);
            }
        }
        let ended = run.ended();
        assert_eq!(
            (ended.outcome, ended.cause, ended.rule),
            (Outcome::UserCancel, Cause::CancelUnconfirmed, Rule::K11)
        );
        assert_eq!(ended.unconfirmed, Some(press(false, true)));
        assert!(run
            .actions
            .contains(&Action::Publish(Notice::Note(Cause::CancelUnconfirmed))));
        assert!(run.releases().is_empty());
    };
    // Lost, looked, repeated, refused, waiting in P1: Cancel and End session alike.
    for leave in [Event::Cancel, Event::End] {
        let mut run = repeating(press(false, true));
        refused(&mut run, None);
        assert_eq!(run.kind(), StateKind::P1);
        let done = run.ev(leave);
        assert_eq!(done.list, [Action::Discover]);
        unconfirmed_cancel(&mut run);
    }
    // Cancel while the repeat is in flight, then its answer: a refusal, a final refusal, or
    // never sent. None of them says the first `POST` made nothing.
    for (answer_of_the_repeat, rule) in [
        (
            Event::LaunchRetryable {
                refusal: answer(503, "capacity_exhausted"),
                retry_after_ms: None,
            },
            Rule::K2,
        ),
        (
            Event::LaunchFinal {
                refusal: answer(409, "home_in_use"),
            },
            Rule::K3,
        ),
        (
            Event::LaunchNotSent {
                cause: SilenceCause::Unreachable,
            },
            Rule::K4,
        ),
    ] {
        let mut run = repeating(press(false, true));
        run.ev(Event::Cancel);
        let done = run.ev(answer_of_the_repeat);
        assert_eq!((done.rule, run.kind()), (rule, StateKind::K));
        assert_eq!(done.list, [Action::Discover]);
        // A session found by guess is offered for End session, not released.
        let mut found = run.clone();
        found.ev(Event::Found {
            record: record(RecordState::Running),
            exact: false,
        });
        assert_eq!(found.ended().cause, Cause::UnconfirmedGuess);
        unconfirmed_cancel(&mut run);
    }
    // Cancel while discovery was looking (P2), and after an unknown answer in K (K.5): the
    // Press is kept there too.
    let mut run = Run::reach(StateKind::P2);
    run.ev(Event::Cancel);
    unconfirmed_cancel(&mut run);
    let mut run = Run::launch();
    run.ev(Event::Cancel);
    assert_eq!(run.ev(Event::LaunchUnknown).rule, Rule::K5);
    unconfirmed_cancel(&mut run);
    // With nothing to find a session by, K.5 keeps no Press: there is nothing to reconcile.
    let mut run = Run::launch_with(press(false, false));
    run.ev(Event::Cancel);
    run.ev(Event::LaunchUnknown);
    while run.kind() == StateKind::K {
        run.tick_after(1_000);
    }
    assert!(run.ended().unconfirmed.is_none());

    // The controls: no `POST` of the launch went unanswered, so there is no session to look
    // for. P1 ends at once, and so does K on the answer.
    let mut run = Run::reach(StateKind::P1);
    let done = run.ev(Event::Cancel);
    assert!(done.list.iter().all(|a| *a != Action::Discover));
    assert_eq!(run.ended().cause, Cause::UserCancel);
    assert!(run.ended().unconfirmed.is_none());
    for kind in [
        EventKind::LaunchRetryable,
        EventKind::LaunchFinal,
        EventKind::LaunchNotSent,
    ] {
        let mut run = Run::reach(StateKind::K);
        run.send(kind);
        assert_eq!(run.ended().cause, Cause::UserCancel, "{kind:?}");
        assert!(run.ended().unconfirmed.is_none());
    }
}

#[test]
fn a_reads_silence_does_not_free_the_mint() {
    let mints = |run: &Run| run.count(|a| matches!(a, Action::Mint { .. }));
    // In M the mint is out and the other beat polls. That poll's silence is not the mint's.
    let mut run = Run::reach(StateKind::M);
    assert!(minted(&run.tick().list).is_some());
    assert_eq!(polls(&run.tick_after(500).list), 1);
    assert_eq!(
        run.unanswered(SilenceCause::Unreachable, 100).rule,
        Rule::M3
    );
    assert_eq!(
        run.launch.contact().unanswered,
        1,
        "it is silence all the same"
    );
    for _ in 0..8 {
        assert!(minted(&run.tick_after(500).list).is_none());
    }
    assert_eq!(mints(&run), 1);
    // The mint's own silence does: the next one goes out after the backoff.
    assert_eq!(run.mint_unanswered(SilenceCause::Timeout, 0).rule, Rule::M3);
    assert!(minted(&run.tick_after(BACKOFF_BASE_MS).list).is_some());
    assert_eq!(mints(&run), 2);
    // And a mint's silence does not say the read was answered: no second poll in its place.
    let mut run = Run::reach(StateKind::M);
    run.tick();
    assert_eq!(polls(&run.tick_after(500).list), 1);
    run.mint_unanswered(SilenceCause::Timeout, 0);
    assert_eq!(polls(&run.tick_after(100).list), 0);
}

#[test]
fn a_guess_taken_leaves_no_press_beside_it() {
    // K.6 on a guess: the session is what is followed, and offered for End session. The Press
    // is not kept beside it, so the next Play has one plan, not two.
    let mut run = Run::reach(StateKind::P2);
    run.ev(Event::Cancel);
    run.ev(Event::Found {
        record: record(RecordState::Assigned),
        exact: false,
    });
    assert_eq!(run.ended().cause, Cause::UnconfirmedGuess);
    assert!(run.ended().abandoned.is_some());
    assert!(run.ended().unconfirmed.is_none());
    // Check again on it reads that session, and the end it reaches keeps none either.
    assert!(run.check_again());
    run.running();
    assert_eq!(run.ended().cause, Cause::StillRunning);
    assert!(run.ended().abandoned.is_some() && run.ended().unconfirmed.is_none());
}

#[test]
fn leaving_webtransport_leaves_its_peers() {
    // A WebTransport connection that was up when its socket dropped is kept (A.5). When the
    // launch then leaves WebTransport, that connection is left with it: its peers are dead,
    // and the WebRTC attach builds its own whatever the engine reports.
    let on_webtransport = || {
        let mut run = Run::launch();
        run.created(webtransport(RecordState::Running));
        attach(&mut run, false, false);
        assert_eq!(attaches(&run), [Transport::WebTransport]);
        connected(&mut run);
        assert_eq!(run.launch.peers(), Peers::Alive);
        run
    };
    // Through M.5: the socket dropped, and the mint of a fresh transport token is refused.
    let unavailable = || Event::MintTransportUnavailable {
        id: ID.to_owned(),
        error: answer(409, "transport_unavailable"),
    };
    let mut run = on_webtransport();
    assert_eq!(run.send(EventKind::SocketLost).rule, Rule::A5);
    assert_eq!(run.launch.peers(), Peers::Alive);
    assert_eq!(
        minted(&run.tick_after(BACKOFF_BASE_MS).list),
        Some(TokenKind::Transport)
    );
    assert_eq!(run.ev(unavailable()).rule, Rule::M5);
    assert_eq!(
        (run.kind(), run.launch.peers()),
        (StateKind::R, Peers::Dead)
    );
    assert_eq!(
        asked(&attach(&mut run, true, true).list),
        [Pc::Video],
        "nothing is kept"
    );
    assert_eq!(run.kind(), StateKind::W);
    // Through M.16: the transport mint got no answer for 10 s.
    let mut run = on_webtransport();
    run.send(EventKind::SocketLost);
    run.tick_after(BACKOFF_BASE_MS);
    run.tick_after(TRANSPORT_MINT_FALLBACK_MS);
    assert_eq!(run.launch.want(), Transport::WebRtc);
    assert_eq!(run.launch.peers(), Peers::Dead);
    // The transport mint that was out is a mint the launch left: with no launch token to use,
    // M turns to the signaling mint, and a wake mints it at once instead of waiting for the
    // answer of the other.
    let mut run = Run::launch();
    run.created(webtransport(RecordState::Assigned));
    run.pass(60_000);
    run.running();
    assert_eq!(minted(&run.tick().list), Some(TokenKind::Transport));
    assert_eq!(run.ev(unavailable()).rule, Rule::M5);
    assert_eq!(run.kind(), StateKind::M);
    assert_eq!(
        minted(&run.ev(Event::Resumed).list),
        Some(TokenKind::Signaling)
    );
    // Through A.15: the engine closed WebTransport and fell back.
    let mut run = on_webtransport();
    assert_eq!(
        run.wt_fallback(FallbackReason::ConnectFailed).rule,
        Rule::A15
    );
    assert_eq!(
        (run.kind(), run.launch.peers()),
        (StateKind::R, Peers::Dead)
    );
    assert_eq!(asked(&attach(&mut run, true, true).list), [Pc::Video]);
    // Through A.14: the one fresh transport token builds a new connection.
    let mut run = on_webtransport();
    assert_eq!(run.wt_retryable(WtRetry::StreamLost).rule, Rule::A14);
    assert_eq!(
        (run.kind(), run.launch.peers()),
        (StateKind::M, Peers::Dead)
    );
    run.first_frame();
    assert_eq!(
        run.kind(),
        StateKind::M,
        "a frame of the connection it left"
    );
}

#[test]
fn the_record_says_which_transport_until_the_first_attach() {
    // Amendment 120: the `200` to a repeated `POST` carries the session as GET serves it, with
    // no tokens and a `transport` that may still be provisional. The record read later says
    // which one the launch wants.
    let later = |state| Event::RecordWaiting {
        record: webtransport(state),
    };
    let running = |record: Record| Event::RecordRunning { record };
    let mut run = repeating(honoured());
    run.ev(Event::LaunchCreated {
        record: record(RecordState::Assigned),
        signaling: None,
        transport: None,
    });
    assert_eq!(
        (run.kind(), run.launch.want()),
        (StateKind::H, Transport::WebRtc)
    );
    assert_eq!(run.ev(later(RecordState::Starting)).rule, Rule::H1);
    assert_eq!(run.launch.want(), Transport::WebTransport);
    assert_eq!(
        run.ev(running(webtransport(RecordState::Running))).rule,
        Rule::H2
    );
    assert_eq!(minted(&run.tick().list), Some(TokenKind::Transport));
    // On the `running` read alone, and the other way round.
    let mut run = Run::launch();
    run.created(record(RecordState::Assigned));
    run.pass(60_000);
    run.ev(running(webtransport(RecordState::Running)));
    assert_eq!(minted(&run.tick().list), Some(TokenKind::Transport));
    let mut run = Run::launch();
    run.created(webtransport(RecordState::Assigned));
    run.pass(60_000);
    run.ev(running(record(RecordState::Running)));
    assert_eq!(run.launch.want(), Transport::WebRtc);
    assert_eq!(minted(&run.tick().list), Some(TokenKind::Signaling));

    // Never for a rejoin: it attaches the WebRTC tail whatever the session's transport (D7).
    let mut run = Run::rejoin();
    run.ev(later(RecordState::Starting));
    run.ev(running(webtransport(RecordState::Running)));
    assert_eq!(run.launch.want(), Transport::WebRtc);
    assert_eq!(minted(&run.tick().list), Some(TokenKind::Signaling));
    // Not after the first attach: what the launch attached with stands.
    let mut run = Run::reach(StateKind::A);
    assert_eq!(run.send(EventKind::NotAssigned).rule, Rule::A8);
    run.ev(later(RecordState::Starting));
    run.ev(running(webtransport(RecordState::Running)));
    assert_eq!(run.launch.want(), Transport::WebRtc);
    // And not once WebTransport was left for good, before any attach: M.5, then a record
    // that still says `webtransport`.
    let mut run = Run::launch();
    run.created(webtransport(RecordState::Assigned));
    run.pass(60_000);
    run.ev(running(webtransport(RecordState::Running)));
    run.tick();
    run.ev(Event::MintTransportUnavailable {
        id: ID.to_owned(),
        error: answer(409, "transport_unavailable"),
    });
    assert_eq!(run.launch.want(), Transport::WebRtc);
    assert_eq!(run.ev(later(RecordState::Starting)).rule, Rule::M6);
    run.ev(running(webtransport(RecordState::Running)));
    assert_eq!(run.launch.want(), Transport::WebRtc);
    assert_eq!(fallbacks(&run).len(), 1);
}

#[test]
fn a_repeat_answered_200_follows_the_session_and_mints_its_own_tokens() {
    // Amendment 120: same key, same body: `200` with the session and no `signaling`. Whichever
    // of two overlapping requests gets the `201`, either answer is `LaunchCreated`.
    let answered_200 = |run: &mut Run, state| {
        run.ev(Event::LaunchCreated {
            record: record(state),
            signaling: None,
            transport: None,
        })
    };
    let mut run = repeating(honoured());
    assert_eq!(
        answered_200(&mut run, RecordState::Assigned).rule,
        Rule::P0_1
    );
    assert_eq!(
        (run.kind(), run.launch.origin(), run.launch.id()),
        (StateKind::H, Origin::Launch, Some(ID))
    );
    run.pass(1_000);
    run.running();
    assert_eq!(run.kind(), StateKind::M, "no token came with the answer");
    assert!(plays_from_here(&mut run));
    assert!(run.releases().is_empty());
    // It is this Press's session: Cancel releases it.
    let mut run = repeating(honoured());
    answered_200(&mut run, RecordState::Starting);
    run.ev(Event::Cancel);
    assert_eq!(run.releases(), [ID]);

    // An error answered after the insert leaves a failed record bound to the key, and the
    // repeat reads it: the server's end with Try again. The Press is dropped (its key names a
    // session that failed; the driver makes a new one), and nothing is released.
    for state in [
        RecordState::Failed,
        RecordState::Stopped,
        RecordState::Stopping,
    ] {
        let mut run = repeating(honoured());
        answered_200(&mut run, state);
        let ended = run.ended();
        assert_eq!(
            (ended.outcome, ended.cause),
            (Outcome::ServerEnd, Cause::ServerEnd)
        );
        assert_eq!(run.card().actions, [CardAction::TryAgain]);
        assert!(ended.unconfirmed.is_none() && ended.abandoned.is_none());
        assert!(run.releases().is_empty());
    }
    // The player had cancelled meanwhile: K.1 releases a live session and not an ended one.
    let mut run = Run::launch_with(honoured());
    run.ev(Event::Cancel);
    assert_eq!(answered_200(&mut run, RecordState::Failed).rule, Rule::K1);
    assert_eq!(run.ended().outcome, Outcome::UserCancel);
    assert!(run.releases().is_empty(), "nothing to release");
    let mut run = Run::launch_with(honoured());
    run.ev(Event::Cancel);
    answered_200(&mut run, RecordState::Assigned);
    assert_eq!(run.releases(), [ID]);
}

#[test]
fn a_reused_key_is_burned_and_the_press_is_not_kept() {
    // Amendment 120: `409 idempotency_key_reused` says the key names a different launch. The
    // launch ends with the server's refusal, and the Press is dropped with its key: kept, every
    // later Play of that game would reconcile and then meet the same `409`.
    let reused = || Event::LaunchFinal {
        refusal: answer(409, KEY_REUSED),
    };
    let mut run = repeating(honoured());
    assert_eq!(run.ev(reused()).rule, Rule::P0_3);
    assert_eq!(run.ended().outcome, Outcome::Rejected);
    assert_eq!(run.ended().answer, Some(answer(409, KEY_REUSED)));
    assert!(run.ended().unconfirmed.is_none());
    // Any other final refusal of the repeat keeps it: the first `POST` may have made a session.
    let mut run = repeating(honoured());
    run.ev(Event::LaunchFinal {
        refusal: answer(403, "forbidden"),
    });
    assert_eq!(run.ended().unconfirmed, Some(honoured()));
    // After a Cancel too: K does not look for a session under a key that names another launch.
    let mut run = repeating(honoured());
    run.ev(Event::Cancel);
    assert_eq!(run.ev(reused()).rule, Rule::K3);
    assert_eq!(run.ended().cause, Cause::UserCancel);
    assert!(run.ended().unconfirmed.is_none());
}

#[test]
fn a_guess_is_no_match_where_the_server_honours_the_key() {
    // Amendment 120: the server echoes the key on the session, so this Press's session carries
    // it. A listed session of the same game without it may be another device's: not adopted.
    let guess = |state| Event::Found {
        record: record(state),
        exact: false,
    };
    let exact = |state| Event::Found {
        record: record(state),
        exact: true,
    };
    let mut run = Run::launch_with(honoured());
    run.ev(Event::LaunchUnknown);
    let done = run.ev(guess(RecordState::Running));
    assert_eq!((done.rule, run.kind()), (Rule::P2_2, StateKind::P2));
    assert_eq!(run.launch.id(), None);
    // It counts as a list with no match: after 10 s and 3 of them the `POST` goes again, which
    // is safe with this key.
    run.ev(guess(RecordState::Running));
    run.pass(RECONCILE_WINDOW_MS);
    assert_eq!(run.ev(guess(RecordState::Running)).list, [Action::Post]);
    // The session that carries the key is this Press's.
    let mut run = Run::launch_with(honoured());
    run.ev(Event::LaunchUnknown);
    assert_eq!(run.ev(exact(RecordState::Assigned)).rule, Rule::P2_1);
    assert_eq!(
        (run.kind(), run.launch.origin()),
        (StateKind::H, Origin::Launch)
    );
    // In K the same: a guess is not offered for End session, an exact match is released.
    let mut run = Run::launch_with(honoured());
    run.ev(Event::Cancel);
    run.ev(Event::LaunchUnknown);
    let done = run.ev(guess(RecordState::Running));
    assert_eq!((done.rule, run.kind()), (Rule::K7, StateKind::K));
    assert_eq!(run.ev(exact(RecordState::Running)).rule, Rule::K6);
    assert_eq!(run.releases(), [ID]);
    // Unless it has ended already: there is nothing left to release.
    let mut run = Run::launch_with(honoured());
    run.ev(Event::Cancel);
    run.ev(Event::LaunchUnknown);
    assert_eq!(run.ev(exact(RecordState::Failed)).rule, Rule::K6);
    assert_eq!(run.ended().outcome, Outcome::UserCancel);
    assert!(run.releases().is_empty() && run.ended().unconfirmed.is_none());
    // Where the key is not honoured, or the Press sends none, a guess is all there is: adopted,
    // never released by Cancel (G2, as before).
    for press in [unhonoured(), press(false, true)] {
        let mut run = Run::launch_with(press);
        run.ev(Event::LaunchUnknown);
        assert_eq!(run.ev(guess(RecordState::Assigned)).rule, Rule::P2_1);
        assert_eq!(run.launch.origin(), Origin::Adopted);
        run.ev(Event::Cancel);
        assert!(run.releases().is_empty());
    }
}

#[test]
fn the_silence_of_a_mint_the_launch_left_does_not_free_the_mint_in_flight() {
    let mints = |run: &Run, route: TokenKind| {
        run.count(|a| matches!(a, Action::Mint { kind, .. } if *kind == route))
    };
    let silent = |run: &mut Run, route: TokenKind, sent_ago: Ms| {
        let silence = Silence {
            sent_awake_ms: run.clock.awake_ms - sent_ago,
            cause: SilenceCause::Timeout,
        };
        run.ev(Event::Unanswered {
            id: ID.to_owned(),
            of: Asked::Mint(route),
            silence,
        })
    };
    // The transport mint gets no answer for 10 s: on that `Tick` M.16 leaves WebTransport and
    // mints the signaling token in the same step.
    let mut run = Run::launch();
    run.created(webtransport(RecordState::Assigned));
    run.pass(60_000);
    run.running();
    assert_eq!(minted(&run.tick().list), Some(TokenKind::Transport));
    let turned = run.tick_after(TRANSPORT_MINT_FALLBACK_MS);
    assert_eq!(minted(&turned.list), Some(TokenKind::Signaling));
    // Then the transport mint's request limit reports its silence. It is a mint the launch
    // left: the signaling mint is still out, and no second one goes.
    assert_eq!(
        silent(&mut run, TokenKind::Transport, TRANSPORT_MINT_FALLBACK_MS).rule,
        Rule::M3
    );
    for _ in 0..8 {
        assert!(minted(&run.tick_after(500).list).is_none());
    }
    assert_eq!(mints(&run, TokenKind::Signaling), 1);
    // The signaling mint's own silence frees it.
    silent(&mut run, TokenKind::Signaling, 4_000);
    assert_eq!(
        minted(&run.tick_after(BACKOFF_BASE_MS).list),
        Some(TokenKind::Signaling)
    );
    assert_eq!(mints(&run, TokenKind::Signaling), 2);
}

#[test]
fn confirming_counts_reads_of_the_record_only() {
    // C ends after four reads. The late silence of a mint the launch left is not one of them.
    let mut run = Run::reach(StateKind::C);
    for _ in 0..CONFIRM_READS {
        assert_eq!(run.mint_unanswered(SilenceCause::Timeout, 0).rule, Rule::C4);
    }
    run.tick_after(100);
    assert_eq!(run.kind(), StateKind::C, "a mint's silence is not a read");
    // Four reads that got no answer are.
    let mut run = Run::reach(StateKind::C);
    for _ in 0..CONFIRM_READS {
        assert_eq!(run.unanswered(SilenceCause::Timeout, 0).rule, Rule::C4);
    }
    run.tick_after(100);
    assert_eq!(run.ended().rule, Rule::C5);
}

#[test]
fn a_kept_press_whose_session_has_ended_ends_at_p0_1_for_the_driver_to_start_afresh() {
    // G2, the driver's duty 2. Play, Cancel while the `POST` is in flight, and its answer is
    // lost: K.5 keeps the Press, the lists fail, and K.11 gives up at 30 s. The server finishes
    // the keyed launch all the same; later that session ends and is reaped.
    let mut run = Run::launch_with(honoured());
    run.ev(Event::Cancel);
    assert_eq!(run.ev(Event::LaunchUnknown).rule, Rule::K5);
    let looked_from = run.clock.awake_ms;
    while run.kind() == StateKind::K {
        if run.tick_after(1_000).list.contains(&Action::Discover) {
            run.ev(Event::DiscoveryFailed { silence: None });
        }
    }
    assert_eq!(run.ended().rule, Rule::K11);
    assert_eq!(run.clock.awake_ms - looked_from, CLOSING_RECONCILE_CAP_MS);
    let kept = run.ended().unconfirmed.clone().expect("the Press is kept");
    assert_eq!(
        kept,
        honoured(),
        "with the key and the fact it was posted under"
    );
    // The next Play of that game reconciles: nothing is listed, so the `POST` goes with the
    // kept key, and the `200` names the session that key made, which has ended. The machine
    // ends as the answer says. `Ended.rule` and the reconcile start tell the driver that this
    // is the old Press's session, not the Play just made: it starts a new Press with a new key
    // at once instead of showing this end.
    let mut run = Run::reconcile(kept, true);
    nothing_found(&mut run);
    assert_eq!((run.kind(), posts(&run)), (StateKind::P0, 1));
    run.ev(Event::LaunchCreated {
        record: record(RecordState::Stopped),
        signaling: None,
        transport: None,
    });
    let ended = run.ended();
    assert_eq!(
        (ended.outcome, ended.rule),
        (Outcome::ServerEnd, Rule::P0_1)
    );
    assert!(ended.unconfirmed.is_none() && ended.abandoned.is_none());
    assert!(run.releases().is_empty());
    // The same when discovery still lists the ended session under the key.
    let mut run = Run::reconcile(honoured(), true);
    run.ev(Event::Found {
        record: record(RecordState::Stopped),
        exact: true,
    });
    assert_eq!(
        (run.ended().outcome, run.ended().rule),
        (Outcome::ServerEnd, Rule::P2_1)
    );
    assert!(run.ended().unconfirmed.is_none());
}

/// Every scenario above, and the probes: the structural tests run them on one thread to record
/// what each rule was seen to do.
pub(super) fn every_scenario() {
    the_silence_of_a_mint_the_launch_left_does_not_free_the_mint_in_flight();
    confirming_counts_reads_of_the_record_only();
    a_kept_press_whose_session_has_ended_ends_at_p0_1_for_the_driver_to_start_afresh();
    a_refused_repeat_does_not_buy_another();
    leaving_after_an_unanswered_post_looks_for_its_session();
    a_reads_silence_does_not_free_the_mint();
    a_guess_taken_leaves_no_press_beside_it();
    leaving_webtransport_leaves_its_peers();
    the_record_says_which_transport_until_the_first_attach();
    a_repeat_answered_200_follows_the_session_and_mints_its_own_tokens();
    a_reused_key_is_burned_and_the_press_is_not_kept();
    a_guess_is_no_match_where_the_server_honours_the_key();
    try_again_during_the_reaps_teardown_waits_out_home_in_use();
    before_a_launch_has_a_session_no_answer_about_one_is_its_own();
    a_card_never_offers_an_action_that_does_nothing();
    a_released_session_is_not_followed_or_rejoined_again();
    only_an_exact_match_of_a_keyed_press_is_this_presss_session();
    nobody_connected_is_read_from_the_end_reason_never_from_the_failure_code();
    an_unanswered_post_goes_again_once_a_launch_at_most();
    a_press_is_kept_until_its_session_is_found();
    no_attach_goes_out_while_the_last_record_read_is_not_running();
    an_assign_bound_of_zero_is_no_bound();
    a_wake_does_not_add_a_second_mint_to_the_one_in_flight();
    a_frame_of_the_open_epoch_plays_without_a_connection_reported_first();
    the_first_offer_is_remembered_until_the_launch_ends();
    a_signaling_mint_is_retried_only_where_a_retry_can_help();
    a_healthy_launch_walks_the_adrs_path();
    the_first_mint_after_a_long_wait_rides_out_a_503_a_timeout_and_a_truncated_201();
    five_fast_503_agent_not_connected_spend_no_attach();
    a_repeated_4409_backs_off_and_the_third_ends();
    a_client_clock_56_s_fast_still_launches();
    a_first_frame_in_w_and_in_h_after_kept_peers_plays();
    a_rejoin_whose_every_poll_is_answered_503_is_bounded();
    each_waiting_state_has_its_own_ceiling_and_an_unknown_state_gets_assigneds();
    a_post_whose_answer_was_lost_then_cancel_releases_only_with_the_key();
    another_devices_same_game_session_is_never_adopted_for_release();
    an_unanswered_post_is_never_resubmitted_blind();
    a_hung_dial_in_w_is_a_counted_reattach_not_an_end();
    a_20_s_and_a_10_min_sleep_in_each_state_on_both_clocks();
    a_rung_with_1_s_left_does_not_expire_on_wake_and_wakes_cannot_postpone_it_for_ever();
    a_wake_clears_the_silence_run();
    a_hung_control_plane_ends_every_state_and_releases_nothing();
    two_certificate_failures_in_a_row_are_the_trust_problem();
    a_control_plane_restart_while_held_asks_offers_only_for_a_pc_with_no_live_peer();
    a_401_403_404_and_426_mean_what_their_route_says();
    a_409_transport_unavailable_before_and_after_running();
    a_transport_mint_that_fails_for_10_s_falls_back_to_webrtc();
    a_slow_session_not_ready_falls_back_inside_the_rung_and_reports_connect_timeout();
    an_auth_failed_webtransport_gets_one_fresh_token_then_falls_back();
    takeover_refusals_hold_video_and_the_sixth_ends();
    a_frame_on_the_deadline_beat_and_on_a_reattach_beat_wins();
    cancel_and_backgrounding_in_every_state_for_a_launch_and_for_a_rejoin();
    a_rejoin_attaches_the_webrtc_tail_to_any_session_and_reports_no_fallback();
    running_arms_one_media_deadline_wherever_it_arrives_and_it_survives_a_hold();
    a_blip_keeps_rung_and_clock_and_a_closed_epoch_cannot_advance_the_rung();
    a_retry_after_and_any_status_are_contact_not_silence();
    a_refusal_is_waited_out_inside_the_admission_deadline();
    a_close_that_said_ended_is_confirmed_by_the_record_and_releases_nothing();
    a_401_outranks_a_first_frame_on_its_heartbeat_and_a_server_end_wins_everywhere();
    a_host_lost_close_before_the_first_frame_is_a_reattach_with_copy();
    a_usable_launch_token_is_used_when_the_transport_mint_is_given_up();
    a_transport_token_with_under_5_s_left_is_not_attached();
    a_token_is_unusable_at_55_s_exactly();
    a_signaling_mint_409_means_the_session_ended_whatever_a_lagging_read_says();
    an_assign_bound_runs_from_the_first_read_that_serves_it_and_is_never_replaced();
    a_kept_video_peer_with_dead_audio_asks_for_audio_only();
    a_refusal_survives_a_post_that_could_not_be_sent();
    the_admission_deadline_with_nothing_sent_claims_no_session();
    no_post_goes_out_after_the_admission_deadline();
    a_card_quotes_the_last_mint_error_and_no_withdrawn_poll_error();
    the_trust_problem_and_the_silence_guard_come_before_a_ceiling();
    a_wake_keeps_the_certificate_count();
    an_offer_after_the_connection_enters_a_on_the_rung_w_kept();
    a_lost_socket_in_w_backs_off_the_next_attach();
    a_hold_keeps_the_rung_time_already_spent();
    peers_reported_lost_in_w_are_dead();
    the_follow_starts_from_the_last_read();
    failed_idle_timeout_is_the_same_end_as_stopped_idle_timeout();
    a_late_signaling_mint_409_ends_the_wait_in_every_state_that_has_a_session();
    a_kept_peer_that_connects_after_its_socket_dropped_is_alive_in_h_m_and_r();
    a_key_the_server_may_not_honour_is_not_a_reason_to_post_again();
    keep_waiting_goes_on_with_the_same_launch_and_a_fresh_window();
    check_again_reads_once_and_shows_the_card_for_what_it_read();
    an_unconfirmed_launch_is_reconciled_before_any_new_post();
    an_answer_about_another_session_is_not_this_launchs();
    a_close_a_refusal_or_a_fallback_from_a_closed_epoch_is_stale();
    a_mint_retry_after_waits_half_a_second_at_least_and_a_minute_at_most();
    a_late_transport_409_after_m_turned_to_the_signaling_mint_is_ignored();
    a_wake_floors_every_deadline_it_can_reach();
    a_missing_offer_backs_off_the_next_attach();
    the_silence_guard_comes_before_the_admission_deadline_in_p1();
    a_failed_attach_spends_its_token();
    probes();
}

/// Directed walks for the exits no scenario above reaches.
fn probes() {
    let probe = |mut run: Run, events: &dyn Fn(&mut Run) -> Vec<(Ms, Event)>| {
        for (after, event) in events(&mut run) {
            run.pass(after);
            // A stamp is of the epoch that is open when the event is stepped.
            // And a token is received when its answer is.
            let event = match restamp(event, run.stamp()) {
                Event::MintToken { .. } => Event::MintToken {
                    id: ID.to_owned(),
                    token: run.token(run.launch.want().token()),
                },
                other => other,
            };
            run.ev(event);
        }
    };
    let stamp = Stamp {
        epoch: 0,
        queued_awake_ms: 0,
    };
    let certificate = |run: &Run| Event::Unanswered {
        id: ID.to_owned(),
        of: Asked::Read,
        silence: Silence {
            sent_awake_ms: run.clock.awake_ms,
            cause: SilenceCause::Certificate,
        },
    };
    // The trust problem, from each state that checks it.
    for kind in [StateKind::P2, StateKind::H, StateKind::M] {
        probe(Run::reach(kind), &|run| {
            let failed = match run.kind() {
                StateKind::P2 => Event::DiscoveryFailed {
                    silence: Some(Silence {
                        sent_awake_ms: run.clock.awake_ms,
                        cause: SilenceCause::Certificate,
                    }),
                },
                _ => certificate(run),
            };
            vec![(0, failed.clone()), (0, failed), (0, Event::Tick)]
        });
    }
    // The silence guard, from each state that checks it: three requests, 45 s.
    for kind in [StateKind::P2, StateKind::H, StateKind::M] {
        probe(Run::reach(kind), &|run| {
            let silence = Silence {
                sent_awake_ms: run.clock.awake_ms,
                cause: SilenceCause::Timeout,
            };
            let failed = match run.kind() {
                StateKind::P2 => Event::DiscoveryFailed {
                    silence: Some(silence),
                },
                _ => Event::Unanswered {
                    id: ID.to_owned(),
                    of: Asked::Read,
                    silence,
                },
            };
            vec![
                (0, failed.clone()),
                (0, failed.clone()),
                (SILENCE_GUARD_MS, failed),
                (0, Event::Tick),
            ]
        });
    }
    // In P1 the silences are `POST`s that could not be sent.
    probe(Run::reach(StateKind::P0), &|_| {
        let unsent = Event::LaunchNotSent {
            cause: SilenceCause::Unreachable,
        };
        vec![
            (0, unsent.clone()),
            (20_000, Event::Tick),
            (0, unsent.clone()),
            (25_000, Event::Tick),
            (0, unsent),
            (1_000, Event::Tick),
        ]
    });
    // A kept peer's frame in H, M and R.
    for back in 0..3 {
        probe(Run::reach(StateKind::A), &|run| {
            let mut events = vec![
                (0, Event::VideoConnected { stamp }),
                (
                    0,
                    Event::SocketLost {
                        code: Some(1006),
                        stamp,
                    },
                ),
            ];
            if back >= 1 {
                events.push((
                    0,
                    Event::MintToken {
                        id: ID.to_owned(),
                        token: run.token(TokenKind::Signaling),
                    },
                ));
            }
            if back == 2 {
                events.push((0, Event::Resumed));
            }
            events.push((0, Event::FirstFrame { stamp }));
            events
        });
    }
    // The Presentation rung, and the Decode rung.
    probe(Run::reach(StateKind::A), &|_| {
        vec![
            (0, Event::Decoded { stamp }),
            (RUNG_PRESENTATION_MS, Event::Tick),
        ]
    });
    probe(Run::reach(StateKind::A), &|_| {
        vec![
            (0, Event::VideoConnected { stamp }),
            (RUNG_DECODE_MS, Event::Tick),
        ]
    });
    // The server's end, already in the answer that names the session.
    probe(Run::reach(StateKind::P0), &|run| {
        vec![(
            0,
            Event::LaunchCreated {
                record: record(RecordState::Stopped),
                signaling: Some(run.token(TokenKind::Signaling)),
                transport: None,
            },
        )]
    });
    probe(Run::reach(StateKind::P2), &|_| {
        vec![(
            0,
            Event::Found {
                record: record(RecordState::Failed),
                exact: false,
            },
        )]
    });
    // `running` in an answer that carried no token: M.
    probe(Run::reach(StateKind::P0), &|_| {
        vec![(
            0,
            Event::LaunchCreated {
                record: record(RecordState::Running),
                signaling: None,
                transport: None,
            },
        )]
    });
    let token = |run: &Run| Event::MintToken {
        id: ID.to_owned(),
        token: run.token(TokenKind::Signaling),
    };
    let attached = Event::Attached {
        kept: Kept {
            video: false,
            audio: false,
        },
    };
    let running = || Event::RecordRunning {
        record: record(RecordState::Running),
    };
    // WebTransport left when the launch's signaling token has aged out: M.
    probe(Run::launch(), &|run| {
        vec![
            (
                0,
                Event::LaunchCreated {
                    record: webtransport(RecordState::Assigned),
                    signaling: Some(run.token(TokenKind::Signaling)),
                    transport: Some(run.token(TokenKind::Transport)),
                },
            ),
            (60_000, running()),
            (0, token(run)),
            (0, Event::Tick),
            (0, attached.clone()),
            (
                0,
                Event::WtFallback {
                    reason: FallbackReason::ConnectFailed,
                    stamp,
                },
            ),
        ]
    });
    // The sixth refusal, in M and in R.
    for in_r in [false, true] {
        probe(Run::reach(StateKind::A), &|run| {
            let mut events = vec![(0, Event::VideoRefused { stamp }); 5];
            events.push((
                0,
                Event::SocketLost {
                    code: Some(1006),
                    stamp,
                },
            ));
            if in_r {
                events.push((0, token(run)));
            }
            events.push((0, Event::VideoRefused { stamp }));
            events
        });
    }
    // The ladder, found spent in R: the fifth attach lost its socket and the token came before
    // the next `Tick`.
    probe(Run::reach(StateKind::A), &|run| {
        let mut events = Vec::new();
        for lap in 0..5 {
            events.push((
                0,
                Event::SocketLost {
                    code: Some(1006),
                    stamp,
                },
            ));
            events.push((0, token(run)));
            events.push((BACKOFF_MAX_MS, Event::Tick));
            if lap < 4 {
                events.push((0, attached.clone()));
                events.push((0, Event::OfferSeen { stamp }));
            }
        }
        events
    });
    // The third `4409`, in W.
    probe(Run::reach(StateKind::A), &|run| {
        let mut events = Vec::new();
        for _ in 0..2 {
            events.push((
                0,
                Event::NotAssigned {
                    code: Some(4409),
                    stamp,
                },
            ));
            events.push((0, running()));
            events.push((0, token(run)));
            events.push((BACKOFF_MAX_MS, Event::Tick));
            events.push((0, attached.clone()));
        }
        events.push((
            0,
            Event::NotAssigned {
                code: Some(4409),
                stamp,
            },
        ));
        events
    });
    // The admission deadline, with a refusal to show.
    probe(Run::reach(StateKind::P1), &|_| {
        vec![(ADMISSION_MS + 10_000, Event::Tick)]
    });
    // The media deadline, found in R, in W and in A: a wake holds the launch in H until most of
    // it is gone, then the attach it still gets runs out of time.
    for last in [StateKind::R, StateKind::W, StateKind::A] {
        probe(Run::reach(StateKind::R), &|run| {
            let running = Event::RecordRunning {
                record: record(RecordState::Running),
            };
            let token = Event::MintToken {
                id: ID.to_owned(),
                token: run.token(TokenKind::Signaling),
            };
            let attached = Event::Attached {
                kept: Kept {
                    video: false,
                    audio: false,
                },
            };
            let mut events = vec![(0, Event::Resumed)];
            if last == StateKind::R {
                events.extend([(MEDIA_DEADLINE_MS - 1_000, running), (0, token)]);
                events.push((1_000, Event::Tick));
                return events;
            }
            events.extend([(MEDIA_DEADLINE_MS - 10_000, running), (0, token)]);
            events.extend([(0, Event::Tick), (0, attached)]);
            if last == StateKind::A {
                events.push((0, Event::OfferSeen { stamp }));
            }
            events.push((10_000, Event::Tick));
            events
        });
    }
}
