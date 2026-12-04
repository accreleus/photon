//! The window, the screen router, and the intent loop.
//!
//! This is the only file that decides anything, and even here the decisions are narrow: which
//! screen the current policy snapshot implies, which `PlayerAction` a click means, and what to
//! persist. Session lifecycle, admission classification, reattach and retry, takeover,
//! capability posting and health reporting are all `quasar_client_core::player`'s — the shell
//! orders no protocol steps.
//!
//! Data flows one way. Pages emit [`Intent`]s; the intent loop turns them into actions on the
//! [`crate::runtime::PlayerRuntime`]; the runtime publishes a snapshot; the snapshot is rendered.
//! A page never calls back into another page, and the screen is *derived* from the snapshot
//! rather than assigned by whichever flow ran last — so the screen can never disagree with the
//! state that produced it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

// `adw::prelude` re-exports `gtk::prelude` (and gdk's), so one glob is enough — importing both
// would only introduce ambiguity between identical re-exports.
use adw::prelude::*;
use gdk4 as gdk;
use quasar_client_core::capability::Capabilities;
use quasar_client_core::media_candidate::{
    NativeSurface, NativeSurfaceKind, NATIVE_SURFACE_ABI_VERSION,
};
use quasar_client_core::player::{
    AuthenticationState, PlayerAction, PlayerState, SessionEndReason, SessionToken,
};
use uuid::Uuid;

use crate::config::{self, ServerEntry, Store, StoredToken};
use crate::dev::{self, DevLogin};
use crate::engine;
use crate::gamepad::GamepadReader;
use crate::input::SharedInput;
use crate::pages::details::DetailsPage;
use crate::pages::library::LibraryPage;
use crate::pages::servers::{ProbeState, ServersPage};
use crate::pages::session::{self, SessionPage};
use crate::pages::signin::SignInPage;
use crate::pages::View;
use crate::runtime::{unix_ms, PlayerRuntime, Teardown, SHUTDOWN_BUDGET};
use crate::session_end;
use crate::smoke::Smoke;
use crate::tls::{self, ServerProbe};

pub const APP_ID: &str = "com.accreleus.Photon";

/// Which of the two surface operations an extent change calls for (#117).
///
/// They are not interchangeable. `attach_surface` changes the presentation target's *identity*: it
/// invalidates the candidate's configuration and only lands on the next attach, so it belongs to
/// the first mount and nowhere else. `reconfigure_surface` says the same surface changed *shape*,
/// goes straight to the engine outside the policy lock, and is meaningful while a stream is
/// running.
///
/// Note what is deliberately **not** a parameter: whether a session is live. Treating a resize as
/// a re-attach forced exactly that guard — "only while nothing is live" — and the result was that
/// a fullscreen toggle mid-session did nothing at all. A resize is a resize whether or not a
/// stream is up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SurfaceUpdate {
    /// First mount: hand the engine the surface's identity along with its extent.
    Attach,
    /// The engine already knows this surface; only its shape changed.
    Reconfigure,
}

/// `None` when nothing changed, so a repaint that moved nothing sends nothing.
fn surface_update(last_extent: (u32, u32), extent: (u32, u32)) -> Option<SurfaceUpdate> {
    if last_extent == extent {
        return None;
    }
    if last_extent == (0, 0) {
        return Some(SurfaceUpdate::Attach);
    }
    Some(SurfaceUpdate::Reconfigure)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Servers,
    SignIn,
    Library,
    Details,
    Session,
}

impl Screen {
    fn name(self) -> &'static str {
        match self {
            Screen::Servers => "servers",
            Screen::SignIn => "signin",
            Screen::Library => "library",
            Screen::Details => "details",
            Screen::Session => "session",
        }
    }
}

/// Everything a page can ask the app to do. Deliberately not `PlayerAction`: an intent is what
/// the player *did*, and translating it into policy actions — sometimes several, sometimes none
/// — is this file's job.
#[derive(Clone)]
pub enum Intent {
    /// Re-render from the current snapshot. Used by the search box, which filters an
    /// already-loaded list and touches nothing else.
    Repaint,
    ProbeServer {
        url: String,
    },
    ProbeFinished {
        url: String,
        outcome: Result<ServerProbe, String>,
    },
    AddServer {
        name: String,
        url: String,
        /// Lowercase hex fingerprint the player chose to trust, if any.
        pin: Option<String>,
        allow_http: bool,
    },
    SelectServer(Uuid),
    RemoveServer(Uuid),
    /// Re-read a saved server's certificate and compare it against the stored pin. The remedy for
    /// a rotated certificate, and the only way back from a pin mismatch that does not mean
    /// deleting the server (and its sign-in) and starting again.
    RecheckServer(Uuid),
    RecheckFinished {
        id: Uuid,
        outcome: Result<ServerProbe, String>,
    },
    /// The player looked at the new fingerprint and accepted it.
    AcceptCertificate(Uuid),
    GoToServers,
    SignIn {
        email: String,
        password: String,
    },
    SignOut,
    RefreshLibrary,
    OpenDetails(Uuid),
    CloseDetails,
    Launch {
        app_id: Uuid,
        profile_id: Option<String>,
        microphone: bool,
    },
    ReattachTo(Uuid),
    StopSession,
    CancelLaunch,
    LeaveSession,
    DismissProblem,
    FocusLost,
    ToggleFullscreen,
    CapabilitiesReady(Box<Capabilities>),
}

struct Pages {
    servers: ServersPage,
    signin: SignInPage,
    library: LibraryPage,
    details: DetailsPage,
    session: SessionPage,
}

struct Chrome {
    window: adw::ApplicationWindow,
    stack: gtk::Stack,
    title: gtk::Label,
    subtitle: gtk::Label,
    servers_button: gtk::Button,
    signout_button: gtk::Button,
    fullscreen_button: gtk::Button,
    end_button: gtk::Button,
}

