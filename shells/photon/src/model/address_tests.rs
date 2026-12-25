//! The page's address (`model::address`, #186) over a stand-in for the browser's history: a tile
//! opens the game's page and its address, the browser's Back is the page's Back, and a reload or a
//! link lands on the page an address names without launching anything.

use super::life_tests::live_record;
use super::*;
use crate::elements;
use crate::model::address::{AddressBar, Place, Write};
use crate::model::nav::Route;
use quasar_client_core::player::LibraryState;

const NAMES: [&str; 3] = ["Rally Forever", "Orbital Garden", "Night Train"];

fn game(n: u128) -> Route {
    Route::Game(uuid::Uuid::from_u128(n))
}

/// A tab: its entries for this page (address after `/play`, what the page kept there), and the
/// page's bar on the one on screen.
struct Tab {
    entries: Vec<(String, Option<String>)>,
    at: usize,
    bar: AddressBar,
}

impl Tab {
    fn opened(address: &str) -> Tab {
        Tab {
            entries: vec![(address.to_owned(), None)],
            at: 0,
            bar: AddressBar::new(address, None),
        }
    }

    fn address(&self) -> &str {
        &self.entries[self.at].0
    }

    /// The next frame: the page's address follows the model.
    fn frame(&mut self, rig: &mut Rig) {
        let Some(write) = self.bar.follow(&rig.model.place().expect("signed in")) else {
            return;
        };
        let entry = (self.bar.address(), Some(self.bar.state()));
        match write {
            Write::Push => {
                self.entries.truncate(self.at + 1);
                self.entries.push(entry);
                self.at += 1;
            }
            Write::Replace => self.entries[self.at] = entry,
            Write::Back(steps) => self.go(-(steps as isize), rig),
        }
    }

    /// The browser moves `by` entries (its Back is `-1`), and the frame after it.
    fn go(&mut self, by: isize, rig: &mut Rig) {
        self.at = self
            .at
            .checked_add_signed(by)
            .expect("still on this page's entries");
        let (address, state) = self.entries[self.at].clone();
        if let Some(place) = self.bar.moved(&address, state.as_deref()) {
            rig.model.go_to_place(&place);
        }
        self.frame(rig);
    }

    /// The page is loaded again on the entry on screen: a new model, started at its place.
    fn reload(&mut self, store: &Store, state: PlayerState) -> (Rig, Rc<ScriptedRuntime>) {
        let (address, kept) = self.entries[self.at].clone();
        self.bar = AddressBar::new(&address, kept.as_deref());
        let (mut rig, runtime) = started_at(store, self.bar.place().clone(), state);
        self.frame(&mut rig);
        (rig, runtime)
    }
}

/// The browser build's start: the saved server opened, the model started at `place`, then the
/// sign-in restored, and `state`'s library a publish later.
fn started_at(store: &Store, place: Place, state: PlayerState) -> (Rig, Rc<ScriptedRuntime>) {
    let mut rig = Rig::assembled(
        store,
        TableReviewer::default().offering(A, 1),
        Form::Desktop,
        TEST_LIFECYCLE,
        (true, Decoders::VideoToolbox),
    );
    rig.model.start_at(place);
    rig.background();
    rig.worker(0);
    let runtime = rig.runtime(0);
    let mut loading = signed_in();
    loading.library = LibraryState::Loading;
    runtime.publish(loading);
    rig.model.tick();
    runtime.publish(state);
    rig.model.tick();
    (rig, runtime)
}

fn saved() -> Store {
    let store = Store::new();
    store.save(A, pinned(1));
    store
}

/// The page opened at `address` with its library loaded, and its first frame drawn.
fn opened(address: &str) -> (Tab, Rig, Rc<ScriptedRuntime>) {
    let mut tab = Tab::opened(address);
    let (mut rig, runtime) = started_at(&saved(), tab.bar.place().clone(), home_state(&NAMES));
    tab.frame(&mut rig);
    (tab, rig, runtime)
}

fn play_label(rig: &Rig) -> String {
    match frame_of(rig).page {
        crate::screens::Page::Game(game) => game.play_label,
        other => panic!("not a game page: {other:?}"),
    }
}

