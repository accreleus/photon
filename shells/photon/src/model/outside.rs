//! A launch asked for from outside the window (`crate::launch_link`): held while the saved server
//! opens, its library loads and its running sessions are read, then launched as a tile's Play is
//! (the launch guard, the press, the loader), or refused with a message and nothing else done.
//! While it is held a notice says so and offers Cancel, and anything the person does instead drops
//! it. The rules are in `docs/design/frontend-integration.md`.

use std::borrow::Cow;

use quasar_client_core::player::{AuthenticationState, LibraryState, SessionsList};
use quasar_client_core::storage::ServerId;
use uuid::Uuid;

use super::nav::Route;
use super::{AppModel, Current, FocusTarget, Setup, SESSION_ON_SCREEN};
use crate::elements;
use crate::launch_link::{parse_link, LaunchRequest};
use crate::model::loader::{Toast, ToastVariant};
use crate::notes::LaunchNote;

/// How long a request waits for its server and library before it is dropped: a game never starts
/// long after it was asked for.
pub(super) const HOLD_MS: u64 = 30_000;
/// How long a refusal shows over a playing stream, where it cannot be dismissed.
pub(super) const OVER_STREAM_MS: u64 = 8_000;

#[derive(Default)]
pub(super) struct Outside {
    held: Option<Held>,
    /// The saved server being opened, while the screen says "Checking the server".
    pub(super) opening: Option<ServerId>,
    /// The publish count when the last restore reported: the worker publishes what it did only
    /// after, so "signed out" is not believed until it has.
    pub(super) restored_at: Option<u64>,
    /// When the refusal over a playing stream goes.
    note_until: Option<u64>,
    log: LogLimit,
}

#[derive(Clone, Copy)]
struct Held {
    app_id: Uuid,
    /// The server that was open, or being opened, when it was asked for.
    server: ServerId,
    until_ms: u64,
    /// How many Plays had gone when it was asked for (`Live::presses`): one more is the person's
    /// own, and theirs is the one that counts.
    presses: u64,
}

/// What to do with the held request now.
enum Step {
    Wait,
    Play,
    /// The game runs already, here or on another device: joining it is the person's to press.
    Running,
    Refuse(&'static str),
}

const NO_SERVER: &str = "open your server and sign in first";
const SIGN_IN_FIRST: &str = "sign in to your server first";
const ALREADY_STARTING: &str = "another game is already starting";

/// At most [`LogLimit::PER_WINDOW`] lines a second: any page can open links in a loop.
#[derive(Default)]
struct LogLimit {
    since_ms: u64,
    lines: u32,
}

impl LogLimit {
    const WINDOW_MS: u64 = 1_000;
    const PER_WINDOW: u32 = 3;

    fn allows(&mut self, now_ms: u64) -> bool {
        if self.lines == 0 || now_ms.saturating_sub(self.since_ms) >= Self::WINDOW_MS {
            self.since_ms = now_ms;
            self.lines = 0;
        }
        self.lines += 1;
        self.lines <= Self::PER_WINDOW
    }
}

impl AppModel {
    /// A `photon://` link was opened.
    pub fn open_link(&mut self, link: &str) {
        match parse_link(link) {
            Ok(request) => self.request_launch(request),
            Err(error) => {
                self.log_outside(format_args!("a link was refused: {error}"));
                self.say_outside_refused(None, error.reason());
            }
        }
    }

    /// Launch what `request` names once its library is loaded and its running sessions are read.
    pub fn request_launch(&mut self, request: LaunchRequest) {
        match self.accept_request(request) {
            Ok(held) => {
                self.notes.dismiss_launch_refused();
                self.outside.held = Some(held);
                self.edits += 1;
                self.follow_outside();
            }
            Err(why) => self.refuse_request(request.app_id, &why),
        }
    }

