//! The library's behaviour on the model: the person's choices (search, kind, sort, genre), the
//! optimistic favourite, the A–Z index's jumps, the ⌘K palette, the play history the sorts read,
//! and the Steam warm heartbeat. The rules are [`super::library`]'s; this file holds the state and
//! connects it to the runtime and the screen.

use std::collections::HashMap;

use quasar_client_core::player::{
    AccountAction, AccountStatus, LibraryItem, LibraryState, PlayHistoryEntry, PlayerAction,
    PlayerState,
};
use uuid::Uuid;

use super::library::{
    self, Choices, Extras, ExtrasMap, KindFilter, PaletteCommand, PaletteTarget, PendingFavourite,
    Play, SortMode, SteamWarm, Title,
};
use super::nav::Route;
use super::{AppModel, Event, FocusTarget};
use crate::elements;

/// What the view must do with the grid's scroll position on its next frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrollRequest {
    /// Back to the top (a new search, sort or filter replaces the list).
    Top,
    /// To this letter's first section (the index).
    Letter(char),
    /// Bring this element into view (focus moved to a tile off screen).
    Reveal(String),
}

/// The palette while it is open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PaletteUi {
    pub(super) query: String,
    pub(super) selected: usize,
    /// How many times a key or a pad moved the selection: the view scrolls the selected row
    /// into view on a move only, never for a hover, a click or a wheel scroll.
    pub(super) moves: u64,
}

/// The library's state on the model.
pub(super) struct LibraryUi {
    pub(super) choices: Choices,
    /// Favourites toggled whose answer the library does not show yet.
    pub(super) pending: HashMap<Uuid, PendingFavourite>,
    pub(super) palette: Option<PaletteUi>,
    pub(super) steam: SteamWarm,
    /// The grid's width, as the view last laid it out (`None`: not yet).
    pub(super) grid_width: Option<f32>,
    /// A favourite the server did not take.
    pub(super) notice: Option<String>,
    pub(super) scroll: Option<ScrollRequest>,
    /// A launch was asked for at this time and has not shown a session or a problem yet: the
    /// heartbeat holds (a beat between two capacity retries would start a parked Steam).
    pub(super) launching_since_ms: Option<i64>,
    /// The play history was asked for this runtime.
    pub(super) history_asked: bool,
    /// The library's load for this sign-in (or Home's Retry) has ended (loaded or failed). The heartbeat
    /// waits for it: core's player runs one request at a time, and a beat queued ahead of the
    /// load (the server can take 100 ms over it) would hold the first titles back.
    pub(super) settled: bool,
    /// The window is visible (AppKit's occlusion state; assumed at start).
    pub(super) window_visible: bool,
    /// The last favourite toggle's sequence number (`PendingFavourite::seq`).
    pub(super) favourite_seq: u64,
}

impl Default for LibraryUi {
    fn default() -> Self {
        LibraryUi {
            choices: Choices::default(),
            pending: HashMap::new(),
            palette: None,
            steam: SteamWarm::default(),
            grid_width: None,
            notice: None,
            scroll: None,
            launching_since_ms: None,
            history_asked: false,
            settled: false,
            window_visible: true,
            favourite_seq: 0,
        }
    }
}

/// How long a launch may hold the heartbeat without showing a session or a problem.
const LAUNCH_HOLD_MS: i64 = 180_000;

impl LibraryUi {
    /// A new runtime: nothing chosen carries over from another server.
    pub(super) fn reset(&mut self) {
        let visible = self.window_visible;
        let width = self.grid_width;
        *self = LibraryUi::default();
        self.window_visible = visible;
        self.grid_width = width;
    }
}

