//! The model's wiring, with fakes and no window: the paths reviewers kept flagging as untested
//! while they lived in the macOS view. Every async result is held by [`QueuedHost`] or a
//! [`ScriptedRuntime`] until the test releases it, so "a late result arrives after the person
//! moved on" is a sequence the test writes out, not a race.

use quasar_client_core::sync::Mutex;
use quasar_client_core::timing::Duration;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};

use quasar_client_core::control::exchange::{Exchange, Sent};
use quasar_client_core::control::{
    ApiError, HttpMethod, HttpRequest, HttpResponse, HttpTransport, TransportBaseUrl,
};
use quasar_client_core::control_http::TransportFailure;
use quasar_client_core::media_candidate::{
    NativeSurface, NativeSurfaceKind, ServerPin, TrustPolicy, NATIVE_SURFACE_ABI_VERSION,
};
use quasar_client_core::player::{
    Account, AuthenticationState, HostHold, InputSink, PlayerAction, PlayerState, SessionToken,
    TokenExpiry,
};
use quasar_client_core::storage::{
    Attempt, ListStore, NewServer, SignInPort, Storage, StoredTrust,
};

use super::fixture::{FixtureControl, MemoryList, MemoryVault, TableReviewer, APPS};
use super::platform::{Clock, Device, GameInput, Host, Job, Lifecycle, Rect, RuntimeFactory};
use super::{
    AppModel, BackgroundBudget, Backgrounded, FocusTarget, Platform, QuitBudget, Release,
    VideoSurface,
};
use crate::device::{Decoders, DeviceFacts, Form};
use crate::local_jobs::{LocalJobs, QuitOrder, Refused};
use crate::runtime::{
    ControlPlane, PlayerRuntime, Published, Runtime, SessionRelease, WorkerJob, WorkerPlayer,
};
use crate::screens::{AddStep, Screen};
use crate::storage::{AnyList, AnyVault, AppStorage};

/// What happened, in order, across the fakes: `input.detach`, `rt1.shutdown`, `layer.replace`…
type Log = Rc<RefCell<Vec<String>>>;

fn entries(log: &Log) -> Vec<String> {
    log.borrow().clone()
}

// --- the host ------------------------------------------------------------------------------------

/// Holds every background job and timer until the test runs it.
#[derive(Default)]
struct QueuedHost {
    background: RefCell<VecDeque<Job>>,
    timers: RefCell<VecDeque<(Duration, Job)>>,
}

impl Host for QueuedHost {
    fn background(&self, job: Job) {
        self.background.borrow_mut().push_back(job);
    }
    fn after(&self, wait: Duration, job: Job) {
        self.timers.borrow_mut().push_back((wait, job));
    }
}

impl QueuedHost {
    /// Run every queued background job (its result goes to the model's channel).
    fn run_background(&self) -> usize {
        let jobs: Vec<Job> = self.background.borrow_mut().drain(..).collect();
        let count = jobs.len();
        for job in jobs {
            job();
        }
        count
    }

    /// Run the timers queued so far; their waits.
    fn run_timers(&self) -> Vec<Duration> {
        let timers: Vec<(Duration, Job)> = self.timers.borrow_mut().drain(..).collect();
        timers
            .into_iter()
            .map(|(wait, job)| {
                job();
                wait
            })
            .collect()
    }
}

struct FixedClock;

impl Clock for FixedClock {
    fn unix_ms(&self) -> i64 {
        1_800_000_000_000
    }
}

/// The rig's clock: [`FixedClock`]'s time until a test moves it.
struct SteppedClock(AtomicI64);

impl Default for SteppedClock {
    fn default() -> Self {
        SteppedClock(AtomicI64::new(FixedClock.unix_ms()))
    }
}

impl SteppedClock {
    fn advance(&self, by: Duration) {
        self.0.fetch_add(by.as_millis() as i64, Ordering::SeqCst);
    }
}

impl Clock for SteppedClock {
    fn unix_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// A device whose facts are always readable, decoding what the test says.
struct FakeDevice {
    decoders: Cell<Decoders>,
    form: Cell<Form>,
    pyrowave: Cell<crate::device::PyroWaveDecoder>,
}

impl Device for FakeDevice {
    fn facts(&self) -> Option<DeviceFacts> {
        Some(DeviceFacts {
            client_name: "photon-test".into(),
            os: quasar_client_core::capability::OsInfo {
                name: "testOS".into(),
                version: "1.0".into(),
                arch: "arm64".into(),
            },
            display: None,
        })
    }
    fn decoders(&self) -> Decoders {
        self.decoders.get()
    }
    fn pyrowave_decoder(&self) -> crate::device::PyroWaveDecoder {
        self.pyrowave.get()
    }
    fn form(&self) -> Form {
        self.form.get()
    }
}

// --- video and input -------------------------------------------------------------------------------

struct FakeVideo {
    log: Log,
    visible: Cell<bool>,
    size: Cell<Option<(u32, u32)>>,
    layers: Cell<u64>,
    /// The view is busy: it cannot forget its placement now.
    busy: Cell<bool>,
    /// The running display link's tick, to fire by hand.
    tick: RefCell<Option<Rc<dyn Fn()>>>,
}

impl VideoSurface for FakeVideo {
    fn set_visible(&self, visible: bool) {
        self.visible.set(visible);
    }
    /// A Wayland-kind surface: the model must hand it on untouched, whatever its kind.
    fn show_at(&self, rect: Rect, scale: f64) -> Option<NativeSurface> {
        self.visible.set(true);
        let size = ((rect.width * scale) as u32, (rect.height * scale) as u32);
        if self.size.replace(Some(size)) == Some(size) || size.0 == 0 {
            return None;
        }
        Some(NativeSurface {
            abi_version: NATIVE_SURFACE_ABI_VERSION,
            kind: NativeSurfaceKind::Wayland,
            handle: self.layers.get(),
            generation: 0,
            width_px: size.0,
            height_px: size.1,
        })
    }
    fn forget_placement(&self) -> bool {
        if self.busy.get() {
            return false;
        }
        self.size.set(None);
        true
    }
    fn replace_layer(&self) -> Box<dyn Any> {
        self.log.borrow_mut().push("layer.replace".into());
        self.layers.set(self.layers.get() + 1);
        self.size.set(None);
        Box::new(())
    }
    fn display_link(&self, fps: f32, tick: Box<dyn Fn()>) -> Box<dyn Any> {
        self.log.borrow_mut().push(format!("link.start {fps}"));
        *self.tick.borrow_mut() = Some(Rc::from(tick));
        Box::new(LinkHandle(Rc::clone(&self.log)))
    }
}

struct LinkHandle(Log);

impl Drop for LinkHandle {
    fn drop(&mut self) {
        self.0.borrow_mut().push("link.stop".into());
    }
}

struct FakeInput {
    log: Log,
    attached: RefCell<Option<Rc<dyn Fn()>>>,
    /// What core's cadence rule says.
    interval: Cell<Option<Duration>>,
    polls: Cell<usize>,
    /// The pads the UI reads (`read_ui_pads`); `None`: this platform reads none for the UI.
    ui_pads: RefCell<Option<Vec<quasar_client_core::input::GamepadSnapshot>>>,
    /// A controller's Home turns Couch mode on (`home_enters_couch`; tests clear it).
    pub(super) home_couch: Cell<bool>,
    /// Keyboard and mouse go to the game (tests set it).
    captured: Cell<bool>,
    /// The capture chord's modifiers were held (tests set it; taken once).
    pub(super) hint_recall: Cell<bool>,
    /// Physical controllers connected (the touch pad hides while there are any).
    physical: Cell<usize>,
    /// Captures asked for (`engage`).
    engages: Cell<usize>,
    /// Game input asked for the session's menu (tests set it; taken once).
    hud_request: Cell<bool>,
}

impl GameInput for FakeInput {
    fn on_attached(&self, attached: Rc<dyn Fn()>) {
        *self.attached.borrow_mut() = Some(attached);
    }
    fn install(&self, _: InputSink) {
        self.log.borrow_mut().push("input.install".into());
    }
    fn detach(&self) {
        self.log.borrow_mut().push("input.detach".into());
    }
    fn video_placed(&self, _: Rect, _: f64) {}
    fn set_window_key(&self, key: bool) {
        self.log.borrow_mut().push(format!("input.key {key}"));
    }
    fn follow_core(&self, _: Option<(u32, u32)>) {}
    fn engage(&self) {
        self.engages.set(self.engages.get() + 1);
    }
    fn captured(&self) -> bool {
        self.captured.get()
    }
    fn take_hint_recall(&self) -> bool {
        self.hint_recall.take()
    }
    fn poll_interval(&self) -> Option<Duration> {
        self.interval.get()
    }
    fn poll_gamepads(&self) -> Option<Duration> {
        self.polls.set(self.polls.get() + 1);
        self.interval.get()
    }
    fn reads_ui_pads(&self) -> bool {
        self.ui_pads.borrow().is_some()
    }
    fn home_enters_couch(&self) -> bool {
        self.home_couch.get()
    }
    fn set_pads_to_ui(&self, on: bool) {
        self.log.borrow_mut().push(format!("input.pads_to_ui {on}"));
    }
    fn read_ui_pads(&self) -> Vec<quasar_client_core::input::GamepadSnapshot> {
        self.ui_pads.borrow().clone().unwrap_or_default()
    }
    fn physical_pads(&self) -> usize {
        self.physical.get()
    }
    fn set_touch_pad(&self, pad: Option<quasar_client_core::input::GamepadSnapshot>) {
        let line = match pad {
            Some(pad) => format!(
                "input.touch_pad {:?} {}",
                pad.buttons.iter().map(|v| *v as u8).collect::<Vec<_>>(),
                pad.left_x
            ),
            None => "input.touch_pad none".to_owned(),
        };
        self.log.borrow_mut().push(line);
    }
    fn touch_pointer(&self, raw: &[quasar_client_core::input::RawInput]) {
        for event in raw {
            self.log
                .borrow_mut()
                .push(format!("input.pointer {event:?}"));
        }
    }
    fn summon_hud(&self) {
        self.log.borrow_mut().push("input.summon_hud".into());
    }
    fn take_hud_request(&self) -> bool {
        self.hud_request.take()
    }
}

// --- runtimes --------------------------------------------------------------------------------------

/// What a [`ScriptedRuntime`]'s worker jobs see as the player.
struct FakePlayer {
    origin: String,
    device_key: bool,
    /// What a sign-in or a restore does.
    attempt: Attempt,
    token: Option<SessionToken>,
    dispatched: Vec<String>,
    /// What ending the session finds and leaves, as the worker would report it.
    release: SessionRelease,
    /// Every `release_session`, with the deadline it was given.
    released_within: Vec<Duration>,
    /// What core's library says each app's favourite is after a `SetFavourite` (the test sets
    /// it: the toggle, or the old value for a refusal core rolled back).
    favourites: std::collections::HashMap<uuid::Uuid, bool>,
    /// Scripted answers, one per `SetFavourite`, oldest first: what core's library says for that
    /// app after it (when empty, `favourites` is left as the test set it).
    favourite_answers: VecDeque<bool>,
    /// What core's preferences say the default profile is after an `UpdateProfilePreferences`
    /// (`None`: the change failed). The test sets it.
    default_profile: Option<Option<String>>,
    /// What core's account state says after an account action (the HUD's answers).
    account: quasar_client_core::player::AccountState,
    /// What a `SwapApp` leaves: the phase and the problem (`swap_answer`).
    swap: (
        Option<quasar_client_core::player::PlaybackPhase>,
        Option<String>,
    ),
}

impl SignInPort for FakePlayer {
    fn server_origin(&self) -> Option<String> {
        Some(self.origin.clone())
    }
    fn has_device_key(&self) -> bool {
        self.device_key
    }
    fn restore(&mut self, token: &SessionToken) -> Attempt {
        if self.attempt == Attempt::SignedIn {
            self.token = Some(token.clone());
        }
        self.attempt.clone()
    }
    fn sign_in(&mut self, _: &str, _: &str) -> Attempt {
        if self.attempt == Attempt::SignedIn {
            self.token = Some(SessionToken {
                access_token: format!("token-for-{}", self.origin),
                expires_at_unix_ms: None,
            });
        }
        self.attempt.clone()
    }
    fn session_token(&self) -> Option<SessionToken> {
        self.token.clone()
    }
    fn revoke(&mut self) {
        self.token = None;
    }
}

impl WorkerPlayer for FakePlayer {
    fn dispatch(&mut self, action: PlayerAction) {
        if let PlayerAction::SetFavourite { app_id, .. } = &action {
            if let Some(answer) = self.favourite_answers.pop_front() {
                self.favourites.insert(*app_id, answer);
            }
        }
        self.dispatched.push(format!("{action:?}"));
    }

    fn release_session(&mut self, deadline: Duration) -> SessionRelease {
        self.released_within.push(deadline);
        self.release
    }

    fn favourite(&self, app_id: uuid::Uuid) -> Option<bool> {
        self.favourites.get(&app_id).copied()
    }

    fn default_profile(&self) -> Option<Option<String>> {
        self.default_profile.clone()
    }

    fn account(&self) -> quasar_client_core::player::AccountState {
        self.account.clone()
    }

    fn swap_answer(
        &self,
    ) -> (
        Option<quasar_client_core::player::PlaybackPhase>,
        Option<String>,
    ) {
        self.swap.clone()
    }
}

/// A worker that found a session and left the host holding nothing.
const RELEASED: SessionRelease = SessionRelease {
    had_session: true,
    hold: HostHold::Free,
};

/// A runtime whose worker runs only when the test says so, and whose published state the test
/// sets.
struct ScriptedRuntime {
    name: String,
    base_url: String,
    trust: TrustPolicy,
    device_key: Option<String>,
    log: Log,
    published: RefCell<Published>,
    jobs: RefCell<VecDeque<WorkerJob>>,
    player: RefCell<FakePlayer>,
    dispatched: RefCell<Vec<String>>,
    shut_down: Cell<bool>,
    finished: Cell<bool>,
    /// Every `wait_finished` quitting made: when, and with what budget.
    waits: RefCell<Vec<(quasar_client_core::timing::Instant, Duration)>>,
    /// Every surface attached, as the model handed it over.
    attached: RefCell<Vec<NativeSurface>>,
    /// Every capability report queued: the facts and the decoders it was asked for.
    reports: RefCell<Vec<(DeviceFacts, Decoders)>>,
    /// Every `reconfigure_surface`: width, height, generation.
    reconfigured: RefCell<Vec<(u32, u32, u64)>>,
    /// How many times a launch in flight was cancelled from the UI thread.
    launch_cancels: Cell<usize>,
    /// Every `set_present_pacing` and `present_tick`, in order: `pacing on`, `pacing off`, `tick`.
    presents: RefCell<Vec<&'static str>>,
    /// Refuse this many `set_present_pacing(true)` calls before accepting one.
    refuse_pacing: Cell<usize>,
    /// Actions that start a session, sent so far.
    starts_sent: Cell<u64>,
}

impl ScriptedRuntime {
    /// Run the queued worker jobs, as the worker does: none once shutdown has begun.
    fn run_jobs(&self) -> usize {
        let mut ran = 0;
        loop {
            if self.shut_down.get() {
                self.jobs.borrow_mut().clear();
                return ran;
            }
            let Some(job) = self.jobs.borrow_mut().pop_front() else {
                return ran;
            };
            job(&mut *self.player.borrow_mut());
            ran += 1;
        }
    }

    /// Run the oldest queued worker job only.
    fn run_one_job(&self) -> bool {
        let Some(job) = self.jobs.borrow_mut().pop_front() else {
            return false;
        };
        job(&mut *self.player.borrow_mut());
        true
    }

    /// The worker publishes `state`, with everything it was sent done.
    fn publish(&self, state: PlayerState) {
        self.publish_meanwhile(state);
        self.published.borrow_mut().starts_finished = self.starts_sent.get();
    }

    /// The worker publishes `state` (a heartbeat, another action's outcome) before it has run any
    /// session start sent since the last [`Self::publish`].
    fn publish_meanwhile(&self, state: PlayerState) {
        let mut published = self.published.borrow_mut();
        if *published.state != state {
            published.changes += 1;
        }
        published.state = Arc::new(state);
        published.publishes += 1;
    }

    /// The worker publishes `state` with the first `finished` session starts done, more being sent.
    fn publish_finished(&self, state: PlayerState, finished: u64) {
        self.publish_meanwhile(state);
        self.published.borrow_mut().starts_finished = finished;
    }

    fn sign_in_state(&self) {
        self.publish(signed_in());
    }
}

impl Runtime for ScriptedRuntime {
    fn base_url(&self) -> &str {
        &self.base_url
    }
    fn snapshot(&self) -> Published {
        self.published.borrow().clone()
    }
    fn dispatch(&self, action: PlayerAction) {
        self.starts_sent
            .set(self.starts_sent.get() + u64::from(action.starts_session()));
        self.dispatched.borrow_mut().push(format!("{action:?}"));
    }
    fn starts_sent(&self) -> u64 {
        self.starts_sent.get()
    }
    fn with_player(&self, job: WorkerJob) {
        self.jobs.borrow_mut().push_back(job);
    }
    fn report_capabilities(&self, facts: DeviceFacts, decoders: Decoders) {
        self.dispatched
            .borrow_mut()
            .push(format!("ReportCapabilities({decoders:?})"));
        self.reports.borrow_mut().push((facts, decoders));
    }
    fn last_transport_failure(&self) -> Option<TransportFailure> {
        None
    }
    fn take_input_sink(&self) -> Option<InputSink> {
        None
    }
    fn attach_surface(&self, surface: NativeSurface) {
        self.attached.borrow_mut().push(surface);
    }
    fn reconfigure_surface(&self, width_px: u32, height_px: u32, generation: u64) {
        self.reconfigured
            .borrow_mut()
            .push((width_px, height_px, generation));
    }
    fn set_present_pacing(&self, enabled: bool) -> Result<(), String> {
        if enabled && self.refuse_pacing.get() > 0 {
            self.refuse_pacing.set(self.refuse_pacing.get() - 1);
            self.presents.borrow_mut().push("pacing refused");
            return Err("refused".into());
        }
        self.presents
            .borrow_mut()
            .push(if enabled { "pacing on" } else { "pacing off" });
        Ok(())
    }
    fn present_tick(&self) -> Result<(), String> {
        self.presents.borrow_mut().push("tick");
        Ok(())
    }
    fn cancel_launch(&self) {
        self.launch_cancels.set(self.launch_cancels.get() + 1);
    }
    fn begin_shutdown(&self) {
        if !self.shut_down.replace(true) {
            self.log
                .borrow_mut()
                .push(format!("{}.shutdown", self.name));
        }
    }
    fn is_finished(&self) -> bool {
        self.finished.get()
    }
    fn wait_finished(&self, budget: Duration) -> bool {
        self.waits
            .borrow_mut()
            .push((quasar_client_core::timing::Instant::now(), budget));
        self.log.borrow_mut().push(format!("{}.wait", self.name));
        self.finished.get()
    }
    fn sign_out(&self, local: &LocalJobs, forget: Box<dyn FnOnce() + Send>) -> Result<(), Refused> {
        self.log
            .borrow_mut()
            .push(format!("{}.sign_out", self.name));
        let queued = local.run(forget);
        self.with_player(Box::new(|player| {
            if player.session_token().is_some() {
                player.dispatch(PlayerAction::SignOut);
            }
        }));
        queued
    }
}

/// Builds [`ScriptedRuntime`]s and keeps them for the test to drive.
struct ScriptedRuntimes {
    log: Log,
    made: RefCell<Vec<Rc<ScriptedRuntime>>>,
    /// What every new runtime's sign-in or restore does.
    attempt: RefCell<Attempt>,
    /// A lying factory: every runtime it builds answers for this address instead.
    lie: RefCell<Option<String>>,
    /// Whether its runtimes have a media engine.
    engine: Cell<bool>,
}

impl RuntimeFactory for ScriptedRuntimes {
    fn open(
        &self,
        server_url: &str,
        trust: TrustPolicy,
        device_key: Option<String>,
    ) -> Result<Rc<dyn Runtime>, String> {
        let base_url = quasar_client_core::server_url::connect_candidates(
            server_url,
            trust.allow_insecure_http,
        )
        .map_err(|error| error.to_string())?
        .remove(0);
        let base_url = self.lie.borrow().clone().unwrap_or(base_url);
        let name = format!("rt{}", self.made.borrow().len() + 1);
        self.log
            .borrow_mut()
            .push(format!("{name}.open {base_url}"));
        let runtime = Rc::new(ScriptedRuntime {
            name,
            player: RefCell::new(FakePlayer {
                origin: base_url.clone(),
                device_key: device_key.is_some(),
                attempt: self.attempt.borrow().clone(),
                token: None,
                dispatched: Vec::new(),
                release: RELEASED,
                released_within: Vec::new(),
                favourites: std::collections::HashMap::new(),
                favourite_answers: VecDeque::new(),
                default_profile: Some(None),
                account: Default::default(),
                swap: (None, None),
            }),
            base_url,
            trust,
            device_key,
            log: Rc::clone(&self.log),
            published: RefCell::new(Published {
                state: Arc::new(PlayerState::default()),
                publishes: 0,
                changes: 0,
                starts_finished: 0,
                at: quasar_client_core::timing::Instant::now(),
                steps_at: Default::default(),
                audio_holds: Default::default(),
                advertised: None,
            }),
            jobs: RefCell::default(),
            dispatched: RefCell::default(),
            shut_down: Cell::new(false),
            finished: Cell::new(false),
            waits: RefCell::default(),
            attached: RefCell::default(),
            reports: RefCell::default(),
            reconfigured: RefCell::default(),
            launch_cancels: Cell::new(0),
            presents: RefCell::default(),
            refuse_pacing: Cell::new(0),
            starts_sent: Cell::new(0),
        });
        self.made.borrow_mut().push(Rc::clone(&runtime));
        Ok(runtime)
    }

    fn media_engine(&self) -> bool {
        self.engine.get()
    }
}

fn signed_in() -> PlayerState {
    PlayerState {
        authentication: AuthenticationState::SignedIn {
            account: Account {
                id: uuid::Uuid::nil(),
                email: "alex@example.com".into(),
                username: "alex".into(),
            },
            expires_at_unix_ms: None,
            expiry: TokenExpiry::Fresh,
        },
        ..PlayerState::default()
    }
}

// --- the rig ---------------------------------------------------------------------------------------

struct Rig {
    model: AppModel,
    host: Rc<QueuedHost>,
    runtimes: Rc<ScriptedRuntimes>,
    reviewer: Arc<TableReviewer>,
    input: Rc<FakeInput>,
    video: Rc<FakeVideo>,
    device: Rc<FakeDevice>,
    log: Log,
    clock: Arc<SteppedClock>,
    /// The microphone's permission and the outputs (U12): never a real prompt.
    audio: crate::model::audio::FakeAudio,
}

const A: &str = "https://a.example:8443";
const B: &str = "https://b.example:8443";

/// Storage as a test wants it, built over a list the test can keep a handle on.
struct Store {
    vault: Arc<MemoryVault>,
    list: MemoryList,
    /// Every vault write takes [`SLOW_WRITE`] while set: a Keychain that is slow to delete.
    slow: Arc<AtomicBool>,
}

/// How long a slow vault write takes. A sign-out makes three of them, under one lock.
const SLOW_WRITE: Duration = Duration::from_millis(500);

impl Store {
    fn new() -> Self {
        Store {
            vault: Arc::new(MemoryVault::default()),
            list: MemoryList::default(),
            slow: Arc::default(),
        }
    }

    fn open(&self) -> AppStorage {
        Storage::open(
            AnyVault::new(SharedVault(Arc::clone(&self.vault), Arc::clone(&self.slow))),
            AnyList::new(self.list.clone()),
        )
    }

    /// Save a server as an earlier run's sign-in did, with `trust`, signed in.
    fn save(&self, url: &str, trust: StoredTrust) -> uuid::Uuid {
        let storage = self.open();
        let mut port = FakePlayer {
            origin: url.to_owned(),
            device_key: true,
            attempt: Attempt::SignedIn,
            token: None,
            dispatched: Vec::new(),
            release: RELEASED,
            released_within: Vec::new(),
            favourites: std::collections::HashMap::new(),
            favourite_answers: VecDeque::new(),
            default_profile: Some(None),
            account: Default::default(),
            swap: (None, None),
        };
        let quasar_client_core::storage::SignedIn::Yes { id, .. } = storage
            .add_after_sign_in(
                NewServer {
                    name: url.to_owned(),
                    url: url.to_owned(),
                    trust,
                },
                &mut port,
                quasar_client_core::storage::Credentials {
                    email: "alex@example.com".into(),
                    password: zeroize::Zeroizing::new("unused".into()),
                },
                false,
                FixedClock.unix_ms(),
            )
            .unwrap()
        else {
            panic!("not saved");
        };
        id
    }
}

/// The vault behind an `Arc`, so a test can open storage twice over the same items; its writes
/// are slow while the flag is set.
struct SharedVault(Arc<MemoryVault>, Arc<AtomicBool>);

impl SharedVault {
    fn write(&self) {
        if self.1.load(Ordering::SeqCst) {
            std::thread::sleep(SLOW_WRITE);
        }
    }
}

impl quasar_client_core::storage::SecretVault for SharedVault {
    fn get(
        &self,
        item: quasar_client_core::storage::VaultItem,
    ) -> Result<Option<zeroize::Zeroizing<Vec<u8>>>, quasar_client_core::storage::VaultError> {
        self.0.get(item)
    }
    fn set(
        &self,
        item: quasar_client_core::storage::VaultItem,
        value: &[u8],
    ) -> Result<(), quasar_client_core::storage::VaultError> {
        self.write();
        self.0.set(item, value)
    }
    fn add(
        &self,
        item: quasar_client_core::storage::VaultItem,
        value: &[u8],
    ) -> Result<(), quasar_client_core::storage::VaultError> {
        self.0.add(item, value)
    }
    fn delete(
        &self,
        item: quasar_client_core::storage::VaultItem,
    ) -> Result<(), quasar_client_core::storage::VaultError> {
        self.write();
        self.0.delete(item)
    }
}

fn pinned(sha: u8) -> StoredTrust {
    StoredTrust {
        leaf_sha256: Some([sha; 32]),
        lan_http_acknowledged: false,
    }
}

/// macOS's quit budget, and a background budget whose session part is short enough for a test to
/// wait it out. The storage part is only ever waited for until a slow sign-out has landed (1.5 s).
const TEST_LIFECYCLE: Lifecycle = Lifecycle {
    quit: QuitBudget::MACOS,
    background: BackgroundBudget {
        session: Duration::from_secs(1),
        storage: Duration::from_secs(5),
    },
};

/// "At once", on a machine that may be busy (#432). Half of the session's part of
/// [`TEST_LIFECYCLE`] and a third of a slow sign-out, so a call that waits for either is told
/// apart.
const AT_ONCE: Duration = Duration::from_millis(500);

impl Rig {
    fn new(store: &Store, reviewer: TableReviewer) -> Rig {
        Rig::new_with(store, reviewer, Form::Mac)
    }

    /// A rig whose device is a `form`.
    fn new_with(store: &Store, reviewer: TableReviewer, form: Form) -> Rig {
        Rig::built(store, reviewer, form, TEST_LIFECYCLE)
    }

    /// A rig whose platform gives these budgets.
    fn with_lifecycle(store: &Store, reviewer: TableReviewer, lifecycle: Lifecycle) -> Rig {
        Rig::built(store, reviewer, Form::Mac, lifecycle)
    }

    fn built(store: &Store, reviewer: TableReviewer, form: Form, lifecycle: Lifecycle) -> Rig {
        Rig::assembled(store, reviewer, form, lifecycle, (true, Decoders::Nothing))
    }

    /// A rig whose runtimes have a media engine or not, over a device decoding `decoders`.
    fn playing_with(
        store: &Store,
        reviewer: TableReviewer,
        engine: bool,
        decoders: Decoders,
    ) -> Rig {
        Rig::assembled(
            store,
            reviewer,
            Form::Phone,
            TEST_LIFECYCLE,
            (engine, decoders),
        )
    }

    fn assembled(
        store: &Store,
        reviewer: TableReviewer,
        form: Form,
        lifecycle: Lifecycle,
        engine_and_decoders: (bool, Decoders),
    ) -> Rig {
        Rig::assembled_over(store, reviewer, form, lifecycle, engine_and_decoders, None)
    }

    /// As [`Rig::assembled`], with `factory` building the runtimes in place of the scripted ones
    /// (`rig.runtime(n)` then has nothing to give).
    fn assembled_over(
        store: &Store,
        reviewer: TableReviewer,
        form: Form,
        lifecycle: Lifecycle,
        engine_and_decoders: (bool, Decoders),
        factory: Option<Rc<dyn RuntimeFactory>>,
    ) -> Rig {
        Rig::started(
            store,
            reviewer,
            form,
            lifecycle,
            engine_and_decoders,
            factory,
            None,
        )
    }

    /// A Mac that plays, started for `request`.
    fn launching(store: &Store, request: Option<crate::launch_link::LaunchRequest>) -> Rig {
        Rig::started(
            store,
            TableReviewer::default(),
            Form::Mac,
            TEST_LIFECYCLE,
            (true, Decoders::VideoToolbox),
            None,
            request,
        )
    }

    fn started(
        store: &Store,
        reviewer: TableReviewer,
        form: Form,
        lifecycle: Lifecycle,
        (engine, decoders): (bool, Decoders),
        factory: Option<Rc<dyn RuntimeFactory>>,
        request: Option<crate::launch_link::LaunchRequest>,
    ) -> Rig {
        let log: Log = Rc::default();
        let host = Rc::new(QueuedHost::default());
        let runtimes = Rc::new(ScriptedRuntimes {
            log: Rc::clone(&log),
            made: RefCell::default(),
            attempt: RefCell::new(Attempt::SignedIn),
            lie: RefCell::new(None),
            engine: Cell::new(engine),
        });
        let reviewer = Arc::new(reviewer);
        let input = Rc::new(FakeInput {
            log: Rc::clone(&log),
            attached: RefCell::default(),
            interval: Cell::new(None),
            polls: Cell::new(0),
            ui_pads: RefCell::new(None),
            home_couch: Cell::new(true),
            captured: Cell::new(false),
            hint_recall: Cell::new(false),
            physical: Cell::new(0),
            engages: Cell::new(0),
            hud_request: Cell::new(false),
        });
        let video = Rc::new(FakeVideo {
            log: Rc::clone(&log),
            visible: Cell::new(true),
            size: Cell::new(None),
            busy: Cell::new(false),
            layers: Cell::new(1),
            tick: RefCell::new(None),
        });
        let device = Rc::new(FakeDevice {
            decoders: Cell::new(decoders),
            form: Cell::new(form),
            pyrowave: Cell::new(crate::device::PyroWaveDecoder::NotYet),
        });
        let clock = Arc::new(SteppedClock::default());
        let audio = crate::model::audio::FakeAudio::default();
        let model = AppModel::new_launching(
            Platform {
                host: Rc::clone(&host) as Rc<dyn Host>,
                clock: Arc::clone(&clock) as Arc<dyn Clock>,
                runtimes: factory.unwrap_or_else(|| Rc::clone(&runtimes) as Rc<dyn RuntimeFactory>),
                reviewer: Arc::clone(&reviewer) as Arc<dyn super::Reviewer>,
                video: Rc::clone(&video) as Rc<dyn VideoSurface>,
                input: Rc::clone(&input) as Rc<dyn GameInput>,
                device: Rc::clone(&device) as Rc<dyn Device>,
                lifecycle,
                dev_login: false,
                artwork: None,
                audio: std::sync::Arc::new(audio.clone()),
                present: Default::default(),
            },
            Ok(store.open()),
            request,
        );
        Rig {
            model,
            host,
            runtimes,
            reviewer,
            input,
            video,
            device,
            log,
            clock,
            audio,
        }
    }

    fn runtime(&self, index: usize) -> Rc<ScriptedRuntime> {
        Rc::clone(&self.runtimes.made.borrow()[index])
    }

    fn runtime_count(&self) -> usize {
        self.runtimes.made.borrow().len()
    }

    /// Release every background job and act on what came back.
    fn background(&mut self) {
        self.host.run_background();
        self.model.drain();
    }

    /// Run runtime `index`'s worker jobs and act on what came back.
    fn worker(&mut self, index: usize) {
        self.runtime(index).run_jobs();
        self.model.drain();
    }

    /// Wait (bounded) for the storage thread, then act on what it sent.
    fn local(&mut self) {
        let started = quasar_client_core::timing::Instant::now();
        while started.elapsed() < Duration::from_secs(5) {
            if self.model.drain() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the storage thread sent nothing");
    }

    fn type_address(&mut self, address: &str) {
        self.model.address_changed(address);
        self.model.submit_address();
    }

    /// Add `url` (offered with fingerprint `sha`) through the review, up to the sign-in screen.
    fn add(&mut self, url: &str) {
        self.type_address(url);
        self.background(); // the review
        self.model.trust_certificate();
        self.background(); // the device key
    }

    fn sign_in(&mut self) {
        self.model.email_changed("alex@example.com");
        self.model.password_changed("correct horse");
        self.model.sign_in();
    }

    fn screen(&self) -> Screen {
        self.model.screen()
    }
}

/// The positions of `needle` in `log`.
fn position(log: &[String], needle: &str) -> usize {
    log.iter()
        .position(|entry| entry == needle)
        .unwrap_or_else(|| panic!("{needle} not in {log:?}"))
}

// --- epoch gating ----------------------------------------------------------------------------------

/// The Keychain reads for opening a saved server come back after the person has chosen to add a
/// server instead: nothing is opened.
#[test]
fn a_saved_server_read_that_returns_late_opens_nothing() {
    let store = Store::new();
    store.save(A, pinned(1));
    let mut rig = Rig::new(&store, TableReviewer::default());
    // Launch opens the server used last; its reads are held.
    assert!(matches!(
        rig.screen(),
        Screen::AddServer(crate::screens::AddServer {
            step: AddStep::Checking { .. },
            ..
        })
    ));
    rig.model.change_server();
    rig.model.add_server();
    rig.background();
    assert_eq!(rig.runtime_count(), 0, "a late read built a runtime");
    assert!(matches!(rig.screen(), Screen::AddServer(_)));
}

/// A certificate review that returns after Change server is dropped, and so is one superseded by
/// a second address.
#[test]
fn a_review_that_returns_late_is_dropped() {
    let store = Store::new();
    let reviewer = TableReviewer::default().offering(A, 1).offering(B, 2);
    let mut rig = Rig::new(&store, reviewer);
    rig.type_address(A);
    rig.model.change_server();
    rig.background();
    assert!(
        matches!(
            rig.screen(),
            Screen::AddServer(crate::screens::AddServer {
                step: AddStep::Entry { .. },
                ..
            })
        ),
        "the late review opened its dialog"
    );

    rig.type_address(A);
    rig.type_address(B);
    // B's review returns first, then A's: in queue order the last one acted on would be B's
    // whatever the epoch said.
    let newest = rig
        .host
        .background
        .borrow_mut()
        .pop_back()
        .expect("B's review");
    newest();
    rig.model.drain();
    rig.background();
    let Screen::AddServer(crate::screens::AddServer {
        step: AddStep::Review(offer),
        ..
    }) = rig.screen()
    else {
        panic!("no review");
    };
    assert_eq!(
        offer.base_url, B,
        "A's review was acted on after B's address"
    );
}

/// The device key read for a server the person trusted comes back after Change server: no
/// runtime is built.
#[test]
fn a_device_key_that_returns_late_builds_no_runtime() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.type_address(A);
    rig.background();
    rig.model.trust_certificate();
    rig.model.change_server();
    rig.background();
    assert_eq!(rig.runtime_count(), 0);
}

/// Sign in to slow server A, Change server, add server B: A's late "signed in" is not filed
/// under B, and B's own result is acted on.
#[test]
fn a_late_sign_in_from_a_replaced_runtime_is_dropped() {
    let store = Store::new();
    let mut rig = Rig::new(
        &store,
        TableReviewer::default().offering(A, 1).offering(B, 2),
    );
    rig.add(A);
    rig.sign_in();
    let a = rig.runtime(0);
    rig.model.change_server();
    rig.add(B);
    // A's worker runs its queued sign-in after all (as a blocked request would return): its
    // result is tagged with A's epoch.
    a.shut_down.set(false);
    rig.worker(0);
    let storage = store.open();
    assert!(
        storage.servers().iter().all(|server| server.url != B),
        "A's sign-in saved B"
    );
    rig.runtime(1).sign_in_state();
    rig.sign_in();
    rig.worker(1);
    assert!(storage_has(&store, B), "B's own sign-in was not saved");
}

fn storage_has(store: &Store, url: &str) -> bool {
    store
        .open()
        .servers()
        .iter()
        .any(|server| server.url == url)
}

/// A restore that finishes after the person opened the same server again (a second runtime for
/// it) says nothing about the second: only the epoch tells the two apart, since both are
/// `Restored(a)` while `a` is current.
#[test]
fn a_late_restore_from_a_replaced_runtime_is_dropped() {
    let store = Store::new();
    let a = store.save(A, pinned(1));
    let mut rig = Rig::new(&store, TableReviewer::default());
    rig.background(); // the launch opens A: the first runtime, its restore queued
    let first = rig.runtime(0);
    rig.model.change_server();
    rig.model.open_server(a);
    rig.background(); // A again: the second runtime, its restore queued
    assert_eq!(rig.runtime_count(), 2);
    assert!(rig.model.restoring);
    // The first runtime's restore runs late and reports `Restored(a)`.
    first.shut_down.set(false);
    first.run_jobs();
    rig.model.drain();
    assert!(
        rig.model.restoring,
        "the first runtime's restore ended the second's \"Checking the server\""
    );
    // The second runtime's own restore is acted on.
    rig.worker(1);
    assert!(
        !rig.model.restoring,
        "the second runtime's restore was dropped"
    );
}

/// An address nothing answers at says so in one plain sentence (§3.2); the socket's own words wait
/// under Details, which open and close.
#[test]
fn an_unreachable_server_says_a_plain_sentence_and_keeps_the_error_under_details() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default());
    rig.type_address(B);
    rig.background(); // the review: nothing answers
    let entry = |rig: &Rig| match rig.screen() {
        Screen::AddServer(crate::screens::AddServer {
            step:
                AddStep::Entry {
                    error,
                    detail,
                    details_open,
                },
            ..
        }) => (error, detail, details_open),
        other => panic!("not the address form: {other:?}"),
    };
    let (error, detail, open) = entry(&rig);
    assert_eq!(
        error.as_deref(),
        Some("Couldn't reach this server. Check the address and port, then try again.")
    );
    assert_eq!(detail.as_deref(), Some("connection refused (fixture)"));
    assert!(!open, "Details start closed");
    rig.model
        .activate(crate::elements::ADD_SERVER_DETAILS)
        .unwrap();
    assert!(entry(&rig).2, "Details open");
    rig.model
        .activate(crate::elements::ADD_SERVER_DETAILS)
        .unwrap();
    assert!(!entry(&rig).2, "and close");
}

