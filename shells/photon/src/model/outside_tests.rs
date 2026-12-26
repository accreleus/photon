//! A launch asked for from outside the window (`model::outside`), through the model's public
//! `open_link` and `request_launch`: what goes out, what is refused, and where the refusal shows.

use super::*;
use crate::elements;
use crate::launch_link::LaunchRequest;
use crate::model::nav::Route;
use crate::model::outside::{HOLD_MS, OVER_STREAM_MS};
use quasar_client_core::player::{ActiveSession, LibraryState, PlaybackPhase, SessionsList};

const NAMES: [&str; 3] = ["Rally Forever", "Orbital Garden", "Night Train"];
const RALLY: u128 = 1;

fn app(n: u128) -> uuid::Uuid {
    uuid::Uuid::from_u128(n)
}

fn link(n: u128) -> String {
    LaunchRequest {
        app_id: app(n),
        server: None,
    }
    .link()
}

/// Signed in, the library loaded and no session running.
fn loaded() -> PlayerState {
    PlayerState {
        sessions_list: SessionsList::Read,
        ..home_state(&NAMES)
    }
}

/// A Mac with server A saved and being opened, as at launch.
fn starting(store: &Store) -> Rig {
    Rig::assembled(
        store,
        TableReviewer::default().offering(A, 1).offering(B, 2),
        Form::Mac,
        TEST_LIFECYCLE,
        (true, Decoders::VideoToolbox),
    )
}

/// The same once A's sign-in is restored and its library is loaded.
fn ready(store: &Store) -> (Rig, Rc<ScriptedRuntime>) {
    let mut rig = starting(store);
    rig.background();
    rig.worker(0);
    let runtime = rig.runtime(0);
    runtime.publish(loaded());
    rig.model.tick();
    (rig, runtime)
}

fn launches(runtime: &ScriptedRuntime) -> Vec<String> {
    runtime
        .dispatched
        .borrow()
        .iter()
        .filter(|action| action.starts_with("Launch"))
        .cloned()
        .collect()
}

fn toast(rig: &Rig) -> Option<(String, String)> {
    match rig.screen() {
        Screen::Frame(frame) => frame.toast.map(|t| (t.toast.title, t.toast.body)),
        other => panic!("not a frame: {other:?}"),
    }
}

#[test]
fn a_link_launches_a_known_game_as_a_tile_does() {
    let store = Store::new();
    store.save(A, pinned(1));
    let (mut rig, runtime) = ready(&store);
    rig.model.open_link(&link(RALLY));
    let sent = launches(&runtime);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains(&app(RALLY).to_string()), "{sent:?}");
    // The loader shows from the press, and Cancel takes it back.
    assert!(rig.model.loader_up());
    rig.model.tick();
    assert!(rig.model.loader_up());
    assert!(rig.model.cancel_launch());
    assert!(!rig.model.loader_up());
    rig.model.tick();
    assert_eq!(launches(&runtime).len(), 1, "sent once");
}

/// A cold start from a frontend: held through the restore and the library's load.
#[test]
fn a_request_at_start_up_waits_for_the_sign_in_and_the_library() {
    let store = Store::new();
    store.save(A, pinned(1));
    let mut rig = starting(&store);
    rig.model.open_link(&link(RALLY));
    rig.model.tick();
    rig.background();
    rig.model.tick();
    // The restore has reported, and the worker has not published it yet.
    rig.worker(0);
    rig.model.tick();
    let runtime = rig.runtime(0);
    runtime.sign_in_state();
    rig.model.tick();
    let mut loading = signed_in();
    loading.library = LibraryState::Loading;
    runtime.publish(loading);
    rig.model.tick();
    assert!(launches(&runtime).is_empty());
    assert!(rig.model.notes.launch_refused().is_none(), "it still waits");
    runtime.publish(loaded());
    rig.model.tick();
    assert_eq!(launches(&runtime).len(), 1);
}

#[test]
fn an_unknown_game_and_a_malformed_link_say_so_and_do_nothing() {
    let store = Store::new();
    store.save(A, pinned(1));
    let (mut rig, runtime) = ready(&store);
    let before = runtime.dispatched.borrow().len();
    rig.model.open_link(&link(99));
    assert_eq!(
        toast(&rig),
        Some((
            "The game didn't start".into(),
            "It is not in this server's library.".into()
        ))
    );
    // Dismissed as any toast is, by its close or Escape.
    assert!(rig.model.dismiss_toast());
    assert_eq!(toast(&rig), None);

    rig.model.open_link("photon://signout/now?token=secret");
    let (_, body) = toast(&rig).expect("said");
    assert_eq!(body, "This is not a Photon launch link.");
    assert_eq!(runtime.dispatched.borrow().len(), before);
    // A launch that goes takes the message with it.
    rig.model.open_link(&link(RALLY));
    assert_eq!(launches(&runtime).len(), 1);
    assert!(rig.model.notes.launch_refused().is_none());
}

/// Signed out: refused on the sign-in screen, and not kept for the sign-in that follows.
#[test]
fn signed_out_refuses_and_forgets() {
    let store = Store::new();
    store.save(A, pinned(1));
    let mut rig = starting(&store);
    rig.background();
    rig.worker(0);
    let runtime = rig.runtime(0);
    runtime.publish(PlayerState::default());
    rig.model.tick();
    rig.model.open_link(&link(RALLY));
    let Screen::SignIn(sign_in) = rig.screen() else {
        panic!("not the sign-in screen");
    };
    assert_eq!(
        sign_in.problems,
        ["The game didn't start. Sign in to your server first."]
    );
    runtime.publish(loaded());
    rig.model.tick();
    assert!(launches(&runtime).is_empty());
}

