//! Couch mode on the model (`model::couch`, `model::couch_ui`): the toggles, the TV layout and
//! the dark theme while it is on, the window's full screen through U11's follow, the Home button
//! and the prompt Back at Home's root opens.

use super::*;
use crate::design::ThemeChoice;
use crate::elements;
use crate::model::nav::Route;
use crate::model::ui_input::UiInput;
use crate::model::FocusTarget;

/// On, the screens are laid out as the TV form and drawn dark; the device's words stay "this
/// Mac"; off again, the person's theme and the device's form come back untouched.
#[test]
fn couch_mode_lays_out_as_the_tv_and_gives_everything_back() {
    let store = Store::new();
    let mut rig = framed_rig(&store);
    rig.model.navigate(Route::Account);
    rig.model.activate("account.section.appearance").unwrap();
    rig.model
        .activate("account.appearance.theme.light")
        .unwrap();
    assert_eq!(rig.model.theme_choice(), ThemeChoice::Light);
    assert!(!rig.model.couch_on());
    assert_eq!(rig.model.layout_form(), Form::Mac);

    assert!(rig.model.toggle_couch());
    assert!(rig.model.couch_on());
    assert_eq!(rig.model.layout_form(), Form::Tv);
    assert_eq!(rig.model.form(), Form::Mac, "the words stay this Mac's");
    assert_eq!(rig.model.theme_choice(), ThemeChoice::Dark);
    assert!(rig.model.pad_focus_visible(), "no pointer: the ring shows");

    assert!(!rig.model.toggle_couch());
    assert_eq!(rig.model.layout_form(), Form::Mac);
    assert_eq!(rig.model.theme_choice(), ThemeChoice::Light);
}

/// The smoke-offline `couch_entered` flake: Couch mode entered while leaving full screen is
/// still in flight (AppKit still reports full screen) must still end in full screen. Entering
/// reads where the window is headed, not where it is.
#[test]
fn entering_while_leaving_full_screen_still_ends_in_full_screen() {
    let store = Store::new();
    let mut rig = framed_rig(&store);
    rig.model.set_window_fullscreen(false);
    assert!(!rig.model.follow_fullscreen(false));
    // In (windowed): its full screen is asked and lands.
    assert!(rig.model.toggle_couch());
    assert!(rig.model.follow_fullscreen(false));
    rig.model.set_window_fullscreen(true);
    assert!(!rig.model.follow_fullscreen(false));
    // Out: the leave is asked, and AppKit still reports full screen while it animates.
    assert!(!rig.model.toggle_couch());
    assert!(rig.model.follow_fullscreen(false), "the leave is asked");
    // In again before the leave lands.
    assert!(rig.model.toggle_couch());
    assert!(!rig.model.follow_fullscreen(false), "one change in flight");
    rig.model.set_window_fullscreen(false);
    assert!(
        rig.model.follow_fullscreen(false),
        "once the leave lands, full screen is asked again"
    );
    rig.model.set_window_fullscreen(true);
    assert!(!rig.model.follow_fullscreen(false));
    assert!(rig.model.couch_on());
    // And leaving now takes the window out: Couch mode's own full screen.
    assert!(!rig.model.toggle_couch());
    assert!(rig.model.follow_fullscreen(false));
}

/// PR #387 review: a toggle asked by an act and followed at once (the pilot's path), then a
/// render in the same frame, toggles the window once: the request has one consumer and the
/// change in flight holds the rest.
#[test]
fn an_act_and_a_render_in_one_frame_toggle_once() {
    let store = Store::new();
    let mut rig = framed_rig(&store);
    rig.model.set_window_fullscreen(false);
    assert!(!rig.model.follow_fullscreen(false));
    rig.model.hud_fullscreen();
    assert!(rig.model.fullscreen_requested());
    let mut toggles = 0;
    // The act's own follow, then the render's and a publish's, before AppKit reports anything.
    for _ in 0..3 {
        rig.model.set_window_fullscreen(false);
        toggles += usize::from(rig.model.follow_fullscreen(false));
    }
    assert_eq!(toggles, 1);
    assert!(!rig.model.fullscreen_requested());
}

