//! The controller's X, Y and Menu / Start, and the add-server and sign-in forms driven by a pad
//! (UX-early item 8). The mapper's edges are `ui_input`'s own tests; these drive the model.

use super::*;
use crate::elements;
use crate::model::nav::Route;
use crate::model::spatial::Direction;
use crate::model::ui_input::UiInput;
use crate::model::{FocusTarget, UiCommand};

const NAMES: [&str; 3] = ["Rally Forever", "Orbital Garden", "Night Train"];

fn favourites_sent(runtime: &ScriptedRuntime) -> usize {
    runtime
        .player
        .borrow()
        .dispatched
        .iter()
        .filter(|action| action.contains("SetFavourite"))
        .count()
}

/// X plays the focused tile (as its Play does), Menu / Start toggles its heart; on nothing that is
/// not a game they do nothing.
#[test]
fn x_plays_and_menu_hearts_the_focused_tile() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    assert!(rig.model.navigate(Route::Library));
    let tile = elements::app_open(uuid::Uuid::from_u128(2));

    // The mapper's X and Menu are commands for the view, which names the focused element.
    rig.model.ui_input(UiInput::Play);
    rig.model.ui_input(UiInput::GameActions);
    assert_eq!(
        rig.model.take_ui_commands(),
        [UiCommand::Play, UiCommand::GameActions]
    );

    // Not on anything that is not a game: the strip, the search box, the index.
    for id in [
        elements::NAV_HOME,
        elements::FRAME_SEARCH,
        elements::LIBRARY_SEARCH,
        "library.index.A",
        "nope",
    ] {
        assert!(!rig.model.pad_play(id), "{id}");
        assert!(!rig.model.pad_game_actions(id), "{id}");
    }
    assert_eq!(launches(&runtime), 0);
    assert_eq!(favourites_sent(&runtime), 0);

    // Menu / Start: the heart, on the tile (and again to undo it).
    assert!(!favourite_of(&rig, 2));
    assert!(rig.model.pad_game_actions(&tile));
    assert!(favourite_of(&rig, 2), "the heart moved");
    assert!(rig.model.pad_game_actions(&tile));
    assert!(!favourite_of(&rig, 2), "and back");

    // X: Play, as the tile's Play does (the server's own pick).
    assert!(rig.model.pad_play(&tile));
    assert_eq!(launches(&runtime), 1);
    // A second X while the launch is out is refused by the launch guard, not sent twice.
    assert!(!rig.model.pad_play(&tile));
    assert_eq!(launches(&runtime), 1);
}

/// On a game page X plays the page's game, whatever of the page has focus; Menu / Start is its
/// heart.
#[test]
fn x_on_the_game_page_plays_the_page_and_menu_hearts_it() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    assert!(rig.model.navigate(Route::Game(uuid::Uuid::from_u128(3))));
    assert!(rig.model.pad_game_actions(elements::GAME_FAVOURITE));
    rig.worker(0);
    assert_eq!(favourites_sent(&runtime), 1, "the page's heart");
    assert!(rig.model.pad_play(elements::GAME_SETTINGS_CHANGE));
    assert_eq!(launches(&runtime), 1);
}

/// Home's hero (and so its tiles) are games too.
#[test]
fn x_and_menu_work_on_home() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    assert!(rig.model.pad_game_actions(elements::HOME_HERO_OPEN));
    rig.worker(0);
    assert_eq!(favourites_sent(&runtime), 1);
    assert!(rig.model.pad_play(elements::HOME_HERO_LAUNCH));
    assert_eq!(launches(&runtime), 1);
}

/// A build that cannot play offers no Play to press, so X does nothing there.
#[test]
fn x_does_nothing_on_a_build_that_cannot_play() {
    let (mut rig, library) = library_on(false, Decoders::Nothing);
    assert!(!library.can_launch);
    let tile = elements::app_open(uuid::Uuid::from_u128(7));
    assert!(!rig.model.pad_play(&tile));
    assert_eq!(launches(&rig.runtime(0)), 0);
}