/// The library's titles as the person sees them (an optimistic favourite included), and the
/// extras once the library and the play history have both loaded.
pub(super) fn titles_and_extras(
    state: &PlayerState,
    pending: &HashMap<Uuid, PendingFavourite>,
) -> (Vec<Title>, Option<ExtrasMap>) {
    let LibraryState::Ready { items, .. } = &state.library else {
        return (Vec::new(), None);
    };
    let history = &state.account.play_history;
    let history = (history.status == AccountStatus::Ready)
        .then_some(history.value.as_deref())
        .flatten();
    titles_and_extras_of(items, history, pending)
}

/// [`titles_and_extras`] from the library's items and the play history (`None` until it has
/// loaded, or when it failed).
pub fn titles_and_extras_of(
    items: &[LibraryItem],
    history: Option<&[PlayHistoryEntry]>,
    pending: &HashMap<Uuid, PendingFavourite>,
) -> (Vec<Title>, Option<ExtrasMap>) {
    let titles = items
        .iter()
        .map(|item| Title {
            id: item.id,
            name: item.name.clone(),
            description: item.description.clone(),
            kind: item.kind.clone(),
            favourite: pending
                .get(&item.id)
                .map_or(item.favourite, |pending| pending.shown),
            external_source: item.external_source.clone(),
            parent_app_id: item.parent_app_id,
        })
        .collect();
    let extras = history.map(|entries| {
        let played: HashMap<Uuid, Play> = entries
            .iter()
            .map(|entry| {
                (
                    entry.app_id,
                    Play {
                        last_played_ms: entry.last_played_at_unix_ms,
                        total_seconds: entry.total_seconds,
                    },
                )
            })
            .collect();
        items
            .iter()
            .map(|item| {
                (
                    item.id,
                    Extras {
                        genres: item.genres.clone(),
                        added_at_ms: item.added_at_unix_ms,
                        play: played.get(&item.id).copied(),
                    },
                )
            })
            .collect()
    });
    (titles, extras)
}

impl AppModel {
    // --- choices -----------------------------------------------------------------------------

    /// The search field changed: the grid filters as the person types.
    pub fn library_query_changed(&mut self, text: &str) {
        if self.library.choices.query != text {
            text.clone_into(&mut self.library.choices.query);
            self.library.scroll = Some(ScrollRequest::Top);
        }
    }

    /// The library's choices now (for the driver and the tests).
    pub fn library_choices(&self) -> &Choices {
        &self.library.choices
    }

    fn set_kind(&mut self, kind: KindFilter) {
        self.library.choices.kind = kind;
        self.library.scroll = Some(ScrollRequest::Top);
    }

    fn set_sort(&mut self, sort: SortMode) {
        self.library.choices.sort = sort;
        self.library.scroll = Some(ScrollRequest::Top);
    }

    fn set_genre(&mut self, genre: Option<String>) {
        self.library.choices.genre = genre;
        self.library.scroll = Some(ScrollRequest::Top);
    }

    /// The grid's width as the view laid it out: how many columns the focus map uses.
    pub fn set_grid_width(&mut self, width: Option<f32>) {
        if width.is_some() {
            self.library.grid_width = width;
        }
    }

    /// AppKit reported the window visible or hidden (covered, minimized, another Space): the
    /// heartbeat holds while it is hidden.
    pub fn window_visible_changed(&mut self, visible: bool) {
        self.library.window_visible = visible;
    }

    /// What the view must do with the grid's scroll position, once.
    pub fn take_scroll_request(&mut self) -> Option<ScrollRequest> {
        self.library.scroll.take()
    }

    /// Focus moved to `id`: if it is a library tile or one of Home's elements, bring it into view
    /// (Home scrolls down to its section, and along a rail to its tile). The tile may be outside the
    /// rows the grid built (it builds only those near the viewport), so its focus handle is in no
    /// element yet: the view scrolls first (`view::apply_scroll`, before the next render builds
    /// the rows there), then takes focus on that frame (`take_focus`).
    pub fn reveal(&mut self, id: &str) {
        if id.starts_with("home.") {
            self.home.focus = Some(id.to_owned());
        }
        self.note_route_focus(id);
        if id.starts_with("library.app.") || id.starts_with("home.") || id.starts_with("game.") {
            self.library.scroll = Some(ScrollRequest::Reveal(id.to_owned()));
            self.want_focus = Some(FocusTarget::Element(id.to_owned()));
        }
    }

