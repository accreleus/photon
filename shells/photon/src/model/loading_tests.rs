//! The launch loader on the model (U7): Play to the handoff, Cancel, the toast and the card.

use super::*;
use crate::elements;
use crate::model::loader::{ToastAction, ToastVariant};
use crate::model::nav::Route;
use crate::model::FocusTarget;
use quasar_client_core::launch_outcome::LaunchOutcomeKind;
use quasar_client_core::player::{
    LaunchProgress, PlaybackPhase, PlayerProblem, ProblemKind, ServerFailure, ServerSessionState,
};

const NAMES: [&str; 3] = ["Rally Forever", "Orbital Garden", "Night Train"];

/// Home's state with a session for `app` in `phase`, its progress as given.
fn loading_state(app: u128, phase: PlaybackPhase, progress: LaunchProgress) -> PlayerState {
    let mut state = home_state(&NAMES);
    let mut session = playing().session.expect("a session");
    session.app_id = uuid::Uuid::from_u128(app);
    session.id = Some(uuid::Uuid::from_u128(0x5e55));
    session.phase = phase;
    session.server_state = Some(ServerSessionState::Running);
    session.progress = progress;
    state.session = Some(session);
    state
}

fn loader_on(rig: &Rig) -> Option<crate::model::loader::LoaderView> {
    match rig.model.screen() {
        Screen::Session(session) => session.loader,
        _ => None,
    }
}

fn problem(kind: ProblemKind, message: &str) -> PlayerProblem {
    PlayerProblem {
        kind,
        message: message.into(),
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

fn all_signals() -> LaunchProgress {
    LaunchProgress {
        signaling_open: true,
        peer_connected: true,
        first_frame: true,
        input_open: true,
        host_assigned: true,
        server_running: true,
        app_presented: true,
        ..LaunchProgress::default()
    }
}

/// Play shows the loader at once, it follows the signals, and the handoff hides it.
#[test]
fn the_loader_follows_a_launch_from_play_to_the_handoff() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.navigate(Route::Library);
    rig.model
        .activate(&elements::app_launch(uuid::Uuid::from_u128(1)))
        .unwrap();
    rig.model.tick();
    runtime.publish(loading_state(
        1,
        PlaybackPhase::Launching,
        LaunchProgress::default(),
    ));
    rig.model.tick();
    let view = loader_on(&rig).expect("the loader is up");
    assert_eq!(
        (view.verb, view.word.as_str()),
        ("Establishing", "connection")
    );
    assert!(rig.model.loader_up());
    let listed = elements::elements(&rig.model.screen());
    assert_eq!(listed[0].id, elements::LOADER_CANCEL);

    rig.clock.advance(Duration::from_millis(300));
    runtime.publish(loading_state(
        1,
        PlaybackPhase::Signaling,
        LaunchProgress {
            signaling_open: true,
            host_assigned: true,
            server_running: true,
            ..LaunchProgress::default()
        },
    ));
    rig.model.tick();
    assert_eq!(loader_on(&rig).unwrap().step, 1);
    let (_, times) = rig.model.loader_steps().unwrap();
    assert_eq!(times[0], Some(300), "step times run from the press");

    runtime.publish(loading_state(1, PlaybackPhase::Playing, all_signals()));
    rig.model.tick();
    assert!(loader_on(&rig).is_none(), "revealed");
    assert!(!rig.model.loader_up());
    assert!(matches!(rig.model.screen(), Screen::Session(_)));
    // The loader's stage fades over the first frames for `dur-fade`, then goes.
    let handoff = |rig: &Rig| match rig.model.screen() {
        Screen::Session(session) => session.cues.handoff,
        _ => false,
    };
    let bar_hidden = |rig: &Rig| match rig.model.screen() {
        Screen::Session(session) => session.cues.bar_hidden,
        _ => false,
    };
    assert!(
        handoff(&rig),
        "no hard cut: the stage fades over the picture"
    );
    assert!(bar_hidden(&rig), "no 56 pt shift mid-fade: the bar waits");
    rig.clock
        .advance(Duration::from_millis(super::super::loading::HANDOFF_MS));
    rig.model.tick();
    assert!(!handoff(&rig), "and is gone after its fade");
    assert!(
        !bar_hidden(&rig),
        "the bar comes back once the fade is over"
    );
    // After the handoff, End session is the stop, not a cancel.
    assert!(!rig.model.cancel_launch());
}

/// Cancel stops the session (cancel and stop), hides the loader at once, and a launch pressed on
/// the game's page comes back on that page with Play focused.
#[test]
fn cancel_always_stops_and_returns_to_the_game_with_play_focused() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.navigate(Route::Game(uuid::Uuid::from_u128(2)));
    rig.model.activate(elements::GAME_LAUNCH).unwrap();
    rig.model.tick();
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Starting,
        LaunchProgress::default(),
    ));
    rig.model.tick();
    assert!(loader_on(&rig).is_some());
    let stops = count_dispatched(&runtime, "Stop");

    rig.model.activate(elements::LOADER_CANCEL).unwrap();
    assert_eq!(
        runtime.launch_cancels.get(),
        1,
        "a launch in flight is cancelled"
    );
    assert_eq!(count_dispatched(&runtime, "Stop"), stops + 1, "and stopped");
    assert_eq!(rig.model.route(), Route::Game(uuid::Uuid::from_u128(2)));
    assert!(matches!(rig.model.screen(), Screen::Frame(_)));
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::GAME_LAUNCH.into()))
    );
    // The session ending after the cancel shows nothing more.
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Stopped,
        LaunchProgress::default(),
    ));
    rig.model.tick();
    assert!(!rig.model.failure_held());
    assert!(matches!(rig.model.screen(), Screen::Frame(_)));
}

/// Cancel `app`'s launch just pressed, before or after core's first publish for it: the frame
/// comes back at once.
fn cancel_where_pressed(rig: &mut Rig, runtime: &ScriptedRuntime, app: u128, published: bool) {
    if published {
        rig.model.tick();
        runtime.publish(loading_state(
            app,
            PlaybackPhase::Starting,
            LaunchProgress {
                launch: 1,
                ..LaunchProgress::default()
            },
        ));
        rig.model.tick();
        assert!(loader_on(rig).is_some(), "the loader is up");
    }
    let _ = rig.model.take_focus();
    assert!(rig.model.cancel_launch());
    assert!(matches!(rig.model.screen(), Screen::Frame(_)));
}

/// #106: a launch from a library tile never went through the game's page; cancelling it comes
/// back on the library with focus on that tile, before or after core's first publish, and
/// the cancelled session ending later moves nothing.
#[test]
fn cancel_from_a_library_tile_returns_to_that_tile() {
    for published in [false, true] {
        let store = Store::new();
        let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
        rig.model.navigate(Route::Library);
        let app = uuid::Uuid::from_u128(1);
        rig.model.activate(&elements::app_launch(app)).unwrap();
        cancel_where_pressed(&mut rig, &runtime, 1, published);
        assert_eq!(rig.model.route(), Route::Library, "published: {published}");
        // The tile: its Play is drawn only on a focused or hovered tile.
        assert_eq!(
            rig.model.take_focus(),
            Some(FocusTarget::Element(elements::app_open(app))),
            "published: {published}"
        );
        runtime.publish(loading_state(
            1,
            PlaybackPhase::Stopped,
            LaunchProgress {
                launch: 1,
                ..LaunchProgress::default()
            },
        ));
        rig.model.tick();
        assert_eq!(rig.model.route(), Route::Library);
        assert!(matches!(rig.model.screen(), Screen::Frame(_)));
    }
}

/// #106: Home's stage Play, cancelled, comes back on Home with its Play focused.
#[test]
fn cancel_from_homes_play_returns_to_home() {
    for published in [false, true] {
        let store = Store::new();
        let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
        rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
        cancel_where_pressed(&mut rig, &runtime, 2, published);
        assert_eq!(rig.model.route(), Route::Home, "published: {published}");
        assert_eq!(
            rig.model.take_focus(),
            Some(FocusTarget::Element(elements::HOME_HERO_LAUNCH.into())),
            "published: {published}"
        );
    }
}

/// #106: a Home tile's Play, cancelled, comes back on Home with focus on that tile.
#[test]
fn cancel_from_a_home_tile_returns_to_that_tile() {
    use crate::screens::RailKind;
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    let app = uuid::Uuid::from_u128(2);
    rig.model
        .activate(&elements::home_tile_launch(RailKind::Highlights, app))
        .unwrap();
    cancel_where_pressed(&mut rig, &runtime, 2, true);
    assert_eq!(rig.model.route(), Route::Home);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::home_tile(
            RailKind::Highlights,
            app
        )))
    );
}

/// #106: the palette's ⌘Return, cancelled, comes back on the page under the palette (closed),
/// focus on its lit nav item, as a refused ⌘Return leaves it.
#[test]
fn cancel_from_the_palettes_play_returns_to_the_page_under_it() {
    use super::super::library::PaletteCommand;
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.navigate(Route::Library);
    rig.model.palette_command(PaletteCommand::Toggle);
    rig.model.palette_query_changed("orbit");
    rig.model.palette_command(PaletteCommand::Play);
    assert!(!rig.model.palette_open());
    cancel_where_pressed(&mut rig, &runtime, 2, true);
    assert_eq!(rig.model.route(), Route::Library);
    assert!(!rig.model.palette_open());
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(
            elements::nav_item(Route::Library.destination()).into()
        ))
    );
}