/// Y goes to Search: the palette opens (once) with the on-screen keyboard on its field (a pad
/// has no keys to type with); Y is the keyboard's Done; then X, Y and Menu mean nothing inside it.
#[test]
fn y_opens_search_and_the_other_buttons_do_nothing_in_the_palette() {
    let store = Store::new();
    let (mut rig, _) = library_rig(&store, &NAMES);
    rig.model.ui_input(UiInput::FocusSearch);
    assert!(rig.model.palette_open());
    assert_eq!(
        rig.model.route(),
        Route::Library,
        "the palette, not a route"
    );
    assert_eq!(rig.model.take_focus(), Some(FocusTarget::Dialog));
    assert_eq!(
        rig.model.keyboard_view().map(|view| view.field),
        Some(elements::PALETTE_SEARCH.to_owned())
    );
    rig.model.palette_query_changed("ral");
    // Done: the keyboard closes on the results.
    rig.model.ui_input(UiInput::FocusSearch);
    assert!(!rig.model.keyboard_open());
    for input in [UiInput::FocusSearch, UiInput::Play, UiInput::GameActions] {
        rig.model.ui_input(input);
    }
    assert!(rig.model.palette_open());
    match rig.screen() {
        Screen::Frame(frame) => assert_eq!(frame.palette.expect("open").query, "ral"),
        other => panic!("{other:?}"),
    }
    assert!(!rig.model.has_ui_commands());
}

/// The add-server form with a pad: Up and Left go to the previous control, Down and Right to the
/// next (the view walks the form's column), A activates; X, Y, Menu and the bumpers mean nothing.
#[test]
fn a_controller_walks_the_add_server_form() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    assert!(matches!(rig.screen(), Screen::AddServer(_)));
    for (input, command) in [
        (Direction::Up, Direction::Up),
        (Direction::Left, Direction::Up),
        (Direction::Down, Direction::Down),
        (Direction::Right, Direction::Down),
    ] {
        rig.model.ui_input(UiInput::Move(input));
        assert_eq!(rig.model.take_ui_commands(), [UiCommand::Move(command)]);
    }
    rig.model.ui_input(UiInput::Activate);
    assert_eq!(rig.model.take_ui_commands(), [UiCommand::Activate]);
    assert!(rig.model.pad_focus_visible(), "the ring shows");
    for input in [
        UiInput::Play,
        UiInput::FocusSearch,
        UiInput::GameActions,
        UiInput::NextSection,
        UiInput::PreviousSection,
    ] {
        rig.model.ui_input(input);
    }
    assert!(!rig.model.has_ui_commands());
    assert!(!rig.model.palette_open());

    // The column the view walks: the field, then Continue.
    let map = elements::focus_map(&rig.screen());
    let ids: Vec<&str> = map.spots.iter().map(|spot| spot.id.as_str()).collect();
    assert_eq!(
        ids,
        [elements::ADD_SERVER_ADDRESS, elements::ADD_SERVER_SUBMIT]
    );
    assert_eq!(
        map.step(Some(elements::ADD_SERVER_ADDRESS), Direction::Down),
        Some(elements::ADD_SERVER_SUBMIT)
    );
    assert_eq!(
        map.step(Some(elements::ADD_SERVER_SUBMIT), Direction::Up),
        Some(elements::ADD_SERVER_ADDRESS)
    );

    // A on the field puts the cursor in it (typing goes on as before); on Continue it submits.
    rig.model.activate(elements::ADD_SERVER_ADDRESS).unwrap();
    assert_eq!(rig.model.take_focus(), Some(FocusTarget::Address));
    rig.model.address_changed(A);
    rig.model.activate(elements::ADD_SERVER_SUBMIT).unwrap();
    assert!(
        !matches!(
            rig.screen(),
            Screen::AddServer(crate::screens::AddServer {
                step: AddStep::Entry { .. },
                ..
            })
        ),
        "Continue ran: {:?}",
        rig.screen()
    );
}