#[test]
fn with_no_saved_server_the_add_screen_says_so() {
    let store = Store::new();
    let mut rig = starting(&store);
    rig.model.open_link(&link(RALLY));
    let Screen::AddServer(crate::screens::AddServer {
        step: AddStep::Entry {
            error: Some(error), ..
        },
        ..
    }) = rig.screen()
    else {
        panic!("nothing said: {:?}", rig.screen());
    };
    assert!(
        error.contains("Open your server and sign in first"),
        "{error}"
    );
    assert_eq!(rig.runtime_count(), 0);
}

#[test]
fn a_launch_already_out_refuses_another() {
    let store = Store::new();
    store.save(A, pinned(1));
    let (mut rig, runtime) = ready(&store);
    rig.model.open_link(&link(RALLY));
    rig.model.open_link(&link(2));
    rig.model.tick();
    let sent = launches(&runtime);
    assert_eq!(sent.len(), 1, "{sent:?}");
    // The loader covers the window; the message is there once it goes, and does not run out.
    assert!(rig.model.loader_up());
    rig.clock.advance(Duration::from_millis(OVER_STREAM_MS * 3));
    rig.model.tick();
    assert_eq!(
        rig.model.notes.launch_refused().expect("kept").body,
        "Another game is already starting."
    );
}

#[test]
fn a_session_on_screen_refuses_and_says_so_over_the_picture() {
    let store = Store::new();
    store.save(A, pinned(1));
    let (mut rig, runtime) = ready(&store);
    let mut state = loaded();
    state.session = Some(crate::model::fixture::active_session(app(2)));
    runtime.publish(state);
    rig.model.tick();
    let before = runtime.dispatched.borrow().len();
    rig.model.open_link(&link(RALLY));
    let alert = |rig: &Rig| {
        hud_of(rig)
            .alerts
            .into_iter()
            .find(|alert| alert.kind == crate::model::hud::AlertKind::Launch)
    };
    let shown = alert(&rig).expect("said over the picture");
    assert_eq!(shown.title, "Rally Forever didn't start");
    assert_eq!(shown.message, "A game is already playing; end it first.");
    assert!(launches(&runtime).is_empty());
    assert!(!runtime.dispatched.borrow()[before..]
        .iter()
        .any(|action| action.starts_with("Stop")));
    // It cannot be dismissed there, so it goes by itself.
    rig.model.tick();
    rig.clock.advance(Duration::from_millis(OVER_STREAM_MS));
    rig.model.tick();
    assert!(alert(&rig).is_none());
}

/// A server that never answers does not start a game minutes later.
#[test]
fn a_held_request_runs_out() {
    let store = Store::new();
    store.save(A, pinned(1));
    let mut rig = starting(&store);
    rig.model.open_link(&link(RALLY));
    rig.background();
    rig.model.tick();
    rig.clock.advance(Duration::from_millis(HOLD_MS));
    rig.model.tick();
    assert_eq!(
        rig.model.notes.launch_refused().expect("said").body,
        "The server took too long to answer."
    );
    rig.worker(0);
    let runtime = rig.runtime(0);
    runtime.publish(loaded());
    rig.model.tick();
    assert!(launches(&runtime).is_empty());
}

/// The app is left while a link's launch waits for the library: it is dropped, or the library's
/// arrival would start a stream from behind.
#[test]
fn a_held_request_is_dropped_when_the_app_is_left() {
    let store = Store::new();
    store.save(A, pinned(1));
    let (mut rig, runtime) = ready(&store);
    let mut loading = loaded();
    loading.library = LibraryState::Loading;
    runtime.publish(loading);
    rig.model.tick();
    rig.model.open_link(&link(RALLY));
    assert!(rig.model.launch_held(), "it waits for the library");
    let _ = rig.model.entered_background();
    runtime.publish(loaded());
    rig.model.tick();
    assert!(launches(&runtime).is_empty(), "launched from behind");
    rig.model.entering_foreground();
    rig.model.tick();
    assert!(launches(&runtime).is_empty(), "nor on the way back");
    rig.model.open_link(&link(RALLY));
    assert_eq!(launches(&runtime).len(), 1, "the next one goes");
}

fn named(server: uuid::Uuid) -> LaunchRequest {
    LaunchRequest {
        app_id: app(RALLY),
        server: Some(server),
    }
}

/// Servers A and B saved, and which of them opens at start-up, then the other.
fn two_servers(store: &Store) -> (uuid::Uuid, uuid::Uuid) {
    let a = store.save(A, pinned(1));
    let b = store.save(B, pinned(2));
    let first = store.open().last_used().unwrap().id;
    (first, if first == a { b } else { a })
}

