//! The session lifecycle on the model (U9): wiring core's [`lifecycle::Life`] state machine to
//! the published state, the model's clock, dispatches, focus, routes and screens.

use crate::model::lifecycle::{CardKindUi, StateUi};
use quasar_client_core::player::{PlayerAction, PlayerState, SessionRecord};
use uuid::Uuid;

use super::lifecycle::{
    self, EndSummary, LifeInputs, ObserveInput, OfferScope, Resume, State, Suspension, ENDED_BY_YOU,
};
use super::nav::Route;
use super::{AppModel, FocusTarget};
use crate::elements;

/// What the lifecycle shows now, for the automation driver and the tests: the state's name, the
/// control focus goes to in it, the session it is about, and the rejoin's time left.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct LifeView {
    pub state: State,
    pub focus: Option<String>,
    pub session_id: Option<Uuid>,
    pub app_id: Option<Uuid>,
    pub rejoin_left_ms: Option<u64>,
    pub summary: Option<EndSummary>,
}

impl AppModel {
    /// Follow the session on screen on every refresh: what the summary records, and the rejoin's
    /// clock. Returns whether what the screen shows changed (the countdown's second).
    pub(super) fn follow_life(&mut self, published: &crate::runtime::Published) -> bool {
        let state: &PlayerState = &published.state;
        let now = self.now_ms();
        let session = state.session_on_screen();
        let readout = session.map(|session| super::hud::Readout::of(state, session));
        let card_shown = self.card_shown(published).is_some();
        let toast_shown = self.loading.launches.toast().is_some();
        let update = self.life.observe_at(
            state,
            ObserveInput {
                fps: readout.as_ref().and_then(|r| r.fps),
                presented_fps: session.and_then(|s| s.stream_health.summary_presented_fps()),
                latency_ms: readout.as_ref().and_then(|r| r.latency_ms),
                card_shown,
                toast_shown,
                now_ms: now,
                now_unix_ms: Some(self.clock.unix_ms()),
            },
        );
        if update.summary_recorded {
            self.want_focus = Some(FocusTarget::Element(elements::SUMMARY_DISMISS.to_owned()));
        }
        update.changed
    }

    /// The app went to the background with `session_id` (of `app_id`) playing, and core was told
    /// to detach from it (`AppModel::entered_background`): remember it for the return, and let the
    /// launch being followed go as a cancel does, so the session's leaving this player shows no
    /// card and holds no Play.
    pub(super) fn leave_running(&mut self, session_id: Uuid, app_id: Uuid) {
        self.loading.launches.leave_running();
        self.live.launch_over();
        self.live.video.set_visible(false);
        self.life
            .leave_running(session_id, app_id, self.clock.unix_ms());
    }

    /// The session this player would keep through a reload (`session id`, `app id`): one playing,
    /// or being brought back. The browser build records it as the page unloads.
    pub fn kept_session(&self) -> Option<(Uuid, Uuid)> {
        let runtime = self.runtime()?;
        lifecycle::kept_through_background(&runtime.snapshot().state)
    }

    /// The page was reloaded (the browser build) while `session_id` (of `app_id`) played, at
    /// `left_unix_ms`. A reload ends the page's peer connections, and the server holds the session
    /// only for its short peer-rejoin grace (`signaling.md` amendment 92): rejoin it as a return
    /// from the background does, as soon as the account is signed in, without waiting for a
    /// Continue playing.
    pub fn resume_after_reload(&mut self, session_id: Uuid, app_id: Uuid, left_unix_ms: i64) {
        self.life
            .resume_after_reload(session_id, app_id, left_unix_ms);
    }

    /// The session a reload rejoins ([`Self::resume_after_reload`]) was played by the account
    /// with this id, and is rejoined for that account only. Where the stored sign-in could not
    /// be restored and another account signs in on the page, the rejoin is dropped: a rejoin
    /// belongs to one account. Unknown (`None`), whoever signs in rejoins.
    pub fn rejoin_only_as(&mut self, account: Option<String>) {
        self.rejoin_account = account;
    }

