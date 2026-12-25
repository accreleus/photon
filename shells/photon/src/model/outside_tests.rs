//! A launch asked for from outside the window (`model::outside`), through the model's public
//! `open_link` and `request_launch`: what goes out, what is refused, and where the refusal shows.

use super::*;
use crate::launch_link::LaunchRequest;
use crate::model::outside::{HOLD_MS, OVER_STREAM_MS};
use quasar_client_core::player::LibraryState;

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
    runtime.publish(home_state(&NAMES));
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
    assert_eq!(toast(&rig), None, "nothing is refused while it waits");
    runtime.publish(home_state(&NAMES));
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
    runtime.publish(home_state(&NAMES));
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
    let mut state = home_state(&NAMES);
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
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert!(launches(&runtime).is_empty());
}

#[test]
fn a_named_server_is_opened_only_if_it_is_saved_and_nothing_runs() {
    let store = Store::new();
    let b = store.save(B, pinned(2));
    let a = store.save(A, pinned(1));
    let (mut rig, first) = ready(&store);
    let open = match rig.model.current {
        Some(crate::model::Current::Saved(id)) => id,
        _ => panic!("no saved server open"),
    };
    let other = if open == a { b } else { a };
    let request = |server| LaunchRequest {
        app_id: app(RALLY),
        server: Some(server),
    };

    rig.model.request_launch(request(app(0xbad)));
    assert_eq!(
        toast(&rig).expect("said").1,
        "Its server is not saved on this device."
    );
    assert_eq!(rig.runtime_count(), 1);

    // The one that is open: no switch.
    rig.model.request_launch(request(open));
    assert_eq!(launches(&first).len(), 1);
    // With that launch out, the other server is not opened under it.
    rig.model.request_launch(request(other));
    rig.background();
    assert_eq!(rig.runtime_count(), 1);
    rig.model.cancel_launch();

    let (mut rig, first) = ready(&store);
    rig.model.request_launch(request(other));
    rig.background();
    assert_eq!(rig.runtime_count(), 2, "the other server opens");
    rig.worker(1);
    let second = rig.runtime(1);
    second.publish(home_state(&NAMES));
    rig.model.tick();
    assert!(launches(&first).is_empty());
    assert_eq!(launches(&second).len(), 1);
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