/// No silent switch: whatever the state, a request for another saved server is refused by name.
#[test]
fn a_request_for_another_server_is_refused_and_never_switches() {
    let store = Store::new();
    let (open, other) = two_servers(&store);
    let name = store.open().server(other).unwrap().name;
    let why = format!("This launcher is for {name}. Switch server in Photon to use it.");
    let said = |rig: &Rig| rig.model.notes.launch_refused().expect("said").body.clone();

    let (mut rig, runtime) = ready(&store);
    rig.model.request_launch(named(other));
    assert_eq!(said(&rig), why);
    rig.model.request_launch(named(app(0xbad)));
    assert_eq!(said(&rig), "Its server is not saved on this device.");
    rig.background();
    assert_eq!(rig.runtime_count(), 1);
    assert!(launches(&runtime).is_empty());
    assert_eq!(store.open().last_used().unwrap().id, open);
    // The one that is open: no switch needed.
    rig.model.request_launch(named(open));
    assert_eq!(launches(&runtime).len(), 1);

    // While the default server is being opened, and from the server list.
    let mut rig = starting(&store);
    rig.model.request_launch(named(other));
    assert_eq!(said(&rig), why);
    rig.model.change_server();
    rig.model.request_launch(named(other));
    assert_eq!(said(&rig), why);
    rig.background();
    assert_eq!(rig.runtime_count(), 0);
}

/// The names in the question a start for another server asks, if it does.
fn question(rig: &Rig) -> Option<(String, Option<String>)> {
    match rig.screen() {
        Screen::AddServer(crate::screens::AddServer {
            step: AddStep::OtherServer { name, last },
            ..
        }) => Some((name, last)),
        _ => None,
    }
}

/// Everything the start waits for is there: which server is open, and what was launched.
fn opened(rig: &mut Rig) -> (uuid::Uuid, usize) {
    rig.background();
    rig.worker(0);
    rig.runtime(0).publish(loaded());
    rig.model.tick();
    let open = match rig.model.current {
        Some(crate::model::Current::Saved(id)) => id,
        _ => panic!("no saved server open"),
    };
    assert_eq!(rig.runtime_count(), 1);
    (open, launches(&rig.runtime(0)).len())
}

/// #279: started for a launch on a server other than the one used last, Photon opens neither
/// until the person says which. Only "Switch server" opens the other one and makes it the last.
#[test]
fn started_for_a_launch_on_another_server_it_asks_first() {
    let last_used = |store: &Store| store.open().last_used().unwrap().id;
    let start = || {
        let store = Store::new();
        let (last, other) = two_servers(&store);
        let mut rig = Rig::launching(&store, Some(named(other)));
        let name = |id| store.open().server(id).unwrap().name;
        assert_eq!(question(&rig), Some((name(other), Some(name(last)))));
        // However long the answer takes, and whatever else is asked for meanwhile.
        rig.clock.advance(Duration::from_millis(HOLD_MS * 4));
        rig.model.open_link(&link(2));
        rig.background();
        rig.model.tick();
        assert!(question(&rig).is_some());
        assert_eq!(rig.runtime_count(), 0);
        assert_eq!(last_used(&store), last);
        // Focus is on the answer that changes nothing.
        assert_eq!(
            rig.model.take_focus(),
            Some(FocusTarget::Element(
                elements::ADD_SERVER_CANCEL_LAUNCH.to_owned()
            ))
        );
        (store, rig, last, other)
    };

    let (store, mut rig, _, other) = start();
    rig.model.activate(elements::ADD_SERVER_SWITCH).unwrap();
    assert_eq!(question(&rig), None);
    assert!(rig.model.launch_held(), "its time starts at the answer");
    assert_eq!(opened(&mut rig), (other, 1));
    assert_eq!(last_used(&store), other);

    for back in [false, true] {
        let (store, mut rig, last, _) = start();
        if back {
            rig.model.form_back();
        } else {
            rig.model
                .activate(elements::ADD_SERVER_CANCEL_LAUNCH)
                .unwrap();
        }
        assert_eq!(question(&rig), None);
        assert!(!rig.model.launch_held());
        assert_eq!(opened(&mut rig), (last, 0), "as in any start");
        assert_eq!(last_used(&store), last);
    }
}

/// Nothing to ask: no launch, one for the server used last, one that names no server, or one for
/// a server that is not saved.
#[test]
fn a_start_that_changes_no_server_does_not_ask() {
    for (names, launched) in [(None, 0), (Some(true), 1), (Some(false), 1)] {
        let store = Store::new();
        let (last, _) = two_servers(&store);
        let request = names.map(|named| LaunchRequest {
            app_id: app(RALLY),
            server: named.then_some(last),
        });
        let mut rig = Rig::launching(&store, request);
        assert_eq!(question(&rig), None);
        assert_eq!(opened(&mut rig), (last, launched));
    }
    let store = Store::new();
    let (last, _) = two_servers(&store);
    let mut rig = Rig::launching(&store, Some(named(app(0xbad))));
    assert_eq!(question(&rig), None);
    assert!(rig.model.notes.launch_refused().is_some());
    assert_eq!(opened(&mut rig), (last, 0));
}

/// `app(n)`'s session, core's launch number `launch`, stopped or playing.
fn session(n: u128, launch: u64, phase: PlaybackPhase) -> ActiveSession {
    let mut session = crate::model::fixture::active_session(app(n));
    session.id = Some(app(0x5e00 + u128::from(launch)));
    session.phase = phase;
    session.progress.launch = launch;
    session
}

fn with_session(session: ActiveSession) -> PlayerState {
    PlayerState {
        session: Some(session),
        ..loaded()
    }
}

/// A problem with `words`.
fn problem(words: &str) -> quasar_client_core::player::PlayerProblem {
    quasar_client_core::player::PlayerProblem {
        kind: quasar_client_core::player::ProblemKind::Control,
        message: words.to_owned(),
        retryable: true,
        session_id: None,
        retry_after_secs: None,
        min_client_version: None,
        latest_client_version: None,
        launch_failure: None,
        launch_refusal: None,
        server_failure: None,
        home_in_use_reason: None,
        cause: Default::default(),
    }
}

