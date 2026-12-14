//! The session lifecycle on the model (U9): finding a live session to continue, resuming it, the
//! rejoin alert's clock, the cards' lifecycle actions (Take back, Leave, Back to library) and the
//! end summary. The rules are [`super::lifecycle`]'s; this file connects them to the published
//! state, the model's clock and the frame.

use crate::model::lifecycle::{CardKindUi, StateUi};
use quasar_client_core::player::{LibraryState, PlayerAction, PlayerState, SessionRecord};
use uuid::Uuid;

use super::game::LaunchChoice;
use super::lifecycle::{self, CardKind, EndSummary, State, Tracker, ENDED_BY_YOU};
use super::nav::Route;
use super::{AppModel, Asked, FocusTarget};
use crate::elements;

/// The lifecycle's state on the model.
#[derive(Debug, Default)]
pub(super) struct LifeUi {
    /// The session on screen, recorded for the rejoin alert and the summary.
    pub(super) tracker: Tracker,
    /// The summary of the session ended here, over the frame until it is dismissed.
    pub(super) summary: Option<EndSummary>,
    /// Sessions this player saw end (newest last, [`ENDED_KEPT`] at most): never offered to
    /// continue, until a fresh list from the server says otherwise.
    pub(super) ended: Vec<Uuid>,
    /// The live-session list on record when a session was last marked ended: a different one
    /// is the server's fresh answer.
    pub(super) list_at_mark: Option<Vec<SessionRecord>>,
    /// The session whose confirmed stop was last marked.
    pub(super) stopped_seen: Option<Uuid>,
    /// When the live sessions were last asked for (the model's clock).
    pub(super) discovered_at: Option<u64>,
    /// The session left running on the host when the app went to the background (iOS, tvOS),
    /// until the return resumes it or reports it ended.
    pub(super) suspended: Option<Suspended>,
}

/// A session this device detached from as the app went to the background, kept on the host for a
/// return within the grace ([`lifecycle::REJOIN_GRACE_MS`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Suspended {
    pub(super) session_id: Uuid,
    pub(super) app_id: Uuid,
    /// When the app left (wall time, UNIX ms: the server's grace runs while the device sleeps).
    pub(super) left_unix_ms: i64,
    /// The app is back in the foreground: the next refresh resumes the session, or reports it
    /// ended.
    pub(super) back: bool,
}

/// How a session is resumed here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resume {
    /// The person's Continue playing (or Take back): core's `ReattachTo`, which launches the
    /// same app fresh when the session turns out unreachable before its first frame.
    Continue,
    /// The app's own rejoin on a return from the background: core's `RejoinTo`, which leaves an
    /// unreachable session running on the server and reports it (the could-not-rejoin card).
    Rejoin,
}

/// How often the live sessions are asked for again while Home or a game page is on screen. The
/// web client reads them once per visit to its page; Photon's pages stay up for hours, so a slow
/// refresh keeps a session that ended elsewhere from being offered.
pub const DISCOVER_EVERY_MS: u64 = 30_000;

