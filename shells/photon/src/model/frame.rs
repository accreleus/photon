//! The signed-in frame's behaviour on the model: which route is on screen and how it changes
//! (nav items, shortcuts, Back and Forward, a controller), what an element id does when it is
//! activated without a click (a controller's A, the automation driver), and the controller poll
//! that drives the UI while no session is on screen.
//!
//! The rules themselves are pure and live beside this: [`super::nav`] (routes and history),
//! [`super::spatial`] (where an arrow moves focus) and [`super::ui_input`] (a pad's presses as UI
//! input). This file only connects them to the model.

use quasar_client_core::timing::{Duration, Instant};

use quasar_client_core::player::{AuthenticationState, LibraryState};
use uuid::Uuid;

use super::library::PaletteCommand;
use super::nav::{Destination, History, Route};
use super::spatial::Direction;
use super::ui_input::UiInput;
use super::{AppModel, Event, FocusTarget};
use crate::elements::{self, Target};
use crate::epoch::Tagged;
use crate::screens::Screen;

/// Where a fresh sign-in lands: Home, as the web client lands on `/app`.
pub const START_ROUTE: Route = Route::Home;

/// How often the UI reads the controllers while one is connected: 125 Hz, a Bluetooth pad's own
/// report rate. A press waits for the next read, then draws at once (`view::GpuiHost`); at 16 ms
/// the wait alone was up to a refresh at 60 Hz (council round 3: the catalogue walk's
/// press-to-motion p50 25 ms, p95 35 ms with the read every 16 ms). A read is a few property
/// reads per pad, and it runs only while a pad is connected and the window is key.
pub const UI_PAD_POLL: Duration = Duration::from_millis(8);
/// The poll once the pads have been still for [`UI_PAD_QUIET_POLLS`] reads (about a second): a
/// refresh at 60 Hz, so an idle pad on a key window does not wake the app 125 times a second. The
/// first change goes back to [`UI_PAD_POLL`].
pub const UI_PAD_RESTING_POLL: Duration = Duration::from_millis(16);
/// Reads at [`UI_PAD_POLL`] with nothing changed on any pad before the poll rests.
pub const UI_PAD_QUIET_POLLS: u32 = 125;
/// How often it looks for a controller while none is connected.
pub const UI_PAD_IDLE_POLL: Duration = Duration::from_millis(500);

/// What the view must do on its next frame for the controller (it owns GPUI focus).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiCommand {
    /// Move focus from the focused element, by the screen's [`super::spatial::FocusMap`].
    Move(Direction),
    /// Activate the focused element ([`AppModel::activate`]).
    Activate,
    /// X: Play the focused element's game ([`AppModel::pad_play`]).
    Play,
    /// Menu / Start: the focused element's game's actions ([`AppModel::pad_game_actions`]).
    GameActions,
}

/// The UI's controller poll: running or not, and which run a tick belongs to.
#[derive(Default)]
pub(super) struct UiPadPoll {
    pub(super) running: bool,
    pub(super) generation: u64,
    /// The pads as the last read found them.
    last: Vec<quasar_client_core::input::GamepadSnapshot>,
    /// Reads in a row that found them unchanged and asked nothing of the UI.
    quiet: u32,
}

impl UiPadPoll {
    /// The wait before the next read, after one that found `pads` and asked for `acted` inputs.
    fn next_wait(
        &mut self,
        pads: &[quasar_client_core::input::GamepadSnapshot],
        acted: bool,
    ) -> Duration {
        if pads.is_empty() {
            self.last.clear();
            self.quiet = 0;
            return UI_PAD_IDLE_POLL;
        }
        if acted || self.last.as_slice() != pads {
            self.last = pads.to_vec();
            self.quiet = 0;
        } else {
            self.quiet = self.quiet.saturating_add(1);
        }
        if self.quiet >= UI_PAD_QUIET_POLLS {
            UI_PAD_RESTING_POLL
        } else {
            UI_PAD_POLL
        }
    }
}

impl AppModel {
    // --- routes ------------------------------------------------------------------------------

    /// The route on screen inside the frame (also while a session covers it).
    pub fn route(&self) -> Route {
        self.history.current()
    }

    pub fn can_go_back(&self) -> bool {
        self.history.can_go_back()
    }

    pub fn can_go_forward(&self) -> bool {
        self.history.can_go_forward()
    }