/// #279: until core has finished the launch's own action, whatever it publishes is no answer to
/// it: the session or problem that was there, or a new problem of a request that ran before it
/// (the play history, the capability report). Nothing else goes, a link's or a person's, and the
/// loader stays. Its own refusal is the answer, in the same words as the last one too.
#[test]
fn nothing_but_its_own_answer_lets_a_second_launch_go() {
    let store = Store::new();
    store.save(A, pinned(1));
    let old_session = with_session(session(3, 1, PlaybackPhase::Stopped));
    let old_problem = PlayerState {
        problem: Some(problem("sign in again")),
        ..loaded()
    };
    let unrelated = |state: &PlayerState| PlayerState {
        problem: Some(problem("the play history could not be read")),
        ..state.clone()
    };
    for before in [loaded(), old_session, old_problem] {
        let (mut rig, runtime) = ready(&store);
        runtime.publish(before.clone());
        rig.model.tick();
        rig.model.open_link(&link(RALLY));
        assert_eq!(launches(&runtime).len(), 1);
        rig.model.tick();
        for meanwhile in [before.clone(), unrelated(&before), before.clone()] {
            runtime.publish_meanwhile(meanwhile);
            rig.model.open_link(&link(2));
            rig.model.tick();
            assert!(rig.model.launch_refused().is_some(), "Play is held too");
            assert!(rig.model.tile_play(app(2)).is_err());
            rig.model.open_link(&link(RALLY));
            assert_eq!(launches(&runtime).len(), 1, "{:?}", launches(&runtime));
            assert_eq!(
                rig.model.notes.launch_refused().expect("said").body,
                "Another game is already starting."
            );
            assert!(rig.model.loader_up());
            assert!(!rig.model.failure_held());
        }
        runtime.publish(PlayerState {
            problem: Some(problem("sign in again")),
            ..before
        });
        rig.model.tick();
        assert!(!rig.model.loader_up());
        rig.model.open_link(&link(2));
        assert_eq!(launches(&runtime).len(), 2, "the first was refused");
    }
}

/// A press takes its place from what has been sent, not from what has been answered: with an
/// earlier start still out (the debug launch, which no guard follows), that one's refusal does not
/// answer it, and that one's session is not its own.
#[test]
fn a_press_takes_its_place_behind_every_start_sent() {
    let store = Store::new();
    store.save(A, pinned(1));
    let refused = PlayerState {
        problem: Some(problem("no")),
        ..loaded()
    };
    for resume in [false, true] {
        for earlier in ["refused", "started"] {
            let (mut rig, runtime) = ready(&store);
            crate::model::launch(runtime.as_ref(), app(RALLY), false);
            if resume {
                rig.model.resume_session(app(0x11fe), app(RALLY)).unwrap();
            } else {
                rig.model.tile_play(app(RALLY)).unwrap();
            }
            rig.model.tick();
            let mut up = with_session(session(RALLY, 1, PlaybackPhase::Launching));
            up.session.as_mut().unwrap().progress.start = 1;
            if earlier == "refused" {
                runtime.publish_finished(refused.clone(), 1);
                rig.model.tick();
                assert!(rig.model.loader_up(), "resume: {resume}");
                assert!(rig.model.launch_refused().is_some(), "resume: {resume}");
                runtime.publish_finished(refused.clone(), 2);
            } else {
                // Its own was refused: one stream at a time.
                up.problem = refused.problem.clone();
                runtime.publish_finished(up, 2);
            }
            rig.model.tick();
            assert!(
                rig.model.loading.launches.following().is_none(),
                "answered; resume: {resume}, the earlier one {earlier}"
            );
            assert!(rig.model.live.launching.get().is_none());
        }
    }
}

/// The library's heartbeat waits for the launch's own answer too.
#[test]
fn the_library_heartbeat_waits_for_the_launchs_own_answer() {
    let store = Store::new();
    store.save(A, pinned(1));
    let (mut rig, runtime) = ready(&store);
    let old = with_session(session(3, 1, PlaybackPhase::Stopped));
    runtime.publish(old.clone());
    rig.model.tick();
    rig.model.open_link(&link(RALLY));
    rig.model.tick();
    runtime.publish_meanwhile(old);
    rig.model.tick();
    assert!(rig.model.library.launching_since_ms.is_some());
    runtime.publish(with_session(session(RALLY, 2, PlaybackPhase::Launching)));
    rig.model.tick();
    assert!(rig.model.library.launching_since_ms.is_none());
}

/// Play on the same game right after a cancel, before core has published anything of the cancelled
/// launch: that launch's late end is neither the new one's session nor its answer.
#[test]
fn play_after_a_cancel_does_not_take_the_cancelled_launch_for_its_own() {
    let store = Store::new();
    store.save(A, pinned(1));
    let (mut rig, runtime) = ready(&store);
    rig.model.tile_play(app(RALLY)).unwrap();
    rig.model.tick();
    assert!(rig.model.cancel_launch());
    rig.model.tile_play(app(RALLY)).unwrap();
    rig.model.tick();
    assert!(rig.model.loader_up());
    assert_eq!(
        launches(&runtime).len(),
        1,
        "it waits for the cancelled one"
    );
    runtime.publish(with_session(session(RALLY, 1, PlaybackPhase::Stopped)));
    rig.model.tick();
    assert_eq!(launches(&runtime).len(), 2);
    rig.model.tick();
    assert!(rig.model.loader_up(), "the new one is still out");
    assert!(rig.model.launch_refused().is_some());
    runtime.publish(with_session(session(RALLY, 2, PlaybackPhase::Playing)));
    rig.model.tick();
    assert!(!rig.model.loader_up());
    // Nothing is left winding down.
    runtime.publish(with_session(session(RALLY, 2, PlaybackPhase::Stopped)));
    rig.model.tick();
    rig.model.open_link(&link(2));
    assert_eq!(launches(&runtime).len(), 3);
}

