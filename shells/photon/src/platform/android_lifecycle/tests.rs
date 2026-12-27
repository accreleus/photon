//! Android's events, in at one end (`gpui_android`'s `Activity`), and the real model at the other,
//! over a player and a server made up here. The rules in between are [`super`]'s and the shared
//! ones; what a session does on the wire is the made-up player's.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use quasar_client_core::control_http::TransportFailure;
use quasar_client_core::input::InputEvent;
use quasar_client_core::input_capture::{
    CaptureEvent, CaptureOutcome, CapturePolicy, CaptureState, HeldInput, InputFlow, InputTarget,
    MENU_HOLD,
};
use quasar_client_core::media_candidate::{NativeSurface, TrustPolicy};
use quasar_client_core::player::{
    Account, AuthenticationState, HostHold, InputSink, LibraryState, PlaybackPhase, PlayerAction,
    PlayerProblem, PlayerState, ProblemKind, SessionToken, TokenExpiry,
};
use quasar_client_core::storage::{Attempt, SignInPort, Storage};
use quasar_client_core::sync::Mutex;
use uuid::Uuid;

use super::super::android_audio_focus::{Answer, FocusApi, FocusAudio};
use super::super::android_input::{Feed, Raw};
use super::super::android_pads::{key, tests::standard};
use super::activity::{Activity, ActivityEvent, ActivityEvent::*, AppChange};
use super::*;
use crate::awake::{AssertionApi, KeepAwake};
use crate::device::{Decoders, DeviceFacts, Form, PyroWaveDecoder};
use crate::elements;
use crate::model::audio::{Audio, SoundPlace};
use crate::model::fixture::{active_session, MemoryList, MemoryVault, TableReviewer};
use crate::model::hud::Level;
use crate::model::lifecycle::{State, REJOIN_GRACE_MS};
use crate::model::platform::{Clock, Device, GameInput, Host, Job, Rect, RuntimeFactory};
use crate::model::{AppModel, BackgroundBudget, Lifecycle, Platform, Release, VideoSurface};
use crate::runtime::{Published, Runtime, SessionRelease, WorkerJob, WorkerPlayer};
use crate::screens::Screen;
use crate::storage::{AnyList, AnyVault};

const SERVER: &str = "https://a.example:8443";
const APP: Uuid = Uuid::from_u128(1);

// --- the server and the player ------------------------------------------------------------------

struct Session {
    id: Uuid,
    /// Nobody has been attached since then.
    left_at: Option<i64>,
    /// It has shown a picture.
    played: bool,
}

/// The one session a server holds, and what was done to it.
#[derive(Default)]
struct Server {
    session: Option<Session>,
    made: u128,
    /// `DELETE`s, by the phase the player was in.
    ended: Vec<PlaybackPhase>,
    /// Sessions that played and that leaving ended all the same: only ever by the known defect
    /// ([`Player::ended_by_leaving`]).
    ended_during_a_rejoin: usize,
}

struct TestClock(AtomicI64);

impl Clock for TestClock {
    fn unix_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// What there was when the app was left ([`Player::left`]).
type Left = Option<(Uuid, Option<PlaybackPhase>)>;

/// Core's player, as far as a session's life goes. It is on one stream at most: it refuses a launch
/// over a live one, as core does (Play may be pressed twice), and a rejoin over one is a double start
/// that nobody asked for. A session that was ended stays, stopped; one it let go
/// of does not.
struct Player {
    clock: Arc<TestClock>,
    server: Server,
    attached: Option<(Uuid, PlaybackPhase)>,
    starts: u64,
    /// Launches and rejoins taken on, those cancelled too (core's `launches_started`).
    taken: u64,
    /// Actions that start or pick up a session, done, whatever came of them (core's
    /// `starts_finished`).
    finished: u64,
    /// Which of those built the session it has (core's `LaunchProgress::start`).
    built_by: u64,
    /// A launch the worker has not come to was cancelled.
    cancelled: bool,
    problem: Option<&'static str>,
    /// When the app was left: the session there that had played, and the live stream's phase. While
    /// the worker does a job, as it was at the leaving that asked for that job.
    left: Left,
}

impl Player {
    /// The app is being left now.
    fn leaving(&mut self) {
        let phase = self.live().map(|(_, phase)| phase);
        self.left = (self.server.session.as_ref())
            .filter(|session| session.played)
            .map(|session| (session.id, phase));
    }

    /// Leaving ends session `id`. That is right for a launch on its way, and wrong for a session that
    /// has played: it is left running.
    ///
    /// KNOWN DEFECT, #304: a rejoin that has not connected yet is taken for a launch. Nothing else may
    /// get here, and once #304 is fixed nothing at all: the tests that count on it then fail, and
    /// this exception goes with them.
    fn ended_by_leaving(&mut self, id: Uuid) {
        let Some((_, phase)) = self.left.filter(|(left, _)| *left == id) else {
            return;
        };
        assert!(
            matches!(phase, None | Some(PlaybackPhase::Connecting)),
            "leaving ended a session that was {phase:?}"
        );
        self.server.ended_during_a_rejoin += 1;
    }

    fn live(&self) -> Option<(Uuid, PlaybackPhase)> {
        self.attached
            .filter(|(_, phase)| *phase != PlaybackPhase::Stopped)
    }

    fn start(&mut self, id: Uuid) {
        assert_eq!(self.live(), None, "started over a live stream");
        self.starts += 1;
        self.taken += 1;
        self.built_by = self.finished + 1;
        self.problem = None;
        self.attached = Some((id, PlaybackPhase::Connecting));
    }

    fn act(&mut self, action: &PlayerAction) {
        let now = self.clock.unix_ms();
        let grace = REJOIN_GRACE_MS as i64;
        self.server
            .session
            .take_if(|session| session.left_at.is_some_and(|left| now - left > grace));
        match action {
            PlayerAction::Launch { .. } if self.live().is_some() => {}
            PlayerAction::Launch { .. } => {
                self.server.made += 1;
                let id = Uuid::from_u128(0x5e55_0000 + self.server.made);
                if std::mem::take(&mut self.cancelled) {
                    self.taken += 1;
                    self.built_by = self.finished + 1;
                    self.attached = Some((id, PlaybackPhase::Stopped));
                    return;
                }
                self.server.session = Some(Session {
                    id,
                    left_at: None,
                    played: false,
                });
                self.start(id);
            }
            PlayerAction::RejoinTo(id) => match self.server.session.as_mut() {
                Some(session) if session.id == *id => {
                    session.left_at = None;
                    self.start(*id);
                }
                _ => self.problem = Some("that session is no longer available to resume"),
            },
            PlayerAction::Detach => {
                if self.live().is_some() {
                    self.attached = None;
                    if let Some(session) = self.server.session.as_mut() {
                        session.left_at = Some(now);
                    }
                }
            }
            PlayerAction::Stop => self.end(),
            _ => {}
        }
    }

    fn end(&mut self) {
        self.cancelled = false;
        if let Some((id, phase)) = self.live() {
            self.server.session = None;
            self.server.ended.push(phase);
            self.attached = Some((id, PlaybackPhase::Stopped));
        }
    }