/// Shell-side state that is not policy: which server is selected, what the player is looking at,
/// and the outcome of the last certificate probe.
struct UiState {
    notice: Option<String>,
    busy: bool,
    details_for: Option<Uuid>,
    /// Set when the player leaves a finished session's card, so a terminal snapshot stops
    /// routing to the session screen. Cleared by the next launch or reattach.
    session_dismissed: bool,
    /// The end reason of the previous snapshot, so the None -> Some edge can be seen (ACC-132).
    last_session_end: Option<SessionEndReason>,
    /// The player asked for the server list explicitly, from a screen that is not it.
    showing_servers: bool,
    probe: (String, ProbeState),
    was_signed_in: bool,
    last_extent: (u32, u32),
    screen: Option<Screen>,
    /// A refused-certificate message the player has already dismissed. The condition outlives the
    /// dismissal — the transport keeps failing until the pin or the server changes — so without
    /// this the banner would come straight back on the next repaint and could never be cleared.
    dismissed_transport_failure: Option<String>,
    /// A server whose certificate no longer matches its pin, and the fingerprint it now presents.
    /// Set by a re-check; cleared by accepting it, or by any other re-check.
    pending_repin: Option<(Uuid, String)>,
}

pub struct App {
    chrome: Chrome,
    pages: Pages,
    store: RefCell<Store>,
    runtime: RefCell<Option<PlayerRuntime>>,
    ui: RefCell<UiState>,
    input: SharedInput,
    gamepad: RefCell<Option<GamepadReader>>,
    intents: async_channel::Sender<Intent>,
    /// Bumped whenever the player is replaced, so a snapshot still in flight from the old one
    /// cannot repaint the new server's screen with the old server's library.
    generation: Cell<u64>,
    /// Bumped on every surface handover, so the engine can tell one presentation target from the
    /// next rather than having to compare pointers that may be reused.
    surface_generation: Cell<u64>,
    /// The headless verification observer, when `PHOTON_SMOKE_SECONDS` asked for one. It reads
    /// the snapshots this app renders and nothing else — see [`crate::smoke`].
    smoke: Option<Rc<Smoke>>,
}