/// A on the sign-in form puts the cursor in a field, ticks Remember, presses the buttons; typing
/// still works; B is Change server (back to the saved servers); on the address form B is Saved
/// servers when there are some, nothing when there are none.
#[test]
fn a_controller_drives_the_sign_in_form_and_b_goes_back() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    assert!(matches!(rig.screen(), Screen::SignIn(_)));

    let ids_of = |rig: &Rig| -> Vec<String> {
        elements::focus_map(&rig.screen())
            .spots
            .into_iter()
            .map(|spot| spot.id)
            .collect()
    };
    assert_eq!(
        ids_of(&rig),
        [
            elements::SIGN_IN_EMAIL,
            elements::SIGN_IN_PASSWORD,
            elements::SIGN_IN_REMEMBER,
            elements::SIGN_IN_SUBMIT,
            elements::SIGN_IN_CHANGE_SERVER,
        ]
    );

    rig.model.activate(elements::SIGN_IN_EMAIL).unwrap();
    assert_eq!(rig.model.take_focus(), Some(FocusTarget::Email));
    rig.model.activate(elements::SIGN_IN_PASSWORD).unwrap();
    assert_eq!(rig.model.take_focus(), Some(FocusTarget::Password));
    let remembered = |rig: &Rig| match rig.screen() {
        Screen::SignIn(sign_in) => sign_in.remember_password,
        other => panic!("not the sign-in: {other:?}"),
    };
    assert!(!remembered(&rig));
    rig.model.activate(elements::SIGN_IN_REMEMBER).unwrap();
    assert!(remembered(&rig), "A ticks the box");
    rig.model.activate(elements::SIGN_IN_REMEMBER).unwrap();
    assert!(!remembered(&rig), "and unticks it");

    // Typing carries on as before, and Sign in then takes a press.
    rig.model.email_changed("alex@example.com");
    rig.model.password_changed("correct horse");
    assert!(!rig.model.password.is_empty());
    rig.model.activate(elements::SIGN_IN_SUBMIT).unwrap();
    // The press handed the credentials over (the model lets go of the password).
    assert!(rig.model.password.is_empty(), "the press signed in");

    // B on the sign-in: Change server (this server is not saved until a sign-in succeeds, so
    // it is the address form again).
    let mut rig = Rig::new(&Store::new(), TableReviewer::default().offering(A, 1));
    rig.add(A);
    rig.model.ui_input(UiInput::Back);
    assert!(
        matches!(rig.screen(), Screen::AddServer(_)),
        "{:?}",
        rig.screen()
    );
    // With none saved the address form has nowhere to go back to.
    rig.model.ui_input(UiInput::Back);
    assert!(matches!(rig.screen(), Screen::AddServer(_)));

    // With a server saved, B on the address form is Saved servers, and on a sign-in of a saved
    // server it is Change server: the list.
    let saved = Store::new();
    saved.save(
        "http://192.0.2.10:8080",
        StoredTrust {
            leaf_sha256: None,
            lan_http_acknowledged: true,
        },
    );
    let mut rig = Rig::new(&saved, TableReviewer::default());
    rig.model.change_server();
    assert!(
        matches!(rig.screen(), Screen::Servers(_)),
        "{:?}",
        rig.screen()
    );
    rig.model.add_server();
    assert!(matches!(
        rig.screen(),
        Screen::AddServer(crate::screens::AddServer {
            has_saved_servers: true,
            ..
        })
    ));
    rig.model.ui_input(UiInput::Back);
    assert!(matches!(rig.screen(), Screen::Servers(_)));
}

/// B on the certificate dialog is its Back, and its two buttons are the form's focus column.
#[test]
fn b_backs_out_of_the_certificate_dialog() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.type_address(A);
    rig.background();
    let review = |rig: &Rig| {
        matches!(
            rig.screen(),
            Screen::AddServer(crate::screens::AddServer {
                step: AddStep::Review(_),
                ..
            })
        )
    };
    assert!(review(&rig), "{:?}", rig.screen());
    let ids: Vec<String> = elements::focus_map(&rig.screen())
        .spots
        .into_iter()
        .map(|spot| spot.id)
        .collect();
    assert_eq!(
        ids,
        [elements::CERTIFICATE_TRUST, elements::CERTIFICATE_BACK]
    );
    rig.model.ui_input(UiInput::Back);
    assert!(!review(&rig), "back to the address");
}