    fn state(&self) -> PlayerState {
        let session = self.attached.map(|(id, phase)| {
            let mut session = active_session(APP);
            session.id = Some(id);
            session.phase = phase;
            session.progress.launch = self.taken;
            session.progress.start = self.built_by;
            session.progress.attaches = 1;
            session.progress.first_frame = phase != PlaybackPhase::Connecting;
            session
        });
        PlayerState {
            authentication: AuthenticationState::SignedIn {
                account: Account {
                    id: Uuid::nil(),
                    email: "alex@example.com".into(),
                    username: "alex".into(),
                },
                expires_at_unix_ms: None,
                expiry: TokenExpiry::Fresh,
            },
            library: LibraryState::Ready {
                items: Vec::new(),
                loaded_at_unix_ms: 1,
            },
            session,
            problem: self.problem.map(|message| PlayerProblem {
                kind: ProblemKind::InvalidAction,
                message: message.into(),
                retryable: true,
                session_id: None,
                retry_after_secs: None,
                min_client_version: None,
                latest_client_version: None,
                launch_failure: None,
                launch_refusal: None,
                server_failure: None,
                home_in_use_reason: None,
                cause: Default::default(),
            }),
            ..PlayerState::default()
        }
    }
}

impl SignInPort for Player {
    fn server_origin(&self) -> Option<String> {
        Some(SERVER.to_owned())
    }
    fn has_device_key(&self) -> bool {
        true
    }
    fn restore(&mut self, _: &SessionToken) -> Attempt {
        Attempt::SignedIn
    }
    fn sign_in(&mut self, _: &str, _: &str) -> Attempt {
        Attempt::SignedIn
    }
    fn session_token(&self) -> Option<SessionToken> {
        None
    }
    fn revoke(&mut self) {}
}

impl WorkerPlayer for Player {
    fn dispatch(&mut self, action: PlayerAction) {
        self.act(&action);
        self.finished += u64::from(action.starts_session());
    }
    fn release_session(&mut self, _: Duration) -> SessionRelease {
        let had_session = self.live().is_some();
        if let Some((id, _)) = self.live() {
            self.ended_by_leaving(id);
        }
        self.end();
        SessionRelease {
            had_session,
            hold: HostHold::Free,
        }
    }
    fn favourite(&self, _: Uuid) -> Option<bool> {
        None
    }
    fn default_profile(&self) -> Option<Option<String>> {
        None
    }
}

enum Work {
    Act(Box<PlayerAction>),
    /// With what there was when it was asked for: the worker may come to it only after the app was
    /// back and left again, and what it does is right or wrong by the leaving it was asked for at.
    Job(Left, WorkerJob),
}

/// A runtime whose worker does one thing when the test says so.
struct TestRuntime {
    player: RefCell<Player>,
    work: RefCell<VecDeque<Work>>,
    published: RefCell<Published>,
    /// Launches and rejoins sent to the worker (`Runtime::starts_sent`).
    starts_sent: Cell<u64>,
    /// Rejoins the model asked for.
    rejoins: Cell<usize>,
    /// How long each quit waited for the worker at most.
    waits: RefCell<Vec<Duration>>,
}

impl TestRuntime {
    /// The state, and with it how many starts are done by it, as the real worker publishes them.
    fn publish(&self) {
        let (state, finished) = {
            let player = self.player.borrow();
            (player.state(), player.finished)
        };
        let mut published = self.published.borrow_mut();
        published.publishes += 1;
        published.changes += u64::from(*published.state != state);
        published.starts_finished = finished;
        published.state = Arc::new(state);
    }

    /// The worker does the next thing asked of it, if any, and publishes.
    fn work(&self) -> bool {
        let next = self.work.borrow_mut().pop_front();
        match next {
            None => return false,
            Some(Work::Act(action)) => self.player.borrow_mut().dispatch(*action),
            Some(Work::Job(left, job)) => {
                let mut player = self.player.borrow_mut();
                let last = std::mem::replace(&mut player.left, left);
                job(&mut *player);
                player.left = last;
            }
        }
        self.publish();
        true
    }

    /// The network moves the stream from one of `from` to `to`.
    fn network(&self, from: &[PlaybackPhase], to: PlaybackPhase) {
        {
            let mut player = self.player.borrow_mut();
            let player = &mut *player;
            if let Some((_, phase)) = player.attached.as_mut().filter(|(_, at)| from.contains(at)) {
                *phase = to;
                if let Some(session) = player.server.session.as_mut() {
                    session.played |= to == PlaybackPhase::Playing;
                }
            }
        }
        self.publish();
    }

    /// The live stream's phase.
    fn phase(&self) -> Option<PlaybackPhase> {
        self.player.borrow().live().map(|(_, phase)| phase)
    }

