//! Debug builds: `--seed NAME` builds the model over fixture capabilities and drives it, through
//! its public methods only, to a state a simulator cannot reach without a server. What is drawn is
//! whatever the model then shows: the screens are never fed a fixture directly.
//!
//! The capabilities (`photon::model::fixture`): an in-memory vault and server list (no Keychain
//! item, no file), a certificate review that offers one made-up certificate for
//! `https://quasar.example:8443`, and core's real player over a canned control plane
//! (`FixtureControl`: any password signs in, three apps, a launch that is assigned at once). The
//! runtime, the player and the model are the real ones.
//!
//! The `launch` seed goes on to press the first library tile's Play. It plays only in a build
//! whose players have an engine: `build.sh --fake-engine` (core's fake engine: loader steps, then
//! synthetic frames, no network; `PHOTON_FAKE_ENGINE_STEP_MS` slows the loader for a screenshot,
//! passed as `SIMCTL_CHILD_PHOTON_FAKE_ENGINE_STEP_MS` to `simctl launch`). Against the canned
//! control plane the real GStreamer engine has no peer to connect to, so with it the loader ends
//! at its failure card.
//!
//! One seed is not over fixtures: `offline` ([`Seed::offline`]) presses the same steps on the app's
//! real capabilities (Keychain, list file, core's HTTP and certificate review) against a
//! `fake-quasar` on this Mac, for `scripts/check/check-photon-mobile-sim.sh`, which has no way to
//! press the UI.

#![cfg(feature = "seed")]

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use photon::model::fixture::{FixtureRuntimes, MemoryList, MemoryVault, TableReviewer, ACCOUNT};
use photon::model::nav::Destination;
use photon::model::platform::SystemClock;
use photon::model::{AppModel, Device, GameInput, Host, Lifecycle, Platform, VideoSurface};
use photon::screens::{AddStep, Screen};
use photon::storage::{AnyList, AnyVault, AppStorage};
use quasar_client_core::storage::Storage;

/// The server every seed adds (a documentation name).
const SERVER: &str = "https://quasar.example:8443";
/// The canned control plane takes any password.
const FIXTURE_PASSWORD: &str = "fixture password";
/// A plain-HTTP server (a documentation address).
const LAN_SERVER: &str = "http://192.0.2.10:8080";
/// How long a step waits for the model before the seed gives up.
const STEP_TIMEOUT: Duration = Duration::from_secs(10);
/// The same for `offline`, whose answers cross a socket on a simulator that has just booted.
const OFFLINE_STEP_TIMEOUT: Duration = Duration::from_secs(60);
/// The fixture account `shells/photon/fake-quasar` signs in (its `EMAIL` and `PASSWORD`).
const FAKE_ACCOUNT: (&str, &str) = ("player@fake-quasar.example", "fake-password");

