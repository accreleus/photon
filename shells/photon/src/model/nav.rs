//! Where the signed-in app is: the route on screen inside the frame, and the back/forward history
//! that led there. No GPUI, no player: the model owns a [`History`], the frame draws its
//! [`Route`], and every way of moving (a nav item, ⌘1…⌘4, ⌘[ / Escape, a controller's B or
//! bumpers, the automation driver) is one call here.
//!
//! The screens before sign-in (saved servers, add a server, sign in) and the session are not
//! routes: they take the whole window. A session drawn over the frame keeps the history, so
//! ending it comes back to the route it was launched from.

use uuid::Uuid;

/// A place inside the signed-in frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Route {
    /// The landing page: hero, highlights, Jump back in, Favourites (U3). A placeholder in U1.
    Home,
    /// Every app the account can play (U4 restyles it).
    Library,
    /// Search and the ⌘K palette (U4). A placeholder in U1.
    Search,
    /// The account pages (U10). A placeholder in U1.
    Account,
    /// One app's page (U5). A placeholder in U1.
    Game(Uuid),
}

impl Route {
    /// The nav destination this route lights up: a game page belongs to the library.
    pub const fn destination(self) -> Destination {
        match self {
            Route::Home => Destination::Home,
            Route::Library | Route::Game(_) => Destination::Library,
            Route::Search => Destination::Search,
            Route::Account => Destination::Account,
        }
    }

    /// The route's name, as the automation driver reports it (`state`'s `route`, the screen
    /// `kind`): `home`, `library`, `search`, `account`, `game`.
    pub const fn name(self) -> &'static str {
        match self {
            Route::Home => "home",
            Route::Library => "library",
            Route::Search => "search",
            Route::Account => "account",
            Route::Game(_) => "game",
        }
    }

    /// Where the route is in an address, after the browser build's `/play`: `` for Home,
    /// `/library`, `/search`, `/account`, `/game/<app id>`. The web client's own paths under
    /// `/app`, so `web/routes.js` maps one onto the other.
    pub fn address(self) -> String {
        match self {
            Route::Home => String::new(),
            Route::Library => "/library".to_owned(),
            Route::Search => "/search".to_owned(),
            Route::Account => "/account".to_owned(),
            Route::Game(app_id) => format!("/game/{app_id}"),
        }
    }

    /// The route an address names ([`Route::address`], a trailing slash allowed); `None` for one
    /// that names none.
    pub fn from_address(address: &str) -> Option<Route> {
        match address.strip_suffix('/').unwrap_or(address) {
            "" => Some(Route::Home),
            "/library" => Some(Route::Library),
            "/search" => Some(Route::Search),
            "/account" => Some(Route::Account),
            other => {
                let id = other.strip_prefix("/game/")?;
                Uuid::try_parse(id).ok().map(Route::Game)
            }
        }
    }
}

/// A top-level nav item of the frame, in the bar's order. ⌘1…⌘4 jump to them in this order; a
/// controller's bumpers step through them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Destination {
    Home,
    Library,
    Search,
    Account,
}

impl Destination {
    /// Every destination, in the bar's order.
    pub const ALL: [Destination; 4] = [
        Destination::Home,
        Destination::Library,
        Destination::Search,
        Destination::Account,
    ];

    /// The destinations the strip draws as nav items, in its order: Home and Library. Search is
    /// not one (the strip's search field is its entry: ⌘3 and ⌘K open the palette; the Search
    /// page is the palette's "Go to Search" and no-results rows, and the Go menu's "Search
    /// Page"), nor is Account (the avatar's menu has "Account settings"; ⌘4 and the Go menu
    /// reach it too).
    pub const STRIP: [Destination; 2] = [Destination::Home, Destination::Library];

    /// The destination `step` places along the bar from this one (a controller's bumpers): Home,
    /// Library, Account. Search has no item of its own, so from the Search page the bar steps as
    /// if it stood between Library and Account.
    pub fn step_in_strip(self, step: isize) -> Destination {
        let next = self.step(step);
        if next == Destination::Search {
            next.step(step.signum())
        } else {
            next
        }
    }

    /// The route a click on this nav item goes to.
    pub const fn route(self) -> Route {
        match self {
            Destination::Home => Route::Home,
            Destination::Library => Route::Library,
            Destination::Search => Route::Search,
            Destination::Account => Route::Account,
        }
    }

