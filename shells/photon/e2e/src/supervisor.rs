//! The supervisor: owns everything the run starts (the fake control plane offline, the app, the
//! worker) and cleans up after all of it, whatever the worker does. The split is the harness's
//! (`harness/src/supervisor.rs`): the worker drives and may die; the supervisor drives nothing and
//! always ends the session.
//!
//! | the worker ends by | the session is ended by |
//! |---|---|
//! | finishing its plan (a `stop` scenario) | the worker; the supervisor confirms it is over |
//! | an assertion failing, an error | the supervisor |
//! | a panic, a fatal signal, being killed | the supervisor |
//! | hanging past the plan's budget | the supervisor, after killing it |
//! | `SIGINT` / `SIGTERM` to the runner | the supervisor, after stopping the worker |
//!
//! Ending a session: first through the app's pilot (`act end_session`, as the person would), and
//! if the app cannot (it died, its pilot is gone, the session is not the one on screen) or the
//! server still says it is live, `DELETE /v1/sessions/{id}` with the run's credentials. Which way
//! it went is recorded in the manifest (`cleanup`). Then the app is quit: the pilot's `quit`, then
//! `SIGTERM`, then `SIGKILL`.
//!
//! Children run in their own process groups, so a Ctrl-C in the terminal reaches only the
//! supervisor, which turns it into this orderly shutdown. A `SIGKILL` to the supervisor itself
//! leaves the app running (nothing can run then); the session's server-side reaper is the backstop.

use std::collections::BTreeMap;
use std::fs;
use std::os::fd::AsFd as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::builds;
use crate::bundle;
use crate::creds::Creds;
use crate::http::Api;
use crate::pilot::Pilot;
use crate::plan::{self, Mode, Plan};
use crate::timings;
use crate::{now_ms, private_dir, repo_root, write_json};

macro_rules! say {
    ($($arg:tt)*) => {{
        #[allow(clippy::print_stderr)]
        {
            eprintln!(
                "photon-e2e: {}",
                crate::scrub::redact_known(&format!($($arg)*))
            );
        }
    }};
}

/// What `photon-e2e run` was asked.
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub plan: PathBuf,
    pub app: Option<PathBuf>,
    pub out: Option<PathBuf>,
    pub mode: Option<Mode>,
    /// quasar's `scripts/validate/stream/bundle.mjs`, run on the bundle after the in-tree check
    /// (`--quasar-validator`, or `PHOTON_E2E_QUASAR_VALIDATOR`).
    pub quasar_validator: Option<PathBuf>,
}

/// How the worker ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerEnd {
    Exited(i32),
    Signalled(i32),
    TimedOut,
    /// The runner was asked to stop (`SIGINT`/`SIGTERM`); the worker was stopped.
    Interrupted(i32),
}

impl std::fmt::Display for WorkerEnd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WorkerEnd::Exited(0) => write!(f, "finished"),
            WorkerEnd::Exited(code) => write!(f, "exited with status {code}"),
            WorkerEnd::Signalled(signal) => write!(f, "was killed by signal {signal}"),
            WorkerEnd::TimedOut => write!(f, "outran the plan's budget and was killed"),
            WorkerEnd::Interrupted(signal) => {
                write!(f, "was stopped: the runner got signal {signal}")
            }
        }
    }
}

/// The signal the runner got, 0 for none.
static SIGNAL: AtomicI32 = AtomicI32::new(0);

extern "C" fn on_signal(signal: libc::c_int) {
    SIGNAL.store(signal, Ordering::SeqCst);
}

/// `SIGINT`, `SIGTERM` and `SIGHUP` (the terminal went away) set a flag the supervisor reads;
/// they no longer end the process.
pub fn catch_signals() {
    // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
    let handler: extern "C" fn(libc::c_int) = on_signal;
    unsafe {
        libc::signal(libc::SIGINT, handler as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handler as libc::sighandler_t);
        libc::signal(libc::SIGHUP, handler as libc::sighandler_t);
    }
}

pub fn signal_received() -> i32 {
    SIGNAL.load(Ordering::SeqCst)
}

fn kill(pid: u32, signal: libc::c_int) {
    // SAFETY: plain kill(2) on a child we spawned.
    unsafe {
        libc::kill(pid as libc::pid_t, signal);
    }
}