    // --- the library's elements --------------------------------------------------------------

    /// Press one of the library's elements (`activate` routes them here). `None`: not one of
    /// them.
    pub(super) fn activate_library(
        &mut self,
        target: &elements::Target,
    ) -> Option<Result<(), String>> {
        use elements::Target;
        Some(match target {
            Target::Open(app_id) => {
                self.navigate(Route::Game(*app_id));
                Ok(())
            }
            Target::Favourite(app_id) => self.toggle_favourite(*app_id),
            Target::Kind(kind) => {
                self.set_kind(*kind);
                Ok(())
            }
            Target::Sort(sort) => {
                self.set_sort(*sort);
                Ok(())
            }
            Target::Genre(slug) => {
                let genre = self.runtime().and_then(|runtime| {
                    let state = runtime.snapshot().state;
                    let (titles, extras) = titles_and_extras(&state, &self.library.pending);
                    library::top_genres(&titles, extras.as_ref())
                        .into_iter()
                        .find(|genre| elements::genre_slug(genre) == *slug)
                });
                match genre {
                    Some(genre) => {
                        // A second press on the chosen genre clears it.
                        let chosen = self.library.choices.genre.as_deref() == Some(genre.as_str());
                        self.set_genre((!chosen).then_some(genre));
                        Ok(())
                    }
                    None => Err(format!("no genre \"{slug}\" on this screen")),
                }
            }
            Target::Fixed(elements::LIBRARY_GENRE_ALL) => {
                self.set_genre(None);
                Ok(())
            }
            Target::Fixed(elements::LIBRARY_EMPTY_ACTION) => {
                self.undo_filters();
                Ok(())
            }
            Target::Letter(letter) => {
                self.library.scroll = Some(ScrollRequest::Letter(*letter));
                Ok(())
            }
            Target::PaletteItem(index) => self.run_palette_item(*index, false),
            _ => return None,
        })
    }

    /// The empty state's button: back to everything (the search, the genre and the kind).
    fn undo_filters(&mut self) {
        let choices = &mut self.library.choices;
        choices.query.clear();
        choices.genre = None;
        choices.kind = KindFilter::All;
        self.library.scroll = Some(ScrollRequest::Top);
        // The Search page's field; the Library has none, so its first kind (All).
        let to = if self.route() == Route::Search {
            elements::LIBRARY_SEARCH.to_owned()
        } else {
            elements::kind_choice(KindFilter::All)
        };
        self.want_focus = Some(FocusTarget::Element(to));
    }

    // --- the favourite -----------------------------------------------------------------------

    /// Toggle `app_id`'s favourite: the heart moves now, the request goes to the worker, and when
    /// it answers the heart shows what core's library says (the toggle, or the value before it
    /// when the server refused it; core rolls it back). A refusal is said on the library.
    pub fn toggle_favourite(&mut self, app_id: Uuid) -> Result<(), String> {
        let runtime = self.runtime().ok_or_else(|| "no runtime".to_owned())?;
        let state = runtime.snapshot().state;
        let LibraryState::Ready { items, .. } = &state.library else {
            return Err("the library has not loaded".into());
        };
        let item = items
            .iter()
            .find(|item| item.id == app_id)
            .ok_or_else(|| format!("app {app_id} is not in the library"))?;
        let shown = self
            .library
            .pending
            .get(&app_id)
            .map_or(item.favourite, |pending| pending.shown);
        let wanted = !shown;
        self.library.favourite_seq += 1;
        let seq = self.library.favourite_seq;
        self.library.pending.insert(
            app_id,
            PendingFavourite {
                shown: wanted,
                seq,
                answered_at: None,
            },
        );
        self.library.notice = None;
        self.on_worker(move |player| {
            player.dispatch(PlayerAction::SetFavourite {
                app_id,
                favourite: wanted,
            });
            Event::FavouriteAnswered {
                app_id,
                seq,
                wanted,
                now: player.favourite(app_id),
            }
        });
        Ok(())
    }