/// A launch's loader covers the Account page while the route stays Account. Nothing typed into
/// the page's password form is held from the model's next step on, and a launch cancelled even
/// before that step gives the page back with the form empty.
#[test]
fn a_launch_over_the_account_page_ends_its_password_form() {
    use super::super::library::PaletteCommand;
    use crate::model::account::{self, Section};
    use quasar_client_core::player::SessionsList;
    type Step = fn(&mut Rig, &ScriptedRuntime);
    type Signed = fn(&Store) -> (Rig, Rc<ScriptedRuntime>);
    // Signed in by hand in this run; and a saved server whose sign-in was restored at start,
    // which a link needs (it opens nothing itself).
    let by_hand: Signed = |store| playing_home_rig(store, home_state(&NAMES));
    let restored: Signed = |store| {
        store.save(A, pinned(1));
        let mut rig = Rig::assembled(
            store,
            TableReviewer::default().offering(A, 1).offering(B, 2),
            Form::Mac,
            TEST_LIFECYCLE,
            (true, Decoders::VideoToolbox),
        );
        rig.background();
        rig.worker(0);
        let runtime = rig.runtime(0);
        runtime.publish(PlayerState {
            sessions_list: SessionsList::Read,
            ..home_state(&NAMES)
        });
        rig.model.tick();
        (rig, runtime)
    };
    let palette_play: Step = |rig, _| {
        rig.model.palette_command(PaletteCommand::Toggle);
        rig.model.palette_query_changed("orbit");
        rig.model.palette_command(PaletteCommand::Play);
    };
    let nothing: Step = |_, _| {};
    // A session played and ended, its stop not landed yet: the next Play waits behind it.
    let a_session_still_ending: Step = |rig, runtime| {
        rig.model.navigate(Route::Library);
        rig.model
            .activate(&elements::app_launch(uuid::Uuid::from_u128(1)))
            .unwrap();
        rig.model.tick();
        for phase in [PlaybackPhase::Starting, PlaybackPhase::Playing] {
            let progress = match phase {
                PlaybackPhase::Starting => LaunchProgress::default(),
                _ => all_signals(),
            };
            runtime.publish(loading_state(1, phase, progress));
            rig.model.tick();
        }
        assert!(rig.model.end_session());
    };
    let link: Step = |rig, _| {
        let request = crate::launch_link::LaunchRequest {
            app_id: uuid::Uuid::from_u128(2),
            server: None,
        };
        rig.model.open_link(&request.link());
    };
    let ways: [(&str, Signed, Step, Step, bool); 3] = [
        ("the palette's Play", by_hand, nothing, palette_play, true),
        (
            "a Play queued behind a session that is still ending",
            by_hand,
            a_session_still_ending,
            palette_play,
            false,
        ),
        ("a link", restored, nothing, link, true),
    ];
    let drafts = |rig: &Rig| {
        let draft = &rig.model.account.password;
        [&draft.current, &draft.new, &draft.confirm].map(|field| field.to_string())
    };
    for (way, signed, before, play, sent) in ways {
        for a_step_first in [false, true] {
            let said = format!("{way}, a step of the model first: {a_step_first}");
            let store = Store::new();
            let (mut rig, runtime) = signed(&store);
            before(&mut rig, &runtime);
            assert!(rig.model.navigate(Route::Account), "{said}");
            rig.model.activate(&Section::Password.id()).unwrap();
            for id in [
                account::PASSWORD_CURRENT,
                account::PASSWORD_NEW,
                account::PASSWORD_CONFIRM,
            ] {
                rig.model.account_field_changed(id, "typed-then-covered");
            }
            // The page is on screen: steps of the model leave its form alone.
            rig.model.tick();
            assert_eq!(drafts(&rig), ["typed-then-covered"; 3], "{said}");
            let ends = rig.model.form_ends();
            let sent_before = launches(&runtime);

            play(&mut rig, &runtime);
            assert!(rig.model.loader_up(), "{said}");
            assert_eq!(launches(&runtime) > sent_before, sent, "{said}");
            // Nothing is published from here on.
            if a_step_first {
                rig.model.tick();
                assert_eq!(drafts(&rig), ["", "", ""], "{said}");
                assert!(rig.model.form_ends() > ends, "{said}");
            }
            assert!(rig.model.cancel_launch(), "{said}");
            assert!(!rig.model.loader_up(), "{said}");
            assert_eq!(rig.model.route(), Route::Account, "{said}");
            assert_eq!(drafts(&rig), ["", "", ""], "{said}");
            assert!(rig.model.form_ends() > ends, "{said}");
        }
    }
}

/// Whether `id` is drawn, enabled, on the screen now.
fn drawn(rig: &Rig, id: &str) -> bool {
    crate::elements::elements(&rig.model.screen())
        .iter()
        .any(|element| element.id == id && element.enabled)
}

/// #106 review: a library update that takes the game away while its loader is up. Cancel never
/// brings back the pruned page: the frame stays where the history fell back to, focus on a control
/// drawn there.
#[test]
fn cancel_after_the_game_left_the_library_stays_on_the_fallback() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.navigate(Route::Library);
    let gone = uuid::Uuid::from_u128(2);
    rig.model.navigate(Route::Game(gone));
    rig.model.activate(elements::GAME_LAUNCH).unwrap();
    rig.model.tick();
    let mut state = loading_state(
        2,
        PlaybackPhase::Starting,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    );
    if let quasar_client_core::player::LibraryState::Ready { items, .. } = &mut state.library {
        items.retain(|item| item.id != gone);
    }
    runtime.publish(state);
    rig.model.tick();
    assert!(loader_on(&rig).is_some(), "the loader is up");
    let _ = rig.model.take_focus();
    assert!(rig.model.cancel_launch());
    assert_ne!(rig.model.route(), Route::Game(gone), "the pruned page");
    assert_eq!(rig.model.route(), Route::Library, "the history's fallback");
    assert!(!rig.model.can_go_forward());
    let Some(FocusTarget::Element(id)) = rig.model.take_focus() else {
        panic!("focus on a control");
    };
    assert!(drawn(&rig, &id), "{id} is drawn");
}

/// #106 review: a controller's X on a library tile (focus there by Tab, never pressed), then B:
/// Cancel comes back on that tile, not on one remembered before it.
#[test]
fn cancel_after_x_on_a_library_tile_returns_to_that_tile() {
    for published in [false, true] {
        let store = Store::new();
        let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
        rig.model.navigate(Route::Library);
        rig.model
            .reveal(&elements::app_open(uuid::Uuid::from_u128(1)));
        let tile = elements::app_open(uuid::Uuid::from_u128(3));
        assert!(rig.model.pad_play(&tile));
        cancel_where_pressed(&mut rig, &runtime, 3, published);
        assert_eq!(rig.model.route(), Route::Library, "published: {published}");
        assert_eq!(
            rig.model.take_focus(),
            Some(FocusTarget::Element(tile.clone())),
            "published: {published}"
        );
    }
}

/// #106 review: a More like this tile's Play on a game page, cancelled, comes back on that page
/// with focus on the tile (its Play is drawn only on a focused or hovered tile).
#[test]
fn cancel_from_a_related_tile_returns_to_that_tile() {
    use crate::screens::RailKind;
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    let page = Route::Game(uuid::Uuid::from_u128(1));
    rig.model.navigate(page);
    let app = uuid::Uuid::from_u128(2);
    rig.model
        .activate(&elements::home_tile_launch(RailKind::Related, app))
        .unwrap();
    cancel_where_pressed(&mut rig, &runtime, 2, true);
    assert_eq!(rig.model.route(), page);
    let tile = elements::home_tile(RailKind::Related, app);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(tile.clone()))
    );
    // Remembered as the tile for Back too.
    rig.model.navigate(Route::Library);
    assert!(rig.model.go_back());
    assert_eq!(rig.model.take_focus(), Some(FocusTarget::Element(tile)));
}

/// #106 review: the palette's ⌘Return over a game page (its own game, and another), cancelled:
/// the page's lit nav item, never its Play or another control it remembers (U7).
#[test]
fn cancel_from_the_palettes_play_over_a_game_page_focuses_the_nav_item() {
    use super::super::library::PaletteCommand;
    for page in [1, 2] {
        let store = Store::new();
        let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
        let page = Route::Game(uuid::Uuid::from_u128(page));
        rig.model.navigate(page);
        rig.model.activate(elements::GAME_FAVOURITE).unwrap();
        rig.model.palette_command(PaletteCommand::Toggle);
        rig.model.palette_query_changed("orbit");
        rig.model.palette_command(PaletteCommand::Play);
        assert!(!rig.model.palette_open());
        cancel_where_pressed(&mut rig, &runtime, 2, true);
        assert_eq!(rig.model.route(), page);
        assert_eq!(
            rig.model.take_focus(),
            Some(FocusTarget::Element(
                elements::nav_item(page.destination()).into()
            )),
            "{page:?}"
        );
    }
}

/// #106 review: the palette's ⌘Return over the library, which remembers a tile: that tile.
#[test]
fn cancel_from_the_palettes_play_over_a_remembered_tile_returns_to_it() {
    use super::super::library::PaletteCommand;
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.navigate(Route::Library);
    let tile = elements::app_open(uuid::Uuid::from_u128(3));
    rig.model.reveal(&tile);
    rig.model.palette_command(PaletteCommand::Toggle);
    rig.model.palette_query_changed("orbit");
    rig.model.palette_command(PaletteCommand::Play);
    cancel_where_pressed(&mut rig, &runtime, 2, true);
    assert_eq!(rig.model.route(), Route::Library);
    assert_eq!(rig.model.take_focus(), Some(FocusTarget::Element(tile)));
}