/// #186: a library tile opens the game's page, which has its own address; nothing launches until
/// Play is pressed there, and then once, through the launch guard.
#[test]
fn a_tile_opens_the_games_page_and_play_is_pressed_there() {
    let (mut tab, mut rig, runtime) = opened("/library");
    let tile = elements::app_open(uuid::Uuid::from_u128(3));
    rig.model.activate(&tile).unwrap();
    tab.frame(&mut rig);
    assert_eq!(rig.model.route(), game(3));
    assert_eq!(tab.address(), game(3).address());
    assert_eq!(launches(&runtime), 0, "the tile launches nothing");
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::GAME_LAUNCH.into()))
    );
    rig.model.activate(elements::GAME_LAUNCH).unwrap();
    assert_eq!(launches(&runtime), 1);
    assert!(rig.model.activate(elements::GAME_LAUNCH).is_err());
    assert_eq!(launches(&runtime), 1, "the launch guard holds");
}

/// The browser's Back is the page's: to the library (focus and scroll on the tile it came from)
/// or to Home, wherever the page was opened from; its Forward goes to the page again.
#[test]
fn the_browsers_back_returns_to_where_the_page_was_opened() {
    let (mut tab, mut rig, runtime) = opened("/library");
    let tile = elements::app_open(uuid::Uuid::from_u128(3));
    rig.model.activate(&tile).unwrap();
    tab.frame(&mut rig);
    rig.model.take_focus();
    tab.go(-1, &mut rig);
    assert_eq!(rig.model.route(), Route::Library);
    assert_eq!(tab.address(), "/library");
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(tile.clone()))
    );
    assert_eq!(
        rig.model.take_scroll_request(),
        Some(crate::model::ScrollRequest::Reveal(tile))
    );
    tab.go(1, &mut rig);
    assert_eq!(rig.model.route(), game(3));

    let (mut tab, mut rig, _) = opened("");
    rig.model.activate(elements::HOME_HERO_OPEN).unwrap();
    tab.frame(&mut rig);
    assert_eq!(tab.address(), game(2).address());
    tab.go(-1, &mut rig);
    assert_eq!(rig.model.route(), Route::Home);
    assert_eq!(tab.address(), "");
    assert_eq!(launches(&runtime), 0);
}

/// The page's own Back (the strip's, Escape, a controller's B) takes the browser back with it, so
/// the browser's Back never returns to a page already left.
#[test]
fn the_pages_back_moves_the_browser_too() {
    let (mut tab, mut rig, _) = opened("");
    rig.model.navigate(Route::Library);
    tab.frame(&mut rig);
    rig.model.navigate(game(1));
    tab.frame(&mut rig);
    assert_eq!((tab.entries.len(), tab.at), (3, 2));
    assert!(rig.model.go_back());
    tab.frame(&mut rig);
    assert_eq!(tab.address(), "/library");
    assert_eq!((tab.entries.len(), tab.at), (3, 1), "gone back, not added");
    rig.model.navigate(game(2));
    tab.frame(&mut rig);
    assert_eq!((tab.entries.len(), tab.at), (3, 2));
    assert_eq!(tab.address(), game(2).address());
}

/// Back closes what is over the page first; the page stays, and so does its address.
#[test]
fn the_browsers_back_closes_the_launch_options_first() {
    let (mut tab, mut rig, runtime) = opened("/library");
    rig.model.navigate(game(1));
    tab.frame(&mut rig);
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
    tab.go(-1, &mut rig);
    assert!(!rig.model.game.options.is_some());
    assert_eq!(rig.model.route(), game(1));
    assert_eq!(tab.address(), game(1).address());
    tab.go(-1, &mut rig);
    assert_eq!(rig.model.route(), Route::Library);
}

/// The browser's Back while the loader is up leaves the launch and the address alone.
#[test]
fn the_browsers_back_does_not_leave_a_launch() {
    let (mut tab, mut rig, runtime) = opened("/library");
    rig.model.navigate(game(1));
    tab.frame(&mut rig);
    rig.model.activate(elements::GAME_LAUNCH).unwrap();
    assert!(rig.model.loader_up());
    tab.go(-1, &mut rig);
    assert!(rig.model.loader_up());
    assert_eq!(tab.address(), game(1).address());
    assert_eq!(launches(&runtime), 1);
}