/// While the loader covers a launch nothing goes from outside, whatever the guard says by then.
#[test]
fn a_link_under_the_loader_is_refused() {
    let store = Store::new();
    store.save(A, pinned(1));
    let (mut rig, runtime) = ready(&store);
    rig.model.tile_play(app(3)).unwrap();
    rig.model.tick();
    rig.model.live.launch_over();
    assert!(rig.model.launch_refused().is_none());
    rig.model.open_link(&link(RALLY));
    assert_eq!(launches(&runtime).len(), 1);
    assert_eq!(
        rig.model.notes.launch_refused().expect("said").body,
        "Another game is already starting."
    );
}

/// What must still go: a link once the last launch's session has ended, and one for another game
/// once a launch was cancelled and its session is gone.
#[test]
fn a_link_after_a_launch_that_is_over_goes() {
    let store = Store::new();
    store.save(A, pinned(1));
    let (mut rig, runtime) = ready(&store);
    rig.model.open_link(&link(RALLY));
    for phase in [PlaybackPhase::Playing, PlaybackPhase::Stopped] {
        runtime.publish(with_session(session(RALLY, 1, phase)));
        rig.model.tick();
    }
    rig.model.open_link(&link(2));
    assert_eq!(launches(&runtime).len(), 2, "after it ended");

    rig.model.tick();
    assert!(rig.model.cancel_launch());
    runtime.publish(with_session(session(2, 2, PlaybackPhase::Stopped)));
    rig.model.tick();
    rig.model.open_link(&link(3));
    let sent = launches(&runtime);
    assert_eq!(sent.len(), 3, "after a cancel: {sent:?}");
    assert!(sent[2].contains(&app(3).to_string()), "{sent:?}");
}

/// Review of #210, High 1: the person's own Play, waiting for a cancelled session to close, is
/// neither replaced nor dropped by a link, and the link says why it did nothing.
#[test]
fn a_link_never_replaces_a_play_waiting_for_a_closing_session() {
    let store = Store::new();
    let (_, other) = two_servers(&store);
    let (mut rig, runtime) = ready(&store);
    rig.model.tile_play(app(3)).unwrap();
    rig.model.tick();
    let mut playing = loaded();
    playing.session = Some(crate::model::fixture::active_session(app(3)));
    runtime.publish(playing);
    rig.model.tick();
    assert!(rig.model.cancel_launch() || rig.model.end_session());
    // Closing, nothing waiting.
    rig.model.open_link(&link(RALLY));
    assert_eq!(
        toast(&rig).expect("said").1,
        "The last game is still closing; try again in a moment."
    );
    // Closing, with the person's Play waiting.
    rig.model.tile_play(app(2)).unwrap();
    rig.model.open_link(&link(RALLY));
    rig.model.request_launch(named(other));
    rig.background();
    assert_eq!(
        rig.model.live.pending.borrow().queued().map(|q| q.app_id),
        Some(app(2))
    );
    assert_eq!(rig.runtime_count(), 1);
    assert_eq!(
        rig.model.notes.launch_refused().expect("said").body,
        "Another game is already starting."
    );
    let mut gone = loaded();
    let mut session = crate::model::fixture::active_session(app(3));
    session.phase = quasar_client_core::player::PlaybackPhase::Stopped;
    gone.session = Some(session);
    runtime.publish(gone);
    rig.model.tick();
    rig.model.tick();
    let sent = launches(&runtime);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent[1].contains(&app(2).to_string()), "{sent:?}");
}

/// Review of #210, High 2: no game is named once the person is signed out, whether they signed
/// out or the sign-in ran out.
#[test]
fn a_signed_out_screen_names_no_game() {
    let store = Store::new();
    store.save(A, pinned(1));
    let refused_by_name = |store: &Store| {
        let (mut rig, runtime) = ready(store);
        rig.model.open_link(&link(RALLY));
        rig.model.open_link(&link(2));
        let toast = rig.model.notes.launch_refused().expect("said");
        assert_eq!(toast.title, "Orbital Garden didn't start");
        (rig, runtime)
    };
    let problems = |rig: &Rig| match rig.screen() {
        Screen::SignIn(sign_in) => sign_in.problems,
        other => panic!("not the sign-in screen: {}", other.kind()),
    };
    let (mut rig, runtime) = refused_by_name(&store);
    runtime.publish(PlayerState::default());
    rig.model.tick();
    assert_eq!(
        problems(&rig),
        ["The game didn't start. Another game is already starting."]
    );
    let (mut rig, runtime) = refused_by_name(&store);
    rig.model.cancel_launch();
    rig.model.sign_out();
    runtime.publish(PlayerState::default());
    rig.model.tick();
    assert!(problems(&rig).is_empty(), "{:?}", problems(&rig));
}

/// A request held on A's page: signed in, the library still loading.
fn held(store: &Store) -> (Rig, Rc<ScriptedRuntime>) {
    let mut rig = starting(store);
    rig.background();
    rig.worker(0);
    let runtime = rig.runtime(0);
    let mut loading = signed_in();
    loading.library = LibraryState::Loading;
    runtime.publish(loading);
    rig.model.tick();
    rig.model.open_link(&link(RALLY));
    assert!(rig.model.launch_held());
    (rig, runtime)
}

