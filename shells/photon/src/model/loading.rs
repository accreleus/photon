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
//!   comes back where the launch was pressed ([`Following::origin`], #106), on the control that
//!   launched it while it is still drawn: the game's page with Play focused, a library or More
//!   like this tile, Home's Play or tile, a My sessions row's Resume, the page under the palette;
//!   never a game page whose game has left the library. A Play pressed while the cancelled session
//!   is still ending is sent as soon as it has gone (the loader shows it meanwhile).
//! - A launch the server refused leaves a toast over the page it was pressed on.
//! - A session that ended with a failure holds its card (title, reason, the app log tail) until
//!   the person picks Back to game, Try again or Copy details.
//! - A sign-out or another server drops all of it.

use crate::model::lifecycle::CardKindUi;
use quasar_client_core::player::{
    ActiveSession, AuthenticationState, LaunchProgress, LibraryState, PlaybackPhase, PlayerAction,
    PlayerState,
};
use uuid::Uuid;

use super::game::LaunchChoice;
use super::loader::{self, Failure, Loader, LoaderView, Toast};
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

/// The launch being followed.
pub(super) struct Following {
    pub(super) app_id: Uuid,
    pub(super) session_id: Option<Uuid>,
    pub(super) loader: Loader,
    pub(super) choice: LaunchChoice,
    /// A Continue playing (core's `ReattachTo`), not a launch: a failure before it plays is a
    /// session that could not be rejoined (U9).
    pub(super) resume: bool,
    /// Where the launch was pressed (the frame's route, under the loader, which no press can
    /// change while the loader is up): where its Cancel comes back to (#106).
    pub(super) origin: Origin,
    /// The runtime had published this many states at the press: anything about this launch comes
    /// later.
    since: u64,
    /// The session the snapshot held at the press (an earlier launch's): never this launch's.
    stale: Option<ActiveSession>,
    /// The player's problem at the press: a different one while the press's session is still the
    /// stale one is core's answer (a resume refused before it built a session).
    problem_at_press: Option<quasar_client_core::player::PlayerProblem>,
    /// A session of this launch has been seen.
    bound: bool,
    /// Cancel was pressed: the loader is gone, the stop is on its way.
    pub(super) cancelled: bool,
    /// What the loader showed at the last refresh (`None` once revealed or cancelled).
    pub(super) view: Option<LoaderView>,
    /// When the loader handed off to the stream (the model's clock): its stage fades over the
    /// first frames until [`HANDOFF_MS`] later.
    pub(super) revealed_at: Option<u64>,
    /// The handoff's fade is over.
    pub(super) handoff_over: bool,
}

impl Following {
    /// Whether `state`'s session is this launch's: published after the press, of this app, not
    /// the launch the press saw, and the same session once one was seen.
    fn owns<'a>(&self, state: &'a PlayerState, publishes: u64) -> Option<&'a ActiveSession> {
        let session = state.session.as_ref()?;
        // Core numbers its launches (`LaunchProgress::launch`): a session of the launch the press
        // saw is never this one's, even when it ended the same way.
        let fresh = publishes > self.since
            && self
                .stale
                .as_ref()
                .is_none_or(|stale| stale.progress.launch != session.progress.launch);
        let same = session.app_id == self.app_id
            && match (self.session_id, session.id) {
                (Some(old), Some(new)) => old == new,
                _ => true,
            };
        ((self.bound || fresh) && same).then_some(session)
    }

    /// Whether core has answered this launch with its end (a terminal session of its own, or a
    /// problem and no session), whether or not a refresh has taken the answer in.
    fn answered(&self, state: &PlayerState, publishes: u64) -> bool {
        launch_answered(
            self.app_id,
            self.since,
            self.stale.as_ref(),
            self.problem_at_press.as_ref(),
            state,
            publishes,
        )
    }
}

/// A failure card held on screen until the person leaves it.
#[derive(Clone)]
pub(super) struct HeldCard {
    pub(super) app_id: Uuid,
    pub(super) session_id: Option<Uuid>,
    pub(super) failure: Failure,
    pub(super) details_open: bool,
    pub(super) choice: LaunchChoice,
    /// Copy details said "Copied" until then (the model's clock).
    pub(super) copied_until: Option<u64>,
    /// Its actions take no press before then (the model's clock): a card that appears mid-game
    /// must not take the Return, Space or pad A the player was still holding for the game
    /// ([`super::lifecycle::CARD_ARM_MS`]).
    pub(super) armed_at_ms: u64,
}