/// One call on the model, or a wait for what it shows.
#[derive(Clone, Copy)]
enum Step {
    Address(&'static str),
    Submit,
    Trust,
    /// Trust the offered certificate only if its SHA-256 is this one (lower-case hex).
    TrustPinned(&'static str),
    AcceptLan,
    /// Sign in with this e-mail and password.
    SignIn(&'static str, &'static str),
    ChangeServer,
    /// Press the first library tile's Play (`library.app.<id>.launch`).
    Launch,
    /// Press an element of the frame by id (`AppModel::activate`), as the remote's Select does.
    Activate(&'static str),
    /// Open the first library tile's game page (`library.app.<id>.open`).
    OpenFirst,
    /// A nav destination, as its item or shortcut does (`AppModel::go_to`).
    GoTo(Destination),
    Await(&'static str, fn(&Screen) -> bool),
}

pub struct Seed {
    pub name: &'static str,
    /// The vault cannot provide a device key, so no sign-in is kept.
    no_device_key: bool,
    /// Over the app's real capabilities, not the fixtures (`offline`). Android's host, which has this
    /// file too, builds its model over the fixtures alone.
    #[cfg(any(target_os = "ios", target_os = "tvos"))]
    real: bool,
    step_timeout: Duration,
    steps: Vec<Step>,
    next: usize,
    waiting_since: Option<Instant>,
}

/// The address and the certificate's SHA-256 the `offline` seed was given (`PHOTON_DEV_API`,
/// `PHOTON_DEV_TLS_SHA256`: the first two fields `fake-quasar` prints). Only this machine's
/// loopback address is taken: the seed presses Sign in by itself, so it must not reach a server
/// anywhere else.
fn offline_stack() -> Result<(String, String), &'static str> {
    let api = std::env::var("PHOTON_DEV_API").map_err(|_| "PHOTON_DEV_API is not set")?;
    let sha256 =
        std::env::var("PHOTON_DEV_TLS_SHA256").map_err(|_| "PHOTON_DEV_TLS_SHA256 is not set")?;
    let port = api.strip_prefix("https://127.0.0.1:").unwrap_or_default();
    if port.parse::<u16>().is_err() {
        return Err("PHOTON_DEV_API is not https://127.0.0.1:<port>");
    }
    Ok((api, sha256.to_ascii_lowercase()))
}

fn review(screen: &Screen) -> bool {
    matches!(screen, Screen::AddServer(add) if matches!(add.step, AddStep::Review(_)))
}

fn lan_warning(screen: &Screen) -> bool {
    matches!(screen, Screen::AddServer(add) if matches!(add.step, AddStep::LanWarning { .. }))
}

fn sign_in(screen: &Screen) -> bool {
    matches!(screen, Screen::SignIn(_))
}

/// The library page is up with its tiles. A sign-in lands on Home
/// (`model::frame::START_ROUTE`), so the seeds press the Library tab before waiting on this.
fn library(screen: &Screen) -> bool {
    matches!(screen, Screen::Frame(frame)
        if matches!(&frame.page, photon::screens::Page::Library(library) if !library.items.is_empty()))
}

fn signed_in(screen: &Screen) -> bool {
    matches!(screen, Screen::Frame(_))
}

/// The frame shows `page` (by kind).
fn page_is(screen: &Screen, page: fn(&photon::screens::Page) -> bool) -> bool {
    matches!(screen, Screen::Frame(frame) if page(&frame.page))
}

fn home(screen: &Screen) -> bool {
    page_is(
        screen,
        |page| matches!(page, photon::screens::Page::Home(home) if home.status.is_none()),
    )
}

fn game(screen: &Screen) -> bool {
    page_is(screen, |page| {
        matches!(page, photon::screens::Page::Game(_))
    })
}

fn search(screen: &Screen) -> bool {
    page_is(screen, |page| {
        matches!(page, photon::screens::Page::Search(_))
    })
}

fn account(screen: &Screen) -> bool {
    page_is(screen, |page| {
        matches!(page, photon::screens::Page::Account(_))
    })
}

fn loader(screen: &Screen) -> bool {
    matches!(screen, Screen::Session(session) if session.loader.is_some() || session.hud.is_some())
}

fn stream(screen: &Screen) -> bool {
    matches!(screen, Screen::Session(session) if session.hud.is_some())
}

fn servers(screen: &Screen) -> bool {
    matches!(screen, Screen::Servers(servers) if !servers.rows.is_empty())
}

impl Seed {
    /// The seed called `name`, if there is one:
    ///
    /// - `review`: the certificate review of a new server;
    /// - `sign-in`: its certificate trusted, the sign-in screen;
    /// - `library`: signed in, then the Library tab: the library page with its tiles;
    /// - `servers`: then Change server, the saved servers with that server;
    /// - `https-notice`: a plain-HTTP server acknowledged, the sign-in screen's HTTPS notice;
    /// - `not-remembered`: signed in with no device key (the vault has none), the alert;
    /// - `home`: signed in, Home (where a sign-in lands);
    /// - `game`: the library, then the first tile's game page;
    /// - `search`: signed in, the Search page;
    /// - `account`: signed in, the Account page;
    /// - `account:<section>` (`model::account::Section::name`, e.g. `account:devices`): the
    ///   Account page at that section.
    ///
    /// - `launch`: signed in, the first tile's Play pressed: the loader, then the session's
    ///   stream and HUD. Only a build with an engine offers Play (core's `can_start_sessions`);
    ///   without one the seed stops at the library, which says the build cannot play.
    /// - `offline`: [`Seed::offline`].
    pub fn named(name: &str) -> Option<Seed> {
        use Step::*;
        if name == "offline" {
            return Seed::offline();
        }
        let to_review = vec![Address(SERVER), Submit, Await("the review", review)];
        let to_sign_in = [to_review.clone(), vec![Trust, Await("sign-in", sign_in)]].concat();
        let to_library = [
            to_sign_in.clone(),
            vec![
                SignIn(ACCOUNT, FIXTURE_PASSWORD),
                // A sign-in lands on Home; the library is a tab away.
                Await("signed in", signed_in),
                Activate(photon::elements::NAV_LIBRARY),
                Await("the library", library),
            ],
        ]
        .concat();
        let to_account = [
            to_sign_in.clone(),
            vec![
                SignIn(ACCOUNT, FIXTURE_PASSWORD),
                Await("signed in", signed_in),
                GoTo(Destination::Account),
                Await("account", account),
            ],
        ]
        .concat();
        if let Some(section) = name.strip_prefix("account:") {
            // Debug only: the section's row id lives for the run.
            let id: &'static str = Box::leak(format!("account.section.{section}").into_boxed_str());
            return Some(Seed {
                name: "account-section",
                no_device_key: false,
                #[cfg(any(target_os = "ios", target_os = "tvos"))]
                real: false,
                step_timeout: STEP_TIMEOUT,
                steps: [to_account, vec![Activate(id)]].concat(),
                next: 0,
                waiting_since: None,
            });
        }
        let (name, no_device_key, steps): (&'static str, bool, Vec<Step>) = match name {
            "review" => ("review", false, to_review),
            "sign-in" => ("sign-in", false, to_sign_in),
            "library" => ("library", false, to_library),
            "servers" => (
                "servers",
                false,
                [
                    to_library,
                    vec![ChangeServer, Await("the servers", servers)],
                ]
                .concat(),
            ),
            "https-notice" => (
                "https-notice",
                false,
                vec![
                    Address(LAN_SERVER),
                    Submit,
                    Await("the LAN warning", lan_warning),
                    AcceptLan,
                    Await("sign-in", sign_in),
                ],
            ),
            "not-remembered" => ("not-remembered", true, to_library.clone()),
            "home" => (
                "home",
                false,
                [
                    to_sign_in.clone(),
                    vec![SignIn(ACCOUNT, FIXTURE_PASSWORD), Await("Home", home)],
                ]
                .concat(),
            ),
            "game" => (
                "game",
                false,
                [
                    to_library.clone(),
                    vec![OpenFirst, Await("the game page", game)],
                ]
                .concat(),
            ),
            "search" => (
                "search",
                false,
                [
                    to_sign_in.clone(),
                    vec![
                        SignIn(ACCOUNT, FIXTURE_PASSWORD),
                        Await("signed in", signed_in),
                        GoTo(Destination::Search),
                        Await("search", search),
                    ],
                ]
                .concat(),
            ),
            "account" => ("account", false, to_account),
            "launch" => (
                "launch",
                false,
                [
                    to_library,
                    vec![
                        Launch,
                        Await("the loader", loader),
                        Await("the stream", stream),
                    ],
                ]
                .concat(),
            ),
            other => {
                photon::log_line!("photon-mobile: no seed named {other}; starting normally");
                return None;
            }
        };
        Some(Seed {
            name,
            no_device_key,
            #[cfg(any(target_os = "ios", target_os = "tvos"))]
            real: false,
            step_timeout: STEP_TIMEOUT,
            steps,
            next: 0,
            waiting_since: None,
        })
    }

    /// `offline`: a new server added, its certificate trusted if it is the expected one, signed in
    /// with the form, then the Library tab, all against `fake-quasar` on this Mac and over the
    /// app's real capabilities. It starts from an app with no saved server.
    fn offline() -> Option<Seed> {
        use Step::*;
        let (api, sha256) = match offline_stack() {
            Ok((api, sha256)) => (api, sha256),
            Err(why) => {
                photon::log_line!("photon-mobile: seed offline: {why}; starting normally");
                return None;
            }
        };
        // Debug only: both live for the run.
        let api: &'static str = Box::leak(api.into_boxed_str());
        let sha256: &'static str = Box::leak(sha256.into_boxed_str());
        let (email, password) = FAKE_ACCOUNT;
        Some(Seed {
            name: "offline",
            no_device_key: false,
            #[cfg(any(target_os = "ios", target_os = "tvos"))]
            real: true,
            step_timeout: OFFLINE_STEP_TIMEOUT,
            steps: vec![
                Address(api),
                Submit,
                Await("the review", review),
                TrustPinned(sha256),
                Await("sign-in", sign_in),
                SignIn(email, password),
                Await("signed in", signed_in),
                Activate(photon::elements::NAV_LIBRARY),
                Await("the library", library),
            ],
            next: 0,
            waiting_since: None,
        })
    }

    /// Whether the model is built over the app's real capabilities (`offline`).
    #[cfg(any(target_os = "ios", target_os = "tvos"))]
    pub fn is_real(&self) -> bool {
        self.real
    }

    /// The fixture capabilities around the host's own video, game input (real controllers drive
    /// a seeded UI too) and device.
    pub fn platform(
        &self,
        host: Rc<dyn Host>,
        video: Rc<dyn VideoSurface>,
        input: Rc<dyn GameInput>,
        device: Rc<dyn Device>,
    ) -> Platform {
        Platform {
            host,
            clock: Arc::new(SystemClock),
            runtimes: Rc::new(FixtureRuntimes),
            reviewer: Arc::new(TableReviewer::default().offering(SERVER, 0xA7)),
            video,
            input,
            device,
            lifecycle: Lifecycle::MOBILE,
            dev_login: false,
            artwork: None,
            audio: std::sync::Arc::new(photon::model::audio::NoAudio),
            present: Default::default(),
        }
    }

    pub fn storage(&self) -> AppStorage {
        let vault = if self.no_device_key {
            MemoryVault::without_device_key()
        } else {
            MemoryVault::default()
        };
        Storage::open(AnyVault::new(vault), AnyList::new(MemoryList::default()))
    }

    /// Take the next step if it can be taken now; whether the model was changed.
    pub fn advance(&mut self, model: &mut AppModel) -> bool {
        let mut changed = false;
        while let Some(step) = self.steps.get(self.next).copied() {
            match step {
                Step::Await(what, reached) => {
                    if reached(&model.screen()) {
                        photon::log_line!("photon-mobile: seed {}: reached {what}", self.name);
                        self.waiting_since = None;
                    } else {
                        let since = *self.waiting_since.get_or_insert_with(Instant::now);
                        if since.elapsed() > self.step_timeout {
                            photon::log_line!(
                                "photon-mobile: seed {}: gave up waiting for {what}",
                                self.name
                            );
                            self.next = self.steps.len();
                        }
                        return changed;
                    }
                }
                Step::Address(address) => model.address_changed(address),
                Step::Submit => model.submit_address(),
                Step::Trust => model.trust_certificate(),
                Step::TrustPinned(expected) => {
                    let offered = match model.screen() {
                        Screen::AddServer(add) => match add.step {
                            AddStep::Review(offer) => {
                                offer.fingerprint.replace(':', "").to_ascii_lowercase()
                            }
                            _ => String::new(),
                        },
                        _ => String::new(),
                    };
                    if offered != expected {
                        photon::log_line!(
                            "photon-mobile: seed {}: not the expected certificate; not trusted",
                            self.name
                        );
                        self.next = self.steps.len();
                        return true;
                    }
                    model.trust_certificate();
                }
                Step::AcceptLan => model.accept_lan(),
                Step::SignIn(email, password) => {
                    model.email_changed(email);
                    model.password_changed(password);
                    model.sign_in();
                }
                Step::ChangeServer => model.change_server(),
                Step::Activate(id) => {
                    if let Err(why) = model.activate(id) {
                        photon::log_line!(
                            "photon-mobile: seed {}: cannot press {id}: {why}",
                            self.name
                        );
                        self.next = self.steps.len();
                        return true;
                    }
                }
                Step::GoTo(destination) => {
                    model.go_to(destination);
                }
                Step::OpenFirst => {
                    let first = model
                        .screen()
                        .library()
                        .and_then(|library| library.items.first().map(|row| row.id));
                    let pressed = first
                        .ok_or_else(|| "the library has no tile".to_owned())
                        .and_then(|id| model.activate(&photon::elements::app_open(id)));
                    if let Err(why) = pressed {
                        photon::log_line!("photon-mobile: seed {}: cannot open: {why}", self.name);
                        self.next = self.steps.len();
                        return true;
                    }
                }
                Step::Launch => {
                    let first = model
                        .screen()
                        .library()
                        .and_then(|library| library.items.first().map(|row| row.id));
                    let pressed = first
                        .ok_or_else(|| "the library has no tile".to_owned())
                        .and_then(|id| model.activate(&photon::elements::app_launch(id)));
                    if let Err(why) = pressed {
                        photon::log_line!(
                            "photon-mobile: seed {}: cannot launch: {why}",
                            self.name
                        );
                        self.next = self.steps.len();
                        return true;
                    }
                }
            }
            changed = true;
            self.next += 1;
            if self.next == self.steps.len() {
                photon::log_line!("photon-mobile: seed {} done", self.name);
            }
        }
        changed
    }
}