/// A factory that hands back a runtime for another origin breaks `RuntimeFactory`'s contract:
/// the model shuts that runtime down unused, installs nothing, and says so, for a new server and
/// for a saved one.
#[test]
fn a_runtime_for_another_origin_is_refused() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    *rig.runtimes.lie.borrow_mut() = Some(B.into());
    rig.add(A);
    assert_eq!(rig.runtime_count(), 1);
    assert!(rig.runtime(0).shut_down.get(), "the lying runtime runs on");
    assert!(
        rig.model.runtime().is_none(),
        "the lying runtime was installed"
    );
    let Screen::AddServer(crate::screens::AddServer {
        step: AddStep::Entry {
            error: Some(error), ..
        },
        ..
    }) = rig.screen()
    else {
        panic!("not refused on the add screen: {:?}", rig.screen());
    };
    assert!(
        error.contains("b.example") && error.contains("a.example"),
        "{error}"
    );

    // A saved server, opened at launch.
    let store = Store::new();
    let a = store.save(A, pinned(1));
    let mut rig = Rig::new(&store, TableReviewer::default());
    *rig.runtimes.lie.borrow_mut() = Some(B.into());
    rig.background();
    assert!(rig.runtime(0).shut_down.get());
    assert!(rig.model.runtime().is_none());
    assert!(
        rig.runtime(0).jobs.borrow().is_empty(),
        "a restore was queued"
    );
    assert!(
        matches!(rig.screen(), Screen::Servers(_)),
        "{:?}",
        rig.screen()
    );
    assert!(
        rig.model
            .notes
            .notice()
            .is_some_and(|notice| notice.contains("b.example")),
        "not told"
    );
    let _ = a;
}

// --- notes ----------------------------------------------------------------------------------------

/// "Your saved sign-in was not used" shows when the restore leaves the person signed out and
/// opening said the sign-in was for another address; a sign-out clears "not remembered"; and
/// removing a server takes its notice with it.
#[test]
fn notes_are_cleared_on_restore_sign_out_and_remove() {
    // Restore: a server whose sign-in is stored for another address.
    let store = Store::new();
    // Public-root trust stores nothing, so only the sign-in is bound to the old address.
    let id = store.save(A, StoredTrust::default());
    move_server(&store, A, "https://a2.example:8443");
    let mut rig = Rig::new(&store, TableReviewer::default());
    *rig.runtimes.attempt.borrow_mut() = Attempt::Rejected;
    rig.background(); // opening
    rig.worker(0); // the restore: signed out
    let Screen::SignIn(sign_in) = rig.screen() else {
        panic!("not the sign-in screen: {:?}", rig.screen());
    };
    assert!(sign_in.saved_elsewhere, "the restore did not raise it");
    rig.model.email_changed("alex@example.com");
    rig.model.password_changed("pw");
    rig.model.sign_in();
    let Screen::SignIn(sign_in) = rig.screen() else {
        panic!();
    };
    assert!(!sign_in.saved_elsewhere, "submitting kept it");

    // Sign-out: a sign-in without a device key raised "not remembered"; signing out clears it.
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.type_address(A);
    rig.background();
    rig.model.trust_certificate();
    // The device key read fails: the runtime is built without one.
    rig.host.background.borrow_mut().clear();
    rig.model.handle(super::Event::DeviceKey {
        url: A.into(),
        trust: TrustPolicy::system_roots_only(),
        device_key: Err(quasar_client_core::storage::VaultError("locked".into())),
    });
    rig.runtime(0).player.borrow_mut().device_key = false;
    rig.sign_in();
    rig.worker(0);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    let Screen::Frame(library) = rig.screen() else {
        panic!("not the library: {:?}", rig.screen());
    };
    assert!(library.not_remembered.is_some(), "no device key, no alert");
    rig.model.sign_out();
    rig.runtime(0).publish(PlayerState::default());
    rig.model.tick();
    let Screen::SignIn(sign_in) = rig.screen() else {
        panic!();
    };
    assert!(!sign_in.not_remembered, "the alert outlived the sign-out");
    assert_eq!(sign_in.email, "alex@example.com", "the e-mail is kept");

    // Remove: a notice about one server goes when it is removed.
    let store = Store::new();
    let id_b = store.save(B, pinned(2));
    let _ = id;
    let mut rig = Rig::new(&store, TableReviewer::default());
    rig.background();
    rig.model.change_server();
    rig.model.notes.say_about(id_b, "b could not be opened");
    rig.model.ask_remove(id_b);
    assert_eq!(rig.model.take_focus(), Some(FocusTarget::Dialog));
    rig.model.confirm_remove();
    rig.local();
    let Screen::AddServer(_) = rig.screen() else {
        panic!("the list is empty, so adding: {:?}", rig.screen());
    };
    assert!(
        rig.model.notes.notice().is_none(),
        "the notice outlived the server"
    );
}

/// Rewrite the list so the entry saved for `from` is listed at `to`: its stored sign-in, pin and
/// acknowledgement stay bound to `from` inside the vault.
fn move_server(store: &Store, from: &str, to: &str) {
    let bytes = store.list.read().unwrap().unwrap();
    let text = String::from_utf8(bytes).unwrap().replace(from, to);
    store.list.write(text.as_bytes()).unwrap();
}

// --- saved servers --------------------------------------------------------------------------------

/// A saved server whose stored pin is for another address has its certificate reviewed again for
/// its listed address; what the person accepts is stored for that address before the restore.
#[test]
fn a_saved_server_with_trust_for_another_origin_is_reviewed_again() {
    let store = Store::new();
    let id = store.save(A, pinned(1));
    move_server(&store, A, B);
    let mut rig = Rig::new(&store, TableReviewer::default().offering(B, 2));
    rig.background(); // opening: trust for another address
    rig.background(); // the review, of B
    assert_eq!(rig.reviewer.asked.lock().unwrap().as_slice(), [B]);
    let Screen::AddServer(crate::screens::AddServer {
        step: AddStep::Review(offer),
        ..
    }) = rig.screen()
    else {
        panic!("no review: {:?}", rig.screen());
    };
    assert_eq!(offer.base_url, B);
    rig.model.trust_certificate();
    assert_eq!(rig.runtime_count(), 1);
    let runtime = rig.runtime(0);
    assert_eq!(runtime.base_url, B);
    assert_eq!(runtime.trust.pin, ServerPin::Leaf { sha256: [2; 32] });
    assert!(runtime.device_key.is_some());
    rig.worker(0);
    let opening = store.open().opening(id).unwrap();
    assert!(!opening.trust_for_another_address);
    assert_eq!(opening.trust, pinned(2));
}

/// The same for a plain-HTTP server: the LAN warning again, and Back returns to the list.
#[test]
fn a_saved_lan_server_with_trust_for_another_origin_asks_again() {
    let store = Store::new();
    store.save(
        "http://192.0.2.10:8080",
        StoredTrust {
            leaf_sha256: None,
            lan_http_acknowledged: true,
        },
    );
    move_server(&store, "http://192.0.2.10:8080", "http://192.0.2.11:8080");
    let mut rig = Rig::new(&store, TableReviewer::default());
    rig.background();
    assert!(matches!(
        rig.screen(),
        Screen::AddServer(crate::screens::AddServer {
            step: AddStep::LanWarning { .. },
            ..
        })
    ));
    rig.model.back();
    assert!(matches!(rig.screen(), Screen::Servers(_)));
    assert_eq!(rig.runtime_count(), 0);
}

/// Typing a saved server's address again, spelt differently, opens that entry with its stored
/// trust: no review, no second entry.
#[test]
fn an_already_saved_address_opens_the_saved_entry() {
    let store = Store::new();
    store.save(A, pinned(1));
    let mut rig = Rig::new(&store, TableReviewer::default());
    rig.model.change_server();
    rig.model.add_server();
    rig.type_address("HTTPS://A.EXAMPLE:8443/");
    rig.background();
    assert!(
        rig.reviewer.asked.lock().unwrap().is_empty(),
        "reviewed again"
    );
    assert_eq!(rig.runtime_count(), 1);
    assert_eq!(
        rig.runtime(0).trust.pin,
        ServerPin::Leaf { sha256: [1; 32] }
    );
    rig.worker(0);
    assert_eq!(store.open().servers().len(), 1);
}

// --- retiring ---------------------------------------------------------------------------------------

/// Every path that replaces or closes a runtime retires it with game input detached first, and
/// hands the view a fresh layer.
#[test]
fn every_replacing_path_retires_the_runtime_with_input_detached_first() {
    let store = Store::new();
    let a = store.save(A, pinned(1));
    let b = store.save(B, pinned(2));
    let mut rig = Rig::new(
        &store,
        TableReviewer::default().offering("https://c.example:8443", 3),
    );
    rig.background(); // the launch opens B (used last)
    assert_eq!(rig.runtime_count(), 1);

    let check = |rig: &Rig, runtime: &str| {
        let log = entries(&rig.log);
        let shutdown = position(&log, &format!("{runtime}.shutdown"));
        assert_eq!(
            log[shutdown - 1],
            "input.detach",
            "{runtime}: input not detached first: {log:?}"
        );
        assert_eq!(log[shutdown + 1], "layer.replace", "{log:?}");
    };

    // Change server.
    rig.model.change_server();
    check(&rig, "rt1");
    // Opening another saved server.
    rig.model.open_server(a);
    rig.background();
    rig.model.open_server(b);
    check(&rig, "rt2");
    rig.background();
    // Adding a new server (the pending read retires it).
    rig.type_address("https://c.example:8443");
    rig.background();
    rig.model.trust_certificate();
    check(&rig, "rt3");
    rig.background();
    // Quitting.
    rig.model.quit_handle().quit();
    check(&rig, "rt4");
    assert_eq!(rig.runtime_count(), 4);
}

/// A retired runtime and its layer are kept until its worker has finished and nothing else holds
/// it, then reaped by the refresh. Each condition holds it back on its own.
#[test]
fn a_retired_runtime_is_reaped_only_when_finished() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    // Only the model holds the runtime; the test watches it without counting.
    let first = Rc::downgrade(&rig.runtime(0));
    rig.runtimes.made.borrow_mut().clear();
    rig.model.change_server();
    assert_eq!(rig.model.live.retiring.borrow().len(), 1);
    rig.model.tick();
    assert_eq!(
        rig.model.live.retiring.borrow().len(),
        1,
        "reaped unfinished"
    );
    let held = first.upgrade().expect("parked");
    held.finished.set(true);
    rig.model.tick();
    assert_eq!(
        rig.model.live.retiring.borrow().len(),
        1,
        "reaped while something else still holds it"
    );
    drop(held);
    rig.model.tick();
    assert!(rig.model.live.retiring.borrow().is_empty());
    assert!(
        first.upgrade().is_none(),
        "the runtime outlived its reaping"
    );
}

// --- the controller poll -------------------------------------------------------------------------

/// The poll starts when core's rule asks for one, reschedules at its cadence, stops when the rule
/// says so, and a tick from a poll stopped by a runtime change does nothing.
#[test]
fn the_controller_poll_starts_and_stops_with_cores_rule() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    // No interval: a published state starts nothing.
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    assert!(rig.host.timers.borrow().is_empty());

    // core asks for a poll (a session, the gate open, the window key).
    rig.input.interval.set(Some(Duration::from_millis(8)));
    rig.model.window_key_changed(true);
    assert_eq!(
        rig.host.run_timers(),
        [Duration::ZERO],
        "first poll at once"
    );
    rig.model.drain();
    assert_eq!(rig.input.polls.get(), 1);
    assert_eq!(rig.host.run_timers(), [Duration::from_millis(8)]);
    rig.model.drain();
    assert_eq!(rig.input.polls.get(), 2);
    // Already running: another start does not double it.
    rig.model.window_key_changed(true);
    assert_eq!(rig.host.timers.borrow().len(), 1);

    // The rule stops it.
    rig.input.interval.set(None);
    rig.host.run_timers();
    rig.model.drain();
    assert_eq!(rig.input.polls.get(), 3);
    assert!(rig.host.timers.borrow().is_empty(), "kept polling");

    // Running again, then the runtime goes: the pending tick does nothing.
    rig.input.interval.set(Some(Duration::from_millis(8)));
    rig.model.window_key_changed(true);
    rig.model.change_server();
    rig.host.run_timers();
    rig.model.drain();
    assert_eq!(rig.input.polls.get(), 3, "a stopped poll polled");
}

/// A tick from a poll that a runtime change stopped does nothing even once a new poll is running:
/// `running` is true again by then, so only the generation tells the old tick from the new.
#[test]
fn a_tick_from_a_stopped_poll_does_not_poll_once_a_new_poll_runs() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    rig.input.interval.set(Some(Duration::from_millis(8)));
    rig.model.window_key_changed(true); // a tick queued for this poll
    let old_tick = rig.host.timers.borrow_mut().pop_front().expect("a tick");
    rig.model.change_server(); // the poll stops: a new generation, not running
    rig.model.window_key_changed(true); // a new poll: running, its own tick queued
    assert_eq!(rig.host.timers.borrow().len(), 1, "the new poll's tick");
    // Only the old tick fires.
    (old_tick.1)();
    rig.model.drain();
    assert_eq!(rig.input.polls.get(), 0, "the stopped poll's tick polled");
    // The new poll's own tick polls.
    rig.host.run_timers();
    rig.model.drain();
    assert_eq!(rig.input.polls.get(), 1, "the new poll's tick did not poll");
}

/// Game input built inside a layout starts the poll through the model's channel.
#[test]
fn game_input_attached_in_a_layout_starts_the_poll() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default());
    rig.input.interval.set(Some(Duration::from_millis(8)));
    let attached = rig.input.attached.borrow().clone().expect("hook installed");
    attached();
    rig.host.run_timers(); // the wake-up
    rig.model.drain();
    assert_eq!(
        rig.host.run_timers(),
        [Duration::ZERO],
        "the poll did not start"
    );
}

// --- sign-in edge, video ------------------------------------------------------------------------

/// What a runtime was asked to do after a sign-in, in order: the library loads and the capability
/// reports.
fn after_sign_in(runtime: &ScriptedRuntime) -> Vec<String> {
    runtime
        .dispatched
        .borrow()
        .iter()
        .filter_map(|action| {
            if action.starts_with("LoadLibrary") {
                Some("LoadLibrary".to_owned())
            } else if action.starts_with("ReportCapabilities") {
                Some(action.clone())
            } else {
                None
            }
        })
        .collect()
}

/// Every sign-in: the library, then the capability report, once per signed-in edge. Again after a
/// sign-out and a second sign-in in the same run, and for the next runtime's sign-in.
#[test]
fn every_sign_in_loads_the_library_then_reports_capabilities_once() {
    let store = Store::new();
    let mut rig = Rig::new(
        &store,
        TableReviewer::default().offering(A, 1).offering(B, 2),
    );
    rig.add(A);
    let runtime = rig.runtime(0);
    runtime.sign_in_state();
    rig.model.tick();
    runtime.sign_in_state();
    rig.model.tick();
    let once = ["LoadLibrary", "ReportCapabilities(Nothing)"];
    assert_eq!(after_sign_in(&runtime), once);

    // Sign out, then in again, in the same run.
    rig.model.sign_out();
    runtime.publish(PlayerState::default());
    rig.model.tick();
    assert_eq!(
        after_sign_in(&runtime),
        once,
        "the sign-out loaded something"
    );
    runtime.sign_in_state();
    rig.model.tick();
    assert_eq!(after_sign_in(&runtime), [once, once].concat());

    // The next runtime: its sign-in is its own edge.
    rig.model.change_server();
    rig.add(B);
    let next = rig.runtime(1);
    next.sign_in_state();
    rig.model.tick();
    assert_eq!(after_sign_in(&next), once, "the next runtime's sign-in");
}

/// The capability report decodes what the platform's device says: a build with no media engine
/// reports no codec and no decode height, and the macOS engine reports core's VideoToolbox
/// truths. The model never picks the decoders itself.
#[test]
fn the_capability_report_decodes_what_the_device_says() {
    use quasar_client_core::capability::{CodecMap, Measurements};
    fn h264_only(max_height: u32) -> quasar_client_core::capability::HardwareDecode {
        quasar_client_core::capability::HardwareDecode {
            h264: true,
            hevc: false,
            av1: false,
            max_height,
        }
    }
    /// Android's report is core's to make, on Android alone: here it stands for one of 720 lines.
    fn at_720(
        facts: DeviceFacts,
        measured: Measurements,
    ) -> quasar_client_core::capability::Capabilities {
        quasar_client_core::capability::Capabilities::linux_gstreamer(
            facts.client_name,
            facts.os,
            facts.display,
            measured,
            Vec::new(),
            h264_only(720),
        )
    }
    for decoders in [
        Decoders::Nothing,
        Decoders::VideoToolbox,
        Decoders::MediaCodec(crate::device::MediaCodecReport {
            first: at_720,
            again: at_720,
        }),
        Decoders::Hardware(crate::device::HardwareProbe(h264_only)),
        Decoders::Browser(crate::device::BrowserCodecs::default()),
    ] {
        let store = Store::new();
        let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
        rig.device.decoders.set(decoders);
        rig.add(A);
        let runtime = rig.runtime(0);
        runtime.sign_in_state();
        rig.model.tick();
        let reports = runtime.reports.borrow().clone();
        assert_eq!(reports.len(), 1, "{decoders:?}");
        let (facts, asked) = reports[0].clone();
        assert_eq!(asked, decoders);
        assert_eq!(facts.client_name, "photon-test");
        let report = asked.report(facts, Measurements::unmeasured());
        match decoders {
            Decoders::Nothing => {
                assert_eq!(
                    report.codecs(),
                    CodecMap {
                        h264: false,
                        hevc: false,
                        av1: false,
                        vp9: false
                    }
                );
                assert_eq!(report.decode_heights(), [0, 0, 0]);
            }
            Decoders::VideoToolbox | Decoders::Hardware(_) => {
                assert!(report.codecs().h264);
                assert_eq!(report.decode_heights()[0], 2160);
            }
            // What the device proved, and no height of the shell's own.
            Decoders::MediaCodec(_) => {
                assert!(report.codecs().h264);
                assert_eq!(report.decode_heights()[0], 720);
            }
            Decoders::Browser(_) => {
                assert!(report.codecs().h264);
                assert!(!report.codecs().hevc);
            }
        }
    }
}

/// The video view is hidden outside a session; the layer is attached on the first size the
/// surface reports, once, and every later size change reconfigures it with a new generation.
#[test]
fn the_video_surface_follows_the_session_view() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    assert!(!rig.video.visible.get(), "visible at start");
    rig.add(A);
    let runtime = rig.runtime(0);
    let place = rig.model.video_hook();
    let rect = |width, height| Rect {
        x: 0.0,
        y: 40.0,
        width,
        height,
    };
    place(rect(800.0, 450.0), 2.0);
    place(rect(800.0, 450.0), 2.0);
    let first = NativeSurface {
        abi_version: NATIVE_SURFACE_ABI_VERSION,
        kind: NativeSurfaceKind::Wayland,
        handle: 1,
        generation: 0,
        width_px: 1600,
        height_px: 900,
    };
    assert_eq!(
        runtime.attached.borrow().as_slice(),
        [first],
        "the surface reached the runtime changed"
    );
    assert!(
        runtime.reconfigured.borrow().is_empty(),
        "an unchanged size"
    );
    place(rect(1000.0, 500.0), 2.0);
    assert_eq!(rig.host.run_timers(), [super::SURFACE_SETTLE]);
    rig.model.drain();
    place(rect(640.0, 360.0), 2.0);
    rig.host.run_timers();
    rig.model.drain();
    assert_eq!(
        runtime.attached.borrow().as_slice(),
        [first],
        "attached again"
    );
    assert_eq!(
        runtime.reconfigured.borrow().as_slice(),
        [(2000, 1000, 1), (1280, 720, 2)]
    );
    let _ = rig.screen();
    assert!(!rig.video.visible.get(), "shown without a session");
}

/// #224: a window animating to size lays the video out once per frame. The engine is not rebound
/// per frame (41 times in the first-launch log, and the picture flickered). The burst's first
/// growing change rebinds at once, so full screen is sharp from its first frames; the rest wait,
/// and the settled size lands last, once the size has gone quiet: at most 2 rebinds.
#[test]
fn a_window_animating_to_size_rebinds_the_surface_at_most_twice() {
    let store = Store::new();
    let (mut rig, runtime) = rig_with_a_session(&store);
    rig.host.run_timers();
    let place = rig.model.video_hook();
    let rect = |width: f64| Rect {
        x: 0.0,
        y: 0.0,
        width,
        height: width * 9.0 / 16.0,
    };
    place(rect(720.0), 2.0);
    assert_eq!(runtime.attached.borrow().len(), 1);
    // 40 animation frames from 720 to 1512 points wide (1440 → 3024 backing pixels), before any
    // settle timer can fire.
    for frame in 1..=40 {
        place(rect(720.0 + 792.0 * f64::from(frame) / 40.0), 2.0);
    }
    assert_eq!(
        runtime.reconfigured.borrow().as_slice(),
        [(1479, 832, 1)],
        "the burst's first, growing change rebinds at once; the rest wait"
    );
    assert_eq!(
        rig.host.run_timers().len(),
        40,
        "one settle timer per change"
    );
    rig.model.drain();
    let rebinds = runtime.reconfigured.borrow().clone();
    assert!(rebinds.len() <= 2, "{rebinds:?}");
    assert_eq!(
        rebinds.last(),
        Some(&(3024, 1701, 2)),
        "the settled size last"
    );
    // Settled and unchanged: nothing more.
    place(rect(1512.0), 2.0);
    rig.host.run_timers();
    rig.model.drain();
    assert_eq!(runtime.reconfigured.borrow().len(), 2);
    // A window shrinking (leaving full screen) does not rebind until it settles.
    place(rect(1200.0), 2.0);
    place(rect(900.0), 2.0);
    assert_eq!(runtime.reconfigured.borrow().len(), 2, "a shrink waits");
    rig.host.run_timers();
    rig.model.drain();
    assert_eq!(runtime.reconfigured.borrow().last(), Some(&(1800, 1012, 3)));
}

/// #330: present pacing is armed at the first display tick after the layer attaches, while the
/// session is still connecting, as the macOS shell does; not at `Playing`. It is armed again once
/// per phase (the engine drops it until it has a session), not on every tick, and turned off
/// before the link goes.
#[test]
fn pacing_is_armed_at_the_first_tick_after_the_layer_attaches_before_playing() {
    use quasar_client_core::player::PlaybackPhase;
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    let runtime = rig.runtime(0);
    runtime.jobs.borrow_mut().clear();
    let phase = |phase| {
        let mut state = playing();
        state.session.as_mut().expect("a session").phase = phase;
        state
    };
    let tick = || {
        let tick = rig.video.tick.borrow().clone().expect("a display link");
        tick();
    };
    runtime.publish(phase(PlaybackPhase::Connecting));
    rig.model.tick();
    tick();
    assert_eq!(
        runtime.presents.borrow().as_slice(),
        ["tick"],
        "no pacing before the layer is attached"
    );
    runtime.presents.borrow_mut().clear();
    let place = rig.model.video_hook();
    place(
        Rect {
            x: 0.0,
            y: 40.0,
            width: 800.0,
            height: 450.0,
        },
        2.0,
    );
    tick();
    tick();
    assert_eq!(
        runtime.presents.borrow().as_slice(),
        ["pacing on", "tick", "tick"],
        "armed at the first tick after the attach, while connecting"
    );
    runtime.presents.borrow_mut().clear();
    runtime.publish(phase(PlaybackPhase::WaitingForFirstFrame));
    rig.model.tick();
    tick();
    runtime.publish(phase(PlaybackPhase::Playing));
    rig.model.tick();
    tick();
    tick();
    assert_eq!(
        runtime.presents.borrow().as_slice(),
        ["pacing on", "tick", "pacing on", "tick", "tick"],
        "armed again once per phase"
    );
    runtime.presents.borrow_mut().clear();
    runtime.publish(signed_in());
    rig.model.tick();
    assert_eq!(
        runtime.presents.borrow().as_slice(),
        ["pacing off"],
        "off before the link goes"
    );
    assert_eq!(
        entries(&rig.log).last().map(String::as_str),
        Some("link.stop")
    );
}

/// Before the engine has attached for the session (so before it is configured), a tick does not
/// ask for pacing: the engine would refuse it, and each refusal was logged (council round 2,
/// about 30 lines a launch).
#[test]
fn pacing_waits_for_the_engine_to_attach() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    let runtime = rig.runtime(0);
    runtime.jobs.borrow_mut().clear();
    let mut state = playing();
    if let Some(session) = state.session.as_mut() {
        session.progress.attaches = 0;
    }
    runtime.publish(state);
    rig.model.tick();
    let place = rig.model.video_hook();
    place(
        Rect {
            x: 0.0,
            y: 40.0,
            width: 800.0,
            height: 450.0,
        },
        2.0,
    );
    runtime.presents.borrow_mut().clear();
    let tick = || {
        let tick = rig.video.tick.borrow().clone().expect("a display link");
        tick();
    };
    tick();
    tick();
    assert_eq!(runtime.presents.borrow().as_slice(), ["tick", "tick"]);
    runtime.presents.borrow_mut().clear();
    runtime.publish(playing());
    rig.model.tick();
    tick();
    assert_eq!(
        runtime.presents.borrow().as_slice(),
        ["pacing on", "tick"],
        "armed at the first tick once it has attached"
    );
}

/// A refused `set_present_pacing(true)` is tried again at the next tick, not given up until the
/// phase changes (#368 review).
#[test]
fn a_refused_pacing_request_is_retried_at_the_next_tick() {
    let store = Store::new();
    let (rig, runtime) = rig_with_a_session(&store);
    runtime.refuse_pacing.set(1);
    let place = rig.model.video_hook();
    place(
        Rect {
            x: 0.0,
            y: 40.0,
            width: 800.0,
            height: 450.0,
        },
        2.0,
    );
    runtime.presents.borrow_mut().clear();
    let tick = || {
        let tick = rig.video.tick.borrow().clone().expect("a display link");
        tick();
    };
    tick();
    tick();
    tick();
    assert_eq!(
        runtime.presents.borrow().as_slice(),
        ["pacing refused", "tick", "pacing on", "tick", "tick"]
    );
}

/// Core puts every fresh launch on a headless surface and waits for the shell to attach one: once
/// a session has left the screen, the next session's first layout attaches the layer again (not
/// only a resize), so a second launch does not wait out core's 3 s surface grace.
#[test]
fn each_session_attaches_the_surface_again() {
    let store = Store::new();
    let (mut rig, runtime) = rig_with_a_session(&store);
    let place = rig.model.video_hook();
    let rect = Rect {
        x: 0.0,
        y: 40.0,
        width: 800.0,
        height: 450.0,
    };
    place(rect, 2.0);
    assert_eq!(runtime.attached.borrow().len(), 1);
    runtime.publish(signed_in());
    rig.model.tick();
    runtime.publish(playing());
    rig.model.tick();
    place(rect, 2.0);
    assert_eq!(
        runtime.attached.borrow().len(),
        2,
        "the next session attaches its surface again"
    );

    // The view busy when the session goes: the model keeps owing the attach and asks again at
    // the next refresh, rather than ending up with a view that answers "unchanged".
    runtime.publish(signed_in());
    rig.video.busy.set(true);
    rig.model.tick();
    rig.video.busy.set(false);
    rig.model.tick();
    runtime.publish(playing());
    rig.model.tick();
    place(rect, 2.0);
    assert_eq!(
        runtime.attached.borrow().len(),
        3,
        "attached again after a busy view"
    );
}

/// What the screens say about this device comes from the platform's `Device`: on an Apple TV the
/// "not remembered" alert and a finished sign-out speak of this Apple TV, and the view is told the
/// form for the screens' own words (`Ui::form`).
#[test]
fn the_screens_speak_of_the_platforms_device() {
    let store = Store::new();
    let mut rig = Rig::new_with(&store, TableReviewer::default().offering(A, 1), Form::Tv);
    assert_eq!(rig.model.form(), Form::Tv);
    rig.type_address(A);
    rig.background();
    rig.model.trust_certificate();
    // The device key read fails: a sign-in now will not be kept.
    rig.host.background.borrow_mut().clear();
    rig.model.handle(super::Event::DeviceKey {
        url: A.into(),
        trust: TrustPolicy::system_roots_only(),
        device_key: Err(quasar_client_core::storage::VaultError("locked".into())),
    });
    rig.runtime(0).player.borrow_mut().device_key = false;
    rig.sign_in();
    rig.worker(0);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    let Screen::Frame(library) = rig.screen() else {
        panic!("not the library: {:?}", rig.screen());
    };
    assert_eq!(
        library.not_remembered.as_deref(),
        Some(
            "This Apple TV's keychain could not be used, so you will need to sign in again next \
             time."
        )
    );
    rig.model.handle(super::Event::SignOutsFinished(vec![
        store.open().servers()[0].id,
    ]));
    let notice = rig.model.notes.notice().expect("said").to_owned();
    assert!(notice.contains("left behind on this Apple TV"), "{notice}");
    assert!(!notice.contains("Mac"), "{notice}");
}

// --- leaving the foreground, quitting -------------------------------------------------------------

/// `state` with the launch of `app` answered and ended (stopped, no problem): what core publishes
/// for a launch that came and went, so the loader shown from the press goes.
fn ended_launch(mut state: PlayerState, app: u128) -> PlayerState {
    let mut session = playing().session.expect("a session");
    session.app_id = uuid::Uuid::from_u128(app);
    session.phase = quasar_client_core::player::PlaybackPhase::Stopped;
    session.progress.launch = 1;
    state.session = Some(session);
    state
}

/// A session on screen, as core publishes one playing.
fn playing() -> PlayerState {
    use quasar_client_core::player::{ActiveSession, PlaybackPhase};
    let mut state = signed_in();
    state.session = Some(ActiveSession {
        id: None,
        app_id: uuid::Uuid::nil(),
        phase: PlaybackPhase::Playing,
        server_state: None,
        stream: None,
        state_detail: None,
        reconnect_attempt: 0,
        next_attempt_at_ms: None,
        recovery: Default::default(),
        microphone: false,
        stream_health: quasar_client_core::stream_health::StreamHealth::default(),
        background_media_active: false,
        audio_output: None,
        microphone_available: true,
        progress: Default::default(),
        decoded_codec: None,
        transport_fallback: None,
        swap_target: None,
        started_at_unix_ms: None,
    });
    // Its engine has attached (a session past launch has).
    if let Some(session) = state.session.as_mut() {
        session.progress.attaches = 1;
    }
    state
}

/// A rig signed in to A with a session playing.
fn rig_with_a_session(store: &Store) -> (Rig, Rc<ScriptedRuntime>) {
    let mut rig = Rig::new(store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    let runtime = rig.runtime(0);
    runtime.jobs.borrow_mut().clear();
    runtime.publish(playing());
    rig.model.tick();
    (rig, runtime)
}

/// Leaving the foreground with a session on screen cancels any launch in flight, asks the worker
/// to end and release the session, and waits for the worker's answer: the wait does not return
/// until the worker has run, and then reports what it left.
#[test]
fn leaving_the_foreground_asks_the_worker_to_release_and_waits_for_its_answer() {
    let store = Store::new();
    let (mut rig, runtime) = rig_with_a_session(&store);
    let backgrounding = rig.model.entered_background();
    assert_eq!(
        runtime.launch_cancels.get(),
        1,
        "a launch in flight is cancelled"
    );
    let waiting = std::thread::spawn(move || backgrounding.wait());
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        !waiting.is_finished(),
        "returned before the worker released the session"
    );
    assert_eq!(runtime.run_jobs(), 1, "no release to wait on was queued");
    let outcome = waiting.join().unwrap();
    assert_eq!(
        outcome,
        Backgrounded {
            session: Release::Released,
            storage_written: true,
        }
    );
    let given = runtime.player.borrow().released_within.clone();
    assert_eq!(given.len(), 1);
    assert!(
        given[0] <= TEST_LIFECYCLE.background.session,
        "the worker was given more than the session budget: {given:?}"
    );
}

/// What the worker reports is what the wait reports: a host that still holds the session when the
/// worker ran out of time is not "released", and neither is one core stopped trying to release.
#[test]
fn the_wait_reports_what_the_worker_left_not_that_it_ran() {
    for (release, expected) in [
        (RELEASED, Release::Released),
        (
            SessionRelease {
                had_session: true,
                hold: HostHold::Held,
            },
            Release::NotReleased,
        ),
        (
            SessionRelease {
                had_session: true,
                hold: HostHold::Unconfirmed,
            },
            Release::Unconfirmed,
        ),
        (
            SessionRelease {
                had_session: false,
                hold: HostHold::Free,
            },
            Release::NoSession,
        ),
    ] {
        let store = Store::new();
        let (mut rig, runtime) = rig_with_a_session(&store);
        runtime.player.borrow_mut().release = release;
        let backgrounding = rig.model.entered_background();
        runtime.run_jobs();
        assert_eq!(backgrounding.wait().session, expected, "{release:?}");
    }
}