/// PR #387 review: the person leaves full screen themselves while Couch mode's change is still
/// counted as in flight; AppKit's report ends it, so Couch mode, entered again, still asks for
/// its full screen rather than reading the window as headed there.
#[test]
fn a_persons_exit_inside_the_pending_window_does_not_skip_couch_modes_toggle() {
    let store = Store::new();
    let mut rig = framed_rig(&store);
    rig.model.set_window_fullscreen(false);
    assert!(!rig.model.follow_fullscreen(false));
    assert!(rig.model.toggle_couch());
    assert!(
        rig.model.follow_fullscreen(false),
        "Couch mode's full screen asked"
    );
    // AppKit: in, then out by the person's hand, with no follow in between.
    rig.model.set_window_fullscreen(true);
    rig.model.set_window_fullscreen(false);
    assert!(
        !rig.model.fullscreen_heading(),
        "headed where the window is"
    );
    // Off (the window is the person's now: nothing to leave), and on again: asked again.
    assert!(!rig.model.toggle_couch());
    assert!(!rig.model.follow_fullscreen(false));
    assert!(rig.model.toggle_couch());
    assert!(rig.model.follow_fullscreen(false), "not skipped");
}

/// Entering puts a windowed window in full screen (once, through U11's follow), leaving takes
/// it out; a full screen the person had stays.
#[test]
fn couch_mode_enters_and_leaves_full_screen_through_the_follow() {
    let store = Store::new();
    let mut rig = framed_rig(&store);
    rig.model.set_window_fullscreen(false);
    rig.model.set_couch(true);
    assert!(
        rig.model.follow_fullscreen(false),
        "entering asks for full screen"
    );
    rig.model.set_window_fullscreen(true);
    assert!(!rig.model.follow_fullscreen(false));
    rig.model.set_couch(false);
    assert!(
        rig.model.follow_fullscreen(false),
        "leaving gives the window back"
    );
    rig.model.set_window_fullscreen(false);
    assert!(!rig.model.follow_fullscreen(false));

    // Already in full screen: entering and leaving leave it alone.
    rig.model.set_window_fullscreen(true);
    rig.model.set_couch(true);
    assert!(!rig.model.follow_fullscreen(false));
    rig.model.set_couch(false);
    assert!(!rig.model.follow_fullscreen(false));
}

/// A controller's Home enters Couch mode; in Couch mode it goes to Home's page.
#[test]
fn the_home_button_enters_couch_mode_then_goes_home() {
    let store = Store::new();
    let mut rig = framed_rig(&store);
    rig.model.ui_input(UiInput::Guide);
    assert!(rig.model.couch_on());
    assert!(rig.model.navigate(Route::Library));
    rig.model.ui_input(UiInput::Guide);
    assert!(rig.model.couch_on(), "Home does not leave Couch mode");
    assert_eq!(rig.model.route(), Route::Home);
}

/// Where Home does not turn Couch mode on (the browser build), it changes nothing on any page: no
/// layout, no full screen, no route. Couch mode turned on in Account still has its Home.
#[test]
fn the_home_button_leaves_couch_mode_off_where_the_platform_says_so() {
    let store = Store::new();
    let mut rig = framed_rig(&store);
    rig.runtime(0).publish(home_state(&["Rally Forever"]));
    rig.model.tick();
    rig.input.home_couch.set(false);
    rig.model.set_window_fullscreen(false);
    let game = Route::Game(uuid::Uuid::from_u128(1));
    assert!(rig.model.navigate(game));
    rig.model.ui_input(UiInput::Guide);
    assert!(!rig.model.couch_on());
    assert!(!rig.model.follow_fullscreen(false), "no full screen asked");
    assert_eq!(rig.model.route(), game);
    assert!(rig.model.set_couch(true));
    rig.model.ui_input(UiInput::Guide);
    assert_eq!(rig.model.route(), Route::Home);
}

/// Account > Appearance names a controller's Home as a way into Couch mode only where it is one.
#[test]
fn appearance_names_the_home_button_only_where_it_enters_couch_mode() {
    for home in [true, false] {
        let store = Store::new();
        let mut rig = framed_rig(&store);
        rig.input.home_couch.set(home);
        assert!(rig.model.navigate(Route::Account));
        rig.model
            .activate(&crate::model::account::Section::Appearance.id())
            .unwrap();
        let page = format!("{:?}", frame_of(&rig).page);
        assert!(page.contains("for a controller from the sofa"), "{page}");
        assert_eq!(page.contains("a controller's Home button"), home, "{page}");
    }
}