    /// A reload's rejoin becomes the session left running once the account is signed in: opening
    /// the saved server before that starts the lifecycle afresh ([`Self::reset_loading`]). Not
    /// for another account than the one that played it ([`Self::rejoin_only_as`]).
    pub(super) fn follow_reload(&mut self, state: &PlayerState) {
        let Some(account) = state.authentication.account() else {
            return;
        };
        if let Some(played) = self.rejoin_account.take() {
            if account.id.to_string() != played {
                self.life.forget_reload();
            }
        }
        self.life.follow_reload(true);
    }

    /// The app is back in the foreground (iOS, tvOS). A session left running when it went is
    /// resumed on the next refresh within the grace, and reported ended after it
    /// ([`Self::follow_suspended`]).
    pub fn entering_foreground(&mut self) {
        self.audio.off_screen = false;
        self.life.foreground();
    }

    /// The scene resigned active (on its way back to the background, or under Control Center):
    /// a return not yet acted on is undone, so a session left running is resumed only from an
    /// active scene, at the next return ([`Self::follow_suspended`]).
    pub(super) fn resigned_active(&mut self) {
        self.life.resigned();
    }

    /// After a return from the background with a session left running: within the grace, resume
    /// it (as Continue playing does, but through core's `RejoinTo`: core checks with the server
    /// and reattaches, and a session the server no longer has, or a rejoin that cannot land before
    /// its first frame, shows the could-not-rejoin card through the resume's own failure, the
    /// session left on the server rather than released or relaunched fresh); past it,
    /// the could-not-rejoin card at once. The resume waits, within the grace, until core has
    /// published the detach (the session no longer on screen). Returns whether the screen
    /// changed.
    pub(super) fn follow_suspended(&mut self, state: &PlayerState) -> bool {
        let Some(action) = self.life.follow_suspended(
            self.window_key,
            self.clock.unix_ms(),
            state.session_on_screen().is_some(),
        ) else {
            return false;
        };
        match action {
            Suspension::Rejoin { session_id, app_id } => {
                match self.resume_with(session_id, app_id, Resume::Rejoin, false) {
                    Ok(()) => {
                        self.rejoined_at_press = Some(self.live.presses.get());
                        return true;
                    }
                    Err(refused) => {
                        crate::log_line!(
                            "photon: the session left running was not resumed: {refused}"
                        );
                    }
                }
                self.show_rejoin_expired(session_id, app_id);
            }
            Suspension::Expired { session_id, app_id } => {
                self.show_rejoin_expired(session_id, app_id);
            }
        }
        true
    }

    /// The could-not-rejoin card for `session_id` (of `app_id`), focus on its Launch again.
    fn show_rejoin_expired(&mut self, session_id: Uuid, app_id: Uuid) {
        let now = self.now_ms();
        let failure = self
            .loading
            .launches
            .hold_rejoin_expired(session_id, app_id, now);
        self.want_focus = Some(FocusTarget::Element(
            failure.kind.primary_control(failure.retryable).to_owned(),
        ));
    }

    /// Ask the server which of this account's sessions are live (`GET /v1/sessions`): a sign-in,
    /// Home or a game page entered, a session's end, and every [`lifecycle::DISCOVER_EVERY_MS`]
    /// while Home or a game page is on screen.
    pub(super) fn discover_sessions(&mut self) {
        self.life.discovered(self.now_ms());
        if let Some(runtime) = self.runtime() {
            runtime.dispatch(PlayerAction::DiscoverSessions);
        }
    }

    /// The slow refresh: while Home or a game page is on screen and the window is key, ask again
    /// every [`lifecycle::DISCOVER_EVERY_MS`], so a session that ended elsewhere stops being
    /// offered.
    pub(super) fn discover_tick(&mut self) {
        let on_offer_page = matches!(self.route(), Route::Home | Route::Game(_));
        let frame_showing = on_offer_page && self.window_key && self.frame_showing();
        if self
            .life
            .discover_due(self.now_ms(), on_offer_page, self.window_key, frame_showing)
        {
            self.discover_sessions();
        }
    }