/// A release the worker never gets to does not hold up the caller: `entered_background` returns
/// at once on the UI thread, even with a slow storage change queued, and the wait gives up at the
/// platform's budget saying so.
#[test]
fn a_slow_release_does_not_block_the_caller() {
    let store = Store::new();
    let a = store.save(A, pinned(1));
    let mut rig = Rig::new(&store, TableReviewer::default());
    rig.background(); // the launch opens A
    let runtime = rig.runtime(0);
    runtime.jobs.borrow_mut().clear();
    runtime.publish(playing());
    rig.model.tick();
    store.slow.store(true, Ordering::SeqCst);
    rig.model.sign_out(); // a slow Keychain delete queued
    let started = quasar_client_core::timing::Instant::now();
    let backgrounding = rig.model.entered_background();
    assert!(
        started.elapsed() < AT_ONCE,
        "the UI thread waited {:?}",
        started.elapsed()
    );
    let started = quasar_client_core::timing::Instant::now();
    let outcome = std::thread::spawn(move || backgrounding.wait())
        .join()
        .unwrap();
    assert_eq!(outcome.session, Release::NotReleased);
    let took = started.elapsed();
    assert!(took < TEST_LIFECYCLE.background.total(), "waited {took:?}");
    // The sign-out still reached the vault meanwhile.
    assert!(outcome.storage_written);
    assert!(!store.open().has_sign_in(a).unwrap());
}

/// Signed in, nothing on screen: a launch may still be in flight and unpublished, so the worker
/// is still asked (and the launch cancelled). It finds nothing to release and says so.
#[test]
fn a_launch_in_flight_is_stopped_though_no_snapshot_shows_it() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    let runtime = rig.runtime(0);
    runtime.jobs.borrow_mut().clear();
    runtime.sign_in_state();
    rig.model.tick();
    assert!(
        runtime.snapshot().state.session.is_none(),
        "the launch is not published yet"
    );
    let backgrounding = rig.model.entered_background();
    assert_eq!(
        runtime.launch_cancels.get(),
        1,
        "the launch was not cancelled"
    );
    assert_eq!(runtime.jobs.borrow().len(), 1, "no release was queued");
    // The worker finishes the launch, abandons what the server created, and releases it.
    runtime.player.borrow_mut().release = RELEASED;
    runtime.run_jobs();
    assert_eq!(backgrounding.wait().session, Release::Released);
}

/// Signed out there is no launch to stop: nothing is cancelled, nothing is queued, and the wait
/// has only the storage queue to see.
#[test]
fn a_signed_out_app_has_nothing_to_release() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    let runtime = rig.runtime(0);
    runtime.jobs.borrow_mut().clear();
    let backgrounding = rig.model.entered_background();
    assert_eq!(runtime.launch_cancels.get(), 0);
    assert!(runtime.jobs.borrow().is_empty(), "something to wait on");
    let started = quasar_client_core::timing::Instant::now();
    let outcome = backgrounding.wait();
    assert_eq!(
        outcome,
        Backgrounded {
            session: Release::NoSession,
            storage_written: true,
        }
    );
    assert!(
        started.elapsed() < AT_ONCE,
        "waited {:?} with nothing to release",
        started.elapsed()
    );
}

/// Sign out, then the app leaves the foreground at once: by the time the wait returns, the stored
/// sign-in is gone, so an app killed while suspended does not sign back in at next launch.
#[test]
fn leaving_the_foreground_waits_for_a_queued_sign_out() {
    let store = Store::new();
    let a = store.save(A, pinned(1));
    let mut rig = Rig::new(&store, TableReviewer::default());
    rig.background(); // the launch opens A
    assert!(store.open().has_sign_in(a).unwrap());
    store.slow.store(true, Ordering::SeqCst);
    rig.model.sign_out();
    assert!(rig.model.entered_background().wait().storage_written);
    assert!(
        !store.open().has_sign_in(a).unwrap(),
        "the sign-in was still stored when the app left the foreground"
    );
    // The storage thread still takes changes afterwards (the app may come back).
    store.slow.store(false, Ordering::SeqCst);
    rig.model.change_server();
    rig.model.ask_remove(a);
    rig.model.confirm_remove();
    assert!(rig.model.local.flush(Duration::from_secs(5)));
    assert!(
        store.open().servers().is_empty(),
        "nothing was removed after"
    );
}

// --- leaving the foreground over core's real player ---------------------------------------------

/// A server the test controls: the fixture's answers, except that a launch can be held until the
/// test lets it return, and releases (`DELETE`) can be made to fail.
#[derive(Default)]
struct Server {
    /// The next launch blocks until this hears from, or loses, its sender.
    launch_hold: Mutex<Option<mpsc::Receiver<()>>>,
    /// A launch is inside the server, waiting on `launch_hold`.
    launch_inside: AtomicBool,
    /// How many releases still fail; `usize::MAX` for all of them.
    release_failures: AtomicUsize,
    /// Every release received, failed or not.
    releases: AtomicUsize,
    /// How the revoke of a sign-out ends, in place of the fixture's answer.
    revoke: Mutex<Option<Exchange>>,
}

impl Server {
    /// Hold the next launch; the sender lets it return.
    fn hold_launch(&self) -> mpsc::Sender<()> {
        let (release, hold) = mpsc::channel();
        *self.launch_hold.lock().unwrap() = Some(hold);
        release
    }