/// Back at Home's root in Couch mode offers "Leave Couch mode" (focused), modal; Back again or
/// Stay closes it; Leave Couch mode leaves. Outside Couch mode Back there does nothing.
#[test]
fn back_at_homes_root_offers_leaving_couch_mode() {
    let store = Store::new();
    let mut rig = framed_rig(&store);
    rig.model.take_focus();
    assert!(!rig.model.go_back(), "nothing to go back to");
    assert!(!frame_of(&rig).couch_leave);

    rig.model.set_couch(true);
    assert!(rig.model.go_back());
    assert!(frame_of(&rig).couch_leave);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::COUCH_LEAVE.into()))
    );
    let listed: Vec<String> = elements::elements(&rig.screen())
        .into_iter()
        .map(|element| element.id)
        .collect();
    assert_eq!(listed, [elements::COUCH_LEAVE, elements::COUCH_STAY]);

    // B closes it, focus back on the nav item.
    rig.model.ui_input(UiInput::Back);
    assert!(!frame_of(&rig).couch_leave);
    assert!(rig.model.couch_on());

    rig.model.go_back();
    rig.model.activate(elements::COUCH_STAY).unwrap();
    assert!(!frame_of(&rig).couch_leave);
    assert!(rig.model.couch_on());

    rig.model.go_back();
    rig.model.activate(elements::COUCH_LEAVE).unwrap();
    assert!(!rig.model.couch_on());
    assert!(!frame_of(&rig).couch_leave);

    // Not at the root: Back goes back as ever.
    rig.model.set_couch(true);
    rig.model.navigate(Route::Library);
    assert!(rig.model.go_back());
    assert_eq!(rig.model.route(), Route::Home);
    assert!(!frame_of(&rig).couch_leave);
}

/// Account > Appearance's switch shows Couch mode and toggles it.
#[test]
fn the_appearance_switch_toggles_couch_mode() {
    let store = Store::new();
    let mut rig = framed_rig(&store);
    rig.model.navigate(Route::Account);
    rig.model.activate("account.section.appearance").unwrap();
    let switch = crate::model::account::APPEARANCE_COUCH;
    assert!(elements::elements(&rig.screen())
        .iter()
        .any(|element| element.id == switch));
    rig.model.activate(switch).unwrap();
    assert!(rig.model.couch_on());
    rig.model.activate(switch).unwrap();
    assert!(!rig.model.couch_on());
}

/// In Couch mode A on a sign-in field opens the on-screen keyboard (not the caret); what it types
/// goes to the field as a keystroke would; Done on the e-mail goes on to the password, and Done
/// on the password signs in. Outside Couch mode A puts the caret in the field, as ever.
#[test]
fn couch_mode_types_the_sign_in_with_the_on_screen_keyboard() {
    use crate::model::keyboard::Input;
    use crate::model::spatial::Direction;
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    assert!(matches!(rig.screen(), Screen::SignIn(_)));
    rig.model.activate(elements::SIGN_IN_EMAIL).unwrap();
    assert!(!rig.model.keyboard_open(), "off: the caret");
    assert_eq!(rig.model.take_focus(), Some(FocusTarget::Email));

    rig.model.set_couch(true);
    rig.model.activate(elements::SIGN_IN_EMAIL).unwrap();
    assert!(rig.model.keyboard_open());
    assert_eq!(rig.model.take_focus(), Some(FocusTarget::Dialog));
    // q, then w (one to the right), then a space (X), then B deletes it.
    rig.model.ui_input(UiInput::Activate);
    rig.model.ui_input(UiInput::Move(Direction::Right));
    rig.model.ui_input(UiInput::Activate);
    rig.model.ui_input(UiInput::Play);
    rig.model.ui_input(UiInput::Back);
    rig.model.keyboard_input(Input::Char('@'));
    match rig.screen() {
        Screen::SignIn(sign_in) => assert_eq!(sign_in.email, "qw@"),
        other => panic!("not the sign-in: {other:?}"),
    }
    // Y is Done: on to the password, the keyboard closed.
    rig.model.ui_input(UiInput::FocusSearch);
    assert!(!rig.model.keyboard_open());
    assert_eq!(rig.model.take_focus(), Some(FocusTarget::Password));

    rig.model.activate(elements::SIGN_IN_PASSWORD).unwrap();
    let view = rig.model.keyboard_view().expect("open on the password");
    assert!(view.secure);
    for c in "hunter2hunter2".chars() {
        rig.model.keyboard_input(Input::Char(c));
    }
    let view = rig.model.keyboard_view().unwrap();
    assert_eq!(view.shown, "•".repeat(14), "drawn masked");
    assert_eq!(view.length, 14);
    assert!(!rig.model.password.is_empty());
    rig.model.ui_input(UiInput::FocusSearch);
    assert!(rig.model.password.is_empty(), "Done signed in");
    assert!(!rig.model.keyboard_open());
}