/// #106 re-review: the palette's ⌘Return over a game page that remembers a More like this tile,
/// and the tile goes from the page while the loader is up (its game left the library): Cancel
/// focuses the page's lit nav item, as the palette leaves it, never the page's Play.
#[test]
fn cancel_from_the_palettes_play_after_its_remembered_tile_went_focuses_the_nav_item() {
    use super::super::library::PaletteCommand;
    use crate::screens::RailKind;
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    let page = Route::Game(uuid::Uuid::from_u128(1));
    rig.model.navigate(page);
    let gone = uuid::Uuid::from_u128(3);
    let tile = elements::home_tile(RailKind::Related, gone);
    assert!(drawn(&rig, &tile), "{tile} is drawn");
    rig.model.reveal(&tile);
    rig.model.palette_command(PaletteCommand::Toggle);
    rig.model.palette_query_changed("orbit");
    rig.model.palette_command(PaletteCommand::Play);
    rig.model.tick();
    let mut state = loading_state(
        2,
        PlaybackPhase::Starting,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    );
    if let quasar_client_core::player::LibraryState::Ready { items, .. } = &mut state.library {
        items.retain(|item| item.id != gone);
    }
    runtime.publish(state);
    rig.model.tick();
    assert!(loader_on(&rig).is_some(), "the loader is up");
    let _ = rig.model.take_focus();
    assert!(rig.model.cancel_launch());
    assert_eq!(rig.model.route(), page);
    assert!(!drawn(&rig, &tile), "the tile has gone");
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(
            elements::nav_item(page.destination()).into()
        ))
    );
}

/// #106 re-review: X on a library tile leaves the library's remembered focus alone. A session
/// that played and was ended comes back on the library, and the summary's Dismiss gives focus
/// to the tile remembered before the press, as it did before #106.
#[test]
fn x_on_a_tile_then_end_session_keeps_the_remembered_tile() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.navigate(Route::Library);
    let remembered = elements::app_open(uuid::Uuid::from_u128(1));
    rig.model.reveal(&remembered);
    assert!(rig
        .model
        .pad_play(&elements::app_open(uuid::Uuid::from_u128(3))));
    rig.model.tick();
    let session = |phase: PlaybackPhase| {
        let progress = match phase {
            PlaybackPhase::Starting => LaunchProgress::default(),
            _ => all_signals(),
        };
        let mut state = loading_state(3, phase, progress);
        let session = state.session.as_mut().expect("a session");
        session.id = Some(uuid::Uuid::from_u128(0x5e55_0003));
        session.progress.launch = 1;
        state
    };
    runtime.publish(session(PlaybackPhase::Starting));
    rig.model.tick();
    runtime.publish(session(PlaybackPhase::Playing));
    rig.model.tick();
    assert!(!rig.model.loader_up(), "playing");
    rig.clock.advance(Duration::from_secs(42));
    rig.model.tick();
    assert!(rig.model.end_session());
    runtime.publish(session(PlaybackPhase::Stopped));
    rig.model.tick();
    assert_eq!(rig.model.route(), Route::Library);
    assert!(rig.model.summary().is_some(), "the summary");
    let _ = rig.model.take_focus();
    rig.model.activate(elements::SUMMARY_DISMISS).unwrap();
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(remembered))
    );
}

/// #106 re-review: a launch whose press is discarded before the refresh takes it in (a toast or a
/// card held at once) leaves no note of where it was pressed behind.
#[test]
fn a_press_discarded_before_it_is_followed_leaves_no_origin() {
    for card in [false, true] {
        let store = Store::new();
        let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
        rig.model.navigate(Route::Library);
        rig.model
            .activate(&elements::app_launch(uuid::Uuid::from_u128(2)))
            .unwrap();
        assert!(rig.model.loading.pressed.is_some(), "noted at the press");
        if card {
            let mut failed = loading_state(2, PlaybackPhase::Failed, LaunchProgress::default());
            failed.problem = Some(problem(ProblemKind::Media, "the stream gave out"));
            runtime.publish(failed);
            rig.model.hold_pending_card();
            assert!(
                rig.model.loading.launches.card().is_some(),
                "the card is held"
            );
        } else {
            let mut refused = loading_state(2, PlaybackPhase::Rejected, LaunchProgress::default());
            refused.problem = Some(PlayerProblem {
                launch_refusal: Some(LaunchOutcomeKind::NoHostAvailable),
                ..problem(ProblemKind::NoHost, "no host")
            });
            runtime.publish(refused);
            assert!(rig.model.toast_toggle_details(), "the toast is held");
        }
        assert!(rig.model.loading.pressed.is_none(), "card: {card}");
    }
}

/// #106 re-review: a Play pressed while a cancelled session was ending, refused when it is sent,
/// leaves no note of where it was pressed behind.
#[test]
fn a_queued_play_refused_when_sent_leaves_no_origin() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.navigate(Route::Library);
    rig.model
        .activate(&elements::app_launch(uuid::Uuid::from_u128(1)))
        .unwrap();
    cancel_where_pressed(&mut rig, &runtime, 1, true);
    assert!(rig
        .model
        .pad_play(&elements::app_open(uuid::Uuid::from_u128(2))));
    assert!(rig.model.loading.pressed.is_some(), "noted while it waits");
    rig.model.can_play = false;
    runtime.publish(loading_state(
        1,
        PlaybackPhase::Stopped,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    ));
    rig.model.tick();
    assert!(
        rig.model.live.pending.borrow().queued().is_none(),
        "it was sent"
    );
    assert!(rig.model.loading.pressed.is_none());
}

/// The frame's toast now.
fn shown_toast(rig: &mut Rig) -> Option<crate::screens::ToastPanel> {
    let Screen::Frame(frame) = rig.model.screen() else {
        panic!("the frame");
    };
    frame.toast
}

/// A launch refused with `refusal`, published as core answers it.
fn refuse(rig: &mut Rig, runtime: &ScriptedRuntime, refusal: LaunchOutcomeKind, message: &str) {
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    let mut refused = loading_state(2, PlaybackPhase::Rejected, LaunchProgress::default());
    refused.problem = Some(PlayerProblem {
        launch_refusal: Some(refusal),
        ..problem(ProblemKind::NoHost, message)
    });
    runtime.publish(refused);
    rig.model.tick();
}

/// A refused launch is an error toast over the page (the banner does not repeat it). It stays
/// past 4 s, until its close: then it goes, and core's problem with it.
#[test]
fn a_refused_launch_is_a_toast_that_stays_until_dismissed() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    refuse(
        &mut rig,
        &runtime,
        LaunchOutcomeKind::NoHostAvailable,
        "no host",
    );
    let Screen::Frame(frame) = rig.model.screen() else {
        panic!("the frame");
    };
    let toast = frame.toast.expect("a toast");
    assert_eq!(toast.toast.title, "Launch failed");
    assert_eq!(toast.toast.action, Some(ToastAction::TryAgain));
    assert_eq!(
        toast.toast.detail.as_deref(),
        Some("no host"),
        "the server's words"
    );
    assert_eq!(frame.problem, None, "the banner does not repeat it");
    let ids: Vec<String> = elements::elements(&rig.model.screen())
        .into_iter()
        .map(|element| element.id)
        .filter(|id| id.starts_with("toast."))
        .collect();
    assert_eq!(
        ids,
        [
            elements::TOAST_ACTION,
            elements::TOAST_DETAILS,
            elements::TOAST_DISMISS
        ]
    );
    let dismissed = count_dispatched(&runtime, "DismissProblem");
    rig.clock
        .advance(Duration::from_millis(crate::model::loader::TOAST_MS * 3));
    rig.model.tick();
    assert!(shown_toast(&mut rig).is_some(), "an error stays");
    rig.model.activate(elements::TOAST_DETAILS).unwrap();
    assert!(shown_toast(&mut rig).unwrap().details_open);
    rig.model.activate(elements::TOAST_DISMISS).unwrap();
    assert_eq!(shown_toast(&mut rig), None);
    assert_eq!(count_dispatched(&runtime, "DismissProblem"), dismissed + 1);
}

/// Escape (Back, B) dismisses the toast before it moves the frame.
#[test]
fn escape_dismisses_the_toast_first() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    refuse(
        &mut rig,
        &runtime,
        LaunchOutcomeKind::NoHostAvailable,
        "no host",
    );
    let route = rig.model.route();
    assert!(rig.model.go_back(), "Escape took the toast");
    assert_eq!(shown_toast(&mut rig), None);
    assert_eq!(rig.model.route(), route, "and nothing else");
}

/// The toast's Try again launches the same game again, the same way.
#[test]
fn the_toasts_try_again_relaunches_the_same_game() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    refuse(
        &mut rig,
        &runtime,
        LaunchOutcomeKind::NoHostAvailable,
        "no host",
    );
    let before = launches(&runtime);
    rig.model.activate(elements::TOAST_ACTION).unwrap();
    assert_eq!(launches(&runtime), before + 1, "Try again relaunches");
    assert!(
        rig.model.loader_up(),
        "the loader shows the new launch, not the toast"
    );
}