    /// Whether `request` may wait for its game at all. Changes nothing.
    fn accept_request(&self, request: LaunchRequest) -> Result<Held, Cow<'static, str>> {
        if self.outside.held.is_some() || self.asks_which_server() {
            return Err(ALREADY_STARTING.into());
        }
        if let Some(busy) = self.launch_busy() {
            return Err(busy.into());
        }
        let open = self.server_open_or_opening();
        if let Some(named) = request.server.filter(|named| open != Some(*named)) {
            let saved = self
                .storage
                .as_ref()
                .and_then(|storage| storage.server(named));
            return Err(match saved {
                Some(server) => format!(
                    "this launcher is for {}. Switch server in Photon to use it",
                    server.name
                )
                .into(),
                None => "its server is not saved on this device".into(),
            });
        }
        Ok(Held {
            app_id: request.app_id,
            server: open.ok_or(NO_SERVER)?,
            until_ms: self.now_ms().saturating_add(HOLD_MS),
            presses: self.live.presses.get(),
        })
    }

    /// The saved server `request` names, when it is not the one used last. An id in a link is no
    /// one's consent to open another server at start-up and make it the one used last.
    pub(super) fn other_server(&self, request: LaunchRequest) -> Option<ServerId> {
        let storage = self.storage.as_ref()?;
        let named = storage.server(request.server?)?.id;
        let last = storage.last_used().map(|server| server.id);
        (last != Some(named)).then_some(named)
    }

    /// At start-up, for `request` on `server`: open nothing, and ask. Focus is on the answer that
    /// changes nothing.
    pub(super) fn ask_which_server(&mut self, server: ServerId, request: LaunchRequest) {
        self.setup = Setup::OtherServer { server, request };
        self.want_focus = Some(FocusTarget::Element(
            elements::ADD_SERVER_CANCEL_LAUNCH.to_owned(),
        ));
        self.ensure_ui_pad_poll();
    }

    fn asks_which_server(&self) -> bool {
        matches!(self.setup, Setup::OtherServer { .. })
    }

    /// The names the question shows: `server`'s, and that of the one used last.
    pub(super) fn server_choice(&self, server: ServerId) -> (String, Option<String>) {
        let storage = self.storage.as_ref();
        let name = storage.and_then(|storage| storage.server(server));
        let last = storage.and_then(|storage| storage.last_used());
        (
            name.map_or_else(|| "another server".to_owned(), |server| server.name),
            last.map(|server| server.name),
        )
    }

    /// "Switch server": open the one the launch names, and hold the launch for it from now.
    pub(super) fn switch_for_launch(&mut self) {
        let Setup::OtherServer { server, request } = self.setup else {
            return;
        };
        self.setup = Setup::entry(None);
        self.edits += 1;
        self.open_saved(server);
        self.request_launch(request);
    }