/// The palette's field takes the focus on a touch device only where a key opened the palette
/// (`view::touch_takes_focus`), never because a controller was there after some key long ago.
#[test]
fn closing_a_controllers_keyboard_on_the_palette_asks_a_touch_device_for_no_focus() {
    use crate::model::keyboard::Input;
    for (form, back) in [
        (
            Form::Mac,
            Some(FocusTarget::Element(elements::PALETTE_SEARCH.to_owned())),
        ),
        (Form::Phone, None),
        (Form::Pad, None),
    ] {
        for close in [Input::Close, Input::Back] {
            let store = Store::new();
            let mut rig = history_library_rig(&store, form);
            rig.model.ui_input(UiInput::FocusSearch);
            assert!(rig.model.keyboard_open(), "{form:?}");
            assert_eq!(rig.model.take_focus(), Some(FocusTarget::Dialog));
            rig.model.keyboard_input(close);
            assert!(!rig.model.keyboard_open() && rig.model.palette_open());
            assert_eq!(rig.model.take_focus(), back, "{form:?}, {close:?}");
        }
    }
}

/// B with nothing left to delete closes the keyboard; leaving Couch mode closes it too.
#[test]
fn b_on_an_empty_keyboard_closes_it_and_leaving_couch_mode_does() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    rig.model.set_couch(true);
    rig.model.activate(elements::SIGN_IN_EMAIL).unwrap();
    rig.model.ui_input(UiInput::Back);
    assert!(!rig.model.keyboard_open());
    assert!(
        matches!(rig.screen(), Screen::SignIn(_)),
        "B closed the keyboard, not the form"
    );
    rig.model.activate(elements::SIGN_IN_EMAIL).unwrap();
    assert!(rig.model.keyboard_open());
    rig.model.set_couch(false);
    assert!(!rig.model.keyboard_open());
}

/// Y in the frame opens the palette with the keyboard on its field: a search typed with the pad.
#[test]
fn y_opens_search_with_the_keyboard_in_couch_mode() {
    use crate::model::keyboard::Input;
    let store = Store::new();
    let mut rig = framed_rig(&store);
    rig.model.set_couch(true);
    rig.model.ui_input(UiInput::FocusSearch);
    assert!(rig.model.palette_open());
    assert_eq!(
        rig.model.keyboard_view().map(|view| view.field),
        Some(elements::PALETTE_SEARCH.to_owned())
    );
    for c in "ral".chars() {
        rig.model.keyboard_input(Input::Char(c));
    }
    match rig.screen() {
        Screen::Frame(frame) => assert_eq!(frame.palette.expect("open").query, "ral"),
        other => panic!("not the frame: {other:?}"),
    }
    rig.model.ui_input(UiInput::FocusSearch);
    assert!(!rig.model.keyboard_open());
    assert!(
        rig.model.palette_open(),
        "Done leaves the results to pick from"
    );
}

/// Under a session (or its loader) Couch mode neither starts nor ends: the chord, the menu item
/// and the pilot's act do nothing.
#[test]
fn couch_mode_does_not_change_under_a_session() {
    let store = Store::new();
    let (mut rig, _runtime) = hud_rig(&store);
    assert!(rig.model.couch_held());
    assert!(!rig.model.toggle_couch());
    assert!(!rig.model.set_couch(true));
    assert!(!rig.model.couch_on());
    assert_eq!(rig.model.layout_form(), Form::Mac);
}