/// Wait for `child` until it ends, `budget` passes (it is killed), or the runner gets a signal
/// (it is sent `SIGTERM`, then `SIGKILL` after 5 s).
pub fn wait_worker(child: Child, budget: Duration) -> WorkerEnd {
    use std::os::unix::process::ExitStatusExt as _;
    let pid = child.id();
    let (sender, receiver) = mpsc::channel();
    let mut child = child;
    std::thread::spawn(move || {
        let _ = sender.send(child.wait());
    });
    let ended = |status: std::io::Result<std::process::ExitStatus>| match status {
        Ok(status) => match (status.code(), status.signal()) {
            (Some(code), _) => WorkerEnd::Exited(code),
            (None, Some(signal)) => WorkerEnd::Signalled(signal),
            _ => WorkerEnd::Exited(-1),
        },
        Err(_) => WorkerEnd::Exited(-1),
    };
    let deadline = Instant::now() + budget;
    loop {
        // A short turn so a signal is noticed promptly; the wait itself is the thread's.
        match receiver.recv_timeout(Duration::from_millis(200)) {
            Ok(status) => return ended(status),
            Err(mpsc::RecvTimeoutError::Disconnected) => return WorkerEnd::Exited(-1),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        let signal = signal_received();
        let overdue = Instant::now() >= deadline;
        if signal != 0 || overdue {
            kill(pid, libc::SIGTERM);
            let grace = receiver.recv_timeout(Duration::from_secs(5));
            if grace.is_err() {
                kill(pid, libc::SIGKILL);
                let _ = receiver.recv_timeout(Duration::from_secs(5));
            }
            return if signal != 0 {
                WorkerEnd::Interrupted(signal)
            } else {
                WorkerEnd::TimedOut
            };
        }
    }
}

/// The session ids the worker recorded.
pub fn recorded_sessions(file: &Path) -> Vec<String> {
    fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| uuid::Uuid::parse_str(line).is_ok())
        .map(str::to_owned)
        .collect()
}

/// The sessions to end: those the worker recorded, and the one the app's pilot says it has (a
/// session the worker never saw, if it died between the launch and its first event).
pub fn sessions_to_end(session_file: &Path, socket: Option<&Path>) -> Vec<String> {
    let mut sessions = recorded_sessions(session_file);
    let on_screen = socket
        .and_then(|socket| Pilot::connect(socket, Duration::from_secs(2)).ok())
        .and_then(|mut pilot| pilot.state().ok())
        .and_then(|state| state["session_id"].as_str().map(str::to_owned));
    if let Some(id) = on_screen.filter(|id| uuid::Uuid::parse_str(id).is_ok()) {
        if !sessions.contains(&id) {
            sessions.push(id);
        }
    }
    sessions
}

/// What the run started and must stop, whatever happens: ends every session and quits the app
/// once, from [`Cleanup::run`] on the normal path or from `Drop` when the supervisor unwinds from a
/// panic.
pub struct Cleanup {
    pub app: Option<Child>,
    pub socket: PathBuf,
    pub session_file: PathBuf,
    pub api: Option<Api>,
    report: Option<Value>,
}

impl Cleanup {
    pub fn new(app: Child, socket: PathBuf, session_file: PathBuf, api: Option<Api>) -> Cleanup {
        Cleanup {
            app: Some(app),
            socket,
            session_file,
            api,
            report: None,
        }
    }

    /// End every session (signing in again first when the run holds an e-mail and password: the
    /// token minted at the start may have expired), then quit the app. Runs once; the report
    /// says which way each session was ended and how the app went.
    pub fn run(&mut self) -> Value {
        if let Some(report) = &self.report {
            return report.clone();
        }
        let relogin = match self.api.as_ref().map(Api::refresh) {
            Some(Ok(true)) => json!("signed in again"),
            Some(Ok(false)) | None => json!(null),
            Some(Err(error)) => json!(format!("could not sign in again: {error}")),
        };
        let alive = self
            .app
            .as_mut()
            .is_some_and(|app| matches!(app.try_wait(), Ok(None)));
        let socket = alive.then_some(self.socket.as_path());
        let sessions = sessions_to_end(&self.session_file, socket);
        let records = end_sessions(&sessions, socket, self.api.as_ref());
        for record in &records {
            say!(
                "session {}: {}",
                record["session_id"].as_str().unwrap_or("?"),
                record["path"].as_str().unwrap_or("?")
            );
        }
        let quit = match self.app.as_mut() {
            Some(app) => quit_app(app, &self.socket),
            None => "not started",
        };
        say!("app: {quit}");
        let report = json!({"sessions": records, "app": quit, "relogin": relogin});
        self.report = Some(report.clone());
        report
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if self.report.is_none() {
            say!("cleaning up after an unexpected exit");
            let _ = self.run();
        }
    }
}