/// How a launch that ended without a cancel shows.
pub(super) enum Ending {
    Toast(ShownToast),
    Card(HeldCard),
}

/// The card's primary action, focused when it shows: Try again when the failure is safe to retry,
/// else Back to game; a lifecycle card's own (`screens::FailurePanel::actions`).
fn card_primary(failure: &Failure) -> &'static str {
    failure.kind.primary_control(failure.retryable)
}

/// The toast for a refusal, the card for a failure, nothing for a plain stop. `rejoin`: the
/// session was being rejoined, or was a resume that never played, so a failure that is not a
/// takeover or a lost host is a session that could not be rejoined (U9).
fn ending(
    state: &PlayerState,
    app_id: Uuid,
    session_id: Option<Uuid>,
    choice: &LaunchChoice,
    rejoin: bool,
) -> Option<Ending> {
    let problem = state.problem.as_ref()?;
    let phase = state.session.as_ref().map(|session| session.phase);
    let name = AppModel::app_name(state, app_id);
    if loader::is_refusal(problem, phase)
        || problem.kind == quasar_client_core::player::ProblemKind::Compatibility
    {
        return Some(Ending::Toast(ShownToast {
            toast: loader::launch_toast(problem, &name),
            until_ms: None,
            details_open: false,
            app_id,
            choice: choice.clone(),
            session_id: problem.session_id,
        }));
    }
    let detail = || Some(problem.message.clone()).filter(|m| !m.trim().is_empty());
    let failure = match loader::failure_card(problem) {
        Some(failure) if rejoin && failure.kind == super::lifecycle::CardKind::Failure => {
            super::lifecycle::rejoin_expired(detail())
        }
        Some(failure) => failure,
        // A resume core refused outright (the session is no longer offered): its card, not a
        // loader that goes with nothing said.
        None if rejoin => super::lifecycle::rejoin_expired(detail()),
        None => return None,
    };
    // The Details (code, detail, log tail, Copy) start closed, however short the log.
    Some(Ending::Card(HeldCard {
        app_id,
        session_id,
        failure,
        details_open: false,
        choice: choice.clone(),
        copied_until: None,
        armed_at_ms: 0,
    }))
}

/// Whether core has answered a launch of `app_id` pressed at publish `since` (when `stale` was
/// the session on record) with its end: a terminal session of that launch, or a problem and no
/// session. Read straight off the published state, so it holds before a refresh takes it in.
fn launch_answered(
    app_id: Uuid,
    since: u64,
    stale: Option<&ActiveSession>,
    problem_at_press: Option<&quasar_client_core::player::PlayerProblem>,
    state: &PlayerState,
    publishes: u64,
) -> bool {
    if publishes <= since {
        return false;
    }
    match state.session.as_ref() {
        // Still the session the press saw (core refused before it built one: a resume of a
        // session that is gone, a Take back too late): a new problem is the answer.
        Some(session)
            if stale.is_some_and(|stale| stale.progress.launch == session.progress.launch) =>
        {
            state.problem.is_some() && state.problem.as_ref() != problem_at_press
        }
        Some(session) => session.app_id == app_id && session.phase.is_terminal(),
        None => state.problem.is_some(),
    }
}

/// The session a launch shows before core has published one for it: launching, nothing reached.
fn pending_session(app_id: Uuid) -> ActiveSession {
    ActiveSession {
        id: None,
        app_id,
        phase: PlaybackPhase::Launching,
        server_state: None,
        stream: None,
        state_detail: None,
        reconnect_attempt: 0,
        next_attempt_at_ms: None,
        microphone: false,
        stream_health: Default::default(),
        background_media_active: false,
        audio_output: None,
        microphone_available: true,
        progress: LaunchProgress::default(),
        decoded_codec: None,
        transport_fallback: None,
        swap_target: None,
    }
}