    /// The worker answered a favourite toggle. Only the answer to the app's latest toggle counts
    /// (an earlier one is superseded by a toggle still out). The heart then shows core's value
    /// until the next publish (the worker publishes right after the job); a value other than the
    /// one asked for is a refusal core rolled back, and the library says so.
    pub(super) fn favourite_answered(
        &mut self,
        app_id: Uuid,
        seq: u64,
        wanted: bool,
        now: Option<bool>,
    ) {
        let publishes = self
            .runtime()
            .map_or(0, |runtime| runtime.snapshot().publishes);
        let Some(pending) = self.library.pending.get_mut(&app_id) else {
            return;
        };
        if pending.seq != seq {
            return;
        }
        let now = now.unwrap_or(!wanted);
        pending.shown = now;
        pending.answered_at = Some(publishes);
        if now != wanted {
            self.library.notice = Some(
                "Couldn't update the favourite. The server did not take it; try again.".to_owned(),
            );
        }
    }

    /// A publish arrived (`publishes`): every answered toggle answered before it expires, and the
    /// library's own value shows again. A toggle still out stays (a library reload published
    /// meanwhile does not undo the heart the person just pressed).
    pub(super) fn expire_favourites(&mut self, publishes: u64) {
        self.library
            .pending
            .retain(|_, pending| match pending.answered_at {
                None => true,
                Some(at) => at >= publishes,
            });
    }

    // --- the palette -------------------------------------------------------------------------

    /// ⌘K, the palette's keys, a click outside it.
    pub fn palette_command(&mut self, command: PaletteCommand) {
        // ⌘K (and any palette key) closes the account menu: one layer over the page at a time.
        self.account_menu = false;
        match command {
            PaletteCommand::Toggle if self.library.palette.is_some() => self.close_palette(),
            PaletteCommand::Toggle => {
                self.open_palette();
            }
            PaletteCommand::Open => {
                if !self.palette_open() {
                    self.open_palette();
                }
            }
            PaletteCommand::Close => self.close_palette(),
            PaletteCommand::Up => {
                if let Some(palette) = self.library.palette.as_mut() {
                    palette.selected = palette.selected.saturating_sub(1);
                    palette.moves += 1;
                }
            }
            PaletteCommand::Down => {
                let rows = self.palette_rows();
                if let Some(palette) = self.library.palette.as_mut() {
                    palette.selected = (palette.selected + 1).min(rows.saturating_sub(1));
                    palette.moves += 1;
                }
            }
            PaletteCommand::Run | PaletteCommand::Play => {
                let selected = self
                    .library
                    .palette
                    .as_ref()
                    .map(|palette| palette.selected);
                if let Some(selected) = selected {
                    let play = command == PaletteCommand::Play;
                    if let Err(refused) = self.run_palette_item(selected, play) {
                        crate::log_line!("photon: the palette's Return did nothing: {refused}");
                    }
                }
            }
        }
    }

    /// Open the palette (inside the frame only), fresh: an empty query, the first row selected,
    /// focus in its field.
    pub fn open_palette(&mut self) -> bool {
        // Not under Couch mode's prompt, which is drawn over it and takes Back first (#90).
        if !self.frame_showing() || self.couch_prompt {
            return false;
        }
        self.library.palette = Some(PaletteUi::default());
        self.want_focus = Some(FocusTarget::Element(elements::PALETTE_SEARCH.to_owned()));
        true
    }

    /// Close the palette; focus goes back to the lit nav item.
    pub fn close_palette(&mut self) {
        if self.library.palette.take().is_some() {
            let id = elements::nav_item(self.route().destination());
            self.want_focus = Some(FocusTarget::Element(id.to_owned()));
        }
    }

