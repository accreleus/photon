//! One `Player` per server, driven from a dedicated thread.
//!
//! `Player::dispatch` holds `&mut Player` across blocking control-plane calls — that is the
//! design; the transport seam is synchronous. Dispatching from the GTK main thread would
//! therefore park the UI for a network round trip, so every semantic action runs on one worker
//! thread. That also gives actions a single deterministic order: the heartbeat can never
//! interleave with a launch.
//!
//! Two paths deliberately skip the worker:
//!
//! - **Input** goes straight to [`InputSink`], which shares the engine handle with the `Player`
//!   but not its lock. A mouse sample or a pad poll queueing behind an in-flight launch is
//!   exactly the multi-second stall that sink exists to prevent.
//! - **Reading state** goes to [`PlayerRuntime::snapshot`], a clone out of an `RwLock` that is
//!   only ever held for the length of that clone.
//!
//! The heartbeat lives in the worker's own `recv_timeout`, not in a GTK timer: it must keep
//! ticking during a headless verification run, and it must never contend with the main loop.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use quasar_client_core::control::{
    ApiError, Client as ControlClient, ClientConfig, CredentialTransport, HttpRequest,
    HttpResponse, HttpTransport,
};
use quasar_client_core::media_candidate::{
    CandidateConfig, CandidateRuntime, NativeSurface, SystemMeasurementClock,
};
use quasar_client_core::player::{
    CancellationToken, InputSink, MediaFailure, Player, PlayerAction, PlayerState, PresentSink,
    SessionToken,
};

use crate::config::ServerEntry;
use crate::engine;
use crate::transport::{LinuxTransport, TransportFailure};

/// Heartbeat cadence while a stream is live. A live session needs prompt lifecycle transitions.
const LIVE_HEARTBEAT: Duration = Duration::from_millis(500);
/// Heartbeat cadence while idle. A one-second poll of a server nobody is watching is just load.
const IDLE_HEARTBEAT: Duration = Duration::from_secs(2);

/// How long teardown keeps retrying the session DELETE before giving up and saying so.
const TEARDOWN_DEADLINE: Duration = Duration::from_secs(10);
/// How long a caller waits for the worker to finish shutting down before abandoning it.
///
/// The worker can be blocked inside a control-plane call that has no deadline of its own — a
/// `POST /v1/sessions` that the server holds open while it starts a container, or an engine
/// attach. Joining it unconditionally is how the process hangs forever, so the wait is bounded
/// and the thread is abandoned rather than waited on.
pub const SHUTDOWN_BUDGET: Duration = Duration::from_secs(12);
/// Pause between teardown retries.
const TEARDOWN_RETRY_INTERVAL: Duration = Duration::from_millis(250);

/// `LinuxTransport` behind an `Arc`, so the UI can read `last_failure` while the core owns the
/// seam. The newtype exists because `HttpTransport` and `Arc` are both foreign — the blanket
/// impl this would otherwise be is not ours to write.
struct SharedTransport(Arc<LinuxTransport>);

impl HttpTransport for SharedTransport {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
        self.0.execute(request)
    }
}

/// A dispatch the worker is currently inside.
///
/// `Player::dispatch` holds `&mut Player` across blocking HTTP and across the engine attach, and
/// it publishes nothing until it returns. Without this, a launch that takes thirty seconds is
/// indistinguishable from a shell that has stopped working: no state changes, no error, nothing.
/// Recording what is in flight — outside the worker, so it is readable while the worker is
/// blocked — is what turns "went blind" into a fact something can report.
#[derive(Debug, Clone)]
pub struct InFlight {
    pub label: &'static str,
    pub since: Instant,
}

impl InFlight {
    pub fn elapsed(&self) -> Duration {
        self.since.elapsed()
    }
}

/// Why a shutdown ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Teardown {
    /// The worker stopped the session and exited within its budget.
    Clean,
    /// The worker was still blocked when the budget ran out, and was abandoned. The session may
    /// still be running on the host.
    Abandoned,
    /// There was no player to shut down.
    NotRunning,
}

/// What the UI can read without waiting on the policy lock.
#[derive(Debug, Clone)]
pub struct Published {
    pub state: PlayerState,
    /// The bearer token the shell persists, exactly as the policy last reported it.
    pub token: Option<SessionToken>,
}