    /// Go to `route`; focus follows to its nav item, so the keyboard stays inside the frame and
    /// a second press of the same shortcut does nothing new. Returns whether the route changed
    /// (not when the frame is not on screen, or `route` is already the one on screen).
    ///
    /// What is over the page closes, whether the route changes or not: the account menu, and the
    /// palette (a Go shortcut pressed under it goes there as picking its row does, issue #90).
    pub fn navigate(&mut self, route: Route) -> bool {
        if !self.frame_showing() {
            return false;
        }
        self.account_menu = false;
        self.library.palette = None;
        // A frame that came back (a session ended) since the last publish is followed first, so
        // its return handling cannot run after this route change and undo its focus.
        self.follow_frame();
        let before = self.route();
        if before != route {
            self.forget_route_focus(route);
        }
        let moved = self.history.navigate(route);
        self.focus_nav();
        self.route_changed(before);
        moved
    }

    /// A nav item, a ⌘1…⌘4 shortcut. Returns whether the route changed.
    pub fn go_to(&mut self, destination: Destination) -> bool {
        self.navigate(destination.route())
    }

    /// Back one route (⌘[, Escape, a controller's B, the bar's back button). Returns whether
    /// there was one.
    pub fn go_back(&mut self) -> bool {
        // The on-screen keyboard is modal over every screen (including the palette when opened on
        // its search field): Back closes it first, before the palette and before history.
        if self.keyboard_open() {
            self.keyboard_input(super::keyboard::Input::Close);
            return true;
        }
        // Couch mode's prompt over Home is the top layer: Back closes it.
        if self.couch_prompt_back() {
            return true;
        }
        // The palette is the top layer over the frame: Back closes it, whatever has focus (a Go
        // shortcut or a click can leave it drawn with its field unfocused, issue #90).
        if self.escape_palette() {
            return true;
        }
        // The launch options panel is the top layer: Back (Escape, B) closes it first.
        if self.frame_showing() && self.close_launch_options() {
            return true;
        }
        // So is a dialog over the Account page.
        if self.frame_showing() && self.close_account_dialog() {
            return true;
        }
        // Then a section's card opened over the list on a compact width: back to the list.
        if self.frame_showing() && self.account_to_list() {
            return true;
        }
        // Then the account menu, focus back on its avatar.
        if self.frame_showing() && self.close_account_menu() {
            self.want_focus = Some(FocusTarget::Element(elements::FRAME_ACCOUNT.to_owned()));
            return true;
        }
        // Then a refused launch's toast (§3.2: an error stays until it is dismissed).
        if self.frame_showing() && self.toast_shown() && self.dismiss_toast() {
            return true;
        }
        if self.frame_showing() {
            self.follow_frame();
        }
        // Nothing over the page left to close: at Home's root in Couch mode, Back offers to leave.
        if self.couch_back() {
            return true;
        }
        let before = self.route();
        let moved = self.frame_showing() && self.history.back();
        if moved {
            self.focus_nav();
            self.route_changed(before);
        }
        moved
    }

    /// An Escape that no control used: one step back, as a controller's B does on the screen that
    /// is drawn. Returns whether it did anything.
    ///
    /// It closes the top layer first, so with a dialog, a menu or the palette open it closes that
    /// and nothing behind it moves. It differs from B in what makes it a key and not a controller:
    ///
    /// - no focus ring appears;
    /// - the on-screen keyboard closes, as its own Escape does (B deletes a character there);
    /// - a sign-in in flight keeps its screen ([`Self::form_escape`]);
    /// - a failure card that has just appeared is not dismissed yet, as by its own Escape
    ///   (`card_armed`): the key may have been meant for the game.
    ///
    /// In a session, past its loader and with no failure card, it does nothing: Escape is the
    /// game's there, or the host's to give a meaning to.
    pub fn unclaimed_escape(&mut self) -> bool {
        if self.keyboard_open() {
            self.keyboard_input(super::keyboard::Input::Close);
            return true;
        }
        if self.form_showing() {
            return self.form_escape();
        }
        if self.frame_showing() {
            return self.go_back();
        }
        match self.screen() {
            Screen::Session(session) if session.failure.is_some() => {
                self.card_armed().is_ok() && self.failure_back()
            }
            Screen::Session(session) if session.loader.is_some() => self.cancel_launch(),
            _ => false,
        }
    }