    /// The live session Home offers to continue (the newest), if any: never one this player saw
    /// end, however stale the list it was read from.
    pub(super) fn continue_target<'a>(&self, state: &'a PlayerState) -> Option<&'a SessionRecord> {
        self.life.continue_target(state, OfferScope::Home)
    }

    /// The live session of `app_id` a game page offers to continue (the newest of that game's).
    pub(super) fn continue_target_of<'a>(
        &self,
        state: &'a PlayerState,
        app_id: Uuid,
    ) -> Option<&'a SessionRecord> {
        self.life.continue_target(state, OfferScope::Game(app_id))
    }

    /// Remember that session `id` is over here (ended, failed, refused), so a list read before
    /// its end does not offer it again. The last few only.
    pub(super) fn note_ended(&mut self, id: Uuid) {
        self.life.note_ended(id);
    }

    /// The live session of `app_id` this player can continue, if any.
    pub(super) fn live_session_of(&self, app_id: Uuid) -> Option<Uuid> {
        let runtime = self.runtime()?;
        let state = runtime.snapshot().state;
        self.continue_target_of(&state, app_id)
            .map(|record| record.id)
    }

    /// Continue playing: resume `session_id` (of `app_id`) here, through the launch guard, and
    /// follow it with the loader as a launch is. The list is asked for again first (core resumes
    /// only a session it was offered, and checks it again right before it mints a token).
    pub(super) fn resume_session(&mut self, session_id: Uuid, app_id: Uuid) -> Result<(), String> {
        self.resume_with(session_id, app_id, Resume::Continue, false)
    }

    /// [`Self::resume_session`], through core's action for `how`. When `dismiss_problem` is true,
    /// dispatches [`PlayerAction::DismissProblem`] only after the launch guard accepts the resume,
    /// immediately before the resume actions.
    fn resume_with(
        &mut self,
        session_id: Uuid,
        app_id: Uuid,
        how: Resume,
        dismiss_problem: bool,
    ) -> Result<(), String> {
        if !self.can_play {
            return Err("this build cannot play".into());
        }
        if let Some(refused) = self.launch_refused() {
            return Err(refused.to_owned());
        }
        let runtime = self.runtime().ok_or_else(|| "no runtime".to_owned())?;
        if dismiss_problem {
            runtime.dispatch(PlayerAction::DismissProblem);
        }
        self.life.dismiss_summary();
        self.live.launched.set(true);
        self.live.presses.set(self.live.presses.get() + 1);
        self.live.launch_held.set(true);
        let snapshot = runtime.snapshot();
        let sent_before = super::starts_before(runtime.as_ref(), &snapshot);
        self.live.launch_sent(sent_before);
        let actions = self.live.pending.borrow_mut().press_resume(
            session_id,
            app_id,
            how,
            sent_before,
            &snapshot.state,
        );
        for action in actions {
            runtime.dispatch(action);
        }
        Ok(())
    }

    /// Home's stage Play: Continue playing for a live session, else the featured app's launch.
    pub(super) fn hero_play(&mut self) -> Result<(), String> {
        let featured = match self.screen() {
            crate::screens::Screen::Frame(crate::screens::Frame {
                page: crate::screens::Page::Home(home),
                ..
            }) => match home.hero {
                crate::screens::HeroPanel::Featured(featured) => Some(featured),
                _ => None,
            },
            _ => None,
        }
        .ok_or_else(|| "Home features no app".to_owned())?;
        match featured.session_id {
            Some(session_id) => self.resume_session(session_id, featured.app_id),
            None => self.launch_app(featured.app_id),
        }
    }

    /// The taken-over card's Take back: resume the session here (the other device is told the
    /// same way this one was).
    pub fn take_back(&mut self) -> Result<(), String> {
        self.hold_pending_card();
        let state = self.runtime().map(|runtime| runtime.snapshot().state);
        let plan = self
            .loading
            .launches
            .take_back(state.as_deref())
            .map_err(str::to_owned)?;
        match self.resume_with(
            plan.session_id,
            plan.app_id,
            Resume::Continue,
            plan.dismiss_problem,
        ) {
            Ok(()) => Ok(()),
            Err(refused) => {
                self.loading.launches.restore_card(plan.card);
                Err(refused)
            }
        }
    }

    /// A lifecycle card's way out, instead of Back to game: Leave (Home, the session left running
    /// for the other device, Continue playing focused) and Back to library (Library).
    pub(super) fn leave_card(&mut self, route: Route) {
        if self.route() != route {
            self.navigate(route);
        } else {
            self.follow_frame();
        }
        self.discover_sessions();
        self.want_focus = Some(FocusTarget::Element(match route {
            Route::Home => elements::HOME_HERO_LAUNCH.to_owned(),
            _ => elements::nav_item(route.destination()).to_owned(),
        }));
        if route == Route::Home {
            self.home.focus = Some(elements::HOME_HERO_LAUNCH.to_owned());
            self.home.play_given = true;
        }
    }

    /// End session's summary, recorded as the stop goes out.
    pub(super) fn record_summary(&mut self, state: &PlayerState) {
        let Some(session) = state.session_on_screen() else {
            return;
        };
        let name = Self::app_name(state, session.app_id);
        if self.life.record_summary_at(
            name,
            ENDED_BY_YOU,
            self.now_ms(),
            Some(self.clock.unix_ms()),
        ) {
            self.want_focus = Some(FocusTarget::Element(elements::SUMMARY_DISMISS.to_owned()));
        }
    }

    /// The summary's Dismiss: it goes (as it does when the page is left). Returns whether there was one.
    pub fn dismiss_summary(&mut self) -> bool {
        self.life.dismiss_summary()
    }

    /// The summary over the frame, if any.
    pub fn summary(&self) -> Option<&EndSummary> {
        self.life.summary()
    }

    /// The stream was being rejoined when the session ended, or the session was a resume that
    /// never played: its failure is a rejoin that could not land.
    pub(super) fn rejoin_failed(&self, session_id: Option<Uuid>, resume: bool) -> bool {
        self.life.rejoin_failed(session_id, resume)
    }

    /// The lifecycle's named state now, the control focus goes to in it, and what it is about.
    pub fn life(&self) -> LifeView {
        let Some(runtime) = self.runtime() else {
            return LifeView {
                state: State::Idle,
                focus: None,
                session_id: None,
                app_id: None,
                rejoin_left_ms: None,
                summary: self.life.summary().cloned(),
            };
        };
        let published = runtime.snapshot();
        let card = self.card_shown(&published);
        let state = published.state;
        let loader_up = card.is_none() && self.loader_up();
        let offer_scope = match self.route() {
            Route::Home => Some(OfferScope::Home),
            Route::Game(app_id) => Some(OfferScope::Game(app_id)),
            _ => None,
        };
        let life = self.life.view(LifeInputs {
            state: &state,
            card_shown: card.as_ref(),
            loader_up,
            session_shown: self.session_shown(&state),
            offer_scope,
            now_ms: self.now_ms(),
        });
        let focus = match life.state {
            State::ContinuePlaying => Some(match self.route() {
                Route::Game(_) => elements::GAME_LAUNCH,
                _ => elements::HOME_HERO_LAUNCH,
            }),
            state => {
                let primary = card
                    .as_ref()
                    .map(|card| card.failure.kind.primary_control(card.failure.retryable));
                state.focus(primary)
            }
        }
        .map(str::to_owned);
        LifeView {
            state: life.state,
            focus,
            session_id: life.session_id,
            app_id: life.app_id,
            rejoin_left_ms: life.rejoin_left_ms,
            summary: life.summary,
        }
    }

    /// `alerts` with the rejoin's own in place of the generic recovery banner, while the stream is
    /// being rejoined: its title, its sentence and the time left in mono (U9).
    pub(super) fn with_rejoin(&self, mut alerts: Vec<super::hud::Alert>) -> Vec<super::hud::Alert> {
        use super::hud::{Alert, AlertKind, Tone};
        let Some((title, message, figure)) = self.life.rejoin_alert(self.now_ms()) else {
            return alerts;
        };
        alerts.retain(|alert| alert.kind != AlertKind::Network);
        let at = alerts
            .iter()
            .position(|alert| alert.tone == Tone::Warning)
            .unwrap_or(alerts.len());
        alerts.insert(
            at,
            Alert {
                kind: AlertKind::Network,
                tone: Tone::Warning,
                title,
                message,
                figure: Some(figure),
                dismissable: false,
            },
        );
        alerts
    }
}