/// A reload on the game's page lands on it with focus on Play, launches nothing, and Back still
/// goes where it went before.
#[test]
fn a_reload_on_the_games_page_lands_on_it_and_launches_nothing() {
    let (mut tab, mut rig, _) = opened("");
    rig.model.navigate(Route::Library);
    tab.frame(&mut rig);
    rig.model.navigate(game(3));
    tab.frame(&mut rig);
    let (mut rig, runtime) = tab.reload(&saved(), home_state(&NAMES));
    assert_eq!(rig.model.route(), game(3));
    assert_eq!(tab.address(), game(3).address());
    assert_eq!(launches(&runtime), 0);
    assert_eq!(count_dispatched(&runtime, "Reattach"), 0);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::GAME_LAUNCH.into()))
    );
    assert!(rig.model.go_back());
    tab.frame(&mut rig);
    assert_eq!((rig.model.route(), tab.at), (Route::Library, 1));
    tab.go(-1, &mut rig);
    assert_eq!(rig.model.route(), Route::Home);
    // Forward to entries this page's model never held.
    tab.go(1, &mut rig);
    tab.go(1, &mut rig);
    assert_eq!((rig.model.route(), tab.at), (game(3), 2));
    assert_eq!(launches(&runtime), 0);
}

/// The page of a running game offers Continue playing, from a reload too, and only its press
/// resumes the session.
#[test]
fn a_running_games_page_continues_it_only_when_pressed() {
    let mut state = home_state(&NAMES);
    state.resumable_sessions = vec![live_record(1)];
    let mut tab = Tab::opened(&game(1).address());
    let (mut rig, runtime) = started_at(&saved(), tab.bar.place().clone(), state);
    tab.frame(&mut rig);
    assert_eq!(play_label(&rig), "Continue playing");
    assert_eq!(count_dispatched(&runtime, "ReattachTo"), 0);
    rig.model.activate(elements::GAME_LAUNCH).unwrap();
    assert_eq!(count_dispatched(&runtime, "ReattachTo"), 1);
    assert_eq!(launches(&runtime), 0);
}

/// A link to a game's page opens it with the library behind it: the page's Back works, and as the
/// browser has nothing of this page's behind it, the entry is rewritten instead.
#[test]
fn a_link_to_a_game_opens_its_page() {
    let (mut tab, mut rig, runtime) = opened(&game(2).address());
    assert_eq!(rig.model.route(), game(2));
    assert_eq!(launches(&runtime), 0);
    assert!(rig.model.can_go_back());
    assert!(rig.model.go_back());
    tab.frame(&mut rig);
    assert_eq!(rig.model.route(), Route::Library);
    assert_eq!((tab.address(), tab.entries.len()), ("/library", 1));
}

/// A link to a game this account does not have opens the library, and one that names nothing Home.
#[test]
fn a_link_to_nothing_opens_the_library_or_home() {
    let (tab, rig, runtime) = opened(&game(99).address());
    assert_eq!(rig.model.route(), Route::Library);
    assert_eq!(tab.address(), "/library");
    assert_eq!(launches(&runtime), 0);
    let (tab, rig, _) = opened("/session/abc");
    assert_eq!(rig.model.route(), Route::Home);
    assert_eq!(tab.address(), "");
}

/// The Account page opened by its address asks for its data, as when it is gone to.
#[test]
fn a_link_to_the_account_page_loads_it() {
    let (_, mut rig, runtime) = opened("/account");
    assert_eq!(rig.model.route(), Route::Account);
    let asked = count_dispatched(&runtime, "Account(LoadProfile)");
    assert!(asked >= 1, "{:?}", runtime.dispatched.borrow());
    rig.model.tick();
    assert_eq!(count_dispatched(&runtime, "Account(LoadProfile)"), asked);
}

/// The address is written once a frame at most, and only when it changed; an entry whose kept
/// state cannot be read is a page just opened.
#[test]
fn the_bar_writes_only_what_changed() {
    let library = Place::opened(Route::Library);
    let mut bar = AddressBar::new("/library", None);
    assert_eq!(bar.follow(&library), Some(Write::Replace));
    assert_eq!(bar.follow(&library), None);
    let page = Place {
        back: vec![Route::Home, Route::Library],
        route: game(1),
    };
    assert_eq!(bar.follow(&page), Some(Write::Push));
    assert_eq!(bar.follow(&library), Some(Write::Back(1)));
    assert_eq!(bar.follow(&page), None, "until the browser is there");
    assert_eq!(bar.moved("/library", Some("0\n")), None);
    assert_eq!(bar.follow(&page), Some(Write::Push));
    for unread in ["", "x", "1\n/nowhere"] {
        let bar = AddressBar::new(&game(1).address(), Some(unread));
        assert_eq!(bar.place(), &page, "{unread:?}");
    }
    let kept = AddressBar::new(&bar.address(), Some(&bar.state()));
    assert_eq!(kept.place(), bar.place());
    assert_eq!(kept.state(), bar.state());
}