    /// The palette is open.
    pub fn palette_open(&self) -> bool {
        self.library.palette.is_some()
    }

    /// Whether the palette is the visible top layer on screen: inside the frame, open, and not
    /// covered by Couch mode's prompt or on-screen keyboard.
    pub fn palette_visible(&self) -> bool {
        self.frame_showing()
            && self.palette_open()
            && !self.couch_prompt_open()
            && !self.keyboard_open()
    }

    /// Window-level Escape fallback (issue #100): closes a visible palette and returns whether it
    /// did so, so the view consumes the key only then and propagates it otherwise.
    pub fn escape_palette(&mut self) -> bool {
        if !self.palette_visible() {
            return false;
        }
        self.close_palette();
        true
    }

    /// The palette's field changed: the results follow, the first row selected.
    pub fn palette_query_changed(&mut self, text: &str) {
        if let Some(palette) = self.library.palette.as_mut() {
            text.clone_into(&mut palette.query);
            palette.selected = 0;
        }
    }

    /// The palette's groups for its query now.
    pub(super) fn palette_groups(&self) -> Option<Vec<library::PaletteGroup>> {
        let palette = self.library.palette.as_ref()?;
        let runtime = self.runtime()?;
        let state = runtime.snapshot().state;
        let (titles, extras) = titles_and_extras(&state, &self.library.pending);
        // The recent games are Home's Jump back in, its order and its cap.
        let history = &state.account.play_history;
        let recent: Vec<Uuid> = match (&state.library, history.value.as_deref()) {
            (LibraryState::Ready { items, .. }, Some(entries))
                if history.status == AccountStatus::Ready =>
            {
                super::home::jump_back(items, entries)
                    .into_iter()
                    .map(|(item, _)| item.id)
                    .collect()
            }
            _ => Vec::new(),
        };
        Some(library::palette(
            &palette.query,
            &titles,
            extras.as_ref(),
            &recent,
            self.clock.unix_ms(),
        ))
    }

    fn palette_rows(&self) -> usize {
        self.palette_groups().map_or(0, |groups| {
            groups.iter().map(|group| group.items.len()).sum()
        })
    }

    /// Go where the palette's `index`-th row goes, and close it. `play` (⌘Return): a game row
    /// plays the game instead of opening its page, by the tile's rule (`tile_play`: its own last
    /// settings, else the server's pick), through the launch guard.
    fn run_palette_item(&mut self, index: usize, play: bool) -> Result<(), String> {
        let query = self
            .library
            .palette
            .as_ref()
            .map(|palette| palette.query.trim().to_owned())
            .unwrap_or_default();
        let target = self
            .palette_groups()
            .ok_or_else(|| "the palette is not open".to_owned())?
            .into_iter()
            .flat_map(|group| group.items)
            .nth(index)
            .map(|item| item.target)
            .ok_or_else(|| format!("no palette row {index}"))?;
        self.library.palette = None;
        match target {
            PaletteTarget::Game(app_id) if play => {
                // The palette is gone; focus goes back to the lit nav item, so a refused launch
                // (said in a toast) leaves the person where they were.
                let nav = elements::nav_item(self.route().destination());
                self.want_focus = Some(FocusTarget::Element(nav.to_owned()));
                // Its Cancel comes back to the page under the palette: the tile that page
                // remembers, else its lit nav item (U7, #106), never its Play.
                // Should that tile go meanwhile, its lit nav item.
                let back = self.remembered_tile().unwrap_or_else(|| nav.to_owned());
                self.pressing_play_or(Some(back), Some(nav.to_owned()), |model| {
                    model.tile_play(app_id)
                })?;
            }
            PaletteTarget::Game(app_id) => {
                self.navigate(Route::Game(app_id));
            }
            PaletteTarget::Route(route) => {
                self.navigate(route);
                if route == Route::Search {
                    self.want_focus =
                        Some(FocusTarget::Element(elements::LIBRARY_SEARCH.to_owned()));
                }
            }
            // From a query that matched nothing: the page, with the query already in its field.
            PaletteTarget::SearchPage => {
                self.navigate(Route::Search);
                self.library_query_changed(&query);
                self.want_focus = Some(FocusTarget::Element(elements::LIBRARY_SEARCH.to_owned()));
            }
        }
        Ok(())
    }