enum Job {
    Dispatch(Box<PlayerAction>),
    AttachSurface(NativeSurface),
    Shutdown,
}

/// A player, its worker thread, and the handles the UI reads it through.
pub struct PlayerRuntime {
    jobs: mpsc::Sender<Job>,
    published: Arc<RwLock<Published>>,
    /// Signalled after every publish. Bounded to one so a burst of heartbeats collapses into a
    /// single UI repaint instead of queueing one per tick.
    changes: async_channel::Receiver<()>,
    cancel: CancellationToken,
    /// The surface path, deliberately outside the policy lock (see [`PlayerRuntime::new`]).
    present: PresentSink,
    transport: Arc<LinuxTransport>,
    /// What the worker is currently inside, readable while it is blocked.
    in_flight: Arc<Mutex<Option<InFlight>>>,
    /// The worker signals here just before it returns, so a caller can wait for shutdown with a
    /// deadline. `JoinHandle::join` has none, which is the whole problem.
    finished: mpsc::Receiver<()>,
    worker: Option<JoinHandle<()>>,
    /// Set once shutdown has been driven, so `Drop` does not do it twice.
    stopped: bool,
}

impl PlayerRuntime {
    /// Build a player for `entry`, or report why its transport could not be constructed (an
    /// unacknowledged plain-HTTP server, an unusable saved pin, an empty trust store).
    ///
    /// Returns the runtime **and** the policy's input sink. The sink is handed out rather than
    /// kept here because it is not clonable and its consumers — the GTK event controllers and
    /// the gamepad thread — outlive any one runtime: the app parks it in a
    /// [`crate::input::SharedInput`] and swaps it there when the player is replaced.
    pub fn new(entry: &ServerEntry, device_key: String) -> Result<(Self, InputSink), String> {
        let transport = Arc::new(LinuxTransport::new(entry)?);
        let control = ControlClient::new(
            SharedTransport(Arc::clone(&transport)),
            ClientConfig::new().with_device_key(device_key),
            // Amendment 50 (ACC-128): sign-in, registration and password change go out only
            // over the `https://` address this transport resolves against; on any other address
            // they are refused locally, LAN acknowledgement or not.
            CredentialTransport::from_base_url(&entry.url),
        );
        // The engine opens the signaling socket itself, so this is the only route by which the
        // player's per-server decision — the pinned certificate, the LAN acknowledgement —
        // reaches the code that acts on it. Omitting it is not cosmetic: the rigs serve
        // self-signed certificates, so an engine left on the public roots cannot connect at all
        // and every launch dies in signaling with a certificate error (#102).
        // Trust is set once per runtime, *by construction*. Every path that can change a pin —
        // adding a server, accepting a rotated certificate, selecting a different one — goes
        // through `App::connect_to_active_server`, which builds a whole new runtime, so there is
        // no live object whose trust can go stale. `Player::update_trust` exists for an in-place
        // editor and is deliberately not called here: a second way to reach the same state is a
        // second thing that can disagree with the first.
        let trust = crate::tls::policy_for(entry)?;
        let runtime = CandidateRuntime {
            // A headless placeholder until the session page is mapped; the shell replaces it
            // with the real presentation extent before anything can be launched. With
            // `gtk4paintablesink` the *target* is a `GdkPaintable`, not a window handle — the
            // surface carries the extent, and the engine draws into the paintable it publishes.
            surface: NativeSurface::headless(1, 1),
            clock: Arc::new(SystemMeasurementClock::new()),
            config: CandidateConfig {
                trust,
                ..CandidateConfig::default()
            },
        };
        // Per-process jitter seed so clients refused together do not retry together (as FfiPlayer).
        let jitter_seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
            ^ u64::from(std::process::id());
        let player = Player::new(Box::new(control), engine::build_candidate(), runtime)
            .with_retry_jitter(jitter_seed);

        let cancel = player.cancellation();
        let input = player.input_sink();
        // Taken once, at construction: the present path shares the engine handle with the
        // `Player` but not its lock, so a surface change never waits on a control-plane call.
        let present = player.present_sink();
        let published = Arc::new(RwLock::new(Published {
            state: player.state().clone(),
            token: None,
        }));

        let (jobs, inbox) = mpsc::channel::<Job>();
        let (change_tx, changes) = async_channel::bounded::<()>(1);
        let (finished_tx, finished) = mpsc::channel::<()>();
        let in_flight: Arc<Mutex<Option<InFlight>>> = Arc::new(Mutex::new(None));
        let worker_published = Arc::clone(&published);
        let worker_in_flight = Arc::clone(&in_flight);
        let worker = std::thread::Builder::new()
            .name("photon-player".into())
            .spawn(move || {
                run_worker(player, inbox, worker_published, change_tx, worker_in_flight);
                // Sent last, and deliberately ignored if nobody is listening: the runtime may
                // already have given up on this thread and moved on.
                let _ = finished_tx.send(());
            })
            .map_err(|error| format!("could not start the player thread: {error}"))?;

        Ok((
            PlayerRuntime {
                jobs,
                published,
                changes,
                cancel,
                present,
                transport,
                in_flight,
                finished,
                worker: Some(worker),
                stopped: false,
            },
            input,
        ))
    }