/// A toast over the frame: an info toast until its time is up, an error until the person
/// dismisses it (its close, Escape, B) or what it says is resolved (core's problem goes, another
/// launch starts, a sign-out).
#[derive(Clone)]
pub(super) struct ShownToast {
    pub(super) toast: Toast,
    /// When an info toast goes; `None` for one that stays.
    pub(super) until_ms: Option<u64>,
    pub(super) details_open: bool,
    /// The launch it refused, for Try again.
    pub(super) app_id: Uuid,
    pub(super) choice: LaunchChoice,
    /// The running session a refusal named (`home_in_use`, the quota), for Go to your session.
    pub(super) session_id: Option<Uuid>,
}

impl ShownToast {
    /// What the frame draws.
    pub(super) fn panel(&self) -> crate::screens::ToastPanel {
        crate::screens::ToastPanel {
            toast: self.toast.clone(),
            details_open: self.details_open,
        }
    }
}

#[derive(Default)]
pub(super) struct LoadingUi {
    pub(super) following: Option<Following>,
    pub(super) card: Option<HeldCard>,
    pub(super) toast: Option<ShownToast>,
    /// A tile's Play the shell refused itself (a launch already out, no runtime): said over the
    /// frame until dismissed ([`AppModel::say_play_refused`]).
    pub(super) refused: Option<super::loader::Toast>,
    /// The player's problem the toast or the card says (the frame's banner does not repeat it);
    /// dismissed in core once the toast goes or the card is left.
    pub(super) represented: Option<quasar_client_core::player::PlayerProblem>,
    /// A loader's phrases differ launch to launch; fixed in tests through [`AppModel`]'s seed.
    launches: u64,
    /// Where the last Play the guard let go was pressed, with the press it belongs to (the
    /// runtime's `presses`): taken by that launch's following, sent or still waiting (#106).
    pub(super) pressed: Option<(u64, Origin)>,
}

impl LoadingUi {
    /// The loader is on screen (a launch followed, not revealed, not cancelled).
    pub(super) fn loader_up(&self) -> bool {
        self.following
            .as_ref()
            .is_some_and(|following| following.view.as_ref().is_some_and(|v| !v.revealed))
    }

