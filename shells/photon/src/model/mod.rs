//! The app model: add a server (address, certificate review, LAN acknowledgement), sign in, the
//! library, and the session, as one value that is not a view and touches no platform API.
//!
//! Every decision about addresses, trust, credentials and session lifecycle is core's; the model
//! reads `PlayerState` and dispatches `PlayerAction`s. What is kept between runs, and when, is
//! `core::storage`'s: servers are listed in a file, and tokens, saved passwords, pins, LAN
//! acknowledgements and the device key are in the Keychain (`photon::storage`). No Keychain call
//! runs on the UI thread: opening a server reads its trust and the device key on a background
//! thread first ([`Host::background`]), sign-in and restore run on the player worker, and sign-out
//! and removal on the storage thread (`photon::local_jobs`). A launch with a saved server restores
//! its sign-in on the worker thread. The debug-only `PHOTON_DEV_*` sign-in touches none of it.
//!
//! What a platform supplies is in [`platform`]: a host for background jobs and wake-ups, a clock,
//! the runtime factory, the certificate reviewer, the video surface, game input and the device
//! facts. The macOS view (`src/app.rs`) and the iOS/tvOS view (`apple-mobile`) build the model
//! with theirs, render [`AppModel::screen`] and forward events; the tests build it with fakes.
//!
//! Every asynchronous result comes back as an event on the model's channel, tagged with the epoch
//! it belongs to (`photon::epoch`), and is drained on the UI thread ([`AppModel::drain`]). An
//! event from a runtime or a pending choice that has since been replaced is dropped unread.

pub mod account;
mod account_ui;
pub mod address;
mod art;
pub mod audio;
mod audio_ui;
mod browse;
pub mod couch;
mod couch_ui;
mod frame;
pub mod game;
pub mod grid;
pub mod home;
pub mod hud;
pub mod keyboard;
mod keyboard_ui;
pub mod launch_options;
mod launcher_export;
pub mod library;
pub mod lifecycle;
/// The launch loader's rules live in core's session presentation model (ADR-0006).
pub use quasar_client_core::session_view::loader;
mod loading;
pub mod nav;
mod outside;
mod pad_actions;
pub mod platform;
mod present;
pub mod room;
pub mod scroll_smooth;
mod session_hud;
mod session_life;
pub mod spatial;
pub mod touch;
mod touch_ui;
pub mod ui_input;
pub mod window;
pub use art::{ArtFrame, ArtImage, Artwork, TileArt, ART_WAKE, PREFETCH_ROWS};
pub use browse::{titles_and_extras_of, ScrollRequest};
pub use frame::{
    UiCommand, START_ROUTE, UI_PAD_IDLE_POLL, UI_PAD_POLL, UI_PAD_QUIET_POLLS, UI_PAD_RESTING_POLL,
};
pub use present::{library_page, LibraryInput, HIDDEN_ACCOUNT, HIDDEN_FIELD, HIDDEN_SERVER};
pub use session_life::LifeView;

#[cfg(any(test, feature = "fixtures"))]
pub mod fixture;
#[cfg(test)]
mod tests;

use quasar_client_core::timing::{Duration, Instant};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::Arc;

use quasar_client_core::add_server::{self, AddressStep, ReopenStep, ReviewStep};
use quasar_client_core::control_http::{CertificateReview, ReviewError};
use quasar_client_core::media_candidate::TrustPolicy;
use quasar_client_core::player::{
    AfterSignIn, HostHold, LibraryState, PacingArm, PacingKey, PlaybackPhase, PlayerAction,
    PlayerState, PresentPacing, SignInEdge,
};
use quasar_client_core::server_url;
use quasar_client_core::storage::{
    Credentials, NewServer, Opening, Restored, ServerId, SignedIn, StorageError, StoreError,
    StoredTrust, VaultError, Warning,
};
use uuid::Uuid;
use zeroize::{Zeroize as _, Zeroizing};

use crate::epoch::{Epoch, Tagged};
use crate::local_jobs::{self, LocalJobs};
use crate::notes::{Fields, Notes};
use crate::retiring::{self, Retiring};
use crate::runtime::{Port, Runtime, SessionRelease, WorkerPlayer};
use crate::screens::Screen;
use crate::storage::AppStorage;

pub use crate::local_jobs::{BackgroundBudget, QuitBudget};
pub use platform::{
    Clock, Device, FocusTarget, GameInput, Host, Lifecycle, Rect, Reviewer, RuntimeFactory,
    VideoSurface,
};
use present::display_name;

/// How long the video surface's size must stay unchanged before the engine rebinds to it (#224):
/// longer than a frame of a window animation, short enough that a finished resize looks sharp at
/// once.
pub const SURFACE_SETTLE: Duration = Duration::from_millis(100);

/// How far a shelf's measured content depth must move (points) before the picture's room follows:
/// less than a device pixel, so layout rounding never starts a motion.
const SHELF_FIT_SLACK: f64 = 0.25;

/// Everything the model takes from its platform.
pub struct Platform {
    pub host: Rc<dyn Host>,
    pub clock: Arc<dyn Clock>,
    pub runtimes: Rc<dyn RuntimeFactory>,
    pub reviewer: Arc<dyn Reviewer>,
    pub video: Rc<dyn VideoSurface>,
    pub input: Rc<dyn GameInput>,
    pub device: Rc<dyn Device>,
    /// How long quitting and leaving the foreground may wait (`Lifecycle::MACOS`,
    /// `Lifecycle::MOBILE`).
    pub lifecycle: Lifecycle,
    /// Debug builds: honour the `PHOTON_DEV_*` sign-in (macOS). Ignored in a release build.
    pub dev_login: bool,
    /// The library's artwork (`model::art`): the disk cache's place and the platform's image
    /// type. `None`: every tile is the gradient placeholder.
    pub artwork: Option<Artwork>,
    /// The microphone's permission and the sound outputs (U12, `model::audio`).
    pub audio: Arc<dyn audio::Audio>,
    /// The present-pacing overrides (`PresentPacing::from_env` on macOS; the default elsewhere).
    pub present: PresentPacing,
}

/// State touched from outside the model's own methods: the session view's layout callback
/// ([`AppModel::video_hook`]), the display link's tick, and quitting ([`QuitHandle`]). Main
/// thread only.
struct Live {
    video: Rc<dyn VideoSurface>,
    input: Rc<dyn GameInput>,
    runtime: RefCell<Option<Rc<dyn Runtime>>>,
    /// The surface has been handed to the current runtime's player.
    attached: Cell<bool>,
    /// Bumped on every surface rebind, as `shells/macos` does for `reconfigure_surface`.
    surface_generation: Cell<u64>,
    /// The newest size the attached surface was laid out at, not yet sent to the engine: a
    /// resize in progress (a window animating into full screen) presents at the current drawable
    /// and one rebind lands once the size has been quiet for [`SURFACE_SETTLE`] (#224).
    pending_surface: Cell<Option<(u32, u32)>>,
    /// The size the engine was last given (attach or rebind).
    applied_surface: Cell<Option<(u32, u32)>>,
    /// A burst of size changes is in progress: a settle timer is outstanding.
    settling: Cell<bool>,
    /// Bumped on every size change; a settle timer acts only if none came after it.
    surface_changes: Cell<u64>,
    /// Ask for `Event::SurfaceSettled(n)` after [`SURFACE_SETTLE`].
    settle_after: Box<dyn Fn(u64)>,
    /// The session has reached `Playing`, so the engine has a session to pace.
    playing: Cell<bool>,
    /// Where the video is shown, for core's telemetry: the window hidden or not, and its
    /// display's refresh rate (`PlayerAction::SetPresentationContext`).
    presentation: Cell<quasar_client_core::player::PresentationContext>,
    /// Bench mode's meter while it is on (the automation driver's `bench`), handed to every
    /// runtime's player.
    bench: RefCell<Option<quasar_client_core::bench::BenchTap>>,
    /// The session on screen and its phase, for the display link's tick: pacing is armed at the
    /// first tick after the layer attaches, and again on each phase (core's `PacingArm`, #330).
    on_screen: Cell<Option<PacingKey>>,
    pacing: RefCell<PacingArm>,
    /// Each open shelf's content depth as `hud_view` last laid it out (`room::hud_depth_fit`).
    shelf_fit: RefCell<Vec<(hud::ShelfKey, f64)>>,
    /// Runtimes that have been replaced or closed and are still running their teardown, each
    /// with the layer its engine was given. Kept until the worker has finished and nothing else
    /// holds the runtime, because the engine holds that layer's address unretained
    /// (`retiring::Retiring`); reaped by [`AppModel::tick`].
    retiring: RefCell<Vec<Parked>>,
    /// A launch was asked for since the UI's controller poll last looked: the poll forgets every
    /// pad's state then, so a button held into (and out of) the game cannot act on the frame,
    /// even when the session starts and ends between two polls (`model::frame`).
    launched: Cell<bool>,
    /// Bumped by every launch the guard lets go (sent, or waiting for a cancelled session to
    /// end) and every Continue playing: which press the model's note of where it was pressed
    /// belongs to (`model::loading`, #106).
    presses: Cell<u64>,
    /// A launch was asked for since the model's refresh last looked: the Steam warm heartbeat
    /// holds until it shows a session or a problem (`model::browse`).
    launch_held: Cell<bool>,
    /// What core's player was last told about the host's sound (`HoldStreamAudio`), by the
    /// runtime it was told to (`runtime_id`): a new runtime starts unheld.
    audio_hold: Cell<Option<(u64, bool)>>,
    /// Bumped each time a runtime is installed: a monotonic identity for the live runtime (an
    /// `Rc`'s address can be reused by the next one).
    runtime_id: Cell<u64>,
    /// A launch is out: asked for, and not answered since (at most [`LAUNCH_OUT_MAX`]). A second
    /// launch is refused meanwhile (a double press on Play). Read from the runtime's snapshot at
    /// the press, so an answer published between two refreshes counts at once.
    launching: Cell<Option<LaunchOut>>,
    /// The launch/resume press not yet absorbed into [`loading::LoadingUi`], any launch queued
    /// behind a winding-down session, and whether a cancelled or ended session is winding down
    /// (`quasar_client_core::session_view::launch::PendingLaunches`).
    pending: RefCell<quasar_client_core::session_view::launch::PendingLaunches>,
    /// The picture makes room for the HUD (`model::room`): the motion, Reduce Motion, and what
    /// the frame being drawn shows of it (set when its screen is built, read when its video region
    /// is laid out, so the HUD and the picture move in the same frame).
    room: RefCell<room::RoomMotion>,
    room_frame: Cell<room::RoomFrame>,
    /// The session the motion belongs to: another session starts it afresh, whole.
    room_session: Cell<Option<Uuid>>,
    reduce_motion: Cell<bool>,
    /// The decoded picture's size, for fitting it into the room.
    stream: Cell<Option<(u32, u32)>>,
    /// Where the video region and the picture's box were laid out last, and the HUD's own
    /// rectangle (window points), for the automation driver.
    placed: Cell<Option<Placed>>,
    hud_rect: Cell<Option<Rect>>,
    /// The window's content size (points), set by the view every frame: the HUD's share is of it
    /// until a video region has been laid out.
    viewport: Cell<Option<(f64, f64)>>,
    /// The window's backing scale (device pixels per point), from the last render; 0 unknown.
    backing_scale: Cell<f64>,
    /// How far in from each edge of the video region the box the session's overlays (the HUD
    /// among them) are laid in sits, window points (`screens::overlay_safe`): set by a view whose
    /// overlays keep inside a safe area; nothing in a desktop window.
    overlay_safe: Cell<room::Insets>,
    /// Touch as game input on a phone or tablet (`touch_ui`).
    touch: RefCell<touch_ui::TouchLive>,
}

/// Where the video was laid out in the last frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    /// The video region (the view's frame; it never changes size for the HUD).
    pub region: Rect,
    /// The box the picture's layer is scaled into (`room::fitted_box`).
    pub fitted: Rect,
    /// The picture inside it (aspect-fit).
    pub picture: Rect,
}

/// A retired runtime and the layer its engine was given.
type Parked = Retiring<dyn Runtime, Box<dyn Any>>;

impl Live {
    /// Close the current runtime without waiting for it: game input first, so the cursor is given
    /// back and no input reaches an engine being torn down or the runtime installed next; then
    /// begin its shutdown, give the view a fresh layer, and park the runtime with its old layer
    /// until its worker has finished.
    fn retire_runtime(&self) {
        retiring::retire_with(
            || self.input.detach(),
            &self.runtime,
            |runtime| {
                runtime.begin_shutdown();
                let layer = self.video.replace_layer();
                self.attached.set(false);
                self.retiring
                    .borrow_mut()
                    .push(Retiring::new(runtime, layer));
            },
        );
    }

    /// A launch goes out now, after `sent_before` other session starts on this runtime.
    fn launch_sent(&self, sent_before: u64) {
        self.launching.set(Some(LaunchOut {
            asked: Instant::now(),
            sent_before,
        }));
    }

    /// No launch is out any more: cancelled, or its runtime is gone.
    fn launch_over(&self) {
        self.launching.set(None);
    }

    /// Whether a launch is still out once `finished` session starts are done
    /// (`Published::starts_finished`): core has not finished its own yet, whatever else has been
    /// published. One that is answered, or has had its time, is let go here.
    fn launch_out(&self, finished: u64) -> bool {
        let out = self
            .launching
            .get()
            .filter(|out| finished <= out.sent_before && out.asked.elapsed() <= LAUNCH_OUT_MAX);
        self.launching.set(out);
        out.is_some()
    }

    /// Tell core's player whether the host's sound is held, once per change and runtime.
    fn hold_stream_audio(&self, runtime: &Rc<dyn Runtime>, held: bool) {
        let id = self.runtime_id.get();
        let core_held = runtime.snapshot().state.stream_audio_held;
        if audio::hold_to_send(self.audio_hold.get(), id, held, core_held) {
            runtime.dispatch(PlayerAction::HoldStreamAudio { held });
        }
        self.audio_hold.set(Some((id, held)));
    }

    /// Drop the retired runtimes that have finished and are held by nobody else. Never blocks.
    fn reap_retired(&self) {
        retiring::reap(&mut self.retiring.borrow_mut());
    }

    /// The session view's video region was laid out at `rect`: tell game input, move the surface
    /// there, attach it on the first real size, and `reconfigure_surface` on every later change.
    ///
    /// The view keeps `rect`; the picture is scaled into the room the HUD leaves (`model::room`),
    /// and game input maps the pointer through that box.
    fn place_video(&self, rect: Rect, scale: f64) {
        let stream = self.stream.get();
        let fitted = room::fitted_box(rect, stream, self.room_frame.get().insets);
        // The HUD's own layout, later in the same frame, reports where it is drawn.
        self.hud_rect.set(None);
        self.placed.set(Some(Placed {
            region: rect,
            fitted,
            picture: room::picture_in(fitted, stream),
        }));
        self.input.video_placed(fitted, scale);
        let shown = self.video.show_at(rect, scale);
        self.video.fit_picture(rect, fitted);
        let Some(surface) = shown else {
            return;
        };
        let Some(runtime) = self.runtime.borrow().clone() else {
            return;
        };
        let size = (surface.width_px, surface.height_px);
        if !self.attached.get() {
            self.pending_surface.set(None);
            self.settling.set(false);
            self.applied_surface.set(Some(size));
            runtime.attach_surface(surface);
            self.attached.set(true);
            return;
        }
        // Not per layout: a window animating to size lays out every frame, and a rebind per
        // frame flickers (#224). The first change of a burst that grows the surface rebinds at
        // once, so a window going full screen is sharp from its first frames rather than scaled
        // up; the rest of the burst waits for the layout to go quiet, and the settled size is
        // always sent last.
        let grows = self
            .applied_surface
            .get()
            .is_none_or(|(width, height)| size.0 > width || size.1 > height);
        if !self.settling.get() && grows {
            self.pending_surface.set(None);
            self.rebind(runtime.as_ref(), size);
        } else {
            self.pending_surface.set(Some(size));
        }
        self.settling.set(true);
        let change = self.surface_changes.get() + 1;
        self.surface_changes.set(change);
        (self.settle_after)(change);
    }

