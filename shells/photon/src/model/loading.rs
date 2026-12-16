//! The loader on the model (U7): which launch it follows, its clock, the toast a refused launch
//! leaves, and the failure card a failed one holds. The rules are [`super::loader`]'s; this file
//! connects them to the published state, the model's clock and the frame.
//!
//! - A launch is followed from Play: the loader is on screen from the press (before core has
//!   published anything for it), on the model's monotonic clock.
//! - **Cancel** (the loader's button, Escape, a controller's B, the pilot's `end_session`) cancels
//!   a launch in flight and stops the session (a Continue playing only detaches: the session was
//!   running before the press and keeps running, U9): always-stop, so a session the server created after
//!   the press is released too. It works from the press on. The loader goes at once and the frame
//!   comes back where the launch was pressed ([`Origin`], #106), on the control that
//!   launched it while it is still drawn: the game's page with Play focused, a library or More
//!   like this tile, Home's Play or tile, a My sessions row's Resume, the page under the palette;
//!   never a game page whose game has left the library. A Play pressed while the cancelled session
//!   is still ending is sent as soon as it has gone (the loader shows it meanwhile).
//! - A launch the server refused leaves a toast over the page it was pressed on.
//! - A session that ended with a failure holds its card (title, reason, the app log tail) until
//!   the person picks Back to game, Try again or Copy details.
//! - A sign-out or another server drops all of it.

use crate::model::lifecycle::CardKindUi;
use quasar_client_core::player::{ActiveSession, AuthenticationState, PlayerAction, PlayerState};
pub(super) use quasar_client_core::session_view::launch::{
    app_name, ending, launch_answered, pending_session, CancelPlan, Ending, Exit, FollowPress,
    HeldCard, Launches, ShownToast, ToastActionPlan,
};
use uuid::Uuid;

use super::loader::{self, Failure, Loader, LoaderView};
use super::nav::Route;
use super::{AppModel, Asked, FocusTarget};
use crate::elements;

/// How long the loader's stage stays over the first frames while it fades (`dur-fade`, §1.2):
/// the screen drops it at the next refresh after.
pub const HANDOFF_MS: u64 = crate::design::tokens::DUR_FADE;

/// Where a launch was pressed (#106): the route, and the control its Cancel gives focus back to
/// (the tile, not its Play, which is drawn only on a focused or hovered tile; the palette's ⌘Return
/// the tile the page under it remembers, else its lit nav item). `None`: what the route remembers.
/// Kept apart from the page's remembered focus, which only a Cancel's focus changes.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Origin {
    pub(super) route: Route,
    pub(super) focus: Option<String>,
    /// Focused instead when `focus` is no longer drawn (the palette's ⌘Return: its lit nav item),
    /// before what the route remembers.
    pub(super) fallback: Option<String>,
}

impl Origin {
    /// `route`, with nothing noted of the control pressed.
    fn at(route: Route) -> Self {
        Self {
            route,
            focus: None,
            fallback: None,
        }
    }
}

/// The card's primary action, focused when it shows: Try again when the failure is safe to retry,
/// else Back to game; a lifecycle card's own (`screens::FailurePanel::actions`).
fn card_primary(failure: &Failure) -> &'static str {
    failure.kind.primary_control(failure.retryable)
}

/// What the frame draws for a shown toast.
pub(super) fn toast_panel(toast: &ShownToast) -> crate::screens::ToastPanel {
    crate::screens::ToastPanel {
        toast: toast.toast.clone(),
        details_open: toast.details_open,
    }
}

#[derive(Default)]
pub(super) struct LoadingUi {
    pub(super) launches: Launches<Origin>,
    /// Where the last Play the guard let go was pressed, with the press it belongs to (the
    /// runtime's `presses`): taken by that launch's following, sent or still waiting (#106).
    pub(super) pressed: Option<(u64, Origin)>,
}

impl LoadingUi {
    /// The loader is on screen (a launch followed, not revealed, not cancelled).
    pub(super) fn loader_up(&self) -> bool {
        self.launches.loader_up()
    }

    /// The session on screen is being cancelled: the frame shows instead.
    pub(super) fn cancelling(&self, session: &ActiveSession) -> bool {
        self.launches.cancelling(session)
    }
}

impl AppModel {
    /// The loader's clock: monotonic, so a sleep or an NTP step fires no stall.
    pub(super) fn now_ms(&self) -> u64 {
        self.clock.monotonic_ms()
    }