    fn asked(&self, wanted: impl Fn(&PlayerAction) -> bool) -> bool {
        self.work
            .borrow()
            .iter()
            .any(|work| matches!(work, Work::Act(action) if wanted(action)))
    }
}

impl Runtime for TestRuntime {
    fn base_url(&self) -> &str {
        SERVER
    }
    fn snapshot(&self) -> Published {
        self.published.borrow().clone()
    }
    fn starts_sent(&self) -> u64 {
        self.starts_sent.get()
    }
    fn dispatch(&self, action: PlayerAction) {
        self.starts_sent
            .set(self.starts_sent.get() + u64::from(action.starts_session()));
        if matches!(action, PlayerAction::RejoinTo(_)) {
            self.rejoins.set(self.rejoins.get() + 1);
        }
        self.work
            .borrow_mut()
            .push_back(Work::Act(Box::new(action)));
    }
    fn with_player(&self, job: WorkerJob) {
        let left = self.player.borrow().left;
        self.work.borrow_mut().push_back(Work::Job(left, job));
    }
    fn report_capabilities(&self, _: DeviceFacts, _: Decoders) {}
    fn last_transport_failure(&self) -> Option<TransportFailure> {
        None
    }
    fn take_input_sink(&self) -> Option<InputSink> {
        None
    }
    fn attach_surface(&self, _: NativeSurface) {}
    fn reconfigure_surface(&self, _: u32, _: u32, _: u64) {}
    fn set_present_pacing(&self, _: bool) -> Result<(), String> {
        Ok(())
    }
    fn present_tick(&self) -> Result<(), String> {
        Ok(())
    }
    /// Every launch asked for so far is abandoned.
    fn cancel_launch(&self) {
        if self.asked(|action| matches!(action, PlayerAction::Launch { .. })) {
            self.player.borrow_mut().cancelled = true;
        }
    }
    /// Drops what the worker has not come to, and ends the session it is on.
    fn begin_shutdown(&self) {
        self.work.borrow_mut().clear();
        self.player.borrow_mut().end();
    }
    fn is_finished(&self) -> bool {
        true
    }
    fn wait_finished(&self, budget: Duration) -> bool {
        self.waits.borrow_mut().push(budget);
        true
    }
}

struct OneRuntime(Rc<TestRuntime>);

impl RuntimeFactory for OneRuntime {
    fn open(&self, _: &str, _: TrustPolicy, _: Option<String>) -> Result<Rc<dyn Runtime>, String> {
        Ok(Rc::clone(&self.0) as Rc<dyn Runtime>)
    }
    fn media_engine(&self) -> bool {
        true
    }
}

// --- the platform -------------------------------------------------------------------------------

/// Background jobs, run by the test. Timers never fire: nothing here waits for one.
#[derive(Default)]
struct Jobs(RefCell<Vec<Job>>);

impl Host for Jobs {
    fn background(&self, job: Job) {
        self.0.borrow_mut().push(job);
    }
    fn after(&self, _: Duration, _: Job) {}
}

struct Phone;

impl Device for Phone {
    fn facts(&self) -> Option<DeviceFacts> {
        None
    }
    fn decoders(&self) -> Decoders {
        Decoders::VideoToolbox
    }
    fn pyrowave_decoder(&self) -> PyroWaveDecoder {
        PyroWaveDecoder::NotYet
    }
    fn form(&self) -> Form {
        Form::Phone
    }
}

/// Counts the display links running.
#[derive(Default)]
struct Video(Rc<Cell<usize>>);

struct Link(Rc<Cell<usize>>);

impl Drop for Link {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

impl VideoSurface for Video {
    fn set_visible(&self, _: bool) {}
    fn show_at(&self, _: Rect, _: f64) -> Option<NativeSurface> {
        None
    }
    fn replace_layer(&self) -> Box<dyn Any> {
        Box::new(())
    }
    fn display_link(&self, _: f32, _: Box<dyn Fn()>) -> Box<dyn Any> {
        self.0.set(self.0.get() + 1);
        Box::new(Link(Rc::clone(&self.0)))
    }
}

/// Whether game input may flow, as the model last said.
struct Input(Rc<Cell<bool>>);

impl GameInput for Input {
    fn on_attached(&self, _: Rc<dyn Fn()>) {}
    fn install(&self, _: InputSink) {}
    fn detach(&self) {}
    fn video_placed(&self, _: Rect, _: f64) {}
    fn set_window_key(&self, key: bool) {
        self.0.set(key);
    }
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

struct Hold;

impl AssertionApi for Hold {
    fn take(&mut self, _: &str) -> Result<u32, String> {
        Ok(1)
    }
    fn release(&mut self, _: u32) {}
}

/// The system's audio focus: what it answers, and how often it was asked and given back.
struct Focus {
    answer: Mutex<Answer>,
    asked: AtomicI64,
    given_back: AtomicI64,
}

impl FocusApi for Focus {
    fn ask(&self, request: i32) -> Answer {
        assert_eq!(
            self.asked.fetch_add(1, Ordering::SeqCst) + 1,
            i64::from(request)
        );
        *self.answer.lock().unwrap()
    }
    fn give_back(&self) {
        self.given_back.fetch_add(1, Ordering::SeqCst);
    }
}

struct View {
    model: AppModel,
    awake: KeepAwake<Hold>,
    /// What the host knows of the keyboard: when it was asked for, and when it went.
    keyboard: (Option<Instant>, Option<Instant>),
    /// How often it was asked for again.
    keyboards_again: usize,
}

impl App for View {
    fn model(&mut self) -> &mut AppModel {
        &mut self.model
    }
    fn release_wake(&mut self) {
        self.awake.release();
    }
    fn keyboard(&self) -> (Option<Instant>, Option<Instant>) {
        self.keyboard
    }
    fn ask_for_keyboard_again(&mut self) {
        self.keyboards_again += 1;
    }
}

// --- the phone ----------------------------------------------------------------------------------

type Task = Box<dyn FnOnce(&mut View)>;

/// The phone's budgets, but for a leaving a worker is late for: a test waits that out.
const LIFECYCLE: Lifecycle = Lifecycle {
    background: BackgroundBudget {
        session: Duration::from_millis(3),
        ..Lifecycle::MOBILE.background
    },
    ..Lifecycle::MOBILE
};

/// The host (`android/src/lib.rs`) without GPUI: a queue where it has a main-thread executor.
struct Rig {
    activity: Activity,
    foreground: Rc<Foreground>,
    view: View,
    runtime: Rc<TestRuntime>,
    clock: Arc<TestClock>,
    /// The main thread's queued tasks.
    tasks: VecDeque<Task>,
    /// What leaving left running: its wait has not been made yet.
    leaving: Rc<RefCell<VecDeque<Leaving>>>,
    links: Rc<Cell<usize>>,
    input: Rc<Cell<bool>>,
    focus: Arc<Focus>,
    sound: Arc<FocusAudio>,
}

impl Rig {
    /// Signed in, in front, with nothing playing.
    fn new() -> Rig {
        Rig::started(Server::default(), 1_800_000_000_000)
    }

    /// The app started at `now`, with what `server` holds.
    fn started(server: Server, now: i64) -> Rig {
        let input = Rc::new(Cell::new(true));
        let game = Rc::new(Input(Rc::clone(&input)));
        Rig::started_with(server, now, input, game)
    }

    fn started_with(
        server: Server,
        now: i64,
        input: Rc<Cell<bool>>,
        game: Rc<dyn GameInput>,
    ) -> Rig {
        let clock = Arc::new(TestClock(AtomicI64::new(now)));
        let runtime = Rc::new(TestRuntime {
            player: RefCell::new(Player {
                clock: Arc::clone(&clock),
                server,
                left: None,
                attached: None,
                starts: 0,
                taken: 0,
                finished: 0,
                built_by: 0,
                cancelled: false,
                problem: None,
            }),
            work: RefCell::default(),
            published: RefCell::new(Published {
                state: Arc::new(PlayerState::default()),
                publishes: 0,
                changes: 0,
                starts_finished: 0,
                at: Instant::now(),
                steps_at: Default::default(),
                audio_holds: Default::default(),
                advertised: None,
            }),
            starts_sent: Cell::new(0),
            rejoins: Cell::new(0),
            waits: RefCell::default(),
        });
        let focus = Arc::new(Focus {
            answer: Mutex::new(Answer::Granted),
            asked: AtomicI64::new(0),
            given_back: AtomicI64::new(0),
        });
        let sound = Arc::new(FocusAudio::new(Arc::clone(&focus) as Arc<dyn FocusApi>));
        let (jobs, links) = (Rc::new(Jobs::default()), Rc::new(Cell::new(0)));
        let mut model = AppModel::new(
            Platform {
                host: Rc::clone(&jobs) as Rc<dyn Host>,
                clock: Arc::clone(&clock) as Arc<dyn Clock>,
                runtimes: Rc::new(OneRuntime(Rc::clone(&runtime))),
                reviewer: Arc::new(TableReviewer::default().offering(SERVER, 1)),
                video: Rc::new(Video(Rc::clone(&links))),
                input: game,
                device: Rc::new(Phone),
                lifecycle: LIFECYCLE,
                dev_login: false,
                artwork: None,
                audio: Arc::clone(&sound) as Arc<dyn Audio>,
                present: Default::default(),
            },
            Ok(Storage::open(
                AnyVault::new(MemoryVault::default()),
                AnyList::new(MemoryList::default()),
            )),
        );
        let run_jobs = |model: &mut AppModel| {
            for job in jobs.0.take() {
                job();
            }
            model.drain();
        };
        model.address_changed(SERVER);
        model.submit_address();
        run_jobs(&mut model); // the review
        model.trust_certificate();
        run_jobs(&mut model); // the device key
        runtime.publish();
        model.tick();
        let mut rig = Rig {
            activity: Activity::default(),
            foreground: Rc::default(),
            view: View {
                model,
                awake: KeepAwake::new(Hold),
                keyboard: (None, None),
                keyboards_again: 0,
            },
            runtime,
            clock,
            tasks: VecDeque::new(),
            leaving: Rc::default(),
            links,
            input,
            focus,
            sound,
        };
        // As the host does for a view made while the window has no focus yet.
        rig.view.model.window_key_changed(false);
        rig.android(&FRONT);
        rig.settle();
        rig
    }