    /// Forward one route (⌘]). Returns whether there was one.
    pub fn go_forward(&mut self) -> bool {
        if self.frame_showing() {
            self.follow_frame();
        }
        let before = self.route();
        let moved = self.frame_showing() && self.history.forward();
        if moved {
            // A page change closes the palette, as a Go shortcut does (#90).
            if self.palette_open() {
                self.close_palette();
            }
            self.focus_nav();
            self.route_changed(before);
        }
        moved
    }

    /// The nav destination `step` places along the bar (a controller's bumpers).
    pub fn step_section(&mut self, step: isize) {
        let next = self.history.current().destination().step_in_strip(step);
        let _ = self.go_to(next);
    }

    /// Drop every game page whose app is no longer in the library from the history (the route on
    /// screen falls back to the route before it, or the library), once the library has loaded.
    fn prune_history(&mut self) {
        let Some(runtime) = self.runtime() else {
            return;
        };
        let state = runtime.snapshot().state;
        let LibraryState::Ready { items, .. } = &state.library else {
            return;
        };
        let ids: std::collections::HashSet<Uuid> = items.iter().map(|item| item.id).collect();
        self.history.retain(
            |route| match route {
                Route::Game(id) => ids.contains(&id),
                _ => true,
            },
            Route::Library,
        );
    }

    /// Whether `route` is still one the frame can show: not a game page whose app has left the
    /// loaded library (what [`Self::prune_history`] drops).
    pub(super) fn route_in_library(&self, route: Route) -> bool {
        let Route::Game(app_id) = route else {
            return true;
        };
        let Some(runtime) = self.runtime() else {
            return true;
        };
        match &runtime.snapshot().state.library {
            LibraryState::Ready { items, .. } => items.iter().any(|item| item.id == app_id),
            _ => true,
        }
    }

    /// Start a fresh history on [`START_ROUTE`]: a new server, a new sign-in. Until the first
    /// library is loaded, on the place the app was started at ([`AppModel::start_at`]).
    pub(super) fn reset_navigation(&mut self) {
        self.history = match &self.start_place {
            Some(place) => place.history(),
            None => History::new(START_ROUTE),
        };
    }

    /// After a new published state: when the frame has just come on screen (a sign-in, a
    /// session ending), focus its lit nav item, so the frame's shortcuts and arrows work at once.
    /// A field's focus asked for by the screens before it (the sign-in's e-mail) is moot then.
    pub(super) fn follow_frame(&mut self) {
        self.prune_history();
        let showing = self.frame_showing();
        // The frame just left the screen (a session): forget every pad's state at once, not at
        // the poll's next tick, so a button held in the game is not read as a new press after it.
        if !showing && self.frame_shown {
            self.stop_ui_pad_poll();
            self.left_on = Some(self.route());
            // A session (or a sign-out) took the frame: the password fields do not wait for it.
            if self.route() == Route::Account {
                self.account_left();
            }
        }
        // The palette belongs to the frame: a session or a sign-out takes it away.
        if !showing {
            self.library.palette = None;
        }
        let element_asked = matches!(self.want_focus, Some(FocusTarget::Element(_)));
        let came_back = showing && !self.frame_shown;
        // Back on the route the frame left on: its focus and its data. A route that changed
        // meanwhile has had its own handling (`navigate`, `go_back` run this first).
        let returned = came_back && self.left_on.is_none_or(|left| left == self.route());
        if came_back {
            self.left_on = None;
        }
        if returned && !element_asked {
            self.focus_nav();
        }
        self.frame_shown = showing;
        // Back on the library or search: focus goes back to the tile focused there.
        if returned && !element_asked && matches!(self.route(), Route::Library | Route::Search) {
            self.restore_route_focus();
        }
        // Back on Home (a session ended, the window's frame came back): what was played changes
        // the highlights and the history at once, and focus goes back where it was.
        if returned && self.route() == Route::Home {
            self.home_refresh(true);
            if !element_asked {
                self.restore_home_focus();
            }
        }
        // Opened on the Account page by its address: its first entry, which no route change made.
        if returned && self.route() == Route::Account && self.start_place.is_some() {
            self.account_enter();
        }
        // Back on a game page: its history line changed, and focus goes back to Play.
        if let (true, Route::Game(app_id)) = (returned, self.route()) {
            self.game_refresh(app_id, true);
            if !element_asked {
                self.restore_route_focus();
            }
        }
    }