/// Nothing goes out for a request the person has left behind, once everything it waited for is
/// there.
fn assert_dropped(rig: &mut Rig, runtime: &ScriptedRuntime, what: &str) {
    assert!(!rig.model.launch_held(), "{what}");
    let before = launches(runtime).len();
    runtime.publish(loaded());
    rig.model.tick();
    rig.model.tick();
    assert_eq!(launches(runtime).len(), before, "{what}");
}

/// Review of #210, Medium 3: the UI sees the restore's publish before its event, so "signed out"
/// waits for the next publish; a sign-in made meanwhile may be another account's.
#[test]
fn a_sign_in_drops_a_held_launch() {
    let store = Store::new();
    store.save(A, pinned(1));
    let mut rig = starting(&store);
    rig.model.open_link(&link(RALLY));
    rig.background();
    let runtime = rig.runtime(0);
    runtime.run_jobs();
    runtime.publish(PlayerState::default());
    rig.model.tick();
    assert!(rig.model.launch_held(), "the window the review found");
    rig.sign_in();
    assert_dropped(&mut rig, &runtime, "a sign-in");
}

/// Second review of #210: a link that arrives while the person's own sign-in is out is refused,
/// whether the worker has published that sign-in yet or not; it may be another account's.
#[test]
fn a_link_during_a_sign_in_is_refused() {
    let store = Store::new();
    store.save(A, pinned(1));
    for published in [true, false] {
        let mut rig = starting(&store);
        rig.background();
        let runtime = rig.runtime(0);
        runtime.run_jobs();
        runtime.publish(PlayerState::default());
        rig.model.tick();
        rig.sign_in();
        if published {
            runtime.publish(PlayerState {
                authentication: AuthenticationState::SigningIn,
                ..PlayerState::default()
            });
        }
        rig.model.open_link(&link(RALLY));
        assert_eq!(
            rig.model.notes.launch_refused().expect("said").body,
            "Sign in to your server first.",
            "published: {published}"
        );
        assert_dropped(&mut rig, &runtime, "a sign-in in flight");
    }
}

/// Second review of #210: a request held on the sign-in form (a restore has ended and its publish
/// is not in yet) is shown there, naming no game.
#[test]
fn a_launch_held_on_the_sign_in_form_is_shown() {
    let store = Store::new();
    store.save(A, pinned(1));
    let mut rig = starting(&store);
    rig.model.open_link(&link(RALLY));
    rig.background();
    let runtime = rig.runtime(0);
    runtime.run_jobs();
    runtime.publish(PlayerState::default());
    rig.model.tick();
    let problems = |rig: &Rig| match rig.screen() {
        Screen::SignIn(sign_in) => sign_in.problems,
        other => panic!("not the sign-in screen: {}", other.kind()),
    };
    assert!(rig.model.launch_held());
    assert_eq!(problems(&rig), [crate::screens::HELD_LAUNCH]);
    // The restore's publish: signed out after all.
    runtime.publish(PlayerState::default());
    rig.model.tick();
    assert_eq!(
        problems(&rig),
        ["The game didn't start. Sign in to your server first."]
    );
}

/// Second review of #210: the limit holds however late the next refresh is (a Mac that slept):
/// everything being ready by then does not launch it, or go to its page.
#[test]
fn a_request_past_its_time_never_goes() {
    let store = Store::new();
    store.save(A, pinned(1));
    let mut running = loaded();
    running.resumable_sessions = vec![super::launch_caller_pin_tests::live_record(
        0x11fe,
        RALLY,
        Some(1),
    )];
    for state in [loaded(), running] {
        let (mut rig, runtime) = held(&store);
        rig.clock.advance(Duration::from_millis(HOLD_MS * 4));
        runtime.publish(state);
        rig.model.tick();
        assert!(launches(&runtime).is_empty());
        assert_eq!(rig.model.route(), Route::Home);
        assert_eq!(
            toast(&rig).expect("said").1,
            "The server took too long to answer."
        );
    }
}

/// Review of #210, Medium 4 and 5: whatever the person does instead drops a held launch.
#[test]
fn anything_the_person_does_instead_drops_a_held_launch() {
    let store = Store::new();
    let a = store.save(A, pinned(1));
    let (mut rig, runtime) = held(&store);
    rig.model.sign_out();
    assert_dropped(&mut rig, &runtime, "sign out");

    for route in [Route::Account, Route::Search, Route::Game(app(2))] {
        let (mut rig, runtime) = held(&store);
        assert!(rig.model.navigate(Route::Library));
        assert!(rig.model.launch_held(), "the library is where it waits");
        assert!(rig.model.navigate(route));
        assert_dropped(&mut rig, &runtime, route.name());
    }

    // Change server, then a server opened before the next refresh: it goes to neither.
    let (mut rig, first) = held(&store);
    rig.model.change_server();
    rig.model.open_server(a);
    rig.background();
    rig.worker(1);
    let second = rig.runtime(1);
    assert_dropped(&mut rig, &second, "change server");
    assert!(launches(&first).is_empty());

    // Their own Play, with the running sessions still to be read.
    let (mut rig, runtime) = held(&store);
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert!(rig.model.launch_held());
    rig.model.tile_play(app(2)).unwrap();
    rig.model.tick();
    assert!(!rig.model.launch_held());
    let sent = launches(&runtime);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains(&app(2).to_string()));
}