    /// The session on screen is being cancelled: the frame shows instead.
    pub(super) fn cancelling(&self, session: &ActiveSession) -> bool {
        self.following
            .as_ref()
            .is_some_and(|following| following.cancelled && following.app_id == session.app_id)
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
        let launches = self.loading.launches;
        self.loading = LoadingUi {
            launches,
            ..LoadingUi::default()
        };
        *self.live.asked.borrow_mut() = None;
        *self.live.queued.borrow_mut() = None;
        self.live.winding_down.set(false);
        self.clipboard = None;
        self.life = Default::default();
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
        self.loading.card = None;
        self.loading.toast = None;
        // Another launch: the last session's summary has had its moment, and nothing recorded
        // of the session before it (a takeover's samples, its rejoin) carries into this one.
        self.life.summary = None;
        self.life.tracker = Default::default();
        let now = self.now_ms();
        // The same seed and start the press's loader was drawn with (`press_loader`).
        let seed = self.next_loader_seed();
        self.loading.launches += 1;
        let mut loader = Loader::new(shown_ms.get().unwrap_or(now), seed);
        let view = self
            .runtime()
            .map(|runtime| Self::app_name(&runtime.snapshot().state, app_id))
            .map(|name| loader.observe(&pending_session(app_id), &name, now));
        let origin = self.take_pressed();
        self.loading.following = Some(Following {
            app_id,
            session_id: None,
            loader,
            choice,
            resume: resume.is_some(),
            origin,
            since: publishes,
            stale,
            problem_at_press,
            bound: false,
            cancelled: false,
            revealed_at: None,
            handoff_over: false,
            view,
        });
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
        self.loader_seed ^ (self.loading.launches + 1)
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
            .following
            .as_ref()
            .filter(|following| !following.cancelled && !following.bound)
        {
            // Answered meanwhile: its toast or card shows instead.
            if self.ending_now(state).is_some() {
                return None;
            }
            return following.view.clone().map(|view| (following.app_id, view));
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
        let mut chars = refused.chars();
        let body = match chars.next() {
            Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
            None => String::new(),
        };
        self.loading.refused = Some(super::loader::Toast {
            variant: super::loader::ToastVariant::Danger,
            title: format!("{name} didn't start"),
            body,
            action: None,
            detail: None,
        });
    }

    pub(super) fn app_name(state: &PlayerState, app_id: Uuid) -> String {
        match &state.library {
            LibraryState::Ready { items, .. } => items
                .iter()
                .find(|item| item.id == app_id)
                .map(|item| item.name.clone()),
            _ => None,
        }
        .unwrap_or_else(|| "the game".to_owned())
    }

    /// Follow the published state on every refresh (the clocks move between publishes too).
    /// Returns whether what the loader, the card or the toast shows changed.
    pub(super) fn follow_loading(&mut self, state: &PlayerState, publishes: u64) -> bool {
        let now = self.now_ms();
        let mut changed = false;
        // An info toast's time is up; one that stays goes once what it says is resolved (core no
        // longer holds the problem it stands for).
        let resolved = self
            .loading
            .represented
            .as_ref()
            .is_some_and(|problem| state.problem.as_ref() != Some(problem));
        if self.loading.toast.as_ref().is_some_and(|toast| {
            toast.until_ms.is_some_and(|until| until <= now)
                || (toast.until_ms.is_none() && resolved)
        }) {
            self.loading.toast = None;
            self.dismiss_represented(state);
            changed = true;
        }
        // Copy details' "Copied" has had its moment.
        if let Some(card) = self.loading.card.as_mut() {
            if card.copied_until.is_some_and(|until| until <= now) {
                card.copied_until = None;
                changed = true;
            }
        }
        // A session nobody pressed Play for (the debug launch, a session found running): followed
        // from when it was first seen.
        if self.loading.following.is_none() {
            if let Some(session) = self.session_shown(state) {
                self.loading.launches += 1;
                self.loading.following = Some(Following {
                    app_id: session.app_id,
                    session_id: session.id,
                    loader: Loader::new(now, self.loader_seed ^ self.loading.launches),
                    choice: LaunchChoice::ServerDefault,
                    resume: false,
                    origin: Origin::at(self.route()),
                    since: publishes.saturating_sub(1),
                    stale: None,
                    problem_at_press: None,
                    bound: true,
                    cancelled: false,
                    revealed_at: None,
                    handoff_over: false,
                    view: None,
                });
                self.loading.card = None;
                changed = true;
            }
        }
        let Some(following) = self.loading.following.as_mut() else {
            return changed;
        };
        let name = Self::app_name(state, following.app_id);
        match following.owns(state, publishes).cloned() {
            Some(session) if !session.phase.is_terminal() => {
                following.bound = true;
                following.session_id = session.id.or(following.session_id);
                let view = (!following.cancelled)
                    .then(|| following.loader.observe(&session, &name, now))
                    .filter(|view| !view.revealed);
                if following.view != view {
                    following.view = view;
                    changed = true;
                }
                // The handoff: stamped once, at the refresh that revealed the stream; the
                // screen changes again when its fade is over.
                if !following.cancelled && following.loader.revealed() {
                    let at = *following.revealed_at.get_or_insert(now);
                    if !following.handoff_over && now.saturating_sub(at) >= HANDOFF_MS {
                        following.handoff_over = true;
                        changed = true;
                    }
                }
            }
            Some(_) => {
                let following = self.loading.following.take().expect("followed above");
                self.launch_ended(state, following);
                changed = true;
            }
            // This launch's own session went away without a terminal state (the player let it go),
            // or the launch was answered with a problem and no session at all.
            None if following.bound || following.answered(state, publishes) => {
                let following = self.loading.following.take().expect("followed above");
                self.launch_ended(state, following);
                changed = true;
            }
            // Not published yet: the loader runs on its clock from the press.
            None => {
                let view = (!following.cancelled)
                    .then(|| {
                        following
                            .loader
                            .observe(&pending_session(following.app_id), &name, now)
                    })
                    .filter(|view| !view.revealed);
                if following.view != view {
                    following.view = view;
                    changed = true;
                }
            }
        }
        changed
    }

    /// The followed launch ended: nothing more for a cancel (the frame came back at the cancel),
    /// a toast for a refusal, the card for a failure, nothing for a plain stop.
    fn launch_ended(&mut self, state: &PlayerState, following: Following) {
        if following.cancelled {
            // The cancelled session has gone: a Play pressed meanwhile can go now.
            self.live.winding_down.set(false);
            return;
        }
        let Some(problem) = state.problem.as_ref() else {
            return;
        };
        self.loading.represented = Some(problem.clone());
        let rejoin = self.rejoin_failed(following.session_id, following.resume);
        match ending(
            state,
            following.app_id,
            following.session_id,
            &following.choice,
            rejoin,
        ) {
            Some(Ending::Toast(toast)) => self.hold_toast(toast),
            Some(Ending::Card(mut card)) => {
                self.want_focus =
                    Some(FocusTarget::Element(card_primary(&card.failure).to_owned()));
                card.armed_at_ms = self.now_ms() + super::lifecycle::CARD_ARM_MS;
                self.loading.card = Some(card);
            }
            None => {}
        }
    }

    /// Hold `toast` over the frame: an info toast for [`loader::TOAST_MS`] from now, an error
    /// until it is dismissed or resolved.
    fn hold_toast(&mut self, mut toast: ShownToast) {
        toast.until_ms = (!toast.toast.stays()).then(|| self.now_ms() + loader::TOAST_MS);
        self.loading.toast = Some(toast);
    }

    /// A toast the screen already shows but the refresh has not held yet: held now, so an action
    /// on it acts on the toast the person sees.
    fn hold_pending_toast(&mut self) {
        if self.loading.toast.is_some() {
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
            self.loading.following = None;
            self.loading.represented = state.problem.clone();
            self.hold_toast(toast);
        }
    }

    /// The toast's close (and Escape, B): it goes, and core's problem with it. Returns whether
    /// there was one.
    pub fn dismiss_toast(&mut self) -> bool {
        self.hold_pending_toast();
        if self.loading.toast.take().is_none() {
            if self.loading.refused.take().is_some() {
                self.focus_after_toast();
                return true;
            }
            // The sound output's toast (U12), when it is the one shown.
            if self.dismiss_audio_toast() {
                self.focus_after_toast();
                return true;
            }
            return false;
        }
        if let Some(runtime) = self.runtime() {
            self.dismiss_represented(&runtime.snapshot().state);
        }
        self.focus_after_toast();
        true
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
        match self.loading.toast.as_mut() {
            Some(toast) if toast.toast.detail.is_some() => {
                toast.details_open = !toast.details_open;
                true
            }
            _ => false,
        }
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
        let toast = self
            .loading
            .toast
            .clone()
            .ok_or_else(|| "no toast".to_owned())?;
        match toast.toast.action {
            Some(loader::ToastAction::TryAgain) => {}
            Some(loader::ToastAction::OpenSession) => {
                self.dismiss_toast();
                if self.route() != Route::Home {
                    self.navigate(Route::Home);
                }
                // The running session's own Resume (its live card), never another game's Play;
                // without one on Home, the lit Home destination.
                let target = self
                    .live_session_target(toast.session_id)
                    .unwrap_or_else(|| elements::nav_item(Route::Home.destination()).to_owned());
                self.want_focus = Some(FocusTarget::Element(target));
                return Ok(());
            }
            None => return Err("this refusal has no action".into()),
        }
        self.loading.toast = None;
        let actions = self
            .runtime_actions()
            .ok_or_else(|| "no runtime".to_owned())?;
        if (actions.launch_with)(toast.app_id, toast.choice.clone()) {
            // Only now is the problem it stood for left behind (the new launch replaces it).
            self.loading.represented = None;
            Ok(())
        } else {
            self.loading.toast = Some(toast);
            Err(self
                .launch_refused()
                .unwrap_or("the launch was refused")
                .to_owned())
        }
    }

    /// A toast is on the frame (held, or about to be).
    pub(super) fn toast_shown(&self) -> bool {
        self.loading.toast.is_some()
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
        let following = self.loading.following.as_ref().filter(|following| {
            !following.cancelled && (following.bound || following.answered(state, publishes))
        })?;
        let ended = state
            .session
            .as_ref()
            .is_none_or(|session| session.phase.is_terminal());
        let rejoin = self.rejoin_failed(following.session_id, following.resume);
        ended
            .then(|| {
                ending(
                    state,
                    following.app_id,
                    following.session_id,
                    &following.choice,
                    rejoin,
                )
            })
            .flatten()
    }

    /// The failure card to show: held, or about to be; never once signed out.
    pub(super) fn card_shown(&self, state: &PlayerState) -> Option<HeldCard> {
        if !Self::signed_in(state) {
            return None;
        }
        self.loading
            .card
            .clone()
            .or_else(|| match self.ending_now(state) {
                Some(Ending::Card(card)) => Some(card),
                _ => None,
            })
    }

    /// Dismiss the player's problem the toast or the card stood for, once nothing shows it.
    pub(super) fn dismiss_represented_now(&mut self, state: &PlayerState) {
        self.dismiss_represented(state);
    }

    fn dismiss_represented(&mut self, state: &PlayerState) {
        let Some(problem) = self.loading.represented.take() else {
            return;
        };
        if state.problem.as_ref() == Some(&problem) {
            if let Some(runtime) = self.runtime() {
                runtime.dispatch(PlayerAction::DismissProblem);
            }
        }
    }

    /// The frame's banner leaves out the problem a toast or a card says.
    pub(super) fn problem_represented(
        &self,
        problem: &quasar_client_core::player::PlayerProblem,
    ) -> bool {
        self.loading.represented.as_ref() == Some(problem)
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
        let Some(following) = self
            .loading
            .following
            .as_mut()
            .filter(|following| !following.cancelled && following.view.is_some())
        else {
            return false;
        };
        following.cancelled = true;
        following.view = None;
        let app_id = following.app_id;
        let origin = following.origin.clone();
        if following.resume {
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
        let Some(following) = self
            .loading
            .following
            .as_mut()
            .filter(|following| !following.cancelled && Some(following.app_id) == shown)
        else {
            return true;
        };
        following.cancelled = true;
        following.view = None;
        self.live.launching.set(None);
        self.live.winding_down.set(true);
        self.live.video.set_visible(false);
        self.follow_frame();
        true
    }

    /// The stall's Keep waiting: one more full budget.
    pub fn loader_keep_waiting(&mut self) -> bool {
        let Some(following) = self.loading.following.as_mut() else {
            return false;
        };
        let stalled = following
            .view
            .as_ref()
            .is_some_and(|view| view.can_keep_waiting);
        if stalled {
            following.loader.keep_waiting();
            if let Some(view) = following.view.as_mut() {
                view.stall = None;
                view.can_keep_waiting = false;
                view.details_open = false;
                for state in &mut view.rail {
                    if *state == loader::StepState::Stalled {
                        *state = loader::StepState::Active;
                    }
                }
            }
            self.want_focus = Some(FocusTarget::Element(elements::LOADER_CANCEL.to_owned()));
        }
        stalled
    }

    /// The stall's Details: open or close the explanation under its sentence. Returns whether
    /// there was a stall to explain.
    pub fn loader_toggle_details(&mut self) -> bool {
        let Some(following) = self.loading.following.as_mut() else {
            return false;
        };
        let Some(view) = following.view.as_mut().filter(|view| view.stall.is_some()) else {
            return false;
        };
        view.details_open = following.loader.toggle_details();
        true
    }

    /// A card the screen already shows but the refresh has not held yet: held now, so an action on
    /// it acts on the card the person sees.
    pub(super) fn hold_pending_card(&mut self) {
        if self.loading.card.is_some() {
            return;
        }
        let Some(runtime) = self.runtime() else {
            return;
        };
        let state = runtime.snapshot().state;
        if let Some(Ending::Card(mut card)) = self.ending_now(&state) {
            if self.live.asked.borrow_mut().take().is_some() {
                self.forget_pressed();
            }
            self.loading.following = None;
            self.loading.represented = state.problem.clone();
            card.armed_at_ms = self.now_ms() + super::lifecycle::CARD_ARM_MS;
            self.loading.card = Some(card);
        }
    }

    /// Whether the card on screen takes a press of its actions yet: not for its first
    /// [`super::lifecycle::CARD_ARM_MS`], so a key or button still held for the game when it
    /// appeared does not press its primary. Focus stays where it is.
    pub(super) fn card_armed(&mut self) -> Result<(), String> {
        self.hold_pending_card();
        match &self.loading.card {
            Some(card) if self.now_ms() < card.armed_at_ms => {
                Err("the card has just appeared and takes no press yet".into())
            }
            _ => Ok(()),
        }
    }

    /// The card's Back to game.
    pub fn failure_back(&mut self) -> bool {
        self.hold_pending_card();
        let Some(card) = self.loading.card.take() else {
            return false;
        };
        if let Some(runtime) = self.runtime() {
            self.dismiss_represented(&runtime.snapshot().state);
        }
        // A takeover's Leave and a lost host's Back to library have their own way out (U9).
        if self.leave_card(card.failure.kind).is_none() {
            self.return_to_game(card.app_id);
        }
        true
    }

    /// The card's Try again: the same launch, through the launch guard.
    pub fn failure_retry(&mut self) -> Result<(), String> {
        self.hold_pending_card();
        let card = self
            .loading
            .card
            .clone()
            .ok_or_else(|| "no failure card".to_owned())?;
        if !card.failure.retryable {
            return Err("this failure cannot be retried".into());
        }
        self.loading.card = None;
        self.loading.represented = None;
        let actions = self
            .runtime_actions()
            .ok_or_else(|| "no runtime".to_owned())?;
        if (actions.launch_with)(card.app_id, card.choice.clone()) {
            Ok(())
        } else {
            self.loading.card = Some(card);
            Err(self
                .launch_refused()
                .unwrap_or("the launch was refused")
                .to_owned())
        }
    }

    /// The card's Copy details: the text goes to the clipboard on the view's next frame.
    pub fn copy_failure_details(&mut self) -> bool {
        self.hold_pending_card();
        self.clipboard = self.failure_details();
        // The button says "Copied" for a moment, so the press is seen to have worked.
        let until = self.now_ms() + loader::COPIED_MS;
        if let (Some(card), true) = (self.loading.card.as_mut(), self.clipboard.is_some()) {
            card.copied_until = Some(until);
        }
        self.clipboard.is_some()
    }

    /// Text the view must put on the clipboard, once.
    pub fn take_clipboard(&mut self) -> Option<String> {
        self.clipboard.take()
    }

    /// The card's details, as Copy details puts them on the clipboard.
    pub fn failure_details(&self) -> Option<String> {
        let card = self.loading.card.as_ref()?;
        let state = self.runtime()?.snapshot().state;
        let name = Self::app_name(&state, card.app_id);
        let id = card.session_id.map(|id| id.to_string());
        Some(card.failure.details_text(&name, id.as_deref()))
    }

    /// Open or close the card's Details (the error code, the server's detail, the log tail and
    /// Copy details).
    pub fn failure_toggle_details(&mut self) -> bool {
        self.hold_pending_card();
        match self.loading.card.as_mut() {
            Some(card) => {
                card.details_open = !card.details_open;
                true
            }
            _ => false,
        }
    }

    /// The loader's step times for the pilot (ms after Play, by step name).
    pub fn loader_steps(&self) -> Option<(Uuid, [Option<u64>; loader::STEP_COUNT])> {
        let following = self.loading.following.as_ref()?;
        Some((following.app_id, following.loader.step_times()))
    }

    /// A failure card is on screen.
    pub fn failure_held(&self) -> bool {
        self.runtime()
            .is_some_and(|runtime| self.card_shown(&runtime.snapshot().state).is_some())
    }

    /// The handoff's fade is under way for `app_id`'s session: the loader's stage still shows over
    /// the first frames, fading out.
    pub(super) fn handoff_shown(&self, app_id: Uuid) -> bool {
        self.loading.following.as_ref().is_some_and(|following| {
            following.app_id == app_id && following.revealed_at.is_some() && !following.handoff_over
        })
    }

    /// A launch followed from its press until its handoff, cancelled or not shown yet included:
    /// what holds the host's sound (`follow_stream_audio`).
    pub(super) fn launch_covered(&self) -> bool {
        self.live.asked.borrow().is_some()
            || self
                .loading
                .following
                .as_ref()
                .is_some_and(|following| !following.cancelled && !following.loader.revealed())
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
