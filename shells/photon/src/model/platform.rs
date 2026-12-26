//! What the app model needs from the platform it runs on, as small traits. The macOS view
//! (`src/app.rs`) and the iOS/tvOS view (`apple-mobile/src/lib.rs`) each supply one value of
//! every trait; the model's tests supply fakes (`model::fixture`, `model::tests`).
//!
//! None of these is GPUI: the model never sees a window, an element or a focus handle. Geometry
//! crosses as [`Rect`] in GPUI's logical points; focus requests as [`FocusTarget`].

use quasar_client_core::timing::Duration;
use std::any::Any;
use std::rc::Rc;

use quasar_client_core::control_http::{CertificateReview, ReviewError};
use quasar_client_core::media_candidate::{NativeSurface, TrustPolicy};
use quasar_client_core::player::InputSink;

use crate::device::{Decoders, DeviceFacts, Form};
use crate::local_jobs::{BackgroundBudget, QuitBudget};
use crate::runtime::Runtime;

/// Work for another thread, or for later.
pub type Job = Box<dyn FnOnce() + Send>;

/// The UI thread's side: work off it, and wake-ups back onto it. Every job reports through the
/// model's own channel, so the host's only other duty is to call [`super::AppModel::drain`] on the
/// UI thread once a job has run.
pub trait Host {
    /// Run `job` off the UI thread (Keychain reads, a certificate review), then have the model
    /// drain its events on the UI thread.
    fn background(&self, job: Job);
    /// After `wait`, run `job` (on any thread), then have the model drain its events on the UI
    /// thread. The controller poll's cadence.
    fn after(&self, wait: Duration, job: Job);
}

/// Wall-clock time, for what storage records (last used, sign-out marks). Called on the worker
/// and storage threads.
pub trait Clock: Send + Sync {
    fn unix_ms(&self) -> i64;
    /// Milliseconds on a clock that only moves forward at a steady rate (no NTP step, and no
    /// jump on sleep and resume to fire a stall): the loader's budgets. A test clock may answer its
    /// wall time.
    fn monotonic_ms(&self) -> u64 {
        u64::try_from(self.unix_ms()).unwrap_or(0)
    }
}