    /// Queue one semantic action. Returns immediately; the resulting snapshot arrives through
    /// [`PlayerRuntime::changes`].
    pub fn dispatch(&self, action: PlayerAction) {
        if self.jobs.send(Job::Dispatch(Box::new(action))).is_err() {
            eprintln!("photon: the player thread is gone; action dropped");
        }
    }

    /// Point the engine at the presentation extent the session view actually occupies.
    pub fn attach_surface(&self, surface: NativeSurface) {
        let _ = self.jobs.send(Job::AttachSurface(surface));
    }

    /// The last published snapshot. Never waits on a control-plane call.
    pub fn snapshot(&self) -> Published {
        self.published
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Awaited by the UI: yields once per publish.
    pub fn changes(&self) -> async_channel::Receiver<()> {
        self.changes.clone()
    }

    /// Cancel a launch that is still in flight. Safe to call while the worker is blocked inside
    /// that very launch — which is the point; a queued `Cancel` could not reach it.
    pub fn cancel_in_flight_launch(&self) {
        self.cancel.cancel();
    }

    /// The most recent transport-level failure, so the add-server and sign-in screens can tell a
    /// refused certificate from a server that is simply not answering.
    pub fn last_transport_failure(&self) -> Option<TransportFailure> {
        self.transport.last_failure()
    }
}

impl PlayerRuntime {
    /// Stop the session and wait — but only for [`SHUTDOWN_BUDGET`] — for the worker to finish.
    ///
    /// The cancellation token is tripped **first**, because the worker may be blocked inside a
    /// launch that the server is still holding open. That is the one mechanism that reaches a
    /// call already in flight: policy checks the token when the call returns and abandons the
    /// result, tearing down anything the server created rather than leaking it.
    ///
    /// Then it waits on a completion signal rather than `JoinHandle::join`, because `join` has no
    /// deadline. A worker stuck inside a control-plane call with no timeout of its own would hang
    /// the caller forever — which is exactly how a verification run turns into a process that
    /// never exits and reports nothing.
    pub fn shutdown(&mut self, budget: Duration) -> Teardown {
        if self.stopped {
            return Teardown::NotRunning;
        }
        self.stopped = true;

        self.cancel.cancel();
        if self.jobs.send(Job::Shutdown).is_err() {
            return Teardown::NotRunning;
        }
        match self.finished.recv_timeout(budget) {
            Ok(()) => {
                // The thread has signalled; the join is now known to be immediate.
                if let Some(worker) = self.worker.take() {
                    let _ = worker.join();
                }
                Teardown::Clean
            }
            Err(_) => {
                // Abandon it. `worker` is left in place and never joined: the thread keeps
                // running until the process ends, which is the least-bad outcome — the
                // alternative is a caller that never returns.
                let blocked = self
                    .in_flight()
                    .map(|call| format!("{} for {:.1}s", call.label, call.elapsed().as_secs_f64()))
                    .unwrap_or_else(|| "an unknown call".to_owned());
                eprintln!(
                    "photon: the player thread is still blocked in {blocked} after {}s and has \
                     been abandoned; the session may still be running on the host",
                    budget.as_secs()
                );
                Teardown::Abandoned
            }
        }
    }