    fn signed_in(state: &PlayerState) -> bool {
        matches!(state.authentication, AuthenticationState::SignedIn { .. })
    }

    /// Forget every launch, toast and card: a sign-out, or another server.
    pub(super) fn reset_loading(&mut self) {
        self.account_menu = false;
        self.loading.launches.reset();
        self.loading.pressed = None;
        *self.live.asked.borrow_mut() = None;
        *self.live.queued.borrow_mut() = None;
        self.live.winding_down.set(false);
        self.clipboard = None;
        self.life.reset();
    }

    /// The launch the guard let go since the last look, followed from now (its press).
    pub(super) fn absorb_asked(&mut self) {
        let Some(asked) = self.live.asked.borrow_mut().take() else {
            return;
        };
        let Asked {
            app_id,
            choice,
            publishes,
            stale,
            problem_at_press,
            shown_ms,
            resume,
        } = asked;
        // Another launch: the last session's summary has had its moment, and nothing recorded
        // of the session before it (a takeover's samples, its rejoin) carries into this one.
        self.life.begin_launch();
        let now = self.now_ms();
        // The same seed and start the press's loader was drawn with (`press_loader`).
        let seed = self.next_loader_seed();
        let initial_name = self
            .runtime()
            .map(|runtime| Self::app_name(&runtime.snapshot().state, app_id));
        let origin = self.take_pressed();
        self.loading.launches.follow_press(
            FollowPress {
                app_id,
                choice,
                resume: resume.is_some(),
                origin,
                since: publishes,
                stale,
                problem_at_press,
                started_ms: shown_ms.get().unwrap_or(now),
                now_ms: now,
                seed,
                handoff_ms: HANDOFF_MS,
            },
            initial_name.as_deref(),
        );
    }

    /// The loader for a press not taken in yet (`asked`) whose session core has already published:
    /// the loader as at the press. Without it, a frame drawn between that publish and the tick
    /// that follows the press shows the bare stream screen for a frame (the loader seems to hand
    /// off at the press, and an automation run waiting for the handoff ends the session under the
    /// real loader, which cancels it).
    pub(super) fn asked_loader(&self, state: &PlayerState, app_id: Uuid) -> Option<LoaderView> {
        let asked = self.live.asked.borrow();
        let asked = asked.as_ref().filter(|asked| asked.app_id == app_id)?;
        Some(self.press_loader(state, asked))
    }

    /// The seed the next launch's loader takes (its phrases differ launch to launch).
    fn next_loader_seed(&self) -> u64 {
        self.loading.launches.next_loader_seed(self.loader_seed)
    }

    /// What a press not taken in yet shows: its loader with the seed and the start (the first
    /// frame that drew it) that `absorb_asked` gives it, observed now. The same view whether
    /// drawn before or after the press is taken in.
    fn press_loader(&self, state: &PlayerState, asked: &Asked) -> LoaderView {
        let now = self.now_ms();
        let started = match asked.shown_ms.get() {
            Some(at) => at,
            None => {
                asked.shown_ms.set(Some(now));
                now
            }
        };
        Loader::new(started, self.next_loader_seed()).observe(
            &pending_session(asked.app_id),
            &Self::app_name(state, asked.app_id),
            now,
        )
    }

    /// The launch shown before core has published a session for it (the press, or a press waiting
    /// for a cancelled session to end): its app and what its loader shows.
    pub(super) fn pending_loader(&self, state: &PlayerState) -> Option<(Uuid, LoaderView)> {
        if !Self::signed_in(state) || self.session_shown(state).is_some() {
            return None;
        }
        let fresh = |app_id: Uuid| {
            let now = self.now_ms();
            let view = Loader::new(now, self.loader_seed).observe(
                &pending_session(app_id),
                &Self::app_name(state, app_id),
                now,
            );
            (app_id, view)
        };
        if let Some(following) = self
            .loading
            .launches
            .following()
            .filter(|following| following.is_pending())
        {
            // Answered meanwhile: its toast or card shows instead.
            if self.ending_now(state).is_some() {
                return None;
            }
            return following
                .view()
                .cloned()
                .map(|view| (following.app_id(), view));
        }
        if let Some((app_id, _)) = self.live.queued.borrow().as_ref() {
            return Some(fresh(*app_id));
        }
        if self.ending_now(state).is_some() {
            return None;
        }
        self.live
            .asked
            .borrow()
            .as_ref()
            .map(|asked| (asked.app_id, self.press_loader(state, asked)))
    }