/// The saved servers list and its remove confirmation: the d-pad walks the buttons, A presses,
/// B backs out of the confirmation (which opens on Cancel).
#[test]
fn a_controller_drives_the_saved_servers_and_the_remove_confirmation() {
    let saved = Store::new();
    saved.save(
        "http://192.0.2.10:8080",
        StoredTrust {
            leaf_sha256: None,
            lan_http_acknowledged: true,
        },
    );
    let mut rig = Rig::new(&saved, TableReviewer::default());
    rig.model.change_server();
    let ids = |rig: &Rig| -> Vec<String> {
        elements::focus_map(&rig.screen())
            .spots
            .into_iter()
            .map(|spot| spot.id)
            .collect()
    };
    let listed = ids(&rig);
    assert_eq!(listed.len(), 3, "{listed:?}");
    assert_eq!(listed[2], elements::SERVERS_ADD);
    rig.model.ui_input(UiInput::Move(Direction::Down));
    assert_eq!(
        rig.model.take_ui_commands(),
        [UiCommand::Move(Direction::Down)]
    );

    // A on Remove asks; the confirmation's column opens on Cancel; B backs out.
    rig.model.activate(&listed[1]).unwrap();
    assert!(matches!(
        rig.screen(),
        Screen::Servers(ref s) if s.confirm_remove.is_some()
    ));
    assert_eq!(
        ids(&rig),
        [elements::REMOVE_CANCEL, elements::REMOVE_CONFIRM]
    );
    rig.model.ui_input(UiInput::Back);
    assert!(matches!(
        rig.screen(),
        Screen::Servers(ref s) if s.confirm_remove.is_none()
    ));
    // A on Add a server goes to the address form; Escape / B come back.
    rig.model.activate(elements::SERVERS_ADD).unwrap();
    assert!(matches!(rig.screen(), Screen::AddServer(_)));
    rig.model.form_back();
    assert!(matches!(rig.screen(), Screen::Servers(_)));
}

/// Back to the Search route lands on its field.
#[test]
fn back_to_the_search_page_focuses_its_field() {
    let store = Store::new();
    let (mut rig, _) = library_rig(&store, &NAMES);
    assert!(rig.model.navigate(Route::Search));
    assert!(rig.model.navigate(Route::Library));
    assert!(rig.model.go_back());
    assert_eq!(rig.model.route(), Route::Search);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::LIBRARY_SEARCH.into()))
    );
}

/// Escape on the sign-in form goes back like B, except while a sign-in is in flight.
#[test]
fn escape_on_sign_in_does_nothing_while_signing_in() {
    let mut rig = Rig::new(&Store::new(), TableReviewer::default().offering(A, 1));
    rig.add(A);
    let state = PlayerState {
        authentication: quasar_client_core::player::AuthenticationState::SigningIn,
        ..PlayerState::default()
    };
    rig.runtime(0).publish(state);
    rig.model.tick();
    assert!(matches!(rig.screen(), Screen::SignIn(ref s) if s.signing_in));
    rig.model.form_escape();
    assert!(matches!(rig.screen(), Screen::SignIn(_)), "kept its screen");

    let mut rig = Rig::new(&Store::new(), TableReviewer::default().offering(A, 1));
    rig.add(A);
    rig.model.form_escape();
    assert!(matches!(rig.screen(), Screen::AddServer(_)), "idle: back");
}