    fn playing() -> Rig {
        let mut rig = Rig::new();
        assert!(rig.launch());
        rig.settle();
        assert_eq!(rig.runtime.phase(), Some(PlaybackPhase::Playing));
        assert!(rig.view.awake.held() && rig.links.get() == 1);
        rig
    }

    fn android(&mut self, events: &[ActivityEvent]) {
        for event in events {
            for change in self.activity.apply(*event) {
                self.change(change);
            }
        }
    }

    fn change(&mut self, change: AppChange) {
        let view = Some(&mut self.view);
        match change {
            AppChange::Shown => self.foreground.shown(),
            AppChange::Activated => self.foreground.activated(view),
            AppChange::Deactivated => self.foreground.deactivated(view),
            AppChange::Hidden => {
                let (tasks, leaving) = (&mut self.tasks, Rc::clone(&self.leaving));
                let foreground = Rc::clone(&self.foreground);
                let runtime = Rc::clone(&self.runtime);
                self.foreground.hidden(
                    |task| tasks.push_back(task),
                    move |view: &mut View| {
                        runtime.player.borrow_mut().leaving();
                        leaving.borrow_mut().push_back(foreground.leave(view));
                    },
                );
            }
            AppChange::LowMemory => {}
        }
    }

    /// The main thread runs what is queued on it.
    fn run_tasks(&mut self) {
        while let Some(task) = self.tasks.pop_front() {
            task(&mut self.view);
        }
    }

    /// The oldest wait is over: the worker did what it waited for. What it saw.
    fn left(&mut self) -> Option<Release> {
        let leaving = self.leaving.borrow_mut().pop_front()?;
        while self.runtime.work() {}
        let session = leaving.wait().session;
        self.foreground.left(&mut self.view);
        Some(session)
    }

    /// The worker was late: the budget ends the oldest wait with nothing done yet.
    fn left_late(&mut self) -> bool {
        let Some(leaving) = self.leaving.borrow_mut().pop_front() else {
            return false;
        };
        let _ = leaving.wait();
        self.foreground.left(&mut self.view);
        true
    }

    /// The activity is destroyed and the process with it, then the app is started again. `late`: the
    /// worker did not get to anything in time.
    fn destroyed(&mut self, late: bool) {
        self.android(&[Destroyed]);
        self.run_tasks();
        while if late {
            self.left_late()
        } else {
            self.left().is_some()
        } {}
        let budget = self.foreground.before_quit_within(Duration::from_millis(1));
        self.view.model.quit_handle().quit_within(budget);
        let server = std::mem::take(&mut self.runtime.player.borrow_mut().server);
        let now = self.clock.unix_ms();
        *self = Rig::started(server, now);
    }

    /// The view's refresh and the frame it asks for, which the host stops while off screen.
    fn refresh(&mut self) {
        if self.foreground.on_screen() {
            self.view.model.tick();
            self.view.awake.follow(self.view.model.stream_playing());
        }
    }

    fn advance(&self, by_ms: u64) {
        self.clock.0.fetch_add(by_ms as i64, Ordering::SeqCst);
    }

    fn launch(&mut self) -> bool {
        self.view.model.launch_refused().is_none()
            && self.view.model.runtime_actions().is_some_and(|actions| {
                (actions.launch_with)(APP, crate::model::game::LaunchChoice::ServerDefault)
            })
    }

    /// Let everything that is under way finish, a few seconds of it.
    fn settle(&mut self) {
        for _ in 0..40 {
            self.run_tasks();
            while self.runtime.work() {}
            self.runtime.network(
                &[PlaybackPhase::Connecting, PlaybackPhase::Reconnecting],
                PlaybackPhase::Playing,
            );
            while self.left().is_some() {}
            self.advance(250);
            self.refresh();
        }
    }

    /// How often the audio focus was asked for, and given back.
    fn focus_calls(&self) -> (i64, i64) {
        (
            self.focus.asked.load(Ordering::SeqCst),
            self.focus.given_back.load(Ordering::SeqCst),
        )
    }

    fn life(&self) -> State {
        self.view.model.life().state
    }

    fn ended(&self) -> usize {
        self.runtime.player.borrow().server.ended.len()
    }

    fn starts(&self) -> u64 {
        self.runtime.player.borrow().starts
    }