/// The real clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn unix_ms(&self) -> i64 {
        crate::runtime::unix_ms()
    }

    fn monotonic_ms(&self) -> u64 {
        static ORIGIN: std::sync::OnceLock<quasar_client_core::timing::Instant> =
            std::sync::OnceLock::new();
        let origin = ORIGIN.get_or_init(quasar_client_core::timing::Instant::now);
        u64::try_from(origin.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

/// Builds one server's runtime. Real: `PlayerRuntime::new` over core's transport.
///
/// Contract: the runtime returned speaks for the origin asked for (its `Runtime::base_url` names
/// the same origin as `server_url`, normalised as core's `connect_candidates` does). The model
/// checks it when it installs one, and refuses one that does not.
pub trait RuntimeFactory {
    fn open(
        &self,
        server_url: &str,
        trust: TrustPolicy,
        device_key: Option<String>,
    ) -> Result<Rc<dyn Runtime>, String>;

    /// Whether the runtimes this builds have a media engine (core's candidate is not
    /// `NoMediaEngine`): one half of whether a session can start (`can_start_sessions`).
    fn media_engine(&self) -> bool;
}

#[cfg(not(target_family = "wasm"))] // core's blocking transport; the browser build brings its own (#23)
/// Builds the real runtime: core's `ControlTransport` and player.
pub struct PlayerRuntimes;

#[cfg(not(target_family = "wasm"))] // core's blocking transport; the browser build brings its own (#23)
impl RuntimeFactory for PlayerRuntimes {
    fn open(
        &self,
        server_url: &str,
        trust: TrustPolicy,
        device_key: Option<String>,
    ) -> Result<Rc<dyn Runtime>, String> {
        crate::runtime::PlayerRuntime::new(server_url, trust, device_key)
            .map(|runtime| Rc::new(runtime) as Rc<dyn Runtime>)
    }

    /// `PlayerRuntime` builds its player with `runtime::media_candidate` (core's platform engine, or
    /// the fake one with feature `fake-engine`).
    fn media_engine(&self) -> bool {
        crate::runtime::has_media_engine()
    }
}

/// The certificate review a new server is added with. Blocking; called off the UI thread.
pub trait Reviewer: Send + Sync {
    fn review(&self, base_url: &str) -> Result<CertificateReview, ReviewError>;
}

/// core's review (`control_http::review_certificate`): network.
#[cfg(not(target_family = "wasm"))] // no certificate review in a browser: its own trust decides (#23)
pub struct CoreReviewer;

#[cfg(not(target_family = "wasm"))]
impl Reviewer for CoreReviewer {
    fn review(&self, base_url: &str) -> Result<CertificateReview, ReviewError> {
        quasar_client_core::control_http::review_certificate(base_url)
    }
}

/// A rectangle in GPUI's logical points, origin top-left of the window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The platform's video surface, and the display link that paces it: a view below GPUI's whose
/// native surface the media engine presents into. Which kind of surface that is (a `CAMetalLayer`
/// on macOS, iOS and tvOS; a Wayland surface would be Linux's) is the platform's and core's
/// business: the model hands the [`NativeSurface`] to the runtime as it got it.
pub trait VideoSurface {
    /// Hide or show the video view.
    fn set_visible(&self, visible: bool);
    /// Show the video view at `rect` (`scale` device pixels per point). `Some` with the native
    /// surface (its kind, handle and backing size) when the size is new or changed; `None` when
    /// nothing changed, the size is empty, or the view is busy (re-entered from its own callback).
    fn show_at(&self, rect: Rect, scale: f64) -> Option<NativeSurface>;
    /// Scale the picture shown in the view at `region` into `fitted` (window points; `region`
    /// itself when nothing takes room from it), in step with the frame being drawn. A
    /// presentation scale only: the view, its surface and the stream keep their size.
    fn fit_picture(&self, _region: Rect, _fitted: Rect) {}
    /// The box the picture's layer is scaled into as the platform's layers hold it now (window
    /// points), read back from them: what the last present applied. `None` where it cannot be read.
    fn applied_picture(&self) -> Option<Rect> {
        None
    }
    /// Forget where the view was placed, so the next [`VideoSurface::show_at`] answers with the
    /// surface even at the same size: a new session attaches it again. Answers whether it did
    /// (`false`: the view is busy now; the model asks again at its next refresh).
    fn forget_placement(&self) -> bool {
        true
    }
    /// Give the view a fresh surface and return the old one, which must outlive the runtime whose
    /// engine was given it (`retiring::Retiring`).
    fn replace_layer(&self) -> Box<dyn Any>;
    /// Call `tick` once per display refresh at `fps` until the returned handle is dropped.
    fn display_link(&self, fps: f32, tick: Box<dyn Fn()>) -> Box<dyn Any>;
}

/// The platform's game input: keyboard, pointer and controllers to the game, through core's input
/// router (`photon::game_input`). On a platform without game input every method does nothing.
pub trait GameInput {
    /// Called once at start-up: `attached` is to be run (from any context) whenever game input has
    /// just been built for a runtime, so the model can start the controller poll.
    fn on_attached(&self, attached: Rc<dyn Fn()>);
    /// A runtime was installed, with its input path; build game input once the view is in a
    /// window.
    fn install(&self, sink: InputSink);
    /// Drop game input (the pointer unlocked first). Always before a runtime is retired.
    fn detach(&self);
    /// The session's picture was laid out at `rect`: build game input if it is still waiting for a
    /// window, and tell it where the picture is.
    fn video_placed(&self, rect: Rect, scale: f64);
    /// The window became key, or stopped being key.
    fn set_window_key(&self, key: bool);
    /// A new snapshot was published: follow core's input gate, with the stream's size.
    fn follow_core(&self, stream: Option<(u32, u32)>);
    /// A primary click on the picture.
    fn engage(&self);
    /// Keyboard and mouse go to the game right now.
    fn captured(&self) -> bool;
    /// How often core's rule wants controllers polled, if at all.
    fn poll_interval(&self) -> Option<Duration>;
    /// Poll the controllers once, if core's rule still wants it; how long until the next poll.
    fn poll_gamepads(&self) -> Option<Duration>;
    /// The automation driver's synthetic input, routed through the same core `InputRouter` the
    /// platform's events go through. `None` when there is no game input to route it to (no
    /// session view, or a platform without game input).
    #[cfg(feature = "automation")]
    fn inject(&self, input: Synthetic) -> Option<Injected> {
        let _ = input;
        None
    }
    /// The deliberate release from somewhere other than the chord (the HUD's capture button).
    fn release(&self) {}
    /// Summon the HUD from somewhere other than a key or a pad (the menu, the pilot): core's
    /// summon, which releases capture and zeroes the pads on the host.
    fn summon_hud(&self) {}
    /// The summoned HUD has the pads (`InputRouter::set_pads_to_ui`), or gives them back.
    fn set_pads_to_ui(&self, on: bool) {
        let _ = on;
    }
    /// Whether game input asked for the HUD (⌃⌥⇧Q while captured, a pad's Start hold) since the
    /// last call.
    fn take_hud_request(&self) -> bool {
        false
    }
    /// Whether the capture chord's modifiers were held together while captured since the last
    /// call: the release hint shows again.
    fn take_hint_recall(&self) -> bool {
        false
    }
    /// Whether this platform reads controllers for the UI (focus, activate, back) while no
    /// session is on screen. Off by default: a platform without controllers, or a test.
    fn reads_ui_pads(&self) -> bool {
        false
    }
    /// Whether a controller's Home button turns Couch mode on (`model::couch::guide`). In Couch
    /// mode it goes to Home's page either way.
    fn home_enters_couch(&self) -> bool {
        true
    }
    /// Every connected controller, read now for the UI. Never routed to the host: what the UI
    /// reads stays in the app (`model::ui_input`).
    fn read_ui_pads(&self) -> Vec<quasar_client_core::input::GamepadSnapshot> {
        Vec::new()
    }
    /// Physical controllers connected now (the on-screen pad shows while there are none,
    /// `model::touch`). None by default.
    fn physical_pads(&self) -> usize {
        0
    }
    /// The on-screen pad's state (`model::touch::TouchPad`), fed to core's router as one more
    /// controller with every poll until `None` takes it away. Ignored by a platform without touch.
    fn set_touch_pad(&self, pad: Option<quasar_client_core::input::GamepadSnapshot>) {
        let _ = pad;
    }
    /// Direct touch on the picture, as raw pointer events (`model::touch::TouchMouse`). Ignored by
    /// a platform without touch.
    fn touch_pointer(&self, raw: &[quasar_client_core::input::RawInput]) {
        let _ = raw;
    }
}

/// One synthetic report from the automation driver (feature `automation`).
#[cfg(feature = "automation")]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Synthetic {
    /// A keyboard or mouse report, as the platform's event monitor would read it.
    Raw(quasar_client_core::input::RawInput),
    /// A pad's state; kept and fed with every controller poll until the pad is removed.
    Gamepad(quasar_client_core::input::GamepadSnapshot),
    /// The synthetic pad with this id is gone.
    GamepadRemoved(u64),
}

/// What the router did with a synthetic report.
#[cfg(feature = "automation")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Injected {
    /// For a keyboard or mouse report: whether the local UI may still see it. A synthetic report
    /// never reaches GPUI either way; the driver acts on elements with `act`.
    pub disposition: Option<quasar_client_core::input_capture::Disposition>,
    pub capture: quasar_client_core::input_capture::CaptureState,
}