    /// Whether the strip's account menu (Change server, Sign out) is open.
    pub fn account_menu_open(&self) -> bool {
        self.account_menu
    }

    /// Close the account menu; whether it was open.
    pub fn close_account_menu(&mut self) -> bool {
        std::mem::take(&mut self.account_menu)
    }

    /// Focus left the account menu (Tab past its last item, a click elsewhere, the window losing
    /// focus): it closes. `focused` is the element focus is on; the avatar and the menu's own
    /// items keep it open.
    pub fn account_menu_focus_moved(&mut self, focused: Option<&str>) {
        // `None` is unknown (GPUI answers it for a focused element of an unchanged view), not
        // "left": a click outside and the window losing focus close the menu on their own.
        let Some(focused) = focused else {
            return;
        };
        if !self.account_menu {
            return;
        }
        let inside = matches!(
            focused,
            elements::FRAME_ACCOUNT
                | elements::FRAME_ACCOUNT_SETTINGS
                | elements::FRAME_CHANGE_SERVER
                | elements::FRAME_SIGN_OUT
        );
        // Until focus has reached the menu (the frame after it opens), nothing has left it.
        if inside {
            self.account_menu_held = true;
        } else if self.account_menu_held {
            self.account_menu = false;
        }
    }

    pub(super) fn focus_nav(&mut self) {
        let id = elements::nav_item(self.history.current().destination());
        self.want_focus = Some(FocusTarget::Element(id.to_owned()));
    }

    /// The signed-in frame is what the window shows: signed in, and no session on screen.
    pub(super) fn frame_showing(&self) -> bool {
        let Some(runtime) = self.runtime() else {
            return false;
        };
        let published = runtime.snapshot();
        let state = &published.state;
        matches!(state.authentication, AuthenticationState::SignedIn { .. })
            && self.session_shown(state).is_none()
            && self.card_shown(&published).is_none()
            && self.pending_loader(&published).is_none()
    }

    // --- activating an element by id ---------------------------------------------------------

    /// Press the frame's element `id` as its click does: a controller's A on the focused
    /// element, and the automation driver's click on a frame element. Refused for an id the frame
    /// does not draw now.
    pub fn activate(&mut self, id: &str) -> Result<(), String> {
        // A Play pressed here: its Cancel gives focus back to the control pressed (#106).
        let pressed = super::game::pressed_control(id);
        self.pressing_play(Some(pressed), |model| model.activate_element(id))
    }