    /// What the nav item says.
    pub const fn label(self) -> &'static str {
        match self {
            Destination::Home => "Home",
            Destination::Library => "Library",
            Destination::Search => "Search",
            Destination::Account => "Account",
        }
    }

    /// Its keyboard shortcut's digit: ⌘1 for the first.
    pub fn digit(self) -> usize {
        Self::ALL.iter().position(|d| *d == self).unwrap_or(0) + 1
    }

    /// The destination `step` places along the bar from this one, wrapping round (a controller's
    /// bumpers: LB is `-1`, RB is `+1`).
    pub fn step(self, step: isize) -> Destination {
        let count = Self::ALL.len() as isize;
        let here = Self::ALL.iter().position(|d| *d == self).unwrap_or(0) as isize;
        Self::ALL[(here + step).rem_euclid(count) as usize]
    }
}

/// How many routes back (and forward) are kept. Older ones fall off the far end.
pub const HISTORY_LIMIT: usize = 50;

/// The route on screen, with what Back and Forward return to: a browser's history, which is what
/// the web client's frame has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    back: Vec<Route>,
    current: Route,
    forward: Vec<Route>,
}

impl History {
    /// A fresh history on `start`, with nothing to go back or forward to.
    pub fn new(start: Route) -> Self {
        History {
            back: Vec::new(),
            current: start,
            forward: Vec::new(),
        }
    }

    /// A history on `current` with `back` behind it, oldest first (at most [`HISTORY_LIMIT`], the
    /// newest kept), and nothing to go forward to.
    pub fn at(back: &[Route], current: Route) -> Self {
        History {
            back: back[back.len().saturating_sub(HISTORY_LIMIT)..].to_vec(),
            current,
            forward: Vec::new(),
        }
    }

    pub fn current(&self) -> Route {
        self.current
    }

    /// What Back returns to, oldest first.
    pub fn behind(&self) -> &[Route] {
        &self.back
    }