/// Dismissing a toast leaves focus somewhere (Home's Play here), not on nothing.
#[test]
fn dismissing_a_toast_gives_focus_back() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    refuse(
        &mut rig,
        &runtime,
        LaunchOutcomeKind::NoHostAvailable,
        "no host",
    );
    let _ = rig.model.take_focus();
    rig.model.activate(elements::TOAST_DISMISS).unwrap();
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::HOME_HERO_LAUNCH.into()))
    );
}

/// A session already running: the toast's action goes to it (Home, its live card's Play).
#[test]
fn the_quota_toast_goes_to_the_running_session() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    refuse(
        &mut rig,
        &runtime,
        LaunchOutcomeKind::SessionQuotaExceeded,
        "You already have 1 session.",
    );
    let toast = shown_toast(&mut rig).expect("a toast");
    assert_eq!(toast.toast.action, Some(ToastAction::OpenSession));
    let before = launches(&runtime);
    rig.model.activate(elements::TOAST_ACTION).unwrap();
    assert_eq!(launches(&runtime), before, "no launch");
    assert_eq!(rig.model.route(), Route::Home);
    assert_eq!(shown_toast(&mut rig), None);
    // Home shows no live session here (its hero is another game's): Home's destination, never
    // that game's Play.
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(
            elements::nav_item(Route::Home.destination()).into()
        ))
    );
}

/// Go to your session focuses that session's own Resume: the live card the refusal named.
#[test]
fn go_to_your_session_focuses_the_live_sessions_resume() {
    use quasar_client_core::player::{HighlightItem, HighlightReason, HighlightsState};
    let live = uuid::Uuid::from_u128(0x11fe);
    let with_live = || {
        let mut state = home_state(&NAMES);
        state.highlights = HighlightsState::Ready {
            items: vec![HighlightItem {
                app_id: uuid::Uuid::from_u128(2),
                reason: HighlightReason::Live,
                session_id: Some(live),
                session_started_at_unix_ms: None,
                play_seconds: 0,
                last_played_at_unix_ms: None,
            }],
            loaded_at_unix_ms: 1,
        };
        state
    };
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, with_live());
    rig.model.navigate(Route::Library);
    rig.model
        .activate(&elements::app_launch(uuid::Uuid::from_u128(1)))
        .unwrap();
    rig.model.tick();
    let mut refused = with_live();
    refused.session = loading_state(1, PlaybackPhase::Rejected, LaunchProgress::default()).session;
    refused.problem = Some(PlayerProblem {
        launch_refusal: Some(LaunchOutcomeKind::SessionQuotaExceeded),
        session_id: Some(live),
        ..problem(ProblemKind::QuotaExceeded, "You already have 1 session.")
    });
    runtime.publish(refused);
    rig.model.tick();
    let _ = rig.model.take_focus();
    rig.model.activate(elements::TOAST_ACTION).unwrap();
    assert_eq!(rig.model.route(), Route::Home);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::HOME_HERO_LAUNCH.into())),
        "the live card's Resume"
    );
}

/// An info toast with an action (host_not_ready's Try again) stays until used or dismissed; a
/// warning with nothing to press (home_host_unavailable) stays until dismissed; an error toast
/// goes when core's problem is resolved.
#[test]
fn a_refusal_toast_stays_until_used_dismissed_or_resolved() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    refuse(&mut rig, &runtime, LaunchOutcomeKind::HostNotReady, "");
    let toast = shown_toast(&mut rig).expect("a toast");
    assert_eq!(toast.toast.variant, ToastVariant::Info);
    assert_eq!(
        toast.toast.action,
        Some(ToastAction::TryAgain),
        "retryable per the contract"
    );
    rig.clock
        .advance(Duration::from_millis(crate::model::loader::TOAST_MS * 3));
    rig.model.tick();
    assert!(
        shown_toast(&mut rig).is_some(),
        "an action waits for its press"
    );

    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    refuse(
        &mut rig,
        &runtime,
        LaunchOutcomeKind::HomeHostUnavailable,
        "",
    );
    let toast = shown_toast(&mut rig).expect("a toast");
    assert_eq!(toast.toast.action, None);
    assert_eq!(toast.toast.variant, ToastVariant::Warning);
    rig.clock
        .advance(Duration::from_millis(crate::model::loader::TOAST_MS * 3));
    rig.model.tick();
    assert!(
        shown_toast(&mut rig).is_some(),
        "a warning stays until it is dismissed (council round 3)"
    );
    rig.model.activate(elements::TOAST_DISMISS).unwrap();
    rig.model.tick();
    assert_eq!(shown_toast(&mut rig), None, "dismissed by its ×");

    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    refuse(
        &mut rig,
        &runtime,
        LaunchOutcomeKind::NoHostAvailable,
        "no host",
    );
    assert!(shown_toast(&mut rig).is_some());
    let mut resolved = home_state(&NAMES);
    resolved.problem = None;
    runtime.publish(resolved);
    rig.model.tick();
    assert_eq!(shown_toast(&mut rig), None, "resolved: the problem went");
}

/// A session the server failed holds its card with the log tail; Copy details and the log toggle
/// work, and Try again relaunches the same choice.
#[test]
fn a_failed_session_holds_its_card_until_the_person_leaves_it() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Starting,
        LaunchProgress::default(),
    ));
    rig.model.tick();
    let mut failed = loading_state(2, PlaybackPhase::Failed, LaunchProgress::default());
    let tail: Vec<String> = (1..=12).map(|n| format!("line {n}")).collect();
    failed.problem = Some(PlayerProblem {
        server_failure: Some(Box::new(ServerFailure {
            failure_code: Some("app_exited_early".into()),
            app_log_tail: Some(tail.join("\n")),
            state_detail: None,
        })),
        ..problem(
            ProblemKind::Control,
            "The game closed a few seconds after it started (exit code 1).",
        )
    });
    runtime.publish(failed);
    rig.model.tick();
    let Screen::Session(screen) = rig.model.screen() else {
        panic!("the card");
    };
    let card = screen.failure.expect("a failure card");
    assert_eq!(
        card.failure.title,
        "The app exited before producing any video"
    );
    assert_eq!(card.log_lines, 12);
    assert!(!card.details_open, "the Details start closed");
    let ids = |rig: &mut Rig| -> Vec<String> {
        elements::elements(&rig.model.screen())
            .into_iter()
            .map(|element| element.id)
            .collect()
    };
    // Safe to retry: Try again is the primary, Back to game beside it, then Details.
    assert_eq!(
        ids(&mut rig),
        [
            elements::LOADER_FAILURE_RETRY,
            elements::LOADER_FAILURE_BACK,
            elements::LOADER_FAILURE_DETAILS,
        ]
    );
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::LOADER_FAILURE_RETRY.into()))
    );
    rig.model
        .activate(elements::LOADER_FAILURE_DETAILS)
        .unwrap();
    let Screen::Session(screen) = rig.model.screen() else {
        panic!("the card");
    };
    assert!(screen.failure.unwrap().details_open);
    assert_eq!(
        ids(&mut rig).last().map(String::as_str),
        Some(elements::LOADER_FAILURE_COPY),
        "Copy details is in the Details"
    );
    rig.model.activate(elements::LOADER_FAILURE_COPY).unwrap();
    let copied = rig.model.take_clipboard().expect("details copied");
    assert!(copied.contains("line 12"), "{copied}");
    let copy_label = |rig: &mut Rig| match rig.model.screen() {
        Screen::Session(screen) => screen.failure.map(|card| card.copy_label()),
        _ => None,
    };
    assert_eq!(copy_label(&mut rig), Some("Copied"), "the press is seen");
    // The card stays while the frame would otherwise come back.
    rig.model.tick();
    assert!(rig.model.failure_held());
    rig.clock
        .advance(Duration::from_millis(crate::model::loader::COPIED_MS));
    rig.model.tick();
    assert_eq!(copy_label(&mut rig), Some("Copy details"), "and goes back");

    let before = launches(&runtime);
    rig.model.activate(elements::LOADER_FAILURE_RETRY).unwrap();
    assert_eq!(launches(&runtime), before + 1, "Try again relaunches");
    assert!(!rig.model.failure_held());
}

/// Back to game leaves the card for the game's page with Play focused, and core's problem goes.
#[test]
fn back_to_game_from_a_card_focuses_play() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Starting,
        LaunchProgress::default(),
    ));
    rig.model.tick();
    let mut lost = loading_state(2, PlaybackPhase::Failed, LaunchProgress::default());
    lost.problem = Some(problem(ProblemKind::Media, "the stream gave out"));
    runtime.publish(lost);
    rig.model.tick();
    assert!(rig.model.failure_held());
    let dismissed = count_dispatched(&runtime, "DismissProblem");
    rig.clock
        .advance(Duration::from_millis(super::super::lifecycle::CARD_ARM_MS));
    rig.model.activate(elements::LOADER_FAILURE_BACK).unwrap();
    assert_eq!(rig.model.route(), Route::Game(uuid::Uuid::from_u128(2)));
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::GAME_LAUNCH.into()))
    );
    assert_eq!(count_dispatched(&runtime, "DismissProblem"), dismissed + 1);
}