    fn wait_for_the_launch(&self) {
        let started = quasar_client_core::timing::Instant::now();
        while !self.launch_inside.load(Ordering::SeqCst) {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "the launch never reached the server"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

struct ServerControl {
    inner: FixtureControl,
    server: Arc<Server>,
}

impl HttpTransport for ServerControl {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
        let path = request
            .path
            .split('?')
            .next()
            .unwrap_or_default()
            .to_owned();
        match (&request.method, path.as_str()) {
            (HttpMethod::Post, "/v1/sessions") => {
                let hold = self.server.launch_hold.lock().unwrap().take();
                if let Some(hold) = hold {
                    self.server.launch_inside.store(true, Ordering::SeqCst);
                    let _ = hold.recv();
                }
            }
            (HttpMethod::Post, "/v1/auth/logout") => {
                let revoke = self.server.revoke.lock().unwrap().clone();
                if let Some(Exchange::Unanswered(silent)) = revoke {
                    return Err(ApiError::Transport(silent.into()));
                }
            }
            (HttpMethod::Delete, path) if path.starts_with("/v1/sessions/") => {
                self.server.releases.fetch_add(1, Ordering::SeqCst);
                let failures = self.server.release_failures.load(Ordering::SeqCst);
                if failures > 0 {
                    if failures != usize::MAX {
                        self.server.release_failures.fetch_sub(1, Ordering::SeqCst);
                    }
                    return Ok(HttpResponse::new(
                        503,
                        br#"{"error":"unavailable","message":"try again"}"#.to_vec(),
                    ));
                }
            }
            _ => {}
        }
        self.inner.execute(request)
    }
    fn exchange(&self, request: HttpRequest) -> Exchange {
        if request.path == "/v1/auth/logout" {
            if let Some(revoke) = self.server.revoke.lock().unwrap().clone() {
                return revoke;
            }
        }
        Exchange::from_executed(self.execute(request))
    }
}

impl TransportBaseUrl for ServerControl {
    fn transport_base_url(&self) -> String {
        self.inner.transport_base_url()
    }
}

impl ControlPlane for ServerControl {
    fn base_url(&self) -> String {
        ControlPlane::base_url(&self.inner)
    }
    fn last_failure(&self) -> Option<TransportFailure> {
        None
    }
    fn measure_warm_rtt_ms(&self) -> Option<i64> {
        None
    }
}

/// Core's real player on its real worker thread over a [`Server`].
struct ServerRuntimes(Arc<Server>);

impl RuntimeFactory for ServerRuntimes {
    fn open(
        &self,
        server_url: &str,
        trust: TrustPolicy,
        device_key: Option<String>,
    ) -> Result<Rc<dyn Runtime>, String> {
        let control = Arc::new(ServerControl {
            inner: FixtureControl::new(server_url, &trust)?,
            server: Arc::clone(&self.0),
        });
        PlayerRuntime::over(control, trust, device_key)
            .map(|runtime| Rc::new(runtime) as Rc<dyn Runtime>)
    }

    fn media_engine(&self) -> bool {
        true
    }
}

/// A rig over core's real player, restored to a signed-in, idle library on `server`.
fn rig_over_a_real_player(
    store: &Store,
    server: &Arc<Server>,
    session_budget: Duration,
) -> (Rig, Rc<dyn Runtime>) {
    store.save(A, pinned(1));
    let lifecycle = Lifecycle {
        quit: QuitBudget::MACOS,
        background: BackgroundBudget {
            session: session_budget,
            storage: Duration::from_secs(2),
        },
    };
    let mut rig = Rig::assembled_over(
        store,
        TableReviewer::default(),
        Form::Phone,
        lifecycle,
        (true, Decoders::Nothing),
        Some(Rc::new(ServerRuntimes(Arc::clone(server)))),
    );
    rig.background(); // the Keychain reads; the runtime is built and restores its sign-in
    let runtime = rig.model.runtime().expect("a runtime");
    let started = quasar_client_core::timing::Instant::now();
    while !matches!(
        runtime.snapshot().state.authentication,
        AuthenticationState::SignedIn { .. }
    ) {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "never signed in"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    (rig, runtime)
}

/// Dispatch a launch of the first app and wait until the server holds it.
fn launch_and_hold(runtime: &dyn Runtime, server: &Server) -> mpsc::Sender<()> {
    let release = server.hold_launch();
    runtime.dispatch(PlayerAction::Launch {
        app_id: APPS[0].0.parse().unwrap(),
        profile_id: None,
        microphone: false,
    });
    server.wait_for_the_launch();
    assert!(
        runtime.snapshot().state.session.is_none(),
        "the launch in flight is already published"
    );
    release
}

/// Home while a launch is still waiting on the server and no snapshot shows a session: the launch
/// is cancelled, abandons the session the server creates, releases it, and the wait reports the
/// host released, not "no session".
#[test]
fn home_during_a_launch_in_flight_leaves_nothing_on_the_host() {
    let store = Store::new();
    let server = Arc::new(Server::default());
    let (mut rig, runtime) = rig_over_a_real_player(&store, &server, Duration::from_secs(3));
    let launched = launch_and_hold(runtime.as_ref(), &server);
    let backgrounding = rig.model.entered_background();
    launched.send(()).unwrap(); // the server answers the launch after the app left
    let outcome = backgrounding.wait();
    assert_eq!(outcome.session, Release::Released, "{outcome:?}");
    assert_eq!(server.releases.load(Ordering::SeqCst), 1);
    let session = runtime
        .snapshot()
        .state
        .session
        .clone()
        .expect("the abandoned session");
    assert!(session.phase.is_terminal());
}

/// The first release fails (the network drops as the app leaves) and the next goes out inside the
/// budget: the wait does not report the release until the host let go, and the retry went out.
#[test]
fn a_release_that_fails_once_is_retried_inside_the_budget() {
    let store = Store::new();
    let server = Arc::new(Server::default());
    server.release_failures.store(1, Ordering::SeqCst);
    let (mut rig, runtime) = rig_over_a_real_player(&store, &server, Duration::from_secs(3));
    let launched = launch_and_hold(runtime.as_ref(), &server);
    let backgrounding = rig.model.entered_background();
    // Read before the release can begin, so a late test thread only makes the wait look longer.
    let started = quasar_client_core::timing::Instant::now();
    launched.send(()).unwrap();
    let outcome = backgrounding.wait();
    assert_eq!(outcome.session, Release::Released, "{outcome:?}");
    assert_eq!(
        server.releases.load(Ordering::SeqCst),
        2,
        "the retry never went out"
    );
    assert!(
        started.elapsed() >= Duration::from_millis(200),
        "reported before core's retry backoff: {:?}",
        started.elapsed()
    );
}

/// A server that never lets go: the wait ends at the budget saying the session was not released,
/// and the platform's budget bounds how long it took.
#[test]
fn a_release_that_never_lands_is_reported_as_not_released() {
    let store = Store::new();
    let server = Arc::new(Server::default());
    server.release_failures.store(usize::MAX, Ordering::SeqCst);
    let (mut rig, runtime) = rig_over_a_real_player(&store, &server, Duration::from_millis(700));
    let launched = launch_and_hold(runtime.as_ref(), &server);
    let backgrounding = rig.model.entered_background();
    launched.send(()).unwrap();
    let started = quasar_client_core::timing::Instant::now();
    let outcome = backgrounding.wait();
    assert_eq!(outcome.session, Release::NotReleased, "{outcome:?}");
    assert!(
        server.releases.load(Ordering::SeqCst) >= 2,
        "core's retry was not driven inside the budget"
    );
    assert!(
        started.elapsed() < Duration::from_millis(700) + Duration::from_secs(3),
        "waited {:?}",
        started.elapsed()
    );
}

// --- after a sign-out, over core's real player ---------------------------------------------------

/// Let the worker do everything queued so far, then the model take it in.
fn settle(rig: &mut Rig, runtime: &dyn Runtime) {
    let (done, waited) = mpsc::channel();
    runtime.with_player(Box::new(move |_| {
        let _ = done.send(());
    }));
    waited
        .recv_timeout(Duration::from_secs(5))
        .expect("the worker is stuck");
    rig.model.tick();
}

/// What the sign-in form says below its fields.
fn said_on_the_form(rig: &Rig) -> Vec<String> {
    match rig.screen() {
        Screen::SignIn(sign_in) => sign_in.problems,
        other => panic!("not the sign-in screen: {}", other.kind()),
    }
}

/// #340: the Steam heartbeat and a page's reads, queued behind a sign-out the worker has not got
/// to, find nobody signed in. The person asked for none of them, and the form says nothing.
#[test]
fn a_heartbeat_queued_behind_a_sign_out_says_nothing_on_the_form() {
    use quasar_client_core::player::AccountAction;
    let store = Store::new();
    let server = Arc::new(Server::default());
    let (mut rig, runtime) = rig_over_a_real_player(&store, &server, Duration::from_secs(3));
    rig.model.tick();
    rig.model.sign_out();
    let now_unix_ms = FixedClock.unix_ms();
    runtime.dispatch(PlayerAction::Account(AccountAction::KeepSteamWarm {
        now_unix_ms,
    }));
    runtime.dispatch(PlayerAction::LoadHomeLayout);
    runtime.dispatch(PlayerAction::LoadHighlights { now_unix_ms });
    runtime.dispatch(PlayerAction::DiscoverSessions);
    settle(&mut rig, runtime.as_ref());
    assert_eq!(said_on_the_form(&rig), Vec::<String>::new());
}

/// What the form says after a sign-out whose request never left the device.
const NOT_REACHED: &str = "You are signed out here. The server could not be reached, so it keeps \
     this sign-in until it expires. To end it at once, change your password.";

/// The revoke of the next sign-outs never leaves the device.
fn out_of_reach(server: &Server) {
    *server.revoke.lock().unwrap() = Some(Exchange::silent(
        Sent::No,
        quasar_client_core::launch_wait::SilenceCause::Unreachable,
        "error sending request for url (https://a.example:8443/v1/auth/logout)",
    ));
}

/// A sign-out the server never got: the stored sign-in is emptied all the same, and the form says
/// where things stand, without the raw error. The next sign-in ends the notice.
#[test]
fn a_sign_out_the_server_never_got_is_said_until_the_next_sign_in() {
    let store = Store::new();
    let server = Arc::new(Server::default());
    let (mut rig, runtime) = rig_over_a_real_player(&store, &server, Duration::from_secs(3));
    let id = store.open().servers()[0].id;
    assert!(store.open().has_sign_in(id).unwrap());
    out_of_reach(&server);
    rig.model.sign_out();
    assert!(rig.model.local.flush(Duration::from_secs(5)));
    assert!(
        !store.open().has_sign_in(id).unwrap(),
        "the stored sign-in goes whatever the server does"
    );
    settle(&mut rig, runtime.as_ref());
    assert_eq!(said_on_the_form(&rig), [NOT_REACHED]);

    rig.sign_in();
    settle(&mut rig, runtime.as_ref());
    match rig.screen() {
        Screen::Frame(frame) => assert_eq!(frame.problem, None),
        other => panic!("not signed in: {}", other.kind()),
    }
    // The next sign-out reaches the server, and there is nothing to say.
    *server.revoke.lock().unwrap() = None;
    rig.model.sign_out();
    settle(&mut rig, runtime.as_ref());
    assert_eq!(said_on_the_form(&rig), Vec::<String>::new());
}

/// Change server takes the notice with it: it is about that server's sign-in, and is not on the
/// form of a server opened afterwards, the same one included.
#[test]
fn change_server_ends_the_notice_of_a_sign_out() {
    let store = Store::new();
    let server = Arc::new(Server::default());
    let (mut rig, runtime) = rig_over_a_real_player(&store, &server, Duration::from_secs(3));
    let id = store.open().servers()[0].id;
    out_of_reach(&server);
    rig.model.sign_out();
    settle(&mut rig, runtime.as_ref());
    assert_eq!(said_on_the_form(&rig), [NOT_REACHED]);

    rig.model.change_server();
    assert!(!matches!(rig.screen(), Screen::SignIn(_)));
    rig.model.open_server(id);
    rig.background(); // the Keychain reads; the runtime is built
    let runtime = rig.model.runtime().expect("a runtime");
    settle(&mut rig, runtime.as_ref());
    let said = said_on_the_form(&rig);
    assert!(!said.iter().any(|line| line == NOT_REACHED), "{said:?}");
}

/// The way #340 was seen: a launch is cancelled and the person signs out at once, while the
/// server still ends the session; here it answers neither the release nor the revoke. A heartbeat
/// is queued behind it all. The form says the one thing the person needs, and the next sign-in
/// starts with no notice and no card of the old session.
#[test]
fn a_launch_cancelled_at_a_sign_out_leaves_one_notice_and_no_card() {
    use quasar_client_core::player::AccountAction;
    let store = Store::new();
    let server = Arc::new(Server::default());
    let (mut rig, runtime) = rig_over_a_real_player(&store, &server, Duration::from_secs(3));
    server.release_failures.store(usize::MAX, Ordering::SeqCst);
    out_of_reach(&server);
    let launched = launch_and_hold(runtime.as_ref(), &server);
    runtime.cancel_launch();
    runtime.dispatch(PlayerAction::Cancel);
    rig.model.sign_out();
    runtime.dispatch(PlayerAction::Account(AccountAction::KeepSteamWarm {
        now_unix_ms: FixedClock.unix_ms(),
    }));
    launched.send(()).unwrap();
    settle(&mut rig, runtime.as_ref());
    assert_eq!(said_on_the_form(&rig), [NOT_REACHED]);

    rig.sign_in();
    settle(&mut rig, runtime.as_ref());
    assert!(!rig.model.failure_held(), "a card of the old session");
    match rig.screen() {
        Screen::Frame(frame) => assert_eq!(frame.problem, None),
        other => panic!("not signed in: {}", other.kind()),
    }
}

/// The same steps, and the server refuses only the session's release: the sign-in is over there,
/// revoked now or no longer valid. That a session's end was not confirmed is for the log, and
/// the form says nothing.
#[test]
fn a_release_refused_at_a_sign_out_says_nothing_on_the_form() {
    let not_valid = Exchange::read(HttpResponse::new(
        401,
        br#"{"error":{"code":"unauthorized","message":"no"}}"#.to_vec(),
    ));
    for revoke in [None, Some(not_valid)] {
        let store = Store::new();
        let server = Arc::new(Server::default());
        let (mut rig, runtime) = rig_over_a_real_player(&store, &server, Duration::from_secs(3));
        server.release_failures.store(usize::MAX, Ordering::SeqCst);
        *server.revoke.lock().unwrap() = revoke.clone();
        let launched = launch_and_hold(runtime.as_ref(), &server);
        runtime.cancel_launch();
        runtime.dispatch(PlayerAction::Cancel);
        rig.model.sign_out();
        launched.send(()).unwrap();
        settle(&mut rig, runtime.as_ref());
        assert!(server.releases.load(Ordering::SeqCst) > 0, "{revoke:?}");
        assert_eq!(said_on_the_form(&rig), Vec::<String>::new(), "{revoke:?}");
    }
}

/// Quitting waits within the platform's budget and in its order: on iOS and tvOS the session
/// first, for at most 2 s, then the storage queue; on macOS the storage queue first (here a
/// 1 s Keychain write), then the session for up to 12 s, as always.
#[test]
fn quitting_waits_within_the_platforms_budget() {
    let storage_hold = Duration::from_secs(1);
    for lifecycle in [Lifecycle::MOBILE, Lifecycle::MACOS] {
        let store = Store::new();
        let mut rig =
            Rig::with_lifecycle(&store, TableReviewer::default().offering(A, 1), lifecycle);
        rig.add(A);
        let runtime = rig.runtime(0);
        runtime.finished.set(true);
        // Read before the write begins, so the write never ends sooner than `storage_hold` after it.
        let started = quasar_client_core::timing::Instant::now();
        rig.model
            .local
            .run(move || std::thread::sleep(storage_hold))
            .unwrap();
        rig.model.quit_handle().quit();
        let waits = runtime.waits.borrow().clone();
        assert_eq!(waits.len(), 1, "{lifecycle:?}");
        let (at, budget) = waits[0];
        let after = at - started;
        assert!(
            budget <= lifecycle.quit.sessions,
            "{lifecycle:?}: the session was given {budget:?}"
        );
        match lifecycle.quit.order {
            QuitOrder::SessionsFirst => {
                assert!(
                    after < storage_hold,
                    "{lifecycle:?}: the session waited {after:?} for storage"
                );
                assert!(
                    budget > lifecycle.quit.sessions / 2,
                    "{lifecycle:?}: the session was given only {budget:?}"
                );
            }
            QuitOrder::StorageFirst => assert!(
                after >= storage_hold,
                "{lifecycle:?}: the session was waited for before storage ({after:?})"
            ),
        }
    }
    assert_eq!(Lifecycle::MACOS.quit, QuitBudget::MACOS);
    assert_eq!(Lifecycle::MOBILE.quit, QuitBudget::MOBILE);
    assert_eq!(QuitBudget::MOBILE.order, QuitOrder::SessionsFirst);
}

/// Quitting (the app terminating) waits for a queued sign-out too, on either platform.
#[test]
fn quitting_waits_for_a_queued_sign_out() {
    let store = Store::new();
    let a = store.save(A, pinned(1));
    let mut rig = Rig::new(&store, TableReviewer::default());
    rig.background();
    store.slow.store(true, Ordering::SeqCst);
    rig.model.sign_out();
    rig.runtime(0).finished.set(true);
    rig.model.quit_handle().quit();
    assert!(
        !store.open().has_sign_in(a).unwrap(),
        "the sign-in was still stored when the app quit"
    );
}

// --- the fixture control plane --------------------------------------------------------------------

/// The canned control plane the iOS/tvOS seeds use answers core's real player: a sign-in through
/// storage is kept, and the library loads its three apps. No socket is opened.
#[test]
fn the_fixture_control_plane_signs_in_and_loads_the_library() {
    use quasar_client_core::player::LibraryState;
    let runtimes = super::fixture::FixtureRuntimes;
    let runtime = runtimes
        .open(
            "https://quasar.example:8443",
            TrustPolicy::system_roots_only(),
            Some("device-1".into()),
        )
        .unwrap();
    let store = Store::new();
    let storage = Arc::new(store.open());
    let (tx, rx) = std::sync::mpsc::channel();
    let worker_storage = Arc::clone(&storage);
    runtime.with_player(Box::new(move |player| {
        let outcome = worker_storage.add_after_sign_in(
            NewServer {
                name: "quasar.example:8443".into(),
                url: "https://quasar.example:8443".into(),
                trust: StoredTrust::default(),
            },
            &mut crate::runtime::Port(player),
            quasar_client_core::storage::Credentials {
                email: super::fixture::ACCOUNT.into(),
                password: zeroize::Zeroizing::new("fixture password".into()),
            },
            false,
            FixedClock.unix_ms(),
        );
        let _ = tx.send(outcome);
    }));
    let outcome = rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
    assert!(
        matches!(outcome, quasar_client_core::storage::SignedIn::Yes { .. }),
        "{outcome:?}"
    );
    runtime.dispatch(PlayerAction::LoadLibrary {
        now_unix_ms: FixedClock.unix_ms(),
    });
    let started = quasar_client_core::timing::Instant::now();
    loop {
        let state = runtime.snapshot().state;
        if let LibraryState::Ready { items, .. } = &state.library {
            let names: Vec<&str> = items.iter().map(|item| item.name.as_str()).collect();
            assert_eq!(names, ["Rally Forever", "Orbital Garden", "Night Train"]);
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "no library: {:?} {:?}",
            state.library,
            state.problem
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(storage.servers().len(), 1);
    runtime.begin_shutdown();
    assert!(runtime.wait_finished(Duration::from_secs(10)));
}

// --- whether this build can play ------------------------------------------------------------------

/// A library loaded with one app, on a rig built `playing_with` these.
fn library_on(engine: bool, decoders: Decoders) -> (Rig, crate::screens::Library) {
    let store = Store::new();
    let mut rig = Rig::playing_with(
        &store,
        TableReviewer::default().offering(A, 1),
        engine,
        decoders,
    );
    rig.add(A);
    library_in(rig)
}

/// `rig`, signed in to its first server, on a library of one game.
fn library_in(mut rig: Rig) -> (Rig, crate::screens::Library) {
    use quasar_client_core::player::{LibraryItem, LibraryItemKind, LibraryState};
    let runtime = rig.runtime(0);
    let mut state = signed_in();
    state.library = LibraryState::Ready {
        items: vec![LibraryItem {
            id: uuid::Uuid::from_u128(7),
            name: "Rally Forever".into(),
            description: String::new(),
            cover_url: None,
            hero_url: None,
            logo_url: None,
            advertised_stream: None,
            favourite: false,
            kind: LibraryItemKind::Game,
            genres: Vec::new(),
            added_at_unix_ms: None,
            external_source: String::new(),
            parent_app_id: None,
            details: Default::default(),
        }],
        loaded_at_unix_ms: 0,
    };
    runtime.publish(state);
    rig.model.tick();
    // A sign-in lands on Home; the library is a press away.
    rig.model.navigate(super::nav::Route::Library);
    let Some(library) = rig.screen().library().cloned() else {
        panic!("not the library: {:?}", rig.screen());
    };
    (rig, library)
}

/// A build with no media engine (iOS and tvOS today) offers no Launch, says once why, and its
/// launch action sends nothing; one with the engine and a decoder (macOS) offers Launch as
/// before. An engine with nothing to decode cannot play either: the rule is core's, from both.
#[test]
fn launch_is_offered_only_by_a_build_that_can_play() {
    let (rig, library) = library_on(false, Decoders::Nothing);
    assert!(!library.can_launch);
    assert_eq!(
        library.cannot_play.as_deref(),
        Some(crate::notes::cannot_play_yet(Form::Phone).as_str())
    );
    assert!(library
        .cannot_play
        .as_deref()
        .unwrap()
        .contains("this iPhone"));
    let actions = rig.model.runtime_actions().expect("a runtime");
    (actions.launch)(uuid::Uuid::from_u128(7));
    assert!(
        !rig.runtime(0)
            .dispatched
            .borrow()
            .iter()
            .any(|action| action.starts_with("Launch")),
        "launched on a build that cannot play"
    );

    let (_, library) = library_on(true, Decoders::Nothing);
    assert!(!library.can_launch, "an engine with nothing to decode");
    let (_, library) = library_on(false, Decoders::VideoToolbox);
    assert!(!library.can_launch, "decoders but no engine");

    let (rig, library) = library_on(true, Decoders::VideoToolbox);
    assert!(library.can_launch);
    assert_eq!(library.cannot_play, None);
    let actions = rig.model.runtime_actions().expect("a runtime");
    (actions.launch)(uuid::Uuid::from_u128(7));
    assert!(rig
        .runtime(0)
        .dispatched
        .borrow()
        .iter()
        .any(|action| action.starts_with("Launch")));
}

/// Whether Play is offered is asked for each server, not once at start: the device may claim
/// different decoders for the server it then connects to.
#[test]
fn launch_follows_what_the_device_decodes_for_each_server() {
    for (at_start, for_the_server) in [
        (Decoders::VideoToolbox, Decoders::Nothing),
        (Decoders::Nothing, Decoders::VideoToolbox),
    ] {
        let store = Store::new();
        let reviewer = TableReviewer::default().offering(A, 1);
        let mut rig = Rig::playing_with(&store, reviewer, true, at_start);
        rig.device.decoders.set(for_the_server);
        rig.add(A);
        let (rig, library) = library_in(rig);
        let can_play = for_the_server == Decoders::VideoToolbox;
        assert_eq!(library.can_launch, can_play);
        let actions = rig.model.runtime_actions().expect("a runtime");
        (actions.launch)(uuid::Uuid::from_u128(7));
        let launched = rig
            .runtime(0)
            .dispatched
            .borrow()
            .iter()
            .any(|action| action.starts_with("Launch"));
        assert_eq!(launched, can_play);
    }
}

// --- the signed-in frame -------------------------------------------------------------------------

/// A rig signed in to A, the frame on screen.
fn framed_rig(store: &Store) -> Rig {
    let mut rig = Rig::new(store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    rig
}

fn frame_of(rig: &Rig) -> crate::screens::Frame {
    match rig.screen() {
        Screen::Frame(frame) => frame,
        other => panic!("not the frame: {other:?}"),
    }
}

/// A sign-in lands on Home (as the web client lands on `/app`) with nothing to go back to, and
/// focus on its nav item so the frame's shortcuts work at once; nav items, Back and Forward move
/// through the history.
#[test]
fn the_frame_routes_and_remembers_where_it_has_been() {
    use super::nav::Route;
    let store = Store::new();
    let mut rig = framed_rig(&store);
    let frame = frame_of(&rig);
    assert_eq!(frame.route, super::START_ROUTE);
    assert_eq!(super::START_ROUTE, Route::Home);
    assert!(!frame.can_go_back);
    assert_eq!(rig.screen().kind(), "home");
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(crate::elements::NAV_HOME.into()))
    );

    rig.model.go_to(super::nav::Destination::Library);
    assert_eq!(rig.screen().kind(), "library");
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(crate::elements::NAV_LIBRARY.into()))
    );
    rig.model.navigate(Route::Account);
    assert!(frame_of(&rig).can_go_back);
    rig.model.go_back();
    assert_eq!(frame_of(&rig).route, Route::Library);
    assert!(frame_of(&rig).can_go_forward);
    rig.model.go_forward();
    assert_eq!(frame_of(&rig).route, Route::Account);

    // The bar's elements answer to `activate`, as a click and a controller's A do. The strip's
    // search field is the Search entry: it opens the palette, it does not navigate.
    rig.model.activate(crate::elements::FRAME_SEARCH).unwrap();
    assert!(rig.model.palette_open());
    assert_eq!(frame_of(&rig).route, Route::Account);
    rig.model.close_palette();
    rig.model.navigate(Route::Search);
    assert_eq!(frame_of(&rig).route, Route::Search);
    // A top-level destination draws no Back (council round 2): ⌘[ goes back from it.
    assert!(rig.model.activate(crate::elements::NAV_BACK).is_err());
    rig.model.go_back();
    assert_eq!(frame_of(&rig).route, Route::Account);
    assert!(rig.model.activate("library.app.nope.launch").is_err());
    // Home's button exists only on Home.
    assert!(rig
        .model
        .activate(crate::elements::HOME_OPEN_LIBRARY)
        .is_err());

    // A sign-out and a new sign-in start a fresh history.
    rig.model.sign_out();
    rig.runtime(0).publish(PlayerState::default());
    rig.model.tick();
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    let frame = frame_of(&rig);
    assert_eq!(frame.route, super::START_ROUTE);
    assert!(!frame.can_go_back);
}

/// Nothing moves the route while the frame is not on screen (the sign-in form, a session).
#[test]
fn routes_do_not_move_outside_the_frame() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    rig.model.go_to(super::nav::Destination::Account);
    rig.model.ui_input(super::ui_input::UiInput::NextSection);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    assert_eq!(frame_of(&rig).route, super::START_ROUTE);
    assert!(rig.model.take_ui_commands().is_empty());
}

/// A controller drives the frame: the poll runs only while the platform reads pads, the window
/// is key and the frame shows; RB and LB step through the nav, B goes back, the d-pad and A are
/// handed to the view, and a press held when the poll started does nothing.
#[test]
fn a_controller_drives_the_frame_while_no_session_plays() {
    use super::nav::Route;
    use super::spatial::Direction;
    use super::UiCommand;
    use quasar_client_core::input::{GamepadButton, GamepadSnapshot};

    let store = Store::new();
    let mut rig = framed_rig(&store);
    // This platform reads no pads for the UI: no poll.
    assert!(rig.host.timers.borrow().is_empty());

    let rest = GamepadSnapshot::new(1);
    let press = |button: GamepadButton| {
        let mut pad = GamepadSnapshot::new(1);
        pad.set(button, 1.0);
        pad
    };
    // A pad that has B held as the poll starts.
    *rig.input.ui_pads.borrow_mut() = Some(vec![press(GamepadButton::East)]);
    rig.model.window_key_changed(true);
    let poll = |rig: &mut Rig, pads: Vec<GamepadSnapshot>| {
        *rig.input.ui_pads.borrow_mut() = Some(pads);
        let waits = rig.host.run_timers();
        assert_eq!(waits.len(), 1, "one poll tick at a time: {waits:?}");
        rig.model.drain();
        waits[0]
    };
    assert_eq!(
        poll(&mut rig, vec![press(GamepadButton::East)]),
        Duration::ZERO
    );
    assert_eq!(
        frame_of(&rig).route,
        super::START_ROUTE,
        "a held B went back"
    );
    assert_eq!(
        poll(&mut rig, vec![rest]),
        super::UI_PAD_POLL,
        "a pad is connected: the fast poll"
    );
    poll(&mut rig, vec![press(GamepadButton::RightShoulder)]);
    assert_eq!(frame_of(&rig).route, Route::Library, "RB: the next section");
    poll(&mut rig, vec![rest]);
    poll(&mut rig, vec![press(GamepadButton::LeftShoulder)]);
    assert_eq!(
        frame_of(&rig).route,
        Route::Home,
        "LB: the previous section"
    );
    assert!(rig.model.pad_focus_visible());
    poll(&mut rig, vec![rest]);
    poll(&mut rig, vec![press(GamepadButton::East)]);
    assert_eq!(frame_of(&rig).route, Route::Library, "B: back");
    poll(&mut rig, vec![press(GamepadButton::DpadDown)]);
    poll(&mut rig, vec![press(GamepadButton::South)]);
    assert_eq!(
        rig.model.take_ui_commands(),
        [UiCommand::Move(Direction::Down), UiCommand::Activate]
    );
    rig.model.pointer_used();
    assert!(!rig.model.pad_focus_visible());

    // No pad: the slow poll (the tick after this one).
    poll(&mut rig, Vec::new());
    assert_eq!(poll(&mut rig, Vec::new()), super::UI_PAD_IDLE_POLL);
    // The window stops being key: the next tick stops the poll.
    rig.model.window_key_changed(false);
    rig.host.run_timers();
    rig.model.drain();
    assert!(rig.host.timers.borrow().is_empty(), "polled while not key");
}

/// A connected pad that nothing touches: the poll rests at a refresh after about a second of
/// unchanged reads, and the first change (a press) brings back the fast read.
#[test]
fn an_idle_pad_slows_the_poll_and_a_press_speeds_it_again() {
    use quasar_client_core::input::{GamepadButton, GamepadSnapshot};

    let store = Store::new();
    let mut rig = framed_rig(&store);
    let rest = GamepadSnapshot::new(1);
    let mut down = GamepadSnapshot::new(1);
    down.set(GamepadButton::DpadDown, 1.0);
    *rig.input.ui_pads.borrow_mut() = Some(vec![rest]);
    rig.model.window_key_changed(true);
    // One read; the wait it scheduled for the next.
    let read = |rig: &mut Rig, pads: Vec<GamepadSnapshot>| {
        *rig.input.ui_pads.borrow_mut() = Some(pads);
        assert_eq!(rig.host.run_timers().len(), 1);
        rig.model.drain();
        let timers = rig.host.timers.borrow();
        assert_eq!(timers.len(), 1, "one poll tick at a time");
        timers[0].0
    };
    assert_eq!(read(&mut rig, vec![rest]), super::UI_PAD_POLL, "a new pad");
    for n in 1..super::UI_PAD_QUIET_POLLS {
        assert_eq!(
            read(&mut rig, vec![rest]),
            super::UI_PAD_POLL,
            "quiet read {n}"
        );
    }
    assert_eq!(
        read(&mut rig, vec![rest]),
        super::UI_PAD_RESTING_POLL,
        "a second of nothing: rest"
    );
    assert_eq!(read(&mut rig, vec![rest]), super::UI_PAD_RESTING_POLL);
    assert_eq!(
        read(&mut rig, vec![down]),
        super::UI_PAD_POLL,
        "a press: the fast read again"
    );
    assert_eq!(
        read(&mut rig, vec![rest]),
        super::UI_PAD_POLL,
        "and its release"
    );
    assert_eq!(
        read(&mut rig, Vec::new()),
        super::UI_PAD_IDLE_POLL,
        "no pad"
    );
}

/// A game page whose app leaves the library is dropped from the history, on screen or in Back.
#[test]
fn a_game_page_for_an_app_gone_from_the_library_is_pruned() {
    use super::nav::Route;
    use quasar_client_core::player::LibraryState;
    let (mut rig, _) = library_on(true, Decoders::VideoToolbox);
    let game = Route::Game(uuid::Uuid::from_u128(7));
    assert!(rig.model.navigate(game));
    assert!(rig.model.navigate(Route::Home));
    // Still there: Back reaches it.
    assert!(rig.model.go_back());
    assert_eq!(rig.model.route(), game);
    assert!(rig.model.go_forward());

    // The app leaves the library: the game page goes from Back.
    let mut state = signed_in();
    state.library = LibraryState::Ready {
        items: Vec::new(),
        loaded_at_unix_ms: 1,
    };
    rig.runtime(0).publish(state.clone());
    rig.model.tick();
    assert_eq!(rig.model.route(), Route::Home);
    assert!(rig.model.go_back());
    assert_eq!(
        rig.model.route(),
        Route::Library,
        "Back skipped the gone game page"
    );
    assert!(rig.model.go_back());
    assert_eq!(rig.model.route(), Route::Home, "where the sign-in landed");
    assert!(!rig.model.can_go_back());

    // On screen: the route falls back to the one before it.
    assert!(rig.model.navigate(Route::Search));
    let mut with_app = signed_in();
    with_app.library = rig_library_with_7();
    rig.runtime(0).publish(with_app);
    rig.model.tick();
    assert!(rig.model.navigate(game));
    rig.runtime(0).publish(state);
    rig.model.tick();
    assert_eq!(rig.model.route(), Route::Search);
    // Nothing to do is said so.
    assert!(!rig.model.navigate(Route::Search));
}

fn rig_library_with_7() -> quasar_client_core::player::LibraryState {
    use quasar_client_core::player::{LibraryItem, LibraryItemKind, LibraryState};
    LibraryState::Ready {
        items: vec![LibraryItem {
            id: uuid::Uuid::from_u128(7),
            name: "Rally Forever".into(),
            description: String::new(),
            cover_url: None,
            hero_url: None,
            logo_url: None,
            advertised_stream: None,
            favourite: false,
            kind: LibraryItemKind::Game,
            genres: Vec::new(),
            added_at_unix_ms: None,
            external_source: String::new(),
            parent_app_id: None,
            details: Default::default(),
        }],
        loaded_at_unix_ms: 2,
    }
}

/// A session that starts and ends between two polls of the UI's controller poll (and between
/// two published states) still makes the poll forget the pads: B held in the game, and still
/// held when the frame is back, does not go back.
#[test]
fn a_button_held_through_a_short_session_does_not_act_on_the_frame() {
    use super::nav::Route;
    use quasar_client_core::input::{GamepadButton, GamepadSnapshot};
    let (mut rig, _) = library_on(true, Decoders::VideoToolbox);
    let runtime = rig.runtime(0);
    assert!(rig.model.navigate(Route::Home));
    let rest = GamepadSnapshot::new(1);
    let mut b = GamepadSnapshot::new(1);
    b.set(GamepadButton::East, 1.0);
    *rig.input.ui_pads.borrow_mut() = Some(vec![rest]);
    rig.model.window_key_changed(true);
    let poll = |rig: &mut Rig, pads: Vec<GamepadSnapshot>| {
        *rig.input.ui_pads.borrow_mut() = Some(pads);
        rig.host.run_timers();
        rig.model.drain();
    };
    poll(&mut rig, vec![rest]);
    // Launch; B goes down in the game; the session ends; no tick or poll in between.
    let launch = rig.model.runtime_actions().expect("a runtime").launch;
    launch(uuid::Uuid::from_u128(7));
    let answered = ended_launch(Arc::unwrap_or_clone(runtime.snapshot().state), 7);
    runtime.publish(answered);
    rig.model.tick();
    poll(&mut rig, vec![b]);
    assert_eq!(
        rig.model.route(),
        Route::Home,
        "B held from the game went back"
    );
    poll(&mut rig, vec![rest]);
    poll(&mut rig, vec![b]);
    assert_eq!(rig.model.route(), Route::Library, "a fresh B goes back");
}

/// The frame leaving the screen (a session published) stops the UI's controller poll at once and
/// forgets the pads, before its next tick.
#[test]
fn the_frame_leaving_the_screen_stops_the_ui_pad_poll_at_once() {
    use quasar_client_core::input::GamepadSnapshot;
    let (mut rig, _) = library_on(true, Decoders::VideoToolbox);
    *rig.input.ui_pads.borrow_mut() = Some(vec![GamepadSnapshot::new(1)]);
    rig.model.window_key_changed(true);
    assert!(rig.model.ui_pad_poll.running);
    let mut state = playing();
    state.library = rig_library_with_7();
    rig.runtime(0).publish(state);
    rig.model.tick();
    assert!(!rig.model.frame_showing(), "a session is on screen");
    assert!(
        !rig.model.ui_pad_poll.running,
        "still polling the UI's pads"
    );
}

// --- artwork -----------------------------------------------------------------------------------

/// Serves a 4×6 PNG for one asset and `404` for every other.
struct ArtServer {
    served: String,
    calls: AtomicUsize,
    /// The status of every other asset.
    other: u16,
}

impl quasar_client_core::control::HttpTransport for ArtServer {
    fn execute(
        &self,
        request: quasar_client_core::control::HttpRequest,
    ) -> Result<quasar_client_core::control::HttpResponse, quasar_client_core::control::ApiError>
    {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if !request.path.starts_with(&self.served) {
            return Ok(quasar_client_core::control::HttpResponse::new(
                self.other,
                Vec::new(),
            ));
        }
        let image = image::RgbaImage::from_pixel(4, 6, image::Rgba([200, 10, 10, 255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .expect("encode");
        Ok(quasar_client_core::control::HttpResponse::new(200, bytes))
    }
    fn exchange(
        &self,
        request: quasar_client_core::control::HttpRequest,
    ) -> quasar_client_core::control::exchange::Exchange {
        quasar_client_core::control::exchange::Exchange::from_executed(self.execute(request))
    }
}

/// Ask for the tile, waking the model as the host would, until it is no longer loading (bounded).
fn settle_art(
    rig: &mut Rig,
    id: uuid::Uuid,
    asset: &quasar_client_core::artwork::ArtAsset,
) -> super::TileArt {
    let started = quasar_client_core::timing::Instant::now();
    loop {
        let shown = rig.model.tile_art(id, Some(asset), 128, true);
        if !matches!(shown, super::TileArt::Loading) || started.elapsed() > Duration::from_secs(5) {
            return shown;
        }
        std::thread::sleep(Duration::from_millis(2));
        rig.host.run_timers();
        rig.model.drain();
    }
}

/// A tile asks the cache and never waits: loading first, then the image, reported once per visit
/// to the library, `miss` when it was fetched and `hit` when the next visit finds it in memory. A
/// row whose art the server does not have is the placeholder, with no paint reported.
#[test]
fn library_tiles_show_their_art_and_report_each_visit_once() {
    use quasar_client_core::artwork::ArtAsset;
    let (mut rig, _) = library_on(true, Decoders::VideoToolbox);
    let cover = format!("/v1/artwork/{}.png", "c".repeat(64));
    let gone = ArtAsset::parse(&format!("/v1/artwork/{}.jpg", "d".repeat(64))).unwrap();
    let asset = ArtAsset::parse(&cover).unwrap();
    let server = Arc::new(ArtServer {
        served: cover.clone(),
        calls: AtomicUsize::new(0),
        other: 404,
    });
    rig.model.artwork = Some(super::Artwork {
        dir: None,
        prepare: Arc::new(|decoded| Arc::new(decoded) as super::ArtImage),
    });
    let transport: Arc<dyn quasar_client_core::control::HttpTransport + Send + Sync> =
        Arc::clone(&server) as _;
    rig.model.reset_art(Some(transport));
    let (app, missing) = (uuid::Uuid::from_u128(7), uuid::Uuid::from_u128(8));

    assert!(matches!(
        rig.model.tile_art(app, Some(&asset), 128, true),
        super::TileArt::Loading
    ));
    // What a tile shows counts once its frame is presented.
    assert!(rig.model.art_shown().is_empty());
    let frame = rig.model.take_art_frame().expect("a new frame");
    assert!(frame.paints().is_empty());
    rig.model.art_drawn(frame);
    assert_eq!(rig.model.art_shown().get(&app), Some(&"skeleton"));
    // The host is asked to wake the model while it waits.
    assert!(!rig.host.timers.borrow().is_empty());
    let super::TileArt::Image(image) = settle_art(&mut rig, app, &asset) else {
        panic!("no image");
    };
    let decoded = image
        .downcast::<quasar_client_core::artwork::Decoded>()
        .expect("the platform's image type");
    assert_eq!((decoded.width, decoded.height), (4, 6));
    let frame = rig.model.take_art_frame().expect("a new frame");
    assert_eq!(frame.paints(), &[(app, super::ArtCache::Miss)]);
    rig.model.art_drawn(frame);
    assert_eq!(rig.model.art_shown().get(&app), Some(&"image"));
    // Drawn again in the same visit: nothing new to report.
    rig.model.tile_art(app, Some(&asset), 128, true);
    assert!(rig.model.take_art_frame().is_none());

    assert!(matches!(
        settle_art(&mut rig, missing, &gone),
        super::TileArt::Placeholder
    ));
    let frame = rig.model.take_art_frame().expect("a new frame");
    assert!(frame.paints().is_empty());
    rig.model.art_drawn(frame);
    assert_eq!(rig.model.art_shown().get(&missing), Some(&"placeholder"));
    assert!(matches!(
        rig.model.tile_art(missing, None, 128, true),
        super::TileArt::Placeholder
    ));

    // Away and back: a new visit, the art in memory at once, a hit.
    rig.model.art_off_screen();
    assert!(rig.model.art_shown().is_empty());
    assert!(matches!(
        rig.model.tile_art(app, Some(&asset), 128, true),
        super::TileArt::Image(_)
    ));
    let frame = rig.model.take_art_frame().expect("a new frame");
    assert_eq!(frame.paints(), &[(app, super::ArtCache::Hit)]);
    assert_eq!(server.calls.load(Ordering::SeqCst), 2);
}

/// Owner review 2026-11-25 ("scrolling feels rigid"): a frame drawn while the grid scrolls draws
/// at most `FIRST_PAINTS_PER_FRAME` images for the first time (each is a GPU upload on the UI
/// thread); the rest keep their skeleton until the next frame, and the art wake asks for it. At
/// rest a frame draws up to `REST_FIRST_PAINTS_PER_FRAME` (council round 1, CF-3): a screenful of
/// cached art at once, never one burst of every upload.
#[test]
fn a_frame_draws_a_few_new_images_and_the_rest_follow() {
    use quasar_client_core::artwork::ArtAsset;
    let (mut rig, _) = library_on(true, Decoders::VideoToolbox);
    let server = Arc::new(ArtServer {
        served: "/v1/artwork/".to_owned(),
        calls: AtomicUsize::new(0),
        other: 404,
    });
    rig.model.artwork = Some(super::Artwork {
        dir: None,
        prepare: Arc::new(|decoded| Arc::new(decoded) as super::ArtImage),
    });
    let transport: Arc<dyn quasar_client_core::control::HttpTransport + Send + Sync> =
        Arc::clone(&server) as _;
    rig.model.reset_art(Some(transport));
    let tiles: Vec<(uuid::Uuid, ArtAsset)> = ["a", "b", "c", "d", "e", "f", "0", "1", "2", "3"]
        .iter()
        .enumerate()
        .map(|(n, c)| {
            let path = format!("/v1/artwork/{}.png", c.repeat(64));
            (
                uuid::Uuid::from_u128(n as u128 + 1),
                ArtAsset::parse(&path).unwrap(),
            )
        })
        .collect();
    // Every image in memory, one frame each.
    for (id, asset) in &tiles {
        assert!(matches!(
            settle_art(&mut rig, *id, asset),
            super::TileArt::Image(_)
        ));
        rig.model.take_art_frame();
    }
    let kinds = |rig: &mut Rig| -> Vec<&'static str> {
        tiles
            .iter()
            .map(|(id, asset)| rig.model.tile_art(*id, Some(asset), 128, true).kind())
            .collect()
    };
    let images = |n: usize| -> Vec<&'static str> {
        (0..tiles.len())
            .map(|at| if at < n { "image" } else { "skeleton" })
            .collect()
    };
    // A new visit at rest, its scroll position put back (one jump): ten ready, eight drawn in its
    // first frame, the other two in the next.
    rig.model.art_off_screen();
    rig.model.note_library_offset(0.0);
    rig.model.note_library_offset(120.0);
    assert_eq!(
        kinds(&mut rig),
        images(super::art::REST_FIRST_PAINTS_PER_FRAME),
        "at rest"
    );
    rig.model.take_art_frame();
    assert!(rig.model.art_wake());
    assert_eq!(kinds(&mut rig), images(10), "the next frame draws the rest");
    rig.model.take_art_frame();
    // Another visit, its grid scrolling (moved after the restore): two drawn.
    rig.model.art_off_screen();
    rig.model.note_library_offset(0.0);
    rig.model.note_library_offset(40.0);
    rig.model.note_library_offset(80.0);
    assert_eq!(
        kinds(&mut rig),
        images(super::art::FIRST_PAINTS_PER_FRAME),
        "{} first draws a frame while scrolling",
        super::art::FIRST_PAINTS_PER_FRAME
    );
    rig.model.take_art_frame();
    assert!(rig.model.art_wake(), "the wake redraws for the ones held");
    assert_eq!(kinds(&mut rig), images(4), "two more while still scrolling");
}

/// A model with no artwork setup (or a runtime with no artwork transport) draws placeholders.
#[test]
fn without_artwork_every_tile_is_its_placeholder() {
    let (mut rig, _) = library_on(true, Decoders::VideoToolbox);
    let asset = quasar_client_core::artwork::ArtAsset::parse(&format!(
        "/v1/artwork/{}.png",
        "e".repeat(64)
    ))
    .unwrap();
    assert!(matches!(
        rig.model
            .tile_art(uuid::Uuid::from_u128(7), Some(&asset), 320, true),
        super::TileArt::Placeholder
    ));
    let frame = rig.model.take_art_frame().expect("a new frame");
    assert!(frame.paints().is_empty());
}

/// A rig on the library whose artwork comes from `server` (memory only).
fn art_rig(server: &Arc<ArtServer>) -> Rig {
    let (mut rig, _) = library_on(true, Decoders::VideoToolbox);
    rig.model.artwork = Some(super::Artwork {
        dir: None,
        prepare: Arc::new(|decoded| Arc::new(decoded) as super::ArtImage),
    });
    let transport: Arc<dyn quasar_client_core::control::HttpTransport + Send + Sync> =
        Arc::clone(server) as _;
    rig.model.reset_art(Some(transport));
    rig
}

fn art_server(other: u16) -> (Arc<ArtServer>, quasar_client_core::artwork::ArtAsset) {
    let cover = format!("/v1/artwork/{}.png", "c".repeat(64));
    let asset = quasar_client_core::artwork::ArtAsset::parse(&cover).unwrap();
    let server = Arc::new(ArtServer {
        served: cover,
        calls: AtomicUsize::new(0),
        other,
    });
    (server, asset)
}

/// A row off screen queues nothing: it shows its art only once memory holds it.
#[test]
fn a_row_off_screen_asks_for_nothing() {
    let (server, asset) = art_server(404);
    let mut rig = art_rig(&server);
    let app = uuid::Uuid::from_u128(7);
    assert!(matches!(
        rig.model.tile_art(app, Some(&asset), 128, false),
        super::TileArt::Placeholder
    ));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    assert!(rig.host.timers.borrow().is_empty(), "no wake for nothing");
    assert!(matches!(
        settle_art(&mut rig, app, &asset),
        super::TileArt::Image(_)
    ));
    assert!(matches!(
        rig.model.tile_art(app, Some(&asset), 128, false),
        super::TileArt::Image(_)
    ));
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
}

/// An image a frame no longer draws is released for the view to free, and so is every image when
/// the library leaves the screen.
#[test]
fn images_no_longer_drawn_are_released() {
    let (server, asset) = art_server(404);
    let mut rig = art_rig(&server);
    let app = uuid::Uuid::from_u128(7);
    settle_art(&mut rig, app, &asset);
    let _ = rig.model.take_art_frame();
    let _ = rig.model.take_released_art();
    // The next frame draws it again: nothing released.
    rig.model.tile_art(app, Some(&asset), 128, true);
    let _ = rig.model.take_art_frame();
    assert!(rig.model.take_released_art().is_empty());
    // A frame without it (scrolled away): released.
    let _ = rig.model.take_art_frame();
    assert_eq!(rig.model.take_released_art().len(), 1);
    // Drawn again, then the library leaves the screen: released.
    rig.model.tile_art(app, Some(&asset), 128, true);
    let _ = rig.model.take_art_frame();
    rig.model.art_off_screen();
    assert_eq!(rig.model.take_released_art().len(), 1);
}

/// A load that failed wakes the model when its backoff ends, so it is retried on an idle screen.
#[test]
fn a_failed_load_wakes_the_model_for_its_retry() {
    let (server, _) = art_server(503);
    let mut rig = art_rig(&server);
    let other = quasar_client_core::artwork::ArtAsset::parse(&format!(
        "/v1/artwork/{}.png",
        "f".repeat(64)
    ))
    .unwrap();
    assert!(matches!(
        settle_art(&mut rig, uuid::Uuid::from_u128(9), &other),
        super::TileArt::Placeholder
    ));
    // Drawn once more: the failure is seen and a wake is armed for its backoff (5 s).
    rig.model
        .tile_art(uuid::Uuid::from_u128(9), Some(&other), 128, true);
    let waits: Vec<Duration> = rig
        .host
        .timers
        .borrow()
        .iter()
        .map(|(wait, _)| *wait)
        .collect();
    assert!(
        waits.iter().any(|wait| *wait > Duration::from_secs(4)),
        "{waits:?}"
    );
}

/// A frame presented after the library left the screen does not bring back what it showed.
#[test]
fn a_stale_frame_does_not_restore_what_the_tiles_showed() {
    let (server, asset) = art_server(404);
    let mut rig = art_rig(&server);
    rig.model
        .tile_art(uuid::Uuid::from_u128(7), Some(&asset), 128, true);
    let frame = rig.model.take_art_frame().expect("a frame");
    rig.model.art_off_screen();
    rig.model.art_drawn(frame);
    assert!(rig.model.art_shown().is_empty());
}

// --- the library (U4) ----------------------------------------------------------------------------

/// A library of `names` (ids 1, 2, …), the first a favourite.
fn library_of_names(names: &[&str]) -> quasar_client_core::player::LibraryState {
    use quasar_client_core::player::{LibraryItem, LibraryItemKind, LibraryState};
    LibraryState::Ready {
        items: names
            .iter()
            .enumerate()
            .map(|(index, name)| LibraryItem {
                id: uuid::Uuid::from_u128(index as u128 + 1),
                name: (*name).to_owned(),
                description: String::new(),
                cover_url: None,
                hero_url: None,
                logo_url: None,
                advertised_stream: None,
                favourite: index == 0,
                kind: LibraryItemKind::Game,
                genres: vec!["Racing".into()],
                added_at_unix_ms: Some(index as i64),
                external_source: if index % 2 == 0 {
                    "steam".into()
                } else {
                    String::new()
                },
                parent_app_id: None,
                details: Default::default(),
            })
            .collect(),
        loaded_at_unix_ms: 1,
    }
}

/// A rig signed in to A with `names` loaded, the library on screen; a build that can play.
fn library_rig(store: &Store, names: &[&str]) -> (Rig, Rc<ScriptedRuntime>) {
    library_rig_on(store, names, Form::Mac)
}

/// [`library_rig`] on a device of `form`.
fn library_rig_on(store: &Store, names: &[&str], form: Form) -> (Rig, Rc<ScriptedRuntime>) {
    let mut rig = Rig::assembled(
        store,
        TableReviewer::default().offering(A, 1),
        form,
        TEST_LIFECYCLE,
        (true, Decoders::VideoToolbox),
    );
    rig.add(A);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    let runtime = rig.runtime(0);
    let mut state = signed_in();
    state.library = library_of_names(names);
    runtime.publish(state);
    rig.model.tick();
    // A sign-in lands on Home; these tests are about the library.
    rig.model.navigate(super::nav::Route::Library);
    (rig, runtime)
}

fn favourite_of(rig: &Rig, id: u128) -> bool {
    rig.screen()
        .library()
        .and_then(|library| {
            library
                .items
                .iter()
                .find(|item| item.id == uuid::Uuid::from_u128(id))
                .map(|item| item.favourite)
        })
        .expect("the tile is drawn")
}

/// The heart moves at once; the server's answer settles it; a refusal (core rolled it back)
/// puts it back and says so on the library.
#[test]
fn a_favourite_moves_at_once_and_a_refusal_rolls_back() {
    let store = Store::new();
    let (mut rig, runtime) = library_rig(&store, &["Rally Forever", "Orbital Garden"]);
    let heart = crate::elements::app_favourite(uuid::Uuid::from_u128(2));
    assert!(!favourite_of(&rig, 2));

    // Taken: on at once, before the worker has run.
    rig.model.activate(&heart).expect("the heart takes a press");
    assert!(favourite_of(&rig, 2), "optimistic");
    runtime
        .player
        .borrow_mut()
        .favourites
        .insert(uuid::Uuid::from_u128(2), true);
    rig.worker(0);
    assert!(runtime
        .player
        .borrow()
        .dispatched
        .iter()
        .any(|action| action.contains("SetFavourite") && action.contains("favourite: true")));
    assert!(
        favourite_of(&rig, 2),
        "answered, the library not yet published"
    );
    let mut state = signed_in();
    state.library = library_of_names(&["Rally Forever", "Orbital Garden"]);
    if let quasar_client_core::player::LibraryState::Ready { items, .. } = &mut state.library {
        items[1].favourite = true;
    }
    runtime.publish(state.clone());
    rig.model.tick();
    assert!(favourite_of(&rig, 2), "the library agrees");
    assert!(rig.screen().library().unwrap().notice.is_none());

    // Refused: off at once, then back on when core rolled it back, and the library says so.
    rig.model.activate(&heart).expect("the heart takes a press");
    assert!(!favourite_of(&rig, 2), "optimistic");
    rig.worker(0); // core still says `true`: the server refused
    assert!(favourite_of(&rig, 2), "rolled back");
    let notice = rig.screen().library().unwrap().notice.clone();
    assert!(
        notice.as_deref().is_some_and(|n| n.contains("favourite")),
        "{notice:?}"
    );
}

/// The first beat waits for the library's first load to end: core's player runs one request at
/// a time, so a beat queued ahead of the load would hold the first titles back by the server's
/// time over the warm call.
#[test]
fn the_first_steam_warm_beat_waits_for_the_library() {
    use quasar_client_core::player::LibraryState;
    let store = Store::new();
    let mut rig = Rig::assembled(
        &store,
        TableReviewer::default().offering(A, 1),
        Form::Mac,
        TEST_LIFECYCLE,
        (true, Decoders::VideoToolbox),
    );
    rig.add(A);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    let runtime = rig.runtime(0);
    let beats = |runtime: &ScriptedRuntime| {
        runtime
            .dispatched
            .borrow()
            .iter()
            .filter(|action| action.contains("KeepSteamWarm"))
            .count()
    };
    let mut state = signed_in();
    state.library = LibraryState::Loading;
    runtime.publish(state.clone());
    rig.model.tick();
    assert_eq!(beats(&runtime), 0, "signed in, the library still loading");
    state.library = LibraryState::Failed;
    runtime.publish(state.clone());
    rig.model.tick();
    assert_eq!(beats(&runtime), 1, "a failed load ends the wait too");
    state.library = LibraryState::Ready {
        items: Vec::new(),
        loaded_at_unix_ms: 0,
    };
    runtime.publish(state);
    rig.model.tick();
    assert_eq!(
        beats(&runtime),
        1,
        "loaded: the period runs on, no second beat"
    );
}

/// The heartbeat (`PUT /v1/me/steam-warm`): once when the library opens, every 60 s while it
/// stays open; nothing while the window is hidden (the web client's hidden tab), while a launch
/// is out, or off the library's routes; coming back beats at once. A visible window that is not
/// key still beats, as a visible background tab does.
#[test]
fn the_steam_warm_heartbeat_follows_the_library_and_the_window() {
    use super::nav::Route;
    let store = Store::new();
    let (mut rig, runtime) = library_rig(&store, &["Rally Forever"]);
    let beats = |runtime: &ScriptedRuntime| {
        runtime
            .dispatched
            .borrow()
            .iter()
            .filter(|action| action.contains("KeepSteamWarm"))
            .count()
    };
    assert_eq!(beats(&runtime), 1, "once when the library opens");
    rig.clock.advance(Duration::from_secs(30));
    rig.model.tick();
    assert_eq!(beats(&runtime), 1);
    rig.clock.advance(Duration::from_secs(30));
    rig.model.tick();
    assert_eq!(beats(&runtime), 2, "60 s later");

    // Hidden: nothing, however long; visible again: at once.
    rig.model.window_visible_changed(false);
    rig.clock.advance(Duration::from_secs(300));
    rig.model.tick();
    assert_eq!(beats(&runtime), 2);
    rig.model.window_visible_changed(true);
    rig.model.tick();
    assert_eq!(beats(&runtime), 3, "back: at once");

    // Visible but not key: it goes on.
    rig.model.window_key_changed(false);
    rig.clock.advance(Duration::from_secs(60));
    rig.model.tick();
    assert_eq!(
        beats(&runtime),
        4,
        "a visible window keeps the library open"
    );
    rig.model.window_key_changed(true);
    rig.model.tick();
    assert_eq!(beats(&runtime), 4);

    // A launch holds it until a session or a problem shows.
    let actions = rig.model.runtime_actions().expect("a runtime");
    (actions.launch)(uuid::Uuid::from_u128(1));
    rig.clock.advance(Duration::from_secs(120));
    rig.model.tick();
    assert_eq!(beats(&runtime), 4, "held by the launch");
    let mut state = signed_in();
    state.library = library_of_names(&["Rally Forever"]);
    state.problem = Some(quasar_client_core::player::PlayerProblem {
        kind: quasar_client_core::player::ProblemKind::NoHost,
        message: "No host can take this session.".into(),
        retryable: false,
        session_id: None,
        retry_after_secs: None,
        min_client_version: None,
        latest_client_version: None,
        launch_failure: None,
        launch_refusal: None,
        server_failure: None,
        home_in_use_reason: None,
        cause: Default::default(),
    });
    runtime.publish(state);
    rig.model.tick();
    rig.model.tick();
    assert_eq!(beats(&runtime), 5, "the launch ended in a problem");

    // Off the library's routes: nothing.
    assert!(rig.model.navigate(Route::Account));
    rig.clock.advance(Duration::from_secs(120));
    rig.model.tick();
    assert_eq!(beats(&runtime), 5);
}

/// The play history (what the sorts and captions read) is asked for once the library has loaded.
#[test]
fn the_play_history_is_asked_for_once_the_library_loads() {
    let store = Store::new();
    let (mut rig, runtime) = library_rig(&store, &["Rally Forever"]);
    let asked = |runtime: &ScriptedRuntime| {
        runtime
            .dispatched
            .borrow()
            .iter()
            .filter(|action| action.contains("LoadPlayHistory"))
            .count()
    };
    assert_eq!(asked(&runtime), 1);
    let mut state = signed_in();
    state.library = library_of_names(&["Rally Forever", "Tidepool"]);
    runtime.publish(state);
    rig.model.tick();
    assert_eq!(asked(&runtime), 1, "once per runtime");
}

/// The sentence under "Nothing matches" quotes the first forty letters of a long search, whole
/// ones: an accent of its own is not cut from its letter.
#[test]
fn a_long_search_without_matches_is_quoted_short() {
    let store = Store::new();
    let (mut rig, _) = library_rig(&store, &["Rally Forever"]);
    assert!(rig.model.navigate(super::nav::Route::Search));
    let mut quoted = |search: &str| {
        rig.model.library_query_changed(search);
        let library = rig.screen().library().cloned().unwrap();
        let body = library.empty.expect("nothing matches").body;
        let quote = body.strip_prefix("No app matches “").unwrap();
        quote.strip_suffix("” in this filter.").unwrap().to_owned()
    };
    let forty = "z".repeat(40);
    assert_eq!(quoted(&forty), forty, "not cut");
    assert_eq!(quoted(&format!("{forty}z")), format!("{forty}…"));
    let ends_in_a_space = format!("{} zz", "z".repeat(39));
    assert_eq!(quoted(&ends_in_a_space), format!("{}…", "z".repeat(39)));
    let accented = "z\u{301}";
    assert_eq!(
        quoted(&accented.repeat(41)),
        format!("{}…", accented.repeat(40))
    );
}

/// Search, kind, sort and genre are the model's: the grid follows each, and the empty state's
/// button undoes them.
#[test]
fn the_librarys_choices_filter_sort_and_undo() {
    let store = Store::new();
    let (mut rig, _) = library_rig(&store, &["Rally Forever", "Orbital Garden", "Night Train"]);
    let names = |rig: &Rig| -> Vec<String> {
        rig.screen()
            .library()
            .map(|library| library.items.iter().map(|item| item.name.clone()).collect())
            .unwrap_or_default()
    };
    // Grouped by source: Steam (1 and 3), then Manual (2); A–Z inside each.
    assert_eq!(
        names(&rig),
        ["Night Train", "Rally Forever", "Orbital Garden"]
    );
    // The query is the Search page's (the Library has no field): typed on the Library it does
    // not narrow it unseen.
    rig.model.library_query_changed("orbtal");
    assert_eq!(names(&rig).len(), 3, "the Library ignores the query");
    assert!(rig.model.navigate(super::nav::Route::Search));
    assert_eq!(names(&rig), ["Orbital Garden"], "a typo still finds it");
    let _ = rig.model.take_scroll_request();
    rig.model.library_query_changed("orbitl");
    assert_eq!(names(&rig), ["Orbital Garden"]);
    assert_eq!(
        rig.model.take_scroll_request(),
        Some(super::ScrollRequest::Top)
    );
    rig.model.library_query_changed("zzzz");
    let library = rig.screen().library().cloned().unwrap();
    assert!(library.items.is_empty());
    let empty = library.empty.expect("an empty state");
    assert_eq!(empty.title, "Nothing matches");
    rig.model
        .activate(crate::elements::LIBRARY_EMPTY_ACTION)
        .expect("the empty state's button");
    assert_eq!(names(&rig).len(), 3, "back to everything");
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(crate::elements::LIBRARY_SEARCH.into())),
        "the Search page's undo focuses its field"
    );
    assert!(rig.model.navigate(super::nav::Route::Library));

    rig.model
        .activate(&crate::elements::kind_choice(
            super::library::KindFilter::Favourite,
        ))
        .expect("the Favourites segment");
    assert_eq!(names(&rig), ["Rally Forever"]);
    rig.model
        .activate(&crate::elements::kind_choice(
            super::library::KindFilter::All,
        ))
        .unwrap();
    // No play history yet: A–Z only, no sort offered.
    assert!(rig.screen().library().unwrap().sorts.is_empty());
}

/// ⌘K opens the palette over the frame, fresh; typing ranks the games; Return opens the game's
/// page and closes it; Escape closes it with focus back on the bar.
#[test]
fn the_palette_finds_a_game_and_opens_its_page() {
    use super::library::PaletteCommand;
    use super::nav::Route;
    let store = Store::new();
    let (mut rig, _) = library_rig(&store, &["Rally Forever", "Orbital Garden"]);
    rig.model.palette_command(PaletteCommand::Toggle);
    let palette = frame_of(&rig).palette.expect("open");
    assert_eq!(palette.groups[0].title, "Actions");
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(crate::elements::PALETTE_SEARCH.into()))
    );
    // Modal: only the palette's elements.
    assert!(crate::elements::elements(&rig.screen())
        .iter()
        .all(|element| element.id.starts_with("palette.")));
    rig.model.palette_query_changed("orbit");
    let palette = frame_of(&rig).palette.expect("open");
    assert_eq!(palette.groups[0].title, "Games");
    assert_eq!(palette.groups[0].items[0].label, "Orbital Garden");
    assert!(palette.groups[0].items[0].selected);
    rig.model.palette_command(PaletteCommand::Run);
    assert!(frame_of(&rig).palette.is_none());
    assert_eq!(rig.model.route(), Route::Game(uuid::Uuid::from_u128(2)));

    rig.model.palette_command(PaletteCommand::Toggle);
    rig.model.palette_command(PaletteCommand::Down);
    rig.model.palette_command(PaletteCommand::Close);
    assert!(frame_of(&rig).palette.is_none());
    assert!(
        matches!(rig.model.take_focus(), Some(FocusTarget::Element(id)) if id.starts_with("nav."))
    );
}

/// Issue #90: a Go shortcut (⌘1, ⌘2, ⌘,) pressed while the palette is open goes there and
/// closes the palette, as picking a palette row does; focus goes where the new route puts it,
/// not to a field that is no longer drawn. Pressing the shortcut of the route already on screen
/// closes it too.
#[test]
fn a_go_shortcut_under_the_palette_closes_it() {
    use super::library::PaletteCommand;
    use super::nav::Destination;
    let store = Store::new();
    let (mut rig, _) = library_rig(&store, &["Rally Forever", "Orbital Garden"]);
    for destination in [
        Destination::Library,
        Destination::Account,
        Destination::Home,
    ] {
        rig.model.palette_command(PaletteCommand::Open);
        assert!(rig.model.palette_open());
        let _ = rig.model.take_focus();
        let _ = rig.model.go_to(destination);
        assert!(
            !rig.model.palette_open(),
            "{destination:?} closes the palette"
        );
        assert!(frame_of(&rig).palette.is_none());
        assert_eq!(rig.model.route(), destination.route());
        // Focus goes where the route puts it (its nav item; Account's first section), never
        // to the palette's field.
        assert!(
            matches!(rig.model.take_focus(), Some(FocusTarget::Element(id)) if !id.starts_with("palette.")),
            "{destination:?} moves focus off the palette"
        );
    }
    // The route on screen already: nothing to move to, but the palette still closes.
    rig.model.palette_command(PaletteCommand::Open);
    assert!(!rig.model.go_to(Destination::Home));
    assert!(!rig.model.palette_open());
}