    /// The route Forward goes to.
    pub fn next(&self) -> Option<Route> {
        self.forward.last().copied()
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// Go to `route`. Going where you already are changes nothing (and returns `false`), so a
    /// second click on the lit nav item does not fill Back with copies. Otherwise the route on
    /// screen goes onto Back and Forward is cleared.
    pub fn navigate(&mut self, route: Route) -> bool {
        if route == self.current {
            return false;
        }
        push_bounded(&mut self.back, self.current);
        self.current = route;
        self.forward.clear();
        true
    }

    /// Back one route; `false` when there is none.
    pub fn back(&mut self) -> bool {
        let Some(previous) = self.back.pop() else {
            return false;
        };
        push_bounded(&mut self.forward, self.current);
        self.current = previous;
        true
    }

    /// Forward one route (undoing a Back); `false` when there is none.
    pub fn forward(&mut self) -> bool {
        let Some(next) = self.forward.pop() else {
            return false;
        };
        push_bounded(&mut self.back, self.current);
        self.current = next;
        true
    }

    /// Drop every route that is not `keep`, e.g. a game page whose app is gone from the library.
    /// When the route on screen goes, Back takes its place (or `fallback` when Back is empty).
    pub fn retain(&mut self, keep: impl Fn(Route) -> bool, fallback: Route) {
        self.back.retain(|route| keep(*route));
        self.forward.retain(|route| keep(*route));
        if !keep(self.current) {
            self.current = self.back.pop().unwrap_or(fallback);
        }
        // Removing routes can leave two equal neighbours (Library, Game, Library → Library,
        // Library); one Back press per visible change.
        self.back.dedup();
        if self.back.last() == Some(&self.current) {
            self.back.pop();
        }
        self.forward.dedup();
        if self.forward.last() == Some(&self.current) {
            self.forward.pop();
        }
    }
}

fn push_bounded(stack: &mut Vec<Route>, route: Route) {
    stack.push(route);
    if stack.len() > HISTORY_LIMIT {
        stack.remove(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigating_pushes_back_and_clears_forward() {
        let mut history = History::new(Route::Library);
        assert!(!history.can_go_back());
        assert!(history.navigate(Route::Home));
        assert!(history.navigate(Route::Search));
        assert_eq!(history.current(), Route::Search);
        assert!(history.back());
        assert_eq!(history.current(), Route::Home);
        assert!(history.can_go_forward());
        assert!(history.navigate(Route::Account));
        assert!(!history.can_go_forward(), "a new route drops Forward");
        assert!(history.back());
        assert_eq!(history.current(), Route::Home);
        assert!(history.back());
        assert_eq!(history.current(), Route::Library);
        assert!(!history.back(), "nothing before the first route");
        assert_eq!(history.current(), Route::Library);
    }

    #[test]
    fn every_route_has_an_address_that_names_it() {
        let game = Route::Game(Uuid::from_u128(7));
        for route in [
            Route::Home,
            Route::Library,
            Route::Search,
            Route::Account,
            game,
        ] {
            assert_eq!(Route::from_address(&route.address()), Some(route));
            assert_eq!(
                Route::from_address(&format!("{}/", route.address())),
                Some(route)
            );
        }
        assert_eq!(game.address(), "/game/00000000-0000-0000-0000-000000000007");
        for other in ["/game", "/game/", "/game/x", "/session/1", "library", "//"] {
            assert_eq!(Route::from_address(other), None, "{other}");
        }
    }

    #[test]
    fn going_where_you_are_is_not_a_step() {
        let mut history = History::new(Route::Library);
        assert!(!history.navigate(Route::Library));
        assert!(!history.can_go_back());
        let game = Route::Game(Uuid::from_u128(7));
        assert!(history.navigate(game));
        assert!(!history.navigate(game));
        assert!(history.back());
        assert_eq!(history.current(), Route::Library);
        assert!(!history.can_go_back());
    }

    #[test]
    fn forward_undoes_back() {
        let mut history = History::new(Route::Home);
        history.navigate(Route::Library);
        history.navigate(Route::Account);
        history.back();
        history.back();
        assert_eq!(history.current(), Route::Home);
        assert!(history.forward());
        assert_eq!(history.current(), Route::Library);
        assert!(history.forward());
        assert_eq!(history.current(), Route::Account);
        assert!(!history.forward());
    }

    #[test]
    fn history_is_bounded() {
        let mut history = History::new(Route::Home);
        for n in 0..(HISTORY_LIMIT as u128 * 2) {
            history.navigate(Route::Game(Uuid::from_u128(n)));
        }
        let mut steps = 0;
        while history.back() {
            steps += 1;
        }
        assert_eq!(steps, HISTORY_LIMIT);
    }

    #[test]
    fn retain_drops_routes_and_falls_back() {
        let gone = Route::Game(Uuid::from_u128(1));
        let mut history = History::new(Route::Library);
        history.navigate(gone);
        history.navigate(Route::Library);
        history.navigate(gone);
        history.retain(|route| route != gone, Route::Library);
        assert_eq!(history.current(), Route::Library);
        assert!(!history.can_go_back(), "Library, Library collapses to one");

        let mut history = History::new(gone);
        history.retain(|route| route != gone, Route::Home);
        assert_eq!(history.current(), Route::Home);
    }

    #[test]
    fn destinations_step_round_the_bar_and_name_their_shortcut() {
        assert_eq!(Destination::Home.step(-1), Destination::Account);
        assert_eq!(Destination::Account.step(1), Destination::Home);
        assert_eq!(Destination::Library.step(1), Destination::Search);
        let digits: Vec<usize> = Destination::ALL.iter().map(|d| d.digit()).collect();
        assert_eq!(digits, [1, 2, 3, 4]);
        // The strip has no Search item: the bumpers step over it.
        assert_eq!(
            Destination::STRIP,
            [Destination::Home, Destination::Library]
        );
        assert_eq!(Destination::Library.step_in_strip(1), Destination::Account);
        assert_eq!(Destination::Account.step_in_strip(-1), Destination::Library);
        assert_eq!(Destination::Account.step_in_strip(1), Destination::Home);
        assert_eq!(Destination::Search.step_in_strip(1), Destination::Account);
        assert_eq!(Destination::Search.step_in_strip(-1), Destination::Library);
        assert_eq!(
            Route::Game(Uuid::nil()).destination(),
            Destination::Library,
            "a game page lights Library"
        );
    }
}