/// Back at Home's root in Couch mode closes what is over the page first: with the account menu
/// open, B closes the menu and does not open the prompt.
#[test]
fn back_at_homes_root_closes_the_account_menu_before_offering_to_leave() {
    let store = Store::new();
    let mut rig = framed_rig(&store);
    rig.model.set_couch(true);
    rig.model.activate(elements::FRAME_ACCOUNT).unwrap();
    assert!(rig.model.account_menu_open());
    rig.model.ui_input(UiInput::Back);
    assert!(!rig.model.account_menu_open());
    assert!(!frame_of(&rig).couch_leave, "the menu went, not the prompt");
    rig.model.ui_input(UiInput::Back);
    assert!(frame_of(&rig).couch_leave, "then Back offers to leave");
}

/// A full screen Couch mode entered is not kept: quit in Couch mode, and the next launch opens
/// windowed. One the person had before Couch mode is kept.
#[test]
fn a_quit_in_couch_mode_does_not_keep_its_full_screen() {
    use crate::model::window::SavedWindow;
    let store = Store::new();
    let mut rig = framed_rig(&store);
    let prefs = crate::model::fixture::MemoryList::default();
    rig.model.set_preferences_store(Box::new(prefs.clone()));
    rig.model.set_window_fullscreen(false);
    rig.model.set_couch(true);
    assert!(rig.model.follow_fullscreen(false));
    rig.model.set_window_fullscreen(true);
    let window = |fullscreen| SavedWindow {
        x: 10.0,
        y: 20.0,
        width: 900.0,
        height: 600.0,
        fullscreen,
        display: None,
    };
    // What the view keeps at quit.
    rig.model
        .keep_window(window(rig.model.kept_fullscreen(true)));
    rig.model.flush_local_prefs();
    let mut again = framed_rig(&Store::new());
    again.model.set_preferences_store(Box::new(prefs));
    assert_eq!(
        again.model.saved_window().map(|saved| saved.fullscreen),
        Some(false),
        "the next launch opens windowed"
    );
    // The person's own full screen, from before Couch mode, is kept.
    let mut theirs = framed_rig(&Store::new());
    theirs.model.set_window_fullscreen(true);
    theirs.model.set_couch(true);
    assert!(theirs.model.kept_fullscreen(true));
}

/// Home (Guide) waits while something over the page has the pad: the palette, the account menu.
#[test]
fn the_home_button_waits_while_something_is_over_the_page() {
    let store = Store::new();
    let mut rig = framed_rig(&store);
    rig.model.set_couch(true);
    rig.model.navigate(Route::Library);
    rig.model.open_palette();
    rig.model.ui_input(UiInput::Guide);
    assert!(rig.model.palette_open());
    assert_eq!(rig.model.route(), Route::Library);
    rig.model.close_palette();
    rig.model.activate(elements::FRAME_ACCOUNT).unwrap();
    rig.model.ui_input(UiInput::Guide);
    assert_eq!(rig.model.route(), Route::Library);
}

/// The keyboard and the prompt go with their screen: a sign-out drops the keyboard at once, a
/// route change the prompt, without waiting for the next input.
#[test]
fn the_keyboard_and_the_prompt_go_with_their_screen() {
    let store = Store::new();
    let mut rig = framed_rig(&store);
    rig.model.set_couch(true);
    rig.model.ui_input(UiInput::FocusSearch);
    assert!(rig.model.keyboard.is_some());
    rig.model.sign_out();
    assert!(rig.model.keyboard.is_none());

    let mut rig = framed_rig(&Store::new());
    rig.model.set_couch(true);
    assert!(rig.model.go_back());
    assert!(rig.model.couch_prompt);
    rig.model.navigate(Route::Library);
    assert!(!rig.model.couch_prompt, "the route change took it");
}