/// Review of #210, Medium 5: what waits is on screen with a Cancel, before the sign-in (naming no
/// game) and after it.
#[test]
fn a_held_launch_is_shown_and_can_be_cancelled() {
    let store = Store::new();
    store.save(A, pinned(1));
    let checking = |rig: &Rig| match rig.screen() {
        Screen::AddServer(crate::screens::AddServer {
            step: AddStep::Checking { held_launch, .. },
            ..
        }) => held_launch,
        other => panic!("not checking: {}", other.kind()),
    };
    let mut rig = starting(&store);
    assert!(!checking(&rig));
    rig.model.open_link(&link(RALLY));
    assert!(checking(&rig));
    rig.model
        .activate(elements::ADD_SERVER_CANCEL_LAUNCH)
        .unwrap();
    assert!(!checking(&rig));
    rig.background();
    rig.worker(0);
    let runtime = rig.runtime(0);
    assert_dropped(&mut rig, &runtime, "cancelled before the sign-in");

    let (mut rig, runtime) = held(&store);
    assert_eq!(
        toast(&rig).expect("shown").0,
        "Starting a game when your library loads"
    );
    // The library lists it; the running sessions are still to be read.
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert_eq!(
        toast(&rig).expect("shown").0,
        "Starting Rally Forever when your library loads"
    );
    rig.model.activate(elements::TOAST_ACTION).unwrap();
    assert_eq!(toast(&rig), None);
    assert_dropped(&mut rig, &runtime, "cancelled");
    // Closing the notice (its ×, Escape, B) cancels too.
    let (mut rig, runtime) = held(&store);
    assert!(rig.model.go_back());
    assert_dropped(&mut rig, &runtime, "closed");
}

/// Review of #210, Medium 6: a game that runs already, here or on another device, is offered and
/// neither joined nor started again.
#[test]
fn a_game_running_already_is_offered_not_taken() {
    let store = Store::new();
    store.save(A, pinned(1));
    let (mut rig, runtime) = ready(&store);
    let mut state = loaded();
    state.resumable_sessions = vec![super::launch_caller_pin_tests::live_record(
        0x11fe,
        RALLY,
        Some(1),
    )];
    runtime.publish(state);
    rig.model.tick();
    let before = runtime.dispatched.borrow().len();
    rig.model.open_link(&link(RALLY));
    rig.model.tick();
    assert_eq!(
        toast(&rig),
        Some((
            "Rally Forever is already running".into(),
            "Continue playing?".into()
        ))
    );
    assert_eq!(rig.model.route(), Route::Game(app(RALLY)));
    let sent = |runtime: &ScriptedRuntime| -> Vec<String> {
        runtime.dispatched.borrow()[before..]
            .iter()
            .filter(|action| {
                ["Launch", "ReattachTo", "RejoinTo"]
                    .iter()
                    .any(|name| action.starts_with(name))
            })
            .cloned()
            .collect()
    };
    assert!(sent(&runtime).is_empty(), "{:?}", sent(&runtime));
    // The person's own press on that page continues it.
    rig.model.activate(elements::GAME_LAUNCH).unwrap();
    assert!(
        sent(&runtime)[0].starts_with("ReattachTo"),
        "{:?}",
        sent(&runtime)
    );
}

/// Review of #210, Medium 7: the library alone is not enough. Until the running sessions have
/// been read, a launch could be the game's second session.
#[test]
fn a_launch_waits_for_the_running_sessions_and_never_goes_blind() {
    let store = Store::new();
    store.save(A, pinned(1));
    let (mut rig, runtime) = held(&store);
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert!(launches(&runtime).is_empty());
    assert!(rig.model.launch_held());
    runtime.publish(loaded());
    rig.model.tick();
    assert_eq!(launches(&runtime).len(), 1);

    let (mut rig, runtime) = held(&store);
    runtime.publish(PlayerState {
        sessions_list: SessionsList::Failed,
        ..home_state(&NAMES)
    });
    rig.model.tick();
    assert!(launches(&runtime).is_empty());
    assert_eq!(
        toast(&rig).expect("said").1,
        "Your running games could not be checked."
    );
}

/// A certificate review in progress is the person's; a link neither answers nor replaces it.
#[test]
fn a_request_leaves_a_certificate_review_alone() {
    let store = Store::new();
    let a = store.save(A, pinned(1));
    let mut rig = starting(&store);
    rig.model.change_server();
    rig.model.add_server();
    rig.type_address(B);
    rig.background();
    rig.model.request_launch(LaunchRequest {
        app_id: app(RALLY),
        server: Some(a),
    });
    assert!(matches!(
        rig.screen(),
        Screen::AddServer(crate::screens::AddServer {
            step: AddStep::Review(_),
            ..
        })
    ));
    assert_eq!(rig.runtime_count(), 0);
}

// --- Export launcher files (`model::launcher_export`) ----------------------------------------------

use crate::model::account::{LauncherExport, Section, STORAGE_EXPORT};

struct TempFolder(std::path::PathBuf);