/// Issue #90: Forward (⌘]) under the palette moves the page and closes the palette, as a Go
/// shortcut does, so nothing is left drawn with its field unfocused.
#[test]
fn forward_under_the_palette_closes_it() {
    use super::library::PaletteCommand;
    use super::nav::Destination;
    let store = Store::new();
    let (mut rig, _) = library_rig(&store, &["Rally Forever", "Orbital Garden"]);
    let start = rig.model.route();
    assert!(rig.model.go_to(Destination::Account));
    assert!(rig.model.go_back());
    rig.model.palette_command(PaletteCommand::Open);
    assert!(rig.model.palette_open());
    let _ = rig.model.take_focus();
    assert!(rig.model.go_forward());
    assert_ne!(rig.model.route(), start);
    assert_eq!(rig.model.route(), Destination::Account.route());
    assert!(!rig.model.palette_open(), "Forward closes the palette");
    assert!(
        matches!(rig.model.take_focus(), Some(FocusTarget::Element(id)) if !id.starts_with("palette.")),
        "focus goes to the new page, not the palette"
    );
}

/// Issue #90: Back (Escape, ⌘[, B) with the palette still drawn closes it first, whatever has
/// focus, and does not move the page under it.
#[test]
fn back_closes_a_drawn_palette_before_the_page_moves() {
    use super::library::PaletteCommand;
    use super::nav::Route;
    let store = Store::new();
    let (mut rig, _) = library_rig(&store, &["Rally Forever", "Orbital Garden"]);
    assert!(rig.model.navigate(Route::Game(uuid::Uuid::from_u128(2))));
    rig.model.palette_command(PaletteCommand::Open);
    let _ = rig.model.take_focus();
    assert!(
        rig.model.go_back(),
        "Back did something: it closed the palette"
    );
    assert!(!rig.model.palette_open());
    assert_eq!(rig.model.route(), Route::Game(uuid::Uuid::from_u128(2)));
    assert!(
        matches!(rig.model.take_focus(), Some(FocusTarget::Element(id)) if id.starts_with("nav."))
    );
    // Nothing over the page now: the next Back moves the page.
    assert!(rig.model.go_back());
    assert_ne!(rig.model.route(), Route::Game(uuid::Uuid::from_u128(2)));
}

/// Issue #100: the window-level Escape fallback (`escape_palette`) closes a visible palette and
/// returns true so the view consumes the key; when no palette is visible (closed, covered by the
/// on-screen keyboard, or outside the frame) it returns false so the key propagates.
#[test]
fn escape_palette_closes_a_visible_palette_and_leaves_other_layers_alone() {
    use super::library::PaletteCommand;
    use super::nav::Route;
    let store = Store::new();
    let (mut rig, _) = library_rig(&store, &["Rally Forever", "Orbital Garden"]);
    assert!(rig.model.navigate(Route::Game(uuid::Uuid::from_u128(2))));
    assert!(!rig.model.escape_palette(), "closed palette does nothing");

    // Open inside the frame: closes the palette, restores nav focus, keeps the route.
    rig.model.palette_command(PaletteCommand::Open);
    let _ = rig.model.take_focus();
    assert!(rig.model.palette_visible());
    assert!(rig.model.escape_palette());
    assert!(!rig.model.palette_open());
    assert_eq!(rig.model.route(), Route::Game(uuid::Uuid::from_u128(2)));
    assert!(
        matches!(rig.model.take_focus(), Some(FocusTarget::Element(id)) if id.starts_with("nav."))
    );
    assert!(!rig.model.escape_palette(), "already closed");

    // Covered by the on-screen keyboard: does not close the palette underneath.
    rig.model
        .pad_activate(crate::elements::FRAME_SEARCH)
        .unwrap();
    assert!(rig.model.palette_open());
    assert!(rig.model.keyboard_open());
    assert!(!rig.model.palette_visible());
    assert!(!rig.model.escape_palette());
    assert!(rig.model.palette_open());
    assert!(rig.model.keyboard_open());

    // Closing the keyboard makes the palette the visible top layer again.
    rig.model.keyboard_input(super::keyboard::Input::Close);
    assert!(!rig.model.keyboard_open());
    assert!(rig.model.palette_visible());
    assert!(rig.model.escape_palette());
    assert!(!rig.model.palette_open());
}

/// Issue #100 review: `go_back()` closes an open on-screen keyboard first, before the palette
/// underneath it and before moving history.
#[test]
fn go_back_closes_on_screen_keyboard_before_palette_and_history() {
    use super::nav::Route;
    let store = Store::new();
    let (mut rig, _) = library_rig(&store, &["Rally Forever", "Orbital Garden"]);
    assert_eq!(rig.model.route(), Route::Library);
    assert!(rig.model.can_go_back(), "Home is behind Library in history");

    // Open the palette with the on-screen keyboard over its search field.
    rig.model
        .pad_activate(crate::elements::FRAME_SEARCH)
        .unwrap();
    assert!(rig.model.palette_open());
    assert!(rig.model.keyboard_open());

    // First Back: closes the on-screen keyboard alone, leaving the palette open on Library.
    assert!(rig.model.go_back());
    assert!(!rig.model.keyboard_open(), "Back closes the keyboard first");
    assert!(
        rig.model.palette_open(),
        "palette stays open when Back closes the keyboard above it"
    );
    assert_eq!(
        rig.model.route(),
        Route::Library,
        "Back must not move history under the keyboard and palette"
    );

    // Second Back: closes the palette, still keeping the route.
    assert!(rig.model.go_back());
    assert!(!rig.model.palette_open());
    assert_eq!(rig.model.route(), Route::Library);

    // Third Back: moves history back to Home.
    assert!(rig.model.go_back());
    assert_eq!(rig.model.route(), Route::Home);
}

/// PR #387 review: the palette's results scroll the selection into view on a key's or a pad's
/// move only: the moves count goes up for Up and Down, not for typing (which starts at the top)
/// nor for anything a pointer does.
#[test]
fn the_palettes_moves_count_key_and_pad_moves_only() {
    use super::library::PaletteCommand;
    let store = Store::new();
    let (mut rig, _) = library_rig(&store, &["Rally Forever", "Orbital Garden"]);
    rig.model.palette_command(PaletteCommand::Toggle);
    assert_eq!(frame_of(&rig).palette.expect("open").moves, 0);
    rig.model.palette_command(PaletteCommand::Down);
    rig.model.ui_input(super::ui_input::UiInput::Move(
        super::spatial::Direction::Down,
    ));
    assert_eq!(frame_of(&rig).palette.expect("open").moves, 2);
    rig.model.palette_query_changed("r");
    let palette = frame_of(&rig).palette.expect("open");
    assert_eq!(palette.moves, 2, "typing is not a move");
    assert!(palette.rows().next().is_some_and(|row| row.selected));
}

/// The strip's search field is the Search entry: ⌘3 (Open) and ⌘K (Toggle) both open the palette
/// with its field focused (Open leaves an open one be), and a query that matches nothing offers
/// the Search page with the query in its field. The strip has no Search item to click.
#[test]
fn the_search_entry_opens_the_palette_and_a_miss_offers_the_search_page() {
    use super::library::PaletteCommand;
    use super::nav::Route;
    let store = Store::new();
    let (mut rig, _) = library_rig(&store, &["Rally Forever", "Orbital Garden"]);
    assert!(crate::elements::elements(&rig.screen())
        .iter()
        .all(|element| element.id != "nav.search"));
    rig.model.palette_command(PaletteCommand::Open);
    assert!(rig.model.palette_open());
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(crate::elements::PALETTE_SEARCH.into()))
    );
    rig.model.palette_query_changed("orb");
    rig.model.palette_command(PaletteCommand::Open);
    assert!(rig.model.palette_open(), "Open does not close it");
    assert_eq!(
        frame_of(&rig).palette.expect("open").query,
        "orb",
        "nor start it over"
    );
    rig.model.palette_command(PaletteCommand::Close);
    // The same entry through the strip's field.
    rig.model.activate(crate::elements::FRAME_SEARCH).unwrap();
    assert!(rig.model.palette_open());

    rig.model.palette_query_changed("zzzz");
    let palette = frame_of(&rig).palette.expect("open");
    assert_eq!(palette.groups[0].title, "No matches");
    assert_eq!(palette.groups[0].items[0].label, "Search page");
    rig.model.palette_command(PaletteCommand::Run);
    assert!(!rig.model.palette_open());
    assert_eq!(rig.model.route(), Route::Search);
    assert_eq!(rig.model.library_choices().query, "zzzz");
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(crate::elements::LIBRARY_SEARCH.into()))
    );
}

/// A controller's bumpers step the strip's items (Home, Library, Account); the Search page has
/// no item, so they step over it.
#[test]
fn the_bumpers_step_over_the_search_page() {
    use super::nav::Route;
    use super::ui_input::UiInput;
    let store = Store::new();
    let (mut rig, _) = library_rig(&store, &["Rally Forever"]);
    rig.model.navigate(Route::Library);
    rig.model.ui_input(UiInput::NextSection);
    assert_eq!(rig.model.route(), Route::Account);
    rig.model.navigate(Route::Search);
    rig.model.ui_input(UiInput::PreviousSection);
    assert_eq!(rig.model.route(), Route::Library);
}

/// A tile opens its game's page; the index jumps; a tile focused off screen is revealed.
#[test]
fn tiles_open_their_page_and_the_grid_scrolls_where_asked() {
    use super::nav::Route;
    let store = Store::new();
    let (mut rig, _) = library_rig(&store, &["Rally Forever", "Orbital Garden"]);
    let open = crate::elements::app_open(uuid::Uuid::from_u128(1));
    rig.model.activate(&open).expect("a tile takes a press");
    assert_eq!(rig.model.route(), Route::Game(uuid::Uuid::from_u128(1)));
    rig.model.go_back();
    rig.model.reveal(&open);
    assert_eq!(
        rig.model.take_scroll_request(),
        Some(super::ScrollRequest::Reveal(open))
    );
    rig.model.reveal(crate::elements::NAV_HOME);
    assert_eq!(rig.model.take_scroll_request(), None, "only tiles");
}

/// 600 titles: the page (base order, fuzzy search, sort, grouping, letters, captions) is built
/// well inside a frame, and the grid lays out only the rows near the viewport. Prints what it
/// measured (a debug build: a release build is several times faster).
#[test]
fn a_600_title_library_is_organised_inside_a_frame_and_drawn_in_part() {
    use super::library::{Choices, SortMode};
    use crate::fixtures::{big_items, library_of};
    let items = big_items(600);
    let cases = [
        ("a-z", Choices::default()),
        (
            "typing",
            Choices {
                query: "zephr odysey".into(),
                ..Choices::default()
            },
        ),
        (
            "recently added",
            Choices {
                sort: SortMode::Added,
                ..Choices::default()
            },
        ),
    ];
    for (name, choices) in cases {
        let runs = 5;
        let started = quasar_client_core::timing::Instant::now();
        let mut library = None;
        for _ in 0..runs {
            library = Some(library_of(
                items.clone(),
                Some(Vec::new()),
                choices.clone(),
                false,
            ));
        }
        let each = started.elapsed() / runs;
        let library = library.expect("built");
        #[allow(clippy::print_stdout)] // the measurement is the point
        {
            println!(
                "600 titles, {name}: {each:?} per page, {} tiles",
                library.items.len()
            );
        }
        assert!(
            each < Duration::from_millis(250),
            "{name}: {each:?} to build the page"
        );
        let layout = super::grid::Layout::new(&library.blocks, 1024.0);
        let near = layout.rows_near(0.0, 600.0);
        // Home's 128-point tiles: seven across at 1024 points, so three viewports are ~9 rows.
        assert!(
            layout.items_in(near).len() <= 70,
            "{name}: the first screen draws a few rows, not the list"
        );
    }
}

/// A library state for `names` with app `fav` favourited or not.
fn library_with_favourite(names: &[&str], fav: u128, on: bool) -> PlayerState {
    let mut state = signed_in();
    state.library = library_of_names(names);
    if let quasar_client_core::player::LibraryState::Ready { items, .. } = &mut state.library {
        for item in items.iter_mut() {
            if item.id == uuid::Uuid::from_u128(fav) {
                item.favourite = on;
            }
        }
    }
    state
}

/// Three toggles in quick succession (on, off, on): only the answer to the last one settles the
/// heart. The first two answers, and the libraries published after them, do not undo the press
/// still out.
#[test]
fn rapid_toggles_are_settled_only_by_the_latest_answer() {
    let names = ["Rally Forever", "Orbital Garden"];
    let store = Store::new();
    let (mut rig, runtime) = library_rig(&store, &names);
    let heart = crate::elements::app_favourite(uuid::Uuid::from_u128(2));
    runtime
        .player
        .borrow_mut()
        .favourite_answers
        .extend([true, false, true]);
    for _ in 0..3 {
        rig.model.activate(&heart).expect("the heart takes a press");
    }
    assert!(favourite_of(&rig, 2), "on, off, on: on");

    // The first toggle's job, its answer, and its library.
    assert!(runtime.run_one_job());
    rig.model.drain();
    assert!(favourite_of(&rig, 2));
    runtime.publish(library_with_favourite(&names, 2, true));
    rig.model.tick();
    assert!(favourite_of(&rig, 2));
    // The second: the library says off, but the third press is still out.
    assert!(runtime.run_one_job());
    rig.model.drain();
    runtime.publish(library_with_favourite(&names, 2, false));
    rig.model.tick();
    assert!(favourite_of(&rig, 2), "the third toggle is still out");
    // The third: answered, then the library agrees and the entry goes.
    assert!(runtime.run_one_job());
    rig.model.drain();
    assert!(favourite_of(&rig, 2));
    runtime.publish(library_with_favourite(&names, 2, true));
    rig.model.tick();
    assert!(favourite_of(&rig, 2));
    assert!(rig.model.library.pending.is_empty(), "settled");
    assert!(rig.screen().library().unwrap().notice.is_none());
}

/// A library reload published while a toggle is out does not undo the heart; the answer does.
#[test]
fn a_reload_during_a_toggle_keeps_the_heart_until_the_answer() {
    let names = ["Rally Forever", "Orbital Garden"];
    let store = Store::new();
    let (mut rig, runtime) = library_rig(&store, &names);
    runtime
        .player
        .borrow_mut()
        .favourite_answers
        .push_back(true);
    rig.model
        .activate(&crate::elements::app_favourite(uuid::Uuid::from_u128(2)))
        .unwrap();
    // A reload from before the toggle reached the server.
    runtime.publish(library_with_favourite(&names, 2, false));
    rig.model.tick();
    assert!(favourite_of(&rig, 2), "the press still shows");
    rig.worker(0);
    runtime.publish(library_with_favourite(&names, 2, true));
    rig.model.tick();
    assert!(favourite_of(&rig, 2));
    assert!(rig.model.library.pending.is_empty());
}

/// An answered toggle lasts until the next publish only: whatever the library says then wins.
#[test]
fn an_answered_toggle_expires_at_the_next_publish() {
    let names = ["Rally Forever", "Orbital Garden"];
    let store = Store::new();
    let (mut rig, runtime) = library_rig(&store, &names);
    runtime
        .player
        .borrow_mut()
        .favourite_answers
        .push_back(true);
    rig.model
        .activate(&crate::elements::app_favourite(uuid::Uuid::from_u128(2)))
        .unwrap();
    rig.worker(0);
    assert!(
        favourite_of(&rig, 2),
        "core's answer, until the next publish"
    );
    // The server's library says otherwise (another device took it off): it wins.
    runtime.publish(library_with_favourite(&names, 2, false));
    rig.model.tick();
    assert!(!favourite_of(&rig, 2), "the server's value");
    assert!(rig.model.library.pending.is_empty());
}

/// While the palette is open a controller drives it, never the frame behind it: the d-pad moves
/// its selection, A runs the row, B closes it; no focus move or Back reaches the frame.
#[test]
fn a_controller_drives_the_palette_not_the_frame() {
    use super::library::PaletteCommand;
    use super::nav::Route;
    use super::spatial::Direction;
    use super::ui_input::UiInput;
    let store = Store::new();
    let (mut rig, _) = library_rig(&store, &["Rally Forever", "Orbital Garden"]);
    assert!(rig.model.navigate(Route::Home));
    rig.model.palette_command(PaletteCommand::Toggle);
    rig.model.ui_input(UiInput::Back);
    assert!(!rig.model.palette_open(), "B closes the palette");
    assert_eq!(rig.model.route(), Route::Home, "and does not go back");

    rig.model.palette_command(PaletteCommand::Toggle);
    rig.model.ui_input(UiInput::Move(Direction::Down));
    rig.model.ui_input(UiInput::Move(Direction::Down));
    rig.model.ui_input(UiInput::NextSection);
    assert!(!rig.model.has_ui_commands(), "no focus move for the frame");
    let palette = frame_of(&rig).palette.expect("open");
    let selected: Vec<&str> = palette
        .rows()
        .filter(|row| row.selected)
        .map(|row| row.label.as_str())
        .collect();
    assert_eq!(selected, ["Go to Search"]);
    assert_eq!(
        rig.model.route(),
        Route::Home,
        "the bumper did not move the frame"
    );
    rig.model.ui_input(UiInput::Activate);
    assert!(!rig.model.palette_open());
    assert_eq!(rig.model.route(), Route::Search);
}

/// The palette belongs to the frame: signing out (or a session) takes it away.
#[test]
fn the_palette_closes_when_the_frame_leaves() {
    use super::library::PaletteCommand;
    let store = Store::new();
    let (mut rig, runtime) = library_rig(&store, &["Rally Forever"]);
    rig.model.palette_command(PaletteCommand::Toggle);
    assert!(rig.model.palette_open());
    // The frame leaves the screen (here: the player is no longer signed in).
    runtime.publish(PlayerState::default());
    rig.model.tick();
    assert!(!rig.model.palette_open(), "gone with the frame");
    let (mut rig, _) = library_rig(&Store::new(), &["Rally Forever"]);
    rig.model.palette_command(PaletteCommand::Toggle);
    rig.model.sign_out();
    assert!(!rig.model.palette_open(), "a sign-out closes it");
}

/// Focus moving to a tile asks the view to scroll it in, then to focus it on that frame.
#[test]
fn a_tile_off_screen_is_scrolled_in_then_focused() {
    let store = Store::new();
    let (mut rig, _) = library_rig(&store, &["Rally Forever"]);
    let _ = rig.model.take_focus();
    let tile = crate::elements::app_open(uuid::Uuid::from_u128(1));
    rig.model.reveal(&tile);
    assert_eq!(
        rig.model.take_scroll_request(),
        Some(super::ScrollRequest::Reveal(tile.clone()))
    );
    assert_eq!(rig.model.take_focus(), Some(FocusTarget::Element(tile)));
}

// --- Home (U3) -----------------------------------------------------------------------------------

fn count_dispatched(runtime: &ScriptedRuntime, what: &str) -> usize {
    runtime
        .dispatched
        .borrow()
        .iter()
        .filter(|action| action.contains(what))
        .count()
}

/// A signed-in state with `names` loaded and one highlight (the second app, most played).
fn home_state(names: &[&str]) -> PlayerState {
    use quasar_client_core::player::{HighlightItem, HighlightReason, HighlightsState};
    let mut state = signed_in();
    state.library = library_of_names(names);
    state.highlights = HighlightsState::Ready {
        items: vec![HighlightItem {
            app_id: uuid::Uuid::from_u128(2),
            reason: HighlightReason::MostPlayed,
            session_id: None,
            session_started_at_unix_ms: None,
            play_seconds: 7_200,
            last_played_at_unix_ms: None,
        }],
        loaded_at_unix_ms: 1,
    };
    state
}

/// The highlights are asked for once the library has loaded (they join on it), once; entering
/// Home again asks for them and the play history again, at most every `REFRESH_MIN_MS`.
#[test]
fn home_asks_for_its_data_on_sign_in_and_when_entered() {
    use super::nav::Route;
    let store = Store::new();
    let mut rig = framed_rig(&store);
    let runtime = rig.runtime(0);
    assert_eq!(rig.model.route(), Route::Home, "a sign-in lands on Home");
    assert_eq!(
        count_dispatched(&runtime, "LoadHighlights"),
        0,
        "no library yet"
    );
    let mut state = signed_in();
    state.library = library_of_names(&["Rally Forever", "Orbital Garden"]);
    runtime.publish(state.clone());
    rig.model.tick();
    assert_eq!(count_dispatched(&runtime, "LoadHighlights"), 1);
    assert_eq!(count_dispatched(&runtime, "LoadHomeLayout"), 1);
    runtime.publish(state.clone());
    rig.model.tick();
    assert_eq!(count_dispatched(&runtime, "LoadHighlights"), 1, "once");
    assert_eq!(count_dispatched(&runtime, "LoadHomeLayout"), 1, "once");
    let history = count_dispatched(&runtime, "LoadPlayHistory");

    // Away and straight back: too soon to ask again.
    assert!(rig.model.navigate(Route::Library));
    assert!(rig.model.navigate(Route::Home));
    assert_eq!(count_dispatched(&runtime, "LoadHighlights"), 1);
    // Later: entering Home refreshes it, and only entering does.
    rig.clock
        .advance(Duration::from_millis(super::home::REFRESH_MIN_MS as u64));
    rig.model.tick();
    assert_eq!(
        count_dispatched(&runtime, "LoadHighlights"),
        1,
        "not every frame"
    );
    assert!(rig.model.navigate(Route::Account));
    assert!(rig.model.go_back());
    assert_eq!(count_dispatched(&runtime, "LoadHighlights"), 2);
    assert_eq!(count_dispatched(&runtime, "LoadHomeLayout"), 2);
    assert_eq!(count_dispatched(&runtime, "LoadPlayHistory"), history + 1);

    // The library goes (a sign-out) and loads again: asked again.
    let mut gone = signed_in();
    gone.library = quasar_client_core::player::LibraryState::Loading;
    runtime.publish(gone);
    rig.model.tick();
    runtime.publish(state);
    rig.model.tick();
    assert_eq!(count_dispatched(&runtime, "LoadHighlights"), 3);
    assert_eq!(count_dispatched(&runtime, "LoadHomeLayout"), 3);
}

/// Home's focus lands on the stage's Play (design language §3.3) as soon as Play is drawn, once
/// per visit: not again after the person moved it, and back on Play when Home is entered afresh.
#[test]
fn homes_focus_lands_on_the_stages_play() {
    use super::nav::Route;
    let store = Store::new();
    let mut rig = Rig::playing_with(
        &store,
        TableReviewer::default().offering(A, 1),
        true,
        Decoders::VideoToolbox,
    );
    rig.add(A);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    let runtime = rig.runtime(0);
    // Before the highlights arrive there is no Play to take focus.
    let _ = rig.model.take_focus();
    assert_eq!(rig.model.take_focus(), None);
    runtime.publish(home_state(&["Rally Forever", "Orbital Garden"]));
    rig.model.tick();
    let play = FocusTarget::Element(crate::elements::HOME_HERO_LAUNCH.to_owned());
    assert_eq!(rig.model.take_focus(), Some(play.clone()));
    assert_eq!(rig.model.take_focus(), None, "once");
    // The person moves on; Library and back: Home gives focus back to what had it.
    rig.model.reveal(crate::elements::HOME_HERO_OPEN);
    let _ = rig.model.take_focus();
    assert!(rig.model.navigate(Route::Library));
    let _ = rig.model.take_focus();
    assert!(rig.model.go_back());
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(
            crate::elements::HOME_HERO_OPEN.to_owned()
        ))
    );
    assert_eq!(rig.model.take_focus(), None);
}

/// The strip's account menu (design language §3.3): the avatar opens it with focus on its first
/// item, Escape (Back) closes it with focus back on the avatar, a route change closes it; its
/// items are elements only while it is open. The strip's search field opens the palette.
#[test]
fn the_account_menu_holds_change_server_and_sign_out() {
    use super::library::PaletteCommand;
    use super::nav::Route;
    use crate::elements::{self, FRAME_ACCOUNT, FRAME_CHANGE_SERVER, FRAME_SEARCH, FRAME_SIGN_OUT};
    let store = Store::new();
    let mut rig = Rig::playing_with(
        &store,
        TableReviewer::default().offering(A, 1),
        true,
        Decoders::VideoToolbox,
    );
    rig.add(A);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    let listed = |rig: &Rig, id: &str| {
        elements::elements(&rig.screen())
            .iter()
            .any(|element| element.id == id)
    };
    assert!(listed(&rig, FRAME_ACCOUNT) && listed(&rig, FRAME_SEARCH));
    assert!(!listed(&rig, FRAME_SIGN_OUT), "closed: no items");
    let _ = rig.model.take_focus();

    rig.model.activate(FRAME_ACCOUNT).unwrap();
    assert!(rig.model.account_menu_open());
    assert!(listed(&rig, FRAME_CHANGE_SERVER) && listed(&rig, FRAME_SIGN_OUT));
    assert!(listed(&rig, elements::FRAME_ACCOUNT_SETTINGS));
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(
            elements::FRAME_ACCOUNT_SETTINGS.to_owned()
        ))
    );
    assert!(rig.model.go_back(), "Escape closes the menu");
    assert!(!rig.model.account_menu_open());
    assert_eq!(rig.model.route(), Route::Home, "and goes nowhere");
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(FRAME_ACCOUNT.to_owned()))
    );

    rig.model.activate(FRAME_ACCOUNT).unwrap();
    assert!(rig.model.navigate(Route::Library));
    assert!(!rig.model.account_menu_open(), "a route change closes it");

    // Account settings is the one way to Account from the strip: the menu goes with the route.
    rig.model.activate(FRAME_ACCOUNT).unwrap();
    rig.model
        .activate(elements::FRAME_ACCOUNT_SETTINGS)
        .unwrap();
    assert_eq!(rig.model.route(), Route::Account);
    assert!(!rig.model.account_menu_open());
    assert!(rig.model.navigate(Route::Library));

    rig.model.activate(FRAME_SEARCH).unwrap();
    assert!(
        rig.model.palette_open(),
        "the search field opens the palette"
    );
    rig.model.palette_command(PaletteCommand::Toggle);

    // ⌘K closes it.
    rig.model.activate(FRAME_ACCOUNT).unwrap();
    rig.model.palette_command(PaletteCommand::Toggle);
    assert!(!rig.model.account_menu_open(), "⌘K closes the menu");
    rig.model.palette_command(PaletteCommand::Toggle);

    // Tab past its items: focus inside keeps it, unknown focus changes nothing, focus outside
    // (after it was inside) closes it.
    rig.model.activate(FRAME_ACCOUNT).unwrap();
    rig.model.account_menu_focus_moved(Some(elements::NAV_HOME));
    assert!(
        rig.model.account_menu_open(),
        "not reached yet: the frame it opens"
    );
    rig.model
        .account_menu_focus_moved(Some(FRAME_CHANGE_SERVER));
    rig.model.account_menu_focus_moved(Some(FRAME_SIGN_OUT));
    rig.model.account_menu_focus_moved(None);
    assert!(rig.model.account_menu_open());
    rig.model.account_menu_focus_moved(Some(elements::NAV_BACK));
    assert!(!rig.model.account_menu_open(), "Tab out closes it");

    // A click, Enter or a screen reader's press on an item goes through `activate`: Change server
    // leaves the frame for the servers without signing out, and the menu closes.
    rig.model.activate(FRAME_ACCOUNT).unwrap();
    rig.model.activate(FRAME_CHANGE_SERVER).unwrap();
    assert!(!rig.model.account_menu_open(), "Change server closes it");
    assert!(
        matches!(rig.screen(), Screen::Servers(_) | Screen::AddServer(_)),
        "Change server leaves for the servers, or for adding one"
    );
    assert!(
        !entries(&rig.log)
            .iter()
            .any(|line| line.ends_with(".sign_out")),
        "Change server does not sign out"
    );
}

/// Sign out from the account menu, through `activate` as a click, Enter or a screen reader's press
/// does: it signs out, and the menu is closed afterwards.
#[test]
fn sign_out_from_the_account_menu_closes_it() {
    use crate::elements::{FRAME_ACCOUNT, FRAME_SIGN_OUT};
    let store = Store::new();
    let mut rig = Rig::playing_with(
        &store,
        TableReviewer::default().offering(A, 1),
        true,
        Decoders::VideoToolbox,
    );
    rig.add(A);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    rig.model.activate(FRAME_ACCOUNT).unwrap();
    assert!(rig.model.account_menu_open());
    rig.model.activate(FRAME_SIGN_OUT).unwrap();
    assert!(!rig.model.account_menu_open());
    let sign_outs = entries(&rig.log)
        .iter()
        .filter(|line| line.ends_with(".sign_out"))
        .count();
    assert_eq!(sign_outs, 1, "Sign out signs out, once");
}

/// The hero's Play launches the featured app (the server's first highlight) through the
/// library's launch path; Details and a rail tile open the game's page; the last highlights stay
/// on screen while a refetch is out.
#[test]
fn home_plays_the_featured_app_and_tiles_open_their_page() {
    use super::nav::Route;
    use quasar_client_core::player::HighlightsState;
    let store = Store::new();
    let mut rig = Rig::playing_with(
        &store,
        TableReviewer::default().offering(A, 1),
        true,
        Decoders::VideoToolbox,
    );
    rig.add(A);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    let runtime = rig.runtime(0);
    let names = ["Rally Forever", "Orbital Garden", "Night Train"];
    runtime.publish(home_state(&names));
    rig.model.tick();
    let Screen::Frame(frame) = rig.screen() else {
        panic!("not the frame");
    };
    let crate::screens::Page::Home(home) = frame.page else {
        panic!("not Home");
    };
    let crate::screens::HeroPanel::Featured(featured) = &home.hero else {
        panic!("no featured hero: {:?}", home.hero);
    };
    assert_eq!(featured.app_id, uuid::Uuid::from_u128(2));
    assert_eq!(featured.action, "2 h on your server");

    let launches = |runtime: &ScriptedRuntime| {
        runtime
            .dispatched
            .borrow()
            .iter()
            .filter(|action| {
                action.starts_with("Launch")
                    && action.contains("00000000-0000-0000-0000-000000000002")
            })
            .count()
    };
    rig.model
        .activate(crate::elements::HOME_HERO_LAUNCH)
        .unwrap();
    assert_eq!(launches(&runtime), 1, "{:?}", runtime.dispatched.borrow());
    runtime.publish(ended_launch(
        Arc::unwrap_or_clone(runtime.snapshot().state),
        2,
    ));
    rig.model.tick();

    rig.model.activate(crate::elements::HOME_HERO_OPEN).unwrap();
    assert_eq!(rig.model.route(), Route::Game(uuid::Uuid::from_u128(2)));
    assert!(rig.model.go_back());
    let tile = crate::elements::home_tile(
        crate::screens::RailKind::Favourites,
        uuid::Uuid::from_u128(1),
    );
    rig.model.reveal(&tile);
    assert_eq!(
        rig.model.take_scroll_request(),
        Some(super::ScrollRequest::Reveal(tile.clone()))
    );
    rig.model.activate(&tile).unwrap();
    assert_eq!(rig.model.route(), Route::Game(uuid::Uuid::from_u128(1)));
    assert!(rig.model.go_back());

    // A refetch out: the last highlights stay.
    let mut refetching = home_state(&names);
    refetching.highlights = HighlightsState::Loading;
    runtime.publish(refetching);
    rig.model.tick();
    assert_eq!(rig.model.featured_app(), Some(uuid::Uuid::from_u128(2)));
    // A failure: no hero to play (the web client's empty rail).
    let mut failed = home_state(&names);
    failed.highlights = HighlightsState::Failed;
    runtime.publish(failed);
    rig.model.tick();
    assert_eq!(rig.model.featured_app(), None);
}

/// Server Home layout fallback (amendment 101 rule 4, #177): keep the last Ready layout only
/// while a refetch is `Loading`; on `Failed` and on `Unloaded` (sign-in/out reset), fall back
/// immediately to the built-in Home and drop the cached layout so a later `Loading` never revives
/// it.
#[test]
fn home_keeps_last_ready_layout_only_while_loading_and_falls_back_on_failed_and_unloaded() {
    use quasar_client_core::player::{HomeLayoutState, HomeSection, HomeSectionKind};

    let store = Store::new();
    let names = ["Rally Forever", "Orbital Garden", "Night Train"];
    let mut rig = framed_rig(&store);
    let runtime = rig.runtime(0);
    let custom = HomeLayoutState::Ready(vec![HomeSection {
        id: "pinned_favs".into(),
        kind: HomeSectionKind::Favourites,
        title: "Pinned favourites".into(),
        enabled: true,
    }]);
    let rails_of = |rig: &Rig| -> Vec<(String, String)> {
        match rig.screen() {
            Screen::Frame(crate::screens::Frame {
                page: crate::screens::Page::Home(home),
                ..
            }) => home
                .rails
                .iter()
                .map(|r| (r.id.clone(), r.title.clone()))
                .collect(),
            other => panic!("expected Home, got {other:?}"),
        }
    };

    // Ready custom layout renders.
    let mut state = home_state(&names);
    state.home_layout = custom.clone();
    runtime.publish(state.clone());
    rig.model.tick();
    assert_eq!(
        rails_of(&rig),
        vec![("pinned_favs".into(), "Pinned favourites".into())]
    );

    // Loading keeps the last Ready layout (no flicker on refetch).
    state.home_layout = HomeLayoutState::Loading;
    runtime.publish(state.clone());
    rig.model.tick();
    assert_eq!(
        rails_of(&rig),
        vec![("pinned_favs".into(), "Pinned favourites".into())]
    );

    // Failed falls back to built-in Home and drops the cached layout.
    let built_in = vec![
        ("highlights".into(), "Highlights".into()),
        ("recent".into(), "Jump back in".into()),
        ("favourites".into(), "Favourites".into()),
    ];
    state.home_layout = HomeLayoutState::Failed;
    runtime.publish(state.clone());
    rig.model.tick();
    assert_eq!(rails_of(&rig), built_in);
    state.home_layout = HomeLayoutState::Loading;
    runtime.publish(state.clone());
    rig.model.tick();
    assert_eq!(
        rails_of(&rig),
        built_in,
        "Loading after Failed must draw built-in Home, not the cleared layout"
    );

    // Ready again, then Unloaded (e.g. sign-in/out reset): falls back immediately and drops cache.
    state.home_layout = custom;
    runtime.publish(state.clone());
    rig.model.tick();
    assert_eq!(
        rails_of(&rig),
        vec![("pinned_favs".into(), "Pinned favourites".into())]
    );
    state.home_layout = HomeLayoutState::Unloaded;
    runtime.publish(state.clone());
    rig.model.tick();
    assert_eq!(rails_of(&rig), built_in);
    state.home_layout = HomeLayoutState::Loading;
    runtime.publish(state);
    rig.model.tick();
    assert_eq!(
        rails_of(&rig),
        built_in,
        "Loading after Unloaded must not revive the old session's layout"
    );
}

/// Home's Retry, over a library that could not be loaded, loads it again.
#[test]
fn home_retries_a_library_that_failed() {
    let store = Store::new();
    let mut rig = framed_rig(&store);
    let runtime = rig.runtime(0);
    let mut state = signed_in();
    state.library = quasar_client_core::player::LibraryState::Failed;
    runtime.publish(state);
    rig.model.tick();
    let before = count_dispatched(&runtime, "LoadLibrary");
    rig.model.activate(crate::elements::HOME_RETRY).unwrap();
    assert_eq!(count_dispatched(&runtime, "LoadLibrary"), before + 1);
}