    /// Tell the engine the surface is now `size`, with a new generation.
    fn rebind(&self, runtime: &dyn Runtime, size: (u32, u32)) {
        let generation = self.surface_generation.get() + 1;
        self.surface_generation.set(generation);
        self.applied_surface.set(Some(size));
        runtime.reconfigure_surface(size.0, size.1, generation);
    }

    /// A settle timer fired: if no size change came after `change`, the burst is over: rebind the
    /// surface at the newest size, if it is not the one the engine has.
    fn surface_settled(&self, change: u64) {
        if change != self.surface_changes.get() {
            return;
        }
        self.settling.set(false);
        let Some(size) = self.pending_surface.take() else {
            return;
        };
        if !self.attached.get() || self.applied_surface.get() == Some(size) {
            return;
        }
        let Some(runtime) = self.runtime.borrow().clone() else {
            return;
        };
        self.rebind(runtime.as_ref(), size);
    }
}

/// Which server the current runtime talks to.
#[derive(Clone)]
enum Current {
    /// A saved server.
    Saved(ServerId),
    /// Being added: saved only once a sign-in succeeds (`Storage::add_after_sign_in`).
    New(NewServer),
    /// The debug-only `PHOTON_DEV_*` sign-in, or a run whose storage could not be opened:
    /// nothing is persisted.
    Unsaved,
}

/// What a job reports back to the model. Runtime and pending-choice results are tagged with the
/// epoch they belong to (`photon::epoch`); removing a server, forgetting a sign-in locally, the
/// launch's sign-out sweep, the dev sign-in and the input wake-ups are not.
enum Event {
    /// A saved server's Keychain reads (`open_saved`).
    Opened {
        id: ServerId,
        device_key: Result<String, VaultError>,
        opening: Result<Opening, StorageError>,
    },
    /// The certificate review of a new address (or of a saved server's again).
    Reviewed(Result<CertificateReview, ReviewError>),
    /// The device key, read for a server the person has just decided to trust (`connect`).
    DeviceKey {
        url: String,
        trust: TrustPolicy,
        device_key: Result<String, VaultError>,
    },
    Restored(ServerId, Restored),
    SignedIn(Result<SignedIn, StorageError>),
    /// A sign-in sent through a runtime without storage has run, whatever its result (the
    /// player's published state says which).
    SignInEnded,
    SignedOut(Result<(), String>),
    Removed(ServerId, Result<(), String>),
    /// The launch finished these servers' sign-outs, which an earlier run had begun
    /// (`Storage::finish_sign_outs`).
    SignOutsFinished(Vec<ServerId>),
    /// Game input was just built for the current runtime.
    InputAttached,
    /// Time for the controller poll of this generation.
    PadTick(u64),
    /// The video surface's size has been quiet since this change (`Live::surface_settled`).
    SurfaceSettled(u64),
    /// Time for the UI's controller poll of this generation (no session on screen).
    UiPadTick(u64),
    /// Artwork is on its way: time to see whether any arrived (`model::art`).
    ArtWake,
    /// A failed artwork load's backoff has ended (`model::art`).
    ArtRetry,
    /// Focus may have rested on a game long enough to decode its stage art (`model::art`).
    StageRest,
    /// A microphone switch's time is up (`model::audio_ui`, `MIC_SWITCH_MS`): show core's state
    /// again if core never reached it, even on an idle HUD.
    MicSwitchDue,
    /// The worker answered a favourite toggle: what was asked, and what core's library says now
    /// (`None`: the app is gone from it).
    FavouriteAnswered {
        app_id: Uuid,
        seq: u64,
        wanted: bool,
        now: Option<bool>,
    },
    /// The worker answered a default-profile change: what was asked, and what core's preferences
    /// say now (`None`: the change failed).
    DefaultAnswered {
        seq: u64,
        wanted: Option<String>,
        now: Option<Option<String>>,
    },
    /// The worker answered a HUD presentation change: what was asked, and what core's
    /// preferences say now (`None`: the change failed).
    HudPrefsAnswered {
        seq: u64,
        wanted: hud::HudPrefs,
        now: Option<hud::HudPrefs>,
    },
    /// The worker answered a display change.
    HudDisplayAnswered {
        seq: u64,
        ok: bool,
    },
    /// The worker answered a swap: whether core took it, and its problem if not.
    HudSwapAnswered {
        seq: u64,
        accepted: bool,
        problem: Option<String>,
    },
    /// The worker answered an Account write (`model::account_ui`), stamped with the account
    /// epoch it was sent in: one from before a sign-out, a server change or a new sign-in is
    /// dropped unread.
    Account {
        epoch: u64,
        answer: account_ui::AccountAnswer,
    },
    /// The launcher files were written (`model::launcher_export`): the account epoch they were
    /// asked in, and what came of it.
    LaunchersExported {
        ask: u64,
        report: crate::launcher_files::Report,
    },
    /// The output devices, read off the UI thread (`model::audio_ui`).
    AudioDevices(Vec<audio::OutputDevice>),
    /// macOS answered the microphone prompt.
    MicAnswered(bool),
    #[cfg(debug_assertions)]
    DevLogin(Result<crate::dev_login::DevLogin, String>),
}

/// A saved server being opened whose stored pin or plain-HTTP acknowledgement was for another
/// address (`Opening::trust_for_another_address`): the certificate review or the LAN warning runs
/// again for its listed origin, as for a new server, and what the person accepts is stored for it
/// (`Storage::save_trust`).
struct Reopen {
    id: ServerId,
    origin: String,
    device_key: Option<String>,
    saved_elsewhere: bool,
}

/// Adding a server, before a runtime exists.
enum Setup {
    /// The address form: a refusal's plain sentence, and the raw error under its Details.
    Entry {
        error: Option<String>,
        detail: Option<String>,
        details_open: bool,
    },
    Checking {
        base: String,
    },
    /// Started for `request`, on a saved server other than the one used last: nothing opens until
    /// the person says which (`outside`).
    OtherServer {
        server: ServerId,
        request: crate::launch_link::LaunchRequest,
    },
    Review {
        review: Box<CertificateReview>,
    },
    LanWarning {
        input: String,
    },
}

impl Setup {
    /// The address form with `error` (a sentence of its own, nothing under Details).
    fn entry(error: Option<String>) -> Setup {
        Setup::Entry {
            error,
            detail: None,
            details_open: false,
        }
    }
}

/// The controller poll: running or not, and which run a tick belongs to. A tick from a run that
/// has since been stopped is ignored, as cancelling its task did.
#[derive(Default)]
struct PadPoll {
    running: bool,
    generation: u64,
}

/// What a shell is told with as the person signs out of a server: the server's address
/// (`AppModel::on_sign_out`).
type SignOutTold = Rc<dyn Fn(&str)>;

pub struct AppModel {
    host: Rc<dyn Host>,
    clock: Arc<dyn Clock>,
    runtimes: Rc<dyn RuntimeFactory>,
    reviewer: Arc<dyn Reviewer>,
    device: Rc<dyn Device>,
    lifecycle: Lifecycle,
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    dev_login: bool,
    /// The present-pacing overrides (#330).
    present: PresentPacing,
    live: Rc<Live>,
    setup: Setup,
    /// What is in the address and e-mail fields. The kit's inputs are controlled: each keystroke
    /// lands here and comes back as the field's value on the next render.
    fields: Fields,
    /// Wiped whenever it is replaced or dropped, and whenever its form ends
    /// (`end_sign_in_form`).
    password: Zeroizing<String>,
    /// A sign-in the form sent is out, from `sign_in` until its answer (an `Event::SignedIn`,
    /// or `Event::SignInEnded` from a runtime without storage) or until the form ends
    /// otherwise. No second one is sent meanwhile.
    attempt_out: bool,
    /// How often a form with a secure field ended (the sign-in form, Account's password
    /// form): the view closes the fields' own edits when it moves (`view::actions`).
    form_ends: u64,
    /// "Remember password on this Mac". Off by default, and again for every new sign-in screen.
    remember_password: bool,
    /// Focus to take on the next frame (start-up, a dialog opening, a screen changing).
    want_focus: Option<FocusTarget>,
    /// The strip's account menu is open (`model::frame`).
    account_menu: bool,
    /// Focus has been inside the open account menu (its avatar or items): leaving it closes it.
    account_menu_held: bool,
    /// The saved servers and the secrets, `None` if the store could not be opened (then nothing
    /// is kept, and the run behaves as before storage existed).
    storage: Option<Arc<AppStorage>>,
    current: Option<Current>,
    /// The saved-servers screen is showing (no runtime).
    showing_servers: bool,
    /// The server whose removal is being confirmed.
    confirm_remove: Option<ServerId>,
    /// A saved server whose trust is being reviewed again before it is opened.
    reopen: Option<Reopen>,
    /// A stored sign-in is being restored.
    restoring: bool,
    /// The live runtime was built with a device key.
    has_device_key: bool,
    /// This build can start a session (core's `can_start_sessions`, from the runtimes' engine and
    /// the device's decoders). Without it the library offers no Launch.
    can_play: bool,
    /// The automation driver's privacy mode: the screens draw the account, the e-mail and every
    /// server address masked (`present::mask_identity`), so a screenshot of a lab run shows none.
    mask_identity: bool,
    /// What the screens say about storage and sign-ins (`photon::notes`).
    notes: Notes,
    events: mpsc::Receiver<Tagged<Event>>,
    event_sender: mpsc::Sender<Tagged<Event>>,
    /// The live runtime's epoch: an event from any earlier runtime is dropped unread.
    epoch: Epoch,
    /// Vault changes that must not be lost to a runtime's shutdown or to quitting: forgetting a
    /// sign-in, removing a server. Quitting drains it.
    local: Arc<LocalJobs>,
    /// The display link and the rate it was started at, while a session is on screen.
    link: Option<(Box<dyn Any>, f32)>,
    /// The last snapshot revision this model acted on.
    seen_publishes: u64,
    /// The runtime's count of publishes that changed the state, as [`Self::tick`] last saw it: a
    /// heartbeat that changed nothing asks for no redraw (PF-1).
    seen_changes: u64,
    /// The wall clock (UNIX ms) at [`Self::tick`]'s last look: what moves with time alone off the
    /// session screen ("5 minutes ago", "Session live · 3 minutes") is redrawn when its own minute
    /// turns ([`Self::clock_turned`]). 0 before the first look.
    clock_seen_ms: i64,
    /// The view's wake-up, handed to every runtime this model installs ([`Runtime::set_wake`]).
    wake: Option<crate::wake::Wake>,
    /// Called as the person signs out, before anything is asked of the server
    /// ([`Self::on_sign_out`]).
    sign_out_told: Option<SignOutTold>,
    /// The account whose page played the session a reload rejoins
    /// (`AppModel::rejoin_only_as`).
    rejoin_account: Option<String>,
    /// The sign-in form after a sign-out is empty, where it otherwise offers the address that
    /// was signed in ([`Self::forget_email_at_sign_out`]).
    forgets_email: bool,
    /// How many times the model itself changed what it shows (an event acted on, the loader,
    /// the HUD or the capture followed, another runtime): half of [`Self::revision`].
    edits: u64,
    /// The signed-in edge of the live runtime's published state (core's `SignInEdge`).
    sign_in_edge: SignInEdge,
    /// An app to launch once the library has loaded (debug builds' `PHOTON_DEV_APP_ID`).
    pending_launch: Option<Uuid>,
    /// A launch asked for from outside the window (`model::outside`).
    outside: outside::Outside,
    pad_poll: PadPoll,
    /// The window is key (the platform says when it changes; assumed at start).
    window_key: bool,
    /// The signed-in frame's route and its back/forward history (`model::nav`).
    history: nav::History,
    /// Where the app was started at, until its first library is loaded (`model::address`).
    start_place: Option<address::Place>,
    /// A controller driving the UI while no session is on screen (`model::ui_input`).
    ui_pad: ui_input::UiPad,
    ui_pad_poll: frame::UiPadPoll,
    /// Focus moves and activations the controller asked for, for the view's next frame.
    ui_commands: Vec<UiCommand>,
    /// The controller moved focus last (the view shows the focus ring).
    pad_focus: bool,
    /// The frame was on screen at the last published state (`follow_frame`).
    frame_shown: bool,
    /// The route on screen when the frame last left the screen (a session), until it comes back.
    left_on: Option<nav::Route>,
    /// The platform's artwork setup, and the live runtime's cache (`model::art`).
    artwork: Option<Artwork>,
    art: art::ArtState,
    /// The library's art was queued for prefetch once it arrived, for the live runtime.
    art_prefetched: bool,
    /// The library's choices, the optimistic favourites, the palette and the heartbeat
    /// (`model::browse`).
    library: browse::LibraryUi,
    /// Home's refresh and the last highlights (`model::home`).
    home: home::HomeUi,
    /// The game page's refresh, its launch options panel and each route's focus (`model::game`).
    game: game::GameUi,
    /// The library page last built, and what it was built from (`present::library_screen`).
    library_cache: RefCell<Option<(present::LibraryKey, Arc<crate::screens::Library>)>>,
    /// Cached focus map for the current library/search screen (`AppModel::focus_map`).
    focus_map_cache: RefCell<crate::elements::FocusMapCache>,
    /// Cached grid layout for the current library/search page at a given width and fit.
    grid_layout_cache: RefCell<Option<GridLayoutCacheEntry>>,
    /// How many times `present::library_screen` rebuilt the library page (cache misses).
    library_builds: Cell<u64>,
    /// The launch loader, the failure card and the launch toast (`model::loading`).
    loading: loading::LoadingUi,
    /// Picks the getting-ready phrases (any value; fixed in tests).
    loader_seed: u64,
    /// The window is in full screen (the view says so each frame): the session's title bar hides.
    window_fullscreen: bool,
    /// Account > Stream quality's "Launch in full screen", kept on this Mac (U11).
    launch_fullscreen: bool,
    /// Account > Stream quality's "Use relays over TCP", kept on this device.
    tcp_relays: bool,
    /// What the launch did to the window's full screen (`model::window`).
    fullscreen_follow: window::FullscreenFollow,
    /// The press count (`Live::presses`) when a session left running was last rejoined with no
    /// press of the person's (a reload, a return): while no press has come since, the session on
    /// screen is that one, not a launch ([`AppModel::follow_fullscreen`], #189).
    rejoined_at_press: Option<u64>,
    /// The window's frame as last kept (this Mac's preferences), and what the next save writes.
    saved_window: Option<window::SavedWindow>,
    /// When input was last captured (model clock), and whether the release hint's time is up (it
    /// shows for `session_hud::RELEASE_HINT_MS` from then).
    capture_since: Option<(u64, bool)>,
    /// The view must ask for the launcher files' folder: the account epoch it was asked in.
    export_ask: Option<u64>,
    /// Text for the view to put on the clipboard (Copy details).
    clipboard: Option<String>,
    /// The in-stream HUD (`model::session_hud`).
    hud: session_hud::HudState,
    /// The session's lifecycle around the stream: rejoin, the end summary (`model::session_life`).
    life: lifecycle::Life,
    /// The Account page (`model::account_ui`).
    account: account::AccountUi,
    /// Where this Mac's preferences are kept (theme, the menus' A/B swap); `None`: memory only.
    /// Written on the storage thread ([`LocalJobs`]), never the UI thread's.
    prefs_store: Option<account_ui::PrefsSink>,
    /// The microphone and the sound output (`model::audio_ui`).
    audio: audio_ui::AudioUi,
    /// Couch mode for this run (`model::couch`), and whether Back at Home's root is asking to
    /// leave it.
    couch: couch::Couch,
    couch_prompt: bool,
    /// Couch mode's on-screen keyboard, while it is open on a field (`model::keyboard`).
    keyboard: Option<keyboard::Keyboard>,
    /// How many controller inputs the UI has acted on (and Couch mode changes): Couch mode
    /// hides the pointer again at each (`AppModel::pad_inputs`).
    pad_inputs: u64,
    audio_platform: Arc<dyn audio::Audio>,
    /// Artwork paints not yet read by the automation driver ([`AppModel::art_painted`]).
    #[cfg(feature = "automation")]
    art_paints: RefCell<Vec<ArtPaint>>,
    /// A driver reads `art_paints` ([`AppModel::watch_art_paints`]).
    #[cfg(feature = "automation")]
    art_watched: Cell<bool>,
}