    /// Tell the engine its presentation surface changed shape (#117).
    ///
    /// Distinct from `attach_surface`, and the difference is the point: attaching invalidates the
    /// candidate's configuration and only takes effect on the *next* attach, so using it for a
    /// resize forced the shell to refuse to send one while a stream was live — which meant a
    /// fullscreen toggle mid-session did nothing at all. This goes straight to the engine, outside
    /// the policy lock, and is advisory: the candidate drops it when no session is attached rather
    /// than reporting a failure the policy would surface as a visible problem.
    pub fn reconfigure_surface(
        &self,
        width_px: u32,
        height_px: u32,
        generation: u64,
    ) -> Result<(), MediaFailure> {
        self.present
            .reconfigure_surface(width_px, height_px, generation)
    }

    /// What the worker is currently inside, if anything. Readable while it is blocked.
    pub fn in_flight(&self) -> Option<InFlight> {
        self.in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for PlayerRuntime {
    fn drop(&mut self) {
        // Bounded, for the reason in `shutdown`. An unbounded join here is how closing a window
        // during a launch hangs the whole application.
        self.shutdown(SHUTDOWN_BUDGET);
    }
}

/// The worker loop: apply queued actions, and when nothing is queued, heartbeat.
fn run_worker(
    mut player: Player,
    inbox: mpsc::Receiver<Job>,
    published: Arc<RwLock<Published>>,
    changes: async_channel::Sender<()>,
    in_flight: Arc<Mutex<Option<InFlight>>>,
) {
    // Record what is about to be dispatched, run it, and clear the record. The window between
    // those two writes is exactly the window in which the shell publishes nothing, so it is the
    // window something has to be able to name. (A plain comment, not a doc comment: doc comments
    // on a macro inside a function body trip `unused_doc_comments`.)
    macro_rules! dispatch {
        ($label:expr, $action:expr) => {{
            *in_flight.lock().unwrap_or_else(PoisonError::into_inner) = Some(InFlight {
                label: $label,
                since: Instant::now(),
            });
            let state = player.dispatch($action);
            *in_flight.lock().unwrap_or_else(PoisonError::into_inner) = None;
            state
        }};
    }

    let started = Instant::now();
    let publish = |player: &Player, state: PlayerState| {
        let token = player.session_token();
        {
            let mut slot = published.write().unwrap_or_else(PoisonError::into_inner);
            slot.state = state;
            slot.token = token;
        }
        // Bounded to one: a full channel means the UI has not consumed the previous signal yet
        // and will read the newest snapshot when it does. Dropping the extra signal is the
        // coalescing, not a lost update.
        let _ = changes.try_send(());
    };

    loop {
        let interval = if player
            .state()
            .session
            .as_ref()
            .is_some_and(|session| session.phase.is_live())
        {
            LIVE_HEARTBEAT
        } else {
            IDLE_HEARTBEAT
        };

        match inbox.recv_timeout(interval) {
            Ok(Job::Dispatch(action)) => {
                let label = label_for(&action);
                let state = dispatch!(label, *action);
                publish(&player, state);
            }
            Ok(Job::AttachSurface(surface)) => {
                player.attach_surface(surface);
            }
            Ok(Job::Shutdown) => {
                teardown(&mut player, &publish, &in_flight);
                return;
            }
            Err(RecvTimeoutError::Timeout) => {
                let state = dispatch!(
                    "the runtime heartbeat",
                    PlayerAction::Synchronize {
                        now_monotonic_ms: monotonic_ms(started),
                        now_unix_ms: unix_ms(),
                    }
                );
                publish(&player, state);
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Stop the session and keep asking until the server has actually let go of it.
///
/// One `Stop` is not enough, and the reason is in the core: `Player::finish_stop` calls
/// `ControlPlane::stop` (the session DELETE) and, **if that call fails**, records the failure and
/// returns with the phase still `Stopping` and its cleanup still pending. Nothing retries it on
/// its own — the retry lever is another `Stop` dispatch, which finds `stop_sent` still false and
/// re-issues the DELETE. A shell that dispatched once and exited would leak a session on the
/// first transient network error, on a rig other people are sharing.
///
/// So this loops until the phase is terminal (`Stopped`/`Failed`/`TakenOver`) or the session is
/// gone. `Stopped` is only reachable *after* the DELETE returned `Ok`, which is what makes the
/// phase a sound proxy for "the server has released it".
///
/// Bounded, because a shell that will not exit is its own bug: after [`TEARDOWN_DEADLINE`] it
/// gives up loudly, so an orphaned session is reported rather than silently accepted.
fn teardown(
    player: &mut Player,
    publish: &impl Fn(&Player, PlayerState),
    in_flight: &Arc<Mutex<Option<InFlight>>>,
) {
    let started = Instant::now();
    loop {
        *in_flight.lock().unwrap_or_else(PoisonError::into_inner) = Some(InFlight {
            label: "tearing the session down",
            since: Instant::now(),
        });
        let state = player.dispatch(PlayerAction::Stop);
        *in_flight.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let settled = match state.session.as_ref() {
            None => true,
            Some(session) => session.phase.is_terminal(),
        };
        publish(player, state);
        if settled {
            return;
        }
        if started.elapsed() >= TEARDOWN_DEADLINE {
            eprintln!(
                "photon: the session could not be torn down within {}s and may still be running \
                 on the host — check the server's session list",
                TEARDOWN_DEADLINE.as_secs()
            );
            return;
        }
        // The failure that makes a retry worth anything is transient, so give the network a
        // moment rather than spending the whole budget in a tight loop.
        std::thread::sleep(TEARDOWN_RETRY_INTERVAL);
    }
}

/// A human-readable name for an action, for the in-flight record. Deliberately coarse: this is
/// read by a person diagnosing a stall, not by anything that branches on it.
fn label_for(action: &PlayerAction) -> &'static str {
    match action {
        PlayerAction::SignIn { .. } => "signing in",
        PlayerAction::RestoreSession { .. } => "restoring a saved sign-in",
        PlayerAction::SignOut => "signing out",
        PlayerAction::ReportCapabilities(_) => "posting the device capability report",
        PlayerAction::UseCachedCapabilities(_) => "applying the cached device capability report",
        PlayerAction::LoadLibrary { .. } => "loading the library",
        PlayerAction::LoadHighlights { .. } => "loading the featured apps",
        PlayerAction::SetFavourite { .. } => "updating a favourite",
        PlayerAction::LoadProfiles => "loading stream profiles",
        PlayerAction::LoadAppProfiles { .. } => "loading an app's stream profiles",
        PlayerAction::DiscoverSessions => "listing resumable sessions",
        PlayerAction::ReattachTo(_) => "reattaching to a session",
        PlayerAction::Launch { .. } => "launching a session",
        PlayerAction::LaunchWithCodec { .. } => "launching a session with a chosen codec",
        PlayerAction::LaunchManual { .. } => "launching a session with manual settings",
        PlayerAction::SwapApp { .. } => "swapping the running app",
        PlayerAction::SetMicrophone { .. } => "changing the microphone",
        PlayerAction::SetAudioOutput { .. } => "changing the audio output",
        PlayerAction::HoldStreamAudio { .. } => "holding the stream's sound",
        PlayerAction::Synchronize { .. } => "the runtime heartbeat",
        PlayerAction::ReportHealth { .. } => "reporting stream health",
        PlayerAction::ObserveRoundTrip { .. } => "recording a round trip",
        PlayerAction::FocusLost => "releasing held input",
        PlayerAction::DismissProblem => "dismissing a problem",
        PlayerAction::BuildDiagnostics => "building a diagnostics bundle",
        PlayerAction::Cancel => "cancelling",
        PlayerAction::Stop => "stopping the session",
        PlayerAction::Detach => "leaving the session running",
        PlayerAction::Account(_) => "an account request",
    }
}

/// Monotonic milliseconds since the runtime started. Policy needs a clock that cannot jump
/// backwards for its reattach backoff.
fn monotonic_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Wall-clock UNIX milliseconds, which is what the token's `expires_at` is compared against.
pub fn unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}