/// On the desktop (Couch mode off) a controller's A on a text field opens the on-screen keyboard
/// too: sign-in, the server address, the strip's search and Y. A click (the pilot's press) still
/// puts the caret there.
#[test]
fn a_controller_types_into_desktop_fields_with_the_on_screen_keyboard() {
    use crate::model::keyboard::Input;
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    assert!(!rig.model.couch_on());
    rig.model.activate(elements::SIGN_IN_EMAIL).unwrap();
    assert!(!rig.model.keyboard_open(), "a click: the caret");
    assert_eq!(rig.model.take_focus(), Some(FocusTarget::Email));
    rig.model.pad_activate(elements::SIGN_IN_EMAIL).unwrap();
    let view = rig.model.keyboard_view().expect("A opened the keyboard");
    assert_eq!(view.field, elements::SIGN_IN_EMAIL);
    assert_eq!(rig.model.take_focus(), Some(FocusTarget::Dialog));
    for c in "me@".chars() {
        rig.model.keyboard_input(Input::Char(c));
    }
    match rig.screen() {
        Screen::SignIn(sign_in) => assert_eq!(sign_in.email, "me@"),
        other => panic!("not the sign-in: {other:?}"),
    }
    rig.model.ui_input(UiInput::FocusSearch);
    assert!(!rig.model.keyboard_open(), "Y is Done");
    assert_eq!(rig.model.take_focus(), Some(FocusTarget::Password));
    rig.model.pad_activate(elements::SIGN_IN_PASSWORD).unwrap();
    assert!(rig.model.keyboard_view().expect("on the password").secure);

    // In the frame: A on the strip's search opens the palette with the keyboard on its field.
    let mut rig = framed_rig(&store);
    rig.model.pad_activate(elements::FRAME_SEARCH).unwrap();
    assert!(rig.model.palette_open());
    assert_eq!(
        rig.model.keyboard_view().map(|view| view.field),
        Some(elements::PALETTE_SEARCH.to_owned())
    );
    // And Y does.
    let mut rig = framed_rig(&store);
    rig.model.ui_input(UiInput::FocusSearch);
    assert_eq!(
        rig.model.keyboard_view().map(|view| view.field),
        Some(elements::PALETTE_SEARCH.to_owned())
    );
}

/// The keyboard opens on what a desktop field holds (typed on the keyboard first): the sign-in's
/// e-mail and password, and the library's search.
#[test]
fn the_on_screen_keyboard_opens_on_what_a_desktop_field_holds() {
    use crate::model::keyboard::Input;
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    rig.model.email_changed("me@made.up");
    rig.model.pad_activate(elements::SIGN_IN_EMAIL).unwrap();
    assert_eq!(rig.model.keyboard_view().unwrap().shown, "me@made.up");
    rig.model.keyboard_input(Input::Char('x'));
    rig.model.keyboard_input(Input::Close);
    match rig.screen() {
        Screen::SignIn(sign_in) => assert_eq!(sign_in.email, "me@made.upx"),
        other => panic!("not the sign-in: {other:?}"),
    }
    rig.model.password_changed("hunter2");
    rig.model.pad_activate(elements::SIGN_IN_PASSWORD).unwrap();
    assert_eq!(rig.model.keyboard_view().unwrap().length, 7);
}

/// Couch mode keeps the TV's own type scale: Appearance's text size is disabled there, says why,
/// and takes no press; the person's choice comes back when it ends.
#[test]
fn couch_mode_disables_the_text_size() {
    let store = Store::new();
    let mut rig = framed_rig(&store);
    rig.model.navigate(Route::Account);
    rig.model.activate("account.section.appearance").unwrap();
    rig.model
        .activate("account.appearance.text.largest")
        .unwrap();
    rig.model.set_couch(true);
    assert!(rig
        .model
        .activate("account.appearance.text.standard")
        .is_err());
    let Screen::Frame(frame) = rig.screen() else {
        panic!("not the frame");
    };
    let crate::screens::Page::Account(page) = frame.page else {
        panic!("not Account");
    };
    let sizes = page.card.blocks.iter().find_map(|b| match b {
        crate::model::account::Block::Choice {
            label,
            options,
            hint,
        } if label == "Text size" => Some((options.iter().all(|o| !o.enabled), hint.clone())),
        _ => None,
    });
    let (disabled, hint) = sizes.expect("the text size choice");
    assert!(disabled);
    assert!(hint.unwrap_or_default().contains("TV's own size"));
    rig.model.set_couch(false);
    assert_eq!(rig.model.text_scale(1.0), 1.35, "the choice is kept");
}

// --- an Apple TV: the TV form itself -----------------------------------------------------------