/// Cached `(library, width_bits, fit, layout)` entry for `AppModel::grid_layout`.
type GridLayoutCacheEntry = (
    Arc<crate::screens::Library>,
    u32,
    grid::Fit,
    Arc<grid::Layout>,
);

/// What the view's launch and end-session actions hold: the runtime as it was when the frame was
/// rendered, as the actions always did (`retiring::Retiring` counts that reference).
pub struct RuntimeActions {
    /// Launch with no profile: the server starts its own pick (a tile's Play, Home's hero).
    pub launch: Rc<dyn Fn(Uuid)>,
    /// Launch with a choice (a game page's Play and the launch options' Play now). Answers
    /// whether the launch was dispatched (not refused by the guard or the build).
    pub launch_with: Rc<dyn Fn(Uuid, game::LaunchChoice) -> bool>,
    pub end_session: Rc<dyn Fn()>,
}

/// What quitting needs, held by the platform's quit hook apart from the model (which may be gone
/// by then): end the session, drain the storage thread.
pub struct QuitHandle {
    live: Rc<Live>,
    local: Arc<LocalJobs>,
    budget: QuitBudget,
}

impl QuitHandle {
    /// End the session before the process goes. The one place the UI thread waits on workers,
    /// for a sign-out or removal still queued and for the sessions to end on the host, each
    /// within its own part of the platform's budget and in its order (`local_jobs::wind_down`):
    /// on macOS 5 s storage then 12 s sessions, 17 s at worst; on iOS and tvOS 2 s sessions then
    /// 1 s storage, 3 s at worst.
    pub fn quit(&self) {
        self.live.retire_runtime();
        let retiring = self.live.retiring.borrow();
        let quit = local_jobs::wind_down(
            &self.local,
            retiring.iter().map(|retiring| retiring.runtime()),
            self.budget,
        );
        if !quit.storage_drained {
            crate::log_line!("photon: a storage change was still running at quit");
        }
        if quit.sessions_left > 0 {
            crate::log_line!(
                "photon: {} player thread(s) were still busy after {}s; a session may still be \
                 running on the host",
                quit.sessions_left,
                self.budget.sessions.as_secs()
            );
        }
    }
}

/// Android's `onDestroy` waits for a quit, and part of the time may be spent already
/// (`platform::android::Foreground::before_quit`).
#[cfg(any(photon_android, test))]
impl QuitHandle {
    /// [`Self::quit`], within `budget` in place of the platform's own.
    pub fn quit_within(&self, budget: QuitBudget) {
        QuitHandle {
            live: Rc::clone(&self.live),
            local: Arc::clone(&self.local),
            budget,
        }
        .quit();
    }
}

/// What leaving the foreground left running, to be waited for off the UI thread
/// ([`Backgrounding::wait`]) inside the platform's background task: the release of the session
/// that was on screen, and the storage queue. Every receiver here is `Send`; nothing in it touches
/// the model.
#[must_use = "the platform waits for it inside its background task"]
pub struct Backgrounding {
    /// Hears once, from the worker, what the host is left holding after core's release ran to
    /// the end (or its budget); `None` when nothing could be on the host (not signed in).
    session: Option<mpsc::Receiver<SessionRelease>>,
    /// The session on screen was left running on the host for a return within the grace
    /// (`AppModel::entered_background`): nothing was released, by design. Hears once, from the
    /// worker, that core's `Detach` queued before it has run (media and input torn down here);
    /// `None` when nothing was left running.
    detached: Option<mpsc::Receiver<()>>,
    /// When the session's budget ends: the worker's release and this wait share it.
    session_deadline: Instant,
    /// Hears once every storage change queued before leaving has run; `None` when nothing can be
    /// queued (no storage thread).
    storage: Option<mpsc::Receiver<()>>,
    budget: BackgroundBudget,
}

/// What became of the session when the app left the foreground: what the host is left holding,
/// as far as the app could tell within the budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Release {
    /// There was no session, and no launch left a session behind: nothing was held.
    NoSession,
    /// The session playing was left running on the host, this device detached from it, so a
    /// return within the server's grace picks it back up ([`lifecycle::REJOIN_GRACE_MS`]).
    LeftRunning,
    /// The host holds nothing: the server confirmed the release, or no longer knew the session.
    Released,
    /// Core stopped trying (its release attempts are spent, or the server's version gate refuses
    /// the call). The host may still hold the session until the server reaps it.
    Unconfirmed,
    /// The budget ran out first: the worker was still waiting on the server (a launch, a release
    /// that kept failing). The host may still hold the session; the app is suspended next.
    NotReleased,
}

/// What [`Backgrounding::wait`] saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backgrounded {
    pub session: Release,
    pub storage_written: bool,
}

impl Backgrounding {
    /// Wait, bounded by the platform's budget, for the session's release (or, for a session left
    /// running, for the worker to have run its `Detach`) and then for the storage queue: at most
    /// `budget.session + budget.storage`, nothing when nothing is pending. Blocks:
    /// call it off the UI thread. A release that is not done is reported as not done
    /// ([`Release::NotReleased`], [`Release::Unconfirmed`]) and logged, in release builds too; a
    /// clean outcome is logged in debug builds.
    pub fn wait(self) -> Backgrounded {
        let session = match self.session {
            None => match self.detached {
                Some(detached) => {
                    // The background task must outlast the teardown: the app is suspended once
                    // it ends, possibly mid-way through shutting the pipeline (and its audio
                    // sink) down. Bounded by the session's budget like a release.
                    let left = self
                        .session_deadline
                        .saturating_duration_since(Instant::now());
                    if quasar_client_core::thread::recv_timeout(&detached, left).is_err() {
                        crate::log_line!(
                            "photon: the detach had not run on the worker within the budget"
                        );
                    }
                    Release::LeftRunning
                }
                None => Release::NoSession,
            },
            Some(released) => {
                let left = self
                    .session_deadline
                    .saturating_duration_since(Instant::now());
                match quasar_client_core::thread::recv_timeout(&released, left) {
                    Ok(SessionRelease {
                        had_session: false,
                        hold: HostHold::Free,
                    }) => Release::NoSession,
                    Ok(SessionRelease {
                        hold: HostHold::Free,
                        ..
                    }) => Release::Released,
                    Ok(SessionRelease {
                        hold: HostHold::Unconfirmed,
                        ..
                    }) => Release::Unconfirmed,
                    Ok(SessionRelease {
                        hold: HostHold::Held,
                        ..
                    })
                    | Err(_) => Release::NotReleased,
                }
            }
        };
        let storage_written = self.storage.is_some_and(|written| {
            quasar_client_core::thread::recv_timeout(&written, self.budget.storage).is_ok()
        });
        let outcome = Backgrounded {
            session,
            storage_written,
        };
        let session_clean = matches!(
            session,
            Release::NoSession | Release::Released | Release::LeftRunning
        );
        if cfg!(debug_assertions) || !session_clean || !storage_written {
            crate::log_line!(
                "photon: left the foreground: {}; storage changes {}",
                match outcome.session {
                    Release::NoSession => "no session was held on the host",
                    Release::LeftRunning => "the session was left running for a return",
                    Release::Released => "the session was released",
                    Release::Unconfirmed => {
                        "core gave up releasing the session; the host may still hold it"
                    }
                    Release::NotReleased => {
                        "the session was not released within the budget; the host may still hold it"
                    }
                },
                if outcome.storage_written {
                    "all written"
                } else {
                    "still running"
                }
            );
        }
        outcome
    }
}

impl AppModel {
    /// Build the model over `platform` and the storage it opened, and start: the debug sign-in
    /// when configured, else the server used last, else the saved servers, else adding one.
    pub fn new(platform: Platform, storage: Result<AppStorage, StoreError>) -> Self {
        Self::new_launching(platform, storage, None)
    }

    /// [`Self::new`], started for `request` (the command line's, or the link that started the
    /// app). When it names a saved server other than the one used last, the person is asked first.
    pub fn new_launching(
        platform: Platform,
        storage: Result<AppStorage, StoreError>,
        request: Option<crate::launch_link::LaunchRequest>,
    ) -> Self {
        platform.video.set_visible(false);
        let storage = match storage {
            Ok(storage) => {
                if let Some(problem) = storage.load_problem() {
                    crate::log_line!("photon: {problem}");
                }
                for server in storage.set_aside() {
                    crate::log_line!(
                        "photon: saved server {} ({}) is set aside: another entry has its address",
                        server.name,
                        server.url
                    );
                }
                Some(Arc::new(storage))
            }
            Err(error) => {
                crate::log_line!("photon: {error}; nothing will be saved this run");
                None
            }
        };
        let (event_sender, events) = mpsc::channel();
        let local = Arc::new(LocalJobs::start());
        // A sign-out an earlier run began but could not finish (it was cut short, or the
        // Keychain refused a delete): finished now, off the UI thread, where the Keychain holds
        // the sign-out's record (never on the list's word alone), and the person is told.
        if let Some(storage) = storage.clone() {
            let sender = event_sender.clone();
            let finished = local.run(move || {
                let report = storage.finish_sign_outs();
                if let Some(error) = &report.error {
                    crate::log_line!("photon: an earlier sign-out could not be finished: {error}");
                }
                if !report.finished.is_empty() {
                    let _ = sender.send(Tagged::Local(Event::SignOutsFinished(report.finished)));
                }
            });
            if let Err(refused) = finished {
                crate::log_line!("photon: an earlier sign-out was not finished: {refused}");
            }
        }

        // Game input can be built inside a layout, where the model is out of reach: it says so
        // through the channel, and the controller poll starts on the next drain.
        let attached: Rc<dyn Fn()> = {
            let host = Rc::clone(&platform.host);
            let sender = event_sender.clone();
            Rc::new(move || {
                let sender = sender.clone();
                host.after(
                    Duration::ZERO,
                    Box::new(move || {
                        let _ = sender.send(Tagged::Local(Event::InputAttached));
                    }),
                );
            })
        };
        platform.input.on_attached(attached);

        let settle_after: Box<dyn Fn(u64)> = {
            let host = Rc::clone(&platform.host);
            let sender = event_sender.clone();
            Box::new(move |change| {
                let sender = sender.clone();
                host.after(
                    SURFACE_SETTLE,
                    Box::new(move || {
                        let _ = sender.send(Tagged::Local(Event::SurfaceSettled(change)));
                    }),
                );
            })
        };

        let form = platform.device.form();
        let can_play = quasar_client_core::player::can_start_sessions(
            platform.runtimes.media_engine(),
            platform.device.decoders().known_codecs(),
        );
        let live = Rc::new(Live {
            video: platform.video,
            input: platform.input,
            runtime: RefCell::new(None),
            attached: Cell::new(false),
            surface_generation: Cell::new(0),
            pending_surface: Cell::new(None),
            applied_surface: Cell::new(None),
            settling: Cell::new(false),
            surface_changes: Cell::new(0),
            settle_after,
            playing: Cell::new(false),
            presentation: Cell::new(quasar_client_core::player::PresentationContext::default()),
            bench: RefCell::new(None),
            on_screen: Cell::new(None),
            pacing: RefCell::new(PacingArm::default()),
            shelf_fit: RefCell::new(Vec::new()),
            retiring: RefCell::new(Vec::new()),
            launched: Cell::new(false),
            presses: Cell::new(0),
            launch_held: Cell::new(false),
            audio_hold: Cell::new(None),
            runtime_id: Cell::new(0),
            launching: Cell::new(None),
            pending: RefCell::new(Default::default()),
            room: RefCell::new(room::RoomMotion::default()),
            room_frame: Cell::new(room::RoomFrame::STILL),
            room_session: Cell::new(None),
            reduce_motion: Cell::new(false),
            stream: Cell::new(None),
            placed: Cell::new(None),
            hud_rect: Cell::new(None),
            viewport: Cell::new(None),
            backing_scale: Cell::new(0.0),
            overlay_safe: Cell::new(room::Insets::ZERO),
            touch: RefCell::new(touch_ui::TouchLive::default()),
        });
        let loader_seed = u64::try_from(platform.clock.unix_ms()).unwrap_or(0);
        let mut model = AppModel {
            host: platform.host,
            clock: platform.clock,
            runtimes: platform.runtimes,
            reviewer: platform.reviewer,
            device: platform.device,
            lifecycle: platform.lifecycle,
            dev_login: platform.dev_login,
            present: platform.present,
            live,
            setup: Setup::entry(None),
            fields: Fields::default(),
            password: Zeroizing::new(String::new()),
            attempt_out: false,
            form_ends: 0,
            remember_password: false,
            want_focus: Some(FocusTarget::Address),
            account_menu: false,
            account_menu_held: false,
            storage,
            current: None,
            showing_servers: false,
            confirm_remove: None,
            reopen: None,
            restoring: false,
            has_device_key: false,
            can_play,
            mask_identity: false,
            notes: Notes::for_device(form),
            events,
            event_sender,
            epoch: Epoch::default(),
            local,
            link: None,
            seen_publishes: 0,
            seen_changes: 0,
            clock_seen_ms: 0,
            wake: None,
            sign_out_told: None,
            rejoin_account: None,
            forgets_email: false,
            edits: 0,
            sign_in_edge: SignInEdge::default(),
            pending_launch: None,
            outside: outside::Outside::default(),
            pad_poll: PadPoll::default(),
            window_key: true,
            history: nav::History::new(START_ROUTE),
            start_place: None,
            ui_pad: ui_input::UiPad::new(),
            ui_pad_poll: frame::UiPadPoll::default(),
            ui_commands: Vec::new(),
            pad_focus: false,
            frame_shown: false,
            left_on: None,
            artwork: platform.artwork,
            art: art::ArtState::default(),
            art_prefetched: false,
            library: browse::LibraryUi::default(),
            home: home::HomeUi::default(),
            game: game::GameUi::default(),
            library_cache: RefCell::new(None),
            focus_map_cache: RefCell::new(crate::elements::FocusMapCache::default()),
            grid_layout_cache: RefCell::new(None),
            library_builds: Cell::new(0),
            loading: loading::LoadingUi::default(),
            loader_seed,
            window_fullscreen: false,
            launch_fullscreen: true,
            tcp_relays: true,
            fullscreen_follow: window::FullscreenFollow::default(),
            rejoined_at_press: None,
            saved_window: None,
            capture_since: None,
            export_ask: None,
            clipboard: None,
            hud: session_hud::HudState::default(),
            life: lifecycle::Life::default(),
            account: account::AccountUi::default(),
            prefs_store: None,
            audio: audio_ui::AudioUi::default(),
            couch: couch::Couch::default(),
            couch_prompt: false,
            keyboard: None,
            pad_inputs: 0,
            audio_platform: platform.audio,
            #[cfg(feature = "automation")]
            art_paints: RefCell::new(Vec::new()),
            #[cfg(feature = "automation")]
            art_watched: Cell::new(false),
        };
        let mut request = request;
        if !model.start_dev_login() {
            let other = request.and_then(|asked| Some((model.other_server(asked)?, asked)));
            if let Some((server, asked)) = other {
                model.ask_which_server(server, asked);
                request = None;
            } else {
                model.start_from_storage();
            }
        }
        // An unreadable list was set aside (or left alone): say so once, on the first screen.
        let problem = model
            .storage
            .as_ref()
            .and_then(|storage| storage.load_problem().map(str::to_owned));
        if let Some(problem) = problem {
            if model.showing_servers {
                model.notes.say(problem);
            } else if matches!(model.setup, Setup::Entry { .. }) {
                model.setup = Setup::entry(Some(problem));
            }
        }
        if let Some(request) = request {
            model.request_launch(request);
        }
        model
    }