    /// The tile the route on screen remembers as focused last (a library or Search tile, a Home
    /// rail's, a game page's More like this), if any.
    fn remembered_tile(&self) -> Option<String> {
        let route = self.route();
        let id = match route {
            Route::Home => self.home.focus.clone(),
            _ => self.game.focus.get(&route).cloned(),
        }?;
        matches!(
            elements::Target::parse(&id),
            Some(elements::Target::Open(_) | elements::Target::HomeTile(..))
        )
        .then_some(id)
    }

    // --- the play history and the heartbeat ----------------------------------------------------

    /// After a new published state: ask for the play history once the library has loaded (the
    /// sorts and captions read it), settle answered favourites, and see whether a launch is still
    /// holding the heartbeat.
    pub(super) fn follow_library(
        &mut self,
        state: &PlayerState,
        publishes: u64,
        starts_finished: u64,
    ) {
        if !self.library.history_asked && matches!(state.library, LibraryState::Ready { .. }) {
            if let Some(runtime) = self.runtime() {
                self.library.history_asked = true;
                runtime.dispatch(PlayerAction::Account(AccountAction::LoadPlayHistory));
            }
        }
        self.expire_favourites(publishes);
        // A session or a problem from before the launch is no answer to it.
        if (state.session.is_some() || state.problem.is_some())
            && !self.live.launch_out(starts_finished)
        {
            self.library.launching_since_ms = None;
        }
    }

    /// A launch was asked for: hold the heartbeat until it shows a session or a problem.
    pub(super) fn launch_asked(&mut self) {
        self.library.launching_since_ms = Some(self.clock.unix_ms());
    }

    /// The heartbeat, from the model's refresh: whether the library is open now, and a beat when
    /// one is due.
    ///
    /// "Open" is the web client's rule mapped onto this app. Its heartbeat is mounted in
    /// `AppLayout`, which wraps exactly `/app` (Home), `/app/library` and `/app/game/:id`; here
    /// those are `Route::Home`, `Route::Library`, `Route::Game`, and `Route::Search`, which is the
    /// library's grid ranked by the search field (the web client's search lives in that layout's
    /// topbar). Account, the session and every screen outside the frame are outside it, as the
    /// web client's account and session pages are. It pauses while the page is hidden
    /// (`document.hidden`): here, while the window is not visible (covered, minimized, another
    /// Space); a window that is visible but not key still counts, as a visible background tab
    /// does. A launch in flight holds it (`SteamWarmHeartbeat paused={launching}`). The first
    /// beat waits for the library's first load to end (`LibraryUi::settled`).
    pub(super) fn steam_warm_tick(&mut self, state: &PlayerState) {
        if matches!(
            state.library,
            LibraryState::Ready { .. } | LibraryState::Failed
        ) {
            self.library.settled = true;
        }
        let now = self.clock.unix_ms();
        if let Some(since) = self.library.launching_since_ms {
            if now - since > LAUNCH_HOLD_MS {
                self.library.launching_since_ms = None;
            }
        }
        let open = self.library.window_visible
            && self.library.settled
            && self.library.launching_since_ms.is_none()
            && matches!(
                self.route(),
                Route::Home | Route::Library | Route::Search | Route::Game(_)
            )
            && self.frame_showing();
        if self.library.steam.step(now, open) {
            if let Some(runtime) = self.runtime() {
                runtime.dispatch(PlayerAction::Account(AccountAction::KeepSteamWarm {
                    now_unix_ms: now,
                }));
            }
        }
    }
}