/// A press that changes the screen, then a move, in one batch drained between frames: the move
/// is not carried out on the old frame's focus handles. The view puts it back
/// (`requeue_ui_commands`) for the call after the frame that draws the new screen, ahead of what
/// the controller asks meanwhile (council round 3 review of the in-drain moves).
#[test]
fn a_move_after_a_navigating_press_waits_for_the_new_screen() {
    let store = Store::new();
    let (mut rig, _runtime) = playing_home_rig(&store, home_state(&NAMES));
    assert!(rig.model.navigate(Route::Library));
    let drawn = elements::focus_map(&rig.screen());
    rig.model.ui_input(UiInput::Activate);
    rig.model.ui_input(UiInput::Move(Direction::Down));
    let mut batch = rig.model.take_ui_commands().into_iter();
    assert_eq!(batch.next(), Some(UiCommand::Activate));

    // A move first: the screen is the one drawn, and a move's reveal keeps it so.
    assert!(crate::view::still_drawn(
        &drawn,
        &elements::focus_map(&rig.screen())
    ));
    rig.model
        .reveal(&elements::app_open(uuid::Uuid::from_u128(2)));
    assert!(crate::view::still_drawn(
        &drawn,
        &elements::focus_map(&rig.screen())
    ));

    // The press opens the tile's page: the move after it is not for the drawn screen.
    rig.model
        .pad_activate(&elements::app_open(uuid::Uuid::from_u128(2)))
        .expect("the tile opens");
    assert!(matches!(rig.model.route(), Route::Game(_)));
    assert!(!crate::view::still_drawn(
        &drawn,
        &elements::focus_map(&rig.screen())
    ));
    rig.model.ui_input(UiInput::Move(Direction::Right));
    rig.model.requeue_ui_commands(batch.collect());
    assert!(rig.model.has_ui_commands());
    assert_eq!(
        rig.model.take_ui_commands(),
        [
            UiCommand::Move(Direction::Down),
            UiCommand::Move(Direction::Right)
        ],
        "the put-back move first, then the newer one"
    );
}

// --- an Escape that no control used --------------------------------------------------------------

/// From each page an unclaimed Escape goes back one page, exactly one per call, and to nowhere at
/// the first. It is a key: a controller's ring does not appear.
#[test]
fn an_unclaimed_escape_goes_back_one_page_and_shows_no_ring() {
    let store = Store::new();
    let (mut rig, _runtime) = playing_home_rig(&store, home_state(&NAMES));
    let game = Route::Game(uuid::Uuid::from_u128(2));
    for route in [Route::Library, game, Route::Account] {
        assert!(rig.model.navigate(route));
    }
    for route in [game, Route::Library, Route::Home] {
        assert!(rig.model.unclaimed_escape());
        assert_eq!(rig.model.route(), route, "one page back");
    }
    assert!(!rig.model.unclaimed_escape(), "nothing to go back to");
    assert_eq!(rig.model.route(), Route::Home);
    assert!(!rig.model.pad_focus_visible(), "no controller, no ring");
}

/// What is open over a page closes first, one layer per Escape, and the page behind stays.
#[test]
fn an_unclaimed_escape_closes_what_is_over_the_page_first() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&NAMES));
    let game = Route::Game(uuid::Uuid::from_u128(1));
    assert!(rig.model.navigate(Route::Library));
    assert!(rig.model.navigate(game));

    rig.model.activate(elements::FRAME_SEARCH).unwrap();
    assert!(rig.model.palette_open());
    assert!(rig.model.unclaimed_escape());
    assert!(!rig.model.palette_open());
    assert_eq!(rig.model.route(), game, "the palette only");

    rig.model.activate(elements::FRAME_ACCOUNT).unwrap();
    assert!(rig.model.account_menu_open());
    assert!(rig.model.unclaimed_escape());
    assert!(!rig.model.account_menu_open());
    assert_eq!(rig.model.route(), game, "the account menu only");

    let mut state = with_menu(home_state(&NAMES), 1, rig.clock.unix_ms());
    state.account.profile_preferences = quasar_client_core::player::AccountResource {
        status: quasar_client_core::player::AccountStatus::Ready,
        value: Some(Default::default()),
        failure: None,
    };
    runtime.publish(state);
    rig.model.tick();
    rig.model.activate(elements::GAME_SETTINGS_CHANGE).unwrap();
    assert!(rig.model.game.options.is_some());
    assert!(rig.model.unclaimed_escape());
    assert!(rig.model.game.options.is_none());
    assert_eq!(rig.model.route(), game, "the launch options only");

    assert!(rig.model.unclaimed_escape());
    assert_eq!(rig.model.route(), Route::Library, "then the page");
}