    /// The session the screen shows: core's session on screen, unless it is being cancelled.
    pub(super) fn session_shown<'a>(&self, state: &'a PlayerState) -> Option<&'a ActiveSession> {
        state
            .session_on_screen()
            .filter(|session| !self.loading.cancelling(session))
    }

    /// A tile's Play went nowhere: say why, in a toast that stays until it is dismissed.
    pub(super) fn say_play_refused(&mut self, app_id: Uuid, refused: &str) {
        let name = self
            .runtime()
            .map(|runtime| Self::app_name(&runtime.snapshot().state, app_id))
            .unwrap_or_default();
        self.loading.launches.set_refused(&name, refused);
    }

    pub(super) fn app_name(state: &PlayerState, app_id: Uuid) -> String {
        app_name(state, app_id)
    }

    /// Follow the published state on every refresh (the clocks move between publishes too).
    /// Returns whether what the loader, the card or the toast shows changed.
    pub(super) fn follow_loading(&mut self, state: &PlayerState, publishes: u64) -> bool {
        let now = self.now_ms();
        let route = self.route();
        let update = self.loading.launches.follow(
            state,
            publishes,
            now,
            self.loader_seed,
            HANDOFF_MS,
            || Origin::at(route),
            |session_id, resume| self.life.rejoin_failed(session_id, resume),
        );
        if update.dismiss_problem {
            if let Some(runtime) = self.runtime() {
                runtime.dispatch(PlayerAction::DismissProblem);
            }
        }
        if update.wound_down {
            // The cancelled session has gone: a Play pressed meanwhile can go now.
            self.live.winding_down.set(false);
        }
        if let Some(Ending::Card(card)) = &update.held {
            self.want_focus = Some(FocusTarget::Element(card_primary(&card.failure).to_owned()));
        }
        update.changed
    }

    /// A toast the screen already shows but the refresh has not held yet: held now, so an action
    /// on it acts on the toast the person sees.
    fn hold_pending_toast(&mut self) {
        if self.loading.launches.toast().is_some() {
            return;
        }
        let Some(runtime) = self.runtime() else {
            return;
        };
        let state = runtime.snapshot().state;
        if let Some(Ending::Toast(toast)) = self.ending_now(&state) {
            if self.live.asked.borrow_mut().take().is_some() {
                self.forget_pressed();
            }
            let now = self.now_ms();
            self.loading
                .launches
                .hold_pending_toast(toast, state.problem.clone(), now);
        }
    }

    /// The toast's close (and Escape, B): it goes, and core's problem with it. Returns whether
    /// there was one.
    pub fn dismiss_toast(&mut self) -> bool {
        self.hold_pending_toast();
        let state = self.runtime().map(|runtime| runtime.snapshot().state);
        let result = self.loading.launches.toast_dismiss(state.as_deref());
        if result.dismissed {
            if result.dismiss_problem {
                if let Some(runtime) = self.runtime() {
                    runtime.dispatch(PlayerAction::DismissProblem);
                }
            }
            self.focus_after_toast();
            return true;
        }
        // The sound output's toast (U12), when it is the one shown.
        if self.dismiss_audio_toast() {
            self.focus_after_toast();
            return true;
        }
        false
    }

    /// Focus after a toast goes, so it does not fall to nothing: back where it was on the page
    /// (Play, on a game page), else Home's Play, else the lit destination.
    fn focus_after_toast(&mut self) {
        self.want_focus = None;
        self.restore_route_focus();
        if self.want_focus.is_some() {
            return;
        }
        let screen = self.screen();
        let listed = elements::elements(&screen);
        let target = if self.route() == Route::Home
            && listed
                .iter()
                .any(|e| e.id == elements::HOME_HERO_LAUNCH && e.enabled)
        {
            elements::HOME_HERO_LAUNCH.to_owned()
        } else {
            elements::nav_item(self.route().destination()).to_owned()
        };
        self.want_focus = Some(FocusTarget::Element(target));
    }

    /// The toast's Details: open or close the server's words.
    pub fn toast_toggle_details(&mut self) -> bool {
        self.hold_pending_toast();
        self.loading.launches.toast_toggle_details()
    }

    /// Home's control for a live session: the hero's Resume when the hero is that session, else
    /// its tile in the highlights rail. `session` narrows it to the session a refusal named; with
    /// none named, any live session's. `None` when Home shows no live session.
    fn live_session_target(&self, session: Option<Uuid>) -> Option<String> {
        let crate::screens::Screen::Frame(frame) = self.screen() else {
            return None;
        };
        let crate::screens::Page::Home(home) = &frame.page else {
            return None;
        };
        let ours = |id: Option<Uuid>| id.is_some() && (session.is_none() || id == session);
        if let crate::screens::HeroPanel::Featured(featured) = &home.hero {
            if home.can_launch && ours(featured.session_id) {
                return Some(elements::HOME_HERO_LAUNCH.to_owned());
            }
        }
        home.rails.iter().find_map(|rail| {
            rail.tiles
                .iter()
                .find(|tile| ours(tile.session_id))
                .map(|tile| elements::home_tile(rail.kind, tile.app_id))
        })
    }

    /// The toast's action: Try again (the same launch, the same way, through the launch guard),
    /// or Go to your session (Home, where the running session's live card is).
    pub fn toast_action(&mut self) -> Result<(), String> {
        self.hold_pending_toast();
        let state = self.runtime().map(|runtime| runtime.snapshot().state);
        match self
            .loading
            .launches
            .toast_action(state.as_deref())
            .map_err(str::to_owned)?
        {
            ToastActionPlan::OpenSession {
                session_id,
                dismiss_problem,
            } => {
                if dismiss_problem {
                    if let Some(runtime) = self.runtime() {
                        runtime.dispatch(PlayerAction::DismissProblem);
                    }
                }
                self.focus_after_toast();
                if self.route() != Route::Home {
                    self.navigate(Route::Home);
                }
                // The running session's own Resume (its live card), never another game's Play;
                // without one on Home, the lit Home destination.
                let target = self
                    .live_session_target(session_id)
                    .unwrap_or_else(|| elements::nav_item(Route::Home.destination()).to_owned());
                self.want_focus = Some(FocusTarget::Element(target));
                Ok(())
            }
            ToastActionPlan::TryAgain {
                app_id,
                choice,
                toast,
            } => {
                let actions = self
                    .runtime_actions()
                    .ok_or_else(|| "no runtime".to_owned())?;
                if (actions.launch_with)(app_id, choice) {
                    // Only now is the problem it stood for left behind (the new launch replaces it).
                    self.loading.launches.toast_retry_succeeded();
                    Ok(())
                } else {
                    self.loading.launches.restore_toast(toast);
                    Err(self
                        .launch_refused()
                        .unwrap_or("the launch was refused")
                        .to_owned())
                }
            }
        }
    }

    /// A toast is on the frame (held, or about to be).
    pub(super) fn toast_shown(&self) -> bool {
        self.loading.launches.toast().is_some()
            || self.runtime().is_some_and(|runtime| {
                matches!(
                    self.ending_now(&runtime.snapshot().state),
                    Some(Ending::Toast(_))
                )
            })
    }

    /// A Play pressed while a cancelled session was ending, sent now that it has gone.
    pub(super) fn send_queued_launch(&mut self) {
        if self.live.winding_down.get() {
            return;
        }
        let Some((app_id, choice)) = self.live.queued.borrow_mut().take() else {
            return;
        };
        if let Some(actions) = self.runtime_actions() {
            // The press's place goes with it, now a launch of its own.
            let waiting = self.live.presses.get();
            if !(actions.launch_with)(app_id, choice) {
                crate::log_line!("photon: the launch pressed during a cancel was refused");
                self.forget_pressed();
                return;
            }
            if let Some((press, _)) = self.loading.pressed.as_mut() {
                if *press == waiting {
                    *press = self.live.presses.get();
                }
            }
        }
    }

    /// What the followed launch's end shows, before the next refresh has taken it in: the
    /// screen never draws the frame (and its banner) for the one refresh between a session
    /// failing and its card (or toast) being held.
    pub(super) fn ending_now(&self, state: &PlayerState) -> Option<Ending> {
        if !Self::signed_in(state) {
            return None;
        }
        let publishes = self.runtime().map_or(0, |runtime| runtime.publishes());
        // A launch answered in one publish (a refusal) ends before any refresh has bound it, or
        // even taken the press in.
        if let Some(asked) = self.live.asked.borrow().as_ref() {
            let answered = launch_answered(
                asked.app_id,
                asked.publishes,
                asked.stale.as_ref(),
                asked.problem_at_press.as_ref(),
                state,
                publishes,
            );
            let rejoin = asked.resume.is_some();
            return answered
                .then(|| ending(state, asked.app_id, asked.resume, &asked.choice, rejoin))
                .flatten();
        }
        self.loading
            .launches
            .following_ending(state, publishes, |session_id, resume| {
                self.rejoin_failed(session_id, resume)
            })
    }

    /// The failure card to show: held, or about to be; never once signed out.
    pub(super) fn card_shown(&self, state: &PlayerState) -> Option<HeldCard> {
        if !Self::signed_in(state) {
            return None;
        }
        self.loading
            .launches
            .card()
            .cloned()
            .or_else(|| match self.ending_now(state) {
                Some(Ending::Card(card)) => Some(card),
                _ => None,
            })
    }

    /// The frame's banner leaves out the problem a toast or a card says.
    pub(super) fn problem_represented(
        &self,
        problem: &quasar_client_core::player::PlayerProblem,
    ) -> bool {
        self.loading.launches.problem_represented(problem)
    }

    /// The frame, on `app_id`'s page, with Play focused.
    fn return_to_game(&mut self, app_id: Uuid) {
        if self.route() != Route::Game(app_id) {
            self.navigate(Route::Game(app_id));
        } else {
            self.follow_frame();
        }
        self.want_focus = Some(FocusTarget::Element(elements::GAME_LAUNCH.to_owned()));
    }

    /// Run `press` (a Play: a press, a controller's X, the palette's ⌘Return); when it let a
    /// launch go, note where it was pressed, `focus` the control its Cancel gives focus back to
    /// (#106). A note made inside it (a more exact one) stands. The page's remembered focus is
    /// left alone: only a Cancel that gives focus back changes it.
    pub(super) fn pressing_play<T>(
        &mut self,
        focus: Option<String>,
        press: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        self.pressing_play_or(focus, None, press)
    }

    /// [`Self::pressing_play`], with `fallback` focused on Cancel when `focus` is no longer drawn.
    pub(super) fn pressing_play_or<T>(
        &mut self,
        focus: Option<String>,
        fallback: Option<String>,
        press: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        let route = self.route();
        let before = self.live.presses.get();
        let result = press(self);
        let now = self.live.presses.get();
        let noted = self
            .loading
            .pressed
            .as_ref()
            .is_some_and(|(press, _)| *press == now);
        if now != before && !noted {
            let origin = Origin {
                route,
                focus,
                fallback,
            };
            self.loading.pressed = Some((now, origin));
        }
        result
    }

    /// Where the launch let go last was pressed, once; the frame's route when it was not noted (a
    /// toast's Try again, a card's).
    fn take_pressed(&mut self) -> Origin {
        let now = self.live.presses.get();
        self.loading
            .pressed
            .take()
            .filter(|(press, _)| *press == now)
            .map_or_else(|| Origin::at(self.route()), |(_, origin)| origin)
    }

    /// The press whose launch is discarded before it is followed (a toast or a card held at once,
    /// a waiting press refused when sent): its note of where it was pressed goes with it.
    fn forget_pressed(&mut self) {
        let now = self.live.presses.get();
        if self
            .loading
            .pressed
            .as_ref()
            .is_some_and(|(press, _)| *press == now)
        {
            self.loading.pressed = None;
        }
    }

    /// The frame, back where `app_id`'s launch was pressed (#106), with focus on the control that
    /// launched it while it is still drawn: elsewhere what the route remembers (a game page's
    /// Play, a library tile, Home's), else its lit nav item. A game page whose app has left the
    /// library meanwhile is not brought back: the frame stays where the history fell back to.
    fn return_to_origin(&mut self, app_id: Uuid, origin: Origin) {
        if self.route_in_library(origin.route) && self.route() != origin.route {
            self.navigate(origin.route);
        } else {
            self.follow_frame();
        }
        let route = self.route();
        let there = route == origin.route;
        self.want_focus = None;
        let pressed = origin
            .focus
            .filter(|_| there)
            .or_else(|| (route == Route::Game(app_id)).then(|| elements::GAME_LAUNCH.to_owned()))
            .filter(|id| self.drawn(id))
            .or_else(|| origin.fallback.filter(|id| there && self.drawn(id)));
        if let Some(id) = pressed {
            // The page remembers it from now: Back, and a summary's Dismiss, come to it too.
            if id.starts_with("home.") {
                self.home.focus = Some(id.clone());
            }
            self.note_route_focus(&id);
            if id.starts_with("library.app.") || id.starts_with("home.") || id.starts_with("game.")
            {
                self.library.scroll = Some(super::ScrollRequest::Reveal(id.clone()));
            }
            self.want_focus = Some(FocusTarget::Element(id));
            return;
        }
        if route == Route::Home {
            self.restore_home_focus();
        } else {
            self.restore_route_focus();
        }
        if self.want_focus.is_none() {
            let nav = elements::nav_item(route.destination());
            self.want_focus = Some(FocusTarget::Element(nav.to_owned()));
        }
    }

    /// `id` is drawn, enabled, on the screen now.
    fn drawn(&self, id: &str) -> bool {
        crate::elements::elements(&self.screen())
            .iter()
            .any(|element| element.id == id && element.enabled)
    }

    // --- the person's actions ---------------------------------------------------------------

    /// Cancel the launch on screen, from the press on: always-stop, then back where it was pressed,
    /// on the control that launched it. Returns whether there was one to cancel.
    pub fn cancel_launch(&mut self) -> bool {
        let Some(runtime) = self.runtime() else {
            return false;
        };
        // A press waiting for a cancelled session to end is simply dropped.
        let queued = self.live.queued.borrow_mut().take();
        if let Some((app_id, _)) = queued {
            let origin = self.take_pressed();
            self.return_to_origin(app_id, origin);
            return true;
        }
        // A press not yet taken in by the refresh is the launch to cancel.
        self.absorb_asked();
        // Only while the loader is up: after the handoff, ending the session is End session's.
        let Some((app_id, plan)) = self.loading.launches.cancel() else {
            return false;
        };
        let CancelPlan {
            detach_only,
            origin,
        } = plan;
        if detach_only {
            // Continue playing cancelled: only this device lets go. The session keeps running on
            // the server (core's `Detach`, no `DELETE`): a stray Escape must not end a game that
            // has been running for an hour. Ending it is End session's, explicitly.
            runtime.dispatch(PlayerAction::Detach);
        } else {
            // The cancel reaches a launch the worker is blocked in (it abandons the request and
            // deletes a session the server made meanwhile); the stop ends a session already out.
            runtime.cancel_launch();
            runtime.dispatch(PlayerAction::Stop);
        }
        // Play is no longer held by this launch; one pressed before its session has gone waits
        // for it (`queued`).
        self.live.launching.set(None);
        self.live.winding_down.set(true);
        self.live.video.set_visible(false);
        self.return_to_origin(app_id, origin);
        true
    }

    /// End session (the HUD's, the Stream menu's, a controller's): the stop goes to the worker,
    /// and the frame comes back at the press rather than when the worker has published the
    /// session's end (a server round trip later). A Play pressed meanwhile waits for it, as after a
    /// cancel. Returns whether there was a runtime to stop.
    pub fn end_session(&mut self) -> bool {
        let Some(runtime) = self.runtime() else {
            return false;
        };
        // What was played, before the stop changes it (U9's end summary).
        let state = runtime.snapshot().state;
        self.record_summary(&state);
        runtime.dispatch(PlayerAction::Stop);
        let shown = self.session_shown(&state).map(|session| session.app_id);
        if !self.loading.launches.end_session(shown) {
            return true;
        }
        self.live.launching.set(None);
        self.live.winding_down.set(true);
        self.live.video.set_visible(false);
        self.follow_frame();
        true
    }

    /// The stall's Keep waiting: one more full budget.
    pub fn loader_keep_waiting(&mut self) -> bool {
        let stalled = self.loading.launches.loader_keep_waiting();
        if stalled {
            self.want_focus = Some(FocusTarget::Element(elements::LOADER_CANCEL.to_owned()));
        }
        stalled
    }

    /// The stall's Details: open or close the explanation under its sentence. Returns whether
    /// there was a stall to explain.
    pub fn loader_toggle_details(&mut self) -> bool {
        self.loading.launches.loader_toggle_details()
    }

    /// A card the screen already shows but the refresh has not held yet: held now, so an action on
    /// it acts on the card the person sees.
    pub(super) fn hold_pending_card(&mut self) {
        if self.loading.launches.card().is_some() {
            return;
        }
        let Some(runtime) = self.runtime() else {
            return;
        };
        let state = runtime.snapshot().state;
        if let Some(Ending::Card(card)) = self.ending_now(&state) {
            if self.live.asked.borrow_mut().take().is_some() {
                self.forget_pressed();
            }
            let now = self.now_ms();
            self.loading
                .launches
                .hold_pending_card(card, state.problem.clone(), now);
        }
    }

    /// Whether the card on screen takes a press of its actions yet: not for its first
    /// [`super::lifecycle::CARD_ARM_MS`], so a key or button still held for the game when it
    /// appeared does not press its primary. Focus stays where it is.
    pub(super) fn card_armed(&mut self) -> Result<(), String> {
        self.hold_pending_card();
        self.loading
            .launches
            .card_armed(self.now_ms())
            .map_err(str::to_owned)
    }

    /// The card's Back to game.
    pub fn failure_back(&mut self) -> bool {
        self.hold_pending_card();
        let state = self.runtime().map(|runtime| runtime.snapshot().state);
        let Some(back) = self.loading.launches.card_back(state.as_deref()) else {
            return false;
        };
        if back.dismiss_problem {
            if let Some(runtime) = self.runtime() {
                runtime.dispatch(PlayerAction::DismissProblem);
            }
        }
        // A takeover's Leave and a lost host's Back to library have their own way out (U9).
        match back.exit {
            Exit::Leave(kind) => {
                self.leave_card(kind);
            }
            Exit::ReturnToGame(app_id) => {
                self.return_to_game(app_id);
            }
        }
        true
    }

    /// The card's Try again: the same launch, through the launch guard.
    pub fn failure_retry(&mut self) -> Result<(), String> {
        self.hold_pending_card();
        let card = self.loading.launches.card_retry().map_err(str::to_owned)?;
        let actions = self
            .runtime_actions()
            .ok_or_else(|| "no runtime".to_owned())?;
        if (actions.launch_with)(card.app_id, card.choice.clone()) {
            Ok(())
        } else {
            self.loading.launches.restore_card(card);
            Err(self
                .launch_refused()
                .unwrap_or("the launch was refused")
                .to_owned())
        }
    }

    /// The card's Copy details: the text goes to the clipboard on the view's next frame.
    pub fn copy_failure_details(&mut self) -> bool {
        self.hold_pending_card();
        let now = self.now_ms();
        self.clipboard = self.runtime().and_then(|runtime| {
            self.loading
                .launches
                .copy_card_details(&runtime.snapshot().state, now)
        });
        self.clipboard.is_some()
    }

    /// Text the view must put on the clipboard, once.
    pub fn take_clipboard(&mut self) -> Option<String> {
        self.clipboard.take()
    }

    /// The card's details, as Copy details puts them on the clipboard.
    pub fn failure_details(&self) -> Option<String> {
        let state = self.runtime()?.snapshot().state;
        self.loading.launches.failure_details(&state)
    }

    /// Open or close the card's Details (the error code, the server's detail, the log tail and
    /// Copy details).
    pub fn failure_toggle_details(&mut self) -> bool {
        self.hold_pending_card();
        self.loading.launches.card_toggle_details()
    }

    /// The loader's step times for the pilot (ms after Play, by step name).
    pub fn loader_steps(&self) -> Option<(Uuid, [Option<u64>; loader::STEP_COUNT])> {
        self.loading.launches.loader_steps()
    }

    /// A failure card is on screen.
    pub fn failure_held(&self) -> bool {
        self.runtime()
            .is_some_and(|runtime| self.card_shown(&runtime.snapshot().state).is_some())
    }

    /// The handoff's fade is under way for `app_id`'s session: the loader's stage still shows over
    /// the first frames, fading out.
    pub(super) fn handoff_shown(&self, app_id: Uuid) -> bool {
        self.loading.launches.handoff_shown(app_id)
    }

    /// A launch followed from its press until its handoff, cancelled or not shown yet included:
    /// what holds the host's sound (`follow_stream_audio`).
    pub(super) fn launch_covered(&self) -> bool {
        self.live.asked.borrow().is_some()
            || self.loading.launches.covers_launch()
            || self.loader_up()
    }

    /// The loader is on screen (from the press until the handoff).
    pub fn loader_up(&self) -> bool {
        self.loading.loader_up()
            || self
                .runtime()
                .is_some_and(|runtime| self.pending_loader(&runtime.snapshot().state).is_some())
    }
}