impl TempFolder {
    fn new() -> Self {
        let folder = std::env::temp_dir().join(format!("photon-export-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&folder).unwrap();
        TempFolder(folder)
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn on_storage(rig: &mut Rig) {
    assert!(rig.model.navigate(Route::Account));
    rig.model.activate(&Section::Storage.id()).unwrap();
}

/// Press, choose, written off the UI thread, said on the page; and a file written launches its
/// game when it is handed back.
#[test]
fn the_exported_files_launch_their_games() {
    let store = Store::new();
    let a = store.save(A, pinned(1));
    let (mut rig, runtime) = ready(&store);
    on_storage(&mut rig);
    rig.model.activate(STORAGE_EXPORT).unwrap();
    assert!(rig.model.activate(STORAGE_EXPORT).is_err(), "one at a time");
    let ask = rig.model.take_export_ask().expect("the view is asked");
    assert_eq!(rig.model.take_export_ask(), None, "once");

    let folder = TempFolder::new();
    rig.model
        .export_folder_chosen(ask, Ok(Some(folder.0.clone())));
    assert_eq!(rig.model.account.launcher_export, LauncherExport::Busy);
    assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 0);
    rig.background();
    assert_eq!(
        rig.model.account.launcher_export,
        LauncherExport::Done("3 launcher files are in the folder.".into())
    );
    let request =
        crate::launch_link::read_launcher_file(&folder.0.join("Rally Forever.photon")).unwrap();
    assert_eq!(request.server, Some(a));
    rig.model.request_launch(request);
    assert_eq!(launches(&runtime).len(), 1);
}

#[test]
fn a_closed_picker_and_a_late_answer_write_nothing() {
    let store = Store::new();
    store.save(A, pinned(1));
    let (mut rig, _runtime) = ready(&store);
    on_storage(&mut rig);
    rig.model.activate(STORAGE_EXPORT).unwrap();
    let ask = rig.model.take_export_ask().unwrap();
    rig.model.export_folder_chosen(ask, Ok(None));
    assert_eq!(rig.model.account.launcher_export, LauncherExport::Idle);

    // The folder is chosen after the person left the server.
    rig.model.activate(STORAGE_EXPORT).unwrap();
    let ask = rig.model.take_export_ask().unwrap();
    rig.model.change_server();
    let folder = TempFolder::new();
    rig.model
        .export_folder_chosen(ask, Ok(Some(folder.0.clone())));
    rig.background();
    assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 0);
}

/// The answer to an earlier sign-in's picker, while a later one's is open: only the later one's
/// folder is written to.
#[test]
fn an_answer_from_before_a_sign_out_is_not_the_next_ones() {
    let store = Store::new();
    store.save(A, pinned(1));
    let (mut rig, runtime) = ready(&store);
    on_storage(&mut rig);
    rig.model.activate(STORAGE_EXPORT).unwrap();
    let earlier = rig.model.take_export_ask().unwrap();
    rig.model.sign_out();
    runtime.publish(PlayerState::default());
    rig.model.tick();
    runtime.publish(loaded());
    rig.model.tick();
    on_storage(&mut rig);
    rig.model.activate(STORAGE_EXPORT).unwrap();
    let later = rig.model.take_export_ask().unwrap();

    let (old, new) = (TempFolder::new(), TempFolder::new());
    rig.model
        .export_folder_chosen(earlier, Ok(Some(old.0.clone())));
    rig.background();
    assert_eq!(std::fs::read_dir(&old.0).unwrap().count(), 0);
    assert_eq!(rig.model.account.launcher_export, LauncherExport::Busy);
    rig.model
        .export_folder_chosen(later, Ok(Some(new.0.clone())));
    rig.background();
    assert_eq!(std::fs::read_dir(&new.0).unwrap().count(), 3);
}

/// The files go into the folder that was there when the person chose it.
#[test]
fn the_export_goes_to_the_folder_that_was_chosen() {
    if crate::platform::NAME == "stub" {
        return; // Weaker there (`platform::portable_fs`).
    }
    let store = Store::new();
    store.save(A, pinned(1));
    let (mut rig, _runtime) = ready(&store);
    on_storage(&mut rig);
    rig.model.activate(STORAGE_EXPORT).unwrap();
    let ask = rig.model.take_export_ask().unwrap();
    let folder = TempFolder::new();
    let (games, moved) = (folder.0.join("games"), folder.0.join("moved"));
    std::fs::create_dir(&games).unwrap();
    rig.model.export_folder_chosen(ask, Ok(Some(games.clone())));
    std::fs::rename(&games, &moved).unwrap();
    std::fs::create_dir(&games).unwrap();
    rig.background();
    assert_eq!(std::fs::read_dir(&moved).unwrap().count(), 3);
    assert_eq!(std::fs::read_dir(&games).unwrap().count(), 0);
}

#[test]
fn a_folder_that_cannot_be_written_is_said() {
    let store = Store::new();
    store.save(A, pinned(1));
    let (mut rig, _runtime) = ready(&store);
    on_storage(&mut rig);
    rig.model.activate(STORAGE_EXPORT).unwrap();
    let ask = rig.model.take_export_ask().unwrap();
    let folder = TempFolder::new();
    rig.model
        .export_folder_chosen(ask, Ok(Some(folder.0.join("gone"))));
    rig.background();
    assert!(matches!(
        rig.model.account.launcher_export,
        LauncherExport::Failed(_)
    ));
}

/// Only a Mac reads the files so far, so only a Mac offers them.
#[test]
fn only_a_mac_offers_the_export() {
    for (form, offered) in [(Form::Mac, true), (Form::Desktop, false), (Form::Tv, false)] {
        let (mut rig, _runtime) = library_rig_on(&Store::new(), &NAMES, form);
        on_storage(&mut rig);
        let listed = crate::elements::elements(&rig.screen())
            .iter()
            .any(|element| element.id == STORAGE_EXPORT);
        assert_eq!(listed, offered, "{form:?}");
    }
}