/// The failing publish shows the card at once, before the refresh holds it: no frame (and no
/// banner) in between, and Back to game acts on it.
#[test]
fn a_failure_shows_its_card_before_the_refresh_holds_it() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    runtime.publish(loading_state(2, PlaybackPhase::Playing, all_signals()));
    rig.model.tick();
    let mut lost = loading_state(2, PlaybackPhase::Failed, all_signals());
    lost.problem = Some(problem(ProblemKind::Media, "the stream gave out"));
    runtime.publish(lost);
    // No refresh yet.
    let Screen::Session(screen) = rig.model.screen() else {
        panic!("the card, not the frame");
    };
    assert_eq!(
        screen.failure.unwrap().failure.title,
        "Could not reach the stream"
    );
    assert!(rig.model.failure_held());
    assert!(rig.model.failure_back());
    assert_eq!(rig.model.route(), Route::Game(uuid::Uuid::from_u128(2)));
    rig.model.tick();
    assert!(!rig.model.failure_held(), "held once, and left");
}

/// A launch pressed on its game page, its session published starting: the rig, the runtime.
fn launched(store: &Store) -> (Rig, Rc<ScriptedRuntime>) {
    let (mut rig, runtime) = playing_home_rig(store, home_state(&NAMES));
    rig.model.navigate(Route::Game(uuid::Uuid::from_u128(2)));
    rig.model.activate(elements::GAME_LAUNCH).unwrap();
    rig.model.tick();
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Starting,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    ));
    rig.model.tick();
    (rig, runtime)
}

/// Another session in this one's place behind the loader, on the desktop: a session that was
/// resumed is launched again when its host turns out to be gone, and until a host is found that
/// relaunch has no id. The loader stays over it, so its menu is not on screen on the refresh that
/// sees the change, and the focus is asked onto the picture when the new session's menu shows.
#[test]
fn a_session_in_anothers_place_behind_the_loader_asks_for_its_picture_when_it_shows() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig_on(&store, home_state(&NAMES), Form::Mac);
    let starting = LaunchProgress {
        launch: 1,
        ..LaunchProgress::default()
    };
    rig.model.navigate(Route::Game(uuid::Uuid::from_u128(2)));
    rig.model.activate(elements::GAME_LAUNCH).unwrap();
    rig.model.tick();
    runtime.publish(loading_state(2, PlaybackPhase::Starting, starting.clone()));
    rig.model.tick();
    assert!(loader_on(&rig).is_some(), "the loader is up");
    // Not the bar's Menu button, on any form: nobody opened the new session's menu.
    let rest = elements::SESSION_VIDEO;
    // The relaunch after a stale resume, waiting for a host: the same game, no id yet.
    let mut waiting = loading_state(2, PlaybackPhase::Launching, starting.clone());
    waiting.session.as_mut().expect("a session").id = None;
    runtime.publish(waiting);
    rig.model.tick();
    assert!(loader_on(&rig).is_some(), "the loader stays");
    let _ = rig.model.take_focus();
    // A host is found: the new session, with its own id.
    let mut other = loading_state(2, PlaybackPhase::Starting, starting);
    other.session.as_mut().expect("a session").id = Some(uuid::Uuid::from_u128(0x5e56));
    runtime.publish(other);
    rig.model.tick();
    assert!(
        matches!(rig.model.screen(), Screen::Session(session) if session.loader.is_none()),
        "the new session's menu is on screen"
    );
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(rest.to_owned())),
        "the new session's picture has the focus"
    );
}

/// A sign-out leaves no failure card behind: none drawn, none to go back from.
#[test]
fn a_sign_out_leaves_no_card_behind() {
    let store = Store::new();
    let (mut rig, runtime) = launched(&store);
    let mut lost = loading_state(2, PlaybackPhase::Failed, LaunchProgress::default());
    lost.problem = Some(problem(ProblemKind::HostLost, "host lost"));
    runtime.publish(lost);
    rig.model.tick();
    assert!(rig.model.failure_held());
    rig.model.sign_out();
    assert!(!rig.model.failure_held());
    assert!(!rig.model.failure_back(), "nothing to go back from");
    assert!(
        !matches!(rig.model.screen(), Screen::Session(_)),
        "{:?}",
        rig.model.screen()
    );
}

/// Escape (Cancel) works from the press, before core has published anything: the launch in
/// flight is cancelled and stopped.
#[test]
fn cancel_works_before_the_first_publish() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.navigate(Route::Game(uuid::Uuid::from_u128(2)));
    rig.model.activate(elements::GAME_LAUNCH).unwrap();
    // The loader is on screen at once.
    let Screen::Session(screen) = rig.model.screen() else {
        panic!("the loader from the press");
    };
    assert!(screen.loader.is_some());
    let stops = count_dispatched(&runtime, "Stop");
    assert!(rig.model.cancel_launch());
    assert_eq!(runtime.launch_cancels.get(), 1);
    assert_eq!(count_dispatched(&runtime, "Stop"), stops + 1);
    assert_eq!(rig.model.route(), Route::Game(uuid::Uuid::from_u128(2)));
    assert!(matches!(rig.model.screen(), Screen::Frame(_)));
}

/// The cancelled session ending later does not take the person back to the game page if they
/// have gone elsewhere since, nor take focus.
#[test]
fn a_cancelled_session_ending_later_leaves_the_person_where_they_are() {
    let store = Store::new();
    let (mut rig, runtime) = launched(&store);
    assert!(rig.model.cancel_launch());
    let _ = rig.model.take_focus();
    assert!(rig.model.navigate(Route::Library));
    let _ = rig.model.take_focus();
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Stopped,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    ));
    rig.model.tick();
    assert_eq!(rig.model.route(), Route::Library);
    assert_ne!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::GAME_LAUNCH.into()))
    );
}

/// Play pressed while the cancelled session is still ending is not a silent no-op: the loader
/// shows and the launch goes as soon as the session has gone.
#[test]
fn play_during_a_cancel_waits_for_the_session_to_end() {
    let store = Store::new();
    let (mut rig, runtime) = launched(&store);
    assert!(rig.model.cancel_launch());
    let before = launches(&runtime);
    rig.model.activate(elements::GAME_LAUNCH).unwrap();
    assert_eq!(
        launches(&runtime),
        before,
        "not while the session is ending"
    );
    let Screen::Session(screen) = rig.model.screen() else {
        panic!("the loader for the press");
    };
    assert!(screen.loader.is_some());
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Stopped,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    ));
    rig.model.tick();
    assert_eq!(launches(&runtime), before + 1, "sent once it has gone");
}

/// A controller's B on a card the refresh has not held yet leaves the card (it does not try to
/// cancel a launch).
#[test]
fn b_on_a_card_not_yet_held_goes_back_to_the_game() {
    let store = Store::new();
    let (mut rig, runtime) = launched(&store);
    let mut lost = loading_state(2, PlaybackPhase::Failed, LaunchProgress::default());
    lost.problem = Some(problem(ProblemKind::Media, "the stream gave out"));
    runtime.publish(lost);
    rig.model.ui_input(crate::model::ui_input::UiInput::Back);
    assert!(!rig.model.failure_held());
    assert_eq!(rig.model.route(), Route::Game(uuid::Uuid::from_u128(2)));
}

/// A launch refused right after a cancelled one of the same app ended: its toast shows at once,
/// before a refresh has taken the answer in (the loader from the press does not stay up).
#[test]
fn a_refusal_after_a_cancelled_launch_is_its_toast() {
    let store = Store::new();
    let (mut rig, runtime) = launched(&store);
    assert!(rig.model.cancel_launch());
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Stopped,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    ));
    rig.model.tick();
    rig.model.activate(elements::GAME_LAUNCH).unwrap();
    // Answered before the refresh has even taken the press in (the view ticks every 100 ms).
    let mut refused = loading_state(
        2,
        PlaybackPhase::Rejected,
        LaunchProgress {
            launch: 2,
            ..LaunchProgress::default()
        },
    );
    refused.problem = Some(PlayerProblem {
        launch_refusal: Some(LaunchOutcomeKind::NoHostAvailable),
        ..problem(ProblemKind::NoHost, "no host")
    });
    runtime.publish(refused);
    for _ in 0..2 {
        let Screen::Frame(frame) = rig.model.screen() else {
            panic!("the frame, not {:?}", rig.model.screen());
        };
        assert!(frame.toast.is_some());
        rig.model.tick();
    }
}

/// Core can publish the pressed launch's session before the model's next tick takes the press in:
/// a frame drawn then still shows the press's loader, never the bare stream screen (which the
/// automation driver reads as the handoff).
#[test]
fn a_session_published_before_the_press_is_followed_still_shows_the_loader() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    runtime.publish(loading_state(
        2,
        PlaybackPhase::Starting,
        LaunchProgress::default(),
    ));
    let before = loader_on(&rig);
    assert!(
        before.is_some(),
        "the loader, before the tick that follows the press"
    );
    rig.model.tick();
    let after = loader_on(&rig);
    assert_eq!(before, after, "the same loader: one seed, one start");
}