/// No game input (iOS and tvOS for now, and tests that do not care).
pub struct NoGameInput;

impl GameInput for NoGameInput {
    fn on_attached(&self, _: Rc<dyn Fn()>) {}
    fn install(&self, _: InputSink) {}
    fn detach(&self) {}
    fn video_placed(&self, _: Rect, _: f64) {}
    fn set_window_key(&self, _: bool) {}
    fn follow_core(&self, _: Option<(u32, u32)>) {}
    fn engage(&self) {}
    fn captured(&self) -> bool {
        false
    }
    fn poll_interval(&self) -> Option<Duration> {
        None
    }
    fn poll_gamepads(&self) -> Option<Duration> {
        None
    }
}

/// What this device is, for the capability report.
pub trait Device {
    /// Its OS and display. `None` when they cannot be read now (macOS: off the main thread).
    fn facts(&self) -> Option<DeviceFacts>;
    /// What it can decode: the media engine this build links, not the model's to assume.
    fn decoders(&self) -> Decoders;
    /// What decodes PyroWave over WebTransport here (`platform::pyrowave_decoder`).
    fn pyrowave_decoder(&self) -> crate::device::PyroWaveDecoder;
    /// What it is called on screen ("this Mac", "this iPhone"), and so how its input is described.
    fn form(&self) -> Form;
}

/// The field, dialog or element the view should focus on the next frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusTarget {
    Address,
    Email,
    /// The sign-in's password field.
    Password,
    /// The open dialog (certificate review, remove confirmation), so Escape reaches it.
    Dialog,
    /// A focusable element by its stable id (`photon::elements`): the frame's nav item after a
    /// route change.
    Element(String),
}

/// How long the platform lets the app wait on its way out: when it quits (on the UI thread, which
/// the platform holds until it returns) and when it leaves the foreground (off the UI thread,
/// inside the platform's background task). The platform's own limits set these, not the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lifecycle {
    pub quit: QuitBudget,
    pub background: BackgroundBudget,
}

impl Lifecycle {
    /// macOS: quitting waits as it always has (5 s storage, then 12 s sessions). A Mac app is not
    /// suspended when it leaves the foreground, so `background` is never used there.
    pub const MACOS: Lifecycle = Lifecycle {
        quit: QuitBudget::MACOS,
        background: BackgroundBudget::MOBILE,
    };

    /// Linux and Windows: a desktop app, which quits and stays running out of the foreground as
    /// a Mac app does, so the Mac's budgets.
    pub const DESKTOP: Lifecycle = Lifecycle::MACOS;

    /// iOS and tvOS: quitting within the system's ~5 s, the session first; leaving the
    /// foreground waits up to 5 s inside a background task.
    pub const MOBILE: Lifecycle = Lifecycle {
        quit: QuitBudget::MOBILE,
        background: BackgroundBudget::MOBILE,
    };
}