    /// Nothing of the app's runs off screen, and nothing is held.
    fn assert_quiet(&self) {
        assert_eq!(self.runtime.phase(), None, "a stream runs off screen");
        assert!(!self.view.awake.held(), "the display is kept on");
        assert!(!self.input.get(), "input flows");
    }
}

/// The activity comes to the front.
const FRONT: [ActivityEvent; 4] = [Started, Resumed, SurfaceCreated, FocusGained];
/// Home, or the lock screen.
const HOME: [ActivityEvent; 4] = [Paused, FocusLost, Stopped, SurfaceLost];

// --- each transition ----------------------------------------------------------------------------

#[test]
fn a_dialog_or_a_split_screen_keeps_the_stream_and_stops_input() {
    for (away, back) in [(FocusLost, FocusGained), (Paused, Resumed)] {
        let mut rig = Rig::playing();
        let starts = rig.starts();
        rig.android(&[away]);
        rig.settle();
        assert_eq!(rig.runtime.phase(), Some(PlaybackPhase::Playing));
        assert!(!rig.input.get(), "input flows without the focus");
        assert!(rig.foreground.on_screen(), "a frame behind a dialog");
        assert!(rig.view.awake.held(), "the stream still shows");
        rig.android(&[back]);
        rig.settle();
        assert!(rig.input.get());
        assert_eq!((rig.starts(), rig.ended()), (starts, 0));
    }
}

#[test]
fn home_keeps_the_session_and_drops_its_media() {
    let mut rig = Rig::playing();
    rig.android(&HOME);
    assert!(!rig.foreground.on_screen(), "a frame after the stop");
    rig.run_tasks();
    assert_eq!(rig.left(), Some(Release::LeftRunning));
    rig.assert_quiet();
    assert_eq!(rig.links.get(), 0, "the display link runs");
    assert_eq!(rig.ended(), 0, "the session was ended");
    rig.settle();
    rig.assert_quiet();
}

/// `AudioManager.AUDIOFOCUS_LOSS` and `AUDIOFOCUS_LOSS_TRANSIENT`.
const LOSS: i32 = -1;
const LOSS_TRANSIENT: i32 = -2;

/// Behind the notification shade the stream goes on, and its sound with it, also when the focus comes
/// back there. Off screen the focus is given back, and the return asks for it anew: also after a loss
/// for good, since the person came back to the game.
#[test]
fn the_audio_focus_goes_with_the_screen() {
    let mut rig = Rig::playing();
    assert_eq!(rig.focus_calls(), (1, 0));
    rig.android(&[FocusLost]);
    rig.sound.changed(1, LOSS_TRANSIENT);
    rig.settle();
    assert_eq!(rig.sound.place(), SoundPlace::Away);
    rig.sound.changed(1, 1);
    rig.settle();
    assert_eq!(rig.sound.place(), SoundPlace::Here);
    rig.android(&[FocusGained]);
    rig.settle();
    assert_eq!(rig.focus_calls(), (1, 0));

    rig.sound.changed(1, LOSS);
    rig.settle();
    assert_eq!(rig.sound.place(), SoundPlace::Taken);
    rig.android(&HOME);
    rig.settle();
    assert_eq!(rig.focus_calls(), (1, 1));
    rig.sound.changed(1, 1);
    rig.settle();
    assert_eq!(rig.focus_calls(), (1, 1), "asked for off screen");
    rig.android(&FRONT);
    rig.settle();
    assert_eq!(rig.runtime.phase(), Some(PlaybackPhase::Playing));
    assert_eq!(rig.focus_calls(), (2, 1));
    assert_eq!(rig.sound.place(), SoundPlace::Here);
}

/// A refused focus is asked for again, and never off screen, even if the detach is late and the
/// session is still there when the wait for it ends.
#[test]
fn no_retry_for_the_audio_focus_runs_off_screen() {
    for late in [false, true] {
        let mut rig = Rig::new();
        *rig.focus.answer.lock().unwrap() = Answer::Failed;
        assert!(rig.launch());
        for _ in 0..12 {
            while rig.runtime.work() {}
            rig.runtime
                .network(&[PlaybackPhase::Connecting], PlaybackPhase::Playing);
            rig.advance(250);
            rig.refresh();
        }
        let (asked, given_back) = rig.focus_calls();
        assert!(asked >= 2, "no retry in front");
        assert_eq!(given_back, 0);
        rig.android(&HOME);
        rig.run_tasks();
        rig.advance(60_000);
        assert!(if late {
            rig.left_late()
        } else {
            rig.left().is_some()
        });
        for _ in 0..12 {
            rig.advance(60_000);
            rig.refresh();
        }
        assert_eq!(rig.focus_calls(), (asked, 1), "late: {late}");
    }
}

/// The keyboard a person closed stays closed over a return, and one that was up is up again. One that
/// went just before went with the app, if that stopped: Android reports the two in either order.
#[test]
fn a_return_leaves_the_keyboard_as_it_was() {
    let now = Instant::now();
    let ago = |ms| now.checked_sub(Duration::from_millis(ms));
    // Asked for, gone; and whether it is asked for again after a dialog and after Home.
    for (what, asked, gone, dialog, home) in [
        ("still up", ago(60_000), None, true, true),
        ("closed long before", ago(60_000), ago(5_000), false, false),
        (
            "closed a second before",
            ago(60_000),
            ago(1_000),
            false,
            false,
        ),
        ("gone just before", ago(60_000), ago(200), false, true),
        ("asked for again since", ago(5_000), ago(9_000), true, true),
        ("never asked for", None, ago(5_000), false, false),
        ("nothing known", None, None, false, false),
    ] {
        for (away, back, again) in [
            (&[FocusLost][..], &[FocusGained][..], dialog),
            // Home, and the app again before it was stopped.
            (&[Paused, FocusLost], &[Resumed, FocusGained], dialog),
            (&HOME, &FRONT, home),
        ] {
            let mut rig = Rig::new();
            rig.view.keyboard = (asked, gone);
            assert_eq!(rig.view.keyboards_again, 0);
            rig.android(away);
            rig.settle();
            assert_eq!(rig.view.keyboards_again, 0, "{what}: asked from behind");
            // It goes with the app, and that is no choice of the person's.
            rig.view.keyboard.1 = gone.or(asked.map(|_| Instant::now()));
            rig.android(back);
            assert_eq!(
                rig.view.keyboards_again,
                usize::from(again),
                "{what}: {away:?}"
            );
            // Once: the next return goes by what was left then.
            rig.view.keyboard = (None, None);
            rig.android(&[FocusLost, FocusGained]);
            assert_eq!(
                rig.view.keyboards_again,
                usize::from(again),
                "{what}: again"
            );
        }
    }
}

#[test]
fn back_within_the_grace_rejoins_once_and_past_it_says_so() {
    for (away_ms, rejoins) in [
        (10_000, true),
        (REJOIN_GRACE_MS, true),
        (REJOIN_GRACE_MS + 1, false),
    ] {
        let mut rig = Rig::playing();
        let starts = rig.starts();
        rig.android(&HOME);
        rig.run_tasks();
        rig.left();
        rig.advance(away_ms);
        rig.android(&FRONT);
        // On the frame the return asks for, not a refresh later.
        assert_eq!(
            rig.life(),
            if rejoins {
                State::Launching
            } else {
                State::RejoinExpired
            },
            "{away_ms} ms away"
        );
        rig.settle();
        assert_eq!(rig.starts() - starts, u64::from(rejoins));
        assert_eq!(
            rig.life(),
            if rejoins {
                State::Playing
            } else {
                State::RejoinExpired
            }
        );
        assert_eq!(rig.view.awake.held(), rejoins, "the hold is taken again");
        assert!(rig.input.get());
    }
}

/// Unlocked with the notification shade over the app: on screen, and it waits for the focus.
#[test]
fn a_session_is_rejoined_only_with_the_focus() {
    let mut rig = Rig::playing();
    let starts = rig.starts();
    rig.android(&HOME);
    rig.settle();
    rig.android(&[Started, Resumed, SurfaceCreated]);
    rig.settle();
    assert_eq!(rig.starts(), starts);
    assert!(!rig.input.get());
    rig.android(&[FocusGained]);
    rig.settle();
    assert_eq!(rig.life(), State::Playing);
}

/// Away and back before the main thread got to it (a screen that rotates through a stop, a
/// double press of the power key): the stream never knew.
#[test]
fn a_stop_that_is_over_lets_nothing_go() {
    let mut rig = Rig::playing();
    let starts = rig.starts();
    rig.android(&HOME);
    rig.android(&FRONT);
    rig.settle();
    assert_eq!(rig.runtime.phase(), Some(PlaybackPhase::Playing));
    assert_eq!((rig.starts(), rig.ended()), (starts, 0));
    assert!(rig.view.awake.held() && rig.input.get());
}

/// The wait for the last leaving ends in a foreground that has its stream again.
#[test]
fn a_late_end_of_the_wait_keeps_what_the_return_took() {
    let mut rig = Rig::playing();
    rig.android(&HOME);
    rig.run_tasks();
    while rig.runtime.work() {}
    rig.android(&FRONT);
    for _ in 0..20 {
        while rig.runtime.work() {}
        rig.runtime
            .network(&[PlaybackPhase::Connecting], PlaybackPhase::Playing);
        rig.advance(250);
        rig.refresh();
    }
    assert!(rig.view.awake.held());
    assert_eq!(rig.left(), Some(Release::LeftRunning));
    assert!(
        rig.view.awake.held(),
        "the old leaving let the screen sleep"
    );
}

#[test]
fn a_launch_on_its_way_is_ended() {
    let mut rig = Rig::new();
    assert!(rig.launch());
    rig.android(&HOME);
    rig.run_tasks();
    rig.left();
    rig.assert_quiet();
    assert!(rig.runtime.player.borrow().server.session.is_none());
    rig.android(&FRONT);
    rig.settle();
    assert_ne!(rig.life(), State::Playing, "nobody asked for it again");
}

/// Play pressed after End session waits until the ended session has gone. The app is left before
/// that: nobody sees that launch, so it is dropped as one on its way is ended, and no stream starts
/// behind. `stopped`: the server had ended the session when Play was pressed, and the app had not
/// taken it in yet.
#[test]
fn a_play_that_waits_for_the_last_session_is_not_sent_from_behind() {
    for stopped in [false, true] {
        let mut rig = Rig::playing();
        let starts = rig.starts();
        rig.view.model.end_session();
        if stopped {
            rig.runtime.work();
        }
        assert!(rig.launch(), "the press waits");
        rig.android(&HOME);
        rig.settle();
        assert_eq!(rig.starts(), starts, "launched from behind ({stopped})");
        rig.assert_quiet();
        rig.android(&FRONT);
        rig.settle();
        assert_eq!(rig.starts(), starts, "nobody asked for it again");
        // The next press is a launch like any other.
        assert!(rig.launch());
        rig.settle();
        assert_eq!(rig.life(), State::Playing);
    }
}

/// Swiped away, or the activity made again: the quit waits for the detach, or closing the runtime
/// would drop it and end the session.
#[test]
fn a_quit_waits_for_the_leaving_it_follows() {
    let mut rig = Rig::playing();
    let whole = rig.foreground.before_quit().total();
    assert!(
        whole > Duration::from_millis(2_500),
        "waited for nothing: {whole:?}"
    );
    rig.android(&HOME);
    rig.android(&[Destroyed]);
    rig.run_tasks();
    let leaving = rig.leaving.borrow_mut().pop_front().unwrap();
    while rig.runtime.work() {}
    let over = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let waited = Arc::clone(&over);
    let waiting = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(80));
        waited.store(true, Ordering::SeqCst);
        leaving.wait().session
    });
    let _ = rig.foreground.before_quit();
    assert!(over.load(Ordering::SeqCst), "quit before the wait was over");
    assert_eq!(waiting.join().unwrap(), Release::LeftRunning);
    assert_eq!(rig.ended(), 0);
}