/// End session stops the session and brings the frame back at the press, before the worker has
/// published the session's end; that end, when it comes, changes nothing more.
#[test]
fn end_session_shows_the_frame_at_the_press() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.navigate(Route::Library);
    rig.model
        .activate(&elements::app_launch(uuid::Uuid::from_u128(1)))
        .unwrap();
    rig.model.tick();
    runtime.publish(loading_state(1, PlaybackPhase::Playing, all_signals()));
    rig.model.tick();
    assert!(matches!(rig.model.screen(), Screen::Session(_)));
    let stops = count_dispatched(&runtime, "Stop");

    assert!(rig.model.end_session());
    assert_eq!(count_dispatched(&runtime, "Stop"), stops + 1, "stopped");
    assert!(
        matches!(rig.model.screen(), Screen::Frame(_)),
        "the frame, before the stop is published"
    );
    assert_eq!(rig.model.route(), Route::Library);

    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert!(matches!(rig.model.screen(), Screen::Frame(_)));
    assert_eq!(rig.model.route(), Route::Library);
}

/// §6, UX-r2 C: captured, the session's title bar hides and the release chord's hint shows at
/// the picture's edge for its first 3 s, then nothing; full screen hides the bar too.
#[test]
fn capture_hides_the_title_bar_and_shows_the_release_hint_for_a_moment() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model
        .activate(&elements::app_launch(uuid::Uuid::from_u128(1)))
        .ok();
    rig.model.tick();
    runtime.publish(loading_state(1, PlaybackPhase::Playing, all_signals()));
    rig.model.tick();
    // Past the handoff's fade (the bar waits for it).
    rig.clock
        .advance(Duration::from_millis(super::super::loading::HANDOFF_MS));
    rig.model.tick();
    let cues = |rig: &Rig| match rig.model.screen() {
        Screen::Session(session) if session.loader.is_none() => session.cues,
        other => panic!("not the playing session: {other:?}"),
    };
    assert!(!cues(&rig).bar_hidden, "released: the bar shows");
    assert!(!cues(&rig).release_hint);

    rig.input.captured.set(true);
    assert!(
        cues(&rig).release_hint && cues(&rig).bar_hidden,
        "from the capture's first frame"
    );
    rig.model.tick();
    rig.clock.advance(Duration::from_millis(
        super::super::session_hud::RELEASE_HINT_MS - 1,
    ));
    assert!(cues(&rig).release_hint, "for 3 s");
    rig.clock.advance(Duration::from_millis(1));
    assert!(rig.model.tick(), "the refresh that ends it redraws");
    assert!(!cues(&rig).release_hint, "then zero chrome");
    assert!(cues(&rig).bar_hidden);

    // Reaching for the chord (⌃⌥⇧ held) brings the hint back for another 3 s.
    rig.input.hint_recall.set(true);
    assert!(rig.model.tick(), "the recall redraws");
    assert!(cues(&rig).release_hint, "the hint is back");
    rig.clock.advance(Duration::from_millis(
        super::super::session_hud::RELEASE_HINT_MS,
    ));
    rig.model.tick();
    assert!(!cues(&rig).release_hint, "and goes again");

    rig.input.captured.set(false);
    rig.model.tick();
    assert!(!cues(&rig).bar_hidden, "released");
    assert!(rig.model.set_window_fullscreen(true));
    assert!(cues(&rig).bar_hidden, "full screen hides the bar");
    assert!(!cues(&rig).release_hint);
}

/// The revision moves when a publish changes the state or the model follows a change, and not for
/// a heartbeat that publishes the same state again (the view draws at once only on a move).
#[test]
fn the_revision_moves_on_a_change_and_not_on_a_same_state_heartbeat() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.tick();
    let before = rig.model.revision();
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert_eq!(rig.model.revision(), before, "the same state again");

    rig.model.navigate(Route::Library);
    rig.model
        .activate(&elements::app_launch(uuid::Uuid::from_u128(1)))
        .unwrap();
    rig.model.tick();
    runtime.publish(loading_state(
        1,
        PlaybackPhase::Launching,
        LaunchProgress::default(),
    ));
    rig.model.tick();
    assert_ne!(rig.model.revision(), before, "a launch on screen");
}

/// U11: Play puts the window in full screen (the setting is on by default) and the display is
/// kept awake once the stream plays; the session leaving the screen takes both back.
#[test]
fn a_launch_goes_full_screen_and_keeps_the_display_awake_while_it_plays() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    let frame = |rig: &mut Rig, fullscreen: bool| {
        rig.model.set_window_fullscreen(fullscreen);
        let in_session = rig.model.screen().is_session();
        rig.model.follow_fullscreen(in_session)
    };
    rig.model.tick();
    assert!(!frame(&mut rig, false), "no session: the window as it is");
    rig.model.navigate(Route::Library);
    rig.model
        .activate(&elements::app_launch(uuid::Uuid::from_u128(1)))
        .unwrap();
    rig.model.tick();
    assert!(frame(&mut rig, false), "Play: full screen with the loader");
    assert!(!rig.model.stream_playing(), "not playing yet");
    runtime.publish(loading_state(1, PlaybackPhase::Playing, all_signals()));
    rig.model.tick();
    assert!(
        rig.model.stream_playing(),
        "playing: the display stays awake"
    );
    assert!(!frame(&mut rig, true));
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert!(!rig.model.stream_playing());
    assert!(
        frame(&mut rig, true),
        "the session left the screen: back to the window"
    );
    assert!(!frame(&mut rig, false));
}

/// The web client's `holdAudio`: Play holds the host's sound (Steam's startup sound under the
/// loader is not heard), it stays held through every step, and the handoff to the picture lets it
/// play. Said to core once per change.
#[test]
fn the_stream_is_silent_under_the_loader_and_heard_from_the_handoff() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.navigate(Route::Library);
    let holds = |runtime: &ScriptedRuntime, held: bool| {
        count_dispatched(runtime, &format!("HoldStreamAudio {{ held: {held} }}"))
    };
    rig.model
        .activate(&elements::app_launch(uuid::Uuid::from_u128(1)))
        .unwrap();
    assert_eq!(
        holds(&runtime, true),
        1,
        "held at the press, before any attach"
    );
    for (phase, progress) in [
        (PlaybackPhase::Launching, LaunchProgress::default()),
        (
            PlaybackPhase::Signaling,
            LaunchProgress {
                signaling_open: true,
                host_assigned: true,
                server_running: true,
                ..LaunchProgress::default()
            },
        ),
        (
            PlaybackPhase::WaitingForFirstFrame,
            LaunchProgress {
                app_booting: true,
                app_presented: false,
                ..all_signals()
            },
        ),
    ] {
        runtime.publish(loading_state(1, phase, progress));
        rig.model.tick();
        assert!(rig.model.loader_up());
        assert_eq!(holds(&runtime, false), 0, "still covered: {phase:?}");
    }
    assert_eq!(holds(&runtime, true), 1, "said once");

    runtime.publish(loading_state(1, PlaybackPhase::Playing, all_signals()));
    rig.model.tick();
    assert!(!rig.model.loader_up());
    assert_eq!(holds(&runtime, false), 1, "the handoff lets it play");
    rig.model.tick();
    assert_eq!(holds(&runtime, false), 1, "once");
}

/// #73: ⌘Return on a library tile while the session before it is still stopping. The press waits
/// behind it under its loader while core still reports the earlier session (`Playing`): what the
/// screen shows is the press's loader, so End session there would be its Cancel. Once the earlier
/// session has gone the press launches its own game, and ending that session goes back to the
/// library, never to the game's page.
#[test]
fn a_tile_play_queued_behind_a_stopping_session_ends_back_on_the_library() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.navigate(Route::Library);
    let session = |app: u128, launch: u64, phase: PlaybackPhase| {
        let progress = match phase {
            PlaybackPhase::Starting => LaunchProgress::default(),
            _ => all_signals(),
        };
        let mut state = loading_state(app, phase, progress);
        let session = state.session.as_mut().expect("a session");
        session.id = Some(uuid::Uuid::from_u128(0x5e55_0000 + app));
        session.progress.launch = launch;
        state
    };
    let tile = |app: u128| elements::app_launch(uuid::Uuid::from_u128(app));
    // The first tile plays, then its session is ended (the frame comes back at the press).
    rig.model.activate(&tile(1)).unwrap();
    rig.model.tick();
    runtime.publish(session(1, 1, PlaybackPhase::Starting));
    rig.model.tick();
    runtime.publish(session(1, 1, PlaybackPhase::Playing));
    rig.model.tick();
    assert!(!rig.model.loader_up());
    assert!(rig.model.end_session());
    assert_eq!(rig.model.screen().kind(), "library");

    // ⌘Return on the second tile before the first session's stop has landed: it waits.
    let before = launches(&runtime);
    rig.model.activate(&tile(2)).unwrap();
    rig.model.tick();
    assert_eq!(
        launches(&runtime),
        before,
        "not while the session is ending"
    );
    assert!(loader_on(&rig).is_some(), "the press's loader");
    assert_eq!(
        runtime
            .snapshot()
            .state
            .session
            .as_ref()
            .map(|session| session.phase),
        Some(PlaybackPhase::Playing),
        "core still reports the earlier session meanwhile"
    );

    // The first session has gone: the press launches the second tile's game.
    runtime.publish(session(1, 1, PlaybackPhase::Stopped));
    rig.model.tick();
    assert_eq!(launches(&runtime), before + 1, "sent once it has gone");
    runtime.publish(session(2, 2, PlaybackPhase::Starting));
    rig.model.tick();
    assert!(loader_on(&rig).is_some());
    runtime.publish(session(2, 2, PlaybackPhase::Playing));
    rig.model.tick();
    assert!(loader_on(&rig).is_none(), "revealed");

    // End session (the pilot's act: no loader to cancel any more), and the library again.
    assert!(!rig.model.cancel_launch());
    assert!(rig.model.end_session());
    runtime.publish(session(2, 2, PlaybackPhase::Stopped));
    rig.model.tick();
    assert_eq!(rig.model.route(), Route::Library);
    assert_eq!(rig.model.screen().kind(), "library");
}