impl App {
    /// Build the window and start every loop. Returns the app so the caller can keep it alive.
    pub fn build(application: &adw::Application, smoke: Option<Rc<Smoke>>) -> Rc<Self> {
        let (intents, inbox) = async_channel::unbounded::<Intent>();
        let input = SharedInput::new();

        let pages = Pages {
            servers: ServersPage::new(intents.clone()),
            signin: SignInPage::new(intents.clone()),
            library: LibraryPage::new(intents.clone()),
            details: DetailsPage::new(intents.clone()),
            session: SessionPage::new(intents.clone(), input.clone()),
        };

        let stack = gtk::Stack::new();
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.add_named(&pages.servers.root, Some(Screen::Servers.name()));
        stack.add_named(&pages.signin.root, Some(Screen::SignIn.name()));
        stack.add_named(&pages.library.root, Some(Screen::Library.name()));
        stack.add_named(&pages.details.root, Some(Screen::Details.name()));
        stack.add_named(&pages.session.root, Some(Screen::Session.name()));

        let title = gtk::Label::new(Some("Photon"));
        title.add_css_class("photon-body");
        let subtitle = gtk::Label::new(None);
        subtitle.add_css_class("photon-caption");
        let titles = gtk::Box::new(gtk::Orientation::Vertical, 0);
        titles.append(&title);
        titles.append(&subtitle);

        let header = adw::HeaderBar::new();
        header.set_title_widget(Some(&titles));

        let servers_button = gtk::Button::with_label("Servers");
        servers_button.add_css_class("photon-quiet");
        header.pack_start(&servers_button);

        let end_button = gtk::Button::with_label("End session");
        end_button.add_css_class("photon-destructive");
        header.pack_end(&end_button);

        let fullscreen_button = gtk::Button::with_label("Fullscreen");
        fullscreen_button.add_css_class("photon-quiet");
        header.pack_end(&fullscreen_button);

        let signout_button = gtk::Button::with_label("Sign out");
        signout_button.add_css_class("photon-quiet");
        header.pack_end(&signout_button);

        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&stack));

        let window = adw::ApplicationWindow::new(application);
        window.set_title(Some("Photon"));
        window.set_default_size(1280, 800);
        window.set_content(Some(&toolbar));
        window.add_css_class("photon-root");

        let (store, warnings) = Store::load();
        let notice = warnings.first().cloned();

        let app = Rc::new(App {
            chrome: Chrome {
                window,
                stack,
                title,
                subtitle,
                servers_button,
                signout_button,
                fullscreen_button,
                end_button,
            },
            pages,
            store: RefCell::new(store),
            runtime: RefCell::new(None),
            ui: RefCell::new(UiState {
                notice,
                busy: false,
                details_for: None,
                session_dismissed: false,
                last_session_end: None,
                showing_servers: false,
                probe: (String::new(), ProbeState::Idle),
                was_signed_in: false,
                last_extent: (0, 0),
                screen: None,
                dismissed_transport_failure: None,
                pending_repin: None,
            }),
            input,
            gamepad: RefCell::new(None),
            intents,
            generation: Cell::new(0),
            surface_generation: Cell::new(0),
            smoke,
        });

        app.wire_chrome();
        app.start_gamepads();
        app.start_intent_loop(inbox);
        app.start_video_sink_loop();
        app.start_smoke_deadline();
        app.start_dev_login();
        app.connect_to_active_server();
        app.render();
        app.chrome.window.present();
        app
    }

    /// Arm the verification deadline, when one was asked for.
    ///
    /// It tears the app down the same way closing the window does — the session is stopped and
    /// the dev-injected server removed — so a verification run cannot leave a session running on
    /// a shared rig just because it timed out.
    fn start_smoke_deadline(self: &Rc<Self>) {
        let Some(smoke) = self.smoke.clone() else {
            return;
        };
        let app = Rc::clone(self);
        glib::timeout_add_seconds_local_once(smoke.seconds(), move || {
            // Read the state and whatever the worker is stuck inside *before* tearing down:
            // teardown replaces both, and the diagnosis is the point.
            let state = app.snapshot().map(|(state, _)| state).unwrap_or_default();
            let in_flight = app
                .runtime
                .borrow()
                .as_ref()
                .and_then(PlayerRuntime::in_flight);

            let teardown = app.shutdown();
            smoke.finish(&state, in_flight.as_ref(), teardown);

            // Deliberately `process::exit`, not `application.quit()`. Quitting asks the main loop
            // to unwind, which works only if every thread and source is willing to let go — and
            // the case this mode exists to report is precisely the one where something is not. A
            // verification run that hangs is worse than useless: the harness reads the hang as
            // the run rather than the verdict. Teardown has already had its bounded chance above
            // and its outcome is in the summary, so nothing is left worth waiting on.
            std::process::exit(smoke.exit_code());
        });
    }

    fn send(&self, intent: Intent) {
        if self.intents.try_send(intent).is_err() {
            eprintln!("photon: the intent loop is gone");
        }
    }

    fn wire_chrome(self: &Rc<Self>) {
        let app = Rc::clone(self);
        self.chrome
            .servers_button
            .connect_clicked(move |_| app.send(Intent::GoToServers));
        let app = Rc::clone(self);
        self.chrome
            .signout_button
            .connect_clicked(move |_| app.send(Intent::SignOut));
        let app = Rc::clone(self);
        self.chrome
            .fullscreen_button
            .connect_clicked(move |_| app.send(Intent::ToggleFullscreen));
        let app = Rc::clone(self);
        self.chrome
            .end_button
            .connect_clicked(move |_| app.send(Intent::StopSession));

        // Closing the window must end the session, not orphan it. Dropping the runtime joins its
        // worker, which dispatches `Stop` — including the server-side delete — before the process
        // exits. That can block briefly; leaving a paid-for host session running because the
        // window closed quickly is the worse trade.
        let app = Rc::clone(self);
        self.chrome.window.connect_close_request(move |_| {
            app.shutdown();
            glib::Propagation::Proceed
        });
    }

    fn start_gamepads(self: &Rc<Self>) {
        match GamepadReader::start(self.input.clone()) {
            Ok(reader) => *self.gamepad.borrow_mut() = Some(reader),
            Err(error) => eprintln!(
                "photon: controllers are unavailable ({error}); keyboard and mouse still work"
            ),
        }
    }

    /// The engine publishes its video sink on the GStreamer streaming thread; this is where it
    /// reaches GTK. The sink is what crosses the thread — `gst::Element` is `Send + Sync`, a
    /// `GdkPaintable` is not — and the paintable is read off it here, on the main thread, which
    /// is the only place that is legal. Nothing else in this app touches a widget from another
    /// thread.
    fn start_video_sink_loop(self: &Rc<Self>) {
        let receiver = engine::observe_video_sinks();
        let app = Rc::clone(self);
        glib::spawn_future_local(async move {
            while let Ok(sink) = receiver.recv().await {
                app.mount_paintable(&sink);
            }
        });
    }

    /// Put the sink's paintable on the stage, now or as soon as it exists.
    ///
    /// `gtk4paintablesink` constructs its `paintable` lazily — the property is null until the
    /// element reaches PAUSED, which is after the engine hands the sink over. Reading it once at
    /// handover therefore wins a race it has no reason to win, and losing it leaves the session
    /// view on its phase overlay for the whole session with a pipeline decoding happily behind it.
    ///
    /// So: read it if it is there, and subscribe to `notify::paintable` if it is not. The
    /// subscription lives on the sink, which the engine drops at teardown, so it does not outlive
    /// the session.
    fn mount_paintable(self: &Rc<Self>, sink: &gst::Element) {
        if let Some(paintable) = engine::paintable_of(sink) {
            self.pages.session.set_paintable(&paintable);
            return;
        }
        eprintln!("photon: the video sink has no paintable yet; waiting for notify::paintable");
        let app = Rc::clone(self);
        sink.connect_notify_local(Some("paintable"), move |sink, _| {
            let Some(paintable) = engine::paintable_of(sink) else {
                return;
            };
            app.pages.session.set_paintable(&paintable);
            eprintln!("photon: video paintable mounted");
        });
    }

    fn start_intent_loop(self: &Rc<Self>, inbox: async_channel::Receiver<Intent>) {
        let app = Rc::clone(self);
        glib::spawn_future_local(async move {
            while let Ok(intent) = inbox.recv().await {
                app.handle(intent);
            }
        });
    }

    fn start_dev_login(self: &Rc<Self>) {
        match dev::attempt(&mut self.store.borrow_mut()) {
            DevLogin::NotConfigured | DevLogin::Injected => {}
            DevLogin::Refused(message) => {
                self.ui.borrow_mut().notice = Some(format!("Dev login refused: {message}"));
            }
        }
    }

    // --- server connection ------------------------------------------------------------------

    /// Build a player for the store's active server and restore its saved sign-in.
    ///
    /// The outgoing player is torn down **first**, outside the `RefCell`. Dropping it stops its
    /// session — including the server-side delete, which policy owns — and joins its thread; doing
    /// that inside the borrow would hold the cell across a network round trip, and doing it after
    /// the new player exists would leave two live sessions on the account for the duration.
    fn connect_to_active_server(self: &Rc<Self>) {
        let outgoing = self.runtime.borrow_mut().take();
        self.input.set(None);
        drop(outgoing);

        let (entry, device_key, token) = {
            let store = self.store.borrow();
            let Some(entry) = store.active().cloned() else {
                return;
            };
            let token = store.token(entry.id).cloned();
            (entry, store.device_key(), token)
        };

        self.generation.set(self.generation.get().wrapping_add(1));
        let generation = self.generation.get();

        match PlayerRuntime::new(&entry, device_key) {
            Ok((runtime, sink)) => {
                let changes = runtime.changes();
                *self.runtime.borrow_mut() = Some(runtime);
                self.input.set(Some(sink));
                {
                    let mut ui = self.ui.borrow_mut();
                    ui.notice = None;
                    ui.was_signed_in = false;
                    ui.session_dismissed = false;
                    ui.last_session_end = None;
                    ui.details_for = None;
                    ui.last_extent = (0, 0);
                }
                self.watch(generation, changes);

                // A token minted in an earlier run is adopted rather than re-posting a password:
                // it is faster, and it does not mint a second token while the first is live.
                if let Some(token) = token {
                    self.dispatch(PlayerAction::RestoreSession {
                        access_token: token.access_token,
                        expires_at_unix_ms: token.expires_at_unix_ms,
                    });
                }
            }
            Err(error) => {
                *self.runtime.borrow_mut() = None;
                self.input.set(None);
                self.ui.borrow_mut().notice = Some(error);
            }
        }
        self.render();
    }

    /// Repaint whenever the player publishes, until it is replaced.
    fn watch(self: &Rc<Self>, generation: u64, changes: async_channel::Receiver<()>) {
        let app = Rc::clone(self);
        glib::spawn_future_local(async move {
            while changes.recv().await.is_ok() {
                if app.generation.get() != generation {
                    return;
                }
                app.on_publish();
            }
        });
    }

    fn dispatch(&self, action: PlayerAction) {
        let runtime = self.runtime.borrow();
        match runtime.as_ref() {
            Some(runtime) => runtime.dispatch(action),
            None => eprintln!("photon: no server is selected; action dropped"),
        }
    }

    fn snapshot(&self) -> Option<(PlayerState, Option<SessionToken>)> {
        let runtime = self.runtime.borrow();
        runtime.as_ref().map(|runtime| {
            let published = runtime.snapshot();
            (published.state, published.token)
        })
    }

    // --- the intent loop --------------------------------------------------------------------

    fn handle(self: &Rc<Self>, intent: Intent) {
        match intent {
            Intent::Repaint => {}
            Intent::ProbeServer { url } => self.probe_server(&url),
            Intent::ProbeFinished { url, outcome } => {
                let state = match outcome {
                    Ok(probe) => ProbeState::Done(Box::new(probe)),
                    Err(error) => ProbeState::Failed(error),
                };
                self.ui.borrow_mut().probe = (url, state);
            }
            Intent::AddServer {
                name,
                url,
                pin,
                allow_http,
            } => self.add_server(name, &url, pin, allow_http),
            Intent::SelectServer(id) => {
                self.ui.borrow_mut().showing_servers = false;
                if let Err(error) = self.store.borrow_mut().set_active(Some(id)) {
                    self.ui.borrow_mut().notice = Some(error);
                }
                self.connect_to_active_server();
            }
            Intent::RemoveServer(id) => self.remove_server(id),
            Intent::RecheckServer(id) => self.recheck_server(id),
            Intent::RecheckFinished { id, outcome } => self.recheck_finished(id, outcome),
            Intent::AcceptCertificate(id) => self.accept_certificate(id),
            Intent::GoToServers => self.ui.borrow_mut().showing_servers = true,
            Intent::SignIn { email, password } => {
                self.ui.borrow_mut().busy = true;
                self.dispatch(PlayerAction::SignIn { email, password });
            }
            Intent::SignOut => {
                let id = self.store.borrow().active_id();
                self.dispatch(PlayerAction::SignOut);
                if let Some(id) = id {
                    // "Sign out" means "forget this sign-in on this machine", whether or not the
                    // revoke could be delivered.
                    if let Err(error) = self.store.borrow_mut().set_token(id, None) {
                        self.ui.borrow_mut().notice = Some(error);
                    }
                }
                self.ui.borrow_mut().was_signed_in = false;
            }
            Intent::RefreshLibrary => {
                self.dispatch(PlayerAction::LoadLibrary {
                    now_unix_ms: unix_ms(),
                });
                self.dispatch(PlayerAction::DiscoverSessions);
            }
            Intent::OpenDetails(app_id) => {
                self.ui.borrow_mut().details_for = Some(app_id);
                self.pages.details.show_app(app_id);
                self.dispatch(PlayerAction::LoadProfiles);
            }
            Intent::CloseDetails => self.ui.borrow_mut().details_for = None,
            Intent::Launch {
                app_id,
                profile_id,
                microphone,
            } => {
                {
                    let mut ui = self.ui.borrow_mut();
                    ui.session_dismissed = false;
                    ui.details_for = None;
                    ui.busy = true;
                }
                self.dispatch(PlayerAction::Launch {
                    app_id,
                    profile_id,
                    microphone,
                });
            }
            Intent::ReattachTo(id) => {
                self.ui.borrow_mut().session_dismissed = false;
                self.dispatch(PlayerAction::ReattachTo(id));
            }
            Intent::StopSession => self.dispatch(PlayerAction::Stop),
            Intent::CancelLaunch => {
                // Deliberately not a queued action: the worker is blocked inside the launch, and
                // a queued `Cancel` could not reach it until the thing it is cancelling finished.
                if let Some(runtime) = self.runtime.borrow().as_ref() {
                    runtime.cancel_in_flight_launch();
                }
                self.dispatch(PlayerAction::Cancel);
            }
            Intent::LeaveSession => {
                self.ui.borrow_mut().session_dismissed = true;
                self.dispatch(PlayerAction::DismissProblem);
            }
            Intent::DismissProblem => {
                // One button, one meaning: clear whatever message is on screen. That is the
                // policy's sticky problem, the shell's own notice, and — separately, because the
                // condition outlives the dismissal — a refused certificate.
                let current = self.transport_notice();
                {
                    let mut ui = self.ui.borrow_mut();
                    ui.notice = None;
                    if current.is_some() {
                        ui.dismissed_transport_failure = current;
                    }
                }
                self.dispatch(PlayerAction::DismissProblem);
            }
            Intent::FocusLost => self.dispatch(PlayerAction::FocusLost),
            Intent::ToggleFullscreen => {
                if self.chrome.window.is_fullscreen() {
                    self.chrome.window.unfullscreen();
                } else {
                    self.chrome.window.fullscreen();
                }
            }
            Intent::CapabilitiesReady(capabilities) => {
                self.dispatch(PlayerAction::ReportCapabilities(capabilities));
            }
        }
        self.render();
    }

    /// Run the certificate probe off the main thread. It performs two TLS handshakes and can wait
    /// on a dead host for seconds; on the main thread that is a frozen window.
    fn probe_server(self: &Rc<Self>, typed: &str) {
        let url = match config::normalize_server_url(typed) {
            Ok(url) => url,
            Err(error) => {
                self.ui.borrow_mut().probe = (typed.to_owned(), ProbeState::Failed(error));
                return;
            }
        };
        self.ui.borrow_mut().probe = (typed.to_owned(), ProbeState::Running);

        let intents = self.intents.clone();
        let typed = typed.to_owned();
        let spawned = std::thread::Builder::new()
            .name("photon-probe".into())
            .spawn(move || {
                let outcome = tls::probe(&url);
                let _ = intents.send_blocking(Intent::ProbeFinished {
                    url: typed,
                    outcome,
                });
            });
        if let Err(error) = spawned {
            self.ui.borrow_mut().probe.1 =
                ProbeState::Failed(format!("Could not start the certificate check: {error}"));
        }
    }

    fn add_server(
        self: &Rc<Self>,
        name: String,
        typed: &str,
        pin: Option<String>,
        allow_http: bool,
    ) {
        let url = match config::normalize_server_url(typed) {
            Ok(url) => url,
            Err(error) => {
                self.ui.borrow_mut().notice = Some(error);
                return;
            }
        };
        let mut entry = ServerEntry::new(
            if name.trim().is_empty() {
                url.clone()
            } else {
                name.trim().to_owned()
            },
            url,
        );
        entry.pinned_sha256 = pin;
        entry.allows_insecure_http = allow_http && !entry.is_https();
        let id = entry.id;

        let added = self.store.borrow_mut().add(entry);
        if let Err(error) = added {
            self.ui.borrow_mut().notice = Some(error);
            return;
        }
        let activated = self.store.borrow_mut().set_active(Some(id));
        if let Err(error) = activated {
            self.ui.borrow_mut().notice = Some(error);
            return;
        }
        {
            let mut ui = self.ui.borrow_mut();
            ui.showing_servers = false;
            ui.probe = (String::new(), ProbeState::Idle);
        }
        self.connect_to_active_server();
    }

    /// Read back what a saved server presents now, so a rotated certificate has a remedy other
    /// than deleting the server and its sign-in.
    fn recheck_server(self: &Rc<Self>, id: Uuid) {
        let Some(url) = self.store.borrow().entry(id).map(|entry| entry.url.clone()) else {
            return;
        };
        {
            let mut ui = self.ui.borrow_mut();
            ui.pending_repin = None;
            ui.notice = Some(format!("Checking {url}…"));
        }

        let intents = self.intents.clone();
        let spawned = std::thread::Builder::new()
            .name("photon-recheck".into())
            .spawn(move || {
                let outcome = tls::probe(&url);
                let _ = intents.send_blocking(Intent::RecheckFinished { id, outcome });
            });
        if let Err(error) = spawned {
            self.ui.borrow_mut().notice =
                Some(format!("Could not start the certificate check: {error}"));
        }
    }

    /// Compare what the server presented against what is pinned, and say precisely which case
    /// this is. A fingerprint that changed is not an error the shell can resolve on the player's
    /// behalf — it is either a routine certificate renewal or an interception, and only the
    /// player can tell those apart against a value from the operator.
    fn recheck_finished(self: &Rc<Self>, id: Uuid, outcome: Result<ServerProbe, String>) {
        let entry = self.store.borrow().entry(id).cloned();
        let Some(entry) = entry else {
            return;
        };
        let mut ui = self.ui.borrow_mut();
        ui.pending_repin = None;

        let probe = match outcome {
            Ok(probe) => probe,
            Err(error) => {
                ui.notice = Some(format!("{} could not be reached: {error}", entry.name));
                return;
            }
        };
        let Some(leaf) = probe.leaf else {
            ui.notice = Some(format!(
                "{} is reached over plain HTTP, so it presents no certificate.",
                entry.name
            ));
            return;
        };

        match entry.pinned_sha256.as_deref() {
            Some(pinned) if pinned == leaf.sha256 => {
                ui.notice = Some(format!(
                    "{} is presenting the same certificate you trusted.",
                    entry.name
                ));
            }
            Some(_) => {
                ui.notice = Some(format!(
                    "{} is presenting a DIFFERENT certificate from the one you trusted. It now \
                     presents {}. Check that against the fingerprint its operator gives you \
                     before trusting it — a renewed certificate and an intercepted connection \
                     look identical from here.",
                    entry.name,
                    tls::format_fingerprint(&leaf.sha256),
                ));
                ui.pending_repin = Some((id, leaf.sha256));
            }
            None => {
                ui.notice = Some(format!(
                    "{} presents {}. Pinning it means later connections must present this exact \
                     certificate.",
                    entry.name,
                    tls::format_fingerprint(&leaf.sha256),
                ));
                ui.pending_repin = Some((id, leaf.sha256));
            }
        }
    }

    /// Record the certificate the player accepted, and reconnect if it was the active server —
    /// the live transport was built with the old pin and cannot be told about the new one.
    fn accept_certificate(self: &Rc<Self>, id: Uuid) {
        let pending = {
            let mut ui = self.ui.borrow_mut();
            match ui.pending_repin.take() {
                Some((pending_id, fingerprint)) if pending_id == id => Some(fingerprint),
                // Not this server's — put it back rather than silently dropping another row's
                // pending decision.
                other => {
                    ui.pending_repin = other;
                    None
                }
            }
        };
        let Some(fingerprint) = pending else {
            return;
        };

        if let Err(error) = self.store.borrow_mut().set_pin(id, Some(fingerprint)) {
            self.ui.borrow_mut().notice = Some(error);
            return;
        }
        {
            let mut ui = self.ui.borrow_mut();
            ui.notice = None;
            ui.dismissed_transport_failure = None;
        }
        if self.store.borrow().active_id() == Some(id) {
            self.connect_to_active_server();
        }
    }

    /// A refused certificate, as a message for whichever screen is showing.
    ///
    /// This is the path a pin mismatch takes to the player. The policy's own problem would say
    /// only that a request failed; this says the connection was refused, by this client, because
    /// the certificate is not the pinned one — and points at the remedy. `None` once the player
    /// has dismissed this exact message, and automatically again as soon as any request succeeds
    /// (the transport clears its record on the first good response).
    fn transport_notice(&self) -> Option<String> {
        let failure = {
            let runtime = self.runtime.borrow();
            runtime
                .as_ref()
                .and_then(PlayerRuntime::last_transport_failure)
        }?;
        if !failure.is_certificate() {
            return None;
        }
        let name = self
            .store
            .borrow()
            .active()
            .map(|entry| entry.name.clone())
            .unwrap_or_else(|| "This server".to_owned());
        let message = format!(
            "{name} was refused: it did not present the certificate this client has pinned for \
             it. Nothing was sent. Open Servers and re-check the certificate to see what it is \
             presenting now. ({})",
            failure.message()
        );
        if self.ui.borrow().dismissed_transport_failure.as_deref() == Some(message.as_str()) {
            return None;
        }
        Some(message)
    }

    fn remove_server(self: &Rc<Self>, id: Uuid) {
        let was_active = self.store.borrow().active_id() == Some(id);
        if let Err(error) = self.store.borrow_mut().remove(id) {
            self.ui.borrow_mut().notice = Some(error);
            return;
        }
        if was_active {
            self.connect_to_active_server();
        }
    }

    // --- reacting to the policy ---------------------------------------------------------------

    /// One publish from the player: persist what the shell owns, then repaint.
    fn on_publish(self: &Rc<Self>) {
        let Some((state, token)) = self.snapshot() else {
            return;
        };
        let active = self.store.borrow().active_id();

        if let Some(id) = active {
            self.persist_token(id, token);
        }

        let signed_in = matches!(state.authentication, AuthenticationState::SignedIn { .. });
        let was_signed_in = self.ui.borrow().was_signed_in;
        if signed_in && !was_signed_in {
            self.ui.borrow_mut().was_signed_in = true;
            self.after_sign_in();
        } else if !signed_in && was_signed_in {
            self.ui.borrow_mut().was_signed_in = false;
        }

        if state.session.is_some() {
            self.ui.borrow_mut().busy = false;
        }

        // The server ended the session: back to the library. The sticky `SessionEnded` problem
        // (if any) is left alone, so the library's info banner shows it; `GameExited` has none.
        {
            let mut ui = self.ui.borrow_mut();
            let previous = std::mem::replace(&mut ui.last_session_end, state.session_end_reason);
            if session_end::returns_to_library(previous, state.session_end_reason) {
                ui.session_dismissed = true;
            }
        }
        if matches!(
            state.authentication,
            AuthenticationState::SignedIn { .. } | AuthenticationState::Failed
        ) {
            self.ui.borrow_mut().busy = false;
        }

        self.render();
    }

    /// The token never comes from a shell HTTP call — it is whatever the policy is actually
    /// using, read back after every publish.
    fn persist_token(&self, id: Uuid, token: Option<SessionToken>) {
        let stored = token.map(|token| StoredToken {
            access_token: token.access_token,
            expires_at_unix_ms: token.expires_at_unix_ms,
        });
        let unchanged = {
            let store = self.store.borrow();
            store
                .token(id)
                .map(|existing| existing.access_token.clone())
                == stored.as_ref().map(|token| token.access_token.clone())
        };
        if unchanged {
            return;
        }
        if let Err(error) = self.store.borrow_mut().set_token(id, stored) {
            self.ui.borrow_mut().notice = Some(format!("Could not save this sign-in: {error}"));
        }
    }

    /// Everything that follows a successful sign-in, whichever way it arrived.
    fn after_sign_in(self: &Rc<Self>) {
        self.dispatch(PlayerAction::LoadLibrary {
            now_unix_ms: unix_ms(),
        });
        self.dispatch(PlayerAction::DiscoverSessions);
        self.dispatch(PlayerAction::LoadProfiles);
        self.report_capabilities();
    }

    /// Measure and post the device probe off the sign-in critical path.
    ///
    /// Native profile lift needs `client_type: "native"` **and** a stored probe, so a client that
    /// never posts one is silently floored to constrained baseline. The measurement blocks (it
    /// makes real connections), so it runs on its own thread; the display facts are read here,
    /// on the main thread, because GDK must not be touched from another one.
    fn report_capabilities(self: &Rc<Self>) {
        let Some(base_url) = self.store.borrow().active().map(|entry| entry.url.clone()) else {
            return;
        };
        let display = self.display_info();
        let controllers = self
            .gamepad
            .borrow()
            .as_ref()
            .map(|reader| reader.controllers().snapshot())
            .unwrap_or_default();
        let intents = self.intents.clone();

        if let Err(error) = std::thread::Builder::new()
            .name("photon-capability".into())
            .spawn(move || {
                let report = crate::capability::report(&base_url, display, controllers);
                let _ = intents.send_blocking(Intent::CapabilitiesReady(Box::new(report)));
            })
        {
            eprintln!("photon: could not measure device capabilities: {error}");
        }
    }

    /// The monitor this window is on, in physical pixels. `None` when the window is not mapped —
    /// a headless verification run before the first frame, which must report nothing rather than
    /// a guess.
    fn display_info(&self) -> Option<quasar_client_core::capability::DisplayInfo> {
        let surface = self.chrome.window.surface()?;
        // Spelled out: `display()` is offered by both `RootExt` and `WidgetExt`, and an
        // `AdwApplicationWindow` is both.
        let display = gtk::prelude::WidgetExt::display(&self.chrome.window);
        let monitor = display.monitor_at_surface(&surface)?;
        let geometry = monitor.geometry();
        let scale = f64::from(self.chrome.window.scale_factor().max(1));
        let refresh = monitor.refresh_rate();
        Some(quasar_client_core::capability::DisplayInfo {
            width: u32::try_from(geometry.width()).unwrap_or(0),
            height: u32::try_from(geometry.height()).unwrap_or(0),
            device_pixel_ratio: scale,
            // GDK reports millihertz, and 0 for "unknown". Omitted rather than reported as 0.
            refresh_hz: (refresh > 0).then(|| f64::from(refresh) / 1000.0),
            hdr: None,
            vrr: None,
        })
    }

    // --- rendering --------------------------------------------------------------------------

    fn screen_for(&self, state: Option<&PlayerState>) -> Screen {
        let ui = self.ui.borrow();
        let Some(state) = state else {
            return Screen::Servers;
        };
        if ui.showing_servers {
            return Screen::Servers;
        }
        if !matches!(state.authentication, AuthenticationState::SignedIn { .. }) {
            return Screen::SignIn;
        }
        if state.session.is_some() && !ui.session_dismissed {
            return Screen::Session;
        }
        if ui.details_for.is_some() {
            return Screen::Details;
        }
        Screen::Library
    }

    fn render(self: &Rc<Self>) {
        let published = self.snapshot();
        let state = published.as_ref().map(|(state, _)| state);
        let fallback = PlayerState::default();
        let state_ref = state.unwrap_or(&fallback);

        // The verification observer sees exactly what the screens see, at exactly the moments
        // they are repainted.
        if let Some(smoke) = self.smoke.as_ref() {
            smoke.observe(state_ref);
            // `PHOTON_SMOKE_LAUNCH`: the one thing it may ask for. It names an app and a profile;
            // the launch itself goes out as the same `Intent::Launch` the details page sends, so
            // an unattended run cannot succeed down a path a player's click would not.
            if let Some((app_id, profile_id)) = smoke.launch_target(state_ref) {
                self.send(Intent::Launch {
                    app_id,
                    profile_id,
                    microphone: false,
                });
            }
        }

        let screen = self.screen_for(state);
        // A refused certificate outranks the shell's other notices: it is the reason nothing else
        // worked, and it is the one failure whose remedy is a decision rather than a retry.
        let refused = self.transport_notice();

        {
            let store = self.store.borrow();
            let ui = self.ui.borrow();
            let view = View {
                state: state_ref,
                servers: store.servers(),
                active_server: store.active(),
                busy: ui.busy,
                notice: refused.as_deref().or(ui.notice.as_deref()),
                pending_repin: ui.pending_repin.as_ref(),
            };

            match screen {
                Screen::Servers => {
                    self.pages.servers.render(&view);
                    self.pages.servers.set_probe(&ui.probe.0, &ui.probe.1);
                }
                Screen::SignIn => self.pages.signin.render(&view),
                Screen::Library => self.pages.library.render(&view),
                Screen::Details => {
                    self.pages.library.render(&view);
                    self.pages.details.render(&view);
                }
                Screen::Session => self.pages.session.render(&view),
            }
            self.render_chrome(&view, screen);
        }

        self.enter(screen);
    }

    fn render_chrome(&self, view: &View<'_>, screen: Screen) {
        self.chrome.title.set_text(match screen {
            Screen::Servers => "Servers",
            Screen::SignIn => "Sign in",
            Screen::Library | Screen::Details => "Library",
            Screen::Session => "Session",
        });

        let subtitle = match (screen, view.state.session.as_ref()) {
            (Screen::Session, Some(session)) => session::stream_summary(session),
            _ => view
                .active_server
                .map(|entry| entry.url.clone())
                .unwrap_or_default(),
        };
        self.chrome.subtitle.set_text(&subtitle);
        self.chrome.subtitle.set_visible(!subtitle.is_empty());

        let signed_in = matches!(
            view.state.authentication,
            AuthenticationState::SignedIn { .. }
        );
        self.chrome
            .servers_button
            .set_visible(screen != Screen::Servers);
        self.chrome
            .signout_button
            .set_visible(signed_in && screen != Screen::Session);
        self.chrome
            .end_button
            .set_visible(screen == Screen::Session);
        self.chrome
            .fullscreen_button
            .set_visible(screen == Screen::Session);
        self.chrome
            .fullscreen_button
            .set_label(if self.chrome.window.is_fullscreen() {
                "Leave fullscreen"
            } else {
                "Fullscreen"
            });
    }

    /// Switch screens, and do the things that belong to *arriving* somewhere rather than to
    /// rendering it.
    fn enter(self: &Rc<Self>, screen: Screen) {
        let previous = self.ui.borrow().screen;
        if previous != Some(screen) {
            self.chrome.stack.set_visible_child_name(screen.name());
            self.ui.borrow_mut().screen = Some(screen);

            match (previous, screen) {
                (Some(Screen::SignIn), _) => self.pages.signin.clear_password(),
                (_, Screen::SignIn) => self.pages.signin.focus(),
                _ => {}
            }
            if screen == Screen::Session {
                self.pages.session.focus();
                self.inhibit_system_shortcuts(true);
                // The handover may already have happened — a reattach mounts this screen over a
                // pipeline that is long past PAUSED, and the callback fired before the screen
                // existed. Asking the engine for the current sink covers that; a fresh launch
                // just finds nothing here and gets the sink through the channel as usual.
                if let Some(sink) = engine::current_video_sink() {
                    self.mount_paintable(&sink);
                }
            } else if previous == Some(Screen::Session) {
                self.inhibit_system_shortcuts(false);
                self.pages.session.clear_paintable();
                if self.chrome.window.is_fullscreen() {
                    self.chrome.window.unfullscreen();
                }
            }
        }
        if screen == Screen::Session {
            self.publish_extent();
        }
    }

    /// Stop the compositor eating the key combinations the streamed app needs.
    ///
    /// This is *not* a pointer lock — GTK4 has no such API (see `pages/session.rs`). It only
    /// covers keyboard shortcuts, and the compositor may still refuse.
    fn inhibit_system_shortcuts(&self, inhibit: bool) {
        let Some(surface) = self.chrome.window.surface() else {
            return;
        };
        let Some(toplevel) = surface.downcast_ref::<gdk::Toplevel>() else {
            return;
        };
        if inhibit {
            toplevel.inhibit_system_shortcuts(None::<&gdk::Event>);
        } else {
            toplevel.restore_system_shortcuts();
        }
    }

    /// Tell the engine which surface, at what extent, it is presenting into.
    ///
    /// Two different operations, and using the wrong one is why a fullscreen toggle mid-session
    /// used to do nothing (#117):
    ///
    /// - **`attach_surface`** changes the presentation target's *identity*. It invalidates the
    ///   candidate's configuration and only lands on the next attach, so it is sent once, before
    ///   anything is live.
    /// - **`reconfigure_surface`** says the same surface changed *shape*. It goes straight to the
    ///   engine outside the policy lock and is safe — and meaningful — while a stream is running,
    ///   which is exactly when a resize happens.
    ///
    /// The handle is the `GdkSurface` pointer. The engine records it for diagnostics and presents
    /// through the paintable, not through the handle — but the surface contract rejects a null
    /// handle for any non-`Headless` kind, and claiming `Headless` for a mapped window would make
    /// every engine-side diagnostic lie about where this client draws. The pointer is owned by the
    /// window and stays valid while it is realized; the engine never dereferences it.
    fn publish_extent(&self) {
        let extent = self.pages.session.extent();
        let update = {
            let mut ui = self.ui.borrow_mut();
            let Some(update) = surface_update(ui.last_extent, extent) else {
                return;
            };
            ui.last_extent = extent;
            update
        };

        let generation = self.surface_generation.get().wrapping_add(1);
        self.surface_generation.set(generation);

        let runtime = self.runtime.borrow();
        let Some(runtime) = runtime.as_ref() else {
            return;
        };

        if update == SurfaceUpdate::Reconfigure {
            // A resize of a surface the engine already knows about. This reaches a live stream,
            // which is the whole point.
            if let Err(failure) = runtime.reconfigure_surface(extent.0, extent.1, generation) {
                eprintln!("photon: the engine refused a surface resize: {}", failure.0);
            }
            return;
        }

        let surface = match self.chrome.window.surface() {
            Some(surface) => NativeSurface {
                abi_version: NATIVE_SURFACE_ABI_VERSION,
                kind: NativeSurfaceKind::Wayland,
                handle: surface.as_ptr() as u64,
                generation,
                width_px: extent.0,
                height_px: extent.1,
            },
            // Not realized yet — a headless verification run before the first frame. Reporting
            // the truth beats inventing a handle.
            None => NativeSurface::headless(extent.0, extent.1),
        };
        runtime.attach_surface(surface);
    }

    /// Stop everything, within a bounded time.
    ///
    /// Returns how teardown went, because "the session was deleted" and "the worker was still
    /// blocked and we gave up" are different things, and a verification run has to be able to say
    /// which. The runtime is taken out of the `RefCell` before being shut down, so the cell is
    /// not held across the wait.
    fn shutdown(&self) -> Teardown {
        let mut runtime = self.runtime.borrow_mut().take();
        let outcome = match runtime.as_mut() {
            Some(runtime) => runtime.shutdown(SHUTDOWN_BUDGET),
            None => Teardown::NotRunning,
        };
        drop(runtime);
        self.input.set(None);
        *self.gamepad.borrow_mut() = None;
        engine::stop_observing_video_sinks();
        self.store.borrow_mut().remove_injected();
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first mount is the only attach.
    #[test]
    fn the_first_extent_attaches_and_nothing_else_does() {
        assert_eq!(
            surface_update((0, 0), (1920, 1080)),
            Some(SurfaceUpdate::Attach)
        );
        assert_eq!(surface_update((0, 0), (0, 0)), None);
    }

    /// The regression this split exists for: a resize must reach the engine as a *reconfigure*,
    /// never as a re-attach, and it must do so whether or not a stream is live. The previous code
    /// re-attached and therefore had to suppress resizes mid-session, which made a fullscreen
    /// toggle during a session silently do nothing.
    ///
    /// Liveness is not an input to this decision, and that is the fix — so the test asserts the
    /// same answer for what used to be the suppressed case.
    #[test]
    fn a_resize_reconfigures_and_never_reattaches_even_while_live() {
        // Windowed 1080p → fullscreen 1440p, the exact shape of an F11 during playback.
        assert_eq!(
            surface_update((1920, 1080), (2560, 1440)),
            Some(SurfaceUpdate::Reconfigure)
        );
        // And back again.
        assert_eq!(
            surface_update((2560, 1440), (1920, 1080)),
            Some(SurfaceUpdate::Reconfigure)
        );
    }

    /// A repaint that moved nothing must send nothing: `render` runs on every publish, and the
    /// engine should not be told about a surface that did not change.
    #[test]
    fn an_unchanged_extent_sends_nothing() {
        assert_eq!(surface_update((1920, 1080), (1920, 1080)), None);
    }
}
