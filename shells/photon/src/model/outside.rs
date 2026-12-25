//! A launch asked for from outside the window (`crate::launch_link`): held while the saved server
//! it is for opens and its library loads, then played as a tile's Play is
//! ([`AppModel::tile_play`]: the launch guard, the press, the loader), or refused with a message
//! and nothing else done. The rules are in `docs/design/frontend-integration.md`.

use quasar_client_core::player::{AuthenticationState, LibraryState};
use quasar_client_core::storage::ServerId;
use uuid::Uuid;

use super::{AppModel, Current, Setup, SESSION_ON_SCREEN};
use crate::launch_link::{parse_link, LaunchRequest};

/// How long a request waits for its server and library before it is dropped: a game never starts
/// long after it was asked for.
pub(super) const HOLD_MS: u64 = 60_000;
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
}

#[derive(Clone, Copy)]
struct Held {
    request: LaunchRequest,
    until_ms: u64,
}

/// What to do with the held request now.
enum Step {
    Wait,
    Play,
    Refuse(&'static str),
}

const NO_SERVER: &str = "open your server and sign in first";

impl AppModel {
    /// A `photon://` link was opened.
    pub fn open_link(&mut self, link: &str) {
        match parse_link(link) {
            Ok(request) => self.request_launch(request),
            Err(error) => {
                crate::log_line!("photon: a link was refused: {error}");
                self.say_outside_refused(None, error.reason());
            }
        }
    }

    /// Launch what `request` names once its server is signed in and its library is loaded.
    pub fn request_launch(&mut self, request: LaunchRequest) {
        crate::log_line!("photon: app {} asked for from outside", request.app_id);
        if let Err(why) = self.accept_request(request) {
            self.refuse_request(request, why);
            return;
        }
        if self.follow_outside() {
            self.edits += 1;
        }
    }

    /// Hold `request`, opening the saved server it names if that is not the one open.
    fn accept_request(&mut self, request: LaunchRequest) -> Result<(), &'static str> {
        if self.outside.held.is_some() {
            return Err("another game is already starting");
        }
        if let Some(server) = request.server {
            let saved = self
                .storage
                .as_ref()
                .is_some_and(|storage| storage.server(server).is_some());
            if !saved {
                return Err("its server is not saved on this device");
            }
            if self.server_open_or_opening() != Some(server) {
                self.may_switch_server()?;
                self.open_saved(server);
            }
        }
        self.outside.held = Some(Held {
            request,
            until_ms: self.now_ms().saturating_add(HOLD_MS),
        });
        Ok(())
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

    /// Another saved server may be opened for a request: never over a session or a launch, nor
    /// while a server is being added or its certificate reviewed.
    fn may_switch_server(&self) -> Result<(), &'static str> {
        if let Some(refused) = self.launch_refused() {
            return Err(launch_refusal_words(refused));
        }
        let adding = matches!(self.current, Some(Current::New(_)))
            || matches!(self.setup, Setup::Review { .. } | Setup::LanWarning { .. });
        if adding {
            return Err("finish adding the server first");
        }
        Ok(())
    }

    /// On every refresh: play or refuse the held request once that is decided, and let a refusal
    /// over the stream go. Returns whether anything shown changed.
    pub(super) fn follow_outside(&mut self) -> bool {
        let expired = self.follow_outside_note();
        let Some(Held { request, until_ms }) = self.outside.held else {
            return expired;
        };
        let step = match self.request_step(request) {
            Step::Wait if self.now_ms() >= until_ms => {
                Step::Refuse("the server took too long to answer")
            }
            step => step,
        };
        match step {
            Step::Wait => return expired,
            Step::Play => {
                self.outside.held = None;
                self.notes.dismiss_launch_refused();
                // A refusal is said by `tile_play` itself.
                let _ = self.tile_play(request.app_id);
            }
            Step::Refuse(why) => {
                self.outside.held = None;
                self.refuse_request(request, why);
            }
        }
        true
    }

    fn request_step(&self, request: LaunchRequest) -> Step {
        let Some(runtime) = self.runtime() else {
            return if self.checking_server() {
                Step::Wait
            } else {
                Step::Refuse(NO_SERVER)
            };
        };
        let published = runtime.snapshot();
        let state = &published.state;
        match &self.current {
            Some(Current::Saved(id)) if request.server.is_none_or(|server| server == *id) => {}
            // Signed in, and about to be saved (`Event::SignedIn`).
            Some(Current::New(_)) if state.authentication.account().is_some() => return Step::Wait,
            _ => return Step::Refuse(NO_SERVER),
        }
        match &state.authentication {
            AuthenticationState::SignedIn { .. } => {}
            AuthenticationState::SigningIn => return Step::Wait,
            AuthenticationState::SignedOut | AuthenticationState::Failed => {
                let unpublished = self
                    .outside
                    .restored_at
                    .is_some_and(|at| published.publishes <= at);
                return if self.restoring || unpublished {
                    Step::Wait
                } else {
                    Step::Refuse("sign in to your server first")
                };
            }
        }
        let items = match &state.library {
            LibraryState::Ready { items, .. } => items,
            LibraryState::Unloaded | LibraryState::Loading => return Step::Wait,
            LibraryState::Failed => return Step::Refuse("the library could not be loaded"),
        };
        if !items.iter().any(|item| item.id == request.app_id) {
            return Step::Refuse("it is not in this server's library");
        }
        if !self.can_play {
            return Step::Refuse("streams cannot be played here yet");
        }
        match self.launch_refused() {
            Some(refused) => Step::Refuse(launch_refusal_words(refused)),
            None => Step::Play,
        }
    }

    fn refuse_request(&mut self, request: LaunchRequest, why: &str) {
        crate::log_line!("photon: app {} not launched: {why}", request.app_id);
        self.say_outside_refused(Some(request.app_id), why);
    }

    fn say_outside_refused(&mut self, app_id: Option<Uuid>, why: &str) {
        // A game the library does not list has no name to give.
        let name = app_id
            .and_then(|id| match &self.runtime()?.snapshot().state.library {
                LibraryState::Ready { items, .. } => items
                    .iter()
                    .find(|item| item.id == id)
                    .map(|item| item.name.clone()),
                _ => None,
            })
            .unwrap_or_else(|| "The game".to_owned());
        self.notes.say_launch_refused(&name, why);
        self.outside.note_until = None;
        self.edits += 1;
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

/// The launch guard's refusal, as the person reads it.
fn launch_refusal_words(refused: &'static str) -> &'static str {
    if refused == SESSION_ON_SCREEN {
        "a game is already playing; end it first"
    } else {
        "another game is already starting"
    }
}