/// The leaving and the quit share one deadline: GPUI's thread, and Java's with it, waits no longer
/// for both than for a quit alone.
#[test]
fn a_quit_has_what_the_leaving_left() {
    assert_eq!(QUIT_WITHIN, QuitBudget::MOBILE.total());
    let mut rig = Rig::playing();
    rig.android(&HOME);
    rig.run_tasks();
    // The worker never gets to it.
    let leaving = rig.leaving.borrow_mut().pop_front().unwrap();
    let whole = QUIT_FLOOR + Duration::from_millis(200);
    let started = Instant::now();
    let budget = rig.foreground.before_quit_within(whole);
    let waited = started.elapsed();
    assert!(waited >= Duration::from_millis(200), "gave up at once");
    assert_eq!(budget.total(), QUIT_FLOOR, "the floor, and no more");
    assert!(!budget.storage.is_zero() && !budget.sessions.is_zero());
    rig.view.model.quit_handle().quit_within(budget);
    let waits = rig.runtime.waits.borrow().clone();
    assert!(
        waits.len() == 1 && !waits[0].is_zero() && waits[0] <= budget.sessions,
        "the worker was given {waits:?} of {budget:?}"
    );
    drop(leaving);

    for left in [0, 299, 900, 2_999, 3_000, 9_000].map(Duration::from_millis) {
        assert!(quit_budget(left).total() <= left);
    }
}

/// Destroyed right after its stop. In time, the session is left on the host; the app started again
/// does not rejoin it by itself.
#[test]
fn a_destroyed_activity_leaves_the_session_running() {
    let mut rig = Rig::playing();
    rig.android(&HOME);
    rig.destroyed(false);
    rig.settle();
    assert_eq!((rig.ended(), rig.starts()), (0, 0));
    assert!(rig.runtime.player.borrow().server.session.is_some());
}

/// KNOWN DEFECT, #304 (iOS too): leaving while a rejoin is on its way ends the session. When this
/// fails, #304 is fixed: turn it round (nothing is ended, and the next return plays), and take the
/// exception out of [`Player::ended_by_leaving`].
#[test]
fn known_304_leaving_during_a_rejoin_ends_the_session() {
    for connecting in [false, true] {
        let mut rig = Rig::playing();
        rig.android(&HOME);
        rig.settle();
        rig.android(&FRONT);
        if connecting {
            while rig.runtime.work() {}
            assert_eq!(rig.runtime.phase(), Some(PlaybackPhase::Connecting));
        }
        rig.android(&HOME);
        rig.settle();
        let ended = rig.runtime.player.borrow().server.ended_during_a_rejoin;
        assert_eq!(ended, 1, "#304 is fixed (connecting: {connecting})");
    }
}

// --- the game's input, with the real model and the real feed ------------------------------------

/// Core's input gate over the made-up player's stream, its capture policy, and what the host was sent.
struct Core {
    runtime: Rc<TestRuntime>,
    policy: RefCell<CapturePolicy>,
    held: RefCell<HeldInput>,
    releases: Cell<u64>,
    sent: Rc<RefCell<Vec<InputEvent>>>,
}

impl Core {
    /// The live session, and whether it plays. A gate that is closed has no capture.
    fn gate(&self) -> (bool, Option<Uuid>) {
        let live = self.runtime.player.borrow().live();
        let open = live.is_some_and(|(_, phase)| phase == PlaybackPhase::Playing);
        if !open {
            self.policy.borrow_mut().end_playback();
        }
        (open, live.map(|(id, _)| id))
    }
}

impl From<InputSink> for Core {
    fn from(_: InputSink) -> Self {
        unreachable!("the made-up runtime has no sink")
    }
}

impl InputTarget for Core {
    fn send(&self, event: &InputEvent) -> Result<(), String> {
        self.held.borrow_mut().observe(event);
        self.sent.borrow_mut().push(event.clone());
        Ok(())
    }

    fn capture(&self, event: CaptureEvent) -> CaptureOutcome {
        let (playing, _) = self.gate();
        let outcome = self.policy.borrow_mut().handle(event, playing);
        if outcome.release_held {
            let burst = self.held.borrow().release_burst();
            for release in burst {
                self.held.borrow_mut().forget(&release);
                self.sent.borrow_mut().push(release);
            }
            self.releases.set(self.releases.get() + 1);
        }
        outcome
    }

    fn capture_state(&self) -> CaptureState {
        self.gate();
        self.policy.borrow().state()
    }