/// How many ended sessions the model remembers.
const ENDED_KEPT: usize = 16;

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
    pub(super) fn follow_life(&mut self, state: &PlayerState) -> bool {
        let now = self.now_ms();
        if let Some(id) = state
            .session
            .as_ref()
            .filter(|session| {
                lifecycle::session_gone(Some(session), session.id.unwrap_or_default())
            })
            .and_then(|session| session.id)
            // Once per stop: the record stays published until the next launch, and a fresh list
            // that unmarks it must not be undone at the next refresh.
            .filter(|id| self.life.stopped_seen != Some(*id))
        {
            self.life.stopped_seen = Some(id);
            self.life.list_at_mark = Some(state.resumable_sessions.clone());
            self.note_ended(id);
            self.record_ended_elsewhere(state);
        }
        self.follow_discovered(state);
        let session = state.session_on_screen();
        let readout = session.map(|session| super::hud::Readout::of(state, session));
        self.life.tracker.observe(
            session,
            readout.as_ref().and_then(|r| r.fps),
            readout.as_ref().and_then(|r| r.latency_ms),
            now,
        )
    }

    /// The app went to the background with `session_id` (of `app_id`) playing, and core was told
    /// to detach from it (`AppModel::entered_background`): remember it for the return, and let the
    /// launch being followed go as a cancel does, so the session's leaving this player shows no
    /// card and holds no Play.
    pub(super) fn leave_running(&mut self, session_id: Uuid, app_id: Uuid) {
        if let Some(following) = self.loading.following.as_mut() {
            following.cancelled = true;
            following.view = None;
        }
        self.live.launching.set(None);
        self.live.video.set_visible(false);
        self.life.suspended = Some(Suspended {
            session_id,
            app_id,
            left_unix_ms: self.clock.unix_ms(),
            back: false,
        });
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
        self.reload_rejoin = Some((session_id, app_id, left_unix_ms));
    }

    /// A reload's rejoin becomes the session left running once the account is signed in: opening
    /// the saved server before that starts the lifecycle afresh ([`Self::reset_loading`]).
    pub(super) fn follow_reload(&mut self, state: &PlayerState) {
        if state.authentication.account().is_none() {
            return;
        }
        if let Some((session_id, app_id, left_unix_ms)) = self.reload_rejoin.take() {
            self.life.suspended = Some(Suspended {
                session_id,
                app_id,
                left_unix_ms,
                back: true,
            });
        }
    }

    /// The app is back in the foreground (iOS, tvOS). A session left running when it went is
    /// resumed on the next refresh within the grace, and reported ended after it
    /// ([`Self::follow_suspended`]).
    pub fn entering_foreground(&mut self) {
        if let Some(suspended) = self.life.suspended.as_mut() {
            suspended.back = true;
        }
    }

    /// The scene resigned active (on its way back to the background, or under Control Center):
    /// a return not yet acted on is undone, so a session left running is resumed only from an
    /// active scene, at the next return ([`Self::follow_suspended`]).
    pub(super) fn resigned_active(&mut self) {
        if let Some(suspended) = self.life.suspended.as_mut() {
            suspended.back = false;
        }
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
        let Some(suspended) = self
            .life
            .suspended
            .filter(|suspended| suspended.back && self.window_key)
        else {
            return false;
        };
        let in_grace = lifecycle::back_within_grace(suspended.left_unix_ms, self.clock.unix_ms());
        if in_grace && state.session_on_screen().is_some() {
            return false;
        }
        self.life.suspended = None;
        if in_grace {
            match self.resume_with(suspended.session_id, suspended.app_id, Resume::Rejoin) {
                Ok(()) => return true,
                Err(refused) => {
                    crate::log_line!("photon: the session left running was not resumed: {refused}");
                }
            }
        }
        self.show_rejoin_expired(suspended.session_id, suspended.app_id);
        true
    }

    /// The could-not-rejoin card for `session_id` (of `app_id`), focus on its Launch again.
    fn show_rejoin_expired(&mut self, session_id: Uuid, app_id: Uuid) {
        let failure = lifecycle::rejoin_expired(None);
        self.want_focus = Some(FocusTarget::Element(
            failure.kind.primary_control(failure.retryable).to_owned(),
        ));
        self.loading.card = Some(super::loading::HeldCard {
            app_id,
            session_id: Some(session_id),
            failure,
            details_open: false,
            choice: LaunchChoice::ServerDefault,
            copied_until: None,
            armed_at_ms: self.now_ms() + lifecycle::CARD_ARM_MS,
        });
    }

    /// Ask the server which of this account's sessions are live (`GET /v1/sessions`): a sign-in,
    /// Home or a game page entered, a session's end, and every [`DISCOVER_EVERY_MS`] while Home or
    /// a game page is on screen.
    pub(super) fn discover_sessions(&mut self) {
        self.life.discovered_at = Some(self.now_ms());
        if let Some(runtime) = self.runtime() {
            runtime.dispatch(PlayerAction::DiscoverSessions);
        }
    }

    /// A list of live sessions other than the one on record when a session was marked ended is a
    /// fresh answer from the server: what it lists as live is not ended (its word wins over a
    /// stale mark).
    fn follow_discovered(&mut self, state: &PlayerState) {
        let Some(seen) = &self.life.list_at_mark else {
            return;
        };
        if *seen != state.resumable_sessions {
            let listed = &state.resumable_sessions;
            self.life
                .ended
                .retain(|id| !listed.iter().any(|record| record.id == *id));
            self.life.list_at_mark = None;
        }
    }

    /// The slow refresh: while Home or a game page is on screen and the window is key, ask again
    /// every [`DISCOVER_EVERY_MS`], so a session that ended elsewhere stops being offered.
    pub(super) fn discover_tick(&mut self) {
        if !self.window_key || !matches!(self.route(), Route::Home | Route::Game(_)) {
            return;
        }
        let now = self.now_ms();
        let due = self
            .life
            .discovered_at
            .is_none_or(|at| now.saturating_sub(at) >= DISCOVER_EVERY_MS);
        if due && self.frame_showing() {
            self.discover_sessions();
        }
    }

    /// The live session Home offers to continue (the newest), if any: never one this player saw
    /// end, however stale the list it was read from.
    pub(super) fn continue_target<'a>(&self, state: &'a PlayerState) -> Option<&'a SessionRecord> {
        self.continue_target_where(state, |_| true)
    }

    /// The live session of `app_id` a game page offers to continue (the newest of that game's).
    pub(super) fn continue_target_of<'a>(
        &self,
        state: &'a PlayerState,
        app_id: Uuid,
    ) -> Option<&'a SessionRecord> {
        self.continue_target_where(state, |id| id == app_id)
    }

    fn continue_target_where<'a>(
        &self,
        state: &'a PlayerState,
        wanted: impl Fn(Uuid) -> bool,
    ) -> Option<&'a SessionRecord> {
        let LibraryState::Ready { items, .. } = &state.library else {
            return None;
        };
        lifecycle::continue_target(
            &state.resumable_sessions,
            |app_id| wanted(app_id) && items.iter().any(|item| item.id == app_id),
            |id| self.life.ended.contains(&id),
        )
    }

    /// Remember that session `id` is over here (ended, failed, refused), so a list read before
    /// its end does not offer it again. The last few only.
    pub(super) fn note_ended(&mut self, id: Uuid) {
        if !self.life.ended.contains(&id) {
            if self.life.ended.len() >= ENDED_KEPT {
                self.life.ended.remove(0);
            }
            self.life.ended.push(id);
        }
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
        self.resume_with(session_id, app_id, Resume::Continue)
    }

    /// [`Self::resume_session`], through core's action for `how`.
    fn resume_with(&mut self, session_id: Uuid, app_id: Uuid, how: Resume) -> Result<(), String> {
        if !self.can_play {
            return Err("this build cannot play".into());
        }
        if let Some(refused) = self.launch_refused() {
            return Err(refused.to_owned());
        }
        let runtime = self.runtime().ok_or_else(|| "no runtime".to_owned())?;
        self.life.summary = None;
        self.live.launched.set(true);
        self.live.presses.set(self.live.presses.get() + 1);
        self.live.launch_held.set(true);
        let snapshot = runtime.snapshot();
        self.live.launching.set(Some((
            snapshot.publishes,
            quasar_client_core::timing::Instant::now(),
        )));
        *self.live.asked.borrow_mut() = Some(Asked {
            app_id,
            choice: LaunchChoice::ServerDefault,
            publishes: snapshot.publishes,
            stale: snapshot.state.session.clone(),
            problem_at_press: snapshot.state.problem.clone(),
            shown_ms: std::cell::Cell::new(None),
            resume: Some(session_id),
        });
        runtime.dispatch(PlayerAction::DiscoverSessions);
        runtime.dispatch(match how {
            Resume::Continue => PlayerAction::ReattachTo(session_id),
            Resume::Rejoin => PlayerAction::RejoinTo(session_id),
        });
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
        let card = self
            .loading
            .card
            .clone()
            .ok_or_else(|| "no card".to_owned())?;
        if card.failure.kind != CardKind::TakenOver {
            return Err("only a taken-over session can be taken back".into());
        }
        let session_id = card
            .session_id
            .ok_or_else(|| "the card names no session".to_owned())?;
        self.loading.card = None;
        if let Some(runtime) = self.runtime() {
            self.dismiss_represented_now(&runtime.snapshot().state);
        }
        match self.resume_session(session_id, card.app_id) {
            Ok(()) => Ok(()),
            Err(refused) => {
                self.loading.card = Some(card);
                Err(refused)
            }
        }
    }

    /// A lifecycle card's way out, instead of Back to game: Leave (a takeover: Home, the session
    /// left running for the other device, Continue playing focused) and Back to library (a lost
    /// host). `None` for every other card.
    pub(super) fn leave_card(&mut self, kind: CardKind) -> Option<()> {
        let route = match kind {
            CardKind::TakenOver => Route::Home,
            CardKind::HostLost => Route::Library,
            CardKind::Failure | CardKind::RejoinExpired => return None,
        };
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
        Some(())
    }

    /// End session's summary, recorded as the stop goes out.
    pub(super) fn record_summary(&mut self, state: &PlayerState) {
        let Some(session) = state.session_on_screen() else {
            return;
        };
        let name = Self::app_name(state, session.app_id);
        self.life.summary = self.life.tracker.summary(name, ENDED_BY_YOU, self.now_ms());
        if self.life.summary.is_some() {
            self.want_focus = Some(FocusTarget::Element(elements::SUMMARY_DISMISS.to_owned()));
        }
    }

    /// The session ended without a press of End session and without raising a problem or card
    /// (#35, #140): record the summary with why it ended, as End session's says "Ended by you",
    /// and focus its Dismiss. A summary End session already recorded stands; any active problem
    /// card, toast or problem on the state wins over a summary.
    fn record_ended_elsewhere(&mut self, state: &PlayerState) {
        if self.life.summary.is_some()
            || self.card_shown(state).is_some()
            || self.loading.toast.is_some()
            || state.problem.is_some()
        {
            return;
        }
        let Some(reason) = state
            .session_end_reason
            .and_then(lifecycle::end_summary_reason)
        else {
            return;
        };
        let Some(session) = state.session.as_ref() else {
            return;
        };
        let name = Self::app_name(state, session.app_id);
        self.life.summary = self.life.tracker.summary(name, reason, self.now_ms());
        if self.life.summary.is_some() {
            self.want_focus = Some(FocusTarget::Element(elements::SUMMARY_DISMISS.to_owned()));
        }
    }

    /// The summary's Dismiss: it goes (as it does when the page is left). Returns whether there was one.
    pub fn dismiss_summary(&mut self) -> bool {
        self.life.summary.take().is_some()
    }

    /// The summary over the frame, if any.
    pub fn summary(&self) -> Option<&EndSummary> {
        self.life.summary.as_ref()
    }

    /// The stream was being rejoined when the session ended, or the session was a resume that
    /// never played: its failure is a rejoin that could not land.
    pub(super) fn rejoin_failed(&self, session_id: Option<Uuid>, resume: bool) -> bool {
        self.life.tracker.ended_rejoining(session_id)
            || (resume && !self.life.tracker.played(session_id))
    }

    /// The lifecycle's named state now, the control focus goes to in it, and what it is about.
    pub fn life(&self) -> LifeView {
        let mut view = LifeView {
            state: State::Idle,
            focus: None,
            session_id: None,
            app_id: None,
            rejoin_left_ms: None,
            summary: self.life.summary.clone(),
        };
        let Some(runtime) = self.runtime() else {
            return view;
        };
        let state = runtime.snapshot().state;
        if let Some(card) = self.card_shown(&state) {
            view.state = card.failure.kind.state();
            view.focus = Some(
                card.failure
                    .kind
                    .primary_control(card.failure.retryable)
                    .to_owned(),
            );
            view.session_id = card.session_id;
            view.app_id = Some(card.app_id);
            return view;
        }
        if self.loader_up() {
            view.state = State::Launching;
            view.focus = State::Launching.focus(None).map(str::to_owned);
            return view;
        }
        if let Some(session) = self.session_shown(&state) {
            view.session_id = session.id;
            view.app_id = Some(session.app_id);
            view.state = match self.life.tracker.rejoin() {
                Some((since, _)) => {
                    view.rejoin_left_ms = Some(lifecycle::rejoin_left_ms(since, self.now_ms()));
                    State::Rejoining
                }
                None => State::Playing,
            };
            view.focus = view.state.focus(None).map(str::to_owned);
            return view;
        }
        if view.summary.is_some() {
            view.state = State::Ended;
            view.focus = State::Ended.focus(None).map(str::to_owned);
            view.app_id = view.summary.as_ref().map(|summary| summary.app_id);
            return view;
        }
        let offered = match self.route() {
            Route::Home => self.continue_target(&state),
            Route::Game(app_id) => self.continue_target_of(&state, app_id),
            _ => None,
        };
        if let Some(record) = offered {
            {
                view.state = State::ContinuePlaying;
                view.session_id = Some(record.id);
                view.app_id = Some(record.app_id);
                view.focus = Some(
                    match self.route() {
                        Route::Game(_) => elements::GAME_LAUNCH,
                        _ => elements::HOME_HERO_LAUNCH,
                    }
                    .to_owned(),
                );
            }
        }
        view
    }

    /// `alerts` with the rejoin's own in place of the generic recovery banner, while the stream is
    /// being rejoined: its title, its sentence and the time left in mono (U9).
    pub(super) fn with_rejoin(&self, mut alerts: Vec<super::hud::Alert>) -> Vec<super::hud::Alert> {
        use super::hud::{Alert, AlertKind, Tone};
        let Some((since, alive)) = self.life.tracker.rejoin() else {
            return alerts;
        };
        let (title, message, figure) =
            lifecycle::rejoin_alert(lifecycle::rejoin_left_ms(since, self.now_ms()), alive);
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