/// Signed in on an Apple TV (the device's form is the TV's).
fn tv_framed_rig(store: &Store) -> Rig {
    let mut rig = Rig::new_with(store, TableReviewer::default().offering(A, 1), Form::Tv);
    rig.add(A);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    rig
}

/// An Apple TV is laid out as the TV form (six columns) without Couch mode: its switch, chord
/// and Home button never turn it on, and Home goes to Home's page as it does in Couch mode.
#[test]
fn an_apple_tv_is_the_tv_form_and_never_enters_couch_mode() {
    let store = Store::new();
    let mut rig = tv_framed_rig(&store);
    assert_eq!(rig.model.layout_form(), Form::Tv);
    assert!(rig.model.tv_layout());
    assert_eq!(rig.model.grid_fit(), crate::model::grid::Fit::Tv);
    assert!(!rig.model.toggle_couch());
    assert!(!rig.model.set_couch(true));
    assert!(!rig.model.couch_on());
    rig.model.navigate(Route::Library);
    rig.model.ui_input(UiInput::Guide);
    assert_eq!(
        frame_of(&rig).route,
        Route::Home,
        "Home goes to Home's page"
    );
    assert!(!rig.model.couch_on());
    assert!(
        !rig.model.couch_prompt_open(),
        "no prompt: Back leaves the app"
    );
}

/// An iPhone and an iPad never take the TV layout: Couch mode's switch is not drawn there, and
/// its chord, the model's setter and a controller's Home button leave the layout the device's.
#[test]
fn a_phone_or_a_pad_never_enters_couch_mode() {
    for form in [Form::Phone, Form::Pad] {
        let store = Store::new();
        let mut rig = Rig::new_with(&store, TableReviewer::default().offering(A, 1), form);
        rig.add(A);
        rig.runtime(0).sign_in_state();
        rig.model.tick();
        assert!(!rig.model.toggle_couch(), "{form:?}");
        assert!(!rig.model.set_couch(true), "{form:?}");
        rig.model.ui_input(UiInput::Guide);
        assert!(!rig.model.couch_on(), "{form:?}");
        assert_eq!(rig.model.layout_form(), form);
        assert!(!rig.model.tv_layout());
    }
    // Even with Couch mode on, only a desktop is laid out as the TV form.
    let mut couch = crate::model::couch::Couch::default();
    couch.enter(false);
    assert_eq!(couch.layout(Form::Mac), Form::Tv);
    assert_eq!(couch.layout(Form::Phone), Form::Phone);
    assert_eq!(couch.layout(Form::Pad), Form::Pad);
}

/// The TV's Back leaves the app only where nothing in it is left to go back to: Home with no
/// history and nothing open over it. Never on the Mac.
#[test]
fn back_leaves_the_app_only_at_the_tvs_root() {
    let store = Store::new();
    let mut rig = tv_framed_rig(&store);
    assert!(rig.model.back_leaves_app(), "Home, nothing to go back to");
    rig.model.navigate(Route::Library);
    assert!(!rig.model.back_leaves_app(), "Back goes to Home first");
    assert!(rig.model.go_back());
    assert!(rig.model.back_leaves_app(), "back at Home's root");
    rig.model.activate(elements::FRAME_SEARCH).unwrap();
    assert!(rig.model.palette_open());
    assert!(
        !rig.model.back_leaves_app(),
        "Back closes the palette first"
    );
}

/// On an Apple TV a press on a text field opens the on-screen keyboard (the remote's Select and a
/// controller's A alike), as in Couch mode.
#[test]
fn an_apple_tv_types_with_the_on_screen_keyboard() {
    let store = Store::new();
    let mut rig = Rig::new_with(&store, TableReviewer::default().offering(A, 1), Form::Tv);
    rig.add(A);
    assert!(matches!(rig.screen(), Screen::SignIn(_)));
    assert!(
        !rig.model.back_leaves_app(),
        "Back on the sign-in is Change server"
    );
    rig.model.activate(elements::SIGN_IN_EMAIL).unwrap();
    assert!(rig.model.keyboard_open());
    assert_eq!(rig.model.take_focus(), Some(FocusTarget::Dialog));
    assert!(
        !rig.model.back_leaves_app(),
        "Back closes the keyboard first"
    );
}