    fn flow(&self) -> InputFlow {
        let (open, session) = self.gate();
        InputFlow {
            open,
            session,
            releases: self.releases.get(),
        }
    }

    fn with_held<R>(&self, read: impl FnOnce(&HeldInput) -> R) -> R {
        read(&self.held.borrow())
    }
}

/// A phone in a session, with a hardware keyboard.
struct Played {
    rig: Rig,
    feed: Rc<Feed<Core>>,
    sent: Rc<RefCell<Vec<InputEvent>>>,
}

impl Played {
    fn new() -> Played {
        let feed = Rc::new(Feed::<Core>::default());
        let rig = Rig::started_with(
            Server::default(),
            1_800_000_000_000,
            Rc::new(Cell::new(true)),
            Rc::clone(&feed) as Rc<dyn GameInput>,
        );
        let sent = Rc::<RefCell<Vec<InputEvent>>>::default();
        feed.install_target(Core {
            runtime: Rc::clone(&rig.runtime),
            policy: RefCell::default(),
            held: RefCell::default(),
            releases: Cell::new(0),
            sent: Rc::clone(&sent),
        });
        let mut played = Played { rig, feed, sent };
        played.play();
        played
    }

    fn play(&mut self) {
        assert!(self.rig.launch());
        self.rig.settle();
        assert_eq!(self.rig.runtime.phase(), Some(PlaybackPhase::Playing));
        assert!(self.game_gets_a_key(), "a session begins with the input");
    }

    /// Core publishes, and the view follows. No frame is drawn.
    fn publish(&mut self) {
        self.rig.runtime.publish();
        self.rig.refresh();
    }

    /// A frame is drawn: the host's `render` opens a menu that was asked for.
    fn frame(&mut self) {
        self.rig.view.model.take_hud_request();
    }

    fn away_and_back(&mut self, away: &[ActivityEvent], back: &[ActivityEvent]) {
        self.rig.android(away);
        self.rig.settle();
        self.rig.android(back);
        self.rig.settle();
    }

    fn press(&mut self, id: &str) {
        self.rig.view.model.activate(id).expect(id);
    }

    /// Whether the feed took the key.
    fn key(&self, code: i32, pressed: bool, meta: i32) -> bool {
        self.feed.raw(Raw::Key {
            device: 40,
            source: 0x101,
            code,
            scan: 0,
            pressed,
            repeat: false,
            meta,
        })
    }

    /// W, down and up: whether the game got it, which the screens then did not.
    fn game_gets_a_key(&self) -> bool {
        const KEYCODE_W: i32 = 51;
        self.sent.borrow_mut().clear();
        let taken = self.key(KEYCODE_W, true, 0);
        self.key(KEYCODE_W, false, 0);
        let w = InputEvent::Key {
            code: 17,
            pressed: true,
        };
        assert_eq!(self.sent.borrow().contains(&w), taken);
        taken
    }

    /// Control+Alt+Shift+Z. What the feed does not take GPUI gets, whose binding presses the capture
    /// button (`screens`).
    fn release_chord(&mut self) {
        for (code, meta) in [(113, 0x2000), (57, 0x2010), (59, 0x2050)] {
            self.key(code, true, meta);
        }
        if !self.key(54, true, 0x2050) {
            self.press(elements::HUD_CAPTURE);
        }
        for (code, meta) in [(54, 0x2050), (59, 0x2010), (57, 0x2000), (113, 0)] {
            self.key(code, false, meta);
        }
    }

    fn menu_is_open(&self) -> bool {
        match self.rig.view.model.screen() {
            Screen::Session(session) => session
                .hud
                .is_some_and(|hud| matches!(hud.level, Level::Bar | Level::Shelf)),
            _ => false,
        }
    }
}

/// The chord is a toggle, as on the Mac: it takes the input from the game and gives it back, and from
/// an open menu it gives it back and closes the menu.
#[test]
fn the_chord_with_the_menu_open_closes_it() {
    let mut played = Played::new();
    for _ in 0..2 {
        played.press(elements::HUD_MENU);
        played.press(&elements::hud_tab(crate::model::hud::HudTab::Stats));
        assert!(played.menu_is_open());
        played.release_chord();
        assert!(!played.menu_is_open(), "the menu stands over the game");
        assert!(played.game_gets_a_key());
        played.publish();
        assert!(played.game_gets_a_key());
        assert!(!played.menu_is_open());

        played.release_chord();
        assert!(!played.game_gets_a_key(), "released");
        assert!(!played.menu_is_open());
        played.release_chord();
        assert!(played.game_gets_a_key(), "taken back");
    }
}

/// The menu's button opens it with no summons of core's. The menu has the keyboard all the same, and
/// that is no release of the person's: the game has it again after the menu, and after a stop.
#[test]
fn a_menu_opened_by_its_button_has_the_keyboard() {
    let mut played = Played::new();
    played.press(elements::HUD_MENU);
    assert!(played.menu_is_open());
    assert!(!played.game_gets_a_key(), "typed into the game behind it");
    played.publish();
    assert!(!played.game_gets_a_key());
    played.press(elements::HUD_CLOSE);
    assert!(!played.menu_is_open());
    assert!(played.game_gets_a_key());

    played.press(elements::HUD_MENU);
    played.away_and_back(&[FocusLost], &[FocusGained]);
    assert!(played.menu_is_open());
    assert!(!played.game_gets_a_key(), "after a dialog");
    played.away_and_back(&HOME, &FRONT);
    assert!(!played.menu_is_open(), "the stop closed it");
    assert!(played.game_gets_a_key(), "after a stop");
}

/// Start held after a return: the input is the menu's from then on, and not the game's for a moment
/// before the frame that opens it. Also with the focus lost and back in between.
#[test]
fn start_held_after_a_return_has_the_input_until_the_menu_opens() {
    let mut played = Played::new();
    played.feed.raw(Raw::Device(standard(11, "pad")));
    played.away_and_back(&[FocusLost], &[FocusGained]);
    assert!(played.game_gets_a_key());
    played.feed.raw(Raw::Key {
        device: 11,
        source: 0x501,
        code: key::BUTTON_START,
        scan: 0,
        pressed: true,
        repeat: false,
        meta: 0,
    });
    let now = Instant::now();
    played.feed.poll_at(now);
    assert!(played.game_gets_a_key(), "a press is the game's");
    played.feed.poll_at(now + MENU_HOLD);
    assert!(!played.game_gets_a_key());
    played.publish();
    assert!(!played.game_gets_a_key(), "after a publish");
    played.rig.android(&[FocusLost, FocusGained]);
    assert!(!played.game_gets_a_key(), "after a dialog");
    played.publish();
    assert!(!played.game_gets_a_key());
    played.frame();
    assert!(played.menu_is_open());
    assert!(!played.game_gets_a_key());
    played.press(elements::HUD_CLOSE);
    assert!(played.game_gets_a_key());
}

/// A release ends with its session: the next one begins with the input, and keeps it over a return.
#[test]
fn a_release_is_not_the_next_sessions() {
    let mut played = Played::new();
    played.release_chord();
    assert!(!played.game_gets_a_key());
    assert!(played.rig.view.model.end_session());
    played.rig.settle();
    assert_eq!(played.rig.runtime.phase(), None);
    played.play();
    played.away_and_back(&[FocusLost], &[FocusGained]);
    assert!(played.game_gets_a_key(), "after a dialog");
    played.away_and_back(&HOME, &FRONT);
    assert!(played.game_gets_a_key(), "after a stop");
}