    /// What the platform's quit hook holds.
    pub fn quit_handle(&self) -> QuitHandle {
        QuitHandle {
            live: Rc::clone(&self.live),
            local: Arc::clone(&self.local),
            budget: self.lifecycle.quit,
        }
    }

    /// The session view's layout callback: where the video region landed this frame. Holds the
    /// model's shared state, not the model, so a layout can call it.
    pub fn video_hook(&self) -> Rc<dyn Fn(Rect, f64)> {
        let live = Rc::clone(&self.live);
        Rc::new(move |rect, scale| live.place_video(rect, scale))
    }

    /// The HUD's layout callback: where the HUD landed this frame (window points), `None` when it
    /// is not drawn. For the automation driver and the pad's room round the resting pill; true
    /// when the view should draw again for it.
    pub fn hud_hook(&self) -> Rc<dyn Fn(Option<Rect>) -> bool> {
        let live = Rc::clone(&self.live);
        Rc::new(move |rect| {
            live.hud_rect.set(rect);
            // The resting pill laid out where the pad does not keep clear of it: draw again now, so
            // the pad moves this frame rather than a control sitting under it until the next.
            rect.is_some_and(|rect| live.pill_laid_out(rect))
        })
    }

    /// The shelf's layout callback: how deep the open shelf's content (`key`) was laid out this
    /// frame, in points. True when that changes the depth the picture makes room for, so the view
    /// draws again (council round 2: the shelf fits its content, at most `hud-room-max`).
    pub fn shelf_hook(&self) -> Rc<dyn Fn(hud::ShelfKey, f64) -> bool> {
        let live = Rc::clone(&self.live);
        Rc::new(move |key, depth| {
            let mut fits = live.shelf_fit.borrow_mut();
            match fits.iter_mut().find(|(known, _)| *known == key) {
                Some((_, known)) if (*known - depth).abs() < SHELF_FIT_SLACK => false,
                Some((_, known)) => {
                    *known = depth;
                    true
                }
                None => {
                    fits.push((key, depth));
                    true
                }
            }
        })
    }

    /// The open shelf's content depth as last laid out, when it has been.
    pub(super) fn shelf_fit(&self, key: hud::ShelfKey) -> Option<f64> {
        self.live
            .shelf_fit
            .borrow()
            .iter()
            .find(|(known, _)| *known == key)
            .map(|(_, depth)| *depth)
    }

    /// Where the video and the HUD were laid out in the last frame.
    pub fn video_placed(&self) -> Option<Placed> {
        self.live.placed.get()
    }

    /// The box the platform's layer holds the picture in now (`VideoSurface::applied_picture`).
    pub fn applied_picture(&self) -> Option<Rect> {
        self.live.video.applied_picture()
    }

    pub fn hud_rect(&self) -> Option<Rect> {
        self.live.hud_rect.get()
    }

    /// macOS asks to reduce motion (the room's changes are instant).
    pub fn reduces_motion(&self) -> bool {
        self.live.reduce_motion.get()
    }

    /// How many of the picture's room motions have started (`RoomMotion::motions`).
    pub fn room_motions(&self) -> u64 {
        self.live.room.borrow().motions()
    }

    /// The room's motion as the last frame drew it (`model::room`).
    pub fn room_frame(&self) -> room::RoomFrame {
        self.live.room_frame.get()
    }

    /// macOS asks to reduce motion: the picture makes room at once.
    pub fn set_reduce_motion(&self, on: bool) {
        self.live.reduce_motion.set(on);
    }

    /// The frame of the room's motion toward `target` now, for `session` (and keep it for the
    /// video's layout). `None` (no HUD at its dock: the loader, the swap's scene, any screen but a
    /// session's) jumps back to a whole picture with no motion; another session than the motion's
    /// starts from a whole picture, never from the last one's insets.
    pub(super) fn room_toward(
        &self,
        target: Option<room::Insets>,
        session: Option<Uuid>,
    ) -> room::RoomFrame {
        let now = self.now_ms();
        let mut motion = self.live.room.borrow_mut();
        if self.live.room_session.replace(session) != session {
            motion.settle(room::Insets::ZERO);
        }
        let frame = match target {
            Some(target) => {
                motion.retarget(target, now, self.live.reduce_motion.get());
                motion.frame(now)
            }
            None => {
                motion.settle(room::Insets::ZERO);
                room::RoomFrame::STILL
            }
        };
        self.live.room_frame.set(frame);
        frame
    }

    /// The video region the last frame laid out, for the HUD's share of it (`room::hud_depth`);
    /// before one was laid out (a session's first frame), the window's content.
    pub(super) fn last_region(&self) -> Option<Rect> {
        self.live
            .placed
            .get()
            .map(|placed| placed.region)
            .or_else(|| {
                self.live.viewport.get().map(|(width, height)| Rect {
                    x: 0.0,
                    y: 0.0,
                    width,
                    height,
                })
            })
    }

    /// The window's content size this frame (points), from the view.
    pub fn set_viewport(&self, width: f64, height: f64) {
        self.live.viewport.set(Some((width, height)));
    }

    /// The window's backing scale, so the HUD's room is a whole number of device pixels.
    pub fn set_backing_scale(&self, scale: f64) {
        self.live.backing_scale.set(scale);
    }

    pub(super) fn backing_scale(&self) -> Option<f64> {
        Some(self.live.backing_scale.get()).filter(|scale| *scale > 0.0)
    }

    /// Where the session's overlays are laid this frame: how far in from each edge of the video
    /// region (window points, `screens::overlay_safe`), from the view. Nothing in a desktop
    /// window, where the view never sets it.
    pub fn set_overlay_safe(&self, safe: room::Insets) {
        self.live.overlay_safe.set(safe);
    }

    /// Window points per token point for the frame being built: the layout scale the views draw
    /// through (`design::applied_layout_scale` for the layout form in the window); 1 until the
    /// window's size is known.
    pub(super) fn layout_scale(&self) -> f64 {
        self.live.viewport.get().map_or(1.0, |(width, height)| {
            let scale = crate::design::applied_layout_scale(
                self.layout_form(),
                width as f32,
                height as f32,
            );
            if scale.is_finite() && scale > 0.0 {
                f64::from(scale)
            } else {
                1.0
            }
        })
    }

    /// Where the HUD is drawn this frame (`room::HudPlace`): at the layout scale, in the box the
    /// overlays keep to; in the split layout, inside the stream's half (already in the safe
    /// area), with no inset of its own.
    pub(super) fn hud_place(&self, split: bool) -> room::HudPlace {
        room::HudPlace {
            scale: self.layout_scale(),
            safe: if split {
                room::Insets::ZERO
            } else {
                self.live.overlay_safe.get()
            },
        }
    }

    /// A primary click on the picture: capture input. Not on a phone or a tablet, where touch is
    /// the game's through the touch layer (`model::touch_ui`) and closing the HUD captures again
    /// (`hud_open`): a tap that reaches the picture there is one the touch layer left to the UI.
    pub fn engage_hook(&self) -> Rc<dyn Fn()> {
        let live = Rc::clone(&self.live);
        let touch = touch::touch_form(self.form());
        Rc::new(move || {
            if !touch {
                live.input.engage();
            }
        })
    }