    /// Why nothing may start from outside now, whatever was asked for. Stricter than a press: a
    /// person's Play waits for a session that is still closing, and one from outside would take
    /// the place of the Play already waiting.
    fn launch_busy(&self) -> Option<&'static str> {
        {
            let pending = self.live.pending.borrow();
            if pending.queued().is_some() || pending.has_press() {
                return Some(ALREADY_STARTING);
            }
            if pending.is_winding_down() {
                return Some("the last game is still closing; try again in a moment");
            }
        }
        match self.launch_refused() {
            Some(SESSION_ON_SCREEN) => Some("a game is already playing; end it first"),
            Some(_) => Some(ALREADY_STARTING),
            // Its loader is still up: whoever asked for that launch is still waiting for it.
            None => self.launch_covered().then_some(ALREADY_STARTING),
        }
    }

    fn server_open_or_opening(&self) -> Option<ServerId> {
        match &self.current {
            Some(Current::Saved(id)) => Some(*id),
            Some(_) => None,
            None => self.outside.opening.filter(|_| self.checking_server()),
        }
    }

    /// "Checking the server" shows and no runtime exists yet.
    fn checking_server(&self) -> bool {
        self.current.is_none()
            && !self.showing_servers
            && matches!(self.setup, Setup::Checking { .. })
    }

    /// The person did something else: what was held is no longer wanted.
    pub(super) fn drop_held_launch(&mut self, why: &str) {
        if let Some(held) = self.outside.held.take() {
            self.edits += 1;
            self.log_outside(format_args!("app {} not launched: {why}", held.app_id));
        }
    }

    /// The person went to `route`. Home and the library are where a launch is waited for; any
    /// other page is something else to do.
    pub(super) fn held_launch_route(&mut self, route: Route) {
        if !matches!(route, Route::Home | Route::Library) {
            self.drop_held_launch("the person went to another page");
        }
    }

    /// The notice's Cancel, or the question's: the server used last opens then, as in a start
    /// without a launch. Returns whether there was a launch to cancel.
    pub(super) fn cancel_held_launch(&mut self) -> bool {
        if let Setup::OtherServer { request, .. } = self.setup {
            self.setup = Setup::entry(None);
            self.edits += 1;
            self.log_outside(format_args!(
                "app {} not launched: cancelled",
                request.app_id
            ));
            self.start_from_storage();
            return true;
        }
        let held = self.outside.held.is_some();
        self.drop_held_launch("cancelled");
        held
    }

    pub(super) fn launch_held(&self) -> bool {
        self.outside.held.is_some()
    }

    /// The notice over the frame while a request is held; its action is Cancel.
    pub(super) fn held_launch_toast(&self) -> Option<Toast> {
        let held = self.outside.held?;
        let name = self.listed_name(held.app_id);
        Some(Toast {
            variant: ToastVariant::Info,
            title: format!(
                "Starting {} when your library loads",
                name.as_deref().unwrap_or("a game")
            ),
            body: "A link or another launcher asked for it.".to_owned(),
            action: None,
            detail: None,
        })
    }

    /// On every refresh: launch or refuse the held request once that is decided, and let a
    /// refusal over the stream go. Returns whether anything shown changed.
    pub(super) fn follow_outside(&mut self) -> bool {
        let expired = self.follow_outside_note();
        let Some(held) = self.outside.held else {
            return expired;
        };
        if held.presses != self.live.presses.get() {
            self.drop_held_launch("the person pressed Play");
            return true;
        }
        let step = match self.request_step(held) {
            // Also when it could go now: the refreshes may have stopped for longer than that.
            Step::Wait | Step::Play | Step::Running if self.now_ms() >= held.until_ms => {
                Step::Refuse("the server took too long to answer")
            }
            step => step,
        };
        if matches!(step, Step::Wait) {
            return expired;
        }
        self.outside.held = None;
        let app_id = held.app_id;
        match step {
            Step::Wait => {}
            Step::Play => {
                self.log_outside(format_args!("app {app_id} launched from outside"));
                if let Err(refused) = self.tile_launch(app_id) {
                    self.refuse_request(app_id, &refused);
                }
            }
            Step::Running => self.offer_running(app_id),
            Step::Refuse(why) => self.refuse_request(app_id, why),
        }
        true
    }

    fn request_step(&self, held: Held) -> Step {
        if self.server_open_or_opening() != Some(held.server) {
            return Step::Refuse(NO_SERVER);
        }
        let Some(runtime) = self.runtime() else {
            return Step::Wait;
        };
        let published = runtime.snapshot();
        let state = &published.state;
        match &state.authentication {
            AuthenticationState::SignedIn { .. } => {}
            AuthenticationState::SigningIn if self.restoring => return Step::Wait,
            // The person's own sign-in: it may be another account's.
            AuthenticationState::SigningIn => return Step::Refuse(SIGN_IN_FIRST),
            AuthenticationState::SignedOut | AuthenticationState::Failed => {
                let unpublished = self
                    .outside
                    .restored_at
                    .is_some_and(|at| published.publishes <= at);
                return if self.restoring || unpublished {
                    Step::Wait
                } else {
                    Step::Refuse(SIGN_IN_FIRST)
                };
            }
        }
        let items = match &state.library {
            LibraryState::Ready { items, .. } => items,
            LibraryState::Unloaded | LibraryState::Loading => return Step::Wait,
            LibraryState::Failed => return Step::Refuse("the library could not be loaded"),
        };
        if !items.iter().any(|item| item.id == held.app_id) {
            return Step::Refuse("it is not in this server's library");
        }
        if !self.can_play {
            return Step::Refuse("streams cannot be played here yet");
        }
        // A launch sent before the running sessions are known could start the game a second time.
        match state.sessions_list {
            SessionsList::Read => {}
            SessionsList::Unread => return Step::Wait,
            SessionsList::Failed => {
                return Step::Refuse("your running games could not be checked");
            }
        }
        if let Some(busy) = self.launch_busy() {
            return Step::Refuse(busy);
        }
        if self.live_session_of(held.app_id).is_some() {
            return Step::Running;
        }
        Step::Play
    }

    /// The game runs already: its page, where Play is Continue playing, with focus on it.
    fn offer_running(&mut self, app_id: Uuid) {
        self.log_outside(format_args!("app {app_id} is already running"));
        self.navigate(Route::Game(app_id));
        self.want_focus = Some(FocusTarget::Element(elements::GAME_LAUNCH.to_owned()));
        let name = self
            .listed_name(app_id)
            .unwrap_or_else(|| "The game".to_owned());
        self.notes.say_launch(LaunchNote::running(&name));
        self.edits += 1;
    }

    /// The game's title, when the library on screen lists it.
    fn listed_name(&self, app_id: Uuid) -> Option<String> {
        match &self.runtime()?.snapshot().state.library {
            LibraryState::Ready { items, .. } => items
                .iter()
                .find(|item| item.id == app_id)
                .map(|item| item.name.clone()),
            _ => None,
        }
    }

    fn refuse_request(&mut self, app_id: Uuid, why: &str) {
        self.log_outside(format_args!("app {app_id} from outside not launched"));
        self.say_outside_refused(Some(app_id), why);
    }

    fn say_outside_refused(&mut self, app_id: Option<Uuid>, why: &str) {
        let name = app_id
            .and_then(|id| self.listed_name(id))
            .unwrap_or_else(|| "The game".to_owned());
        self.notes.say_launch(LaunchNote::refused(&name, why));
        self.outside.note_until = None;
        self.edits += 1;
    }

    fn log_outside(&mut self, line: std::fmt::Arguments<'_>) {
        if self.outside.log.allows(self.now_ms()) {
            crate::log_line!("photon: {line}");
        }
    }

    /// Over a playing stream the refusal goes by itself; its time starts when it can be seen, not
    /// while the loader covers it.
    fn follow_outside_note(&mut self) -> bool {
        if self.notes.launch_refused().is_none() {
            self.outside.note_until = None;
            return false;
        }
        let over_stream = self.runtime().is_some_and(|runtime| {
            self.session_shown(&runtime.snapshot().state).is_some() && !self.loader_screen_shown()
        });
        if !over_stream {
            self.outside.note_until = None;
            return false;
        }
        let now = self.now_ms();
        let until = *self
            .outside
            .note_until
            .get_or_insert(now.saturating_add(OVER_STREAM_MS));
        if now < until {
            return false;
        }
        self.outside.note_until = None;
        self.notes.dismiss_launch_refused()
    }
}

#[cfg(test)]
mod tests {
    use super::LogLimit;

    #[test]
    fn a_flood_of_links_logs_a_few_lines_a_second() {
        let mut limit = LogLimit::default();
        let logged =
            |limit: &mut LogLimit, from: u64| (0..1_000).filter(|n| limit.allows(from + n)).count();
        assert_eq!(logged(&mut limit, 5_000), 3);
        assert_eq!(logged(&mut limit, 6_000), 3);
        assert!(limit.allows(60_000), "one after a quiet while");
    }
}