/// Remove staging directories a runner that died left beside `parent`'s bundles: unscrubbed, they
/// must not linger. Only those whose runner (the pid in the name) is gone.
pub fn remove_stale_stages(parent: &Path) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(pid) = name
            .strip_prefix('.')
            .and_then(|rest| rest.rsplit_once(".staging-"))
            .and_then(|(_, pid)| pid.parse::<libc::pid_t>().ok())
        else {
            continue;
        };
        // SAFETY: kill(2) with signal 0 only asks whether the process exists.
        let gone = unsafe { libc::kill(pid, 0) } != 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        if gone && entry.path().is_dir() {
            say!("removing a dead run's staging directory {name}");
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn live(state: Option<&str>) -> bool {
    !matches!(
        state,
        None | Some("stopping" | "stopped" | "failed" | "rejected")
    )
}

/// End one session through the app: it must be the session on screen.
fn end_through_pilot(socket: &Path, session: &str) -> Result<(), String> {
    let mut pilot = Pilot::connect(socket, Duration::from_secs(2))?;
    let state = pilot.state().map_err(|error| error.to_string())?;
    if state["session_id"].as_str() != Some(session) {
        return Err("not the session on screen".into());
    }
    if state["screen"]["kind"] != json!("session") {
        return Err("no session screen".into());
    }
    pilot
        .request(
            json!({"cmd": "act", "kind": "end_session"}),
            Duration::from_secs(15),
        )
        .map_err(|error| error.to_string())?;
    pilot
        .wait_for(json!({"screen": "library"}), Duration::from_secs(20))
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// End every session in `sessions` that is still live: through the pilot at `socket` when there
/// is one, else (or when the server still says live) with `DELETE /v1/sessions/{id}`. One record
/// per session: `{"session_id", "path", "server_state"}`, `path` being `already_ended`, `pilot`,
/// `api` or `unconfirmed`.
pub fn end_sessions(sessions: &[String], socket: Option<&Path>, api: Option<&Api>) -> Vec<Value> {
    let mut records = Vec::new();
    for session in sessions {
        let state_now = |api: Option<&Api>| api.map(|api| api.session_state(session));
        let before = state_now(api);
        if let Some(Ok(state)) = &before {
            if !live(state.as_deref()) {
                records.push(
                    json!({"session_id": session, "path": "already_ended", "server_state": state}),
                );
                continue;
            }
        }
        let mut path = "unconfirmed";
        let mut notes = Vec::new();
        if let Some(socket) = socket {
            match end_through_pilot(socket, session) {
                Ok(()) => path = "pilot",
                Err(error) => notes.push(format!("pilot: {error}")),
            }
        }
        let after = state_now(api);
        let still_live = match &after {
            Some(Ok(state)) => live(state.as_deref()),
            Some(Err(_)) | None => path != "pilot",
        };
        if still_live {
            match api.map(|api| api.delete_session(session)) {
                Some(Ok(status)) if (200..300).contains(&status) || status == 404 => {
                    path = "api";
                }
                Some(Ok(status)) => notes.push(format!("DELETE answered {status}")),
                Some(Err(error)) => notes.push(format!("DELETE: {error}")),
                None => notes.push("no credentials for DELETE".into()),
            }
        }
        let server_state = state_now(api).and_then(Result::ok).flatten();
        if path == "api" && live(server_state.as_deref()) {
            path = "unconfirmed";
        }
        records.push(json!({
            "session_id": session,
            "path": path,
            "server_state": server_state,
            "notes": notes,
        }));
    }
    records
}

/// Quit the app: the pilot's `quit` (as Cmd-Q), then `SIGTERM`, then `SIGKILL`. Returns how.
pub fn quit_app(app: &mut Child, socket: &Path) -> &'static str {
    if let Ok(Some(_)) = app.try_wait() {
        return "had already exited";
    }
    if let Ok(mut pilot) = Pilot::connect(socket, Duration::from_secs(2)) {
        let _ = pilot.request(json!({"cmd": "quit"}), Duration::from_secs(5));
        if wait_exit(app, Duration::from_secs(10)) {
            return "pilot quit";
        }
    }
    kill(app.id(), libc::SIGTERM);
    if wait_exit(app, Duration::from_secs(5)) {
        return "SIGTERM";
    }
    let _ = app.kill();
    let _ = app.wait();
    "SIGKILL"
}

fn wait_exit(child: &mut Child, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The features the app is built with for a mode.
fn features_for(mode: Mode) -> &'static str {
    match mode {
        Mode::Offline => "automation,fake-engine",
        Mode::Lab => "automation",
    }
}

/// Start the app with an empty home folder of the run's own, so it neither reads nor changes what the
/// person at this Mac has: a debug build starts only when told whose data to use
/// (`platform/whose_data.rs` in the app). The app's own time limit is the last resort, for a run whose
/// supervisor was killed: past the worker's `budget`, with time to end the sessions and quit.
fn use_no_ones_data(app: &mut Command, home: &Path, budget: Duration) {
    // The app takes no more than a day.
    let limit = (budget + Duration::from_secs(180)).min(Duration::from_secs(24 * 60 * 60));
    app.env("HOME", home)
        .env("PHOTON_DATA", home)
        .env("PHOTON_TIME_LIMIT_S", limit.as_secs().to_string());
}

/// Build Photon.app for `mode` with `scripts/build/photon-macos-app.sh` into
/// `build/photon-e2e-app/<mode>`, and return the bundle.
fn build_app(repo: &Path, mode: Mode) -> Result<PathBuf, String> {
    let dir = repo.join("build/photon-e2e-app").join(mode.name());
    say!(
        "building Photon.app ({}) into {}",
        features_for(mode),
        dir.display()
    );
    let status = Command::new("bash")
        .arg(repo.join("scripts/build/photon-macos-app.sh"))
        .args(["--features", features_for(mode)])
        .env("BUILD_DIR", &dir)
        .stdout(Stdio::from(
            std::io::stderr()
                .as_fd()
                .try_clone_to_owned()
                .map_err(|error| error.to_string())?,
        ))
        .status()
        .map_err(|error| format!("could not run the build script: {error}"))?;
    if !status.success() {
        return Err(format!("the build script failed ({status})"));
    }
    Ok(dir.join("Photon.app"))
}

/// The run's end line and exit code.
pub struct Outcome {
    pub code: i32,
    pub bundle: Option<PathBuf>,
}

/// `photon-e2e run`.
pub fn run(options: Options) -> Outcome {
    let usage = |what: String| {
        say!("{what}");
        Outcome {
            code: 2,
            bundle: None,
        }
    };
    let text = match fs::read_to_string(&options.plan) {
        Ok(text) => text,
        Err(error) => return usage(format!("cannot read the plan: {error}")),
    };
    let plan = match plan::parse(&text) {
        Ok(plan) => plan,
        Err(error) => return usage(format!("not a plan: {error}")),
    };
    let mode = match (options.mode, plan.mode) {
        (Some(asked), Some(planned)) if asked != planned => {
            return usage(format!(
                "plan {} is a {} plan; it cannot run --{}",
                plan.name,
                planned.name(),
                asked.name()
            ))
        }
        (Some(mode), _) | (None, Some(mode)) => mode,
        (None, None) => Mode::Offline,
    };
    let repo = repo_root();
    let out = options.out.clone().unwrap_or_else(|| {
        repo.join("build/photon-e2e").join(format!(
            "{}-{}",
            plan.name,
            chrono::Utc::now().format("%Y%m%dT%H%M%SZ")
        ))
    });
    if out.exists() {
        return usage(format!(
            "{} exists; a bundle is never written over",
            out.display()
        ));
    }

    // The control plane, and who signs in.
    let mut fake = None;
    let creds = match mode {
        // A `catalogue-perf` plan's library is fake-quasar's generated catalogue of that size.
        Mode::Offline => match fake_quasar::FakeQuasar::start(fake_quasar::Options {
            catalogue: plan
                .catalogue()
                .map(|(apps, seed)| fake_quasar::CatalogueSpec {
                    apps,
                    seed,
                    real: false,
                }),
            ..fake_quasar::Options::default()
        }) {
            Ok(started) => {
                let creds = Creds {
                    api: started.api().to_owned(),
                    tls_sha256: Some(started.tls_sha256().to_owned()),
                    token: Some(started.token().to_owned()),
                    email: Some(fake_quasar::EMAIL.to_owned()),
                    password: Some(fake_quasar::PASSWORD.to_owned()),
                };
                fake = Some(started);
                creds
            }
            Err(error) => return usage(format!("fake-quasar did not start: {error}")),
        },
        Mode::Lab => match Creds::from_env() {
            Ok(creds) => creds,
            Err(error) => return usage(error),
        },
    };
    let api = match Api::new(&creds.api, creds.tls_sha256.as_deref()) {
        Ok(api) => api,
        Err(error) => return usage(format!("the control plane's TLS: {error}")),
    };
    let mut creds = creds;
    if creds.token.is_none() {
        // Lab e-mail and password: the runner's own sign-in, for its DELETE and the verdict. The
        // app signs in through its form.
        let (Some(email), Some(password)) = (&creds.email, &creds.password) else {
            return usage("no token and no e-mail and password".into());
        };
        match api.login(email, password) {
            Ok(token) => creds.token = Some(token),
            Err(error) => return usage(format!("the runner's own sign-in failed: {error}")),
        }
    }
    let api = api.with_token(creds.token.clone().unwrap_or_default());
    let api = match (&creds.email, &creds.password) {
        (Some(email), Some(password)) => api.with_login(email.clone(), password.clone()),
        _ => api,
    };
    crate::scrub::set_known(creds.known_secrets(mode == Mode::Lab));
    // Lab e-mail and password sign in through the form; a token (or the fake's) through the dev
    // sign-in, which takes a token and nothing else.
    let lab_token = std::env::var(crate::creds::TOKEN).is_ok_and(|token| !token.is_empty());
    let via = plan.sign_in_via().map(str::to_owned).unwrap_or_else(|| {
        if mode == Mode::Lab && !lab_token {
            "form".into()
        } else {
            "dev".into()
        }
    });
    if mode == Mode::Lab && via == "dev" && !lab_token {
        return usage(
            "a dev sign-in needs PHOTON_E2E_TOKEN; with an e-mail and password, sign in via form"
                .into(),
        );
    }

    // The app.
    let built_with = options.app.is_none().then(|| features_for(mode));
    let app = match &options.app {
        Some(app) => app.clone(),
        None => match build_app(&repo, mode) {
            Ok(app) => app,
            Err(error) => {
                say!("{error}");
                return Outcome {
                    code: 2,
                    bundle: None,
                };
            }
        },
    };
    let executable = builds::executable(&app);
    if !executable.is_file() {
        return usage(format!("no app at {}", executable.display()));
    }

    let private = match private_dir("photon-e2e") {
        Ok(dir) => dir,
        Err(error) => return usage(format!("no private directory: {error}")),
    };
    let socket = private.join("pilot.sock");
    let session_file = private.join("sessions");
    let parent = out.parent().map(Path::to_path_buf).unwrap_or_default();
    let stage = parent.join(format!(
        ".{}.staging-{}",
        out.file_name().and_then(|n| n.to_str()).unwrap_or("bundle"),
        std::process::id()
    ));
    remove_stale_stages(&parent);
    if let Err(error) = fs::create_dir_all(&stage) {
        return usage(format!("cannot create {}: {error}", stage.display()));
    }
    // A plan that resumes a session at cold start (`continue-playing`, U9): the fake holds one
    // the account left running before the app starts, so the app finds it at sign-in.
    if let (Some(fake), true) = (&fake, plan.seeds_live_session()) {
        if let Some(app) = fake
            .app_ids()
            .first()
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
        {
            let id = fake.add_live_session(app, Duration::from_secs(24 * 60), false);
            say!("a session left running at cold start: {id}");
        }
    }
    // Every bound is known before anything is started.
    let budget = Duration::from_secs_f64(plan.budget_s() + 120.0);
    let home = private.join("home");
    if let Err(error) = fs::create_dir(&home) {
        return usage(format!("no home folder for the app: {error}"));
    }
    catch_signals();
    let started_at_ms = now_ms();

    // The run's preferences, seeded (U11): Launch in full screen off, so every scenario plays
    // windowed unless it turns it on (`macos` does, and back off), and a window frame as a last
    // run would have kept it, which `macos` checks the window opened at.
    let preferences = private.join("preferences.json");
    if let Err(error) = fs::write(&preferences, crate::worker::macos::seeded_preferences()) {
        say!("the run's preferences could not be seeded: {error}");
    }
    // The app's artwork cache: the run's own unless `PHOTON_E2E_ART_CACHE_DIR` names a lasting one.
    let art_cache = std::env::var_os("PHOTON_E2E_ART_CACHE_DIR")
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| private.join("artwork"), std::path::PathBuf::from);
    // Start the app, in its own process group, logging into the bundle.
    let log = fs::File::create(stage.join("app.log"));
    let mut command = Command::new(&executable);
    use_no_ones_data(&mut command, &home, budget);
    command
        .arg("--automation")
        .arg(&socket)
        .env_remove("PHOTON_DEV_API")
        .env_remove("PHOTON_DEV_TOKEN")
        .env_remove("PHOTON_DEV_TLS_SHA256")
        .env_remove("PHOTON_DEV_APP_ID")
        // A cache of the run's own, removed with the private directory: the first library visit
        // fetches every image (a miss), whatever earlier runs left in the app's real cache.
        // `PHOTON_E2E_ART_CACHE_DIR` names a lasting one instead, so a second run measures disk
        // hits.
        .env("PHOTON_ART_CACHE_DIR", &art_cache)
        // This Mac's preferences (Account > Appearance's theme, the A/B swap) in a file of the
        // run's own, removed with the private directory: every run starts from the defaults
        // (Dark) and never changes the person's own file.
        .env("PHOTON_PREFERENCES_FILE", &preferences)
        // Nothing captured unless the plan asks (`launch-hold`'s `capture_stream_mb`).
        .env_remove("PHOTON_VIDEO_DUMP_DIR")
        .env_remove("PHOTON_VIDEO_DUMP_MB")
        .process_group(0)
        .stdin(Stdio::null());
    if let Some(mb) = plan.stream_capture_mb() {
        // The host's H.265 elementary stream, per session, into the bundle (#370).
        command
            .env("PHOTON_VIDEO_DUMP_DIR", stage.join("stream-capture"))
            .env("PHOTON_VIDEO_DUMP_MB", mb.to_string());
    }
    Creds::remove_from(&mut command);
    if let Ok(log) = &log {
        if let (Ok(out), Ok(err)) = (log.try_clone(), log.try_clone()) {
            command.stdout(out).stderr(err);
        }
    }
    if via == "dev" {
        command
            .env("PHOTON_DEV_API", &creds.api)
            .env("PHOTON_DEV_TOKEN", creds.token.as_deref().unwrap_or(""));
        if let Some(pin) = &creds.tls_sha256 {
            command.env("PHOTON_DEV_TLS_SHA256", pin);
        }
    }
    say!(
        "plan {} ({} scenarios, {}, sign-in {via}); app {}",
        plan.name,
        plan.entries.len(),
        mode.name(),
        executable.display()
    );
    let (app_pid, mut cleanup) = match command.spawn() {
        Ok(child) => (
            child.id(),
            Cleanup::new(
                child,
                socket.clone(),
                session_file.clone(),
                Some(api.clone()),
            ),
        ),
        Err(error) => {
            let _ = fs::remove_dir_all(&stage);
            return usage(format!("the app did not start: {error}"));
        }
    };

    // The worker: this binary again, in its own process group.
    let plan_path = fs::canonicalize(&options.plan).unwrap_or(options.plan.clone());
    let mut worker = Command::new(std::env::current_exe().unwrap_or_else(|_| "photon-e2e".into()));
    worker
        .arg("--worker")
        .arg(&plan_path)
        .arg("--socket")
        .arg(&socket)
        .arg("--stage")
        .arg(&stage)
        .arg("--session-file")
        .arg(&session_file)
        .args(["--mode", mode.name(), "--via", &via])
        // The resource sampler reads the app's process from outside (PF-1, `resources.json`).
        .args(["--app-pid".to_owned(), app_pid.to_string()])
        // Where the app keeps its art (`catalogue-perf` measures it).
        .env("PHOTON_E2E_RUN_ART_CACHE", &art_cache)
        .process_group(0)
        .stdin(Stdio::null());
    creds.apply(&mut worker);
    let end = match worker.spawn() {
        Ok(child) => wait_worker(child, budget),
        Err(error) => {
            say!("the worker did not start: {error}");
            WorkerEnd::Exited(-1)
        }
    };
    say!("worker {end}");

    // Always: what the app reports about itself, then end every session, then quit the app.
    let app_build = Pilot::connect(&socket, Duration::from_secs(2))
        .ok()
        .and_then(|mut pilot| pilot.state().ok())
        .map(|state| state["build"].clone());
    let report = cleanup.run();
    let fake_requests: Vec<Value> = fake
        .as_ref()
        .map(|fake| {
            fake.requests()
                .into_iter()
                .filter(|request| request.method == "DELETE")
                .map(|request| json!({"method": request.method, "path": request.path, "status": request.status}))
                .collect()
        })
        .unwrap_or_default();
    drop(fake);
    let _ = fs::remove_dir_all(&private);

    // The bundle.
    let cleanup = json!({
        "worker": end.to_string(),
        "sessions": report["sessions"],
        "app": report["app"],
        "relogin": report["relogin"],
        "fake_deletes": fake_requests,
    });
    let assembled = assemble(
        &stage,
        &plan,
        mode,
        &repo,
        &executable,
        app_build.as_ref(),
        built_with,
        started_at_ms,
        &cleanup,
        &via,
    );
    if let Err(error) = assembled {
        say!("the bundle could not be written: {error}");
        let _ = fs::remove_dir_all(&stage);
        return Outcome {
            code: 2,
            bundle: None,
        };
    }
    let known = creds.known_secrets(mode == Mode::Lab);
    let redacted = match bundle::scrub_dir(&stage, &known) {
        Ok(counts) => counts,
        Err(error) => {
            say!("the scrub failed: {error}");
            let _ = fs::remove_dir_all(&stage);
            return Outcome {
                code: 2,
                bundle: None,
            };
        }
    };
    if !redacted.is_empty() {
        say!("redacted: {redacted:?}");
    }
    let mut errors = bundle::validate(&stage);
    let validator = options
        .quasar_validator
        .clone()
        .or_else(|| std::env::var_os("PHOTON_E2E_QUASAR_VALIDATOR").map(PathBuf::from));
    if let Some(validator) = validator {
        match Command::new("node").arg(&validator).arg(&stage).output() {
            Ok(output) => {
                let text = String::from_utf8_lossy(&output.stdout).to_string()
                    + &String::from_utf8_lossy(&output.stderr);
                say!(
                    "quasar bundle.mjs: {}",
                    text.trim().lines().last().unwrap_or("")
                );
                if !output.status.success() {
                    errors.extend(text.lines().map(|line| format!("bundle.mjs: {line}")));
                }
            }
            Err(error) => errors.push(format!("bundle.mjs could not run: {error}")),
        }
    }
    if !errors.is_empty() {
        for error in &errors {
            say!("bundle: {error}");
        }
        let _ = fs::remove_dir_all(&stage);
        say!("RESULT status=error target=photon-e2e reason=invalid-bundle");
        return Outcome {
            code: 2,
            bundle: None,
        };
    }
    if let Err(error) = fs::rename(&stage, &out) {
        say!("could not move the bundle into place: {error}");
        return Outcome {
            code: 2,
            bundle: None,
        };
    }

    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    for entry in &plan.entries {
        let status = fs::read_to_string(out.join(&entry.id).join("scenario.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|sc| sc["status"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "error".into());
        *counts.entry(status).or_default() += 1;
    }
    let n = |status: &str| counts.get(status).copied().unwrap_or(0);
    let passed = n("pass") > 0 && n("fail") == 0 && n("error") == 0;
    let interrupted = matches!(end, WorkerEnd::Interrupted(_));
    say!(
        "RESULT status={} target=photon-e2e bundle={} pass={} fail={} error={} skipped={}{}",
        if passed { "ok" } else { "failed" },
        out.display(),
        n("pass"),
        n("fail"),
        n("error"),
        n("skipped"),
        if interrupted {
            " reason=interrupted"
        } else {
            ""
        }
    );
    Outcome {
        code: if passed { 0 } else { 1 },
        bundle: Some(out),
    }
}

/// The top-level files, a placeholder for every scenario the worker did not finish, and the
/// timings.
#[allow(clippy::too_many_arguments)]
fn assemble(
    stage: &Path,
    plan: &Plan,
    mode: Mode,
    repo: &Path,
    executable: &Path,
    app_build: Option<&Value>,
    built_with: Option<&str>,
    started_at_ms: i64,
    cleanup: &Value,
    via: &str,
) -> std::io::Result<()> {
    let worker_end = cleanup["worker"].as_str().unwrap_or("ended").to_owned();
    let mut events: Vec<Value> = Vec::new();
    for entry in &plan.entries {
        let dir = stage.join(&entry.id);
        if !crate::worker::finished(&dir) {
            fs::create_dir_all(&dir)?;
            let reason = if dir.join("events.jsonl").exists() {
                format!("the worker {worker_end} during this scenario")
            } else {
                format!("not reached: the worker {worker_end}")
            };
            // The sessions its events named: the ones the supervisor then ended.
            let sessions: std::collections::BTreeSet<String> =
                fs::read_to_string(dir.join("events.jsonl"))
                    .unwrap_or_default()
                    .lines()
                    .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                    .filter_map(|event| event["session_id"].as_str().map(str::to_owned))
                    .collect();
            write_json(
                &dir.join("scenario.json"),
                &json!({
                    "id": entry.id, "scenario": entry.scenario, "params": entry.params,
                    "status": "error", "reason": reason, "sessions": sessions,
                    "clock_offset_ms": null, "criteria": [],
                }),
            )?;
            if !dir.join("timeline.jsonl").exists() {
                fs::write(dir.join("timeline.jsonl"), "")?;
            }
        }
        // The scenario's sessions include any the supervisor ended.
        if let Ok(text) = fs::read_to_string(dir.join("events.jsonl")) {
            events.extend(
                text.lines()
                    .filter_map(|line| serde_json::from_str::<Value>(line).ok()),
            );
        }
        let screenshots = dir.join("screenshots");
        if screenshots.is_dir() && fs::read_dir(&screenshots)?.next().is_none() {
            fs::remove_dir(&screenshots)?;
        }
    }
    let commit = builds::builds(
        repo,
        executable,
        app_build,
        built_with,
        mode == Mode::Offline,
    );
    let runner_commit = commit["components"]["photon"]["commit"].clone();
    let runner_dirty = commit["components"]["photon"]["dirty"].clone();
    write_json(&stage.join("builds.json"), &commit)?;
    write_json(&stage.join("client.json"), &builds::client())?;
    write_json(
        &stage.join("network.json"),
        &json!({
            "path": {"kind": if mode == Mode::Offline { "loopback" } else { "lab" }},
            "shaping": null,
        }),
    )?;
    // The scenarios the worker ran twice (another app took the foreground during the first):
    // each says so, with why, beside the timings it measured.
    let retries: Vec<Value> = plan
        .entries
        .iter()
        .filter_map(|entry| {
            let text = fs::read_to_string(stage.join(&entry.id).join("result.json")).ok()?;
            let result: Value = serde_json::from_str(&text).ok()?;
            let reason = result["retried"]["reason"].as_str()?.to_owned();
            Some(json!({"scenario": entry.id, "retried": true, "reason": reason}))
        })
        .collect();
    let mut timings = timings::derive(&events, Some(via));
    timings["retries"] = json!(retries);
    // The bench scenarios' numbers (each one's `bench.json`, the pilot's report).
    let bench: Vec<Value> = plan
        .entries
        .iter()
        .filter(|entry| entry.kind == Ok(crate::plan::Kind::Bench))
        .filter_map(|entry| {
            let text = fs::read_to_string(stage.join(&entry.id).join("bench.json")).ok()?;
            let bench: Value = serde_json::from_str(&text).ok()?;
            Some(timings::bench_summary(&entry.id, &bench))
        })
        .collect();
    let measured = |key: &str| bench.iter().any(|entry| !entry[key].is_null());
    let mut not_recorded = Vec::new();
    if !measured("glass_to_glass_ms") {
        not_recorded.push(json!({"fact": "glass_to_glass_ms", "why": "no bench scenario in this plan read the marker"}));
    }
    if !measured("input_to_photon_ms") {
        not_recorded.push(json!({"fact": "input_to_photon_ms", "why": "no bench scenario in this plan timed an echo"}));
    }
    timings["bench"] = json!(bench);
    write_json(&stage.join("timings.json"), &timings)?;
    write_json(
        &stage.join("manifest.json"),
        &json!({
            "format": bundle::FORMAT,
            "suite_run_id": format!("photon-{}-{}", plan.name, started_at_ms),
            "plan": plan.as_run(),
            "mode": mode.name(),
            "started_at_ms": started_at_ms,
            "ended_at_ms": now_ms(),
            "runner": {"name": "photon-e2e", "commit": runner_commit, "dirty": runner_dirty},
            "halves": {"client": true, "host": false},
            "scenarios": plan.entries.iter().map(|entry| entry.id.clone()).collect::<Vec<_>>(),
            "not_recorded": not_recorded,
            "redacted": ["addresses", "tokens", "credentials"],
            "sample_source": "app",
            "cleanup": cleanup,
        }),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The app gets a folder and a limit, never a person's own data.
    #[test]
    fn the_app_is_started_with_no_ones_data() {
        let vars = |budget: u64| {
            let mut app = Command::new("photon");
            use_no_ones_data(
                &mut app,
                Path::new("/run/home"),
                Duration::from_secs(budget),
            );
            app.get_envs()
                .map(|(name, value)| {
                    let text = |text: &std::ffi::OsStr| text.to_str().unwrap().to_owned();
                    (text(name), value.map(text).unwrap())
                })
                .collect::<BTreeMap<_, _>>()
        };
        let expected = |limit: &str| {
            [
                ("HOME", "/run/home"),
                ("PHOTON_DATA", "/run/home"),
                ("PHOTON_TIME_LIMIT_S", limit),
            ]
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .into()
        };
        assert_eq!(vars(240), expected("420"));
        assert_eq!(vars(1_000_000), expected("86400"));
    }
}