    /// [`Self::activate`], the press itself.
    fn activate_element(&mut self, id: &str) -> Result<(), String> {
        // The HUD's chords and menu items: not elements on the screen (`model::session_hud`).
        match id {
            elements::HUD_SUMMON => return self.hud_summon(),
            elements::HUD_ESCAPE => {
                self.hud_escape();
                return Ok(());
            }
            elements::HUD_SHOW_STATS => return self.hud_show_stats(),
            // The microphone too: Stream > Microphone presses it whether the pill shows it or not.
            elements::HUD_CAPTURE
            | elements::HUD_FULLSCREEN
            | elements::HUD_EXIT
            | elements::HUD_MIC
                if self.hud_on_screen() =>
            {
                return self.hud_activate(id);
            }
            _ => {}
        }
        // Couch mode: A on a text field opens the on-screen keyboard on it.
        if self.keyboard_open_on(id) {
            return Ok(());
        }
        let screen = self.screen();
        if !elements::elements(&screen)
            .iter()
            .any(|element| element.id == id && element.enabled)
        {
            return Err(format!("no enabled element \"{id}\" on this screen"));
        }
        // The loader and its failure card (`model::loading`).
        match id {
            elements::LOADER_CANCEL => {
                self.cancel_launch();
                return Ok(());
            }
            elements::LOADER_KEEP_WAITING => {
                self.loader_keep_waiting();
                return Ok(());
            }
            elements::LOADER_DETAILS => {
                self.loader_toggle_details();
                return Ok(());
            }
            elements::TOAST_DISMISS => {
                self.dismiss_toast();
                return Ok(());
            }
            elements::TOAST_DETAILS => {
                self.toast_toggle_details();
                return Ok(());
            }
            elements::TOAST_ACTION => return self.toast_action(),
            elements::COUCH_LEAVE => {
                self.couch_leave();
                return Ok(());
            }
            elements::COUCH_STAY => {
                self.couch_stay();
                return Ok(());
            }
            elements::ADD_SERVER_DETAILS => {
                self.toggle_entry_details();
                return Ok(());
            }
            elements::LOADER_FAILURE_BACK => {
                self.card_armed()?;
                self.failure_back();
                return Ok(());
            }
            elements::LOADER_FAILURE_RETRY => {
                self.card_armed()?;
                return self.failure_retry();
            }
            elements::LOADER_FAILURE_TAKE_BACK => {
                self.card_armed()?;
                return self.take_back();
            }
            elements::SUMMARY_DISMISS => {
                self.dismiss_summary();
                self.restore_route_focus();
                if self.want_focus.is_none() && self.route() == Route::Home {
                    self.restore_home_focus();
                }
                return Ok(());
            }
            elements::LOADER_FAILURE_COPY => {
                self.copy_failure_details();
                return Ok(());
            }
            elements::LOADER_FAILURE_DETAILS => {
                self.failure_toggle_details();
                return Ok(());
            }
            _ => {}
        }
        // The HUD (`model::session_hud`).
        if id.starts_with("hud.") {
            return self.hud_activate(id);
        }
        // The add-server and sign-in forms (`model::pad_actions`).
        if self.form_showing() {
            return self.form_activate(id);
        }
        if id.starts_with("home.") {
            // A tile's Play keeps the tile as the place to come back to.
            self.home.focus = Some(match Target::parse(id) {
                Some(Target::HomeTileLaunch(rail, app_id)) => rail.open_id(app_id),
                _ => id.to_owned(),
            });
        }
        // The Account page (`model::account_ui`).
        if super::account::is_account_id(id) {
            return self.account_activate(id);
        }
        self.note_route_focus(id);
        if let Some(destination) = elements::nav_destination(id) {
            let _ = self.go_to(destination);
            return Ok(());
        }
        match Target::parse(id).ok_or_else(|| format!("unknown element id \"{id}\""))? {
            Target::Fixed(elements::NAV_BACK) => {
                self.go_back();
            }
            Target::Fixed(elements::FRAME_ACCOUNT_SETTINGS) => {
                self.navigate(Route::Account);
            }
            Target::Fixed(elements::FRAME_SIGN_OUT) => self.sign_out(),
            Target::Fixed(elements::FRAME_CHANGE_SERVER) => self.change_server(),
            Target::Fixed(elements::FRAME_ACCOUNT) => {
                self.account_menu = !self.account_menu;
                self.account_menu_held = false;
                // Open: focus to its first item, so a key press or a controller's A goes on
                // into the menu; closed: back on the avatar.
                let to = if self.account_menu {
                    elements::FRAME_ACCOUNT_SETTINGS
                } else {
                    elements::FRAME_ACCOUNT
                };
                self.want_focus = Some(FocusTarget::Element(to.to_owned()));
            }
            Target::Fixed(elements::FRAME_SEARCH) => {
                self.account_menu = false;
                if !self.palette_open() {
                    self.palette_command(PaletteCommand::Toggle);
                }
            }
            Target::Fixed(elements::HOME_OPEN_LIBRARY) => {
                self.navigate(Route::Library);
            }
            // Play, or Continue playing a live session (U9).
            Target::Fixed(elements::HOME_HERO_LAUNCH) => self.hero_play()?,
            Target::Fixed(elements::HOME_HERO_OPEN) => {
                let app_id = self
                    .featured_app()
                    .ok_or_else(|| "Home features no app".to_owned())?;
                self.navigate(Route::Game(app_id));
            }
            Target::Fixed(elements::HOME_RETRY) => self.reload_library()?,
            Target::HomeTile(_, app_id) => {
                self.navigate(Route::Game(app_id));
            }
            Target::Fixed(elements::ALERT_NOT_REMEMBERED_DISMISS) => self.dismiss_not_remembered(),
            Target::Fixed(elements::GAME_LAUNCH) => self.game_play(self.game_on_screen()?)?,
            Target::Fixed(elements::GAME_FAVOURITE) => {
                self.toggle_favourite(self.game_on_screen()?)?;
            }
            Target::Fixed(elements::GAME_SETTINGS_CHANGE) => {
                self.open_launch_options(self.game_on_screen()?)?;
            }
            Target::Fixed(elements::GAME_SETTINGS_RETRY) => {
                self.game_retry(self.game_on_screen()?)?;
            }
            Target::Fixed(elements::GAME_OPTIONS_CLOSE | elements::GAME_OPTIONS_CANCEL) => {
                self.close_launch_options();
            }
            Target::Fixed(elements::GAME_OPTIONS_LAUNCH) => self.launch_from_options()?,
            Target::Fixed(elements::GAME_OPTIONS_DEFAULT) => self.set_default_profile()?,
            Target::Fixed(elements::GAME_SETTINGS_RECOMMENDED) => {
                self.game_use_recommended(self.game_on_screen()?)?;
            }
            Target::LaunchOption(value) => self.pick_launch_option(value)?,
            Target::Hud(id) => self.hud_activate(&id)?,
            Target::Fixed(elements::GAME_RETRY) => self.reload_library()?,
            Target::Fixed(elements::GAME_MISSING) => {
                self.navigate(Route::Library);
            }
            // A tile's Play (owner review 2026-11-25): straight into the game, as the game page's
            // Play sends it (its default profile, through the launch guard), not to its page.
            Target::Launch(app_id) | Target::HomeTileLaunch(_, app_id) => self.tile_play(app_id)?,
            other => match self.activate_library(&other) {
                Some(result) => result?,
                None => return Err(format!("\"{id}\" is not a frame element")),
            },
        }
        Ok(())
    }