/// #73 and #106 review: the first library tile played and ended, then X on another tile before
/// the first session's stop has landed: the press waits. Cancelled while it waits, and cancelled
/// right after it is sent, it comes back on the library with focus on the tile X was pressed on.
#[test]
fn a_queued_tile_play_cancelled_returns_to_its_tile() {
    for sent in [false, true] {
        let store = Store::new();
        let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
        rig.model.navigate(Route::Library);
        let session = |app: u128, launch: u64, phase: PlaybackPhase| {
            let progress = match phase {
                PlaybackPhase::Starting => LaunchProgress::default(),
                _ => all_signals(),
            };
            let mut state = loading_state(app, phase, progress);
            let session = state.session.as_mut().expect("a session");
            session.id = Some(uuid::Uuid::from_u128(0x5e55_0000 + app));
            session.progress.launch = launch;
            state
        };
        rig.model
            .activate(&elements::app_launch(uuid::Uuid::from_u128(1)))
            .unwrap();
        rig.model.tick();
        runtime.publish(session(1, 1, PlaybackPhase::Starting));
        rig.model.tick();
        runtime.publish(session(1, 1, PlaybackPhase::Playing));
        rig.model.tick();
        assert!(rig.model.end_session());

        // X on the second tile (focus there by Tab) while the first session is still ending.
        let before = launches(&runtime);
        let tile = elements::app_open(uuid::Uuid::from_u128(2));
        assert!(rig.model.pad_play(&tile));
        rig.model.tick();
        assert_eq!(launches(&runtime), before, "it waits");
        assert!(loader_on(&rig).is_some(), "the press's loader");
        if sent {
            runtime.publish(session(1, 1, PlaybackPhase::Stopped));
            rig.model.tick();
            assert_eq!(launches(&runtime), before + 1, "sent once it has gone");
            assert!(loader_on(&rig).is_some(), "the press's loader");
        }
        // The library remembers another tile now: only the press's own note brings focus back
        // to the tile X was pressed on.
        rig.model
            .reveal(&elements::app_open(uuid::Uuid::from_u128(3)));
        let _ = rig.model.take_focus();
        assert!(rig.model.cancel_launch(), "sent: {sent}");
        assert_eq!(rig.model.route(), Route::Library, "sent: {sent}");
        assert_eq!(
            rig.model.take_focus(),
            Some(FocusTarget::Element(tile.clone())),
            "sent: {sent}"
        );
        assert_eq!(rig.model.screen().kind(), "library", "sent: {sent}");
    }
}

/// How often the shell was told of a sign-out ([`AppModel::on_sign_out`]).
fn sign_outs_told(rig: &mut Rig) -> Rc<Cell<u32>> {
    let told = Rc::new(Cell::new(0));
    let seen = Rc::clone(&told);
    rig.model.on_sign_out(move |_| seen.set(seen.get() + 1));
    told
}

/// A stream on screen, from a tile's Play.
fn streaming(store: &Store) -> (Rig, Rc<ScriptedRuntime>) {
    let (mut rig, runtime) = playing_home_rig(store, home_state(&NAMES));
    rig.model.navigate(Route::Library);
    rig.model
        .activate(&elements::app_launch(uuid::Uuid::from_u128(1)))
        .unwrap();
    rig.model.tick();
    runtime.publish(loading_state(1, PlaybackPhase::Playing, all_signals()));
    rig.model.tick();
    assert!(matches!(rig.model.screen(), Screen::Session(_)));
    (rig, runtime)
}

/// The shell is told of a sign-out at the press, before anything of it is published, and not
/// while a stream is on screen, where core refuses the sign-out.
#[test]
fn a_sign_out_is_told_at_the_press_and_not_while_a_stream_is_on_screen() {
    // Nothing plays.
    let store = Store::new();
    let (mut rig, _runtime) = playing_home_rig(&store, home_state(&NAMES));
    let told = sign_outs_told(&mut rig);
    rig.model.sign_out();
    assert_eq!(told.get(), 1, "at the press");

    // A stream on screen.
    let store = Store::new();
    let (mut rig, _runtime) = streaming(&store);
    let told = sign_outs_told(&mut rig);
    rig.model.sign_out();
    assert_eq!(told.get(), 0, "a stream on screen");
}

/// End session, then Sign out: the session is off the screen at the press of End session, while
/// the worker still winds it down and its end is not published. The sign-out is told at its own
/// press, and does not wait for that.
#[test]
fn a_sign_out_after_end_session_is_told_at_the_press() {
    let store = Store::new();
    let (mut rig, _runtime) = streaming(&store);
    let told = sign_outs_told(&mut rig);
    assert!(rig.model.end_session());
    assert!(matches!(rig.model.screen(), Screen::Frame(_)));
    assert_eq!(told.get(), 0, "End session is no sign-out");
    rig.model.sign_out();
    assert_eq!(
        told.get(),
        1,
        "the session's end is not published yet, and the sign-out is told all the same"
    );
}

/// End session, then Sign out, with a server that is slow to answer: the session is still
/// published while the worker lets it go and signs out. It stays off the screen all that time,
/// and once it has gone, nothing is kept off the screen for the next session.
#[test]
fn a_session_ended_before_a_sign_out_stays_off_the_screen_until_it_is_gone() {
    let store = Store::new();
    let (mut rig, runtime) = streaming(&store);
    assert!(rig.model.end_session());
    rig.model.sign_out();
    rig.model.tick();
    assert!(
        !matches!(rig.model.screen(), Screen::Session(_)),
        "the ended session came back while it is being let go"
    );
    // Still published, a heartbeat later.
    runtime.publish(loading_state(1, PlaybackPhase::Stopping, all_signals()));
    rig.model.tick();
    assert!(!matches!(rig.model.screen(), Screen::Session(_)));
    // The worker has let it go.
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert!(!matches!(rig.model.screen(), Screen::Session(_)));
    // The same app plays again later: nothing of the old mark hides it.
    runtime.publish(loading_state(1, PlaybackPhase::Playing, all_signals()));
    rig.model.tick();
    assert!(
        matches!(rig.model.screen(), Screen::Session(_)),
        "an old mark hid the next session"
    );
}

/// A sign-out with a stream on screen is refused by core, and hides nothing: the stream stays
/// on the screen.
#[test]
fn a_refused_sign_out_keeps_the_stream_on_the_screen() {
    let store = Store::new();
    let (mut rig, _runtime) = streaming(&store);
    rig.model.sign_out();
    rig.model.tick();
    assert!(matches!(rig.model.screen(), Screen::Session(_)));
}

/// Nobody is signed in, and core says why something of the last sign-in went wrong.
fn signed_out_with(problem: PlayerProblem) -> PlayerState {
    let mut state = home_state(&NAMES);
    state.authentication = AuthenticationState::SignedOut;
    state.problem = Some(problem);
    state
}

/// End session, then Sign out, and the server does not answer the release or the revoke: the
/// session is still published for a while, then core is signed out with a problem. The session
/// is not taken up again meanwhile, so its end is no card: a sign-out leaves no card for
/// the next sign-in.
#[test]
fn a_session_let_go_at_a_sign_out_leaves_no_card_for_the_next_sign_in() {
    let store = Store::new();
    let (mut rig, runtime) = streaming(&store);
    assert!(rig.model.end_session());
    rig.model.sign_out();
    // Still published, a few refreshes long: followed as the launch the person ended, and not
    // taken up again as a session found running.
    for _ in 0..3 {
        rig.model.tick();
        assert!(
            rig.model
                .loading
                .launches
                .following()
                .is_some_and(|following| following.is_cancelled()),
            "the session that is being let go was taken up again"
        );
    }
    runtime.publish(loading_state(1, PlaybackPhase::Stopping, all_signals()));
    rig.model.tick();
    // The worker is done: signed out, and the server never confirmed.
    runtime.publish(signed_out_with(problem(
        ProblemKind::Control,
        "the server did not answer",
    )));
    rig.model.tick();
    assert!(!rig.model.failure_held(), "signed out");
    // The next sign-in.
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert!(
        !rig.model.failure_held(),
        "a sign-out leaves no card for the next sign-in"
    );
}

/// Whatever was followed when core is signed out ends with that sign-in: a session that was
/// still on the screen at the sign-out and ended with it leaves no card for the next sign-in
/// either.
#[test]
fn a_session_that_ends_with_the_sign_out_leaves_no_card_for_the_next_sign_in() {
    let store = Store::new();
    let (mut rig, runtime) = streaming(&store);
    // The host has ended it; it is still on the screen.
    runtime.publish(loading_state(1, PlaybackPhase::Stopping, all_signals()));
    rig.model.tick();
    rig.model.sign_out();
    rig.model.tick();
    runtime.publish(signed_out_with(problem(
        ProblemKind::Control,
        "the server did not answer",
    )));
    rig.model.tick();
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert!(
        !rig.model.failure_held(),
        "a sign-out leaves no card for the next sign-in"
    );
}