/// A rig that can play, signed in, with `state` published.
fn playing_home_rig(store: &Store, state: PlayerState) -> (Rig, Rc<ScriptedRuntime>) {
    playing_home_rig_on(store, state, Form::Phone)
}

fn playing_home_rig_on(
    store: &Store,
    state: PlayerState,
    form: Form,
) -> (Rig, Rc<ScriptedRuntime>) {
    let mut rig = Rig::assembled(
        store,
        TableReviewer::default().offering(A, 1),
        form,
        TEST_LIFECYCLE,
        (true, Decoders::VideoToolbox),
    );
    rig.add(A);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    let runtime = rig.runtime(0);
    runtime.publish(state);
    rig.model.tick();
    (rig, runtime)
}

fn hero_of(rig: &Rig) -> crate::screens::HeroPanel {
    match rig.screen() {
        Screen::Frame(crate::screens::Frame {
            page: crate::screens::Page::Home(home),
            ..
        }) => home.hero,
        other => panic!("not Home: {other:?}"),
    }
}

fn launches(runtime: &ScriptedRuntime) -> usize {
    runtime
        .dispatched
        .borrow()
        .iter()
        .filter(|action| action.starts_with("Launch"))
        .count()
}

/// Owner review 2026-11-25: a rail tile's Play goes straight into the game (one launch, through
/// the guard, the route still Home, the tile remembered for the way back); anywhere else on the
/// tile opens its page.
#[test]
fn a_rail_tiles_play_launches_and_the_tile_opens_its_page() {
    use super::nav::Route;
    use crate::screens::RailKind;
    let store = Store::new();
    let names = ["Rally Forever", "Orbital Garden", "Night Train"];
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&names));
    let app = uuid::Uuid::from_u128(2);
    let play = crate::elements::home_tile_launch(RailKind::Highlights, app);
    let tile = crate::elements::home_tile(RailKind::Highlights, app);
    let listed = crate::elements::elements(&rig.screen());
    assert!(listed.iter().any(|element| element.id == play), "{play}");
    rig.model.activate(&play).unwrap();
    assert_eq!(launches(&runtime), 1);
    assert_eq!(
        rig.model.route(),
        Route::Home,
        "Play does not open the page"
    );
    assert_eq!(rig.model.home.focus.as_deref(), Some(tile.as_str()));
    assert!(rig.model.activate(&play).is_err(), "the launch guard holds");
    assert_eq!(launches(&runtime), 1);

    let (mut rig, runtime) = playing_home_rig(&Store::new(), home_state(&names));
    rig.model.activate(&tile).unwrap();
    assert_eq!(rig.model.route(), Route::Game(app));
    assert_eq!(launches(&runtime), 0);
}

/// PR #375 review: a tile's Play sends the person's default for the game whether or not its page
/// was opened: this game's own last settings when it has some, else no profile (the server's
/// default launch profile). A refusal is said in a toast.
#[test]
fn a_tiles_play_sends_the_default_and_says_a_refusal() {
    use super::game::LaunchChoice;
    use super::game::{tile_choice, Remembered};
    use super::launch_options::DraftCodec;
    assert_eq!(tile_choice(None), LaunchChoice::ServerDefault);
    let own = Remembered {
        profile_id: "crisp-1440p".into(),
        codec: DraftCodec::H264,
        risky: false,
    };
    assert!(matches!(
        tile_choice(Some(&own)),
        LaunchChoice::Profile { profile_id, risky: false, .. } if profile_id == "crisp-1440p"
    ));

    let store = Store::new();
    let names = ["Rally Forever", "Orbital Garden", "Night Train"];
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&names));
    let tile = crate::elements::app_launch(uuid::Uuid::from_u128(1));
    assert!(rig.model.navigate(super::nav::Route::Library));
    rig.model.activate(&tile).unwrap();
    let launch = last_launch(&runtime);
    assert!(launch.contains("profile_id: None"), "{launch}");
    // Again while that launch is out (a key or a pad can still reach it): refused, and said.
    assert!(rig.model.tile_play(uuid::Uuid::from_u128(1)).is_err());
    let toast = rig
        .model
        .loading
        .launches
        .refused()
        .cloned()
        .expect("a toast says why");
    assert_eq!(toast.title, "Rally Forever didn't start");
    assert_eq!(toast.body, "A launch is already out.");
}

/// Council round 1: ⌘Return in the palette plays the selected game by the tile's rule (no page
/// opened, the server's pick when the game has no settings of its own); Return keeps opening the
/// page; on a row that is not a game ⌘Return does what Return does.
#[test]
fn the_palettes_command_return_plays_the_selected_game() {
    use super::library::PaletteCommand;
    use super::nav::Route;
    let store = Store::new();
    let names = ["Rally Forever", "Orbital Garden", "Night Train"];
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&names));
    rig.model.palette_command(PaletteCommand::Toggle);
    rig.model.palette_query_changed("orbit");
    rig.model.palette_command(PaletteCommand::Play);
    assert!(!rig.model.palette_open());
    assert_eq!(launches(&runtime), 1);
    assert_eq!(
        rig.model.route(),
        Route::Home,
        "Play does not open the page"
    );
    let launch = last_launch(&runtime);
    assert!(launch.contains("profile_id: None"), "{launch}");

    // A game with its own last settings plays with them, as its tile's Play does.
    let (mut rig, runtime) = playing_home_rig(&Store::new(), home_state(&names));
    rig.model.game.remembered.insert(
        uuid::Uuid::from_u128(2),
        super::game::Remembered {
            profile_id: "crisp-1440p".into(),
            codec: super::launch_options::DraftCodec::H264,
            risky: false,
        },
    );
    rig.model.palette_command(PaletteCommand::Toggle);
    rig.model.palette_query_changed("orbit");
    rig.model.palette_command(PaletteCommand::Play);
    let launch = last_launch(&runtime);
    assert!(launch.contains("crisp-1440p"), "{launch}");

    let (mut rig, runtime) = playing_home_rig(&Store::new(), home_state(&names));
    rig.model.palette_command(PaletteCommand::Toggle);
    rig.model.palette_query_changed("library");
    rig.model.palette_command(PaletteCommand::Play);
    assert_eq!(rig.model.route(), Route::Library);
    assert_eq!(launches(&runtime), 0);
}

/// A second Play while a launch is out (or a session is on screen) is refused, from the hero, a
/// library tile, or the runtime's launch action alike.
#[test]
fn a_double_press_on_play_launches_once() {
    use super::nav::Route;
    let store = Store::new();
    let names = ["Rally Forever", "Orbital Garden", "Night Train"];
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&names));
    rig.model
        .activate(crate::elements::HOME_HERO_LAUNCH)
        .unwrap();
    assert!(rig
        .model
        .activate(crate::elements::HOME_HERO_LAUNCH)
        .is_err());
    assert_eq!(launches(&runtime), 1);
    // Still out after the refresh looked (nothing has shown yet): the loader covers the frame.
    rig.model.tick();
    assert!(!rig.model.navigate(Route::Library));
    let tile = crate::elements::app_launch(uuid::Uuid::from_u128(1));
    assert!(rig.model.activate(&tile).is_err(), "the library's Play too");
    (rig.model.runtime_actions().unwrap().launch)(uuid::Uuid::from_u128(3));
    assert_eq!(launches(&runtime), 1, "and the runtime's launch action");

    // The launch ends in a problem: Play works again.
    let mut refused = home_state(&names);
    refused.problem = Some(quasar_client_core::player::PlayerProblem {
        kind: quasar_client_core::player::ProblemKind::NoHost,
        message: "No host can take this session.".into(),
        retryable: false,
        session_id: None,
        retry_after_secs: None,
        min_client_version: None,
        latest_client_version: None,
        launch_failure: None,
        launch_refusal: None,
        server_failure: None,
        home_in_use_reason: None,
        cause: Default::default(),
    });
    runtime.publish(refused);
    rig.model.tick();
    assert!(rig.model.navigate(Route::Library));
    rig.model.activate(&tile).unwrap();
    assert_eq!(launches(&runtime), 2);
}

/// A session ending on Home refetches it at once (no throttle), and the live card of the session
/// just ended goes before the answer comes.
#[test]
fn a_session_ending_on_home_refreshes_it_without_the_live_card() {
    use quasar_client_core::player::{HighlightItem, HighlightReason, HighlightsState};
    let store = Store::new();
    let names = ["Rally Forever", "Orbital Garden", "Night Train"];
    let mut live = home_state(&names);
    live.highlights = HighlightsState::Ready {
        items: vec![
            HighlightItem {
                app_id: uuid::Uuid::from_u128(3),
                reason: HighlightReason::Live,
                session_id: Some(uuid::Uuid::from_u128(99)),
                session_started_at_unix_ms: None,
                play_seconds: 0,
                last_played_at_unix_ms: None,
            },
            HighlightItem {
                app_id: uuid::Uuid::from_u128(2),
                reason: HighlightReason::MostPlayed,
                session_id: None,
                session_started_at_unix_ms: None,
                play_seconds: 7_200,
                last_played_at_unix_ms: None,
            },
        ],
        loaded_at_unix_ms: 5,
    };
    let (mut rig, runtime) = playing_home_rig(&store, live.clone());
    let crate::screens::HeroPanel::Featured(featured) = hero_of(&rig) else {
        panic!("no hero");
    };
    assert!(featured.resume, "the live session's Resume");
    let asked = |runtime: &ScriptedRuntime| count_dispatched(runtime, "LoadHighlights");
    let before = (
        asked(&runtime),
        count_dispatched(&runtime, "LoadPlayHistory"),
    );

    // A session plays (the frame leaves the screen), then ends: well inside the throttle.
    let mut session = playing();
    session.library = live.library.clone();
    session.highlights = live.highlights.clone();
    runtime.publish(session);
    rig.model.tick();
    runtime.publish(live.clone());
    rig.model.tick();
    assert_eq!(asked(&runtime), before.0 + 1, "refetched at once");
    assert_eq!(count_dispatched(&runtime, "LoadPlayHistory"), before.1 + 1);
    let crate::screens::HeroPanel::Featured(featured) = hero_of(&rig) else {
        panic!("no hero");
    };
    assert!(!featured.resume, "no stale live card");
    assert_eq!(featured.app_id, uuid::Uuid::from_u128(2));

    // The fresh answer replaces it.
    let mut fresh = live;
    fresh.highlights = HighlightsState::Ready {
        items: vec![HighlightItem {
            app_id: uuid::Uuid::from_u128(3),
            reason: HighlightReason::Resume,
            session_id: None,
            session_started_at_unix_ms: None,
            play_seconds: 0,
            last_played_at_unix_ms: None,
        }],
        loaded_at_unix_ms: 6,
    };
    runtime.publish(fresh);
    rig.model.tick();
    let crate::screens::HeroPanel::Featured(featured) = hero_of(&rig) else {
        panic!("no hero");
    };
    assert_eq!(featured.app_id, uuid::Uuid::from_u128(3));
    assert_eq!(featured.reason, "resume");
}

/// Coming back to Home gives focus back to the element focused there last, if it is still there;
/// else to the nav item.
#[test]
fn returning_to_home_restores_its_focus() {
    use super::nav::Route;
    let store = Store::new();
    let names = ["Rally Forever", "Orbital Garden", "Night Train"];
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&names));
    let tile = crate::elements::home_tile(
        crate::screens::RailKind::Favourites,
        uuid::Uuid::from_u128(1),
    );
    rig.model.reveal(&tile);
    let _ = rig.model.take_focus();
    let _ = rig.model.take_scroll_request();
    assert!(rig.model.navigate(Route::Library));
    assert!(rig.model.go_back());
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(tile.clone()))
    );
    assert_eq!(
        rig.model.take_scroll_request(),
        Some(super::ScrollRequest::Reveal(tile.clone()))
    );

    // The tile is gone (no favourite any more): the nav item.
    assert!(rig.model.navigate(Route::Library));
    let mut state = home_state(&names);
    state.library = library_of_names(&names);
    if let quasar_client_core::player::LibraryState::Ready { items, .. } = &mut state.library {
        items[0].favourite = false;
    }
    runtime.publish(state);
    rig.model.tick();
    let _ = rig.model.take_focus();
    assert!(rig.model.go_back());
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(crate::elements::NAV_HOME.into()))
    );
}

// --- the game page (U5) --------------------------------------------------------------------------

/// `state` with app `n`'s menu in core's cache, asked for at `at`.
fn with_menu(mut state: PlayerState, n: u128, at: i64) -> PlayerState {
    state.app_profiles.insert(
        uuid::Uuid::from_u128(n),
        quasar_client_core::player::AppProfiles {
            status: quasar_client_core::player::AccountStatus::Ready,
            profiles: Some(crate::fixtures::fake_profiles()),
            requested_at_unix_ms: at,
            network_measured: Some(true),
        },
    );
    state
}

/// Entering a game page asks for its menu, the profile preferences and the play history; again
/// straight away asks for nothing; after `REFRESH_MIN_MS` it asks again.
#[test]
fn a_game_page_asks_for_its_data_on_entry_at_most_every_ten_seconds() {
    use super::nav::Route;
    let store = Store::new();
    let names = ["Rally Forever", "Orbital Garden", "Night Train"];
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&names));
    let game = Route::Game(uuid::Uuid::from_u128(2));
    let history = count_dispatched(&runtime, "LoadPlayHistory");
    assert!(rig.model.navigate(game));
    assert_eq!(count_dispatched(&runtime, "LoadAppProfiles"), 1);
    assert_eq!(count_dispatched(&runtime, "LoadProfilePreferences"), 1);
    assert_eq!(count_dispatched(&runtime, "LoadPlayHistory"), history + 1);
    // Core answered (the cache holds the menu, asked for now).
    let now = rig.clock.unix_ms();
    runtime.publish(with_menu(home_state(&names), 2, now));
    rig.model.tick();

    assert!(rig.model.go_back());
    assert!(rig.model.navigate(game));
    assert_eq!(count_dispatched(&runtime, "LoadAppProfiles"), 1, "too soon");
    assert_eq!(count_dispatched(&runtime, "LoadProfilePreferences"), 1);

    rig.clock
        .advance(Duration::from_millis(super::game::REFRESH_MIN_MS as u64));
    assert!(rig.model.go_back());
    assert!(rig.model.navigate(game));
    assert_eq!(count_dispatched(&runtime, "LoadAppProfiles"), 2);
    assert_eq!(count_dispatched(&runtime, "LoadProfilePreferences"), 2);
}

/// Arriving on a game page focuses Play; Back gives focus to the tile it was opened from.
#[test]
fn back_from_a_game_page_gives_focus_back_to_its_tile() {
    use super::nav::Route;
    let store = Store::new();
    let names = ["Rally Forever", "Orbital Garden", "Night Train"];
    let (mut rig, _runtime) = playing_home_rig(&store, home_state(&names));
    assert!(rig.model.navigate(Route::Library));
    let tile = crate::elements::app_open(uuid::Uuid::from_u128(3));
    rig.model.activate(&tile).unwrap();
    assert_eq!(rig.model.route(), Route::Game(uuid::Uuid::from_u128(3)));
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(crate::elements::GAME_LAUNCH.into())),
        "one press plays"
    );
    // The strip's Back (the page draws none of its own).
    assert!(crate::elements::elements(&rig.screen())
        .iter()
        .all(|element| element.id != "game.back"));
    rig.model.activate(crate::elements::NAV_BACK).unwrap();
    assert_eq!(rig.model.route(), Route::Library);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(tile.clone()))
    );
    assert_eq!(
        rig.model.take_scroll_request(),
        Some(super::ScrollRequest::Reveal(tile))
    );
}

/// #106 re-review: Play now in the launch options does not replace the page's remembered
/// Change with Play, so focus comes back to Change after the session, as on develop.
#[test]
fn play_now_in_the_launch_options_keeps_change_remembered() {
    use super::nav::Route;
    let store = Store::new();
    let names = ["Rally Forever", "Orbital Garden", "Night Train"];
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&names));
    let game = Route::Game(uuid::Uuid::from_u128(1));
    assert!(rig.model.navigate(game));
    let mut state = with_menu(home_state(&names), 1, rig.clock.unix_ms());
    state.account.profile_preferences = quasar_client_core::player::AccountResource {
        status: quasar_client_core::player::AccountStatus::Ready,
        value: Some(Default::default()),
        failure: None,
    };
    runtime.publish(state);
    rig.model.tick();
    rig.model
        .activate(crate::elements::GAME_SETTINGS_CHANGE)
        .unwrap();
    rig.model
        .activate(crate::elements::GAME_OPTIONS_LAUNCH)
        .unwrap();
    assert_eq!(
        rig.model.game.focus.get(&game).map(String::as_str),
        Some(crate::elements::GAME_SETTINGS_CHANGE),
        "the page still remembers Change"
    );
}

/// Change opens the launch options (U6's seam) over the page; Back (Escape, B) or Close shuts
/// them and focus goes back to Change; leaving the page shuts them too.
#[test]
fn change_opens_the_launch_options_and_back_closes_them() {
    use super::nav::Route;
    let store = Store::new();
    let names = ["Rally Forever", "Orbital Garden", "Night Train"];
    let (mut rig, runtime) = playing_home_rig(&store, home_state(&names));
    let game = Route::Game(uuid::Uuid::from_u128(1));
    assert!(rig.model.navigate(game));
    let mut state = with_menu(home_state(&names), 1, rig.clock.unix_ms());
    state.account.profile_preferences = quasar_client_core::player::AccountResource {
        status: quasar_client_core::player::AccountStatus::Ready,
        value: Some(Default::default()),
        failure: None,
    };
    runtime.publish(state);
    rig.model.tick();
    let open = |rig: &Rig| match rig.screen() {
        Screen::Frame(crate::screens::Frame {
            page: crate::screens::Page::Game(game),
            ..
        }) => game.options_open,
        other => panic!("not a game page: {other:?}"),
    };
    rig.model
        .activate(crate::elements::GAME_SETTINGS_CHANGE)
        .unwrap();
    assert!(open(&rig));
    let listed = crate::elements::elements(&rig.screen());
    assert!(
        listed.iter().all(|e| e.id.starts_with("game.options.")),
        "the panel is modal: nothing of the bar or the page is listed ({listed:?})"
    );
    assert!(listed
        .iter()
        .any(|e| e.id == crate::elements::GAME_OPTIONS_LAUNCH));
    assert!(
        crate::elements::focus_map(&rig.screen())
            .spots
            .iter()
            .all(|spot| spot.id.starts_with("game.options.")),
        "arrows and the controller stay inside the panel"
    );
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(
            crate::elements::GAME_OPTIONS_LAUNCH.into()
        )),
        "focus enters the panel, on Play now"
    );
    assert!(rig.model.go_back());
    assert!(!open(&rig));
    assert_eq!(
        rig.model.route(),
        game,
        "Back closed the panel, not the page"
    );
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(
            crate::elements::GAME_SETTINGS_CHANGE.into()
        ))
    );
    rig.model
        .activate(crate::elements::GAME_SETTINGS_CHANGE)
        .unwrap();
    rig.model
        .activate(crate::elements::GAME_OPTIONS_CLOSE)
        .unwrap();
    assert!(!open(&rig));
    rig.model
        .activate(crate::elements::GAME_SETTINGS_CHANGE)
        .unwrap();
    assert!(rig.model.navigate(Route::Library));
    assert!(rig.model.navigate(game));
    assert!(!open(&rig), "the panel belongs to the visit");
}

/// The page's Play launches through the library's path (one launch at a time), its heart toggles
/// the favourite, and a More like this tile opens that game's page.
#[test]
fn a_game_page_plays_favourites_and_opens_related_games() {
    use super::nav::Route;
    let store = Store::new();
    let names = ["Rally Forever", "Orbital Garden", "Night Train"];
    let mut state = home_state(&names);
    if let quasar_client_core::player::LibraryState::Ready { items, .. } = &mut state.library {
        for item in items.iter_mut() {
            item.genres = vec!["Racing".into()];
        }
    }
    let (mut rig, runtime) = playing_home_rig(&store, state);
    assert!(rig.model.navigate(Route::Game(uuid::Uuid::from_u128(1))));
    rig.model.activate(crate::elements::GAME_LAUNCH).unwrap();
    assert_eq!(launches(&runtime), 1, "{:?}", runtime.dispatched.borrow());
    assert!(
        rig.model.activate(crate::elements::GAME_LAUNCH).is_err(),
        "a launch is out: Play is off"
    );
    runtime.publish(ended_launch(
        Arc::unwrap_or_clone(runtime.snapshot().state),
        1,
    ));
    rig.model.tick();
    let heart = |rig: &Rig| match rig.screen() {
        Screen::Frame(crate::screens::Frame {
            page: crate::screens::Page::Game(game),
            ..
        }) => game.favourite,
        other => panic!("not a game page: {other:?}"),
    };
    let before = heart(&rig);
    rig.model.activate(crate::elements::GAME_FAVOURITE).unwrap();
    assert_ne!(heart(&rig), before, "the heart moves at once");
    let related =
        crate::elements::home_tile(crate::screens::RailKind::Related, uuid::Uuid::from_u128(2));
    rig.model.activate(&related).unwrap();
    assert_eq!(rig.model.route(), Route::Game(uuid::Uuid::from_u128(2)));
    assert!(rig.model.go_back());
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(related)),
        "back on the first page, at the tile"
    );
}

// --- the launch options (U6) ---------------------------------------------------------------------

/// Home's library with app 1's menu (the fake's six profiles) and the preferences loaded:
/// `default` is the account's default profile.
fn options_state(default: Option<&str>) -> PlayerState {
    let names = ["Rally Forever", "Orbital Garden", "Night Train"];
    let mut state = with_menu(home_state(&names), 1, 0);
    state.account.profile_preferences = quasar_client_core::player::AccountResource {
        status: quasar_client_core::player::AccountStatus::Ready,
        value: Some(quasar_client_core::player::ProfilePreferences {
            default_profile_id: default.map(str::to_owned),
            global_default_profile_id: None,
            user_overrides_allowed: Some(true),
            steam_dialogs: None,
        }),
        failure: None,
    };
    state
}

/// A rig on app 1's game page with `options_state(default)` published.
fn options_rig(store: &Store, default: Option<&str>) -> (Rig, Rc<ScriptedRuntime>) {
    use super::nav::Route;
    let (mut rig, runtime) = playing_home_rig(store, options_state(default));
    assert!(rig.model.navigate(Route::Game(uuid::Uuid::from_u128(1))));
    runtime.publish(options_state(default));
    rig.model.tick();
    (rig, runtime)
}

/// Ultra-low latency (PyroWave), offered by the server on every profile and decodable here: a
/// press on its row selects it, the panel's codec says so, and Play now sends `LaunchPyroWave`
/// (owner report 2026-11-29: the row took the press and stayed unselected, because healing the
/// draft dropped `pyrowave`).
#[test]
fn picking_pyrowave_selects_it_and_play_now_sends_it() {
    let store = Store::new();
    let mut state = options_state(None);
    for menu in state.app_profiles.values_mut() {
        for profile in menu.profiles.iter_mut().flatten() {
            profile.pyrowave = Some(quasar_client_core::player::ProfilePyroWave {
                mode: "allow".into(),
                available: true,
                reason: None,
                auto: false,
                auto_reason: None,
            });
        }
    }
    let (mut rig, runtime) = playing_home_rig(&store, state.clone());
    rig.device
        .pyrowave
        .set(crate::device::PyroWaveDecoder::Metal);
    assert!(rig
        .model
        .navigate(super::nav::Route::Game(uuid::Uuid::from_u128(1))));
    runtime.publish(state);
    rig.model.tick();
    rig.model
        .activate(crate::elements::GAME_SETTINGS_CHANGE)
        .unwrap();

    rig.model.activate("game.options.codec.pyrowave").unwrap();
    let panel = panel_of(&rig);
    let pyrowave = panel
        .columns
        .codec
        .iter()
        .find(|row| row.id == "game.options.codec.pyrowave")
        .expect("the PyroWave row");
    assert!(pyrowave.enabled, "offered and decodable here");
    assert!(pyrowave.selected, "the press selects it");
    assert!(
        panel
            .columns
            .codec
            .iter()
            .filter(|row| row.selected)
            .count()
            == 1,
        "only PyroWave is selected in the codec column"
    );

    // A rate change keeps it.
    let other_fps = panel
        .columns
        .fps
        .iter()
        .find(|row| row.enabled && !row.selected)
        .map(|row| row.id.clone())
        .expect("the fixture menu offers another frame rate");
    rig.model.activate(&other_fps).unwrap();
    assert!(
        panel_of(&rig)
            .columns
            .codec
            .iter()
            .any(|row| row.id == "game.options.codec.pyrowave" && row.selected),
        "a rate change keeps PyroWave"
    );

    // An ordinary codec replaces it; picking it again brings it back.
    let pyrowave_selected = |rig: &Rig| {
        panel_of(rig)
            .columns
            .codec
            .iter()
            .any(|row| row.id == "game.options.codec.pyrowave" && row.selected)
    };
    rig.model.activate("game.options.codec.hevc").unwrap();
    assert!(
        !pyrowave_selected(&rig),
        "an ordinary codec replaces PyroWave"
    );
    rig.model.activate("game.options.codec.pyrowave").unwrap();
    assert!(pyrowave_selected(&rig));

    rig.model
        .activate(crate::elements::GAME_OPTIONS_LAUNCH)
        .unwrap();
    let launch = last_launch(&runtime);
    assert!(launch.starts_with("LaunchPyroWave"), "{launch}");
}

fn game_of_rig(rig: &Rig) -> crate::screens::Game {
    match rig.screen() {
        Screen::Frame(crate::screens::Frame {
            page: crate::screens::Page::Game(game),
            ..
        }) => game,
        other => panic!("not a game page: {other:?}"),
    }
}

fn panel_of(rig: &Rig) -> crate::screens::LaunchPanel {
    *game_of_rig(rig)
        .options
        .expect("the launch options are open")
}

fn last_launch(runtime: &ScriptedRuntime) -> String {
    runtime
        .dispatched
        .borrow()
        .iter()
        .rev()
        .find(|action| action.starts_with("Launch"))
        .cloned()
        .unwrap_or_default()
}

/// The cascade over the fake's menu: the panel opens on the recommendation, HEVC keeps 1080p60,
/// 1440p is Crisp's HEVC rung, and Play now sends that profile with its codec
/// (`LaunchWithCodec`). The launch is this game's own settings from then on.
#[test]
fn the_panel_walks_the_cascade_and_play_now_sends_the_profile_and_codec() {
    let store = Store::new();
    let (mut rig, runtime) = options_rig(&store, None);
    let line = game_of_rig(&rig).settings;
    assert_eq!(
        line.groups,
        ["Default settings"],
        "one click: the server picks"
    );
    rig.model
        .activate(crate::elements::GAME_SETTINGS_CHANGE)
        .unwrap();
    assert_eq!(
        count_dispatched(&runtime, "LoadProfilePreferences"),
        2,
        "Change reads the preferences again"
    );
    let panel = panel_of(&rig);
    assert_eq!(panel.spec.resolution, "1920×1080");
    assert_eq!(panel.spec.codec, "Auto · HEVC");
    let selected = |rows: &[crate::model::launch_options::OptionRow]| {
        rows.iter()
            .find(|row| row.selected)
            .map(|row| row.label.clone())
    };
    assert_eq!(selected(&panel.columns.codec).as_deref(), Some("Auto"));
    assert_eq!(
        selected(&panel.columns.resolution).as_deref(),
        Some("1080p")
    );
    assert!(panel.columns.resolution.iter().any(|row| row.recommended));

    rig.model.activate("game.options.codec.hevc").unwrap();
    let panel = panel_of(&rig);
    assert_eq!(panel.spec.codec, "HEVC");
    assert_eq!(panel.spec.resolution, "1920×1080", "HEVC has 1080p60");
    rig.model.activate("game.options.res.1440").unwrap();
    let panel = panel_of(&rig);
    assert_eq!(panel.spec.resolution, "2560×1440");
    assert_eq!(panel.verdict.tone, crate::model::game::Tone::Ok);
    assert!(
        rig.model.activate("game.options.res.2160").is_err(),
        "4K is ineligible: its row takes no press"
    );

    rig.model
        .activate(crate::elements::GAME_OPTIONS_LAUNCH)
        .unwrap();
    let launch = last_launch(&runtime);
    assert!(
        launch.starts_with("LaunchWithCodec")
            && launch.contains("\"crisp-1440p60\"")
            && launch.contains("H265"),
        "{launch}"
    );
    runtime.publish(ended_launch(
        Arc::unwrap_or_clone(runtime.snapshot().state),
        1,
    ));
    rig.model.tick();
    assert!(game_of_rig(&rig).options.is_none(), "the panel closes");
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(crate::elements::GAME_LAUNCH.into()))
    );
    let line = game_of_rig(&rig).settings;
    assert!(line.per_game, "this game's own settings now");
    assert_eq!(line.groups, ["1440p", "60 fps", "20 Mbps", "HEVC"]);
    assert_eq!(
        line.use_recommended.as_deref(),
        Some("Use recommended (1080p · 60 fps)")
    );
}

/// A risky row: Auto sends its profile and no codec; an explicit codec goes as core's manual
/// envelope (`LaunchManual`), where the server's verdict is a warning, not a refusal.
#[test]
fn a_risky_row_launches_with_its_profile_and_an_explicit_codec_as_the_manual_envelope() {
    let store = Store::new();
    let (mut rig, runtime) = options_rig(&store, None);
    rig.model
        .activate(crate::elements::GAME_SETTINGS_CHANGE)
        .unwrap();
    rig.model.activate("game.options.fps.120").unwrap();
    let panel = panel_of(&rig);
    assert_eq!(panel.verdict.tone, crate::model::game::Tone::Risky);
    assert!(
        panel.verdict.text.contains("refreshes slower"),
        "{}",
        panel.verdict.text
    );
    assert!(panel.play_enabled, "a risky choice can still be played");
    assert!(
        panel.default_enabled,
        "a risky profile can be a default, as on the web client's Account page"
    );
    rig.model
        .activate(crate::elements::GAME_OPTIONS_LAUNCH)
        .unwrap();
    let launch = last_launch(&runtime);
    assert!(
        launch.starts_with("Launch {") && launch.contains("Some(\"smooth-1080p120\")"),
        "{launch}"
    );

    let store = Store::new();
    let (mut rig, runtime) = options_rig(&store, None);
    rig.model
        .activate(crate::elements::GAME_SETTINGS_CHANGE)
        .unwrap();
    rig.model.activate("game.options.codec.h264").unwrap();
    rig.model.activate("game.options.fps.120").unwrap();
    rig.model
        .activate(crate::elements::GAME_OPTIONS_LAUNCH)
        .unwrap();
    let launch = last_launch(&runtime);
    assert!(
        launch.starts_with("LaunchManual")
            && launch.contains("\"smooth-1080p120\"")
            && launch.contains("H264"),
        "{launch}"
    );
}

/// An ineligible row says why in its own line, and Cancel (or Close, Escape, B) drops the draft:
/// nothing is launched or kept.
#[test]
fn an_ineligible_row_says_why_and_cancel_drops_the_draft() {
    let store = Store::new();
    let (mut rig, runtime) = options_rig(&store, None);
    rig.model
        .activate(crate::elements::GAME_SETTINGS_CHANGE)
        .unwrap();
    rig.model.activate("game.options.codec.h264").unwrap();
    let panel = panel_of(&rig);
    let qhd = panel
        .columns
        .resolution
        .iter()
        .find(|row| row.label == "1440p")
        .unwrap();
    assert!(!qhd.enabled);
    assert!(
        qhd.sub
            .as_deref()
            .unwrap()
            .contains("slower than this quality needs"),
        "{:?}",
        qhd.sub
    );
    rig.model
        .activate(crate::elements::GAME_OPTIONS_CANCEL)
        .unwrap();
    assert!(game_of_rig(&rig).options.is_none());
    assert_eq!(launches(&runtime), 0);
    rig.model
        .activate(crate::elements::GAME_SETTINGS_CHANGE)
        .unwrap();
    assert_eq!(
        panel_of(&rig).spec.codec,
        "Auto · HEVC",
        "the next opening starts from the page's selection again"
    );
}

/// Set as default: the panel shows it at once, the worker sends the PATCH, and once published the
/// settings line names the account's default. A refusal puts the old default back and says so.
#[test]
fn set_as_default_is_shown_at_once_and_a_refusal_rolls_back() {
    let store = Store::new();
    let (mut rig, runtime) = options_rig(&store, None);
    rig.model
        .activate(crate::elements::GAME_SETTINGS_CHANGE)
        .unwrap();
    rig.model.activate("game.options.res.720").unwrap();
    let panel = panel_of(&rig);
    assert_eq!(panel.spec.resolution, "1280×720");
    assert_eq!(panel.default_label, "Set as default");
    assert!(panel.default_enabled);
    rig.model
        .activate(crate::elements::GAME_OPTIONS_DEFAULT)
        .unwrap();
    let panel = panel_of(&rig);
    assert_eq!(panel.default_label, "Your default", "optimistic");
    assert!(!panel.default_enabled);
    runtime.player.borrow_mut().default_profile = Some(Some("lite-720p60".into()));
    rig.worker(0);
    assert!(runtime
        .player
        .borrow()
        .dispatched
        .iter()
        .any(
            |action| action.contains("UpdateProfilePreferences") && action.contains("lite-720p60")
        ));
    runtime.publish(options_state(Some("lite-720p60")));
    rig.model.tick();
    assert_eq!(panel_of(&rig).default_label, "Your default", "published");
    assert!(rig.model.go_back(), "Escape closes the panel");
    let line = game_of_rig(&rig).settings;
    assert_eq!(line.groups, ["720p", "60 fps", "8 Mbps"]);
    assert_eq!(line.chosen_by.as_deref(), Some("(your default)"));

    // Refused: core keeps the old default; the panel says so and offers it again.
    rig.model
        .activate(crate::elements::GAME_SETTINGS_CHANGE)
        .unwrap();
    rig.model.activate("game.options.res.1080").unwrap();
    rig.model
        .activate(crate::elements::GAME_OPTIONS_DEFAULT)
        .unwrap();
    assert_eq!(panel_of(&rig).default_label, "Your default");
    rig.worker(0); // core still says lite-720p60
    let panel = panel_of(&rig);
    assert_eq!(panel.default_label, "Set as default", "rolled back");
    assert!(
        panel
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("default")),
        "{:?}",
        panel.notice
    );
}

/// An app whose menu holds nothing is a dead end: the line says so, Change is off, and Play is
/// off (the web client turns Play off too).
#[test]
fn an_empty_menu_turns_play_and_change_off() {
    use super::nav::Route;
    let store = Store::new();
    let mut state = options_state(None);
    if let Some(entry) = state.app_profiles.get_mut(&uuid::Uuid::from_u128(1)) {
        entry.profiles = Some(Vec::new());
    }
    let (mut rig, runtime) = playing_home_rig(&store, state.clone());
    assert!(rig.model.navigate(Route::Game(uuid::Uuid::from_u128(1))));
    runtime.publish(state);
    rig.model.tick();
    let game = game_of_rig(&rig);
    assert!(game.settings.dead_end);
    assert_eq!(game.settings.placeholder.as_deref(), Some("Not available"));
    assert_eq!(
        game.settings.action,
        crate::model::game::SettingsAction::Change { enabled: false }
    );
    assert!(!game.play_enabled);
    assert!(rig.model.activate(crate::elements::GAME_LAUNCH).is_err());
    assert!(rig
        .model
        .activate(crate::elements::GAME_SETTINGS_CHANGE)
        .is_err());
    assert_eq!(launches(&runtime), 0);
}