    /// The app whose page is on screen.
    pub(super) fn game_on_screen(&self) -> Result<Uuid, String> {
        match self.history.current() {
            Route::Game(app_id) => Ok(app_id),
            _ => Err("no game page on screen".into()),
        }
    }

    pub(super) fn launch_app(&mut self, app_id: Uuid) -> Result<(), String> {
        if let Some(refused) = self.launch_refused() {
            return Err(refused.to_owned());
        }
        let actions = self
            .runtime_actions()
            .ok_or_else(|| "no runtime".to_owned())?;
        (actions.launch)(app_id);
        Ok(())
    }

    // --- the controller, while no session is on screen ---------------------------------------

    /// Whether the controller asked the view for something ([`AppModel::take_ui_commands`]).
    pub fn has_ui_commands(&self) -> bool {
        !self.ui_commands.is_empty()
    }

    /// What the view must do for the controller on its next frame, oldest first.
    pub fn take_ui_commands(&mut self) -> Vec<UiCommand> {
        std::mem::take(&mut self.ui_commands)
    }

    /// Put back what the view could not carry out yet (the screen it last drew is not the
    /// model's: `view::apply_ui_commands`), ahead of anything the controller asked since.
    pub fn requeue_ui_commands(&mut self, mut rest: Vec<UiCommand>) {
        rest.append(&mut self.ui_commands);
        self.ui_commands = rest;
    }

    /// The controller moved focus last: the view draws the focus ring as it does after a key.
    pub fn pad_focus_visible(&self) -> bool {
        self.pad_focus
    }

    /// The pointer was used: focus is no longer the controller's to show.
    pub fn pointer_used(&mut self) {
        self.pad_focus = false;
    }

    /// Start the UI's controller poll if it is wanted and not running: the platform reads pads
    /// for the UI, the window is key, and the frame is on screen. It stops itself otherwise.
    pub(super) fn ensure_ui_pad_poll(&mut self) {
        if self.ui_pad_poll.running || !self.ui_pad_wanted() {
            return;
        }
        self.ui_pad_poll.running = true;
        self.schedule_ui_pad_tick(Duration::ZERO);
    }

    fn ui_pad_wanted(&self) -> bool {
        self.window_key
            && self.live.input.reads_ui_pads()
            && (self.frame_showing()
                || (self.loader_screen_shown() && !self.captured())
                || self.hud_wants_pads()
                || self.form_showing())
    }

    fn schedule_ui_pad_tick(&self, wait: Duration) {
        let generation = self.ui_pad_poll.generation;
        let sender = self.event_sender.clone();
        self.host.after(
            wait,
            Box::new(move || {
                let _ = sender.send(Tagged::Local(Event::UiPadTick(generation)));
            }),
        );
    }