/// The same for a launch that failed by itself: its card is on screen, the person signs out, and
/// what core still publishes of that launch brings no card back, then or after the next sign-in.
#[test]
fn a_failed_launch_leaves_no_card_for_the_next_sign_in() {
    let store = Store::new();
    let (mut rig, runtime) = launched(&store);
    let mut lost = loading_state(2, PlaybackPhase::Failed, LaunchProgress::default());
    lost.problem = Some(problem(ProblemKind::HostLost, "host lost"));
    runtime.publish(lost.clone());
    rig.model.tick();
    assert!(rig.model.failure_held());
    rig.model.sign_out();
    // The worker has not got to the sign-out yet: the failed launch is still published.
    rig.model.tick();
    assert!(!rig.model.failure_held(), "the card came back");
    // Signed out, the problem still standing.
    runtime.publish(signed_out_with(problem(ProblemKind::HostLost, "host lost")));
    rig.model.tick();
    // The next sign-in.
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert!(!rig.model.failure_held());
}

/// Cancel and Sign out, both pressed before the worker has published anything of the launch.
/// The server had made the session meanwhile, and its release fails: the session is published
/// for a while, and is not shown. The same game played after the next sign-in is shown.
#[test]
fn a_launch_cancelled_before_it_is_published_stays_off_the_screen_through_a_sign_out() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.navigate(Route::Library);
    rig.model
        .activate(&elements::app_launch(uuid::Uuid::from_u128(1)))
        .unwrap();
    assert!(rig.model.cancel_launch());
    rig.model.sign_out();
    // The session the server made, being let go.
    runtime.publish(loading_state(
        1,
        PlaybackPhase::Stopping,
        LaunchProgress {
            launch: 1,
            ..LaunchProgress::default()
        },
    ));
    for _ in 0..3 {
        rig.model.tick();
        assert!(
            !matches!(rig.model.screen(), Screen::Session(_)),
            "the cancelled launch's session was shown"
        );
    }
    // The release failed; core is signed out, and says so.
    runtime.publish(signed_out_with(problem(
        ProblemKind::Control,
        "the server did not answer",
    )));
    rig.model.tick();
    assert!(
        rig.model.loading.launches.following().is_none(),
        "nothing is followed once nobody is signed in"
    );
    // The next sign-in, and the same game is played.
    runtime.publish(home_state(&NAMES));
    rig.model.tick();
    assert!(!rig.model.failure_held(), "a sign-out leaves no card");
    rig.model.navigate(Route::Library);
    rig.model
        .activate(&elements::app_launch(uuid::Uuid::from_u128(1)))
        .unwrap();
    rig.model.tick();
    runtime.publish(loading_state(1, PlaybackPhase::Playing, all_signals()));
    rig.model.tick();
    assert!(
        matches!(rig.model.screen(), Screen::Session(_)),
        "the next launch of the same game is not shown"
    );
    assert!(
        rig.model
            .loading
            .launches
            .following()
            .is_some_and(|following| !following.is_cancelled()),
        "the new launch inherited the cancel"
    );
}

/// The next sign-in comes before any refresh has seen the player signed out: the launch that
/// was winding down at the sign-out is gone at that press, whatever was or was not seen in
/// between.
#[test]
fn a_launch_winding_down_at_a_sign_out_is_gone_at_the_next_sign_in_with_no_refresh_between() {
    let store = Store::new();
    let (mut rig, _runtime) = streaming(&store);
    assert!(rig.model.end_session());
    rig.model.sign_out();
    assert!(
        rig.model
            .loading
            .launches
            .following()
            .is_some_and(|following| following.is_cancelled()),
        "kept over the sign-out"
    );
    // No tick: the next sign-in is typed and sent.
    rig.model.email_changed("other@example.com");
    rig.model.password_changed("made-up-password");
    rig.model.sign_in();
    assert!(
        rig.model.loading.launches.following().is_none(),
        "no launch is followed over the next sign-in"
    );
}

/// Only a launch that is winding down is kept over a sign-out. One that is under way and was
/// not cancelled is not followed from the press on, before any refresh.
#[test]
fn a_launch_under_way_at_a_sign_out_is_not_followed_from_the_press_on() {
    let store = Store::new();
    let (mut rig, _runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.navigate(Route::Library);
    rig.model
        .activate(&elements::app_launch(uuid::Uuid::from_u128(1)))
        .unwrap();
    rig.model.tick();
    assert!(
        rig.model
            .loading
            .launches
            .following()
            .is_some_and(|following| !following.is_cancelled()),
        "the case: a launch under way"
    );
    rig.model.sign_out();
    assert!(
        rig.model.loading.launches.following().is_none(),
        "only a launch that is winding down is kept over a sign-out"
    );
}

/// What is followed is let go by a sign-out that was pressed, and by nothing else. A sign-in
/// that the server ends is no such press: a failed launch's card is still held at the refresh
/// that sees nobody signed in, as it was before, until the next sign-in.
#[test]
fn a_sign_in_the_server_ends_lets_go_of_nothing_until_the_next_sign_in() {
    let store = Store::new();
    let (mut rig, runtime) = launched(&store);
    let mut lost = loading_state(2, PlaybackPhase::Failed, LaunchProgress::default());
    lost.problem = Some(problem(ProblemKind::HostLost, "host lost"));
    runtime.publish(lost);
    rig.model.tick();
    assert!(rig.model.failure_held());
    // No press of Sign out: the server ended the sign-in.
    runtime.publish(signed_out_with(problem(ProblemKind::HostLost, "host lost")));
    rig.model.tick();
    assert!(
        rig.model.loading.launches.card().is_some(),
        "no sign-out was pressed"
    );
    rig.model.email_changed("other@example.com");
    rig.model.password_changed("made-up-password");
    rig.model.sign_in();
    assert!(
        rig.model.loading.launches.card().is_none(),
        "the next sign-in starts with no card"
    );
}

/// An Escape that no control used cancels the launch on the loader, before and after core's first
/// publish for it, and comes back to the page it was pressed on.
#[test]
fn an_unclaimed_escape_cancels_the_launch_on_the_loader() {
    for published in [false, true] {
        let store = Store::new();
        let (mut rig, runtime) = if published {
            launched(&store)
        } else {
            let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
            rig.model.navigate(Route::Game(uuid::Uuid::from_u128(2)));
            rig.model.activate(elements::GAME_LAUNCH).unwrap();
            (rig, runtime)
        };
        assert!(loader_on(&rig).is_some(), "published: {published}");
        assert!(rig.model.unclaimed_escape(), "published: {published}");
        assert_eq!(runtime.launch_cancels.get(), 1, "published: {published}");
        assert!(matches!(rig.model.screen(), Screen::Frame(_)));
        assert_eq!(
            rig.model.route(),
            Route::Game(uuid::Uuid::from_u128(2)),
            "one step: the page stays"
        );
        assert!(!rig.model.pad_focus_visible(), "no controller, no ring");
    }
}

/// On a failure card it is Back to game, once the card takes a press: an Escape meant for the game
/// does not dismiss the card that has just replaced it.
#[test]
fn an_unclaimed_escape_goes_back_from_a_failure_card_once_it_is_armed() {
    use crate::model::lifecycle::CARD_ARM_MS;
    let store = Store::new();
    let (mut rig, runtime) = launched(&store);
    let mut failed = loading_state(2, PlaybackPhase::Failed, LaunchProgress::default());
    failed.problem = Some(problem(ProblemKind::Media, "the stream gave out"));
    runtime.publish(failed);
    rig.model.tick();
    assert!(rig.model.failure_held());
    assert!(!rig.model.unclaimed_escape(), "too soon");
    assert!(rig.model.failure_held(), "the card stays");
    rig.clock.advance(Duration::from_millis(CARD_ARM_MS));
    assert!(rig.model.unclaimed_escape());
    rig.model.tick();
    assert!(!rig.model.failure_held());
    assert_eq!(rig.model.route(), Route::Game(uuid::Uuid::from_u128(2)));
}

/// In a session it does nothing, with the HUD at rest or open: the game keeps running and the HUD
/// keeps its level. What Escape means there is the game's or the host's.
#[test]
fn an_unclaimed_escape_does_nothing_in_a_session() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    rig.model.activate(elements::HOME_HERO_LAUNCH).unwrap();
    rig.model.tick();
    for (phase, progress) in [
        (PlaybackPhase::Launching, LaunchProgress::default()),
        (PlaybackPhase::Playing, all_signals()),
    ] {
        runtime.publish(loading_state(2, phase, progress));
        rig.model.tick();
    }
    let hud = |rig: &Rig| match rig.model.screen() {
        Screen::Session(session) => session.hud.map(|hud| hud.level),
        other => panic!("not the session: {other:?}"),
    };
    let stops = count_dispatched(&runtime, "Stop");
    let at_rest = hud(&rig).expect("the loader handed off");
    // During the handoff's fade, and after it.
    assert!(!rig.model.unclaimed_escape());
    rig.clock
        .advance(Duration::from_millis(super::super::loading::HANDOFF_MS));
    rig.model.tick();
    assert!(!rig.model.unclaimed_escape());
    assert_eq!(hud(&rig), Some(at_rest));

    rig.model.hud_summon().unwrap();
    let open = hud(&rig);
    assert_ne!(open, Some(at_rest));
    assert!(!rig.model.unclaimed_escape());
    assert_eq!(hud(&rig), open, "the HUD is not this rule's to close");
    assert_eq!(count_dispatched(&runtime, "Stop"), stops);
    assert_eq!(runtime.launch_cancels.get(), 0);
}