/// The library's Play and Home's hero send no profile: the server starts its own pick, which is
/// the account's default when one is set (`ResolveDefaultProfile`).
#[test]
fn a_tile_and_the_hero_send_no_profile_so_the_server_applies_the_default() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, options_state(Some("lite-720p60")));
    rig.model
        .activate(crate::elements::HOME_HERO_LAUNCH)
        .unwrap();
    let launch = last_launch(&runtime);
    assert!(
        launch.starts_with("Launch {") && launch.contains("profile_id: None"),
        "{launch}"
    );
}

/// U5 review (a): the game page's throttles start over on a sign-out and a new sign-in, so the
/// next account's page asks for its preferences and history at once.
#[test]
fn a_new_sign_in_asks_for_the_game_pages_data_at_once() {
    use super::nav::Route;
    let store = Store::new();
    let (mut rig, runtime) = options_rig(&store, None);
    let prefs_before = count_dispatched(&runtime, "LoadProfilePreferences");
    assert!(prefs_before >= 1);
    rig.model.sign_out();
    runtime.publish(PlayerState::default());
    rig.model.tick();
    runtime.sign_in_state();
    rig.model.tick();
    runtime.publish(options_state(None));
    rig.model.tick();
    let history_before = count_dispatched(&runtime, "LoadPlayHistory");
    assert!(rig.model.navigate(Route::Game(uuid::Uuid::from_u128(1))));
    assert_eq!(
        count_dispatched(&runtime, "LoadProfilePreferences"),
        prefs_before + 1,
        "no 10 s wait carried over from the last sign-in"
    );
    assert!(count_dispatched(&runtime, "LoadPlayHistory") > history_before);
}

/// U5 review (c): a fresh entry to a game page focuses Play; Back to it gives focus back to what
/// was focused there.
#[test]
fn a_fresh_entry_focuses_play_and_back_restores_the_focus() {
    use super::nav::Route;
    let store = Store::new();
    let (mut rig, _runtime) = options_rig(&store, None);
    let game = Route::Game(uuid::Uuid::from_u128(1));
    rig.model.activate(crate::elements::GAME_FAVOURITE).unwrap();
    assert!(rig.model.navigate(Route::Library));
    assert!(rig.model.go_back());
    assert_eq!(rig.model.route(), game);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(crate::elements::GAME_FAVOURITE.into())),
        "Back keeps the remembered focus"
    );
    assert!(rig.model.navigate(Route::Library));
    assert!(rig.model.navigate(game));
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(crate::elements::GAME_LAUNCH.into())),
        "a fresh entry arrives on Play"
    );
}

/// While the library loads, the game page says so and has no control of its own (the strip's
/// Back stays).
#[test]
fn a_loading_game_page_has_no_back_of_its_own() {
    use super::nav::Route;
    let store = Store::new();
    let (mut rig, runtime) = options_rig(&store, None);
    let mut loading = options_state(None);
    loading.library = quasar_client_core::player::LibraryState::Loading;
    runtime.publish(loading);
    rig.model.tick();
    let listed: Vec<String> = crate::elements::elements(&rig.screen())
        .into_iter()
        .filter(|e| e.id.starts_with("game."))
        .map(|e| e.id)
        .collect();
    assert!(listed.is_empty(), "{listed:?}");
    rig.model.go_back();
    assert_ne!(rig.model.route(), Route::Game(uuid::Uuid::from_u128(1)));
}

/// The game-page focus race: a session ends on a game page and Back is pressed before the model
/// has followed the publish that brought the frame back. Back restores the library tile, and the
/// frame's late return handling must not then move focus to the nav item.
#[test]
fn back_right_after_a_session_keeps_the_restored_tile_focus() {
    use super::nav::Route;
    let store = Store::new();
    let (mut rig, runtime) = options_rig(&store, None);
    assert!(rig.model.navigate(Route::Library));
    let tile = crate::elements::app_open(uuid::Uuid::from_u128(1));
    rig.model.activate(&tile).unwrap();
    assert_eq!(rig.model.route(), Route::Game(uuid::Uuid::from_u128(1)));
    let mut session = playing();
    session.library = options_state(None).library;
    runtime.publish(session);
    rig.model.tick();
    let _ = rig.model.take_focus();
    // The session ends: published, not yet followed.
    runtime.publish(options_state(None));
    assert!(rig.model.go_back());
    assert_eq!(rig.model.route(), Route::Library);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(tile.clone())),
        "Back restores the tile"
    );
    rig.model.tick();
    assert_eq!(
        rig.model.take_focus(),
        None,
        "the frame's return was already followed: nothing moves focus to the nav item"
    );
}

/// #116: once the capability report has withheld HEVC (the stock applemedia plugin), the launch
/// options do not offer it as decodable either, though VideoToolbox could decode it.
#[test]
fn the_codec_column_follows_what_the_report_advertised() {
    let store = Store::new();
    let (mut rig, runtime) = options_rig(&store, None);
    rig.model
        .activate(crate::elements::GAME_SETTINGS_CHANGE)
        .unwrap();
    let hevc_enabled = |rig: &Rig| {
        panel_of(rig)
            .columns
            .codec
            .iter()
            .find(|row| row.id == "game.options.codec.hevc")
            .map(|row| row.enabled)
    };
    assert_eq!(hevc_enabled(&rig), Some(true), "before any report: known");
    runtime.published.borrow_mut().advertised = Some(quasar_client_core::capability::CodecMap {
        hevc: false,
        ..quasar_client_core::capability::CodecMap::videotoolbox_floor()
    });
    rig.model.tick();
    assert_eq!(
        hevc_enabled(&rig),
        None,
        "withheld by the report: not offered"
    );
}

/// A launch the runtime does not send (a build that cannot play) leaves this game's own settings
/// as they were: they change only with a launch that went out.
#[test]
fn a_launch_that_was_not_sent_keeps_the_games_own_settings() {
    use super::nav::Route;
    let store = Store::new();
    let mut rig = Rig::playing_with(
        &store,
        TableReviewer::default().offering(A, 1),
        false,
        Decoders::VideoToolbox,
    );
    rig.add(A);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    let runtime = rig.runtime(0);
    runtime.publish(options_state(None));
    rig.model.tick();
    assert!(rig.model.navigate(Route::Game(uuid::Uuid::from_u128(1))));
    runtime.publish(options_state(None));
    rig.model.tick();
    rig.model
        .activate(crate::elements::GAME_SETTINGS_CHANGE)
        .unwrap();
    rig.model.activate("game.options.codec.hevc").unwrap();
    rig.model.activate("game.options.res.1440").unwrap();
    assert!(rig.model.launch_from_options().is_err(), "nothing was sent");
    assert_eq!(launches(&runtime), 0);
    assert!(rig.model.close_launch_options());
    assert!(
        !game_of_rig(&rig).settings.per_game,
        "no launch, no settings of this game's own"
    );
}

#[path = "loading_tests.rs"]
mod loading_tests;

#[path = "fullscreen_tests.rs"]
mod fullscreen_tests;

#[path = "pad_tests.rs"]
mod pad_tests;

#[path = "couch_tests.rs"]
mod couch_tests;

#[path = "sign_in_form_tests.rs"]
mod sign_in_form_tests;

#[path = "touch_model_tests.rs"]
mod touch_model_tests;

// --- the HUD (U8) ----------------------------------------------------------------------------------

/// A rig signed in to A with a session of the first of two apps playing, its HUD at rest.
fn hud_rig(store: &Store) -> (Rig, Rc<ScriptedRuntime>) {
    hud_rig_on(store, Form::Mac)
}

/// [`hud_rig`] on a device of `form`.
fn hud_rig_on(store: &Store, form: Form) -> (Rig, Rc<ScriptedRuntime>) {
    let (mut rig, runtime) = library_rig_on(store, &["Rally Forever", "Orbital Garden"], form);
    let mut state = signed_in();
    state.library = library_of_names(&["Rally Forever", "Orbital Garden"]);
    state.session = Some(super::fixture::active_session(uuid::Uuid::from_u128(1)));
    // The account's stored presentation: docked at the top.
    state.account.ui_preferences.value =
        Some(ui_prefs(quasar_client_core::player::StripPosition::Top));
    runtime.publish(state);
    rig.model.tick();
    (rig, runtime)
}

fn hud_of(rig: &Rig) -> super::hud::HudView {
    match rig.screen() {
        Screen::Session(session) => session.hud.expect("the HUD is drawn"),
        other => panic!("not the session: {}", other.kind()),
    }
}

fn ui_prefs(
    dock: quasar_client_core::player::StripPosition,
) -> quasar_client_core::player::UiPreferences {
    quasar_client_core::player::UiPreferences {
        session_overlay: quasar_client_core::player::SessionOverlayPreferences {
            strip_position: Some(dock),
            ..Default::default()
        },
    }
}

/// The HUD closing to rest hands focus back: to the pill's Menu button on the desktop, to the
/// picture on a TV. Never to End session: the next press at rest must not end the session.
#[test]
fn a_closing_hud_gives_focus_back_by_form() {
    use super::FocusTarget;
    let store = Store::new();
    for (form, rest) in [
        (Form::Mac, crate::elements::HUD_MENU),
        (Form::Tv, crate::elements::SESSION_VIDEO),
    ] {
        let (mut rig, _runtime) = hud_rig_on(&store, form);
        rig.model.hud_summon().expect("summoned");
        let _ = rig.model.take_focus();
        rig.model.hud_summon().expect("closed");
        assert_eq!(
            rig.model.take_focus(),
            Some(FocusTarget::Element(rest.to_owned())),
            "{form:?}"
        );
        // The device's HUD offers only what it has: no pointer capture and no full screen on a
        // TV (this rig's audio can capture, so its microphone stays).
        if form == Form::Tv {
            let hud = hud_of(&rig);
            assert_eq!(
                hud.action_ids(),
                [crate::elements::HUD_MIC, crate::elements::HUD_EXIT],
                "{form:?}"
            );
        }
    }
}

/// A section that closes back to the bar asks for its own button, on every form: what had the
/// focus inside it is drawn no longer, and a key would go nowhere from there. By Escape's step
/// back and by a press on the section's button.
#[test]
fn a_section_closing_to_the_bar_asks_for_its_own_button() {
    use super::hud::HudTab;
    use super::FocusTarget;
    let store = Store::new();
    let stats = crate::elements::hud_tab(HudTab::Stats);
    for form in [Form::Mac, Form::Pad, Form::Tv] {
        for way in ["Escape", "its button"] {
            let (mut rig, _runtime) = hud_rig_on(&store, form);
            rig.model.hud_summon().expect("summoned");
            rig.model.activate(&stats).expect("the section opens");
            let _ = rig.model.take_focus();
            match way {
                "Escape" => assert!(rig.model.hud_escape(), "{form:?}: a step back"),
                _ => rig.model.activate(&stats).expect("the section closes"),
            }
            assert_eq!(hud_of(&rig).level.name(), "bar", "{form:?}, {way}");
            assert_eq!(
                rig.model.take_focus(),
                Some(FocusTarget::Element(stats.clone())),
                "{form:?}, {way}"
            );
        }
    }
}

/// Another session in this one's place, with no screen between them: the focus is asked onto its
/// picture on the desktop too, where the old session's End session stays drawn and would stay
/// chosen. Not onto the bar's Menu button: nobody opened this session's menu. (Under a loader:
/// `loading_tests`.)
#[test]
fn a_session_in_anothers_place_asks_for_the_focus_on_its_picture() {
    use super::FocusTarget;
    let rest = Some(FocusTarget::Element(
        crate::elements::SESSION_VIDEO.to_owned(),
    ));
    let (first, other) = (uuid::Uuid::from_u128(0x5e54), uuid::Uuid::from_u128(0x5e55));
    // A session the server has named, on the desktop, with nothing asked of the focus.
    let named = |store: &Store| {
        let (mut rig, runtime) = hud_rig_on(store, Form::Mac);
        let mut state = Arc::unwrap_or_clone(runtime.snapshot().state);
        state.session.as_mut().expect("a session").id = Some(first);
        runtime.publish(state);
        rig.model.tick();
        let _ = rig.model.take_focus();
        (rig, runtime)
    };

    let store = Store::new();
    let (mut rig, runtime) = named(&store);
    rig.model.hud_summon().expect("summoned");
    let _ = rig.model.take_focus();
    let mut state = Arc::unwrap_or_clone(runtime.snapshot().state);
    state.session.as_mut().expect("a session").id = Some(other);
    runtime.publish(state);
    rig.model.tick();
    assert_eq!(rig.model.take_focus(), rest, "the new session, at once");

    // A session that goes away altogether leaves nothing for the next one, which starts.
    let store = Store::new();
    let (mut rig, runtime) = named(&store);
    let playing = Arc::unwrap_or_clone(runtime.snapshot().state);
    let mut none = playing.clone();
    none.session = None;
    runtime.publish(none);
    rig.model.tick();
    let _ = rig.model.take_focus();
    let mut next = playing;
    next.session.as_mut().expect("a session").id = Some(other);
    runtime.publish(next);
    rig.model.tick();
    assert_ne!(rig.model.take_focus(), rest, "a session that starts");
}

/// As the game takes the input on the desktop the focus is asked onto the picture, once, also
/// where the capture closes an open menu (whose closing asks for the Menu button). Nothing is
/// asked when the input comes back, and nothing on a TV, where the focus rests on the picture.
#[test]
fn a_capture_asks_for_the_focus_on_the_picture_on_the_desktop() {
    use super::FocusTarget;
    let picture = Some(FocusTarget::Element(
        crate::elements::SESSION_VIDEO.to_owned(),
    ));
    for menu_open in [false, true] {
        let store = Store::new();
        let (mut rig, _runtime) = hud_rig_on(&store, Form::Mac);
        if menu_open {
            rig.model.hud_summon().expect("summoned");
        }
        rig.model.tick();
        let _ = rig.model.take_focus();
        rig.input.captured.set(true);
        rig.model.tick();
        assert_eq!(rig.model.take_focus(), picture, "menu open: {menu_open}");
        rig.model.tick();
        assert_eq!(rig.model.take_focus(), None, "once");
        rig.input.captured.set(false);
        rig.model.tick();
        assert_eq!(rig.model.take_focus(), None, "given back");
    }
    let store = Store::new();
    let (mut rig, _runtime) = hud_rig_on(&store, Form::Tv);
    rig.model.tick();
    let _ = rig.model.take_focus();
    rig.input.captured.set(true);
    rig.model.tick();
    assert_eq!(rig.model.take_focus(), None, "a TV");
}

/// A closing menu rests the focus on the bar's Menu button only in a session the game has not had
/// the input in. Once it has, the closing rests the focus on the picture, on the desktop too, and
/// for every menu after it: the model saw the capture, or its own summon or Show Stats released
/// one that no refresh had seen yet. A session in its place starts over.
#[test]
fn a_closing_menu_rests_the_focus_on_the_picture_once_the_game_had_the_input() {
    use super::FocusTarget;
    let on = |id: &str| Some(FocusTarget::Element(id.to_owned()));
    let (menu, picture) = (crate::elements::HUD_MENU, crate::elements::SESSION_VIDEO);
    let close = |rig: &mut Rig, escape: bool| {
        let _ = rig.model.take_focus();
        if escape {
            while rig.model.hud_escape() {}
        } else {
            rig.model.hud_summon().expect("closed");
        }
        rig.model.take_focus()
    };
    let open_and_close = |rig: &mut Rig, escape: bool| {
        rig.model.hud_summon().expect("summoned");
        close(rig, escape)
    };
    // The game never had the input: Menu, each time.
    let store = Store::new();
    let (mut rig, _runtime) = hud_rig_on(&store, Form::Mac);
    for escape in [false, true, false] {
        assert_eq!(open_and_close(&mut rig, escape), on(menu), "never played");
    }
    // The model saw a capture and its release: the picture, for the second menu as for the first.
    let store = Store::new();
    let (mut rig, runtime) = hud_rig_on(&store, Form::Mac);
    for captured in [true, false] {
        rig.input.captured.set(captured);
        rig.model.tick();
    }
    for escape in [false, true, false] {
        assert_eq!(open_and_close(&mut rig, escape), on(picture), "played");
    }
    // Another device takes the session, or it is left, and it comes back under its own id: core does
    // not give the game the input a second time by itself, and the keys are still the game's (#492).
    let mut state = Arc::unwrap_or_clone(runtime.snapshot().state);
    let session = state.session.take();
    runtime.publish(state.clone());
    rig.model.tick();
    assert!(rig.model.hud_summon().is_err(), "no session on screen");
    state.session = session;
    runtime.publish(state);
    rig.model.tick();
    for escape in [false, true] {
        assert_eq!(open_and_close(&mut rig, escape), on(picture), "back");
    }
    // Another session in its place: nobody played that one yet.
    let mut state = Arc::unwrap_or_clone(runtime.snapshot().state);
    state.session.as_mut().expect("a session").id = Some(uuid::Uuid::from_u128(0x5e57));
    runtime.publish(state);
    rig.model.tick();
    assert_eq!(open_and_close(&mut rig, false), on(menu), "another session");
    // And a session nobody played that comes after a time with none.
    let mut state = Arc::unwrap_or_clone(runtime.snapshot().state);
    let mut session = state.session.take().expect("a session");
    runtime.publish(state.clone());
    rig.model.tick();
    session.id = Some(uuid::Uuid::from_u128(0x5e58));
    state.session = Some(session);
    runtime.publish(state);
    rig.model.tick();
    assert_eq!(open_and_close(&mut rig, false), on(menu), "a new session");
    // The summon and Show Stats release a capture that no refresh has seen.
    for stats in [false, true] {
        let store = Store::new();
        let (mut rig, _runtime) = hud_rig_on(&store, Form::Mac);
        rig.input.captured.set(true);
        if stats {
            rig.model.hud_show_stats().expect("Stats");
        } else {
            rig.model.hud_summon().expect("summoned");
        }
        rig.input.captured.set(false);
        rig.model.tick();
        assert!(
            hud_of(&rig).tab.is_some() || !stats,
            "the Stats section is open"
        );
        assert_eq!(close(&mut rig, false), on(picture), "Stats: {stats}");
        assert_eq!(
            open_and_close(&mut rig, true),
            on(picture),
            "Stats: {stats}, again"
        );
    }
}

/// A refused dock change shows at once, then goes back to core's confirmed value and says so.
#[test]
fn a_refused_hud_dock_rolls_back_and_says_so() {
    use super::hud::Dock;
    use quasar_client_core::player::{AccountStatus, StripPosition};
    let store = Store::new();
    let (mut rig, runtime) = hud_rig(&store);
    rig.model.hud_summon().expect("summoned");
    rig.model.activate("hud.tab.display").expect("the section");
    {
        let mut player = runtime.player.borrow_mut();
        player.account.ui_preferences.value = Some(ui_prefs(StripPosition::Top));
        player.account.ui_preferences.status = AccountStatus::Failed;
    }
    rig.model.activate("hud.prefs.dock.left").expect("the dock");
    assert_eq!(hud_of(&rig).prefs.dock, Dock::Left, "optimistic");
    assert!(hud_of(&rig).prefs_saving);
    rig.worker(0);
    let hud = hud_of(&rig);
    assert_eq!(hud.prefs.dock, Dock::Top, "core's confirmed value is back");
    assert!(hud
        .notice
        .is_some_and(|notice| notice.contains("Couldn't save")));
}

/// #187: "can't keep up" over the picture goes when pressed, and by itself after its time while the
/// struggle goes on, also across a reconnect, where no reading comes in.
#[test]
fn the_cannot_keep_up_banner_goes_when_pressed_and_by_itself() {
    use quasar_client_core::health::{ClientHealth, HealthResult};
    use quasar_client_core::player::PlaybackPhase;
    let raised = |store: &Store| {
        let (mut rig, runtime) = hud_rig(store);
        let mut state = (*runtime.snapshot().state).clone();
        let session = state.session.as_mut().expect("a session");
        session.stream_health.health = Some(HealthResult {
            class: ClientHealth::PresentationDegrading,
            reason: String::new(),
        });
        runtime.publish(state);
        rig.model.tick();
        rig.clock
            .advance(Duration::from_millis(super::hud::HEALTH_RAISE_MS));
        rig.model.tick();
        assert!(keeps_up_banner(&rig), "raised");
        (rig, runtime)
    };
    fn keeps_up_banner(rig: &Rig) -> bool {
        hud_of(rig)
            .alerts
            .iter()
            .any(|alert| alert.title.contains("can't keep up") && alert.dismissable)
    }
    let shown = Duration::from_millis(super::hud::HEALTH_SHOWN_MS);

    let store = Store::new();
    let (mut rig, _runtime) = raised(&store);
    rig.model
        .activate(crate::elements::HUD_ALERT_DISMISS)
        .expect("pressed");
    assert!(!keeps_up_banner(&rig), "pressed away");
    rig.clock.advance(shown);
    rig.model.tick();
    assert!(!keeps_up_banner(&rig), "for the rest of the struggle");

    let store = Store::new();
    let (mut rig, _runtime) = raised(&store);
    rig.clock.advance(shown - Duration::from_millis(1));
    rig.model.tick();
    assert!(keeps_up_banner(&rig));
    rig.clock.advance(Duration::from_millis(1));
    assert!(rig.model.tick(), "the screen changed");
    assert!(!keeps_up_banner(&rig), "its time is up");

    let store = Store::new();
    let (mut rig, runtime) = raised(&store);
    let mut state = (*runtime.snapshot().state).clone();
    state.session.as_mut().expect("a session").phase = PlaybackPhase::Reconnecting;
    runtime.publish(state);
    rig.clock.advance(shown);
    rig.model.tick();
    assert!(!keeps_up_banner(&rig), "while reconnecting too");
}

/// Two quick changes: only the answer to the latest counts.
#[test]
fn only_the_answer_to_the_latest_hud_change_counts() {
    use super::hud::Dock;
    use quasar_client_core::player::{AccountStatus, StripPosition};
    let store = Store::new();
    let (mut rig, runtime) = hud_rig(&store);
    rig.model.hud_summon().expect("summoned");
    rig.model.activate("hud.tab.display").expect("the section");
    rig.model.activate("hud.prefs.dock.left").expect("left");
    rig.model.activate("hud.prefs.dock.right").expect("right");
    {
        let mut player = runtime.player.borrow_mut();
        player.account.ui_preferences.value = Some(ui_prefs(StripPosition::Left));
        player.account.ui_preferences.status = AccountStatus::Ready;
    }
    // The first change's answer (left) does not move what the second asked for.
    runtime.run_one_job();
    rig.model.drain();
    assert_eq!(hud_of(&rig).prefs.dock, Dock::Right);
    runtime.player.borrow_mut().account.ui_preferences.value = Some(ui_prefs(StripPosition::Right));
    rig.worker(0);
    assert_eq!(hud_of(&rig).prefs.dock, Dock::Right);
    assert!(hud_of(&rig).notice.is_none());
}

/// A display change the host did not take (core's acknowledged value unchanged) is put back.
#[test]
fn a_display_change_core_did_not_acknowledge_is_put_back() {
    let store = Store::new();
    let (mut rig, _runtime) = hud_rig(&store);
    rig.model.hud_summon().expect("summoned");
    rig.model.activate("hud.tab.display").expect("the section");
    rig.model
        .activate("hud.display.render.1600x900")
        .expect("a render size");
    let hud = hud_of(&rig);
    assert!(hud.display_busy);
    assert!(hud
        .render_choices
        .iter()
        .any(|choice| choice.id.ends_with("1600x900") && choice.selected));
    rig.worker(0);
    let hud = hud_of(&rig);
    assert!(!hud.display_busy);
    assert!(hud
        .render_choices
        .iter()
        .any(|choice| choice.id.ends_with("1920x1080") && choice.selected));
    assert!(hud
        .notice
        .is_some_and(|notice| notice.contains("did not take")));
}

/// The session ending with the HUD open: the HUD goes, and the pads go back to the game.
#[test]
fn the_session_ending_with_the_hud_open_gives_the_pads_back() {
    let store = Store::new();
    let (mut rig, runtime) = hud_rig(&store);
    rig.model.hud_summon().expect("summoned");
    assert!(entries(&rig.log)
        .iter()
        .any(|line| line == "input.pads_to_ui true"));
    let mut state = signed_in();
    state.library = library_of_names(&["Rally Forever", "Orbital Garden"]);
    runtime.publish(state);
    rig.model.tick();
    assert!(!rig.screen().is_session());
    assert!(entries(&rig.log)
        .iter()
        .any(|line| line == "input.pads_to_ui false"));
    assert!(rig.model.hud_summon().is_err(), "no HUD without a session");
}

/// Signing out with the HUD open leaves nothing of it behind.
#[test]
fn signing_out_with_the_hud_open_leaves_no_hud() {
    let store = Store::new();
    let (mut rig, _runtime) = hud_rig(&store);
    rig.model.hud_summon().expect("summoned");
    rig.model.sign_out();
    // Core ends the session with the sign-in.
    _runtime.publish(PlayerState::default());
    rig.model.tick();
    assert!(!rig.screen().is_session());
    assert!(entries(&rig.log)
        .iter()
        .any(|line| line == "input.pads_to_ui false"));
    assert!(rig.model.hud_summon().is_err());
}

/// A swap core refused (its phase never went to `Swapping`) ends at once with core's words.
#[test]
fn a_swap_core_refused_ends_with_its_words() {
    let store = Store::new();
    let (mut rig, runtime) = hud_rig(&store);
    rig.model.hud_summon().expect("summoned");
    runtime.player.borrow_mut().swap = (
        Some(quasar_client_core::player::PlaybackPhase::Playing),
        Some("That app can't be swapped into this session right now.".into()),
    );
    rig.model.activate("hud.tab.games").expect("the section");
    rig.model
        .activate(&crate::elements::hud_game(uuid::Uuid::from_u128(2)))
        .expect("a game");
    assert!(
        hud_of(&rig).swap.is_some(),
        "the loader's scene from the press"
    );
    rig.worker(0);
    // Core's switch model: the scene says why for a moment, and a toast that outlives it.
    let words = "That app can't be swapped into this session right now.";
    let scene = hud_of(&rig).swap.expect("the result on the scene");
    assert_eq!(scene.line(), words);
    let banner = |rig: &Rig| {
        hud_of(rig)
            .alerts
            .into_iter()
            .find(|alert| alert.kind == super::hud::AlertKind::Switch)
    };
    let alert = banner(&rig).expect("a banner over the picture");
    assert_eq!(alert.message, words);
    assert_eq!(alert.tone, super::hud::Tone::Warning);
    rig.clock.advance(Duration::from_millis(
        quasar_client_core::session_view::switch::SWITCH_RESULT_MS,
    ));
    rig.model.tick();
    assert!(hud_of(&rig).swap.is_none(), "the scene clears");
    assert!(banner(&rig).is_some(), "the banner outlives it");
    rig.clock
        .advance(Duration::from_millis(super::hud::SWITCH_PROBLEM_MS));
    rig.model.tick();
    assert!(banner(&rig).is_none(), "then goes");
}

/// Every host that draws the focus ring lets the open account menu close when the focus leaves it.
#[test]
fn every_host_closes_the_account_menu_that_the_focus_left() {
    for (host, source) in [
        ("macOS", include_str!("../app.rs")),
        ("the desktop", include_str!("../linux_app.rs")),
        ("Android", include_str!("../../android/src/lib.rs")),
        (
            "iOS and tvOS",
            include_str!("../../apple-mobile/src/lib.rs"),
        ),
        (
            "the browser",
            include_str!("../../../photon-web/src/live.rs"),
        ),
    ] {
        let rings = source.matches("view::ring(").count();
        assert_eq!(rings, 1, "{host}");
        let asks = source.matches("view::menu_follows_focus(").count();
        assert_eq!(asks, rings, "{host}");
    }
}

/// While a game switch shows its scene the session's menu is not drawn, and nothing opens it unseen
/// (#412): not the shortcut, not Show Stats, not game input that asks for it. Core releases the
/// input with such a request, so the game gets it back if it had it.
#[test]
fn nothing_opens_the_menu_under_a_game_switch() {
    use quasar_client_core::player::PlaybackPhase;
    for form in [Form::Mac, Form::Pad, Form::Tv] {
        let store = Store::new();
        let (mut rig, runtime) = hud_rig_on(&store, form);
        rig.model.hud_summon().expect("summoned");
        runtime.player.borrow_mut().swap = (Some(PlaybackPhase::Swapping), None);
        rig.model.activate("hud.tab.games").expect("the section");
        rig.model
            .activate(&crate::elements::hud_game(uuid::Uuid::from_u128(2)))
            .expect("a game");
        let closed = |rig: &mut Rig, when: &str| {
            assert!(
                hud_of(rig).swap.is_some(),
                "{form:?}: the scene is up, {when}"
            );
            assert!(!rig.model.hud_escape(), "{form:?}: a menu to close, {when}");
        };
        closed(&mut rig, "at the start");
        let summons = |rig: &Rig| {
            let log = entries(&rig.log);
            log.iter()
                .filter(|line| *line == "input.summon_hud")
                .count()
        };
        let before = summons(&rig);
        assert!(rig.model.hud_summon().is_err(), "{form:?}");
        assert!(rig.model.hud_show_stats().is_err(), "{form:?}");
        closed(&mut rig, "the shortcut and Show Stats");
        // The game has the input: the shortcut leaves it there.
        rig.input.captured.set(true);
        rig.model.tick();
        assert!(rig.model.hud_summon().is_err(), "{form:?}");
        assert!(rig.model.hud_show_stats().is_err(), "{form:?}");
        assert_eq!(summons(&rig), before, "{form:?}: nothing is released");
        // Game input asks: core has released it. Seen by the view first, or by a refresh first.
        for refresh_first in [false, true] {
            rig.input.captured.set(true);
            rig.model.tick();
            let engages = rig.input.engages.get();
            rig.input.captured.set(false);
            rig.input.hud_request.set(true);
            if refresh_first {
                rig.model.tick();
            }
            assert!(!rig.model.take_hud_request(), "{form:?}");
            assert_eq!(rig.input.engages.get(), engages + 1, "{form:?}: given back");
            closed(&mut rig, "a request");
        }
        // A pad's held Start asks also when the keyboard and mouse were not the game's.
        rig.input.captured.set(false);
        rig.model.tick();
        let engages = rig.input.engages.get();
        rig.input.hud_request.set(true);
        assert!(!rig.model.take_hud_request(), "{form:?}");
        assert_eq!(
            rig.input.engages.get(),
            engages,
            "{form:?}: nothing to give back"
        );
        closed(&mut rig, "a held Start");
    }
}

/// The scene of a switch steps aside while the stream reconnects. A menu opened then is closed when
/// the scene comes back over it, and the game has the pads again.
#[test]
fn a_menu_opened_in_a_reconnect_does_not_stay_under_the_switch() {
    use quasar_client_core::player::PlaybackPhase;
    let store = Store::new();
    let (mut rig, runtime) = hud_rig(&store);
    rig.model.hud_summon().expect("summoned");
    runtime.player.borrow_mut().swap = (Some(PlaybackPhase::Swapping), None);
    rig.model.activate("hud.tab.games").expect("the section");
    rig.model
        .activate(&crate::elements::hud_game(uuid::Uuid::from_u128(2)))
        .expect("a game");
    rig.worker(0);
    let phase = |rig: &mut Rig, phase| {
        let mut state = Arc::unwrap_or_clone(runtime.snapshot().state);
        state.session.as_mut().expect("a session").phase = phase;
        runtime.publish(state);
        rig.model.tick();
    };
    phase(&mut rig, PlaybackPhase::Swapping);
    assert!(hud_of(&rig).swap.is_some(), "the scene");
    phase(&mut rig, PlaybackPhase::Reconnecting);
    assert!(hud_of(&rig).swap.is_none(), "it steps aside");
    rig.model.hud_summon().expect("the menu is drawn here");
    phase(&mut rig, PlaybackPhase::Swapping);
    assert!(hud_of(&rig).swap.is_some(), "the scene is back");
    assert!(!rig.model.hud_escape(), "a menu to close under it");
    assert_eq!(
        entries(&rig.log)
            .iter()
            .rfind(|line| line.starts_with("input.pads_to_ui"))
            .map(String::as_str),
        Some("input.pads_to_ui false")
    );
}

/// A switch core takes holds the scene until core has the new app, then says "Now playing" in a
/// banner over the picture that goes by itself (core's switch model, every form).
#[test]
fn a_finished_swap_says_now_playing() {
    use quasar_client_core::player::PlaybackPhase;
    let store = Store::new();
    let (mut rig, runtime) = hud_rig(&store);
    rig.model.hud_summon().expect("summoned");
    runtime.player.borrow_mut().swap = (Some(PlaybackPhase::Swapping), None);
    rig.model.activate("hud.tab.games").expect("the section");
    let target = uuid::Uuid::from_u128(2);
    rig.model
        .activate(&crate::elements::hud_game(target))
        .expect("a game");
    rig.worker(0);
    let mut state = (*runtime.snapshot().state).clone();
    let session = state.session.as_mut().expect("a session");
    session.phase = PlaybackPhase::Swapping;
    session.state_detail = Some("swapping".into());
    runtime.publish(state.clone());
    rig.model.tick();
    let scene = hud_of(&rig).swap.expect("held while switching");
    assert_eq!(scene.title(), "Switching to Orbital Garden");
    let session = state.session.as_mut().expect("a session");
    session.phase = PlaybackPhase::Playing;
    session.app_id = target;
    session.state_detail = Some("swap complete".into());
    runtime.publish(state);
    rig.model.tick();
    assert!(hud_of(&rig).swap.is_none(), "the stream shows");
    let banner = |rig: &Rig| {
        hud_of(rig)
            .alerts
            .into_iter()
            .find(|alert| alert.kind == super::hud::AlertKind::Switch)
    };
    let alert = banner(&rig).expect("a banner over the picture");
    assert_eq!(alert.title, "Now playing Orbital Garden");
    assert_eq!(alert.message, "Stream quality unchanged.");
    assert_eq!(alert.tone, super::hud::Tone::Success);
    rig.clock
        .advance(Duration::from_millis(super::hud::SWITCH_NEWS_MS));
    rig.model.tick();
    assert!(banner(&rig).is_none(), "news goes by itself");
}

/// A switch's banner belongs to its session: a new session (a relaunch within the banner's time)
/// never shows the last one's "Couldn't switch".
#[test]
fn a_switch_banner_never_crosses_into_a_new_session() {
    let store = Store::new();
    let (mut rig, runtime) = hud_rig(&store);
    rig.model.hud_summon().expect("summoned");
    runtime.player.borrow_mut().swap = (
        Some(quasar_client_core::player::PlaybackPhase::Playing),
        Some("Nope.".into()),
    );
    rig.model.activate("hud.tab.games").expect("the section");
    rig.model
        .activate(&crate::elements::hud_game(uuid::Uuid::from_u128(2)))
        .expect("a game");
    rig.worker(0);
    let banner = |rig: &Rig| {
        hud_of(rig)
            .alerts
            .into_iter()
            .any(|alert| alert.kind == super::hud::AlertKind::Switch)
    };
    assert!(banner(&rig));
    let mut state = (*runtime.snapshot().state).clone();
    state.session.as_mut().expect("a session").id = Some(uuid::Uuid::from_u128(0xbeef));
    runtime.publish(state);
    rig.model.tick();
    assert!(!banner(&rig), "the new session starts clean");
}

/// The controller drives the summoned HUD: B steps back, RB changes section.
#[test]
fn a_controller_drives_the_summoned_hud() {
    use super::ui_input::UiInput;
    let store = Store::new();
    let (mut rig, _runtime) = hud_rig(&store);
    rig.model.hud_summon().expect("summoned");
    rig.model.ui_input(UiInput::NextSection);
    assert_eq!(hud_of(&rig).tab, Some(super::hud::HudTab::Games));
    rig.model.ui_input(UiInput::NextSection);
    assert_eq!(hud_of(&rig).tab, Some(super::hud::HudTab::Input));
    rig.model.ui_input(UiInput::Back);
    assert_eq!(hud_of(&rig).level, super::hud::Level::Bar);
    rig.model.ui_input(UiInput::Back);
    assert_eq!(hud_of(&rig).level, super::hud::Level::Pill);
    assert!(entries(&rig.log)
        .iter()
        .any(|line| line == "input.pads_to_ui false"));
}

