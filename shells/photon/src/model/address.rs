//! The page's address and the frame's place, kept in step (the browser build, #186): the route on
//! screen is the address (`Route::address` after `/play`), the browser's Back is the frame's Back,
//! and a reload or a link opens the place its address names. Nothing here launches: an address
//! names a page, and Play is pressed on it.
//!
//! No browser here either: [`AddressBar`] says what to write, and the web build's page does it
//! (`shells/photon-web/src/page.rs`).

use quasar_client_core::player::LibraryState;

use super::nav::{History, Route};
use super::AppModel;

/// A place in the frame: the route on screen and what Back returns to, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub back: Vec<Route>,
    pub route: Route,
}

impl Place {
    /// `route` opened by its address alone: Back goes the way a person walks to it from Home.
    pub fn opened(route: Route) -> Self {
        let back = match route {
            Route::Home => Vec::new(),
            Route::Library | Route::Search | Route::Account => vec![Route::Home],
            Route::Game(_) => vec![Route::Home, Route::Library],
        };
        Place { back, route }
    }

    pub(super) fn history(&self) -> History {
        History::at(&self.back, self.route)
    }

    /// How many Backs from here lead to `place`; `None` when it is not behind this one.
    fn steps_back_to(&self, place: &Place) -> Option<usize> {
        let depth = place.back.len();
        (self.back.get(depth) == Some(&place.route) && self.back[..depth] == place.back[..])
            .then(|| self.back.len() - depth)
    }
}

/// What the page writes to the browser's history so the address is the frame's place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Write {
    /// A new entry.
    Push,
    /// The entry on screen, rewritten.
    Replace,
    /// Go back this many entries, all of them this page's own.
    Back(usize),
}

/// The browser's entry on screen, as this page wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    place: Place,
    /// How many entries before it are this page's own.
    behind: usize,
}

impl Entry {
    /// The entry at `address` (after `/play`), with what the page kept in it
    /// ([`AddressBar::state`]). An address that names no route is Home; one with nothing kept, or
    /// something unreadable, is a page just opened.
    fn read(address: &str, state: Option<&str>) -> Entry {
        let route = Route::from_address(address).unwrap_or(Route::Home);
        let kept = state.and_then(|state| {
            let mut lines = state.split('\n');
            let behind = lines.next()?.parse().ok()?;
            let back = lines.map(Route::from_address).collect::<Option<Vec<_>>>()?;
            Some(Entry {
                place: Place { back, route },
                behind,
            })
        });
        kept.unwrap_or_else(|| Entry {
            place: Place::opened(route),
            behind: 0,
        })
    }
}

/// The address bar, followed from the frame's place.
#[derive(Debug)]
pub struct AddressBar {
    entry: Entry,
    /// The entry holds what this page keeps in it (not yet so for one just opened).
    written: bool,
    /// A [`Write::Back`] is on its way: the browser says when it is there.
    leaving: bool,
}

impl AddressBar {
    /// On the entry the page loaded at: its address after `/play`, and what it kept there.
    pub fn new(address: &str, state: Option<&str>) -> Self {
        AddressBar {
            entry: Entry::read(address, state),
            written: false,
            leaving: false,
        }
    }

    /// The place the entry on screen names.
    pub fn place(&self) -> &Place {
        &self.entry.place
    }

    /// The entry's address, after `/play`.
    pub fn address(&self) -> String {
        self.entry.place.route.address()
    }

    /// What the page keeps in the entry, for a reload and for the browser's Back and Forward: how
    /// many entries behind it are the page's, then the address of each route Back returns to, one
    /// a line.
    pub fn state(&self) -> String {
        let mut state = self.entry.behind.to_string();
        for route in &self.entry.place.back {
            state.push('\n');
            state.push_str(&route.address());
        }
        state
    }

    /// The frame is at `now`: what to write, if anything. [`Self::address`] and [`Self::state`]
    /// are then the entry's.
    pub fn follow(&mut self, now: &Place) -> Option<Write> {
        if self.leaving {
            return None;
        }
        if self.entry.place == *now {
            return (!std::mem::replace(&mut self.written, true)).then_some(Write::Replace);
        }
        let shown = &self.entry.place;
        let back = shown
            .steps_back_to(now)
            .filter(|steps| self.written && *steps <= self.entry.behind);
        let write = if let Some(steps) = back {
            self.leaving = true;
            self.entry.behind -= steps;
            Write::Back(steps)
        } else if self.written
            && shown.steps_back_to(now).is_none()
            && now.back.last() == Some(&shown.route)
        {
            self.entry.behind += 1;
            Write::Push
        } else {
            Write::Replace
        };
        self.entry.place = now.clone();
        self.written = true;
        Some(write)
    }

    /// The browser moved to an entry of this page (its Back or Forward, or a [`Write::Back`]).
    /// The place to go to when the person asked for it.
    pub fn moved(&mut self, address: &str, state: Option<&str>) -> Option<Place> {
        self.entry = Entry::read(address, state);
        self.written = state.is_some();
        (!std::mem::take(&mut self.leaving)).then(|| self.entry.place.clone())
    }
}

impl AppModel {
    /// Where the frame is, once an account is signed in.
    pub fn place(&self) -> Option<Place> {
        let state = self.runtime()?.snapshot().state;
        state.authentication.account()?;
        Some(Place {
            back: self.history.behind().to_vec(),
            route: self.history.current(),
        })
    }

    /// Open on `place` once the saved sign-in is restored (the page was loaded at its address).
    pub fn start_at(&mut self, place: Place) {
        self.history = place.history();
        self.start_place = Some(place);
    }

    /// The browser's Back or Forward asks for `place`. What is over the page closes first, as for
    /// Back anywhere else, and a session on screen keeps the frame where it is: the page then
    /// writes the place it stayed at again ([`AddressBar::follow`]).
    pub fn go_to_place(&mut self, place: &Place) {
        if !self.frame_showing() {
            return;
        }
        let Some(mut here) = self.place().filter(|here| here != place) else {
            return;
        };
        if let Some(steps) = here.steps_back_to(place) {
            for _ in 0..steps {
                let before = here.back.len();
                if !self.go_back() {
                    return;
                }
                let Some(now) = self.place().filter(|now| now.back.len() < before) else {
                    return;
                };
                here = now;
            }
            return;
        }
        if place.steps_back_to(&here) == Some(1) && self.history.next() == Some(place.route) {
            self.go_forward();
            return;
        }
        // An entry this history does not hold (Forward after a reload).
        self.account_menu = false;
        self.library.palette = None;
        self.follow_frame();
        let before = self.route();
        self.history = place.history();
        self.focus_nav();
        self.route_changed(before);
    }

    /// The first library after the app opened on a place ([`Self::start_at`]): a game's page is
    /// now drawn, so focus goes to its Play, as it does when the page is opened from a tile.
    pub(super) fn follow_start(&mut self, library: &LibraryState) {
        if !matches!(library, LibraryState::Ready { .. }) {
            return;
        }
        let Some(place) = self.start_place.take() else {
            return;
        };
        if self.route() == place.route && matches!(place.route, Route::Game(_)) {
            self.restore_route_focus();
        }
    }
}