#[test]
fn what_repeats_waits_until_the_app_is_back() {
    use std::pin::pin;
    use std::task::Context;

    fn polled(future: std::pin::Pin<&mut impl Future<Output = ()>>) -> bool {
        future
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_ready()
    }
    let foreground = Foreground::default();
    assert!(polled(pin!(foreground.until_on_screen())));
    assert!(!polled(pin!(foreground.until_active())));
    foreground.hidden::<()>(|_| {}, |_| {});

    /// Counts its wakes.
    #[derive(Default)]
    struct Woken(std::sync::atomic::AtomicUsize);
    impl std::task::Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let woken = Arc::new(Woken::default());
    let waker = Waker::from(Arc::clone(&woken));
    let mut cx = Context::from_waker(&waker);
    let mut refresh = pin!(foreground.until_on_screen());
    let mut links = pin!(foreground.until_active());
    assert!(refresh.as_mut().poll(&mut cx).is_pending());
    assert!(links.as_mut().poll(&mut cx).is_pending());
    foreground.shown();
    assert_eq!(
        woken.0.load(Ordering::SeqCst),
        2,
        "every waiter looks again"
    );
    assert!(refresh.as_mut().poll(&mut cx).is_ready());
    assert!(
        links.as_mut().poll(&mut cx).is_pending(),
        "not in front yet"
    );
    foreground.activated(None::<&mut View>);
    assert_eq!(woken.0.load(Ordering::SeqCst), 3);
    assert!(links.as_mut().poll(&mut cx).is_ready());
}

// --- any order ----------------------------------------------------------------------------------

/// xorshift64*, seeded, so that a failure repeats.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 33) as usize % n
    }

    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())]
    }
}

/// One thing that can happen to a phone.
fn happens(rig: &mut Rig, rng: &mut Rng) -> String {
    match rng.below(26) / 2 {
        0 => {
            rig.android(&HOME);
            "home".into()
        }
        1 => {
            rig.android(&FRONT);
            "front".into()
        }
        // Whatever the order, also one Android never sends.
        2 | 3 => {
            let event = rng.pick(&[
                Started,
                Resumed,
                Paused,
                Stopped,
                FocusGained,
                FocusLost,
                SurfaceCreated,
                SurfaceLost,
                LowMemory,
            ]);
            rig.android(&[event]);
            format!("{event:?}")
        }
        4 => {
            rig.run_tasks();
            "tasks".into()
        }
        5 | 6 => {
            rig.runtime.work();
            "work".into()
        }
        7 => {
            let (from, to) = rng.pick(&[
                (PlaybackPhase::Connecting, PlaybackPhase::Playing),
                (PlaybackPhase::Playing, PlaybackPhase::Reconnecting),
                (PlaybackPhase::Reconnecting, PlaybackPhase::Playing),
            ]);
            rig.runtime.network(&[from], to);
            format!("network {from:?} to {to:?}")
        }
        8 if rng.below(4) == 0 => format!("late {}", rig.left_late()),
        8 => {
            rig.left();
            "left".into()
        }
        9 => {
            let ms = rng.pick(&[20, 400, 5_000, 60_000, REJOIN_GRACE_MS + 1]);
            rig.advance(ms);
            format!("{ms} ms")
        }
        10 => {
            rig.refresh();
            "refresh".into()
        }
        11 if rng.below(4) == 0 => {
            let late = rng.below(4) == 0;
            rig.destroyed(late);
            format!("destroyed, late {late}")
        }
        _ if !rig.foreground.is_active() => "nobody presses".into(),
        _ if rig.runtime.phase().is_none() => format!("launch {}", rig.launch()),
        _ => {
            rig.view.model.end_session();
            "end".into()
        }
    }
}

/// What happened last, printed when a test fails on it.
#[derive(Default)]
struct Past(VecDeque<String>);

impl Past {
    fn add(&mut self, what: String) {
        self.0.push_back(what);
        if self.0.len() > 60 {
            self.0.pop_front();
        }
    }
}

impl Drop for Past {
    fn drop(&mut self) {
        if std::thread::panicking() {
            crate::log_line!("before it: {:?}", self.0);
        }
    }
}

/// Pause, stop, destroy, a surface lost, a network drop, a late worker, a launch and an end, in any
/// order: no stream starts over another (`Player::start`), a session that played is never ended by
/// leaving but for the known #304 (`Player::ended_by_leaving`), nothing runs or is held off screen, and in front there is always a screen that means something.
#[test]
fn any_order_of_events_ends_in_a_defined_screen() {
    const SEED: u64 = 0x5eed_0249;
    const ROUNDS: usize = 1_000;
    let mut rng = Rng(SEED);
    let (mut rejoined, mut expired) = (0, 0);
    let mut rig = Rig::new();
    let mut past = Past::default();
    for round in 0..ROUNDS {
        for _ in 0..rng.below(24) {
            let rejoins = rig.runtime.rejoins.get();
            let what = happens(&mut rig, &mut rng);
            past.add(what);
            assert_eq!(
                rig.input.get(),
                rig.foreground.is_active(),
                "input and the focus differ"
            );
            assert!(
                rig.runtime.rejoins.get() == rejoins || rig.foreground.is_active(),
                "a rejoin asked for from behind"
            );
            // Whatever it is, it draws.
            let _ = rig.view.model.screen();
        }
        rig.android(&HOME);
        rig.settle();
        rig.assert_quiet();
        rig.advance(rng.pick(&[0, 10_000, REJOIN_GRACE_MS + 1]));
        rig.android(&FRONT);
        rig.settle();
        let (screen, life) = (rig.view.model.screen(), rig.life());
        match rig.runtime.phase() {
            Some(phase) => {
                assert_eq!(
                    (phase, life),
                    (PlaybackPhase::Playing, State::Playing),
                    "round {round}"
                );
                assert!(rig.view.awake.held() && rig.links.get() == 1);
                rejoined += 1;
            }
            None => {
                let card = matches!(&screen, Screen::Session(session) if session.failure.is_some());
                assert!(
                    card || matches!(screen, Screen::Frame(_)),
                    "neither a card nor a page (round {round}, {life:?})"
                );
                assert!(!rig.view.awake.held() && rig.links.get() == 0);
                expired += usize::from(life == State::RejoinExpired);
                // The next round has a stream more often than not, playing or on its way.
                if rng.below(4) > 0 && rig.launch() && rng.below(4) > 0 {
                    rig.settle();
                }
            }
        }
        past.add(format!("-- round {round}: {life:?}"));
    }
    assert!(
        rejoined > ROUNDS / 10 && expired > ROUNDS / 20,
        "too tame: {rejoined} in play, {expired} expired"
    );
    let known = rig.runtime.player.borrow().server.ended_during_a_rejoin;
    assert!(
        known > 0,
        "#304 is fixed: see `known_304_leaving_during_a_rejoin_ends_the_session`"
    );
}