    /// Launch and end-session over the live runtime, or `None` without one. On a build that
    /// cannot start a session the library offers no Launch, and the action does nothing either.
    /// Why a launch would be refused now (`None`: it may go). The launch action refuses it the
    /// same way; this lets an element's press say so.
    pub fn launch_refused(&self) -> Option<&'static str> {
        let runtime = self.runtime()?;
        // A cancelled session still ending does not refuse Play: the press waits for it.
        launch_refusal(&self.live, runtime.as_ref()).filter(|refused| {
            !(*refused == SESSION_ON_SCREEN && self.live.pending.borrow().is_winding_down())
        })
    }

    pub fn runtime_actions(&self) -> Option<RuntimeActions> {
        let runtime = self.runtime()?;
        let launch_runtime = Rc::clone(&runtime);
        let launch_live = Rc::clone(&self.live);
        let can_play = self.can_play;
        // Every launch negotiates a microphone when this Mac can capture, as the web client
        // does; the session starts with it off (U12).
        let microphone = self.audio_platform.can_capture();
        let launch_with: Rc<dyn Fn(Uuid, game::LaunchChoice) -> bool> =
            Rc::new(move |id, choice| {
                if !can_play {
                    return false;
                }
                let refused = launch_refusal(&launch_live, launch_runtime.as_ref());
                // A cancelled launch or session still ending, on screen or not yet published: the
                // press waits until it has gone, so nothing of it is taken for this one's.
                if refused.is_none_or(|refused| refused == SESSION_ON_SCREEN)
                    && launch_live
                        .pending
                        .borrow_mut()
                        .queue_if_winding_down(id, choice.clone())
                {
                    launch_live.launched.set(true);
                    launch_live.presses.set(launch_live.presses.get() + 1);
                    return true;
                }
                if let Some(refused) = refused {
                    crate::log_line!("photon: app {id} not launched: {refused}");
                    return false;
                }
                launch_live.launched.set(true);
                launch_live.presses.set(launch_live.presses.get() + 1);
                launch_live.launch_held.set(true);
                // Nothing the app plays under the loader is heard (the web client's holdAudio).
                launch_live.hold_stream_audio(&launch_runtime, true);
                let snapshot = launch_runtime.snapshot();
                let sent_before = starts_before(launch_runtime.as_ref(), &snapshot);
                launch_live.launch_sent(sent_before);
                let action = launch_live.pending.borrow_mut().press_launch(
                    id,
                    choice,
                    microphone,
                    sent_before,
                    &snapshot.state,
                );
                launch_runtime.dispatch(action);
                true
            });
        let server_default = Rc::clone(&launch_with);
        Some(RuntimeActions {
            launch: Rc::new(move |id| {
                server_default(id, game::LaunchChoice::ServerDefault);
            }),
            launch_with,
            end_session: Rc::new(move || runtime.dispatch(PlayerAction::Stop)),
        })
    }

    /// The focus the view should take on the next frame, once.
    pub fn take_focus(&mut self) -> Option<FocusTarget> {
        self.want_focus.take().or_else(|| self.home_play_focus())
    }

    /// The app left the foreground on a platform that suspends it there (iOS and tvOS: the scene
    /// entered the background, and suspension follows within seconds).
    ///
    /// A session past its first frame (playing, rejoining, swapping) is kept on the host: core's
    /// `Detach` tears down media and input here and sends no `DELETE`, and the model remembers the
    /// session, so a return within the server's grace ([`lifecycle::REJOIN_GRACE_MS`]) resumes it
    /// (`AppModel::entering_foreground`, then core's `RejoinTo` on the next refresh, from an
    /// active scene), and a later one shows the could-not-rejoin card (spec P06-046: keep the
    /// server session, drop media, re-attach on return inside the grace).
    ///
    /// Anything else that could be on the host is ended by core's rule
    /// (`PlayerState::leaving_foreground`: stop, whatever the snapshot shows, since a launch is
    /// published only when it returns), carried out by core's `Player::release_within`: a launch
    /// in flight is cancelled from here, and the worker then ends and releases the session,
    /// re-sending a release that fails, until the host holds nothing or the platform's session
    /// budget is spent. A launch cannot be picked back up: it has no session id to reattach to
    /// until it returns.
    ///
    /// Returns at once, never waiting on a worker: what the app must still see done before it is
    /// suspended (the host's session free, a sign-out or removal still queued reaching the
    /// Keychain, so an app killed while suspended does not sign back in at next launch) is in the
    /// [`Backgrounding`], which the platform waits for off the UI thread inside its background
    /// task.
    pub fn entered_background(&mut self) -> Backgrounding {
        let session_deadline = Instant::now() + self.lifecycle.background.session;
        self.audio.off_screen = true;
        // A launch that waits would be sent from behind, by the refresh that finds nothing in its way:
        // a Play for the ended session to go, a link's for its library. Each ends here, as a
        // launch that went out does below.
        self.drop_held_launch("the app was left");
        let waiting = self.live.pending.borrow_mut().cancel_queued();
        if waiting.is_some() {
            self.forget_pressed();
            self.edits += 1;
        }
        let mut session = None;
        let mut detached = None;
        if let Some(runtime) = self.runtime() {
            let state = runtime.snapshot().state;
            if let Some((session_id, app_id)) = lifecycle::kept_through_background(&state) {
                runtime.dispatch(PlayerAction::Detach);
                // Queued behind the `Detach`, so it runs once the teardown has.
                let (detached_tx, detached_rx) = mpsc::channel();
                runtime.with_player(Box::new(move |_| {
                    let _ = detached_tx.send(());
                }));
                self.leave_running(session_id, app_id);
                detached = Some(detached_rx);
            } else if let Some(PlayerAction::Stop) = state.leaving_foreground() {
                // The worker may be blocked in a launch right now, and a `Stop` queued behind it
                // would wait for the server. The cancel is what reaches it: the launch abandons
                // what the server created as soon as its call returns.
                runtime.cancel_launch();
                let (released_tx, released) = mpsc::channel();
                runtime.with_player(Box::new(move |player| {
                    let left = session_deadline.saturating_duration_since(Instant::now());
                    let _ = released_tx.send(player.release_session(left));
                }));
                session = Some(released);
            }
        }
        Backgrounding {
            session,
            detached,
            session_deadline,
            storage: self.local.mark(),
            budget: self.lifecycle.background,
        }
    }

    /// The window became key, or stopped being key: game input follows, and the controller poll
    /// may start.
    pub fn window_key_changed(&mut self, key: bool) {
        self.window_key = key;
        if !key {
            self.resigned_active();
        }
        self.live.input.set_window_key(key);
        self.ensure_gamepad_poll();
        self.ensure_ui_pad_poll();
    }

    /// At launch: the server used last, signed in from what is stored; else the list; else add.
    fn start_from_storage(&mut self) {
        let Some(storage) = self.storage.clone() else {
            return;
        };
        if let Some(server) = storage.last_used() {
            self.open_saved(server.id);
        } else if !storage.servers().is_empty() {
            self.showing_servers = true;
        }
    }

    /// Whether the saved-servers screen has anything to show: a saved server, or an entry set
    /// aside that the person may remove.
    fn has_servers(&self) -> bool {
        self.storage
            .as_ref()
            .is_some_and(|storage| !storage.servers().is_empty() || !storage.set_aside().is_empty())
    }

    fn saved_servers(&self) -> Vec<quasar_client_core::storage::SavedServer> {
        self.storage
            .as_ref()
            .map(|storage| storage.servers())
            .unwrap_or_default()
    }

    /// The device key read on the storage side, as the runtime takes it. `None` when the
    /// Keychain could not provide one: the server then sees no device key, rather than a second,
    /// invented one. Core keeps no sign-in made without one, and says so with
    /// `Warning::NoDeviceKey` when such a sign-in happens; that is when the person is told.
    fn accept_device_key(key: Result<String, VaultError>) -> Option<String> {
        match key {
            Ok(key) => Some(key),
            Err(error) => {
                crate::log_line!("photon: no device key for this server: {error}");
                None
            }
        }
    }

    pub fn dismiss_not_remembered(&mut self) {
        self.notes.dismiss_not_remembered();
    }

    /// Leave the current screen for "Checking the server" while Keychain reads run off the UI
    /// thread. Any runtime is retired, and anything still pending from an earlier choice is
    /// superseded (the epoch advances).
    fn begin_pending(&mut self, base: &str) {
        self.drop_runtime();
        self.current = None;
        self.reopen = None;
        self.outside.opening = None;
        self.showing_servers = false;
        self.restoring = false;
        self.notes.clear_notice();
        self.setup = Setup::Checking {
            base: base.to_owned(),
        };
    }

    /// Run `job` off the UI thread and report its event tagged with `epoch`.
    fn in_background(&self, epoch: u64, job: impl FnOnce() -> Event + Send + 'static) {
        let sender = self.event_sender.clone();
        self.host.background(Box::new(move || {
            let event = job();
            let _ = sender.send(Tagged::Runtime { epoch, event });
        }));
    }

    /// Open a saved server. The Keychain reads (the device key, and the trust stored for the
    /// server's origin, `Storage::opening`) run off the UI thread; the runtime is built when they
    /// are back, unless something else was chosen meanwhile, and its sign-in is then restored on
    /// the worker (`Storage::restore`).
    fn open_saved(&mut self, id: ServerId) {
        let Some(storage) = self.storage.clone() else {
            return;
        };
        let Some(server) = storage.server(id) else {
            return;
        };
        self.begin_pending(&server.url);
        self.outside.opening = Some(id);
        self.fields.add_flow_left();
        let epoch = self.epoch.current();
        self.in_background(epoch, move || Event::Opened {
            id,
            device_key: storage.device_key(),
            opening: storage.opening(id),
        });
    }

    fn finish_open(
        &mut self,
        id: ServerId,
        device_key: Result<String, VaultError>,
        opening: Result<Opening, StorageError>,
    ) {
        let device_key = Self::accept_device_key(device_key);
        self.setup = Setup::entry(None);
        // The entry, its origin, and the trust stored for exactly that origin: a pin or an
        // acknowledgement stored for another origin is never applied.
        let opening = match opening {
            Ok(opening) => opening,
            Err(error) => {
                let name = self
                    .storage
                    .as_ref()
                    .and_then(|storage| storage.server(id))
                    .map_or_else(|| "The server".to_owned(), |server| server.name);
                self.showing_servers = true;
                self.notes
                    .say_about(id, format!("{name} could not be opened: {error}"));
                return;
            }
        };
        let saved_elsewhere = opening.warnings.contains(&Warning::SavedForAnotherAddress);
        if opening.trust_for_another_address {
            // The pin or acknowledgement stored for this server is for another address and is
            // not applied: the person decides again, as for a new server.
            self.reopen = Some(Reopen {
                id,
                origin: opening.origin.clone(),
                device_key,
                saved_elsewhere,
            });
            match add_server::reopen_step(&opening.origin) {
                ReopenStep::LanWarning => {
                    self.setup = Setup::LanWarning {
                        input: opening.origin,
                    };
                }
                ReopenStep::Review => self.review(opening.origin),
            }
            return;
        }
        self.open_runtime(
            id,
            &opening.origin,
            opening.trust.trust_policy(),
            None,
            device_key,
            saved_elsewhere,
        );
    }

    /// Build the runtime for a saved server and restore its sign-in on the worker. `accepted` is
    /// trust the person has just accepted again (`Reopen`), stored for the server's origin before
    /// the restore.
    fn open_runtime(
        &mut self,
        id: ServerId,
        origin: &str,
        trust: TrustPolicy,
        accepted: Option<StoredTrust>,
        device_key: Option<String>,
        saved_elsewhere: bool,
    ) {
        let Some(storage) = self.storage.clone() else {
            return;
        };
        let has_device_key = device_key.is_some();
        match self.open_for(origin, trust, device_key) {
            Ok(runtime) => {
                crate::log_line!("photon: opening saved server {}", runtime.base_url());
                self.install(runtime);
                self.has_device_key = has_device_key;
                self.notes.opened(saved_elsewhere);
                let origin = origin.to_owned();
                let clock = Arc::clone(&self.clock);
                self.on_worker(move |player| {
                    if let Some(accepted) = accepted {
                        if let Err(error) =
                            storage.save_trust(id, &origin, &accepted, clock.unix_ms())
                        {
                            crate::log_line!(
                                "photon: the trust accepted again was not saved: {error}"
                            );
                        }
                    }
                    Event::Restored(id, storage.restore(id, &mut Port(player), clock.unix_ms()))
                });
                self.current = Some(Current::Saved(id));
                self.showing_servers = false;
                self.restoring = true;
                self.want_focus = Some(FocusTarget::Email);
            }
            Err(error) => {
                self.showing_servers = true;
                self.notes.say_about(id, error);
            }
        }
    }

    /// Run `job` on the live runtime's worker, in order with its other actions, and report its
    /// event tagged with this runtime's epoch.
    fn on_worker(&self, job: impl FnOnce(&mut dyn WorkerPlayer) -> Event + Send + 'static) {
        let Some(runtime) = self.runtime() else {
            return;
        };
        let sender = self.event_sender.clone();
        let epoch = self.epoch.current();
        runtime.with_player(Box::new(move |player| {
            let event = job(player);
            let _ = sender.send(Tagged::Runtime { epoch, event });
        }));
    }

    /// Act on every event that has arrived. An event from a runtime (or a pending choice) that is
    /// no longer the live one is dropped: its server is not the one on screen. The platform calls
    /// this whenever its host has run a job; [`AppModel::tick`] calls it too. Returns whether any
    /// event was acted on (the view redraws then).
    pub fn drain(&mut self) -> bool {
        let mut acted = false;
        while let Ok(tagged) = self.events.try_recv() {
            let Some(event) = self.epoch.admit(tagged) else {
                continue;
            };
            acted |= self.handle(event);
        }
        if acted {
            self.edits += 1;
        }
        self.hold_form_rule();
        acted
    }

    /// Act on one event; whether the screen may have changed (the controller poll and the input
    /// wake-up change nothing on it).
    fn handle(&mut self, event: Event) -> bool {
        // A sign-in the form sent has its answer, whichever it is: the form ends.
        if matches!(event, Event::SignedIn(_) | Event::SignInEnded) {
            self.end_sign_in_form();
        }
        match event {
            Event::InputAttached => {
                self.ensure_gamepad_poll();
                return false;
            }
            Event::PadTick(generation) => {
                self.poll_gamepads(generation);
                return false;
            }
            Event::SurfaceSettled(change) => {
                self.live.surface_settled(change);
                return false;
            }
            Event::UiPadTick(generation) => return self.poll_ui_pads(generation),
            Event::ArtWake => return self.art_wake(),
            Event::ArtRetry => return self.art_retry(),
            Event::StageRest => {
                self.stage_rest();
                return false;
            }
            Event::MicSwitchDue => return self.mic_switch_due(),
            Event::FavouriteAnswered {
                app_id,
                seq,
                wanted,
                now,
            } => self.favourite_answered(app_id, seq, wanted, now),
            Event::DefaultAnswered { seq, wanted, now } => self.default_answered(seq, wanted, now),
            Event::HudPrefsAnswered { seq, wanted, now } => {
                self.hud_prefs_answered(seq, wanted, now)
            }
            Event::HudDisplayAnswered { seq, ok } => self.hud_display_answered(seq, ok),
            Event::Account { epoch, answer } => self.account_answered(epoch, answer),
            Event::LaunchersExported { ask, report } => self.launchers_exported(ask, report),
            Event::AudioDevices(devices) => return self.audio_devices_read(devices),
            Event::MicAnswered(granted) => return self.mic_answered(granted),
            Event::HudSwapAnswered {
                seq,
                accepted,
                problem,
            } => self.hud_swap_answered(seq, accepted, problem),
            Event::Opened {
                id,
                device_key,
                opening,
            } => self.finish_open(id, device_key, opening),
            Event::Reviewed(outcome) => self.reviewed(outcome),
            Event::DeviceKey {
                url,
                trust,
                device_key,
            } => {
                let device_key = Self::accept_device_key(device_key);
                self.finish_connect(&url, trust, device_key);
            }
            Event::Restored(id, outcome) => {
                if matches!(&self.current, Some(Current::Saved(current)) if *current == id) {
                    self.restoring = false;
                    self.outside.restored_at = self.runtime().map(|runtime| runtime.publishes());
                    self.notes
                        .restored(&self.epoch, &outcome, self.has_device_key);
                }
            }
            Event::SignedIn(Ok(SignedIn::Yes { id, warnings })) => {
                self.current = Some(Current::Saved(id));
                self.notes.signed_in(&self.epoch, &warnings);
            }
            Event::SignedIn(Ok(SignedIn::Rejected | SignedIn::NotCompleted(_))) => {
                self.notes.sign_in_failed(self.has_device_key);
            }
            // Signed out (or removed) while it was in flight: nothing to say.
            Event::SignedIn(Err(StorageError::Superseded)) => {
                self.notes.sign_in_failed(self.has_device_key);
            }
            // Saved already under another spelling of its address (another add listed it
            // while this sign-in was out): open that entry, with its own trust and sign-in.
            Event::SignedIn(Err(StorageError::AlreadySaved(id))) => {
                self.open_saved(id);
            }
            Event::SignedIn(Err(error)) => {
                self.notes
                    .say(format!("This server could not be saved: {error}"));
            }
            Event::SignInEnded => {}
            Event::SignedOut(result) => {
                if let Err(error) = result {
                    self.notes.say(error);
                }
            }
            Event::SignOutsFinished(ids) => {
                let names: Vec<String> = ids
                    .iter()
                    .filter_map(|id| self.storage.as_ref()?.server(*id))
                    .map(|server| server.name)
                    .collect();
                if !names.is_empty() {
                    let form = self.notes.form();
                    self.notes
                        .say(crate::notes::sign_outs_finished(&names, form));
                }
            }
            Event::Removed(id, result) => {
                self.notes.removed(id);
                if let Err(error) = result {
                    self.notes.say(error);
                }
                if self.runtime().is_none() {
                    self.showing_servers = self.has_servers();
                }
            }
            #[cfg(debug_assertions)]
            Event::DevLogin(outcome) => self.finish_dev_login(outcome),
        }
        true
    }

    fn runtime(&self) -> Option<Rc<dyn Runtime>> {
        self.live.runtime.borrow().clone()
    }

    /// Wake `wake` whenever a runtime publishes (this one and every later one): the view awaits
    /// it and calls [`Self::tick`] at once, so a publish shows on the next frame instead of at the
    /// next refresh.
    pub fn set_wake(&mut self, wake: crate::wake::Wake) {
        if let Some(runtime) = self.runtime() {
            runtime.set_wake(wake.clone());
        }
        self.wake = Some(wake);
    }

    /// Call `told`, with the server's address, as the person signs out of a server
    /// ([`Self::sign_out`]) or removes one, which removes its sign-in
    /// ([`Self::confirm_remove`]): on this thread, at the press, before anything is asked of
    /// the server or of storage. For a shell whose sign-in is also kept outside the app (a
    /// browser's page beside its web app): what is kept there ends then, and not when the
    /// server has answered, which may be much later or never. Not called while a stream is on
    /// screen, where core refuses the sign-out. Change server is no sign-out.
    pub fn on_sign_out(&mut self, told: impl Fn(&str) + 'static) {
        self.sign_out_told = Some(Rc::new(told));
    }

    /// After a sign-out the sign-in form starts empty, the address included: nothing typed
    /// outlives its form. For a shell whose form is one sign-in's own (a browser's page).
    /// Elsewhere the form offers the address again.
    pub fn forget_email_at_sign_out(&mut self) {
        self.forgets_email = true;
    }

    /// Tell the shell that the sign-in for `server` ends now ([`Self::on_sign_out`]).
    fn tell_sign_out(&self, server: Option<String>) {
        if let (Some(told), Some(server)) = (&self.sign_out_told, server) {
            told(&server);
        }
    }

    /// The address of the open server, as it is saved or was typed.
    fn open_server_url(&self) -> Option<String> {
        match self.current.as_ref()? {
            Current::Saved(id) => self.saved_server_url(*id),
            Current::New(new) => Some(new.url.clone()),
            Current::Unsaved => None,
        }
    }

    /// The address a saved server is kept under.
    fn saved_server_url(&self, id: ServerId) -> Option<String> {
        self.saved_servers()
            .into_iter()
            .find(|server| server.id == id)
            .map(|server| server.url)
    }

    /// A cheap stand-in for "what the screen shows may have changed": it moves when the model
    /// acted on an event or followed a change of its own ([`Self::drain`], [`Self::tick`]), or
    /// when the live runtime published a state different from the last (a heartbeat that changed
    /// nothing leaves it). The view draws at once only when it moved since the last frame.
    pub fn revision(&self) -> u64 {
        let published = self.runtime().map_or(0, |runtime| runtime.changes());
        self.edits.wrapping_add(published)
    }

    /// The 100 ms refresh, and a runtime's publish ([`Self::set_wake`]): reap retired runtimes,
    /// drain events, and react to a new snapshot (the sign-in edge, the dev launch, the display
    /// link, game input, the controller poll). Returns whether anything changed that the view
    /// should redraw for.
    pub fn tick(&mut self) -> bool {
        self.live.reap_retired();
        let mut drained = self.drain();
        if self.follow_outside() {
            self.edits += 1;
            drained = true;
        }
        let Some(runtime) = self.runtime() else {
            return drained;
        };
        let published = runtime.snapshot();
        // Back from the background with a session left running: resume it, or say it ended.
        // First, so the resume's ask is taken in below and its loader (or the card) is on this
        // refresh's screen.
        self.follow_reload(&published.state);
        let resumed = self.follow_suspended(&published.state);
        if self.live.launch_held.replace(false) {
            self.launch_asked();
        }
        self.absorb_asked();
        self.steam_warm_tick(&published.state);
        self.discover_tick();
        let loading = self.follow_loading(&published.state, published.starts_finished);
        let hud = self.follow_hud(&published.state, published.publishes);
        let sound = self.follow_sound_place(&published.state);
        self.follow_stream_audio(&runtime, &published.state);
        let capture = self.follow_capture();
        let life = self.follow_life(&published);
        let audio = self.audio_tick(&published.state) || sound;
        if resumed || loading || hud || capture || life || audio {
            self.edits += 1;
        }
        self.forget_video_placement(&published.state);
        self.send_queued_launch();
        if self.couch_follow_screen() {
            self.edits += 1;
        }
        if loading {
            self.ensure_ui_pad_poll();
        }
        let minute = self.clock_turned(&published.state);
        if published.publishes == self.seen_publishes {
            return drained || resumed || loading || hud || capture || life || audio || minute;
        }
        self.seen_publishes = published.publishes;
        // A publish that changed nothing (core's heartbeat: every 2 s, every 500 ms while it
        // holds a session, also after the stream has ended) is followed below as any other, but
        // asks for no redraw unless the session screen is up, whose loader, cards and HUD move
        // with time between changes (PF-1: off it, a redraw a heartbeat kept the display link
        // running and the app waking 75 times a second at rest).
        let changed = published.changes != self.seen_changes;
        self.seen_changes = published.changes;
        let state = &published.state;
        let redraw = changed
            || state.session_on_screen().is_some()
            || drained
            || resumed
            || loading
            || hud
            || capture
            || life
            || audio
            || minute;

        // core's order after sign-in: library, then the capability report, both queued ahead of
        // any launch the person can click.
        for step in self.sign_in_edge.observe(state) {
            match step {
                AfterSignIn::LoadLibrary => {
                    // A new sign-in: the game pages' throttles and settings start over.
                    self.game.signed_in_again();
                    // The heartbeat waits for this load too (`LibraryUi::settled`).
                    self.library.settled = false;
                    runtime.dispatch(PlayerAction::LoadLibrary {
                        now_unix_ms: self.clock.unix_ms(),
                    });
                    // A session this account left running (on this Mac before a quit, or on
                    // another device): Home's stage offers to continue it (U9).
                    self.discover_sessions();
                }
                AfterSignIn::ReportCapabilities => {
                    if let Some(facts) = self.device.facts() {
                        runtime.report_capabilities(facts, self.device.decoders());
                    }
                }
            }
        }

        if let (Some(app_id), LibraryState::Ready { items, .. }) =
            (self.pending_launch, &state.library)
        {
            self.pending_launch = None;
            if !self.can_play {
                crate::log_line!("photon: app {app_id} not launched: this build cannot play");
            } else if items.iter().any(|item| item.id == app_id) {
                self.live.launched.set(true);
                launch(runtime.as_ref(), app_id, self.audio_platform.can_capture());
            } else {
                crate::log_line!(
                    "photon: app {app_id} is not in this account's library; not launched"
                );
            }
        }

        if let (false, LibraryState::Ready { items, .. }) = (self.art_prefetched, &state.library) {
            self.art_prefetched = true;
            let assets = items
                .iter()
                .filter_map(|item| {
                    quasar_client_core::artwork::tile_art(
                        item.cover_url.as_deref(),
                        item.hero_url.as_deref(),
                    )
                })
                .collect();
            self.prefetch_rows(assets);
        }

        self.sync_display_link(state);
        self.sync_input(state);
        self.ensure_gamepad_poll();
        self.ensure_ui_pad_poll();
        self.follow_library(state, published.publishes, published.starts_finished);
        self.follow_home(state);
        self.follow_game(published.publishes);
        self.follow_account(published.publishes);
        self.follow_frame();
        self.follow_start(&state.library);
        redraw
    }

    /// Whether a label that moves with time alone has turned since the last look (PF-1: a
    /// heartbeat no longer redraws). Off the session screen every such label counts from its own
    /// timestamp at a minute's precision or coarser, so each is checked in its own phase, not the
    /// wall clock's: a run time ("Session live · 3 minutes", Account's "24 min") turns every
    /// minute; an age ("Last played 5 minutes ago", "Last seen 3 hours ago") every minute in its
    /// first hour, every hour in its first day, then every day ([`ClockAnchor`]). The library's,
    /// search's and a game page's day-precision labels ("Added", "Played") follow the wall-clock
    /// minute, within a minute of the turn. What moves faster redraws through its own follower or
    /// timer: the loader, its stall and the toasts (`follow_loading`), the rejoin countdown
    /// (`follow_life`), the audio toast and mic switch (`audio_tick`), the HUD (`follow_hud`),
    /// art (`Event::ArtWake`, `ArtRetry`, `StageRest`).
    fn clock_turned(&mut self, state: &PlayerState) -> bool {
        let now = self.clock.unix_ms();
        let last = std::mem::replace(&mut self.clock_seen_ms, now);
        if last == 0 {
            return true;
        }
        let route = self.route();
        let day_labels = matches!(
            route,
            nav::Route::Library | nav::Route::Search | nav::Route::Game(_)
        );
        (day_labels && now.div_euclid(60_000) != last.div_euclid(60_000))
            || self
                .clock_anchors(route, state)
                .into_iter()
                .any(|anchor| anchor.turned(last, now))
    }

    /// The timestamps the route on screen counts from ([`Self::clock_turned`]).
    fn clock_anchors(&self, route: nav::Route, state: &PlayerState) -> Vec<ClockAnchor> {
        let mut anchors = Vec::new();
        if matches!(
            route,
            nav::Route::Home | nav::Route::Game(_) | nav::Route::Account
        ) {
            // The continue-playing run time (Home's hero, a game page, Account's sessions).
            anchors.extend(
                state
                    .resumable_sessions
                    .iter()
                    .filter_map(|record| record.started_at_unix_ms)
                    .map(ClockAnchor::RunTime),
            );
        }
        match route {
            nav::Route::Home => {
                if let home::Highlights::Ready(items) = self.home.highlights(&state.highlights) {
                    for item in items {
                        anchors.extend(item.session_started_at_unix_ms.map(ClockAnchor::RunTime));
                        anchors.extend(item.last_played_at_unix_ms.map(ClockAnchor::Age));
                    }
                }
            }
            nav::Route::Account => {
                let account = &state.account;
                if let Some(devices) = account.devices.value.as_ref() {
                    anchors.extend(devices.iter().flat_map(|device| {
                        [
                            ClockAnchor::Age(device.first_seen_at_unix_ms),
                            ClockAnchor::Age(device.last_seen_at_unix_ms),
                        ]
                    }));
                }
                if let Some(items) = account.storage.value.as_ref() {
                    anchors.extend(
                        items
                            .iter()
                            .filter_map(|item| item.last_used_at_unix_ms)
                            .map(ClockAnchor::Age),
                    );
                }
            }
            _ => {}
        }
        anchors
    }

    /// Once no session is on screen, the next session's first layout attaches the layer again.
    /// Core puts every fresh launch back on a headless surface and waits (3 s) for the shell to
    /// attach one (`Player::expect_shell_surface`); a layer that was only resized would leave
    /// every launch after the first waiting out that grace. `attached` is cleared only once the
    /// view has forgotten its placement: a view busy now is asked again at the next refresh, so
    /// `show_at` never answers "unchanged" to an attach the model still owes.
    fn forget_video_placement(&self, state: &PlayerState) {
        if state.session_on_screen().is_none()
            && self.live.attached.get()
            && self.live.video.forget_placement()
        {
            self.live.attached.set(false);
        }
    }

    /// The loader or a failure card covers the frame (the controller drives them).
    pub(super) fn loader_screen_shown(&self) -> bool {
        self.failure_held() || self.loader_up()
    }

    /// Have game input follow core's input gate and the stream's size. Whether input may flow is
    /// core's to say (`InputSink::flow`), not a phase compared here.
    fn sync_input(&self, state: &PlayerState) {
        let stream = state
            .session_on_screen()
            .and_then(|session| session.stream.as_ref())
            .map(|stream| (stream.width, stream.height));
        self.live.stream.set(stream);
        self.live.input.follow_core(stream);
    }

    /// Start the controller poll if core's cadence rule (`InputRouter::poll_interval`) asks for
    /// one and none is running. It must not run when it has nothing to do: not without a session
    /// or with core's input gate closed, and not while the window is not key. It stops itself as
    /// soon as the rule says so; a published state or the window becoming key starts it again.
    fn ensure_gamepad_poll(&mut self) {
        if self.pad_poll.running {
            return;
        }
        if self.live.input.poll_interval().is_none() {
            return;
        }
        self.pad_poll.running = true;
        self.schedule_pad_tick(Duration::ZERO);
    }

    fn schedule_pad_tick(&self, wait: Duration) {
        let generation = self.pad_poll.generation;
        let sender = self.event_sender.clone();
        self.host.after(
            wait,
            Box::new(move || {
                let _ = sender.send(Tagged::Local(Event::PadTick(generation)));
            }),
        );
    }

    /// Feed every connected pad to game input, if core's rule still wants a poll, and schedule the
    /// next one; otherwise the poll stops.
    fn poll_gamepads(&mut self, generation: u64) {
        if generation != self.pad_poll.generation || !self.pad_poll.running {
            return;
        }
        match self.live.input.poll_gamepads() {
            Some(wait) => self.schedule_pad_tick(wait),
            None => self.pad_poll.running = false,
        }
    }

    /// Stop the controller poll now, rather than on its next tick, so it never serves the next
    /// runtime's input.
    fn stop_gamepad_poll(&mut self) {
        self.pad_poll.generation += 1;
        self.pad_poll.running = false;
    }

    /// A stream is playing on screen (core's phase `Playing` for the session on screen): what
    /// the display is kept awake for (`photon::awake`, U11). False once the session ends,
    /// detaches or fails.
    pub fn stream_playing(&self) -> bool {
        self.live.playing.get()
    }

    /// Whether keyboard and mouse go to the game right now.
    fn captured(&self) -> bool {
        self.live.input.captured()
    }

    /// Run the display link while a session is on screen, at the stream's frame rate, as
    /// `MediaSessionController.startPacingIfEnabled` does; stop it (pacing off first) otherwise.
    fn sync_display_link(&mut self, state: &PlayerState) {
        let session = state.session_on_screen();
        // Core puts every fresh launch back on a headless surface and waits (3 s) for the shell
        // to attach one for it (`Player::expect_shell_surface`). With no session on screen, the
        // next session's first layout attaches the layer again rather than only resizing it:
        // otherwise every launch after the first waited out that grace before it could connect.

        self.live
            .playing
            .set(session.is_some_and(|session| session.phase == PlaybackPhase::Playing));
        // Pacing is armed only once the engine has attached for the session (so it is
        // configured): before that every tick's arm was refused with "configure must precede
        // candidate commands" and logged, about 30 times a launch (council round 2).
        self.live.on_screen.set(
            session
                .filter(|session| session.progress.attaches > 0)
                .map(PacingKey::from),
        );
        // The override, else the stream's rate, else core's fallback; none with pacing off
        // (`QUASAR_PRESENT_PACING=off`: the engine free-runs).
        let wanted = session.and_then(|session| self.present.link_fps(session));
        let running = self.link.as_ref().map(|(_, fps)| *fps);
        if wanted == running {
            return;
        }
        if self.live.pacing.borrow_mut().disarm() {
            if let Some(runtime) = self.runtime() {
                let _ = runtime.set_present_pacing(false);
            }
        }
        self.link = None;
        let (Some(fps), Some(runtime)) = (wanted, self.runtime()) else {
            if session.is_some() && !self.present.enabled {
                crate::log_line!(
                    "photon: present pacing off (QUASAR_PRESENT_PACING); free-running"
                );
            }
            return;
        };
        let live = Rc::clone(&self.live);
        let link = self.live.video.display_link(
            fps,
            Box::new(move || {
                // Armed at the first tick once the layer is attached, as the macOS shell does,
                // not at `Playing`; again on each phase, since the engine drops the command
                // until it has a session and a reattach starts unpaced (core's `PacingArm`).
                if let (true, Some(key)) = (live.attached.get(), live.on_screen.get()) {
                    let armed = live
                        .pacing
                        .borrow_mut()
                        .on_tick(key, || runtime.set_present_pacing(true));
                    if let Err(error) = armed {
                        // Not remembered: the next tick tries again.
                        crate::log_line!("photon: present pacing refused: {error}");
                    }
                }
                let _ = runtime.present_tick();
            }),
        );
        crate::log_line!("photon: display link at {fps} fps");
        self.link = Some((link, fps));
    }

    // --- adding a server -------------------------------------------------------------------

    pub fn address_changed(&mut self, text: &str) {
        text.clone_into(&mut self.fields.address);
    }

    pub fn submit_address(&mut self) {
        self.drop_held_launch("the server was changed");
        let input = self.fields.address.trim().to_owned();
        self.reopen = None;
        // One entry per origin: an address already saved, however it is spelt, opens that entry
        // with its stored trust and sign-in; no second review, no second entry.
        let saved = self
            .storage
            .as_ref()
            .and_then(|storage| storage.saved_at(&input))
            .map(|saved| saved.id);
        match add_server::address_step(&input, saved) {
            AddressStep::OpenSaved(id) => self.open_saved(id),
            AddressStep::LanWarning => {
                self.setup = Setup::LanWarning { input };
            }
            AddressStep::Refused(error) => {
                self.setup = Setup::entry(Some(error.to_string()));
                // The kit's input drops focus on Return; a refused address stays editable.
                self.want_focus = Some(FocusTarget::Address);
            }
            AddressStep::Review(base) => self.review(base),
        }
    }

    /// Review the server's certificate off the UI thread, then either connect (public roots
    /// trust it) or show the offer. The result is acted on only if nothing else was chosen
    /// meanwhile: the review supersedes anything pending (the epoch advances), and is itself
    /// superseded by whatever comes next, as `open_saved` and `connect` are.
    fn review(&mut self, base: String) {
        self.outside.opening = None;
        self.setup = Setup::Checking { base: base.clone() };
        let epoch = self.next_epoch();
        let reviewer = Arc::clone(&self.reviewer);
        self.in_background(epoch, move || Event::Reviewed(reviewer.review(&base)));
    }

    fn reviewed(&mut self, outcome: Result<CertificateReview, ReviewError>) {
        match outcome {
            Ok(review) => match add_server::review_step(review.system_trusted) {
                ReviewStep::Connect(trust) => self.connect(&review.base_url, trust),
                ReviewStep::Offer => {
                    self.setup = Setup::Review {
                        review: Box::new(review),
                    };
                    // Escape and Tab reach the dialog only while focus is in it.
                    self.want_focus = Some(FocusTarget::Dialog);
                }
            },
            // A saved server's trust being reviewed again: back to the list, saying why.
            Err(error) if self.reopen.is_some() => {
                let reopen = self.reopen.take().expect("checked");
                let name = self
                    .storage
                    .as_ref()
                    .and_then(|storage| storage.server(reopen.id))
                    .map_or_else(|| reopen.origin.clone(), |server| server.name);
                self.setup = Setup::entry(None);
                self.showing_servers = true;
                self.notes.say_about(
                    reopen.id,
                    format!("{name} could not be opened: {}", error.line()),
                );
            }
            Err(error) => {
                // A plain sentence first; the socket's or the TLS stack's own words under
                // Details.
                let (sentence, detail) = error.problem();
                self.setup = Setup::Entry {
                    error: Some(sentence),
                    detail,
                    details_open: false,
                };
                self.want_focus = Some(FocusTarget::Address);
            }
        }
    }

    pub fn trust_certificate(&mut self) {
        let Setup::Review { review } = &self.setup else {
            return;
        };
        let Some(offer) = review.offer.as_ref() else {
            return;
        };
        let trust = add_server::pinned_trust(offer);
        let base = review.base_url.clone();
        self.connect(&base, trust);
    }

    /// Back out of the certificate dialog or the LAN acknowledgement, to the address; or, when
    /// it was a saved server's trust being reviewed again, to the saved servers.
    pub fn back(&mut self) {
        self.setup = Setup::entry(None);
        if self.reopen.take().is_some() {
            self.next_epoch();
            self.showing_servers = !self.saved_servers().is_empty();
        }
        self.want_focus = Some(FocusTarget::Address);
    }

    pub fn accept_lan(&mut self) {
        let Setup::LanWarning { input } = &self.setup else {
            return;
        };
        let input = input.clone();
        self.connect(&input, add_server::lan_trust());
    }

    /// Build the runtime for a server the person has decided to trust, once the device key has
    /// been read off the UI thread. It is saved only once a sign-in to it succeeds.
    fn connect(&mut self, server_url: &str, trust: TrustPolicy) {
        if let Some(reopen) = self.reopen.take() {
            // A saved server's trust, reviewed again: open it with what was accepted. Only what
            // the person accepted (a pin, an acknowledgement) is stored; public-root trust stores
            // nothing.
            let accepted = StoredTrust::accepted(&trust);
            self.setup = Setup::entry(None);
            self.open_runtime(
                reopen.id,
                &reopen.origin,
                trust,
                accepted,
                reopen.device_key,
                reopen.saved_elsewhere,
            );
            return;
        }
        let Some(storage) = self.storage.clone() else {
            return self.finish_connect(server_url, trust, None);
        };
        self.begin_pending(server_url);
        let epoch = self.epoch.current();
        let url = server_url.to_owned();
        self.in_background(epoch, move || Event::DeviceKey {
            url,
            trust,
            device_key: storage.device_key(),
        });
    }

    fn finish_connect(&mut self, server_url: &str, trust: TrustPolicy, device_key: Option<String>) {
        self.setup = Setup::entry(None);
        let has_device_key = device_key.is_some();
        match self.open_for(server_url, trust.clone(), device_key) {
            Ok(runtime) => {
                crate::log_line!("photon: connected to {}", runtime.base_url());
                let url = runtime.base_url().to_owned();
                self.install(runtime);
                self.has_device_key = has_device_key;
                self.fields.add_flow_left();
                self.current = Some(if self.storage.is_some() {
                    Current::New(NewServer {
                        name: display_name(&url),
                        url,
                        trust: StoredTrust::from_policy(&trust),
                    })
                } else {
                    Current::Unsaved
                });
                self.want_focus = Some(FocusTarget::Email);
            }
            Err(error) => {
                self.setup = Setup::entry(Some(error));
                self.want_focus = Some(FocusTarget::Address);
            }
        }
    }

    /// Build the runtime for `server_url` and check that it speaks for that origin, as
    /// [`RuntimeFactory`]'s contract says it must. One that answers for another origin is shut
    /// down unused and refused like a factory error, so nothing is ever filed under the wrong
    /// server.
    fn open_for(
        &self,
        server_url: &str,
        trust: TrustPolicy,
        device_key: Option<String>,
    ) -> Result<Rc<dyn Runtime>, String> {
        let asked = server_url::connect_candidates(server_url, trust.allow_insecure_http)
            .ok()
            .and_then(|candidates| candidates.into_iter().next());
        let runtime = self.runtimes.open(server_url, trust, device_key)?;
        if asked
            .as_deref()
            .is_some_and(|asked| server_url::same_origin(asked, runtime.base_url()))
        {
            return Ok(runtime);
        }
        runtime.begin_shutdown();
        let asked = server_url::without_userinfo(server_url);
        let given = server_url::without_userinfo(runtime.base_url());
        crate::log_line!("photon: refused a runtime for {given} when {asked} was asked for");
        Err(format!(
            "Photon was given a connection to {given} when it asked for {asked}, so it was not \
             used."
        ))
    }

    fn install(&mut self, runtime: Rc<dyn Runtime>) {
        self.drop_runtime();
        self.edits += 1;
        // Asked again for every server: a device may claim different decoders for this one.
        self.can_play = quasar_client_core::player::can_start_sessions(
            self.runtimes.media_engine(),
            self.device.decoders().known_codecs(),
        );
        if let Some(wake) = &self.wake {
            runtime.set_wake(wake.clone());
        }
        if let Some(sink) = runtime.take_input_sink() {
            self.live.input.install(sink);
        }
        self.reset_art(runtime.artwork_transport());
        self.art_prefetched = false;
        // Telemetry's view of the window carries over to the new server's player.
        runtime.dispatch(PlayerAction::SetPresentationContext(
            self.live.presentation.get(),
        ));
        // As is the person's choice of relays; core starts from the default, on.
        if !self.tcp_relays {
            runtime.dispatch(PlayerAction::SetTcpRelays(false));
        }
        if let Some(tap) = self.live.bench.borrow().clone() {
            runtime.dispatch(PlayerAction::SetBenchTap(Some(tap)));
        }
        *self.live.runtime.borrow_mut() = Some(runtime);
        self.live.runtime_id.set(self.live.runtime_id.get() + 1);
        self.next_epoch();
        self.live.attached.set(false);
        self.seen_publishes = 0;
        self.seen_changes = 0;
        self.sign_in_edge = SignInEdge::default();
        self.restoring = false;
        self.outside.restored_at = None;
        self.has_device_key = false;
        self.remember_password = false;
        self.notes.clear_notice();
        self.current = None;
        self.library.reset();
        self.reset_home();
        self.reset_game();
        self.reset_navigation();
    }

    /// Back to the saved servers, or to adding one when none is saved. The old runtime ends its
    /// session on its own thread.
    pub fn change_server(&mut self) {
        self.drop_held_launch("the server was changed");
        self.account_menu = false;
        self.drop_runtime();
        self.current = None;
        self.reopen = None;
        self.restoring = false;
        self.notes.clear_notice();
        self.fields.add_flow_left();
        self.setup = Setup::entry(None);
        self.showing_servers = self.has_servers();
        self.want_focus = Some(FocusTarget::Address);
        // A controller drives the address form (it stops itself on the saved servers).
        self.ensure_ui_pad_poll();
    }

    /// The address form's Details under a refusal: show or hide the raw error. Returns whether
    /// there was one to show.
    pub fn toggle_entry_details(&mut self) -> bool {
        match &mut self.setup {
            Setup::Entry {
                detail: Some(_),
                details_open,
                ..
            } => {
                *details_open = !*details_open;
                true
            }
            _ => false,
        }
    }

    /// From the saved servers to the add-server form.
    pub fn add_server(&mut self) {
        self.drop_held_launch("the server was changed");
        self.showing_servers = false;
        self.notes.clear_notice();
        self.fields.add_flow_left();
        self.setup = Setup::entry(None);
        self.want_focus = Some(FocusTarget::Address);
        self.ensure_ui_pad_poll();
    }

    pub fn open_server(&mut self, id: ServerId) {
        self.drop_held_launch("the server was changed");
        self.notes.clear_notice();
        self.open_saved(id);
    }

    pub fn ask_remove(&mut self, id: ServerId) {
        self.confirm_remove = Some(id);
        self.want_focus = Some(FocusTarget::Dialog);
    }

    pub fn cancel_remove(&mut self) {
        self.confirm_remove = None;
    }

    /// Remove the confirmed server and every Keychain item it has (`Storage::remove`), off the
    /// UI thread.
    pub fn confirm_remove(&mut self) {
        let (Some(id), Some(storage)) = (self.confirm_remove.take(), self.storage.clone()) else {
            return;
        };
        // Its sign-in is removed with it: a sign-out of that server, told before storage is
        // asked ([`Self::on_sign_out`]).
        self.tell_sign_out(self.saved_server_url(id));
        let sender = self.event_sender.clone();
        // On the storage thread, not a pool task: quitting right after must not lose it.
        let queued = self.local.run(move || {
            let result = storage.remove(id).map_err(|error| {
                format!("The server was removed, but not all of its saved data: {error}")
            });
            let _ = sender.send(Tagged::Local(Event::Removed(id, result)));
        });
        if let Err(refused) = queued {
            self.notes
                .say(format!("The server could not be removed: {refused}"));
        }
    }

    /// Move the epoch on: everything tagged before is stale from now on. The model's only call
    /// of `Epoch::advance`, because a sign-in form ends where an epoch does (a runtime installed
    /// or retired, a pending choice superseded): the form is one server's own, so the next one
    /// starts empty, and the e-mail goes with its server. Returns the new epoch.
    fn next_epoch(&mut self) -> u64 {
        self.end_sign_in_form();
        self.fields.server_changed();
        self.epoch.advance()
    }

    /// The open server's sign-in as last published, or `None` with no server open.
    pub fn authentication(&self) -> Option<quasar_client_core::player::AuthenticationState> {
        Some(self.runtime()?.snapshot().state.authentication.clone())
    }

    /// What shows the forms goes away while the app lives on (a browser's page that is left,
    /// and that the browser may keep): both forms with a secure field end, as when they are
    /// left.
    pub fn end_forms(&mut self) {
        self.end_sign_in_form();
        self.account.password.clear();
        self.end_password_form();
    }

    /// The sign-in form ends: it is left, or a sign-in it sent has ended, in whatever way.
    /// Nothing typed into it before this moment is kept: the password is wiped, and so is the
    /// on-screen keyboard's copy if it is open on one of the form's fields. The one place that
    /// does it; `hold_form_rule` is the net under it.
    fn end_sign_in_form(&mut self) {
        self.password.zeroize();
        self.keyboard_drop_on(&[
            crate::elements::SIGN_IN_EMAIL,
            crate::elements::SIGN_IN_PASSWORD,
        ]);
        self.attempt_out = false;
        self.form_ends = self.form_ends.wrapping_add(1);
    }

    /// How often a form with a secure field ended. The fields' own edits end with it.
    pub fn form_ends(&self) -> u64 {
        self.form_ends
    }

    /// The net under `end_sign_in_form` and Account's own endings, run whenever the model has
    /// taken its events (so also from `tick`, before anything there returns), and before a
    /// launch is cancelled: while the sign-in form is not the screen shown, the model holds no
    /// password typed into it; while the Account page is not the one on screen (a launch's
    /// loader, a card or a session covers it with the route unchanged, or the frame is gone),
    /// nothing typed into its password form is held; and the on-screen keyboard is never open
    /// on a field that is not on the screen. A way out of a form that nobody listed is caught
    /// here.
    fn hold_form_rule(&mut self) {
        if !self.password.is_empty() && !present::shows_sign_in(self) {
            self.end_sign_in_form();
        }
        if self.account.password.holds_text()
            && !(self.frame_showing() && self.route() == nav::Route::Account)
        {
            self.account.password.clear();
            self.end_password_form();
        }
        if self.keyboard.is_some() && !self.keyboard_open() {
            self.keyboard_drop();
            self.form_ends = self.form_ends.wrapping_add(1);
        }
    }

    /// Close the current runtime. Never waits for it (`Live::retire_runtime`).
    fn drop_runtime(&mut self) {
        // Whatever the retiring runtime still reports is about a server no longer on screen.
        self.next_epoch();
        // Change server, another server: the Account page of this one goes, answers and all.
        self.reset_account();
        self.link = None;
        self.live.pacing.borrow_mut().disarm();
        self.live.on_screen.set(None);
        self.live.playing.set(false);
        self.forget_sound_place();
        // Game input goes first, inside `retire_runtime`; the pad poll that fed it stops here.
        self.stop_gamepad_poll();
        self.stop_ui_pad_poll();
        self.live.retire_runtime();
        self.live.launch_over();
        self.reset_art(None);
        self.library.palette = None;
        self.reset_loading();
    }

    // --- signed in ---------------------------------------------------------------------------

    pub fn email_changed(&mut self, text: &str) {
        text.clone_into(&mut self.fields.email);
    }

    pub fn password_changed(&mut self, text: &str) {
        // The old text is wiped as it is dropped.
        self.password = Zeroizing::new(text.to_owned());
    }

    pub fn remember_changed(&mut self, checked: bool) {
        self.remember_password = checked;
    }

    pub fn sign_in(&mut self) {
        if self.runtime().is_none() {
            return;
        }
        let email = self.fields.email.trim().to_owned();
        // One sign-in at a time: what is typed while one is out is not sent after it.
        if email.is_empty() || self.password.is_empty() || self.attempt_out {
            return;
        }
        // A launch held for the stored sign-in is not this one's: it may be another account.
        self.drop_held_launch("the person signed in");
        // Nor is anything still followed of the sign-in before.
        self.forget_last_sign_in();
        // Nor is one asked for from now on: the restore's answer is no longer waited for.
        self.outside.restored_at = None;
        // A new sign-in starts its Account page afresh.
        self.reset_account();
        // The model lets go of the password as soon as it is handed over, and wipes its copy:
        // the form as it was typed ends here, and what is typed from now on belongs to this
        // attempt until it ends.
        let credentials = Credentials {
            email,
            password: std::mem::take(&mut self.password),
        };
        self.end_sign_in_form();
        self.attempt_out = true;
        self.notes.submitting();
        let remember = self.remember_password;
        let clock = Arc::clone(&self.clock);
        match (self.current.clone(), self.storage.clone()) {
            (Some(Current::Saved(id)), Some(storage)) => self.on_worker(move |player| {
                Event::SignedIn(storage.sign_in(
                    id,
                    &mut Port(player),
                    credentials,
                    remember,
                    clock.unix_ms(),
                ))
            }),
            (Some(Current::New(new)), Some(storage)) => self.on_worker(move |player| {
                Event::SignedIn(storage.add_after_sign_in(
                    new,
                    &mut Port(player),
                    credentials,
                    remember,
                    clock.unix_ms(),
                ))
            }),
            // Without storage there is no result to file: the model is still told that the
            // sign-in has run, so that its form ends as on every other path.
            _ => self.on_worker(move |player| {
                player.dispatch(PlayerAction::SignIn {
                    email: credentials.email.clone(),
                    password: credentials.password.to_string(),
                });
                Event::SignInEnded
            }),
        }
    }

    /// Forget the sign-in on this device (`Storage::sign_out`: the token and the saved password)
    /// on the storage thread, whatever happens to the runtime next, and revoke the token through
    /// the player. Core's player holds no token afterwards whether or not the revoke reached the
    /// server.
    pub fn sign_out(&mut self) {
        self.drop_held_launch("signed out");
        self.account_menu = false;
        // Couch mode's keyboard and prompt belong to the sign-in's screens.
        self.keyboard_drop();
        self.end_sign_in_form();
        self.couch_prompt = false;
        // Nothing of this sign-in's Account page outlives it, and no answer still out for it
        // (a late password change, a save) acts on the next one.
        self.reset_account();
        let Some(runtime) = self.runtime() else {
            return;
        };
        // Told first, before the revoke is queued: the server may take long to answer, or never
        // answer. Not while a stream is on screen, where core refuses the sign-out ("stop the
        // active stream before signing out") and nobody has signed out. Judged by what the model
        // shows, here, before it forgets it: a session the person has ended is off the screen at
        // once, while the worker still winds it down and its end is not published. Core finishes
        // such a session with the sign-out (`Player::sign_out`).
        let streaming = self.session_shown(&runtime.snapshot().state).is_some();
        if !streaming {
            self.tell_sign_out(self.open_server_url());
        }
        // No launch, toast or failure card of this sign-in outlives it. A launch the person has
        // cancelled, or a session they have ended, stays followed while it winds down: hidden as
        // it was, and ending without a card.
        self.reset_loading_at_sign_out();
        // Recorded now, on this thread and without the Keychain: from here on nothing in flight
        // keeps a sign-in for this server, and the forget removes only what is stored now.
        let saved = match (&self.current, &self.storage) {
            (Some(Current::Saved(id)), Some(storage)) => {
                Some((Arc::clone(storage), storage.begin_sign_out(*id)))
            }
            _ => None,
        };
        // The account just signed out of, from the signed-in state in memory: the sign-in screen
        // that follows has its e-mail filled in. Nothing is read or stored for it.
        let account = runtime
            .snapshot()
            .state
            .authentication
            .account()
            .map(|account| account.email.clone());
        let sender = self.event_sender.clone();
        let queued = runtime.sign_out(
            &self.local,
            Box::new(move || {
                if let Some((storage, request)) = saved {
                    let result = storage
                        .sign_out(request)
                        .map_err(|error| format!("Signed out, but {error}"));
                    let _ = sender.send(Tagged::Local(Event::SignedOut(result)));
                }
            }),
        );
        if let Err(refused) = queued {
            self.notes.say(format!(
                "Signed out, but the saved sign-in could not be removed: {refused}"
            ));
        }
        self.notes.signed_out();
        self.library.palette = None;
        if self.forgets_email {
            // The form starts empty, the address included.
            self.fields.email.clear();
        } else {
            self.fields.signed_out(account.as_deref());
        }
        self.remember_password = false;
        self.want_focus = Some(FocusTarget::Email);
        self.reset_game();
        self.reset_navigation();
    }

    // --- debug-only dev sign-in --------------------------------------------------------------

    /// The `PHOTON_DEV_*` sign-in, when configured. Returns whether it took over the launch. It
    /// never touches storage: no saved server, no Keychain item, an in-memory device key.
    #[cfg(debug_assertions)]
    fn start_dev_login(&mut self) -> bool {
        use crate::dev_login;
        if !self.dev_login {
            return false;
        }
        let Some((api, token, sha)) = dev_login::configured() else {
            return false;
        };
        // On screen, so never with any `user:password@` the variable may carry.
        self.setup = Setup::Checking {
            base: server_url::without_userinfo(&api),
        };
        let sender = self.event_sender.clone();
        self.host.background(Box::new(move || {
            let outcome = dev_login::prepare(api, token, sha);
            let _ = sender.send(Tagged::Local(Event::DevLogin(outcome)));
        }));
        true
    }

    #[cfg(not(debug_assertions))]
    fn start_dev_login(&mut self) -> bool {
        false
    }

    #[cfg(debug_assertions)]
    fn finish_dev_login(&mut self, outcome: Result<crate::dev_login::DevLogin, String>) {
        use crate::dev_login;
        match outcome {
            Ok(plan) => {
                match self.open_for(&plan.base_url, plan.trust, Some(Uuid::new_v4().to_string())) {
                    Ok(runtime) => {
                        runtime.dispatch(PlayerAction::RestoreSession {
                            access_token: plan.token,
                            expires_at_unix_ms: None,
                        });
                        dev_login::log(&format!(
                            "restoring a token against {}",
                            runtime.base_url()
                        ));
                        self.pending_launch = plan.app_id;
                        self.install(runtime);
                        self.current = Some(Current::Unsaved);
                    }
                    Err(error) => {
                        dev_login::log(&format!("aborted: {error}"));
                        self.setup = Setup::entry(None);
                    }
                }
            }
            Err(error) => {
                dev_login::log(&format!("aborted: {error}"));
                self.setup = Setup::entry(None);
            }
        }
    }

    /// What this device is called on screen, for the view's `Ui::form`: the one source of the
    /// screens' platform words is the platform's `Device`.
    pub fn form(&self) -> crate::device::Form {
        self.notes.form()
    }

    /// How many times `present::library_screen` rebuilt the library page (cache misses).
    pub fn library_builds(&self) -> u64 {
        self.library_builds.get()
    }

    /// Return the [`spatial::FocusMap`] for `screen`, reusing the cached entry when `screen` is
    /// the same library/search page with identical frame chrome.
    pub fn focus_map(&self, screen: &Screen) -> Arc<spatial::FocusMap> {
        self.focus_map_cache.borrow_mut().get(screen)
    }

    /// Return the cached [`spatial::FocusMap`] for `screen` if it is already warm, without
    /// building a new one.
    pub fn cached_focus_map(&self, screen: &Screen) -> Option<Arc<spatial::FocusMap>> {
        self.focus_map_cache.borrow().peek(screen)
    }

    /// How many times this model's focus-map cache built a map (cache misses + non-library
    /// screens).
    pub fn focus_map_builds(&self) -> u64 {
        self.focus_map_cache.borrow().builds()
    }

    /// Return the laid-out [`grid::Layout`] for `library` at `width` and `fit`, reusing the
    /// cached layout across scroll frames while `library`, `width`, and `fit` are unchanged.
    pub fn grid_layout(
        &self,
        library: &Arc<crate::screens::Library>,
        width: f32,
        fit: grid::Fit,
    ) -> Arc<grid::Layout> {
        let width_bits = width.to_bits();
        if let Some((cached_lib, cached_w, cached_fit, layout)) =
            self.grid_layout_cache.borrow().as_ref()
        {
            if Arc::ptr_eq(cached_lib, library) && *cached_w == width_bits && *cached_fit == fit {
                return Arc::clone(layout);
            }
        }
        let layout = Arc::new(grid::Layout::fit(&library.blocks, width, fit));
        *self.grid_layout_cache.borrow_mut() =
            Some((Arc::clone(library), width_bits, fit, Arc::clone(&layout)));
        layout
    }

    /// Build a [`crate::screens::GridFrame`] for `screen`'s library page using this model's
    /// cached [`grid::Layout`].
    pub fn library_grid_frame(
        &self,
        screen: &Screen,
        scroll: &gpui::ScrollHandle,
    ) -> Option<crate::screens::GridFrame> {
        let library = screen.library_arc()?;
        let (width, fit) = crate::screens::GridFrame::params(library, scroll);
        let layout = self.grid_layout(library, width, fit);
        Some(crate::screens::GridFrame::with_layout(layout, scroll))
    }

    /// What to draw now. Hides the video view whenever no session is on screen.
    pub fn screen(&self) -> Screen {
        let screen = present::screen(self);
        // No HUD at its dock (any screen but a session's with its HUD): the picture's room is
        // settled whole, so the next session never moves from stale insets.
        if !matches!(&screen, Screen::Session(session) if session.hud.is_some()) {
            self.room_toward(None, None);
            self.touch_off();
        }
        if self.mask_identity {
            present::mask_identity(screen, self.identities())
        } else {
            screen
        }
    }

    /// The automation driver's privacy mode (`privacy {mask_identity}`): what the screens draw of
    /// the account, the e-mail and the server is masked while it is on. The model's own fields
    /// are untouched; only what is drawn (and what `state` reports) changes.
    #[cfg(feature = "automation")]
    pub fn set_mask_identity(&mut self, on: bool) {
        self.mask_identity = on;
    }

    pub fn masks_identity(&self) -> bool {
        self.mask_identity
    }

    /// `text` as the privacy mode draws it: with the live server's and every saved server's
    /// address replaced while the mode is on, unchanged otherwise (#39).
    pub fn masked(&self, text: &str) -> String {
        if self.mask_identity {
            self.identities().hide(text)
        } else {
            text.to_owned()
        }
    }

    /// The server addresses the privacy mode hides wherever a text quotes one: the live
    /// runtime's, and every saved or set-aside server's (#39).
    fn identities(&self) -> present::Identities {
        let mut identities = present::Identities::default();
        if let Some(runtime) = self.runtime() {
            identities.learn(runtime.base_url());
        }
        let set_aside = self
            .storage
            .as_ref()
            .map(|storage| storage.set_aside())
            .unwrap_or_default();
        for server in self.saved_servers().iter().chain(&set_aside) {
            identities.learn(&server.url);
            identities.learn_name(&server.name);
        }
        identities
    }

    // --- artwork and the automation driver -------------------------------------------------------

    /// An app's artwork was painted, from the artwork cache or not: called once per tile per visit
    /// to the library, after the frame that first drew it was presented (`model::art`). With the
    /// `automation` feature the driver reports it as an `art_paint` event; otherwise it does
    /// nothing.
    pub fn art_painted(&self, app_id: Uuid, cache: ArtCache) {
        // Kept only while a driver reads them: nothing builds up in a run without one.
        #[cfg(feature = "automation")]
        if self.art_watched.get() {
            self.art_paints.borrow_mut().push(ArtPaint {
                app_id,
                cache,
                at: Instant::now(),
            });
        }
        #[cfg(not(feature = "automation"))]
        let _ = (app_id, cache);
    }

    /// A driver is running and reads the artwork paints from now on.
    #[cfg(feature = "automation")]
    pub fn watch_art_paints(&self) {
        self.art_watched.set(true);
    }

    /// The artwork paints reported since the last call, oldest first (the automation driver).
    #[cfg(feature = "automation")]
    pub fn take_art_paints(&self) -> Vec<ArtPaint> {
        std::mem::take(&mut *self.art_paints.borrow_mut())
    }

    /// What the live runtime last published, or `None` without one (the automation driver's
    /// `state`, phase events and waits).
    #[cfg(feature = "automation")]
    pub fn player_state(&self) -> Option<PlayerState> {
        self.runtime()
            .map(|runtime| Arc::unwrap_or_clone(runtime.snapshot().state))
    }

    /// [`Self::player_state`] with the revision and the time it was published (the automation
    /// driver's `signal.*` events).
    #[cfg(feature = "automation")]
    pub fn player_snapshot(&self) -> Option<crate::runtime::Published> {
        self.runtime().map(|runtime| runtime.snapshot())
    }

    /// Where the video is shown changed: the window hidden or visible, or its display's refresh
    /// rate (`None`: unchanged). Core posts both with its telemetry and reports a change of
    /// `hidden` during a session as a `client.visibility_changed` trace event.
    pub fn presentation_changed(&self, hidden: Option<bool>, refresh_hz: Option<f64>) {
        let mut context = self.live.presentation.get();
        if let Some(hidden) = hidden {
            context.hidden = hidden;
        }
        if let Some(hz) = refresh_hz.filter(|hz| *hz > 0.0) {
            context.display_refresh_hz = Some(hz);
        }
        if context == self.live.presentation.get() {
            return;
        }
        self.live.presentation.set(context);
        if let Some(runtime) = self.runtime() {
            runtime.dispatch(PlayerAction::SetPresentationContext(context));
        }
    }

    /// Bench mode on (with a fresh meter) or off: core's engine reads the bench app's marker out
    /// of each decoded frame into the tap (`quasar_client_core::bench`).
    pub fn set_bench_tap(&self, tap: Option<quasar_client_core::bench::BenchTap>) {
        *self.live.bench.borrow_mut() = tap.clone();
        if let Some(runtime) = self.runtime() {
            runtime.dispatch(PlayerAction::SetBenchTap(tap));
        }
    }

    /// Bench mode's meter, while it is on.
    pub fn bench_tap(&self) -> Option<quasar_client_core::bench::BenchTap> {
        self.live.bench.borrow().clone()
    }

    /// Route a synthetic report through game input, the platform's `InputRouter` path (the
    /// automation driver's `input`). `None` when there is no game input to route it to.
    #[cfg(feature = "automation")]
    pub fn inject_input(&self, input: platform::Synthetic) -> Option<platform::Injected> {
        self.live.input.inject(input)
    }

    /// Whether this build can start a session (core's `can_start_sessions`).
    #[cfg(feature = "automation")]
    pub fn can_play(&self) -> bool {
        self.can_play
    }
}