    /// One poll: read the pads, act on what they asked, schedule the next. Returns whether the
    /// screen may have changed.
    pub(super) fn poll_ui_pads(&mut self, generation: u64) -> bool {
        if generation != self.ui_pad_poll.generation || !self.ui_pad_poll.running {
            return false;
        }
        if !self.ui_pad_wanted() {
            self.stop_ui_pad_poll();
            return false;
        }
        // A launch since the last poll: whatever the pads hold now was held for the game.
        if self.live.launched.replace(false) {
            self.ui_pad.reset();
        }
        let pads = self.live.input.read_ui_pads();
        let inputs = self.ui_pad.feed(Instant::now(), &pads);
        let acted = !inputs.is_empty();
        let wait = self.ui_pad_poll.next_wait(&pads, acted);
        self.schedule_ui_pad_tick(wait);
        self.pad_inputs += inputs.len() as u64;
        for input in inputs {
            self.ui_input(input);
        }
        acted
    }

    /// Stop the UI's controller poll now; the next one waits for every button to be let go.
    pub(super) fn stop_ui_pad_poll(&mut self) {
        self.ui_pad_poll.generation += 1;
        self.ui_pad_poll.running = false;
        self.ui_pad_poll.last.clear();
        self.ui_pad_poll.quiet = 0;
        self.ui_pad.reset();
    }

    /// One controller input for the UI. Navigation is the model's; moving and activating focus
    /// are the view's, on its next frame.
    pub fn ui_input(&mut self, input: UiInput) {
        if self.hud_wants_pads() {
            self.hud_ui_input(input);
            return;
        }
        // Couch mode's keyboard is modal: it takes every input while it is open.
        if self.keyboard.is_some() {
            self.keyboard_ui_input(input);
            return;
        }
        // Home (Guide) means Couch mode outside a session (`model::couch::guide`): the HUD's
        // pads and the loader's are the session's, where Home means nothing to the UI.
        if input == UiInput::Guide {
            if self.loader_screen_shown() {
                return;
            }
            self.pad_focus = true;
            self.couch_guide();
            return;
        }
        // The add-server and sign-in forms: focus walks their fields and buttons.
        if self.form_showing() {
            self.form_ui_input(input);
            return;
        }
        if !self.frame_showing() {
            // The loader and the card: B cancels or goes back, the rest moves among their buttons.
            if self.loader_screen_shown() {
                self.pad_focus = true;
                match input {
                    UiInput::Back if self.failure_held() => {
                        self.failure_back();
                    }
                    UiInput::Back => {
                        self.cancel_launch();
                    }
                    UiInput::Move(direction) => self.ui_commands.push(UiCommand::Move(direction)),
                    UiInput::Activate => self.ui_commands.push(UiCommand::Activate),
                    UiInput::PreviousSection
                    | UiInput::NextSection
                    | UiInput::Play
                    | UiInput::FocusSearch
                    | UiInput::GameActions
                    | UiInput::Guide => {}
                }
            }
            return;
        }
        self.pad_focus = true;
        // The palette is modal: a controller drives it, never the frame behind it.
        if self.palette_open() {
            use super::library::PaletteCommand;
            use super::spatial::Direction;
            let command = match input {
                UiInput::Move(Direction::Up | Direction::Left) => Some(PaletteCommand::Up),
                UiInput::Move(Direction::Down | Direction::Right) => Some(PaletteCommand::Down),
                UiInput::Activate => Some(PaletteCommand::Run),
                UiInput::Back => Some(PaletteCommand::Close),
                // X, Y and Menu mean nothing inside the palette (Y: it is Search already).
                UiInput::PreviousSection
                | UiInput::NextSection
                | UiInput::Play
                | UiInput::FocusSearch
                | UiInput::GameActions
                | UiInput::Guide => None,
            };
            if let Some(command) = command {
                self.palette_command(command);
            }
            return;
        }
        match input {
            UiInput::Move(direction) => self.ui_commands.push(UiCommand::Move(direction)),
            UiInput::Activate => self.ui_commands.push(UiCommand::Activate),
            UiInput::Back => {
                self.go_back();
            }
            UiInput::PreviousSection => self.step_section(-1),
            UiInput::NextSection => self.step_section(1),
            UiInput::Play => self.ui_commands.push(UiCommand::Play),
            UiInput::GameActions => self.ui_commands.push(UiCommand::GameActions),
            UiInput::FocusSearch => self.pad_focus_search(),
            UiInput::Guide => self.couch_guide(),
        }
    }
}