#[path = "life_tests.rs"]
mod life_tests;

#[path = "address_tests.rs"]
mod address_tests;

#[path = "session_presentation_pin_tests.rs"]
mod session_presentation_pin_tests;

#[path = "launch_caller_pin_tests.rs"]
mod launch_caller_pin_tests;

#[path = "move_followup_pin_tests.rs"]
mod move_followup_pin_tests;

#[path = "pr3_pin_tests.rs"]
mod pr3_pin_tests;

#[path = "pr4_pin_tests.rs"]
mod pr4_pin_tests;

#[path = "pr4b_pin_tests.rs"]
mod pr4b_pin_tests;

#[path = "pr5_pin_tests.rs"]
mod pr5_pin_tests;

#[path = "outside_tests.rs"]
mod outside_tests;

#[path = "launch_followup_166_pin_tests.rs"]
mod launch_followup_166_pin_tests;

#[path = "account_tests.rs"]
mod account_tests;

#[path = "sound_focus_tests.rs"]
mod sound_focus_tests;

// --- the microphone and the sound output (U12) --------------------------------------------------

/// The HUD's session with a microphone channel granted (a launch that asked for one).
fn mic_rig(store: &Store) -> (Rig, Rc<ScriptedRuntime>) {
    let (mut rig, runtime) = hud_rig(store);
    let mut state = Arc::unwrap_or_clone(runtime.snapshot().state);
    if let Some(stream) = state
        .session
        .as_mut()
        .and_then(|session| session.stream.as_mut())
    {
        stream.microphone_granted = true;
    }
    runtime.publish(state);
    rig.model.tick();
    (rig, runtime)
}

fn dispatched_with(runtime: &ScriptedRuntime, needle: &str) -> Vec<String> {
    runtime
        .dispatched
        .borrow()
        .iter()
        .filter(|action| action.contains(needle))
        .cloned()
        .collect()
}

/// Every session starts with the microphone off; the first press asks macOS (the fake's prompt),
/// and the grant turns it on through core's `SetMicrophone`.
#[test]
fn the_first_microphone_press_asks_macos_and_a_grant_turns_it_on() {
    use super::audio::{MicPermission, MicState};
    let store = Store::new();
    let (mut rig, runtime) = mic_rig(&store);
    assert_eq!(hud_of(&rig).mic.state, MicState::Off);
    rig.model
        .activate(crate::elements::HUD_MIC)
        .expect("the press");
    assert_eq!(rig.audio.read().prompts, 1, "macOS was asked once");
    rig.model.drain();
    assert_eq!(
        dispatched_with(&runtime, "SetMicrophone"),
        ["SetMicrophone { enabled: true, device_id: None }"]
    );
    assert_eq!(rig.audio.read().permission, MicPermission::Granted);
    // Core says it is on: the next press turns it off without asking again.
    let mut state = Arc::unwrap_or_clone(runtime.snapshot().state);
    state.session.as_mut().unwrap().microphone = true;
    runtime.publish(state);
    rig.model.tick();
    assert_eq!(hud_of(&rig).mic.state, MicState::On);
    rig.model.activate(crate::elements::HUD_MIC).expect("off");
    assert_eq!(rig.audio.read().prompts, 1);
    assert_eq!(
        dispatched_with(&runtime, "SetMicrophone").last().unwrap(),
        "SetMicrophone { enabled: false, device_id: None }"
    );
}

/// A press shows the state it asked for at once (CF-3): core says the engine has it only on its
/// next heartbeat. The HUD's `on` stays core's until then; a press meanwhile undoes the switch,
/// and a switch core never reaches gives way after `MIC_SWITCH_MS`.
#[test]
fn a_microphone_press_shows_its_switch_before_core_answers() {
    use super::audio::{MicPermission, MicState};
    use super::audio_ui::MIC_SWITCH_MS;
    let store = Store::new();
    let (mut rig, runtime) = mic_rig(&store);
    rig.audio
        .edit(|state| state.permission = MicPermission::Granted);
    rig.model.activate(crate::elements::HUD_MIC).expect("on");
    let mic = hud_of(&rig).mic;
    assert_eq!(
        (mic.state, mic.pending, mic.shown_on()),
        (MicState::Off, Some(true), true)
    );
    // Core reaches it: nothing pending any more.
    let mut state = Arc::unwrap_or_clone(runtime.snapshot().state);
    state.session.as_mut().unwrap().microphone = true;
    runtime.publish(state);
    rig.model.tick();
    let mic = hud_of(&rig).mic;
    assert_eq!((mic.state, mic.pending), (MicState::On, None));
    // Off, then on again before core answered: the second press acts on what the control shows.
    rig.model.activate(crate::elements::HUD_MIC).expect("off");
    assert_eq!(hud_of(&rig).mic.pending, Some(false));
    rig.model
        .activate(crate::elements::HUD_MIC)
        .expect("on again");
    assert_eq!(
        dispatched_with(&runtime, "SetMicrophone")[1..],
        [
            "SetMicrophone { enabled: false, device_id: None }",
            "SetMicrophone { enabled: true, device_id: None }"
        ]
    );
    // Asked for on while core has it on: nothing pending.
    assert_eq!(hud_of(&rig).mic.pending, None);
    // A switch core never reaches gives way at its deadline, with nothing else waking the
    // model: the deadline's own timer does it.
    rig.model.activate(crate::elements::HUD_MIC).expect("off");
    assert_eq!(hud_of(&rig).mic.pending, Some(false));
    rig.clock.advance(Duration::from_millis(MIC_SWITCH_MS));
    let waits = rig.host.run_timers();
    assert!(waits.contains(&Duration::from_millis(MIC_SWITCH_MS)));
    assert!(rig.model.drain(), "the deadline redraws");
    let mic = hud_of(&rig).mic;
    assert_eq!((mic.state, mic.pending), (MicState::On, None));
}

/// A rapid undo (on, then off before core answered) ends with nothing pending once core is back
/// where it started; a session with no id never shows a switch it could not tell apart; a press
/// that is refused leaves nothing pending.
#[test]
fn a_microphone_switch_is_only_shown_for_a_press_that_was_sent() {
    use super::audio::MicPermission;
    let store = Store::new();
    let (mut rig, runtime) = mic_rig(&store);
    rig.audio
        .edit(|state| state.permission = MicPermission::Granted);
    rig.model.activate(crate::elements::HUD_MIC).expect("on");
    rig.model
        .activate(crate::elements::HUD_MIC)
        .expect("off again");
    assert_eq!(hud_of(&rig).mic.pending, None, "off is where core is");
    assert_eq!(
        dispatched_with(&runtime, "SetMicrophone"),
        [
            "SetMicrophone { enabled: true, device_id: None }",
            "SetMicrophone { enabled: false, device_id: None }"
        ]
    );
    // A session with no id.
    let mut state = Arc::unwrap_or_clone(runtime.snapshot().state);
    state.session.as_mut().unwrap().id = None;
    runtime.publish(state);
    rig.model.tick();
    rig.model.activate(crate::elements::HUD_MIC).expect("on");
    assert_eq!(hud_of(&rig).mic.pending, None);
    // Refused: the session has no microphone channel.
    let mut state = Arc::unwrap_or_clone(runtime.snapshot().state);
    let session = state.session.as_mut().unwrap();
    session.id = Some(uuid::Uuid::from_u128(9));
    session.stream.as_mut().unwrap().microphone_granted = false;
    runtime.publish(state);
    rig.model.tick();
    assert!(rig.model.activate(crate::elements::HUD_MIC).is_err());
    assert_eq!(hud_of(&rig).mic.pending, None);
}

/// macOS refused it: the HUD says why, a press opens System Settings, and Controller & input
/// offers the same button; nothing is sent to core.
#[test]
fn a_denied_microphone_says_why_and_offers_system_settings() {
    use super::audio::{MicPermission, MicState, MIC_DENIED};
    let store = Store::new();
    let (mut rig, runtime) = mic_rig(&store);
    rig.audio
        .edit(|state| state.permission = MicPermission::Denied);
    rig.model.tick();
    let hud = hud_of(&rig);
    assert_eq!(hud.mic.state, MicState::Denied);
    assert_eq!(hud.mic.unavailable, Some(MIC_DENIED));
    rig.model
        .activate(crate::elements::HUD_MIC)
        .expect("the press");
    assert_eq!(rig.audio.read().settings_opened, 1);
    rig.model.hud_summon().expect("summoned");
    rig.model.activate("hud.tab.input").expect("the section");
    let listed = crate::elements::elements(&rig.screen());
    assert!(listed
        .iter()
        .any(|e| e.id == crate::elements::HUD_MIC_SETTINGS && e.enabled));
    rig.model
        .activate(crate::elements::HUD_MIC_SETTINGS)
        .expect("settings");
    assert_eq!(rig.audio.read().settings_opened, 2);
    assert!(dispatched_with(&runtime, "SetMicrophone").is_empty());
}

/// A refusal at the prompt leaves it off and says so; a session with no channel refuses with its
/// reason and asks nothing.
#[test]
fn a_refused_prompt_and_a_session_without_a_channel_leave_it_off() {
    use super::audio::{mic_not_launched, MicState};
    let store = Store::new();
    let (mut rig, runtime) = mic_rig(&store);
    rig.audio.edit(|state| state.prompt_grants = false);
    rig.model
        .activate(crate::elements::HUD_MIC)
        .expect("the press");
    rig.model.drain();
    assert!(dispatched_with(&runtime, "SetMicrophone").is_empty());
    assert_eq!(hud_of(&rig).mic.state, MicState::Denied);

    let store = Store::new();
    let (mut rig, _runtime) = hud_rig(&store);
    assert_eq!(hud_of(&rig).mic.state, MicState::NotLaunched);
    let refused = rig.model.activate(crate::elements::HUD_MIC);
    assert!(refused
        .is_err_and(|why| why.contains(mic_not_launched(Form::Mac)) || why.contains("enabled")));
    assert_eq!(rig.audio.read().prompts, 0);
}

/// The output chosen in the HUD is kept and sent to the session; when it disappears the session
/// goes back to the system default, a banner says so over the picture, and the choice stays.
#[test]
fn the_chosen_output_is_sent_and_a_vanished_one_falls_back_with_a_notice() {
    use super::audio::Effective;
    let store = Store::new();
    let (mut rig, runtime) = mic_rig(&store);
    rig.background(); // the first device read
    rig.model.hud_summon().expect("summoned");
    rig.model.activate("hud.tab.input").expect("the section");
    let hud = hud_of(&rig);
    assert_eq!(hud.outputs.len(), 4, "System default and the fake's three");
    assert!(hud.outputs[0].selected);
    rig.model
        .activate("hud.output.fake-headphones")
        .expect("headphones");
    assert_eq!(
        dispatched_with(&runtime, "SetAudioOutput"),
        ["SetAudioOutput { device_uid: Some(\"fake-headphones\") }"]
    );
    assert!(hud_of(&rig)
        .outputs
        .iter()
        .any(|o| o.id == "hud.output.fake-headphones" && o.selected));

    rig.audio.edit(|state| {
        state
            .devices
            .retain(|device| device.uid != "fake-headphones")
    });
    rig.clock
        .advance(Duration::from_millis(super::audio_ui::DEVICE_POLL_MS));
    rig.model.tick();
    rig.background();
    assert_eq!(
        dispatched_with(&runtime, "SetAudioOutput").last().unwrap(),
        "SetAudioOutput { device_uid: None }"
    );
    let hud = hud_of(&rig);
    assert!(hud
        .alerts
        .iter()
        .any(|alert| alert.title == "Fake Headphones disconnected"));
    assert!(matches!(rig.model.audio_effective(), Effective::Gone(_)));
    assert_eq!(rig.model.chosen_output().unwrap().uid, "fake-headphones");

    // Back again: sent again, no second notice.
    rig.audio
        .edit(|state| state.devices = super::audio::fake_devices());
    rig.clock
        .advance(Duration::from_millis(super::audio_ui::DEVICE_POLL_MS));
    rig.model.tick();
    rig.background();
    assert_eq!(
        dispatched_with(&runtime, "SetAudioOutput").last().unwrap(),
        "SetAudioOutput { device_uid: Some(\"fake-headphones\") }"
    );
}

/// A resume (a new launch number) or a rejoin that rebuilt the engine (core's published output
/// lost after it was confirmed) gets the chosen output again.
#[test]
fn a_new_engine_is_told_the_chosen_output_again() {
    let store = Store::new();
    let (mut rig, runtime) = mic_rig(&store);
    rig.background();
    rig.model.hud_summon().expect("summoned");
    rig.model.activate("hud.tab.input").expect("the section");
    rig.model
        .activate("hud.output.fake-headphones")
        .expect("headphones");
    let sent = |runtime: &ScriptedRuntime| dispatched_with(runtime, "SetAudioOutput").len();
    assert_eq!(sent(&runtime), 1);
    let publish = |runtime: &ScriptedRuntime, output: Option<&str>, launch: Option<u64>| {
        let mut state = Arc::unwrap_or_clone(runtime.snapshot().state);
        let session = state.session.as_mut().unwrap();
        session.audio_output = output.map(str::to_owned);
        if let Some(launch) = launch {
            session.progress.launch = launch;
        }
        runtime.publish(state);
    };
    // The engine confirms it; nothing more is sent.
    publish(&runtime, Some("fake-headphones"), None);
    rig.model.tick();
    assert_eq!(sent(&runtime), 1);
    // A rejoin rebuilt the engine under the same launch: it plays the default again.
    publish(&runtime, None, None);
    rig.model.tick();
    assert_eq!(sent(&runtime), 2);
    // A resume: a new launch number, a new engine.
    publish(&runtime, None, Some(7));
    rig.model.tick();
    assert_eq!(sent(&runtime), 3);
    assert_eq!(
        dispatched_with(&runtime, "SetAudioOutput").last().unwrap(),
        "SetAudioOutput { device_uid: Some(\"fake-headphones\") }"
    );
}

/// A prompt that could not be shown (an unbundled binary) leaves the permission undecided: the
/// HUD says why instead of staying off silently.
#[test]
fn a_prompt_that_was_never_shown_says_why() {
    use super::audio::{MicState, MIC_CANNOT_ASK};
    let store = Store::new();
    let (mut rig, runtime) = mic_rig(&store);
    rig.audio.edit(|state| state.prompt_unavailable = true);
    rig.model
        .activate(crate::elements::HUD_MIC)
        .expect("the press");
    rig.model.drain();
    let hud = hud_of(&rig);
    assert_eq!(hud.mic.state, MicState::Off);
    assert_eq!(hud.notice.as_deref(), Some(MIC_CANNOT_ASK));
    assert!(dispatched_with(&runtime, "SetMicrophone").is_empty());
}

/// A device kept from an earlier run and not connected at this launch falls back quietly: no
/// "disconnected" toast for something that never went away during the run.
#[test]
fn a_kept_device_absent_at_launch_falls_back_without_a_toast() {
    use super::audio::{Effective, SavedOutput};
    let store = Store::new();
    let (mut rig, runtime) = mic_rig(&store);
    rig.model.set_saved_output(Some(SavedOutput {
        uid: "usb-dac".into(),
        name: "USB DAC".into(),
    }));
    rig.model.tick();
    rig.background();
    assert!(matches!(rig.model.audio_effective(), Effective::Gone(_)));
    assert!(rig.model.audio_toast().is_none());
    assert!(hud_of(&rig)
        .alerts
        .iter()
        .all(|alert| !alert.title.contains("disconnected")));
    assert!(dispatched_with(&runtime, "SetAudioOutput").is_empty());
}

/// Before a video region was laid out (a session's first frame), the HUD's share is of the
/// window's content (owner review round, PR #376): the clamp never goes without an extent.
#[test]
fn the_huds_share_falls_back_to_the_window_before_a_layout() {
    let store = Store::new();
    let (rig, _runtime) = rig_with_a_session(&store);
    assert_eq!(rig.model.last_region(), None);
    rig.model.set_viewport(1120.0, 700.0);
    assert_eq!(
        rig.model.last_region(),
        Some(Rect {
            x: 0.0,
            y: 0.0,
            width: 1120.0,
            height: 700.0,
        })
    );
    let side = crate::model::room::hud_depth(
        crate::model::hud::Level::Shelf,
        crate::model::hud::Dock::Left,
        rig.model
            .last_region()
            .map(|region| crate::model::room::extent(region, crate::model::hud::Dock::Left)),
    );
    assert!(side <= f64::from(crate::design::tokens::HUD_ROOM_MAX_SIDE) * 1120.0 + 1e-9);
}

/// Council round 2: a Play from a tile or the palette paints the loader in the frame after the
/// press with the game's art, as the hero's Play does. Focus resting on a game for
/// `STAGE_REST_MS` queues its stage art at the loader's size; focus that only passes over a game
/// (a d-pad walk) queues nothing.
#[test]
fn a_game_focus_rests_on_has_its_stage_art_decoded_ahead() {
    use quasar_client_core::artwork::ArtAsset;
    use quasar_client_core::player::LibraryState;
    let (mut rig, _) = library_on(true, Decoders::VideoToolbox);
    let server = Arc::new(ArtServer {
        served: "/v1/artwork/".to_owned(),
        calls: AtomicUsize::new(0),
        other: 404,
    });
    rig.model.artwork = Some(super::Artwork {
        dir: None,
        prepare: Arc::new(|decoded| Arc::new(decoded) as super::ArtImage),
    });
    let transport: Arc<dyn quasar_client_core::control::HttpTransport + Send + Sync> =
        Arc::clone(&server) as _;
    rig.model.reset_art(Some(transport));
    let hero = format!("/v1/artwork/{}.png", "e".repeat(64));
    let app = uuid::Uuid::from_u128(7);
    let other = uuid::Uuid::from_u128(8);
    let runtime = rig.runtime(0);
    let mut state = (*runtime.snapshot().state).clone();
    if let LibraryState::Ready { items, .. } = &mut state.library {
        items[0].hero_url = Some(hero.clone());
    }
    runtime.publish(state);
    rig.model.tick();
    let slot = 2240;
    let asset = ArtAsset::parse(&hero).unwrap();
    // Peeked as the loader's first frame would find it: in memory or not, nothing queued.
    // Then two frames that draw nothing: the peek is not a frame still drawing it.
    let held = |rig: &mut Rig| {
        let shown = matches!(
            rig.model.home_art(Some(&asset), slot, false),
            super::TileArt::Image(_)
        );
        rig.model.take_art_frame();
        rig.model.take_art_frame();
        shown
    };

    // Focus passes over the game: nothing is asked.
    rig.model.note_stage_subject(Some(app), slot);
    rig.clock.advance(Duration::from_millis(100));
    rig.model.note_stage_subject(Some(other), slot);
    rig.clock
        .advance(Duration::from_millis(super::art::STAGE_REST_MS));
    rig.host.run_timers();
    rig.model.drain();
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(
        server.calls.load(Ordering::SeqCst),
        0,
        "a pass decodes nothing"
    );

    // Focus rests on it: its stage art is fetched and held at the loader's size.
    rig.model.note_stage_subject(Some(app), slot);
    rig.clock
        .advance(Duration::from_millis(super::art::STAGE_REST_MS));
    rig.host.run_timers();
    rig.model.drain();
    let started = quasar_client_core::timing::Instant::now();
    while !held(&mut rig) && started.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(held(&mut rig), "the stage art is in memory before any Play");
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    // Asked once: resting longer asks nothing more.
    rig.model.note_stage_subject(Some(app), slot);
    rig.clock
        .advance(Duration::from_millis(super::art::STAGE_REST_MS));
    rig.host.run_timers();
    rig.model.drain();
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    // Focus off every game (a session coming on screen): the loader still has it.
    rig.model.note_stage_subject(None, slot);
    assert!(held(&mut rig));
    // Focus on another game: the one kept for the last is let go (at most one is held).
    rig.model.note_stage_subject(Some(other), slot);
    assert!(!held(&mut rig), "let go once focus rests elsewhere");

    // Resting while the grid scrolls asks nothing until it stops.
    rig.model.note_stage_subject(Some(app), slot);
    rig.model.note_library_offset(0.0);
    rig.model.note_library_offset(10.0);
    rig.model.note_library_offset(20.0);
    rig.clock
        .advance(Duration::from_millis(super::art::STAGE_REST_MS));
    rig.model.note_library_offset(30.0);
    rig.host.run_timers();
    rig.model.drain();
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(
        server.calls.load(Ordering::SeqCst),
        1,
        "not while scrolling"
    );
    rig.clock
        .advance(Duration::from_millis(super::art::SCROLLING_MS));
    rig.host.run_timers();
    rig.model.drain();
    let started = quasar_client_core::timing::Instant::now();
    while !held(&mut rig) && started.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(held(&mut rig), "asked once the grid stopped");
    // A new slot (the window resized) asks again at the loader's new size, the old let go.
    rig.model.note_stage_subject(Some(app), slot + 160);
    assert!(!held(&mut rig));
}

/// PF-1: a heartbeat that changed nothing asks for no redraw off the session screen (each one kept
/// GPUI's display link running), a change does, and the minute turning does where a label moves
/// with it.
#[test]
fn a_heartbeat_that_changed_nothing_asks_for_no_redraw() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    let runtime = rig.runtime(0);
    runtime.sign_in_state();
    assert!(rig.model.tick(), "the sign-in is a change");
    // The same state again, as core's heartbeat publishes it.
    runtime.sign_in_state();
    assert!(!rig.model.tick(), "a heartbeat with nothing changed");
    assert!(!rig.model.tick(), "and no publish at all");
    // Home shows nothing counted from a timestamp here: the minute turning redraws nothing.
    rig.clock.advance(Duration::from_secs(60));
    assert!(!rig.model.tick(), "nothing on Home moved with the minute");
    // The library's day-precision labels follow the wall-clock minute.
    rig.model.navigate(super::nav::Route::Library);
    let _ = rig.model.tick();
    rig.clock.advance(Duration::from_secs(60));
    assert!(rig.model.tick(), "the minute turned on the library");
    assert!(!rig.model.tick());
    runtime.publish(PlayerState::default());
    assert!(rig.model.tick(), "a changed state");
}

/// P1 + P2 regression: an unchanged heartbeat publish (`publishes` up, `changes` the same)
/// must not rebuild the Library page or its focus map, and repeated frames reuse the cached
/// `Arc<Library>` and `Arc<FocusMap>` without deep cloning.
#[test]
fn unchanged_publish_does_not_rebuild_library_page() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    let runtime = rig.runtime(0);
    let mut state = signed_in();
    state.library = quasar_client_core::player::LibraryState::Ready {
        items: crate::fixtures::fake_items(),
        loaded_at_unix_ms: 1_000,
    };
    runtime.publish(state.clone());
    rig.model.tick();
    let _ = rig.model.navigate(super::nav::Route::Library);

    let first = rig.screen();
    assert_eq!(rig.model.library_builds(), 1);
    let first_lib = Arc::clone(first.library_arc().expect("library page"));
    let first_map = rig.model.focus_map(&first);
    assert_eq!(rig.model.focus_map_builds(), 1);

    // Repeated frames without any publish reuse the exact cached Arcs.
    let second = rig.screen();
    assert_eq!(rig.model.library_builds(), 1);
    assert!(Arc::ptr_eq(&first_lib, second.library_arc().unwrap()));
    let second_map = rig.model.focus_map(&second);
    assert_eq!(rig.model.focus_map_builds(), 1);
    assert!(Arc::ptr_eq(&first_map, &second_map));

    // Unchanged heartbeat publishes bump `publishes` while `changes` stays constant.
    let publishes_before = runtime.publishes();
    let changes_before = runtime.changes();
    for _ in 0..10 {
        runtime.publish(state.clone());
        rig.model.tick();
        let screen = rig.screen();
        let map = rig.model.focus_map(&screen);
        assert!(Arc::ptr_eq(&first_lib, screen.library_arc().unwrap()));
        assert!(Arc::ptr_eq(&first_map, &map));
    }
    assert_eq!(runtime.publishes(), publishes_before + 10);
    assert_eq!(runtime.changes(), changes_before);
    assert_eq!(
        rig.model.library_builds(),
        1,
        "unchanged publishes must not rebuild the Library page"
    );
    assert_eq!(
        rig.model.focus_map_builds(),
        1,
        "unchanged publishes must not rebuild the Library focus map"
    );
}

/// Matching P1 + P2 test: a real change (library state, sort/filter choice, fold posture, or
/// minute tick while showing relative-time captions) DOES rebuild the Library page and focus map.
#[test]
fn real_library_change_rebuilds_library_page() {
    let store = Store::new();
    let mut rig = Rig::new(&store, TableReviewer::default().offering(A, 1));
    rig.add(A);
    let runtime = rig.runtime(0);
    let mut state = signed_in();
    state.library = quasar_client_core::player::LibraryState::Ready {
        items: crate::fixtures::fake_items(),
        loaded_at_unix_ms: 1_000,
    };
    state.account.play_history = quasar_client_core::player::AccountResource {
        status: quasar_client_core::player::AccountStatus::Ready,
        value: Some(crate::fixtures::fake_history()),
        failure: None,
    };
    runtime.publish(state.clone());
    rig.model.tick();
    let _ = rig.model.navigate(super::nav::Route::Library);

    let s1 = rig.screen();
    let m1 = rig.model.focus_map(&s1);
    assert_eq!(rig.model.library_builds(), 1);
    assert_eq!(rig.model.focus_map_builds(), 1);

    // 1. Real PlayerState change (an item's favourite flips): `changes` advances -> rebuilds.
    let mut updated = state.clone();
    if let quasar_client_core::player::LibraryState::Ready { items, .. } = &mut updated.library {
        items[0].favourite = !items[0].favourite;
    }
    runtime.publish(updated);
    rig.model.tick();
    let s2 = rig.screen();
    let m2 = rig.model.focus_map(&s2);
    assert_eq!(rig.model.library_builds(), 2, "state change must rebuild");
    assert!(!Arc::ptr_eq(
        s1.library_arc().unwrap(),
        s2.library_arc().unwrap()
    ));
    assert_eq!(
        rig.model.focus_map_builds(),
        2,
        "new Library Arc must rebuild focus map"
    );
    assert!(!Arc::ptr_eq(&m1, &m2));

    // 2. Choice change (sort -> Recent): rebuilds.
    rig.model
        .activate(&crate::elements::sort_choice(
            super::library::SortMode::Recent,
        ))
        .unwrap();
    let s3 = rig.screen();
    assert_eq!(rig.model.library_builds(), 3, "sort change must rebuild");

    // 3. Wall-clock minute turn while sorted by Recent (time-dependent captions): rebuilds.
    rig.clock.advance(Duration::from_secs(60));
    let _ = rig.screen();
    assert_eq!(
        rig.model.library_builds(),
        4,
        "minute turn under Recent sort must rebuild"
    );

    // 4. Fold posture change: rebuilds with updated `fold`.
    rig.model.set_posture(super::touch::Posture::HalfFolded {
        fold_top: 300.0,
        fold_bottom: 320.0,
    });
    let s5 = rig.screen();
    assert_eq!(
        rig.model.library_builds(),
        5,
        "posture/fold change must rebuild"
    );
    assert!(s5.library().unwrap().fold.folded());
    assert!(!s3.library().unwrap().fold.folded());
}

/// A signed-in rig of `form`, with no media engine (so the library says it cannot play yet), on
/// the Library over the fixture items and play history.
fn history_library_rig(store: &Store, form: Form) -> Rig {
    let mut rig = Rig::assembled(
        store,
        TableReviewer::default().offering(A, 1),
        form,
        TEST_LIFECYCLE,
        (false, Decoders::Nothing),
    );
    rig.add(A);
    let runtime = rig.runtime(0);
    let mut state = signed_in();
    state.library = quasar_client_core::player::LibraryState::Ready {
        items: crate::fixtures::fake_items(),
        loaded_at_unix_ms: 1_000,
    };
    state.account.play_history = quasar_client_core::player::AccountResource {
        status: quasar_client_core::player::AccountStatus::Ready,
        value: Some(crate::fixtures::fake_history()),
        failure: None,
    };
    runtime.publish(state);
    rig.model.tick();
    let _ = rig.model.navigate(super::nav::Route::Library);
    rig
}

/// PR #173 review: `form` is in the library page's cache key on its own, not only through `fit`.
/// Mac and iPad both lay the grid out as `Fit::Fill`, so a form change that leaves `fit` alone
/// must still rebuild the page, and the "cannot play yet" notice must name the new device.
#[test]
fn form_change_with_the_same_fit_rebuilds_library_page() {
    let store = Store::new();
    let mut rig = history_library_rig(&store, Form::Mac);
    let s1 = rig.screen();
    assert_eq!(rig.model.library_builds(), 1);
    assert_eq!(rig.model.grid_fit(), super::grid::Fit::Fill);
    assert_eq!(
        s1.library().unwrap().cannot_play.as_deref(),
        Some(crate::notes::cannot_play_yet(Form::Mac).as_str())
    );

    // Only the form moves: same fit, same state, same choices, same clock.
    rig.model.notes = crate::notes::Notes::for_device(Form::Pad);
    assert_eq!(rig.model.form(), Form::Pad);
    assert_eq!(rig.model.grid_fit(), super::grid::Fit::Fill);
    let s2 = rig.screen();
    assert_eq!(rig.model.library_builds(), 2, "a form change must rebuild");
    assert!(!Arc::ptr_eq(
        s1.library_arc().unwrap(),
        s2.library_arc().unwrap()
    ));
    let said = s2.library().unwrap().cannot_play.as_deref();
    assert_eq!(
        said,
        Some(crate::notes::cannot_play_yet(Form::Pad).as_str())
    );
    assert!(said.unwrap().contains("this iPad"));

    // And it settles: the same form again is a hit.
    let _ = rig.screen();
    assert_eq!(rig.model.library_builds(), 2);
}

/// PR #173 review: every frame-level flag in the focus map's cache key. Over one Library `Arc`,
/// toggling each chrome flag in turn gives the same map through the model's cache as an uncached
/// `elements::focus_map`, and each toggle is a cache miss.
#[test]
fn focus_map_cache_follows_every_chrome_flag_over_one_library_arc() {
    use crate::screens::Page;
    use quasar_client_core::session_view::loader::{Toast, ToastAction, ToastVariant};
    let store = Store::new();
    let rig = history_library_rig(&store, Form::Mac);
    let Screen::Frame(base) = rig.screen() else {
        panic!("not a frame: {:?}", rig.screen());
    };
    assert!(matches!(base.page, Page::Library(_)));
    assert!(base.summary.is_none());
    assert!(base.toast.is_none());
    assert!(base.not_remembered.is_none());
    assert!(!base.account_menu);
    assert!(!base.shows_back());
    let base_screen = Screen::Frame(base.clone());
    let library = Arc::clone(base_screen.library_arc().unwrap());
    let base_map = crate::elements::focus_map(&base_screen);
    assert_eq!(*rig.model.focus_map(&base_screen), base_map);

    let toast = |action: Option<ToastAction>, detail: Option<&str>| {
        Some(crate::screens::ToastPanel {
            toast: Toast {
                variant: ToastVariant::Danger,
                title: "Could not launch".to_owned(),
                body: "Try again.".to_owned(),
                action,
                detail: detail.map(str::to_owned),
            },
            details_open: false,
            held_launch: false,
        })
    };
    let summary = crate::model::lifecycle::EndSummary {
        app_id: uuid::Uuid::from_u128(7),
        app_name: "Rally Forever".to_owned(),
        play_ms: 60_000,
        fps_p50: Some(59.0),
        fps_p95: Some(60.0),
        presented_fps_p50: Some(59.0),
        presented_fps_p95: Some(60.0),
        presented_decoded_ratio: Some(1.0),
        latency_p50_ms: Some(11.0),
        latency_p95_ms: Some(19.0),
        end_reason: crate::model::lifecycle::ENDED_BY_YOU.to_owned(),
        recommendation: crate::model::lifecycle::recommendation(Some(59.0), Some(60)),
    };
    type Flip = Box<dyn Fn(&mut crate::screens::Frame)>;
    let flips: Vec<(&str, Flip)> = vec![
        (
            "summary",
            Box::new(move |f| f.summary = Some(summary.clone())),
        ),
        (
            "toast dismiss only",
            Box::new(move |f| f.toast = toast(None, None)),
        ),
        (
            "toast action",
            Box::new(move |f| f.toast = toast(Some(ToastAction::TryAgain), None)),
        ),
        (
            "toast detail",
            Box::new(move |f| f.toast = toast(None, Some("no_host_available"))),
        ),
        (
            "not remembered",
            Box::new(|f| f.not_remembered = Some("not kept".to_owned())),
        ),
        ("account menu", Box::new(|f| f.account_menu = true)),
        (
            "shows back",
            Box::new(|f| {
                f.route = super::nav::Route::Game(uuid::Uuid::from_u128(7));
                f.can_go_back = true;
            }),
        ),
        (
            "destination",
            Box::new(|f| f.route = super::nav::Route::Search),
        ),
    ];
    let mut builds = rig.model.focus_map_builds();
    // Each flag on, then back to the base: every step's key differs from the cached one.
    for (name, flip) in &flips {
        for on in [true, false] {
            let mut frame = base.clone();
            if on {
                flip(&mut frame);
            }
            let screen = Screen::Frame(frame);
            assert!(
                Arc::ptr_eq(screen.library_arc().unwrap(), &library),
                "{name}: one Library Arc throughout"
            );
            let uncached = crate::elements::focus_map(&screen);
            if on {
                assert_ne!(uncached, base_map, "{name}: the flag changes the map");
            }
            let cached = rig.model.focus_map(&screen);
            assert_eq!(*cached, uncached, "{name} on={on}: cached map is stale");
            builds += 1;
            assert_eq!(
                rig.model.focus_map_builds(),
                builds,
                "{name} on={on}: builds"
            );
        }
    }
}

/// PR #173 review: the minute is in the library page's key only when a caption reads the clock.
/// Under A–Z (no time-dependent caption) a minute turn is a hit; under Recently played it is a
/// rebuild.
#[test]
fn minute_turn_rebuilds_library_page_only_under_a_time_sort() {
    let store = Store::new();
    let mut rig = history_library_rig(&store, Form::Mac);
    assert_eq!(rig.model.library.choices.sort, super::library::SortMode::Az);
    let s1 = rig.screen();
    assert_eq!(rig.model.library_builds(), 1);

    // A–Z: past a minute, then past another, and still the same page.
    rig.clock.advance(Duration::from_secs(61));
    let s2 = rig.screen();
    assert_eq!(
        rig.model.library_builds(),
        1,
        "A–Z must not follow the minute"
    );
    assert!(Arc::ptr_eq(
        s1.library_arc().unwrap(),
        s2.library_arc().unwrap()
    ));
    rig.clock.advance(Duration::from_secs(60));
    let _ = rig.screen();
    assert_eq!(
        rig.model.library_builds(),
        1,
        "A–Z must not follow the minute"
    );

    // Recently played: the sort change rebuilds, then each minute turn does.
    rig.model
        .activate(&crate::elements::sort_choice(
            super::library::SortMode::Recent,
        ))
        .unwrap();
    let s3 = rig.screen();
    assert_eq!(rig.model.library_builds(), 2, "sort change must rebuild");
    let _ = rig.screen();
    assert_eq!(rig.model.library_builds(), 2, "same minute is a hit");
    rig.clock.advance(Duration::from_secs(60));
    let s4 = rig.screen();
    assert_eq!(
        rig.model.library_builds(),
        3,
        "a minute turn under Recently played must rebuild"
    );
    assert!(!Arc::ptr_eq(
        s3.library_arc().unwrap(),
        s4.library_arc().unwrap()
    ));
}