/// Where a painted artwork came from ([`AppModel::art_painted`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtCache {
    Hit,
    Miss,
}

impl ArtCache {
    pub const fn as_str(self) -> &'static str {
        match self {
            ArtCache::Hit => "hit",
            ArtCache::Miss => "miss",
        }
    }
}

/// One artwork paint, as the automation driver reads it.
#[cfg(feature = "automation")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArtPaint {
    pub app_id: Uuid,
    pub cache: ArtCache,
    pub at: Instant,
}

/// Why a launch would be refused now: one is already out (Play pressed twice, from any page), or
/// a session is on screen. `None`: it may go.
/// [`launch_refusal`]'s answer while a session is on screen.
const SESSION_ON_SCREEN: &str = "a session is on screen";

fn launch_refusal(live: &Live, runtime: &dyn Runtime) -> Option<&'static str> {
    let published = runtime.snapshot();
    if live.launch_out(published.starts_finished) {
        return Some("a launch is already out");
    }
    if published.state.session_on_screen().is_some() {
        return Some(SESSION_ON_SCREEN);
    }
    None
}

/// The longest a launch holds Play without showing a session or a problem.
const LAUNCH_OUT_MAX: Duration = Duration::from_secs(180);

/// The place of a session start sent now: how many went before it. `published` is the runtime's
/// snapshot; it can count no more finished than were sent.
fn starts_before(runtime: &dyn Runtime, published: &crate::runtime::Published) -> u64 {
    let sent = runtime.starts_sent();
    debug_assert!(
        published.starts_finished <= sent,
        "{} session starts finished of {sent} sent",
        published.starts_finished
    );
    sent
}

