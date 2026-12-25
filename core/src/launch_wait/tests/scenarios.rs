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
        error: answer(503, "agent_not_connected"),
        retry_after_ms: None,
    })
}

fn stateless(run: &mut Run, retry_after_ms: Option<Ms>) -> Actions {
    run.ev(Event::Stateless {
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
    run.unanswered(SilenceCause::Timeout, 10_000);
    // A 201 whose body was cut: `MintRetry`, the lost token is unused and expires.
    assert_eq!(
        minted(&run.tick_after(1_000).list),
        Some(TokenKind::Signaling)
    );
    run.ev(Event::MintRetry {
        error: answer(201, "unreadable"),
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
    run.ev(Event::NotAssigned { code: Some(4409) });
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
    run.ev(Event::NotAssigned { code: Some(4409) });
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
    run.ev(Event::NotAssigned { code: Some(4409) });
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
    run.ev(Event::SocketLost { code: Some(1006) });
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
    run.ev(Event::SocketLost { code: Some(1006) });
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
    run.ev(Event::SocketLost { code: Some(1006) });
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
    // Nothing to compare with: no good list and no key. Unconfirmed, at once.
    let mut run = Run::launch_with(press(false, false));
    run.ev(Event::LaunchUnknown);
    gave_up(&run, Cause::Unconfirmed);
    assert_eq!(
        run.card().actions,
        [CardAction::CheckAgain, CardAction::Back]
    );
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
    assert_eq!(run.ev(Event::SocketLost { code: None }).rule, Rule::W3);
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
                    run.pass(REQUEST_LIMIT_MS).ev(Event::Unanswered { silence });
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
                    run.pass(REQUEST_LIMIT_MS)
                        .ev(Event::SocketLost { code: None });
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
    assert_eq!(run.ended().cause, Cause::Trust);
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
    run.ev(Event::SocketLost { code: Some(1006) });
    mint(&mut run);
    assert_eq!(asked(&attach(&mut run, false, true).list), [Pc::Video]);

    // A reattach that kept a connected video peer asks nothing (`signaling.md`: a client MUST NOT
    // send `restart_ice` on that attach), stays in its epoch and goes straight to A, on Decode.
    let mut run = Run::reach(StateKind::A);
    connected(&mut run);
    let epoch = run.launch.epoch();
    run.ev(Event::SocketLost { code: Some(1006) });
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
        error: answer(403, "forbidden"),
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
            Event::Unauthorized,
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
            Event::Unauthorized,
            Rule::X4,
            Some((O::GaveUp, C::SignIn)),
        ),
        (
            S::H,
            Event::PollForbidden,
            Rule::X8,
            Some((O::GaveUp, C::AccessRefused)),
        ),
        (S::H, Event::Gone, Rule::X6, Some((O::ServerEnd, C::Gone))),
        (
            S::H,
            update(),
            Rule::X3,
            Some((O::GaveUp, C::UpdateRequired)),
        ),
        // the token routes
        (
            S::M,
            Event::Unauthorized,
            Rule::X4,
            Some((O::GaveUp, C::SignIn)),
        ),
        (S::M, mint_403, Rule::M2, None),
        (S::M, Event::Gone, Rule::X6, Some((O::ServerEnd, C::Gone))),
        (
            S::M,
            update(),
            Rule::X3,
            Some((O::GaveUp, C::UpdateRequired)),
        ),
        // GET /v1/sessions, in P2…
        (
            S::P2,
            Event::Unauthorized,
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
            Event::Unauthorized,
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
    run.ev(Event::PollForbidden);
    assert_eq!(run.card().actions, [CardAction::Back]);
    // A 404 on a mint is the session's end, in any state that has an id.
    for kind in [S::H, S::M, S::R, S::W, S::A, S::C] {
        let mut run = Run::reach(kind);
        assert_eq!(run.ev(Event::Gone).rule, Rule::X6);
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
        error: answer(409, "transport_unavailable"),
    });
    assert_eq!(early.rule, Rule::Default(StateKind::H));
    assert_eq!(run.launch.want(), Transport::WebTransport);
    // At `running` the transport token is minted, and there the 409 means: use WebRTC.
    run.running();
    assert_eq!(minted(&run.tick().list), Some(TokenKind::Transport));
    let late = run.ev(Event::MintTransportUnavailable {
        error: answer(409, "transport_unavailable"),
    });
    assert_eq!((late.rule, run.kind()), (Rule::M5, StateKind::M));
    assert_eq!(run.launch.want(), Transport::WebRtc);
    assert_eq!(minted(&run.tick().list), Some(TokenKind::Signaling));
    run.mint_token();
    run.tick();
    assert_eq!(attaches(&run), [Transport::WebRtc]);
    // A client that cannot use WebTransport here reports nothing (CN-5).
    assert!(fallbacks(&run).is_empty());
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
    run.pass(1_000).ev(Event::WtFallback {
        reason: FallbackReason::RetryBudgetSpent,
    });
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
    run.pass(50_000).running();
    let beat = run.tick();
    assert!(
        matches!(
            beat.list[..],
            [Action::Attach {
                connect_within_ms: Some(5_000),
                ..
            }]
        ),
        "{:?}",
        beat.list
    );
}

#[test]
fn an_auth_failed_webtransport_gets_one_fresh_token_then_falls_back() {
    let mut run = Run::launch();
    run.created(webtransport(RecordState::Running));
    attach(&mut run, false, false);
    let first = run.launch.epoch();
    // `auth_failed`: mint a transport token, once per launch.
    run.ev(Event::WtRetryable {
        cause: WtRetry::AuthFailed,
    });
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
    run.ev(Event::WtRetryable {
        cause: WtRetry::AuthFailed,
    });
    assert_eq!(fallbacks(&run), ["auth_failed"]);
    assert_eq!(
        (run.kind(), run.launch.want()),
        (StateKind::R, Transport::WebRtc)
    );
    attach(&mut run, false, false);
    offer(&mut run);
    // A late report about the closed WebTransport must not drop the WebRTC attach.
    let state = run.launch.state().clone();
    for event in [
        Event::WtFallback {
            reason: FallbackReason::StreamLost,
        },
        Event::WtRetryable {
            cause: WtRetry::StreamLost,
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
        let held = run.ev(Event::VideoRefused);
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
    run.ev(Event::VideoRefused);
    gave_up(&run, Cause::TakeoverRefused);
    assert_eq!(run.card().actions, [CardAction::Rejoin, CardAction::Back]);
    assert_eq!(run.card().claim, Claim::Live);

    // In M and in R: as A.10, and no attach goes out before the hold is due.
    for kind in [StateKind::M, StateKind::R] {
        let mut run = Run::reach(kind);
        let rule = run.ev(Event::VideoRefused).rule;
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
        run.ev(Event::VideoAbandoned);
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
    run.ev(Event::SocketLost { code: Some(1006) });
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
    run.ev(Event::SocketLost { code: Some(1006) });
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
        error: answer(500, "internal"),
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
    // A host `bye`: wait up to 2 s for the record's end.
    let mut run = Run::reach(StateKind::A);
    let closed = run.ev(Event::HostBye { code: Some(1000) });
    assert_eq!(closed.rule, Rule::A13);
    assert_eq!(
        closed.list,
        [Action::Poll { id: ID.to_owned() }, Action::StopEngine]
    );
    run.running();
    assert_eq!(run.kind(), StateKind::C, "after a bye, keep reading");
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
    // No end inside the 2 s: the session's state is unknown.
    assert_eq!(run.tick_until_moved(500, 10_000), CONFIRM_MS);
    gave_up(&run, Cause::HostClosed(Read::Unknown));
    assert_eq!(run.card().actions, [CardAction::CheckAgain]);
    assert_eq!(run.ids(), "P0.1 R.14 R.1 W.1 A.13 C.1 C.5 C.5 C.5 C.5");

    // `4404`, or a mint that says not reconnectable, and the record still reads live: that ends
    // now, and the card offers Rejoin.
    for event in [
        Event::SessionClosed { code: Some(4404) },
        Event::RecordWaiting {
            record: record(RecordState::Starting),
        },
    ] {
        let mut run = Run::reach(StateKind::M);
        run.ev(Event::MintNotReconnectable {
            error: answer(409, "session_not_reconnectable"),
        });
        assert_eq!(run.kind(), StateKind::C);
        run.ev(event);
        if run.kind() == StateKind::C {
            run.running();
        }
        gave_up(&run, Cause::HostClosed(Read::Live));
        assert_eq!(run.card().actions, [CardAction::Rejoin]);
    }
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
fn a_401_outranks_a_first_frame_on_its_heartbeat_and_a_server_end_wins_everywhere() {
    // Q3 steps the control answer before the media drain; the machine then absorbs the frame.
    let mut run = Run::reach(StateKind::A);
    run.ev(Event::Unauthorized);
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
        let taken = Run::reach(kind).ev(Event::TakenOver { code: Some(4410) });
        assert_eq!(taken.rule, Rule::X7);
    }
    let mut run = Run::reach(StateKind::W);
    run.ev(Event::TakenOver { code: Some(4410) });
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
        let done = run.ev(Event::HostAway { code: Some(4500) });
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

/// Every scenario above, and the probes: the structural tests run them on one thread to record
/// what each rule was seen to do.
pub(super) fn every_scenario() {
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
    probes();
}

/// Directed walks for the exits no scenario above reaches.
fn probes() {
    let probe = |mut run: Run, events: &dyn Fn(&mut Run) -> Vec<(Ms, Event)>| {
        for (after, event) in events(&mut run) {
            run.pass(after);
            // A stamp is of the epoch that is open when the event is stepped.
            // And a token is received when its answer is.
            let event = match event {
                Event::FirstFrame { .. } => Event::FirstFrame { stamp: run.stamp() },
                Event::VideoConnected { .. } => Event::VideoConnected { stamp: run.stamp() },
                Event::Decoded { .. } => Event::Decoded { stamp: run.stamp() },
                Event::OfferSeen { .. } => Event::OfferSeen { stamp: run.stamp() },
                Event::MintToken { .. } => Event::MintToken {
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
                _ => Event::Unanswered { silence },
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
                (0, Event::SocketLost { code: Some(1006) }),
            ];
            if back >= 1 {
                events.push((
                    0,
                    Event::MintToken {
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
                },
            ),
        ]
    });
    // The sixth refusal, in M and in R.
    for in_r in [false, true] {
        probe(Run::reach(StateKind::A), &|run| {
            let mut events = vec![(0, Event::VideoRefused); 5];
            events.push((0, Event::SocketLost { code: Some(1006) }));
            if in_r {
                events.push((0, token(run)));
            }
            events.push((0, Event::VideoRefused));
            events
        });
    }
    // The ladder, found spent in R: the fifth attach lost its socket and the token came before
    // the next `Tick`.
    probe(Run::reach(StateKind::A), &|run| {
        let mut events = Vec::new();
        for lap in 0..5 {
            events.push((0, Event::SocketLost { code: Some(1006) }));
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
            events.push((0, Event::NotAssigned { code: Some(4409) }));
            events.push((0, running()));
            events.push((0, token(run)));
            events.push((BACKOFF_MAX_MS, Event::Tick));
            events.push((0, attached.clone()));
        }
        events.push((0, Event::NotAssigned { code: Some(4409) }));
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