/// The on-screen keyboard closes, as by its own Escape. A controller's B deletes a character there.
#[test]
fn an_unclaimed_escape_closes_the_on_screen_keyboard_and_deletes_nothing() {
    let store = Store::new();
    let (mut rig, _runtime) = playing_home_rig(&store, home_state(&NAMES));
    assert!(rig.model.navigate(Route::Library));
    rig.model.pad_activate(elements::FRAME_SEARCH).unwrap();
    rig.model
        .keyboard_input(crate::model::keyboard::Input::Char('x'));
    let typed = |rig: &Rig| {
        rig.model
            .library
            .palette
            .as_ref()
            .map(|palette| palette.query.clone())
    };
    assert_eq!(typed(&rig).as_deref(), Some("x"));
    assert!(rig.model.unclaimed_escape());
    assert!(!rig.model.keyboard_open());
    assert_eq!(typed(&rig).as_deref(), Some("x"), "the palette stays");
    assert!(rig.model.unclaimed_escape());
    assert!(!rig.model.palette_open());
    assert_eq!(rig.model.route(), Route::Library);
}

/// On the forms it is the form's own Escape: a dialog first, then the form before; nothing at the
/// first form, while an address is checked, and while a sign-in is in flight.
#[test]
fn an_unclaimed_escape_on_a_form_is_the_forms_own() {
    // The first form, with nothing saved: the address, its check, the certificate dialog.
    let mut rig = Rig::new(&Store::new(), TableReviewer::default().offering(A, 1));
    let step = |rig: &Rig| match rig.screen() {
        Screen::AddServer(add) => add.step,
        other => panic!("not the address form: {other:?}"),
    };
    assert!(!rig.model.unclaimed_escape(), "the first form");
    rig.type_address(A);
    assert!(matches!(step(&rig), AddStep::Checking { .. }));
    assert!(!rig.model.unclaimed_escape(), "an address being checked");
    rig.background();
    assert!(matches!(step(&rig), AddStep::Review(_)));
    assert!(rig.model.unclaimed_escape());
    assert!(matches!(step(&rig), AddStep::Entry { .. }), "the dialog");

    // The sign-in: Change server, but not while one is in flight.
    let mut rig = Rig::new(&Store::new(), TableReviewer::default().offering(A, 1));
    rig.add(A);
    rig.runtime(0).publish(PlayerState {
        authentication: quasar_client_core::player::AuthenticationState::SigningIn,
        ..PlayerState::default()
    });
    rig.model.tick();
    assert!(!rig.model.unclaimed_escape());
    assert!(matches!(rig.screen(), Screen::SignIn(ref s) if s.signing_in));
    let mut rig = Rig::new(&Store::new(), TableReviewer::default().offering(A, 1));
    rig.add(A);
    assert!(matches!(rig.screen(), Screen::SignIn(ref s) if !s.signing_in));
    assert!(rig.model.unclaimed_escape());
    assert!(matches!(rig.screen(), Screen::AddServer(_)));

    // The saved servers: the remove confirmation closes, and the list behind it stays.
    let saved = Store::new();
    saved.save(
        "http://192.0.2.10:8080",
        StoredTrust {
            leaf_sha256: None,
            lan_http_acknowledged: true,
        },
    );
    let mut rig = Rig::new(&saved, TableReviewer::default());
    rig.model.change_server();
    let id = rig.model.saved_servers()[0].id;
    rig.model.ask_remove(id);
    assert!(rig.model.unclaimed_escape());
    assert!(matches!(
        rig.screen(),
        Screen::Servers(ref servers) if servers.confirm_remove.is_none()
    ));
    assert_eq!(rig.model.saved_servers().len(), 1, "nothing was removed");
    assert!(!rig.model.unclaimed_escape(), "the first form");
    rig.model.add_server();
    assert!(rig.model.unclaimed_escape());
    assert!(matches!(rig.screen(), Screen::Servers(_)));
    assert!(!rig.model.pad_focus_visible(), "no controller, no ring");
}