/// A launch that is out: when it was asked for, and how many session starts had been sent before it
/// (`Runtime::starts_sent`).
#[derive(Clone, Copy)]
struct LaunchOut {
    asked: Instant,
    sent_before: u64,
}

/// A launch with no profile (the dev launch): the server starts its own pick, with a microphone
/// channel when this Mac can capture.
fn launch(runtime: &dyn Runtime, app_id: Uuid, microphone: bool) {
    runtime.dispatch(game::LaunchChoice::ServerDefault.action(app_id, microphone));
}

/// A timestamp a label off the session screen counts from (`AppModel::clock_turned`), UNIX ms.
#[derive(Debug, Clone, Copy)]
enum ClockAnchor {
    /// A run time in minutes ("24 min", "1h 5m"): turns every minute.
    RunTime(i64),
    /// An age ("5 minutes ago", "3 hours ago", "4 days ago"): turns every minute in its first
    /// hour, every hour in its first day, then every day.
    Age(i64),
}

impl ClockAnchor {
    const MINUTE: i64 = 60_000;
    const HOUR: i64 = 60 * Self::MINUTE;
    const DAY: i64 = 24 * Self::HOUR;

    /// Whether the label counted from this anchor reads differently at `now` than at `last`.
    fn turned(self, last: i64, now: i64) -> bool {
        let (at, unit) = match self {
            ClockAnchor::RunTime(at) => (at, Self::MINUTE),
            ClockAnchor::Age(at) => {
                let age = now - at;
                let unit = if age < Self::HOUR + Self::MINUTE {
                    Self::MINUTE
                } else if age < Self::DAY + Self::HOUR {
                    Self::HOUR
                } else {
                    Self::DAY
                };
                (at, unit)
            }
        };
        (now - at).div_euclid(unit) != (last - at).div_euclid(unit)
    }
}
