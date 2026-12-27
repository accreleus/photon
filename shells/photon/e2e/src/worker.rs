//! The worker: runs a plan's scenarios against the app through its pilot, one directory per
//! scenario in the staging bundle. It records every session it sees in the session file as soon
//! as it sees it, so the supervisor can end it whatever happens to this process.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::creds::{self, Creds};
use crate::http::Api;
use crate::pilot::{Pilot, PilotError};
use crate::plan::{Entry, Kind, Mode, Plan};
use crate::{now_ms, write_json};

/// What the supervisor hands the worker.
#[derive(Debug, Clone)]
pub struct Args {
    pub plan: Plan,
    pub socket: PathBuf,
    pub stage: PathBuf,
    pub session_file: PathBuf,
    pub mode: Mode,
    /// How the app was started: `dev` (with `PHOTON_DEV_*`) or `form`.
    pub via: String,
    /// The app's process, which the resource sampler reads from outside (PF-1).
    pub app_pid: Option<i32>,
}

/// One scenario as it runs.
struct Run {
    /// Whether the app's window was visible when this scenario began (its events before that
    /// are another scenario's).
    visible_at_start: bool,
    /// Whether the window was key when it began.
    key_at_start: bool,
    /// Where this scenario's own events begin in `seen` (the first takes the pilot's replay).
    start: usize,
    /// Why it was run a second time, if it was.
    retried: Option<String>,
    dir: PathBuf,
    events: File,
    timeline: File,
    metrics: File,
    /// The events of this scenario, in order; `cursor` is how far waits have read.
    seen: Vec<Value>,
    cursor: usize,
    stats: Vec<Value>,
    criteria: Vec<Value>,
    sessions: BTreeSet<String>,
    screenshots: Vec<String>,
    notes: Vec<String>,
    /// What the scenario recorded about itself (`result.json`'s `observed`).
    observed: Map<String, Value>,
    verdict: Option<Value>,
    started_at_ms: i64,
}

impl Run {
    fn criterion(&mut self, id: &str, pass: Option<bool>, observed: Value, expected: Value) {
        // Not judged means nothing observed (quasar's rule).
        let observed = if pass.is_none() {
            Value::Null
        } else {
            observed
        };
        self.criteria.push(json!({
            "id": id, "pass": pass, "observed": observed, "expected": expected,
        }));
    }
}

/// The verdict was not asked for or not given: `verdict_recorded` is not judged (null, never a
/// failure), and the note says why.
fn no_verdict(run: &mut Run, note: &str) {
    run.criterion(
        "verdict_recorded",
        None,
        Value::Null,
        json!("the server's verdict"),
    );
    run.notes.push(note.into());
}

pub struct Worker {
    pilot: Pilot,
    api: Option<Api>,
    creds: Creds,
    args: Args,
    /// Unix ms minus the app's `t_ms`: places the app's events on the wall clock.
    offset_ms: i64,
    sessions: BTreeSet<String>,
    /// Events read before the first scenario (the pilot's replay) go to the first scenario.
    early: Vec<Value>,
    gone: Option<String>,
    /// Whether the app's window is visible now, as its last `window_visibility` said: each
    /// scenario starts from it ([`Run::visible_at_start`]).
    window_visible: bool,
    /// Whether the app's window is key now, as its last `window_key` said.
    window_key: bool,
    /// When the app first offered to continue a live session (`lifecycle` `continue_playing`, the
    /// app's `t_ms`): cold start to Continue playing (U9).
    continue_seen_ms: Option<i64>,
    /// Every event of the run so far, across scenarios (`act-latency` judges them all).
    history: Vec<Value>,
    /// The app's resources, read from outside once a second all run long (`resources.json`).
    sampler: Option<crate::resources::Sampler>,
    /// Outside readings at the scenarios' edges.
    boundaries: Vec<Value>,
    /// What each in-app `resources` reading cost the app (µs).
    pilot_costs: Vec<f64>,
    /// The resource scenarios' records, for `resource-budget`.
    soak: Map<String, Value>,
    /// Host 1-minute load average samples taken at scenario boundaries as `(ts_unix_ms, load_1m)`
    /// (supplementing the periodic sampler when present, and standing in for it when not).
    host_load_samples: Vec<(i64, f64)>,
}

/// Progress lines on stderr: no address, token or path in them.
macro_rules! say {
    ($($arg:tt)*) => {{
        #[allow(clippy::print_stderr)]
        {
            eprintln!(
                "photon-e2e worker: {}",
                crate::scrub::redact_known(&format!($($arg)*))
            );
        }
    }};
}

fn short(error: &PilotError) -> String {
    match error {
        PilotError::Refused { error, .. } => error.clone(),
        other => other.to_string(),
    }
}

/// The worker's entry: returns the process exit code.
pub fn main(args: Args) -> i32 {
    let creds = Creds {
        api: std::env::var(creds::API).unwrap_or_default(),
        tls_sha256: std::env::var(creds::TLS_SHA256)
            .ok()
            .filter(|v| !v.is_empty()),
        token: std::env::var(creds::TOKEN).ok().filter(|v| !v.is_empty()),
        email: std::env::var(creds::EMAIL).ok().filter(|v| !v.is_empty()),
        password: std::env::var(creds::PASSWORD)
            .ok()
            .filter(|v| !v.is_empty()),
    };
    crate::scrub::set_known(creds.known_secrets(args.mode == Mode::Lab));
    let api = Api::new(&creds.api, creds.tls_sha256.as_deref())
        .ok()
        .and_then(|api| creds.token.clone().map(|token| api.with_token(token)))
        .map(|api| match (&creds.email, &creds.password) {
            (Some(email), Some(password)) => api.with_login(email.clone(), password.clone()),
            _ => api,
        });
    let mut pilot = match Pilot::connect(&args.socket, Duration::from_secs(90)) {
        Ok(pilot) => pilot,
        Err(error) => {
            say!("{error}");
            return 3;
        }
    };
    if let Err(error) = pilot.request(
        json!({"cmd": "events", "subscribe": true, "replay": true}),
        Duration::from_secs(15),
    ) {
        say!("could not subscribe to events: {error}");
        return 3;
    }
    // A lab's account and address never reach a screenshot: the screens draw them masked from
    // here on. Without it no scenario runs.
    if args.mode == Mode::Lab {
        if let Err(error) = pilot.request(
            json!({"cmd": "privacy", "mask_identity": true}),
            Duration::from_secs(15),
        ) {
            say!("could not turn on the pilot's privacy mode: {error}");
            return 3;
        }
    }
    let initial_state = match pilot.state() {
        Ok(state) => state,
        Err(error) => {
            say!("no state from the pilot: {error}");
            return 3;
        }
    };
    let offset_ms = now_ms() - initial_state["t_ms"].as_i64().unwrap_or(0);
    let initial_focus = WindowFocus::from_state(&initial_state);
    let mut worker = Worker {
        pilot,
        api,
        creds,
        args,
        offset_ms,
        sessions: BTreeSet::new(),
        early: Vec::new(),
        gone: None,
        window_visible: initial_focus.visible != Some(false),
        window_key: initial_focus.key != Some(false),
        continue_seen_ms: None,
        history: Vec::new(),
        sampler: None,
        boundaries: Vec::new(),
        pilot_costs: Vec::new(),
        soak: Map::new(),
        host_load_samples: Vec::new(),
    };
    worker.sampler = worker
        .args
        .app_pid
        .map(|pid| crate::resources::Sampler::start(pid, crate::resources::EVERY));
    worker.early = worker.pilot.take_events();
    let entries = worker.args.plan.entries.clone();
    for entry in &entries {
        worker.scenario(entry);
    }
    worker.write_resources();
    0
}

impl Worker {
    fn scenario(&mut self, entry: &Entry) {
        let Some(mut run) = self.open_run(entry, false) else {
            return;
        };
        for event in std::mem::take(&mut self.early) {
            self.record(&mut run, event);
        }
        // Waits look only at what happens from here on.
        run.cursor = run.seen.len();
        run.start = run.cursor;
        run.visible_at_start = self.window_visible;
        run.key_at_start = self.window_key;
        self.record_host_load();
        self.set_phase(&entry.id);
        self.boundary(&format!("{} start", entry.id));
        say!("{} ...", entry.id);
        let Some(mut outcome) = self.run_entry(entry, &mut run) else {
            return;
        };
        self.after_entry(&mut run);
        self.record_host_load();
        // Another app may have taken the foreground during it (the window hidden or no longer
        // key). Bring Photon back, wait until the app reports its window key, and run it once
        // more; if it never becomes key, report an environment error only when evidence shows
        // another app is frontmost, otherwise keep it as a product failure.
        let failed = outcome.is_err() || run.criteria.iter().any(|c| c["pass"] == json!(false));
        let reason = retry_reason(
            &run.seen[run.start.min(run.seen.len())..],
            run.visible_at_start,
            run.key_at_start,
            failed && self.gone.is_none(),
        );
        if let Some(reason) = reason {
            let first = match &outcome {
                Err(error) => format!("error: {error}"),
                Ok(()) => {
                    let failed: Vec<&str> = run
                        .criteria
                        .iter()
                        .filter(|c| c["pass"] == json!(false))
                        .filter_map(|c| c["id"].as_str())
                        .collect();
                    format!("failed: {}", failed.join(", "))
                }
            };
            say!(
                "{}: {reason}; bringing Photon back and running it once more",
                entry.id
            );
            let wait = self.bring_back(&mut run);
            if let Some(failure) = wait.classify(self.args.app_pid, &reason, KEY_WINDOW_TIMEOUT) {
                match failure {
                    KeyWindowFailure::EnvironmentError {
                        reason: env_error,
                        frontmost,
                    } => {
                        say!("{}: {env_error}", entry.id);
                        run.notes.push(format!(
                            "retry aborted ({env_error}); the first attempt {first}"
                        ));
                        run.observed.insert(
                            "window_not_key".into(),
                            json!({
                                "trigger": reason,
                                "first_attempt": first,
                                "wait_timeout_ms": KEY_WINDOW_TIMEOUT.as_millis() as u64,
                                "frontmost_app": frontmost.to_json(),
                                "classification": "environment_error",
                            }),
                        );
                        self.finish(entry, &mut run, Some(("error", env_error)));
                    }
                    KeyWindowFailure::ProductFail {
                        reason: fail_reason,
                        frontmost,
                    } => {
                        say!("{}: {fail_reason} (keeping product failure)", entry.id);
                        run.notes.push(format!(
                            "retry aborted ({fail_reason}); the first attempt {first}"
                        ));
                        let frontmost_json = frontmost
                            .as_ref()
                            .map_or_else(|| json!("unknown"), FrontmostApp::to_json);
                        run.observed.insert(
                            "window_not_key".into(),
                            json!({
                                "trigger": reason,
                                "first_attempt": first,
                                "wait_timeout_ms": KEY_WINDOW_TIMEOUT.as_millis() as u64,
                                "frontmost_app": frontmost_json,
                                "classification": "product_fail",
                            }),
                        );
                        let forced = if run.criteria.iter().any(|c| c["pass"] == json!(false)) {
                            None
                        } else {
                            Some(("fail", format!("{fail_reason}; first attempt {first}")))
                        };
                        self.finish(entry, &mut run, forced);
                    }
                    KeyWindowFailure::PilotError { reason: pilot_err } => {
                        say!("{}: {pilot_err}", entry.id);
                        run.notes.push(format!(
                            "retry aborted ({pilot_err}); the first attempt {first}"
                        ));
                        run.observed.insert(
                            "window_not_key".into(),
                            json!({
                                "trigger": reason,
                                "first_attempt": first,
                                "wait_timeout_ms": KEY_WINDOW_TIMEOUT.as_millis() as u64,
                                "classification": "pilot_error",
                            }),
                        );
                        self.finish(entry, &mut run, Some(("error", pilot_err)));
                    }
                }
                return;
            }
            let polls = match wait {
                KeyWindowWait::BecameKey { polls } => polls,
                _ => 0,
            };
            let Some(mut again) = self.open_run(entry, true) else {
                let error = outcome.err().map(|reason| ("error", reason));
                self.finish(entry, &mut run, error);
                return;
            };
            again.notes.push(format!(
                "retried once: {reason}; the first attempt {first}; activated, window key: true ({polls} polls)"
            ));
            again.retried = Some(reason);
            outcome = match self.run_entry(entry, &mut again) {
                Some(outcome) => outcome,
                None => return,
            };
            self.after_entry(&mut again);
            self.record_host_load();
            run = again;
        }
        let error = outcome.err().map(|reason| ("error", reason));
        self.finish(entry, &mut run, error);
    }

    /// The scenario's directory and files, and its record. A retry appends to the first attempt's
    /// event files (both attempts stay in the bundle; an act answered while the window was hidden
    /// is marked and left out of the timings either way).
    fn open_run(&mut self, entry: &Entry, retry: bool) -> Option<Run> {
        let dir = self.args.stage.join(&entry.id);
        let open = |name: &str| -> std::io::Result<File> {
            if retry {
                fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(dir.join(name))
            } else {
                File::create(dir.join(name))
            }
        };
        let opened = fs::create_dir_all(dir.join("screenshots")).and_then(|()| {
            Ok((
                open("events.jsonl")?,
                open("timeline.jsonl")?,
                open("metrics.jsonl")?,
            ))
        });
        let (events, timeline, metrics) = match opened {
            Ok(files) => files,
            Err(error) => {
                say!("{}: cannot write its directory: {error}", entry.id);
                return None;
            }
        };
        Some(Run {
            visible_at_start: self.window_visible,
            key_at_start: self.window_key,
            start: 0,
            retried: None,
            dir,
            events,
            timeline,
            metrics,
            seen: Vec::new(),
            cursor: 0,
            stats: Vec::new(),
            criteria: Vec::new(),
            sessions: BTreeSet::new(),
            screenshots: Vec::new(),
            notes: Vec::new(),
            observed: Map::new(),
            verdict: None,
            started_at_ms: now_ms(),
        })
    }

    /// Run the entry's scenario. `None`: it finished itself (skipped).
    fn run_entry(&mut self, entry: &Entry, run: &mut Run) -> Option<Result<(), String>> {
        Some(match (&entry.kind, &self.gone) {
            (Err(reason), _) => Err(format!("not run: {reason}")),
            (Ok(_), Some(gone)) => Err(format!("not run: {gone}")),
            (Ok(kind), None) => match (kind, self.args.mode) {
                (
                    Kind::LaunchFailure
                    | Kind::Loader
                    | Kind::Lifecycle
                    | Kind::ContinuePlaying
                    | Kind::Account
                    | Kind::AccountFailures
                    | Kind::Audio
                    | Kind::AudioFailures,
                    Mode::Lab,
                ) => {
                    self.finish(
                        entry,
                        run,
                        Some((
                            "skipped",
                            format!("{} picks fake-quasar scenarios: offline only", kind.name()),
                        )),
                    );
                    return None;
                }
                (Kind::Telemetry, Mode::Lab) => {
                    self.finish(
                        entry,
                        run,
                        Some((
                            "skipped",
                            "telemetry reads fake-quasar's record of what was posted: offline only"
                                .to_owned(),
                        )),
                    );
                    return None;
                }
                (Kind::SignIn, _) => self.sign_in(entry, run),
                (Kind::Home, _) => self.home(entry, run),
                (Kind::Library, _) => self.library(entry, run),
                (Kind::LibraryBrowse, _) => self.library_browse(entry, run),
                (Kind::GamePage, _) => self.game_page(entry, run),
                (Kind::LaunchOptions, _) => self.launch_options(entry, run),
                (Kind::LaunchMatrix, _) => self.launch_matrix(entry, run),
                (Kind::Artwork, _) => self.artwork(entry, run),
                (Kind::LaunchHold, _) => self.launch_hold(entry, run),
                (Kind::LaunchFailure, _) => self.launch_failure(entry, run),
                (Kind::Loader, _) => self.loader(entry, run),
                (Kind::Hud, _) => self.hud(entry, run),
                (Kind::ContinuePlaying, _) => self.continue_playing(entry, run),
                (Kind::Lifecycle, _) => self.lifecycle(entry, run),
                (Kind::Account, _) => self.account(entry, run),
                (Kind::AccountFailures, _) => self.account_failures(entry, run),
                (Kind::Audio, _) => self.audio(entry, run),
                (Kind::AudioFailures, _) => self.audio_failures(entry, run),
                (Kind::Macos, _) => self.macos(entry, run),
                (Kind::Minimize, _) => self.minimize(entry, run),
                (Kind::Couch, _) => self.couch(entry, run),
                (Kind::Bench, _) => self.bench(entry, run),
                (Kind::CataloguePerf, Mode::Offline) => self.catalogue_perf(entry, run),
                (Kind::CataloguePerf, Mode::Lab) => {
                    run.observed.insert(
                        "skipped".into(),
                        json!("catalogue-perf needs fake-quasar's catalogue mode: offline only"),
                    );
                    Ok(())
                }
                (Kind::Telemetry, _) => self.telemetry(entry, run),
                (Kind::ActLatency, _) => return self.act_latency(entry, run),
                (Kind::Stop, _) => self.stop(entry, run),
                (Kind::Idle, _) => self.idle(entry, run),
                (Kind::LaunchCycles, _) => self.launch_cycles(entry, run),
                (Kind::StreamHold, _) => self.stream_hold(entry, run),
                (Kind::ResourceBudget, _) => self.resource_budget(entry, run),
            },
        })
    }

    fn after_entry(&mut self, run: &mut Run) {
        self.pump(run);
        if self.pilot.is_closed() && self.gone.is_none() {
            self.gone = Some("the app's pilot connection went away".into());
        }
    }

    /// Reactivate Photon (`activate`) and poll `state` up to [`KEY_WINDOW_TIMEOUT`] until the app
    /// reports its window key (and not hidden), then confirm it is still key after a brief paint
    /// wait. Every pilot request inside the wait is capped to the remaining deadline. Returns
    /// [`KeyWindowWait::BecameKey`] only when the window is verified key within the deadline.
    fn bring_back(&mut self, run: &mut Run) -> KeyWindowWait {
        struct WorkerPoller<'a> {
            worker: &'a mut Worker,
            run: &'a mut Run,
            started: Instant,
            last_frontmost: Option<FrontmostApp>,
        }
        impl KeyWindowPoller for WorkerPoller<'_> {
            fn elapsed(&self) -> Duration {
                self.started.elapsed()
            }
            fn poll_focus(&mut self, within: Duration) -> PollFocus {
                let answer = self.worker.pilot.state_within(within);
                self.worker.pump(self.run);
                match answer {
                    Ok(state) => {
                        let focus = WindowFocus::from_state(&state);
                        if let Some(key) = focus.key {
                            self.worker.window_key = key;
                        }
                        if let Some(visible) = focus.visible {
                            self.worker.window_visible = visible;
                        }
                        if let Some(frontmost) = FrontmostApp::from_state(&state) {
                            self.last_frontmost = Some(frontmost);
                        }
                        PollFocus::State(focus)
                    }
                    Err(PilotError::NoAnswer(_)) => PollFocus::TimedOut,
                    Err(error) => PollFocus::Error(short(&error)),
                }
            }
            fn reactivate(&mut self, within: Duration) {
                let _ = self
                    .worker
                    .pilot
                    .request(json!({"cmd": "activate"}), within);
            }
            fn wait_step(&mut self, step: Duration) {
                let _ = self.worker.wait_event(self.run, step, |event| {
                    let became_key =
                        event["event"] == json!("window_key") && event["key"] == json!(true);
                    let became_visible = event["event"] == json!("window_visibility")
                        && event["visible"] == json!(true);
                    (became_key || became_visible).then_some(())
                });
            }
        }
        let started = Instant::now();
        let _ = self
            .pilot
            .request(json!({"cmd": "activate"}), KEY_WINDOW_TIMEOUT);
        let mut poller = WorkerPoller {
            worker: self,
            run,
            started,
            last_frontmost: None,
        };
        let wait = wait_for_key_window_with(KEY_WINDOW_TIMEOUT, KEY_WINDOW_POLL, &mut poller);
        let poller_frontmost = poller.last_frontmost.take();
        let KeyWindowWait::BecameKey { polls } = wait else {
            return match wait {
                KeyWindowWait::TimedOut {
                    polls,
                    last,
                    frontmost,
                } => KeyWindowWait::TimedOut {
                    polls,
                    last,
                    frontmost: frontmost.or(poller_frontmost).or_else(query_frontmost_app),
                },
                other => other,
            };
        };
        // A moment for the first frame after it came back, then re-verify the window is still key,
        // keeping every pilot call inside the same KEY_WINDOW_TIMEOUT deadline.
        let remaining = KEY_WINDOW_TIMEOUT.saturating_sub(started.elapsed());
        let paint_wait = Duration::from_millis(500).min(remaining / 2);
        if !paint_wait.is_zero() {
            let _ = self.pilot.request(
                json!({
                    "cmd": "wait_for",
                    "predicate": {"frame_painted": true},
                    "timeout_ms": paint_wait.as_millis() as u64,
                }),
                remaining,
            );
            self.pump(run);
        }
        let remaining = KEY_WINDOW_TIMEOUT.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return KeyWindowWait::TimedOut {
                polls,
                last: None,
                frontmost: poller_frontmost.or_else(query_frontmost_app),
            };
        }
        match self.pilot.state_within(remaining) {
            Ok(state) => {
                self.pump(run);
                let focus = WindowFocus::from_state(&state);
                if let Some(key) = focus.key {
                    self.window_key = key;
                }
                if let Some(visible) = focus.visible {
                    self.window_visible = visible;
                }
                if started.elapsed() >= KEY_WINDOW_TIMEOUT || !focus.is_key_and_visible() {
                    KeyWindowWait::TimedOut {
                        polls: polls + 1,
                        last: Some(focus),
                        frontmost: FrontmostApp::from_state(&state)
                            .or(poller_frontmost)
                            .or_else(query_frontmost_app),
                    }
                } else {
                    KeyWindowWait::BecameKey { polls }
                }
            }
            Err(PilotError::NoAnswer(_)) => {
                self.pump(run);
                KeyWindowWait::TimedOut {
                    polls: polls + 1,
                    last: None,
                    frontmost: poller_frontmost.or_else(query_frontmost_app),
                }
            }
            Err(error) => {
                self.pump(run);
                KeyWindowWait::Error(short(&error))
            }
        }
    }

    fn record_host_load(&mut self) {
        if let Some(avg) = crate::resources::host_load_avg() {
            self.host_load_samples.push((now_ms(), avg[0]));
        }
    }

    fn host_load_in_window(
        &self,
        window_unix_ms: Option<(i64, i64)>,
    ) -> Option<crate::timings::HostLoad> {
        let current = crate::resources::host_load_avg()?;
        let mut samples = self.host_load_samples.clone();
        if let Some(sampler) = &self.sampler {
            samples.extend(sampler.host_load_1m_samples());
        }
        Some(crate::timings::HostLoad::from_window_samples(
            crate::resources::host_cpus(),
            current,
            &samples,
            window_unix_ms,
        ))
    }

    // --- events --------------------------------------------------------------------------------

    /// Write one event: verbatim to `events.jsonl`, on the wall clock to `timeline.jsonl`, and
    /// note any session it names.
    fn record(&mut self, run: &mut Run, event: Value) {
        if event["event"] == json!("window_visibility") {
            self.window_visible = event["visible"] != json!(false);
        }
        if event["event"] == json!("window_key") {
            self.window_key = event["key"] != json!(false);
        }
        if event["event"] == json!("lifecycle")
            && event["state"] == json!("continue_playing")
            && self.continue_seen_ms.is_none()
        {
            self.continue_seen_ms = event["t_ms"].as_i64();
        }
        let _ = writeln!(run.events, "{event}");
        let t_ms = event["t_ms"].as_i64().unwrap_or(0);
        let mut row = Map::new();
        row.insert("ts_unix_ms".into(), json!(self.offset_ms + t_ms));
        row.insert("clock".into(), json!("client"));
        row.insert(
            "ev".into(),
            json!(event["event"].as_str().unwrap_or("event")),
        );
        row.insert("t_ms".into(), json!(t_ms));
        for key in ["phase", "kind", "target", "session_id", "launch_refusal"] {
            if let Some(value) = event.get(key).filter(|value| !value.is_null()) {
                row.insert(key.into(), value.clone());
            }
        }
        let _ = writeln!(run.timeline, "{}", Value::Object(row));
        if let Some(id) = event["session_id"].as_str() {
            self.note_session(run, id);
        }
        self.history.push(event.clone());
        run.seen.push(event);
    }

    /// The run's cheap acts so far (`timings::is_cheap_act`: the palette, a HUD tab, the
    /// microphone, a page of the frame), act to first painted frame: at least `min_acts` judged,
    /// none unanswered, and the 95th percentile within `budget_refreshes` display refreshes (2.4:
    /// 40 ms at 60 Hz). Every act's p95 (`timings.json`'s `act_latency`) and the host load
    /// observed during the measured acts window are recorded beside it; when host load during that
    /// window meets or exceeds `high_load_per_cpu` (default `0.75`, min `0.5`) and p95 is still
    /// within 1.5× the budget (60 ms at 60 Hz), a p95-only miss is reported as a warning/skip
    /// rather than a failure (#107). Council round 1, CF-3.
    fn act_latency(&mut self, entry: &Entry, run: &mut Run) -> Option<Result<(), String>> {
        let refreshes = entry.number("budget_refreshes", 2.4);
        let min_acts = usize::try_from(entry.whole("min_acts", 30)).unwrap_or(usize::MAX);
        let high_load_per_cpu =
            entry.number("high_load_per_cpu", crate::timings::HIGH_LOAD_PER_CPU);
        let state = match self.state(run) {
            Ok(state) => state,
            Err(error) => return Some(Err(error)),
        };
        let refresh_hz = state["window"]["refresh_hz"].as_f64().unwrap_or(60.0);
        let acts = crate::timings::cheap_acts(&self.history);
        let window_unix_ms = acts
            .window_t_ms
            .map(|(start, end)| (self.offset_ms + start, self.offset_ms + end));
        let host_load = self.host_load_in_window(window_unix_ms);
        let (verdict, observed) = crate::timings::judge_cheap_acts_with_load(
            &acts,
            refresh_hz,
            refreshes,
            min_acts,
            host_load.as_ref(),
            high_load_per_cpu,
        );
        let overall = crate::timings::derive(&self.history, None)["act_latency"].clone();
        run.observed.insert("cheap_acts".into(), observed.clone());
        run.observed.insert("act_latency".into(), overall);
        if let Some(load) = &host_load {
            run.observed
                .insert("host_load".into(), load.to_json(high_load_per_cpu));
        }
        let expected = json!(format!(
            "at least {min_acts} cheap acts, none unanswered, p95 <= {refreshes} refreshes"
        ));
        match verdict {
            crate::timings::ActLatencyVerdict::Pass => {
                run.criterion(
                    "cheap_act_latency_p95_in_budget",
                    Some(true),
                    observed,
                    expected,
                );
                Some(Ok(()))
            }
            crate::timings::ActLatencyVerdict::Fail => {
                run.criterion(
                    "cheap_act_latency_p95_in_budget",
                    Some(false),
                    observed,
                    expected,
                );
                Some(Ok(()))
            }
            crate::timings::ActLatencyVerdict::HighLoadSkip(warning) => {
                run.criterion(
                    "cheap_act_latency_p95_in_budget",
                    None,
                    Value::Null,
                    expected,
                );
                self.after_entry(run);
                self.finish(entry, run, Some(("skipped", warning)));
                None
            }
        }
    }

    fn note_session(&mut self, run: &mut Run, id: &str) {
        run.sessions.insert(id.to_owned());
        if self.sessions.insert(id.to_owned()) {
            // The whole list each time, with one write: what a crash leaves is complete or absent.
            let text: String = self.sessions.iter().map(|id| format!("{id}\n")).collect();
            if let Err(error) = fs::write(&self.args.session_file, text) {
                say!("could not record the session: {error}");
            }
        }
    }

    /// Move every event the pilot has sent into this scenario.
    fn pump(&mut self, run: &mut Run) {
        for event in self.pilot.take_events() {
            self.record(run, event);
        }
    }

    /// As [`Self::wait_event`], over the events from index `from` of this scenario's, without
    /// moving the shared cursor: a wait that must not eat events another one needs.
    fn wait_seen<T>(
        &mut self,
        run: &mut Run,
        from: usize,
        within: Duration,
        mut want: impl FnMut(&Value) -> Option<T>,
    ) -> Option<T> {
        let deadline = Instant::now() + within;
        let mut at = from;
        loop {
            self.pump(run);
            while at < run.seen.len() {
                if let Some(found) = want(&run.seen[at]) {
                    return Some(found);
                }
                at += 1;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || self.pilot.is_closed() {
                return None;
            }
            if let Some(event) = self.pilot.next_event(left) {
                self.record(run, event);
            }
        }
    }

    /// Read events (those already in, then new ones) until `want` returns `Some`, or `within`
    /// passes. Each event is read once per scenario by waits.
    fn wait_event<T>(
        &mut self,
        run: &mut Run,
        within: Duration,
        mut want: impl FnMut(&Value) -> Option<T>,
    ) -> Option<T> {
        let deadline = Instant::now() + within;
        loop {
            self.pump(run);
            while run.cursor < run.seen.len() {
                let event = &run.seen[run.cursor];
                run.cursor += 1;
                if let Some(found) = want(event) {
                    return Some(found);
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || self.pilot.is_closed() {
                return None;
            }
            if let Some(event) = self.pilot.next_event(left) {
                self.record(run, event);
            }
        }
    }

    // --- pilot calls ---------------------------------------------------------------------------

    fn state(&mut self, run: &mut Run) -> Result<Value, String> {
        let state = self.pilot.state().map_err(|error| short(&error));
        self.pump(run);
        if let Ok(state) = &state {
            let focus = WindowFocus::from_state(state);
            if let Some(key) = focus.key {
                self.window_key = key;
            }
            if let Some(visible) = focus.visible {
                self.window_visible = visible;
            }
        }
        state
    }

    fn act(&mut self, run: &mut Run, act: Value) -> Result<Value, String> {
        // A card's actions take no press for its first moment (the app's `CARD_ARM_MS`, 400 ms:
        // a key held for the game must not press it); a person's press comes later than that.
        if matches!(
            act["target"].as_str(),
            Some("loader.failure.back" | "loader.failure.retry" | "loader.failure.take-back")
        ) {
            std::thread::sleep(CARD_ARM_PAUSE);
        }
        let mut request = act;
        request["cmd"] = json!("act");
        let answer = self
            .pilot
            .request(request.clone(), Duration::from_secs(15))
            .map_err(|error| {
                format!(
                    "act {} {}: {}",
                    request["kind"].as_str().unwrap_or(""),
                    request["target"].as_str().unwrap_or(""),
                    short(&error)
                )
            });
        self.pump(run);
        answer
    }

    /// `wait_for`: `Ok(true)` when it held, `Ok(false)` on its timeout.
    fn wait_for(
        &mut self,
        run: &mut Run,
        predicate: Value,
        within: Duration,
    ) -> Result<bool, String> {
        let answer = self.pilot.wait_for(predicate.clone(), within);
        self.pump(run);
        match answer {
            Ok(_) => Ok(true),
            Err(PilotError::Refused { error, answer }) if error == "timeout" => {
                if let Some(note) = hidden_window_note(&answer, &predicate) {
                    run.notes.push(note);
                }
                Ok(false)
            }
            Err(error) => Err(format!("wait_for {predicate}: {}", short(&error))),
        }
    }

    /// `playing`, and the loader handed off to the stream (`loader.revealed`, stamped at the
    /// paint after it): what a person sees as playing. Before the handoff the session screen's
    /// control is the loader's Cancel.
    ///
    /// Only a reveal after the launching act counts ([`launch_reveal`]): `phase` alone can be an
    /// earlier session's, still `playing` while it stops, when the press waits behind it (#73).
    fn wait_playing(&mut self, run: &mut Run, within: Duration) -> Result<bool, String> {
        let since = last_act(&run.seen);
        self.wait_playing_since(run, within, since)
    }

    /// [`Self::wait_playing`] for a launch with no `act` of its own (a synthetic pad press):
    /// only a reveal at or after `since`, an index into `run.seen` taken before the press, counts.
    ///
    /// The whole of `within` goes to the reveal, not only to `phase`: an earlier session still
    /// `playing` while it stops passes the phase wait at once, and a fixed few seconds after it
    /// could end the wait while the queued launch's loader is still up (#73 review).
    fn wait_playing_since(
        &mut self,
        run: &mut Run,
        within: Duration,
        since: usize,
    ) -> Result<bool, String> {
        let started = Instant::now();
        if !self.wait_for(run, json!({"phase": "playing"}), within)? {
            return Ok(false);
        }
        let deadline = (started + within).max(Instant::now() + Duration::from_secs(5));
        loop {
            self.pump(run);
            if let Some(at) = launch_reveal(&run.seen, since) {
                // Taken, as a wait takes what it was waiting for.
                run.cursor = run.cursor.max(at + 1);
                return Ok(true);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || self.pilot.is_closed() {
                return Ok(false);
            }
            if let Some(event) = self.pilot.next_event(left) {
                self.record(run, event);
            }
        }
    }

    /// A screenshot into `screenshots/<name>.png`. A failure is a note, not the scenario's end.
    fn shot(&mut self, run: &mut Run, name: &str) {
        let file = format!("{name}.png");
        let path = run.dir.join("screenshots").join(&file);
        let answer = self.pilot.request(
            json!({"cmd": "screenshot", "path": path.display().to_string()}),
            Duration::from_secs(20),
        );
        self.pump(run);
        match answer {
            Ok(_) => run.screenshots.push(format!("screenshots/{file}")),
            Err(error) => run
                .notes
                .push(format!("screenshot {file} failed: {}", short(&error))),
        }
    }

    /// A stats sample from `state`, into `stats.json` and `metrics.jsonl` (source `app`).
    fn sample(&mut self, run: &mut Run) -> Result<Value, String> {
        let state = self.state(run)?;
        let t_ms = state["t_ms"].as_i64().unwrap_or(0);
        let stats = state["stats"].clone();
        run.stats.push(json!({
            "t_ms": t_ms,
            "ts_unix_ms": self.offset_ms + t_ms,
            "phase": state["phase"],
            "session_id": state["session_id"],
            "stats": stats,
        }));
        let mut metrics = Map::new();
        for key in [
            "present_fps",
            "frames_in_window",
            "frames_dropped_total",
            "round_trip_ms",
            "fps",
            "width",
            "height",
            "bitrate_kbps",
        ] {
            if let Some(value) = stats.get(key).filter(|value| value.is_number()) {
                metrics.insert(key.into(), value.clone());
            }
        }
        if !metrics.is_empty() {
            let row =
                json!({"ts_unix_ms": self.offset_ms + t_ms, "source": "app", "metrics": metrics});
            let _ = writeln!(run.metrics, "{row}");
        }
        if let Some(id) = state["session_id"].as_str() {
            self.note_session(run, id);
        }
        Ok(state)
    }

    // --- scenarios ------------------------------------------------------------------------------

    fn sign_in(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let via = entry.text("via").unwrap_or(&self.args.via).to_owned();
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 45.0));
        run.observed.insert("via".into(), json!(via));
        if via != self.args.via {
            return Err(format!(
                "the app was started for a {} sign-in, and this entry asks for {via}",
                self.args.via
            ));
        }
        if via == "form" {
            self.form_sign_in(run, timeout)?;
        }
        // A sign-in lands on Home (U3), as the web client lands on `/app`.
        let reached = self.wait_for(run, json!({"screen": "home"}), timeout)?;
        let state = self.state(run)?;
        let kind = state["screen"]["kind"].clone();
        run.criterion("home_reached", Some(reached), kind, json!("home"));
        if !reached {
            run.observed
                .insert("screen".into(), state["screen"].clone());
        }
        self.shot(run, "signed-in");
        Ok(())
    }

    /// Add the server by its address, check and trust the certificate the review offers, and sign
    /// in with the e-mail and password.
    fn form_sign_in(&mut self, run: &mut Run, timeout: Duration) -> Result<(), String> {
        let (Some(email), Some(password)) = (self.creds.email.clone(), self.creds.password.clone())
        else {
            return Err("a form sign-in needs an e-mail and a password".into());
        };
        let state = self.state(run)?;
        if state["screen"]["kind"] == json!("servers") {
            self.act(run, json!({"kind": "click", "target": "servers.add"}))?;
        }
        if state["screen"]["kind"] != json!("library") {
            self.wait_for(run, json!({"screen": "add-server"}), timeout)?;
            let api = self.creds.api.clone();
            self.act(
                run,
                json!({"kind": "type", "target": "add-server.address", "text": api}),
            )?;
            self.act(run, json!({"kind": "click", "target": "add-server.submit"}))?;
            let reviewed = self.wait_for(
                run,
                json!({"element": "certificate.trust"}),
                Duration::from_secs(20),
            )?;
            if reviewed {
                let state = self.state(run)?;
                let offered = state["screen"]["props"]["step"]["props"]["fingerprint"]
                    .as_str()
                    .unwrap_or("")
                    .replace(':', "")
                    .to_lowercase();
                let pinned = self
                    .creds
                    .tls_sha256
                    .clone()
                    .unwrap_or_default()
                    .to_lowercase();
                let matches = !pinned.is_empty() && offered == pinned;
                run.criterion(
                    "certificate_is_the_pinned_leaf",
                    Some(matches),
                    json!(if matches {
                        "the offered leaf"
                    } else {
                        "another certificate"
                    }),
                    json!("the leaf PHOTON_E2E_TLS_SHA256 names"),
                );
                if !matches {
                    return Err(
                        "the certificate offered is not the pinned leaf; not trusted".into(),
                    );
                }
                self.act(run, json!({"kind": "click", "target": "certificate.trust"}))?;
            }
            if !self.wait_for(run, json!({"screen": "sign-in"}), timeout)? {
                return Err("the sign-in screen did not come".into());
            }
            self.act(
                run,
                json!({"kind": "type", "target": "sign-in.email", "text": email}),
            )?;
            self.act(
                run,
                json!({"kind": "type", "target": "sign-in.password", "text": password}),
            )?;
            self.act(run, json!({"kind": "click", "target": "sign-in.submit"}))?;
        }
        Ok(())
    }

    /// A sign-in lands on Home: go to the library from wherever the frame is (a no-op on the
    /// library, and outside the frame once `within` has passed).
    fn go_to_library(&mut self, run: &mut Run, within: Duration) -> Result<(), String> {
        // The frame comes after the sign-in: wait for any of its routes first.
        let deadline = Instant::now() + within;
        loop {
            let state = self.state(run)?;
            match state["route"]["name"].as_str() {
                Some("library") => return Ok(()),
                Some(_) => {
                    self.act(run, json!({"kind": "navigate", "to": "library"}))?;
                    return Ok(());
                }
                None if Instant::now() >= deadline => return Ok(()),
                None => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    let _ = self.wait_event(run, left.min(Duration::from_millis(250)), |event| {
                        (event["event"] == json!("screen")).then_some(())
                    });
                }
            }
        }
    }

    /// The names on `state`'s Home rail `kind`, in order (empty when the rail is not shown).
    fn rail_names(state: &Value, kind: &str) -> Vec<String> {
        state["screen"]["props"]["rails"]
            .as_array()
            .and_then(|rails| rails.iter().find(|rail| rail["kind"] == json!(kind)))
            .and_then(|rail| rail["tiles"].as_array())
            .map(|tiles| {
                tiles
                    .iter()
                    .filter_map(|tile| tile["name"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Home (U3), where a sign-in lands: every section's contents against what the server holds
    /// (the defaults are fake-quasar's fixtures: the hero is the first highlight, the rail keeps
    /// the server's order, Jump back in is the play history newest first, Favourites by name),
    /// then the hero's Play launches (playing), and ending the session comes back to Home.
    fn home(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 30.0));
        let step_timeout = Duration::from_secs_f64(entry.number("step_timeout_s", 30.0));
        let list = |entry: &Entry, key: &str, default: &str| -> Vec<String> {
            entry
                .text(key)
                .unwrap_or(default)
                .split(',')
                .map(|name| name.trim().to_owned())
                .filter(|name| !name.is_empty())
                .collect()
        };
        let expect_hero = entry
            .text("expect_hero")
            .unwrap_or("Rally Forever")
            .to_owned();
        let expect_highlights = list(
            entry,
            "expect_highlights",
            "Rally Forever, Copper Knights, Frostline, Glass Harbor",
        );
        let expect_recent = list(
            entry,
            "expect_recent",
            "Rally Forever, Copper Knights, Night Train",
        );
        let expect_favourites = list(entry, "expect_favourites", "Night Train, Rally Forever");

        let mut on_home = self.wait_for(run, json!({"screen": "home"}), timeout)?;
        if !on_home {
            // Another scenario moved on: come back.
            self.act(run, json!({"kind": "navigate", "to": "home"}))?;
            on_home = self.wait_for(run, json!({"screen": "home"}), timeout)?;
        }
        if !on_home {
            return Err("Home is not on screen".into());
        }
        // Every section answered (no skeleton left).
        let settled = |state: &Value| state["screen"]["props"]["settled"] == json!(true);
        let deadline = Instant::now() + timeout;
        let mut state = self.state(run)?;
        while !settled(&state) && Instant::now() < deadline {
            let _ = self.wait_event(run, Duration::from_millis(100), |event| {
                (event["event"] == json!("home_visible")).then_some(())
            });
            state = self.state(run)?;
        }
        run.criterion(
            "home_settled",
            Some(settled(&state)),
            state["screen"]["props"]["settled"].clone(),
            json!(true),
        );
        let hero = state["screen"]["props"]["hero"].clone();
        let hero_name = hero["props"]["name"].as_str().map(str::to_owned);
        run.observed.insert("hero".into(), hero.clone());
        run.criterion(
            "hero_is_the_first_highlight",
            Some(hero["kind"] == json!("featured") && hero_name.as_deref() == Some(&expect_hero)),
            json!({"kind": hero["kind"], "name": hero_name}),
            json!({"kind": "featured", "name": expect_hero}),
        );
        for (kind, expected) in [
            ("highlights", &expect_highlights),
            ("recent", &expect_recent),
            ("favourites", &expect_favourites),
        ] {
            let names = Self::rail_names(&state, kind);
            run.observed.insert(format!("rail_{kind}"), json!(names));
            run.criterion(
                &format!("rail_{kind}_matches"),
                Some(&names == expected),
                json!(names),
                json!(expected),
            );
        }
        self.settled_shot(run, "home");

        // Design language §3.3: Home's focus lands on the stage's Play (resume in one press).
        if state["can_play"] == json!(true) {
            let focused = self.state(run)?["focused"].clone();
            run.criterion(
                "focus_on_stage_play",
                Some(focused == json!("home.hero.launch")),
                focused,
                json!("home.hero.launch"),
            );
        }

        // The strip's account menu (§3.3): the avatar opens it, Back (Escape, B) closes it and
        // stays on Home.
        let menu = |state: &Value| state["screen"]["props"]["account_menu"].clone();
        self.act(run, json!({"kind": "click", "target": "frame.account"}))?;
        let opened = menu(&self.state(run)?);
        self.act(run, json!({"kind": "navigate", "to": "back"}))?;
        let after = self.state(run)?;
        let closed = menu(&after);
        let route = after["screen"]["props"]["route"].clone();
        run.criterion(
            "account_menu_opens_and_closes",
            Some(opened == json!(true) && closed == json!(false) && route == json!("home")),
            json!({"opened": opened, "closed": closed, "route": route}),
            json!({"opened": true, "closed": false, "route": "home"}),
        );

        // The hero's Play: the featured app's default profile, as a tile's Play.
        if state["can_play"] != json!(true) {
            run.criterion("hero_play_launches", None, Value::Null, json!("playing"));
            run.notes
                .push("this build cannot play: the hero has no Play".into());
            return Ok(());
        }
        self.act(run, json!({"kind": "click", "target": "home.hero.launch"}))?;
        let session = self.wait_for(run, json!({"screen": "session"}), step_timeout)?;
        let playing = session && self.wait_playing(run, step_timeout)?;
        let state = self.state(run)?;
        run.criterion(
            "hero_play_launches",
            Some(playing),
            json!({"phase": state["phase"], "app_id": state["app_id"]}),
            json!("playing"),
        );
        if session {
            self.shot(run, "home-play");
            self.act(run, json!({"kind": "end_session"}))?;
        }
        let back = self.wait_for(run, json!({"screen": "home"}), step_timeout)?;
        run.criterion(
            "back_to_home",
            Some(back),
            json!(back),
            json!("Home again once the session ended"),
        );
        Ok(())
    }

    fn library(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 30.0));
        let min_apps = entry.whole("min_apps", 1);
        self.go_to_library(run, timeout)?;
        let on_library = self.wait_for(run, json!({"screen": "library"}), timeout)?;
        let mut state = self.state(run)?;
        let count = |state: &Value| {
            state["screen"]["props"]["items"]
                .as_array()
                .map_or(0, Vec::len) as u64
        };
        if on_library && count(&state) < min_apps.max(1) {
            // Still loading: wait for the first painted library with rows.
            let visible = self.wait_event(run, timeout, |event| {
                (event["event"] == json!("library_visible")).then_some(())
            });
            if visible.is_some() {
                state = self.state(run)?;
            }
        }
        let listed = count(&state);
        let items = state["screen"]["props"]["items"].clone();
        run.observed.insert(
            "apps".into(),
            json!(items
                .as_array()
                .map(|items| items
                    .iter()
                    .map(|item| json!({"id": item["id"], "name": item["name"]}))
                    .collect::<Vec<_>>())
                .unwrap_or_default()),
        );
        run.criterion(
            "library_on_screen",
            Some(on_library),
            state["screen"]["kind"].clone(),
            json!("library"),
        );
        run.criterion(
            "apps_listed",
            Some(listed >= min_apps),
            json!(listed),
            json!(format!(">= {min_apps}")),
        );
        run.criterion(
            "can_launch",
            Some(state["can_play"] == json!(true)),
            state["can_play"].clone(),
            json!(true),
        );
        self.shot(run, "library");
        Ok(())
    }

    /// The library's names in drawn order, and which are favourites, from `state`.
    /// Whether `state` lists the element `id`.
    fn has_element(state: &Value, id: &str) -> bool {
        state["elements"]
            .as_array()
            .is_some_and(|elements| elements.iter().any(|e| e["id"] == json!(id)))
    }

    /// The drawn `[width, height]` of a ringed control (`bounds`), `None` when it was not drawn.
    fn drawn_size(&mut self, id: &str) -> Option<[f64; 2]> {
        let answer = self
            .pilot
            .request(
                json!({"cmd": "bounds", "target": id}),
                Duration::from_secs(5),
            )
            .ok()?;
        Some([answer["width"].as_f64()?, answer["height"].as_f64()?])
    }

    /// The drawn size of Home's first rail tile (`home.<rail>.<app>.open`), going Home for it.
    fn home_tile_size(
        &mut self,
        run: &mut Run,
        within: Duration,
    ) -> Result<Option<[f64; 2]>, String> {
        if self.state(run)?["route"]["name"] != json!("home") {
            self.library_act(run, json!({"kind": "navigate", "to": "home"}))?;
        }
        if !self.wait_for(run, json!({"screen": "home"}), within)? {
            return Ok(None);
        }
        let _ = self
            .pilot
            .wait_for(json!({"frame_painted": true}), Duration::from_millis(500));
        let state = self.state(run)?;
        let tile = state["elements"].as_array().and_then(|elements| {
            elements.iter().find_map(|element| {
                let id = element["id"].as_str()?;
                let parts: Vec<&str> = id.split('.').collect();
                (parts.len() == 4
                    && parts[0] == "home"
                    && parts[3] == "open"
                    && parts[2].len() == 36)
                    .then(|| id.to_owned())
            })
        });
        Ok(tile.and_then(|id| self.drawn_size(&id)))
    }

    fn library_items(state: &Value) -> Vec<(String, String, bool)> {
        state["screen"]["props"]["items"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|item| {
                        (
                            item["id"].as_str().unwrap_or_default().to_owned(),
                            item["name"].as_str().unwrap_or_default().to_owned(),
                            item["favourite"] == json!(true),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// One act on the library and the screen it left: the act's answer is an error string.
    fn library_act(&mut self, run: &mut Run, act: Value) -> Result<Value, String> {
        // The act's frame: wait for its paint (or the 2 s no-change verdict) before reading,
        // looking only at what comes after the act.
        self.pump(run);
        run.cursor = run.seen.len();
        self.act(run, act)?;
        let _ = self.wait_event(run, Duration::from_secs(3), |event| {
            matches!(
                event["event"].as_str(),
                Some("screen_changed_after_act" | "act_no_change")
            )
            .then_some(())
        });
        self.state(run)
    }

    /// A person's input rather than a model act: a real click (`click`: mouse events through GPUI's
    /// hit test), a key (`key`: through the key bindings) or a menu bar item (`menu`: dispatched
    /// as AppKit's menu does). Then, as [`Self::library_act`], the state once its frame painted.
    fn real_input(&mut self, run: &mut Run, request: Value) -> Result<Value, String> {
        self.pump(run);
        run.cursor = run.seen.len();
        self.pilot
            .request(request.clone(), Duration::from_secs(15))
            .map_err(|error| format!("{request}: {}", short(&error)))?;
        self.pump(run);
        let _ = self.wait_event(run, Duration::from_secs(3), |event| {
            matches!(
                event["event"].as_str(),
                Some("screen_changed_after_act" | "act_no_change")
            )
            .then_some(())
        });
        self.state(run)
    }

    /// A screenshot once the frame on screen has been composited: the paint stamp comes when the
    /// frame was handed to Metal, and the window server's capture can still hold the frame before
    /// it (README, "Events and timings": up to a compositor frame early).
    fn settled_shot(&mut self, run: &mut Run, name: &str) {
        // One more frame painted means the one before it was handed on to the window server. A
        // still screen paints nothing more: after the bound its last frame is long composited.
        let _ = self
            .pilot
            .wait_for(json!({"frame_painted": true}), Duration::from_millis(250));
        self.pump(run);
        self.shot(run, name);
    }

    /// The library as a person browses it (U4), against fake-quasar: sort by recently played,
    /// filter to the favourites, search, toggle a favourite (and back; the fake's request log
    /// must hold the `PUT` and the `DELETE`), and open a game's page from the ⌘K palette. Every
    /// act's latency to its painted frame goes to `timings.json` like any other act.
    fn library_browse(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 20.0));
        let search = entry.text("search").unwrap_or("frost").to_owned();
        let expect_search = entry
            .text("expect_search")
            .unwrap_or("Frostline")
            .to_owned();
        let palette = entry.text("palette").unwrap_or("glass").to_owned();
        // A Home rail tile as drawn, to hold the library's tile to (owner review 2026-11-26:
        // "card sizes are different to Home").
        let home_tile = self.home_tile_size(run, timeout)?;
        self.go_to_library(run, timeout)?;
        if !self.wait_for(run, json!({"screen": "library"}), timeout)? {
            return Err("the library is not on screen".into());
        }
        let first_act = run.seen.len();

        // The Library has no heading and no filter field (owner review 2026-11-26): the strip
        // names the page and its search (⌘K) ranks the games; kinds, sorts and genres stay.
        let state = self.state(run)?;
        let heading = state["screen"]["props"]["heading"].clone();
        let field = Self::has_element(&state, "library.search");
        run.criterion(
            "library_has_no_heading_or_filter",
            Some(heading.is_null() && !field),
            json!({"heading": heading, "library.search": field}),
            json!({"heading": null, "library.search": false}),
        );
        let first_tile = Self::library_items(&state)
            .first()
            .map(|(id, _, _)| format!("library.app.{id}.open"));
        let library_tile = match first_tile {
            Some(id) => self.drawn_size(&id),
            None => None,
        };
        // Within half a point: layout rounds to the display's pixels.
        let same = match (library_tile, home_tile) {
            (Some([lw, lh]), Some([hw, hh])) => (lw - hw).abs() <= 0.5 && (lh - hh).abs() <= 0.5,
            _ => false,
        };
        run.criterion(
            "library_tile_is_homes_size",
            Some(same),
            json!({"library": library_tile, "home": home_tile}),
            json!("the same width and height as drawn, within 0.5 pt"),
        );

        // Sort: the sorts appear once the play history is in.
        let sortable = self.wait_for(run, json!({"element": "library.sort.recent"}), timeout)?;
        run.criterion(
            "sorts_offered",
            Some(sortable),
            json!(sortable),
            json!("library.sort.recent drawn"),
        );
        if sortable {
            let state = self.library_act(
                run,
                json!({"kind": "click", "target": "library.sort.recent"}),
            )?;
            let items = Self::library_items(&state);
            let blocks = state["screen"]["props"]["blocks"].clone();
            run.observed.insert(
                "sorted_recent".into(),
                json!(items.iter().map(|(_, name, _)| name).collect::<Vec<_>>()),
            );
            // Grouped by source, each group newest first: the first tile of the first group is
            // the most recently played title of that group.
            let first = items.first().map(|(_, name, _)| name.clone());
            run.criterion(
                "sorted_by_recently_played",
                Some(first.as_deref() == Some("Rally Forever")),
                json!({"first": first, "blocks": blocks}),
                json!("Rally Forever (played last) leads"),
            );
            self.settled_shot(run, "library-sorted");
            self.library_act(run, json!({"kind": "click", "target": "library.sort.az"}))?;
        }

        // Filter: Favourites.
        let state = self.library_act(
            run,
            json!({"kind": "click", "target": "library.kind.favourites"}),
        )?;
        let items = Self::library_items(&state);
        run.criterion(
            "filtered_to_favourites",
            Some(!items.is_empty() && items.iter().all(|(_, _, favourite)| *favourite)),
            json!(items.iter().map(|(_, name, _)| name).collect::<Vec<_>>()),
            json!("every tile a favourite, at least one"),
        );
        self.settled_shot(run, "library-favourites");
        self.library_act(run, json!({"kind": "click", "target": "library.kind.all"}))?;

        // Search, as the person types it: on the Search page, the field's one home now.
        self.library_act(run, json!({"kind": "navigate", "to": "search"}))?;
        let state = self.library_act(
            run,
            json!({"kind": "type", "target": "library.search", "text": search}),
        )?;
        let items = Self::library_items(&state);
        let names: Vec<&str> = items.iter().map(|(_, name, _)| name.as_str()).collect();
        run.criterion(
            "search_narrows",
            Some(names == [expect_search.as_str()]),
            json!(names),
            json!([expect_search]),
        );
        self.settled_shot(run, "library-search");
        self.library_act(
            run,
            json!({"kind": "type", "target": "library.search", "text": ""}),
        )?;
        let state = self.library_act(run, json!({"kind": "navigate", "to": "library"}))?;
        let all = Self::library_items(&state);

        // A favourite: on, at once, and the fake saw the PUT; then off again (the DELETE), so the
        // fake's library is as it was.
        let Some((id, name, _)) = all.iter().find(|(_, _, favourite)| !favourite).cloned() else {
            return Err("no tile that is not a favourite".into());
        };
        let heart = format!("library.app.{id}.favourite");
        let state = self.library_act(run, json!({"kind": "click", "target": heart}))?;
        let shown = Self::library_items(&state)
            .iter()
            .find(|(item, _, _)| *item == id)
            .map(|(_, _, favourite)| *favourite);
        run.criterion(
            "favourite_shown_at_once",
            Some(shown == Some(true)),
            json!({"app": name, "favourite": shown}),
            json!(true),
        );
        let path = format!("/v1/me/favourites/{id}");
        let logged = |api: &crate::http::Api, method: &str| {
            api.fake_requests()
                .unwrap_or_default()
                .iter()
                .any(|request| request["method"] == json!(method) && request["path"] == json!(path))
        };
        let api = self.api.clone();
        let put = match &api {
            Some(api) => {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut seen = logged(api, "PUT");
                while !seen && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50));
                    seen = logged(api, "PUT");
                }
                Some(seen)
            }
            None => None,
        };
        run.criterion(
            "favourite_put_logged",
            put,
            json!(format!("PUT {path}")),
            json!("in the fake's request log"),
        );
        self.settled_shot(run, "library-favourite");
        self.library_act(run, json!({"kind": "click", "target": heart}))?;
        let delete = match &api {
            Some(api) => {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut seen = logged(api, "DELETE");
                while !seen && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50));
                    seen = logged(api, "DELETE");
                }
                Some(seen)
            }
            None => None,
        };
        run.criterion(
            "unfavourite_delete_logged",
            delete,
            json!(format!("DELETE {path}")),
            json!("in the fake's request log"),
        );

        // The palette opens on the recent games (owner review 2026-11-25): the played titles,
        // most recently played first (the fake's history: Rally Forever last), then the pages.
        let state = self.library_act(run, json!({"kind": "palette", "command": "toggle"}))?;
        let groups = state["screen"]["props"]["palette"]["groups"].clone();
        let first_group = groups[0]["title"].clone();
        let first_row = groups[0]["items"][0]["label"].clone();
        run.criterion(
            "palette_lists_recent_games",
            Some(
                first_group == json!("Recent")
                    && first_row == json!("Rally Forever")
                    && groups[0]["items"][0]["app_id"].is_string(),
            ),
            json!({"group": first_group, "first": first_row}),
            json!({"group": "Recent", "first": "Rally Forever"}),
        );
        self.settled_shot(run, "palette-recent");
        let state = self.library_act(
            run,
            json!({"kind": "type", "target": "palette.search", "text": palette}),
        )?;
        self.settled_shot(run, "palette");
        let rows = state["screen"]["props"]["palette"]["groups"].clone();
        let state = self.library_act(run, json!({"kind": "palette", "command": "run"}))?;
        run.criterion(
            "palette_opens_the_game",
            Some(state["screen"]["kind"] == json!("game")),
            json!({"screen": state["screen"]["kind"], "rows": rows}),
            json!("game"),
        );
        self.act(run, json!({"kind": "navigate", "to": "library"}))?;
        let back = self.wait_for(run, json!({"screen": "library"}), timeout)?;
        run.criterion("back_to_library", Some(back), json!(back), json!(true));

        // A tile's Play (on the cover, on hover or focus; owner review 2026-11-25): straight into
        // the game, the loader first, not the game's page; the session ended, the library again.
        // Twice: the first tile by its Play, the second by a real ⌘Return on the focused tile
        // (a key through the window, as AppKit hands it over).
        let state = self.state(run)?;
        if state["can_play"] == json!(true) {
            let tiles = Self::library_items(&state);
            if tiles.len() < 2 {
                return Err("fewer than two tiles to play".into());
            }
            for (n, (id, name, _)) in tiles.into_iter().take(2).enumerate() {
                let by_key = n == 1;
                if by_key {
                    self.act(
                        run,
                        json!({"kind": "focus", "target": format!("library.app.{id}.open")}),
                    )?;
                    self.pilot
                        .request(
                            json!({"cmd": "key", "keystroke": "cmd-enter"}),
                            Duration::from_secs(15),
                        )
                        .map_err(|error| format!("key cmd-enter: {}", short(&error)))?;
                    self.pump(run);
                } else {
                    self.act(
                        run,
                        json!({"kind": "click", "target": format!("library.app.{id}.launch")}),
                    )?;
                }
                let (launched, back_id) = if by_key {
                    (
                        "tile_cmd_return_launches",
                        "tile_cmd_return_back_to_library",
                    )
                } else {
                    ("tile_play_launches", "tile_play_back_to_library")
                };
                let session = self.wait_for(run, json!({"screen": "session"}), timeout)?;
                let after = self.state(run)?;
                let loader = after["loader"].clone();
                let playing = session && self.wait_playing(run, timeout)?;
                let phase = self.state(run)?["phase"].clone();
                run.criterion(
                    launched,
                    Some(session && playing),
                    json!({"app": name, "loader": loader, "phase": phase}),
                    json!("the loader, then playing, without the game's page"),
                );
                if session {
                    self.shot(
                        run,
                        if by_key {
                            "tile-cmd-return"
                        } else {
                            "tile-play"
                        },
                    );
                    self.act(run, json!({"kind": "end_session"}))?;
                }
                let back = self.wait_for(run, json!({"screen": "library"}), timeout)?;
                run.criterion(
                    back_id,
                    Some(back),
                    json!(back),
                    json!("the library once the session ended"),
                );
            }
            // The palette's ⌘Return (PR #387 review): a real key through the window, with focus
            // in the palette's field, plays the selected game without opening its page.
            self.library_act(run, json!({"kind": "palette", "command": "toggle"}))?;
            self.library_act(
                run,
                json!({"kind": "type", "target": "palette.search", "text": palette}),
            )?;
            self.pilot
                .request(
                    json!({"cmd": "key", "keystroke": "cmd-enter"}),
                    Duration::from_secs(15),
                )
                .map_err(|error| format!("key cmd-enter: {}", short(&error)))?;
            self.pump(run);
            let session = self.wait_for(run, json!({"screen": "session"}), timeout)?;
            let playing = session && self.wait_playing(run, timeout)?;
            let phase = self.state(run)?["phase"].clone();
            run.criterion(
                "palette_cmd_return_plays",
                Some(session && playing),
                json!({"session": session, "phase": phase}),
                json!("the loader, then playing, without the game's page"),
            );
            if session {
                self.act(run, json!({"kind": "end_session"}))?;
            }
            let back = self.wait_for(run, json!({"screen": "library"}), timeout)?;
            run.criterion(
                "palette_cmd_return_back_to_library",
                Some(back),
                json!(back),
                json!("the library once the session ended"),
            );
        } else {
            run.criterion("tile_play_launches", None, Value::Null, json!("playing"));
            run.notes
                .push("this build cannot play: the tiles have no Play".into());
        }

        // Every act answered with a painted frame, and how fast.
        let latencies: Vec<f64> = run.seen[first_act..]
            .iter()
            .filter(|event| event["event"] == json!("screen_changed_after_act"))
            .filter_map(|event| event["latency_ms"].as_f64())
            .collect();
        let unchanged = run.seen[first_act..]
            .iter()
            .filter(|event| event["event"] == json!("act_no_change"))
            .count();
        let max = latencies.iter().copied().fold(0.0f64, f64::max);
        run.observed.insert(
            "act_latency_ms".into(),
            json!({"acts": latencies.len(), "no_change": unchanged, "max": max, "all": latencies}),
        );
        run.criterion(
            "every_act_answered",
            Some(unchanged == 0 && !latencies.is_empty()),
            json!({"answered": latencies.len(), "no_change": unchanged}),
            json!("every act changed the screen"),
        );
        Ok(())
    }

    /// The game page (U5), as a person reaches it: from a library tile (focused first, so Back has
    /// a tile to give focus back to), its sections (the hero named, the settings line answered,
    /// Your history, About, More like this), Play from the page to `playing` and back to the page
    /// when the session ends, then the page's Back to the library with the tile focused again.
    /// Every act's latency to its painted frame goes to `timings.json` like any other act.
    fn game_page(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 20.0));
        let step_timeout = Duration::from_secs_f64(entry.number("step_timeout_s", 30.0));
        let app = entry.text("app").unwrap_or("Rally Forever").to_owned();
        let expect_related = entry
            .text("expect_related")
            .unwrap_or("Frostline")
            .to_owned();
        self.go_to_library(run, timeout)?;
        if !self.wait_for(run, json!({"screen": "library"}), timeout)? {
            return Err("the library is not on screen".into());
        }
        let first_act = run.seen.len();
        let state = self.state(run)?;
        let Some((id, _, _)) = Self::library_items(&state)
            .into_iter()
            .find(|(_, name, _)| *name == app)
        else {
            return Err(format!("{app} is not in the library"));
        };
        let tile = format!("library.app.{id}.open");

        // Open it from its tile, as a key press on the focused tile does.
        self.act(run, json!({"kind": "focus", "target": tile}))?;
        let state = self.library_act(run, json!({"kind": "click", "target": tile}))?;
        let opened =
            state["screen"]["kind"] == json!("game") && state["route"]["app_id"] == json!(id);
        run.criterion(
            "opened_from_library",
            Some(opened),
            json!({"screen": state["screen"]["kind"], "route": state["route"]}),
            json!({"screen": "game", "app_id": id}),
        );
        if !opened {
            return Ok(());
        }

        // The sections, once the page's data has answered (the settings line stops checking).
        let answered =
            |state: &Value| state["screen"]["props"]["settings"]["placeholder"].is_null();
        let deadline = Instant::now() + timeout;
        let mut state = state;
        while !answered(&state) && Instant::now() < deadline {
            let _ = self.wait_event(run, Duration::from_millis(100), |_| None::<()>);
            state = self.state(run)?;
        }
        let props = state["screen"]["props"].clone();
        run.observed.insert("page".into(), props.clone());
        run.criterion(
            "hero_named",
            Some(props["name"] == json!(app) && props["status"] == json!("ready")),
            json!({"name": props["name"], "status": props["status"]}),
            json!({"name": app, "status": "ready"}),
        );
        run.criterion(
            "facts_line_shown",
            Some(props["meta"].is_string()),
            props["meta"].clone(),
            json!("genres · developer · year"),
        );
        run.criterion(
            "settings_line_answered",
            Some(
                answered(&state)
                    && props["settings"]["groups"]
                        .as_array()
                        .is_some_and(|g| !g.is_empty()),
            ),
            props["settings"].clone(),
            json!("groups, a note and Change"),
        );
        run.criterion(
            "history_shown",
            Some(props["history"].is_object() && props["history_line"].is_string()),
            json!({"history": props["history"], "line": props["history_line"]}),
            json!("the play history's figures"),
        );
        run.criterion(
            "about_shown",
            Some(props["about"]["description"].is_string()),
            props["about"].clone(),
            json!("the description, genres and credits"),
        );
        let related: Vec<String> = props["related"]["tiles"]
            .as_array()
            .map(|tiles| {
                tiles
                    .iter()
                    .filter_map(|tile| tile["name"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        run.criterion(
            "related_shown",
            Some(related.contains(&expect_related)),
            json!(related),
            json!(format!("includes {expect_related}")),
        );
        let focused = self.focused_within(run, "game.launch", Duration::from_secs(1))?;
        run.criterion(
            "play_focused_on_arrival",
            Some(focused.as_deref() == Some("game.launch")),
            json!(focused),
            json!("game.launch"),
        );
        self.settled_shot(run, "game-page");

        // Play from the page, to playing, and the session's end comes back to the page.
        if state["can_play"] == json!(true) {
            self.act(run, json!({"kind": "click", "target": "game.launch"}))?;
            let session = self.wait_for(run, json!({"screen": "session"}), step_timeout)?;
            let playing = session && self.wait_playing(run, step_timeout)?;
            let state = self.state(run)?;
            run.criterion(
                "play_from_page_plays",
                Some(playing && state["app_id"] == json!(id)),
                json!({"phase": state["phase"], "app_id": state["app_id"]}),
                json!({"phase": "playing", "app_id": id}),
            );
            if session {
                self.shot(run, "game-page-play");
                self.act(run, json!({"kind": "end_session"}))?;
            }
            let back = self.wait_for(run, json!({"screen": "game"}), step_timeout)?;
            run.criterion(
                "back_on_the_page_after_the_session",
                Some(back),
                json!(back),
                json!("the game page once the session ended"),
            );
        } else {
            run.criterion("play_from_page_plays", None, Value::Null, json!("playing"));
            run.notes
                .push("this build cannot play: the page has no Play".into());
        }

        // The strip's Back: the library, with the tile it was opened from focused again.
        let state = self.library_act(run, json!({"kind": "click", "target": "nav.back"}))?;
        let back = state["screen"]["kind"] == json!("library");
        run.criterion(
            "back_to_library",
            Some(back),
            state["screen"]["kind"].clone(),
            json!("library"),
        );
        let focused = self.focused_within(run, &tile, Duration::from_secs(1))?;
        run.criterion(
            "focus_restored_on_the_tile",
            Some(focused.as_deref() == Some(tile.as_str())),
            json!(focused),
            json!(tile),
        );
        self.settled_shot(run, "game-page-back");

        let latencies: Vec<f64> = run.seen[first_act..]
            .iter()
            .filter(|event| event["event"] == json!("screen_changed_after_act"))
            .filter_map(|event| event["latency_ms"].as_f64())
            .collect();
        let unchanged = run.seen[first_act..]
            .iter()
            .filter(|event| event["event"] == json!("act_no_change"))
            .count();
        let max = latencies.iter().copied().fold(0.0f64, f64::max);
        run.observed.insert(
            "act_latency_ms".into(),
            json!({"acts": latencies.len(), "no_change": unchanged, "max": max, "all": latencies}),
        );
        Ok(())
    }

    // --- the launch options (U6) -----------------------------------------------------------------

    /// The launch options panel's props in `state`, `Null` while it is closed.
    fn panel(state: &Value) -> Value {
        state["screen"]["props"]["options"].clone()
    }

    /// The enabled rows of a panel column (`codec`, `fps`, `resolution`): their ids.
    fn enabled_rows(panel: &Value, column: &str) -> Vec<String> {
        panel["columns"][column]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter(|row| row["enabled"] == json!(true))
                    .filter_map(|row| row["id"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The fake's logged requests matching `method` and `path`, waited for up to 5 s.
    fn logged_bodies(&self, method: &str, path: &str) -> Option<Vec<Value>> {
        let api = self.api.clone()?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let bodies: Vec<Value> = api
                .fake_requests()
                .unwrap_or_default()
                .into_iter()
                .filter(|request| {
                    request["method"] == json!(method) && request["path"] == json!(path)
                })
                .map(|request| request["body"].clone())
                .collect();
            if !bodies.is_empty() || Instant::now() >= deadline {
                return Some(bodies);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Open `app`'s game page (by the pilot's `navigate`) and wait for its settings line.
    fn open_game(
        &mut self,
        run: &mut Run,
        app: &str,
        timeout: Duration,
    ) -> Result<(String, Value), String> {
        let (id, _) = self.launchable(run, app)?;
        let state =
            self.library_act(run, json!({"kind": "navigate", "to": "game", "app_id": id}))?;
        if state["screen"]["kind"] != json!("game") {
            return Err(format!("{app}'s page did not open"));
        }
        let answered =
            |state: &Value| state["screen"]["props"]["settings"]["placeholder"].is_null();
        let deadline = Instant::now() + timeout;
        let mut state = state;
        while !answered(&state) && Instant::now() < deadline {
            let _ = self.wait_event(run, Duration::from_millis(100), |_| None::<()>);
            state = self.state(run)?;
        }
        if !answered(&state) {
            return Err("the page's settings line did not answer".into());
        }
        Ok((id, state))
    }

    /// The launch options as a person works them, against fake-quasar: open the panel from
    /// Change (focus on its Close), walk the cascade (HEVC, then 1440p), see an ineligible row's
    /// reason (H.264 at 1440p), set a default (the panel shows it at once; the fake logs the
    /// PATCH), then launch a chosen profile (the fake logs its `profile_id` and codec in
    /// `POST /v1/sessions`), and end the session back on the page, whose settings line now names
    /// the pick.
    fn launch_options(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 20.0));
        let step_timeout = Duration::from_secs_f64(entry.number("step_timeout_s", 30.0));
        let app = entry.text("app").unwrap_or("Rally Forever").to_owned();
        let (_, state) = self.open_game(run, &app, timeout)?;
        let first_act = run.seen.len();
        if state["screen"]["props"]["settings"]["action"]["kind"] != json!("change")
            || state["screen"]["props"]["settings"]["action"]["enabled"] != json!(true)
        {
            return Err("Change is not offered on this page".into());
        }

        // Open: the panel, on the page's selection, with focus on the selected row (the
        // codec's Auto: the fake's page has no saved choice), not on Close.
        let state = self.library_act(
            run,
            json!({"kind": "click", "target": "game.settings.change"}),
        )?;
        let panel = Self::panel(&state);
        run.criterion(
            "panel_opened",
            Some(panel.is_object()),
            json!({"spec": panel["spec"], "verdict": panel["verdict"]}),
            json!("the launch options over the page"),
        );
        if !panel.is_object() {
            return Ok(());
        }
        let focused = self.focused_within(run, "game.options.launch", Duration::from_secs(1))?;
        run.criterion(
            "focus_in_the_panel",
            Some(focused.as_deref() == Some("game.options.launch")),
            json!(focused),
            json!("game.options.launch"),
        );
        self.settled_shot(run, "options-open");

        // OF2-P: the fake's default profiles offer no PyroWave, so Ultra-low latency is listed
        // and disabled, with the host's reason (the `pyrowave` plans see it enabled when offered).
        let pyrowave = panel["columns"]["codec"]
            .as_array()
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row["id"] == json!("game.options.codec.pyrowave"))
            })
            .cloned()
            .unwrap_or(Value::Null);
        run.criterion(
            "pyrowave_off_when_not_offered",
            Some(pyrowave["enabled"] == json!(false)),
            json!({"enabled": pyrowave["enabled"], "sub": pyrowave["sub"]}),
            json!("listed, disabled, with the reason"),
        );

        // The cascade: HEVC keeps the rate and size it can; 1440p is reachable in HEVC.
        let state = self.library_act(
            run,
            json!({"kind": "click", "target": "game.options.codec.hevc"}),
        )?;
        let codec = Self::panel(&state)["spec"]["codec"].clone();
        let state = self.library_act(
            run,
            json!({"kind": "click", "target": "game.options.res.1440"}),
        )?;
        let spec = Self::panel(&state)["spec"].clone();
        run.criterion(
            "cascade_walked",
            Some(codec == json!("HEVC") && spec["resolution"] == json!("2560×1440")),
            json!({"after_codec": codec, "after_resolution": spec}),
            json!({"codec": "HEVC", "resolution": "2560×1440"}),
        );
        self.settled_shot(run, "options-cascade");

        // An ineligible row: H.264 at 1440p is off and says why.
        let state = self.library_act(
            run,
            json!({"kind": "click", "target": "game.options.codec.h264"}),
        )?;
        let panel = Self::panel(&state);
        let row = panel["columns"]["resolution"]
            .as_array()
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row["id"] == json!("game.options.res.1440"))
            })
            .cloned()
            .unwrap_or(Value::Null);
        let explained = row["enabled"] == json!(false)
            && row["sub"]
                .as_str()
                .is_some_and(|sub| sub.contains("slower"));
        run.criterion(
            "ineligible_reason_shown",
            Some(explained),
            json!({"enabled": row["enabled"], "sub": row["sub"]}),
            json!("disabled, with the server's reason in the person's words"),
        );
        self.settled_shot(run, "options-ineligible");

        // Set as default: H.264 720p60 is Lite; shown at once, then the PATCH in the fake's log.
        let state = self.library_act(
            run,
            json!({"kind": "click", "target": "game.options.res.720"}),
        )?;
        let before = Self::panel(&state)["default_label"].clone();
        let state = self.library_act(
            run,
            json!({"kind": "click", "target": "game.options.default"}),
        )?;
        let after = Self::panel(&state)["default_label"].clone();
        run.criterion(
            "default_shown_at_once",
            Some(before == json!("Set as default") && after == json!("Your default")),
            json!({"before": before, "after": after}),
            json!({"before": "Set as default", "after": "Your default"}),
        );
        let patched = self
            .logged_bodies("PATCH", "/v1/me/profile-preferences")
            .map(|bodies| {
                bodies
                    .iter()
                    .any(|body| body["default_profile_id"] == json!("lite-720p60"))
            });
        run.criterion(
            "default_patch_logged",
            patched,
            json!("PATCH /v1/me/profile-preferences"),
            json!({"default_profile_id": "lite-720p60"}),
        );
        self.settled_shot(run, "options-default");

        // Launch a chosen profile: HEVC 1440p60 is Crisp.
        self.library_act(
            run,
            json!({"kind": "click", "target": "game.options.codec.hevc"}),
        )?;
        let state = self.library_act(
            run,
            json!({"kind": "click", "target": "game.options.res.1440"}),
        )?;
        let spec = Self::panel(&state)["spec"].clone();
        if state["can_play"] == json!(true) {
            self.act(
                run,
                json!({"kind": "click", "target": "game.options.launch"}),
            )?;
            let session = self.wait_for(run, json!({"screen": "session"}), step_timeout)?;
            let playing = session && self.wait_playing(run, step_timeout)?;
            run.criterion(
                "chosen_profile_plays",
                Some(playing),
                json!({"spec": spec}),
                json!("playing"),
            );
            let sent = self.logged_bodies("POST", "/v1/sessions").map(|bodies| {
                bodies.last().is_some_and(|body| {
                    body["profile_id"] == json!("crisp-1440p60")
                        && body["stream"]["codec"] == json!("h265")
                })
            });
            run.criterion(
                "launch_sent_profile",
                sent,
                json!("POST /v1/sessions"),
                json!({"profile_id": "crisp-1440p60", "stream": {"codec": "h265"}}),
            );
            if session {
                self.shot(run, "options-play");
                self.act(run, json!({"kind": "end_session"}))?;
            }
            let back = self.wait_for(run, json!({"screen": "game"}), step_timeout)?;
            let state = self.state(run)?;
            let groups = state["screen"]["props"]["settings"]["groups"].clone();
            run.criterion(
                "settings_line_names_the_pick",
                Some(
                    back && groups
                        .as_array()
                        .is_some_and(|g| g.contains(&json!("1440p"))),
                ),
                groups,
                json!("1440p · 60 fps · … · HEVC"),
            );
            self.settled_shot(run, "options-after");
            // This game's own settings go again, so the scenarios after this see the default.
            if state["screen"]["props"]["settings"]["use_recommended"].is_string() {
                self.library_act(
                    run,
                    json!({"kind": "click", "target": "game.settings.recommended"}),
                )?;
            }
        } else {
            run.criterion("chosen_profile_plays", None, Value::Null, json!("playing"));
            run.notes
                .push("this build cannot play: the panel's Play now is off".into());
            self.library_act(
                run,
                json!({"kind": "click", "target": "game.options.cancel"}),
            )?;
        }

        let latencies: Vec<f64> = run.seen[first_act..]
            .iter()
            .filter(|event| event["event"] == json!("screen_changed_after_act"))
            .filter_map(|event| event["latency_ms"].as_f64())
            .collect();
        let max = latencies.iter().copied().fold(0.0f64, f64::max);
        run.observed.insert(
            "act_latency_ms".into(),
            json!({"acts": latencies.len(), "max": max, "all": latencies}),
        );
        Ok(())
    }

    /// Every eligible codec × frame rate × resolution the launch options offer for one app, each
    /// launched from the panel, held `hold_s`, and ended before the next: the negotiated stream
    /// (codec, size, rate) against the pick, and no stall. A lab plan (`launch-matrix`).
    fn launch_matrix(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let hold = Duration::from_secs_f64(entry.number("hold_s", 10.0));
        let step_timeout = Duration::from_secs_f64(entry.number("step_timeout_s", 60.0));
        let frames = entry.whole("frames_at_least", 30);
        let app = entry.text("app").unwrap_or("default").to_owned();
        let (_, _) = self.open_game(run, &app, Duration::from_secs(30))?;

        // The combinations: each enabled codec, each rate it can reach, each size selectable there.
        let state = self.library_act(
            run,
            json!({"kind": "click", "target": "game.settings.change"}),
        )?;
        let panel = Self::panel(&state);
        if !panel.is_object() {
            return Err("the launch options did not open".into());
        }
        let mut combos: Vec<(String, String, String)> = Vec::new();
        for codec in Self::enabled_rows(&panel, "codec") {
            let state = self.library_act(run, json!({"kind": "click", "target": codec}))?;
            for fps in Self::enabled_rows(&Self::panel(&state), "fps") {
                let state = self.library_act(run, json!({"kind": "click", "target": fps}))?;
                for res in Self::enabled_rows(&Self::panel(&state), "resolution") {
                    combos.push((codec.clone(), fps.clone(), res.clone()));
                }
            }
        }
        self.library_act(
            run,
            json!({"kind": "click", "target": "game.options.cancel"}),
        )?;
        run.observed
            .insert("combinations".into(), json!(combos.len()));

        for (codec, fps, res) in combos {
            let name = format!(
                "{}.{}.{}",
                codec.trim_start_matches("game.options.codec."),
                fps.trim_start_matches("game.options.fps."),
                res.trim_start_matches("game.options.res.")
            );
            self.library_act(
                run,
                json!({"kind": "click", "target": "game.settings.change"}),
            )?;
            for target in [&codec, &fps, &res] {
                self.library_act(run, json!({"kind": "click", "target": target}))?;
            }
            let state = self.state(run)?;
            let spec = Self::panel(&state)["spec"].clone();
            self.act(
                run,
                json!({"kind": "click", "target": "game.options.launch"}),
            )?;
            let playing = self.wait_playing(run, step_timeout)?;
            let flowing = playing
                && self.wait_for(
                    run,
                    json!({"frames_at_least": frames}),
                    Duration::from_secs(15),
                )?;
            let stats = self.state(run)?["stats"].clone();
            let codec_ok = Self::codec_as_picked(
                codec.trim_start_matches("game.options.codec."),
                stats["codec"].as_str().unwrap_or(""),
            );
            let height_ok = stats["height"].as_u64().map(|h| h.to_string())
                == Some(res.trim_start_matches("game.options.res.").to_owned());
            self.shot(run, &format!("matrix-{name}"));
            let stalled = if flowing {
                self.wait_event(run, hold, |event| {
                    (event["event"] == json!("phase") && event["phase"] != json!("playing"))
                        .then(|| event.clone())
                })
            } else {
                None
            };
            run.criterion(
                &format!("matrix.{name}"),
                Some(playing && flowing && codec_ok && height_ok && stalled.is_none()),
                json!({"spec": spec, "stats": {"codec": stats["codec"], "width": stats["width"], "height": stats["height"], "fps": stats["fps"]}, "left_playing": stalled}),
                json!("playing, frames flowing, the negotiated codec and height as picked, no stall"),
            );
            if self.state(run)?["screen"]["kind"] == json!("session") {
                self.act(run, json!({"kind": "end_session"}))?;
            }
            if !self.wait_for(run, json!({"screen": "game"}), step_timeout)? {
                return Err(format!("not back on the page after {name}"));
            }
        }
        Ok(())
    }

    /// Whether the negotiated codec (`stats.codec`, any spelling: `H265`, `video/h265`, `hevc`)
    /// is the launch options' pick (a row slug: `auto`, `h264`, `hevc`, `av1`). Auto matches any.
    /// OF2-P, a PyroWave session: what the HUD's Stats read (the same published session the
    /// driver's `stats` reads) names PyroWave, with a decoded frame rate and a bitrate, and the
    /// session never left WebTransport. Sampled until both figures are in (5 s).
    fn pyrowave_stats_checks(&mut self, run: &mut Run) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut stats = Value::Null;
        let mut hud_codec = Value::Null;
        while Instant::now() < deadline {
            let state = self.state(run)?;
            stats = state["stats"].clone();
            hud_codec = state["screen"]["props"]["hud"]["rows"]
                .as_array()
                .and_then(|rows| rows.iter().find(|row| row["label"] == json!("Codec")))
                .map_or(Value::Null, |row| row["value"].clone());
            let fps = stats["decoded_fps"].as_f64().unwrap_or(0.0);
            let kbps = stats["bitrate_now_kbps"].as_f64().unwrap_or(0.0);
            if fps > 0.0 && kbps > 0.0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let fps = stats["decoded_fps"].as_f64().unwrap_or(0.0);
        let kbps = stats["bitrate_now_kbps"].as_f64().unwrap_or(0.0);
        run.criterion(
            "hud_stats_pyrowave",
            Some(
                stats["codec"] == json!("pyrowave")
                    && (hud_codec.is_null() || hud_codec == json!("PyroWave"))
                    && fps > 0.0
                    && kbps > 0.0,
            ),
            json!({"codec": stats["codec"], "hud_codec": hud_codec, "decoded_fps": fps,
                   "bitrate_now_kbps": kbps}),
            json!("codec PyroWave, a decoded frame rate and a bitrate"),
        );
        run.criterion(
            "stayed_on_webtransport",
            Some(stats["transport_fallback"].is_null()),
            stats["transport_fallback"].clone(),
            json!(null),
        );
        Ok(())
    }

    /// OF2-P, the fallback: the launch was planned onto WebTransport and its handshake failed
    /// (offline: fake-quasar's `pyrowave_pin_mismatch`), so the engine went to WebRTC on its own,
    /// the stream plays, and a note over the picture says so without stopping it.
    fn fallback_checks(&mut self, run: &mut Run, playing: &Value) -> Result<(), String> {
        let stats = &playing["stats"];
        run.criterion(
            "fell_back_to_webrtc",
            Some(stats["transport_fallback"].is_string() && stats["codec"] != json!("pyrowave")),
            json!({"transport_fallback": stats["transport_fallback"], "codec": stats["codec"]}),
            json!("a fallback reason, and not PyroWave"),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut alert = Value::Null;
        while Instant::now() < deadline && alert.is_null() {
            let state = self.state(run)?;
            alert = state["screen"]["props"]["hud"]["alerts"]
                .as_array()
                .and_then(|alerts| alerts.iter().find(|a| a["kind"] == json!("transport")))
                .cloned()
                .unwrap_or(Value::Null);
            if alert.is_null() {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        self.shot(run, "fallback-note");
        run.criterion(
            "fallback_note_shown",
            Some(alert["tone"] == json!("warning")),
            alert.clone(),
            json!("a warning over the picture"),
        );
        // Non-blocking: the note goes by itself (`hud::FALLBACK_NOTE_MS`, 8 s) and the stream
        // plays on under it.
        let deadline = Instant::now() + Duration::from_secs(12);
        let mut gone = false;
        let mut phase = Value::Null;
        while Instant::now() < deadline && !gone {
            let state = self.state(run)?;
            phase = state["phase"].clone();
            gone = !state["screen"]["props"]["hud"]["alerts"]
                .as_array()
                .is_some_and(|alerts| alerts.iter().any(|a| a["kind"] == json!("transport")));
            if !gone {
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        run.criterion(
            "fallback_note_cleared",
            Some(gone && phase == json!("playing")),
            json!({"gone": gone, "phase": phase}),
            json!("gone by itself, the stream still playing"),
        );
        Ok(())
    }

    fn codec_as_picked(wanted: &str, negotiated: &str) -> bool {
        let negotiated = negotiated.to_ascii_lowercase();
        wanted == "auto"
            || negotiated.contains(match wanted {
                "hevc" => "265",
                "h264" => "264",
                other => other,
            })
            || (wanted == "hevc" && negotiated.contains("hevc"))
    }

    /// Launch `app` from its launch options with the codec row `codec` picked (`hevc`, `av1`,
    /// `h264`, `auto`), the rest of the draft as the panel proposes it: the page, Change, the
    /// codec row, Play now. The Play now act's answer, as the plain `play` act's would be.
    fn play_with_codec(&mut self, run: &mut Run, app: &str, codec: &str) -> Result<Value, String> {
        let (_, _) = self.open_game(run, app, Duration::from_secs(30))?;
        let state = self.library_act(
            run,
            json!({"kind": "click", "target": "game.settings.change"}),
        )?;
        let panel = Self::panel(&state);
        if !panel.is_object() {
            return Err("the launch options did not open".into());
        }
        let row = format!("game.options.codec.{codec}");
        if !Self::enabled_rows(&panel, "codec").contains(&row) {
            let offered = Self::enabled_rows(&panel, "codec").join(", ");
            let _ = self.library_act(
                run,
                json!({"kind": "click", "target": "game.options.cancel"}),
            );
            return Err(format!(
                "the launch options offer no enabled {codec} row (offered: {offered})"
            ));
        }
        let state = self.library_act(run, json!({"kind": "click", "target": row}))?;
        run.observed
            .insert("picked".into(), Self::panel(&state)["spec"].clone());
        self.act(
            run,
            json!({"kind": "click", "target": "game.options.launch"}),
        )
    }

    /// `state`'s `focused`, polled until it is `want` or `within` passes (focus moves on the frame
    /// after the act that asked for it); the last answer.
    fn focused_within(
        &mut self,
        run: &mut Run,
        want: &str,
        within: Duration,
    ) -> Result<Option<String>, String> {
        let deadline = Instant::now() + within;
        loop {
            let state = self.state(run)?;
            let focused = state["focused"].as_str().map(str::to_owned);
            if focused.as_deref() == Some(want) || Instant::now() >= deadline {
                return Ok(focused);
            }
            let _ = self.wait_event(run, Duration::from_millis(50), |_| None::<()>);
        }
    }

    /// The library's art: every tile shows its art or its placeholder within `settle_s`; then a
    /// second visit (Home and back, the app still running, so the art is in memory) paints every
    /// image as a cache hit within `hit_budget_ms` of the library's first painted frame.
    fn artwork(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let settle = Duration::from_secs_f64(entry.number("settle_s", 2.0));
        let budget_ms = entry.number("hit_budget_ms", 300.0);
        self.go_to_library(run, Duration::from_secs(20))?;
        if !self.wait_for(run, json!({"screen": "library"}), Duration::from_secs(20))? {
            return Err("the library is not on screen".into());
        }
        // The first visit: from the library's first painted rows (or now, if they were painted
        // before this scenario) until no tile is a skeleton.
        let started = Instant::now();
        let settled = self.wait_for(run, json!({"art_settled": true}), settle)?;
        let first_settle_ms = started.elapsed().as_secs_f64() * 1000.0;
        let state = self.state(run)?;
        let shown = Self::art_counts(&state);
        run.observed.insert(
            "first_visit".into(),
            json!({
                "shown": shown,
                "settled_within_ms": settled.then(|| (first_settle_ms * 10.0).round() / 10.0),
            }),
        );
        run.criterion(
            "art_or_placeholder_in_time",
            Some(settled),
            json!(shown),
            json!(format!(
                "every tile art or placeholder within {} s",
                settle.as_secs_f64()
            )),
        );
        run.criterion(
            "art_drawn",
            Some(shown["image"].as_u64().unwrap_or(0) > 0),
            json!(shown["image"]),
            json!(">= 1 tile with its image"),
        );
        self.shot(run, "library-art");

        // The second visit.
        self.act(run, json!({"kind": "navigate", "to": "home"}))?;
        if !self.wait_for(run, json!({"screen": "home"}), Duration::from_secs(5))? {
            return Err("Home did not come on screen".into());
        }
        let mark = run.seen.len();
        self.act(run, json!({"kind": "navigate", "to": "library"}))?;
        let settled_again = self.wait_for(run, json!({"art_settled": true}), settle)?;
        // The paint stamps come a frame after the paint: wait for them, until none has come for
        // 200 ms (at most 2 s). Only rows on screen report a paint; an off-screen row showing art
        // already in memory does not, so the first visit's image count is not the target.
        let is_paint = |event: &&Value| event["event"] == json!("art_paint");
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut last = (0, Instant::now());
        loop {
            let count = run.seen[mark..].iter().filter(is_paint).count();
            if count != last.0 {
                last = (count, Instant::now());
            } else if count > 0 && last.1.elapsed() >= Duration::from_millis(200) {
                break;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || self.pilot.is_closed() {
                break;
            }
            self.pump(run);
            if let Some(event) = self.pilot.next_event(left.min(Duration::from_millis(50))) {
                self.record(run, event);
            }
        }
        let visit: Vec<Value> = run.seen[mark..].to_vec();
        let shown_at = visit
            .iter()
            .find(|event| event["event"] == json!("screen") && event["kind"] == json!("library"))
            .and_then(|event| event["t_ms"].as_f64());
        let paints: Vec<&Value> = visit
            .iter()
            .filter(|event| event["event"] == json!("art_paint"))
            .collect();
        let hits = paints.iter().filter(|p| p["cache"] == json!("hit")).count();
        let after: Vec<f64> = paints
            .iter()
            .filter_map(|p| Some(p["t_ms"].as_f64()? - shown_at?))
            .collect();
        let max_after = after
            .iter()
            .copied()
            .fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))));
        run.observed.insert(
            "second_visit".into(),
            json!({
                "paints": paints.len(),
                "hits": hits,
                "library_painted_t_ms": shown_at,
                "art_after_library_ms": after,
                "max_art_after_library_ms": max_after,
                "cache": "memory: the app kept running between visits",
            }),
        );
        run.criterion(
            "second_visit_settled",
            Some(settled_again),
            json!(settled_again),
            json!(true),
        );
        run.criterion(
            "second_visit_cache_hit",
            Some(!paints.is_empty() && hits == paints.len()),
            json!(format!("{hits} hits of {} paints", paints.len())),
            json!("every image painted a hit (at least one)"),
        );
        run.criterion(
            "art_visible_on_hit_in_budget",
            max_after.map(|max| max <= budget_ms),
            json!(max_after),
            json!(format!("<= {budget_ms} ms after the library's paint")),
        );
        self.shot(run, "library-art-second-visit");
        Ok(())
    }

    /// `{"image": n, "placeholder": n, "skeleton": n}` from `state`'s `art`.
    fn art_counts(state: &Value) -> Value {
        let mut counts = Map::new();
        for kind in ["image", "placeholder", "skeleton"] {
            counts.insert(kind.into(), json!(0));
        }
        if let Some(art) = state["art"].as_object() {
            for kind in art.values().filter_map(Value::as_str) {
                let n = counts.get(kind).and_then(Value::as_u64).unwrap_or(0);
                counts.insert(kind.into(), json!(n + 1));
            }
        }
        Value::Object(counts)
    }

    /// The app `param` names among the library's items: an id, an exact name, `first`, or
    /// `default` (`PHOTON_E2E_APP`, else the first).
    fn pick_app(state: &Value, param: &str) -> Result<(String, String), String> {
        let items = state["screen"]["props"]["items"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if items.is_empty() {
            return Err("the library lists no app".into());
        }
        let wanted = match param {
            "default" => std::env::var(creds::APP).ok().filter(|v| !v.is_empty()),
            "first" => None,
            other => Some(other.to_owned()),
        };
        let found = match &wanted {
            None => items.first(),
            Some(wanted) => items.iter().find(|item| {
                item["id"].as_str() == Some(wanted.as_str())
                    || item["name"].as_str() == Some(wanted.as_str())
            }),
        }
        .ok_or_else(|| format!("no app \"{}\" in the library", wanted.unwrap_or_default()))?;
        Ok((
            found["id"].as_str().unwrap_or("").to_owned(),
            found["name"].as_str().unwrap_or("").to_owned(),
        ))
    }

    /// Wait for the library on screen and pick the app.
    fn launchable(&mut self, run: &mut Run, param: &str) -> Result<(String, String), String> {
        self.go_to_library(run, Duration::from_secs(20))?;
        if !self.wait_for(run, json!({"screen": "library"}), Duration::from_secs(20))? {
            return Err("the library is not on screen".into());
        }
        let mut state = self.state(run)?;
        if state["screen"]["props"]["items"]
            .as_array()
            .is_none_or(Vec::is_empty)
        {
            // Still loading (no `library` scenario ran first): the first library with rows.
            self.wait_for(
                run,
                json!({"event": "library_visible"}),
                Duration::from_secs(20),
            )?;
            state = self.state(run)?;
        }
        let picked = Self::pick_app(&state, param)?;
        run.observed
            .insert("app".into(), json!({"id": picked.0, "name": picked.1}));
        Ok(picked)
    }

    fn launch_hold(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let hold = Duration::from_secs_f64(entry.number("hold_s", 60.0));
        let every = Duration::from_secs_f64(entry.number("screenshot_every_s", 10.0));
        let step_timeout = Duration::from_secs_f64(entry.number("step_timeout_s", 60.0));
        let frames = entry.whole("frames_at_least", 30);
        let (app_id, _) = self.launchable(run, entry.text("app").unwrap_or("first"))?;
        // Offline, the fake's launch scenario for this Play (`paced_steps`: each loader signal
        // on its own, so `timings.json` times each step's signal to its paint).
        let fake = match (entry.text("fake_launch"), self.args.mode) {
            (Some(launch), Mode::Offline) => {
                let api = self
                    .api
                    .clone()
                    .ok_or("no API token for the fake's control API")?;
                let body = json!({"launch": launch});
                api.fake_scenario(&body)?;
                run.observed.insert("fake_scenario".into(), body);
                Some(api)
            }
            _ => None,
        };
        let codec = entry.text("codec").map(str::to_owned);
        let launched = match &codec {
            // Through the launch options, so the session streams the codec the plan names.
            Some(codec) => self.play_with_codec(run, &app_id, codec),
            None => self.act(run, json!({"kind": "play", "app_id": app_id})),
        };
        let played = match launched {
            Ok(played) => played,
            Err(error) => {
                if let Some(api) = &fake {
                    let _ = api.fake_scenario(&json!({"launch": "ok"}));
                }
                return Err(error);
            }
        };
        let play_t_ms = played["t_ms"].as_i64().unwrap_or(0);
        if self.wait_for(run, json!({"screen": "session"}), Duration::from_secs(10))? {
            self.shot(run, "00-play");
        }

        // Each loader step, in order, with a picture; a problem ends the wait.
        let mut problem: Option<Value> = None;
        let mut step_ms: Vec<Option<i64>> = Vec::new();
        for (index, step) in [
            "signaling_open",
            "pc_connected",
            "first_frame",
            "input_open",
        ]
        .iter()
        .enumerate()
        {
            let name = format!("loader.{step}");
            let seen = if problem.is_some() {
                None
            } else {
                self.wait_event(run, step_timeout, |event| {
                    if event["event"] == json!(name) {
                        Some(Ok(event["t_ms"].as_i64().unwrap_or(0) - play_t_ms))
                    } else if event["event"] == json!("problem") && event["kind"] != json!("none") {
                        Some(Err(event.clone()))
                    } else {
                        None
                    }
                })
            };
            let reached = match seen {
                Some(Ok(t_ms)) => {
                    self.shot(run, &format!("{:02}-{step}", index + 1));
                    Some(t_ms)
                }
                Some(Err(event)) => {
                    problem = Some(event);
                    None
                }
                None => None,
            };
            step_ms.push(reached);
            run.criterion(
                &name,
                Some(reached.is_some()),
                reached.map_or(Value::Null, |ms| json!({"ms_after_play": ms})),
                json!(format!("within {} s", step_timeout.as_secs())),
            );
        }
        // The session was created long since: later launches get the fake's usual one.
        if let Some(api) = &fake {
            api.fake_scenario(&json!({"launch": "ok"}))?;
        }
        // The loader's four steps arrive in its order (each stamped when it was painted).
        if step_ms.iter().all(Option::is_some) {
            let times: Vec<i64> = step_ms.iter().flatten().copied().collect();
            run.criterion(
                "loader_steps_in_order",
                Some(times.windows(2).all(|pair| pair[0] <= pair[1])),
                json!(times),
                json!("signaling_open <= pc_connected <= first_frame <= input_open"),
            );
        }
        // Under the loader the host's sound is held (the web client's holdAudio), from the events: a
        // fast host is through every step before a look at the state could be taken.
        let launch = since(&run.seen, play_t_ms);
        // Said in different looks of the app, so either may come first; with the last step's signal
        // every change of the hold before it has been said too.
        for name in ["loader.revealed", "signal.input_open"] {
            self.wait_seen(run, launch, Duration::from_secs(5), |event| {
                (event["event"] == json!(name) || is_problem(event)).then_some(())
            });
        }
        let sound = sound_hold(&run.seen[launch..]);
        if let (None, Some(why)) = (sound.pass, &sound.note) {
            run.notes
                .push(format!("loader_audio_held was not measured: {why}"));
        }
        run.criterion(
            "loader_audio_held",
            sound.pass,
            sound.observed,
            json!("no engine attached without the hold until every step of the loader has come"),
        );
        if let Some(problem) = &problem {
            run.observed.insert("problem".into(), problem.clone());
            self.shot(run, "problem");
            return Ok(());
        }
        let flowing = self.wait_for(
            run,
            json!({"frames_at_least": frames}),
            Duration::from_secs(15),
        )?;
        // The handoff lets the sound play.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut audio = Value::Null;
        while Instant::now() < deadline {
            let state = self.state(run)?;
            audio = state["audio_hold"].clone();
            if state["loader"].is_null() && audio["held"] == json!(false) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        run.criterion(
            "audio_released_at_handoff",
            Some(audio["held"] == json!(false) && audio["engine"] != json!(true)),
            json!({"audio_hold": audio}),
            json!("released once the picture shows"),
        );
        let state = self.sample(run)?;
        run.criterion(
            "frames_flowing",
            Some(flowing),
            state["stats"]["frames_in_window"].clone(),
            json!(format!(">= {frames} in the stream-health window")),
        );
        let expect_fallback = entry.flag("expect_fallback", false);
        if expect_fallback {
            self.fallback_checks(run, &state)?;
        } else if let Some(codec) = &codec {
            let negotiated = state["stats"]["codec"].as_str().unwrap_or("");
            run.criterion(
                "codec_as_picked",
                Some(Self::codec_as_picked(codec, negotiated)),
                state["stats"]["codec"].clone(),
                json!(format!("the session streams {codec}")),
            );
            if codec == "pyrowave" {
                self.pyrowave_stats_checks(run)?;
            }
        }

        // The hold: a picture every `every`, a stats sample every 2 s, events throughout.
        let started = Instant::now();
        let mut next_shot = started + every;
        let mut next_sample = started + Duration::from_secs(2);
        let end = started + hold;
        let mut left_playing: Option<Value> = None;
        while Instant::now() < end && left_playing.is_none() {
            let next = next_shot.min(next_sample).min(end);
            let within = next.saturating_duration_since(Instant::now());
            left_playing = self.wait_event(run, within, |event| {
                let phase = event["phase"].as_str();
                (event["event"] == json!("phase") && phase != Some("playing"))
                    .then(|| event.clone())
            });
            let now = Instant::now();
            if now >= next_sample {
                self.sample(run)?;
                next_sample = now + Duration::from_secs(2);
            }
            if now >= next_shot && now < end {
                let at = (now - started).as_secs();
                self.shot(run, &format!("hold-{at:03}s"));
                next_shot += every;
            }
        }
        let state = self.sample(run)?;
        self.shot(run, "hold-end");
        let held = left_playing.is_none() && state["phase"] == json!("playing");
        run.criterion(
            "held_playing",
            Some(held),
            json!({"phase": state["phase"], "held_s": started.elapsed().as_secs()}),
            json!(format!("playing for {} s", hold.as_secs())),
        );
        if entry.flag("verdict", false) {
            self.fetch_verdict(run, state["session_id"].as_str())?;
        }
        Ok(())
    }

    /// U8, the in-stream HUD over a playing session (launched first when none plays): the pill
    /// at rest; capture (nothing of the HUD listed or drawn but the alerts) and the release
    /// chord; the summon (`summon_ms`, from the act to the painted bar, ≤ 100 ms); each shelf
    /// section; a display change (the fake logs the `PATCH`); a switch of game (the loader's scene,
    /// then the new app: `swap_ms`); close. A picture of each state.
    /// Switch game's covers come through the artwork cache (an image where the app has art);
    /// Performance's four cards carry their 1 Hz samples and the frame rate reads the stream's
    /// decoded rate; offline, the glyph reads each of the fake link's levels (its bars and the
    /// level named), with a picture of each.
    fn hud_owner_checks(&mut self, run: &mut Run, signal_levels: bool) -> Result<(), String> {
        let hud = |state: &Value| state["screen"]["props"]["hud"].clone();
        self.act(run, json!({"target": "hud.tab.games", "kind": "click"}))?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut art = Value::Null;
        while Instant::now() < deadline {
            self.wait_for(run, json!({"frame_painted": true}), Duration::from_secs(2))?;
            art = self.state(run)?["hud_art"].clone();
            let images = art
                .as_object()
                .map_or(0, |kinds| kinds.values().filter(|k| *k == "image").count());
            if images > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let images = art
            .as_object()
            .map_or(0, |kinds| kinds.values().filter(|k| *k == "image").count());
        run.criterion(
            "hud_games_art",
            Some(images > 0),
            json!({"hud_art": art}),
            json!("covers drawn from the artwork cache (at least one image)"),
        );
        self.shot(run, "hud-10-games-art");

        self.act(run, json!({"target": "hud.tab.stats", "kind": "click"}))?;
        // Three seconds of 1 Hz samples.
        std::thread::sleep(Duration::from_millis(3_200));
        let state = self.state(run)?;
        let cards = hud(&state)["cards"].clone();
        let samples: Vec<usize> = cards
            .as_array()
            .map(|cards| {
                cards
                    .iter()
                    .map(|card| card["samples"].as_array().map_or(0, Vec::len))
                    .collect()
            })
            .unwrap_or_default();
        run.criterion(
            "hud_stats_graphs",
            Some(samples.len() == 4 && samples.iter().all(|n| *n >= 2)),
            json!({"samples": samples, "labels": cards.as_array().map(|c| c.iter().map(|c| c["label"].clone()).collect::<Vec<_>>())}),
            json!("four cards, each with at least two 1 Hz samples"),
        );
        let decoded = state["stats"]["decoded_fps"].as_f64();
        let shown = cards[0]["value"]
            .as_str()
            .and_then(|v| v.parse::<f64>().ok());
        let stream_fps = state["stats"]["fps"].as_f64();
        run.criterion(
            "hud_fps_is_the_stream",
            Some(shown.is_some() && decoded.is_some_and(|d| shown.is_some_and(|s| (s - d).abs() <= 1.0))
                && stream_fps.is_some_and(|f| shown.is_some_and(|s| (s - f).abs() <= f * 0.1))),
            json!({"card": shown, "decoded_fps": decoded, "stream_fps": stream_fps, "present_fps": state["stats"]["present_fps"]}),
            json!("the card reads the decoded rate, within 10 % of the stream's"),
        );
        self.shot(run, "hud-11-stats-graphs");

        // The fake link moves the fake engine's numbers only: a session on the real engine
        // (WebTransport offline) reads its own link and leaves the glyph to it.
        if self.args.mode != Mode::Offline || !signal_levels {
            return Ok(());
        }
        // The glyph at each level of the fake link; the HUD at rest shows it on the bar.
        let mut levels = serde_json::Map::new();
        let mut all = true;
        for (link, bars) in [("good", 3), ("fair", 2), ("poor", 1), ("excellent", 4)] {
            self.pilot
                .request(
                    json!({"cmd": "fake_link", "link": link}),
                    Duration::from_secs(5),
                )
                .map_err(|error| format!("fake_link: {}", short(&error)))?;
            let deadline = Instant::now() + Duration::from_secs(6);
            let mut seen = Value::Null;
            while Instant::now() < deadline {
                seen = hud(&self.state(run)?)["signal"].clone();
                if seen == json!(link) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            all &= seen == json!(link);
            levels.insert(link.into(), json!({"signal": seen, "bars": bars}));
            self.shot(run, &format!("hud-12-signal-{link}"));
        }
        run.criterion(
            "hud_signal_levels",
            Some(all),
            Value::Object(levels),
            json!("the glyph reads good, fair, poor and excellent as the fake link moves"),
        );
        Ok(())
    }

    fn hud(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let summon_budget = entry.number("summon_budget_ms", 100.0);
        let summon_fail = entry.number("summon_fail_ms", 250.0);
        let swap_timeout = Duration::from_secs_f64(entry.number("swap_timeout_s", 20.0));
        let state = self.state(run)?;
        if state["phase"] != json!("playing") {
            let (app_id, _) = self.launchable(run, entry.text("app").unwrap_or("first"))?;
            self.act(run, json!({"kind": "play", "app_id": app_id}))?;
            if !self.wait_playing(run, Duration::from_secs(60))? {
                return Err("the session never played".into());
            }
        }
        let hud = |state: &Value| state["screen"]["props"]["hud"].clone();
        let level = |state: &Value| hud(state)["level"].as_str().unwrap_or("").to_owned();
        let state = self.state(run)?;
        run.observed.insert("rest".into(), json!(level(&state)));
        self.shot(run, "hud-00-rest");

        // Captured (playback captures on its own; else the HUD's capture button): no HUD control
        // listed, nothing of it drawn over the picture.
        let already = state["screen"]["props"]["captured"] == json!(true);
        if already
            || self
                .act(run, json!({"target": "hud.capture", "kind": "click"}))
                .is_ok()
        {
            self.wait_for(run, json!({"frame_painted": true}), Duration::from_secs(2))?;
            let state = self.state(run)?;
            let captured = state["screen"]["props"]["captured"] == json!(true);
            let listed: Vec<String> = state["elements"]
                .as_array()
                .map(|elements| {
                    elements
                        .iter()
                        .filter_map(|element| element["id"].as_str())
                        .filter(|id| id.starts_with("hud.") || *id == "session.end")
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            if captured {
                self.shot(run, "hud-01-captured");
                run.criterion(
                    "hud_zero_chrome_captured",
                    Some(level(&state) == "hidden" && listed.is_empty()),
                    json!({"level": level(&state), "listed": listed}),
                    json!("hidden, no HUD control listed"),
                );
                // The release chord, through core's router (⌃⌥⇧Z: keycode 6 with the flags).
                let chord = 0x0004_0000_u64 | 0x0008_0000 | 0x0002_0000;
                for pressed in [true, false] {
                    let _ = self.pilot.request(
                        json!({"cmd": "input", "key": {"keycode": 6, "pressed": pressed, "flags": chord}}),
                        Duration::from_secs(5),
                    );
                }
                self.wait_for(run, json!({"frame_painted": true}), Duration::from_secs(2))?;
                let state = self.state(run)?;
                run.criterion(
                    "hud_release_chord",
                    Some(state["screen"]["props"]["captured"] == json!(false)),
                    state["screen"]["props"]["captured"].clone(),
                    json!("released"),
                );
            } else {
                run.criterion(
                    "hud_capture_engaged",
                    Some(false),
                    state["screen"]["props"]["captured"].clone(),
                    json!("captured after the HUD's capture"),
                );
            }
        } else {
            run.criterion(
                "hud_capture_engaged",
                Some(false),
                Value::Null,
                json!("the HUD's capture takes a press"),
            );
        }

        // The summon: the act to the painted bar. The bar is §6's 100 ms; a loaded test Mac adds
        // its own delay, so the step fails only past `summon_fail_ms` and the real figure is
        // recorded either way (`observed.summon_ms`, `timings.json`'s acts).
        let from = run.seen.len();
        let summoned = self.act(run, json!({"kind": "hud"}))?;
        let summon_ms = self.wait_seen(run, from, Duration::from_secs(5), |event| {
            (event["event"] == json!("hud") && event["summon_ms"].is_number())
                .then(|| event["summon_ms"].as_f64().unwrap_or(f64::MAX))
        });
        run.criterion(
            "hud_summon_ms",
            Some(summon_ms.is_some_and(|ms| ms <= summon_fail)),
            json!({"summon_ms": summon_ms, "answer": summoned["hud"], "bar_ms": summon_budget}),
            json!(format!(
                "<= {summon_fail} ms (the bar is {summon_budget} ms)"
            )),
        );
        if let Some(ms) = summon_ms {
            run.observed.insert("summon_ms".into(), json!(ms));
        }
        self.shot(run, "hud-02-bar");

        // A controller drives the summoned HUD (the pilot's synthetic pad, read by the UI's poll):
        // RB opens the next section, B steps back to the bar. The pad then goes away.
        let pad =
            |buttons: Value| json!({"cmd": "input", "gamepad": {"id": 90, "buttons": buttons}});
        let pressed = |this: &mut Self, button: &str| {
            // The UI's poll runs every 500 ms with no pad and every 16 ms with one: the pad rests
            // long enough to be seen first, and each state holds for a few polls.
            for (buttons, hold_ms) in [
                (json!({}), 700),
                (json!({ (button): 1 }), 250),
                (json!({}), 250),
            ] {
                let _ = this.pilot.request(pad(buttons), Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(hold_ms));
            }
        };
        pressed(self, "right_shoulder");
        let state = self.state(run)?;
        let section = hud(&state)["tab"].clone();
        pressed(self, "east");
        let state = self.state(run)?;
        run.criterion(
            "hud_controller_drives",
            Some(section == json!("games") && level(&state) == "bar"),
            json!({"after_rb": section, "after_b": level(&state)}),
            json!("RB: games; B: back to the bar"),
        );
        let _ = self.pilot.request(
            json!({"cmd": "input", "gamepad_removed": {"id": 90}}),
            Duration::from_secs(5),
        );

        for (index, tab) in ["games", "input", "stats", "display"].iter().enumerate() {
            let from = run.seen.len();
            self.act(
                run,
                json!({"target": format!("hud.tab.{tab}"), "kind": "click"}),
            )?;
            // The section painted (the pilot's `hud` event is stamped at paint), then its picture.
            let painted = self
                .wait_seen(run, from, Duration::from_secs(2), |event| {
                    (event["event"] == json!("hud") && event["tab"] == json!(tab)).then_some(())
                })
                .is_some();
            if !painted {
                run.notes
                    .push(format!("no painted hud event for the {tab} section"));
            }
            let state = self.state(run)?;
            run.criterion(
                &format!("hud_shelf_{tab}"),
                Some(level(&state) == "shelf" && hud(&state)["tab"] == json!(tab)),
                json!({"level": level(&state), "tab": hud(&state)["tab"]}),
                json!(format!("shelf, {tab}")),
            );
            self.shot(run, &format!("hud-{:02}-{tab}", index + 3));
            // The open HUD never covers the picture: once the picture has made room (it moves
            // over `dur-fade`), it is scaled, centred in what the HUD leaves, and clear of it.
            let video = self.settled_video(run)?;
            let made_room = video_made_room(&video);
            run.criterion(
                &format!("hud_video_room_{tab}"),
                Some(made_room.is_ok()),
                json!({"video": video, "why": made_room.err()}),
                json!(
                    "centred in the room, never scaled up, not meeting the HUD; the layer holds it"
                ),
            );
            if index == 0 {
                run.observed.insert("video_open".into(), video);
            }
        }

        // Owner review 2026-11-26: Switch game draws covers, Performance draws graphs, the
        // connection glyph follows the link.
        self.hud_owner_checks(run, entry.flag("signal_levels", true))?;

        // A display change: the second render size, logged by the fake as the PATCH (Display
        // open again: the checks above left Stats open).
        self.act(run, json!({"target": "hud.tab.display", "kind": "click"}))?;
        self.wait_for(run, json!({"frame_painted": true}), Duration::from_secs(2))?;
        let state = self.state(run)?;
        if let Some(render) = hud(&state)["render_choices"][1]["id"].as_str() {
            let render = render.to_owned();
            self.act(run, json!({"target": render, "kind": "click"}))?;
            // Only the fake logs requests: against a lab server this is not judged.
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut patched = None;
            let mut logged = false;
            while Instant::now() < deadline && patched.is_none() {
                let log = self.api.as_ref().and_then(|api| api.fake_requests().ok());
                logged |= log.is_some();
                patched = log.and_then(|log| {
                    log.into_iter().find(|request| {
                        request["method"] == json!("PATCH")
                            && request["path"]
                                .as_str()
                                .is_some_and(|path| path.ends_with("/display"))
                    })
                });
                if !logged {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            run.criterion(
                "hud_display_patched",
                logged.then(|| patched.as_ref().is_some_and(|r| r["status"] == json!(202))),
                patched.map_or(
                    Value::Null,
                    |r| json!({"status": r["status"], "body": r["body"]}),
                ),
                json!("PATCH /v1/sessions/{id}/display, 202"),
            );
            self.shot(run, "hud-07-display-changed");
        }

        // Switch game: the loader's scene over the target, then the new app.
        self.act(run, json!({"target": "hud.tab.games", "kind": "click"}))?;
        let state = self.state(run)?;
        let target = hud(&state)["games"]
            .as_array()
            .and_then(|games| games.iter().find(|game| game["current"] == json!(false)))
            .and_then(|game| game["app_id"].as_str())
            .map(str::to_owned);
        if let Some(target) = target {
            let swapped = self.act(
                run,
                json!({"target": format!("hud.games.{target}"), "kind": "click"}),
            )?;
            let asked_ms = swapped["t_ms"].as_i64().unwrap_or(0);
            self.wait_for(run, json!({"frame_painted": true}), Duration::from_secs(2))?;
            self.shot(run, "hud-08-swap-loader");
            let started = Instant::now();
            let mut landed = None;
            while started.elapsed() < swap_timeout {
                let state = self.state(run)?;
                if state["app_id"] == json!(target) && hud(&state)["swap"].is_null() {
                    landed = Some(state["t_ms"].as_i64().unwrap_or(0) - asked_ms);
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            run.criterion(
                "hud_swap_landed",
                Some(landed.is_some()),
                json!({"swap_ms": landed, "to": target}),
                json!(format!("the new app within {} s", swap_timeout.as_secs())),
            );
            if let Some(ms) = landed {
                run.observed.insert("swap_ms".into(), json!(ms));
            }
            self.shot(run, "hud-09-swapped");
        } else {
            run.notes.push("no other game to switch to".into());
        }

        // The open and close transitions' frames (the picture moving into and out of the HUD's
        // room over the pilot's `video.duration_ms`), at the display's own rate: at most
        // `TRANSITION_SLOW_FRAMES_ALLOWED` frame later than `TRANSITION_BUDGET_REFRESHES`
        // refreshes, the count reported.
        let state = self.state(run)?;
        let refresh_hz = state["window"]["refresh_hz"]
            .as_f64()
            .unwrap_or(DEFAULT_REFRESH_HZ);
        let duration_ms = state["video"]["duration_ms"].as_f64().unwrap_or_default();
        if !matches!(level(&state).as_str(), "pill" | "hidden") {
            self.act(run, json!({"kind": "hud"}))?;
            self.room_settled(run, duration_ms)?;
        }
        let opening =
            self.transition_frames(run, json!({"kind": "hud"}), refresh_hz, duration_ms)?;
        let closing =
            self.transition_frames(run, json!({"kind": "hud"}), refresh_hz, duration_ms)?;
        let budget = TRANSITION_BUDGET_REFRESHES * 1000.0 / refresh_hz.max(1.0);
        // Under Reduce Motion a transition is instant: one frame, nothing to pace.
        let instant = state["video"]["reduce_motion"] == json!(true);
        let fine = |report: &Value| {
            report["moved"] == json!(true)
                && (instant || report["frames"].as_u64().unwrap_or(0) >= TRANSITION_MIN_FRAMES)
                && report["over_budget"].as_u64().unwrap_or(u64::MAX)
                    <= TRANSITION_SLOW_FRAMES_ALLOWED
        };
        run.criterion(
            "hud_transition_frames",
            Some(fine(&opening) && fine(&closing)),
            json!({"open": opening, "close": closing, "budget_ms": budget}),
            json!(format!(
                "a room motion started; at most {TRANSITION_SLOW_FRAMES_ALLOWED} painted interval \
                 over {budget:.2} ms ({TRANSITION_BUDGET_REFRESHES} refreshes at {refresh_hz} Hz)"
            )),
        );
        run.observed.insert(
            "transition_frames".into(),
            json!({"open": opening, "close": closing}),
        );

        self.hud_escape(run)?;

        // Close: back to rest. The picture is whole again once it has moved back.
        if level(&self.state(run)?) != "pill" && self.act(run, json!({"kind": "hud"})).is_ok() {
            self.act(run, json!({"target": "hud.close", "kind": "click"}))
                .ok();
        }
        let state = self.state(run)?;
        run.criterion(
            "hud_closed",
            Some(matches!(level(&state).as_str(), "pill" | "hidden")),
            json!(level(&state)),
            json!("pill or hidden"),
        );
        let video = self.settled_video(run)?;
        let whole = video_whole(&video);
        run.criterion(
            "hud_video_whole_closed",
            Some(whole.is_ok()),
            json!({"video": video, "why": whole.err()}),
            json!("the fitted box is the whole region, and the layer holds it"),
        );
        run.observed.insert("video_closed".into(), video);
        self.shot(run, "hud-10-closed");
        Ok(())
    }

    /// Escape (a real key through the window) steps back and never ends the session: shelf to bar,
    /// bar to rest.
    fn hud_escape(&mut self, run: &mut Run) -> Result<(), String> {
        let level = |state: &Value| {
            let hud = &state["screen"]["props"]["hud"];
            hud["level"].as_str().unwrap_or("").to_owned()
        };
        let session_before = self.state(run)?["session_id"].clone();
        let from = run.seen.len();
        if !matches!(level(&self.state(run)?).as_str(), "bar" | "shelf") {
            self.act(run, json!({"kind": "hud"}))?;
        }
        if level(&self.state(run)?) != "shelf" {
            self.act(run, json!({"target": "hud.tab.stats", "kind": "click"}))?;
            // A person sees the section before they press Escape, so the first one waits until it
            // is painted (the `hud` event is stamped at paint). Sent in the very frame that opens
            // the menu, the key is lost: a known fault (#511), which this scenario met on a hosted
            // Mac (`["shelf", "bar"]`). `tests/frame_keys.rs` holds that case.
            let painted = self.wait_seen(run, from, PAINT_TIMEOUT, |event| {
                (event["event"] == json!("hud") && event["level"] == json!("shelf")).then_some(())
            });
            if painted.is_none() {
                run.notes
                    .push("no painted hud event for the section before Escape".into());
            }
        }
        let mut steps = Vec::new();
        for _ in 0..ESCAPE_STEPS {
            self.act(run, json!({"kind": "escape"}))?;
            self.wait_for(run, json!({"frame_painted": true}), PAINT_TIMEOUT)?;
            steps.push(json!(level(&self.state(run)?)));
        }
        let state = self.state(run)?;
        run.criterion(
            "hud_escape_steps_back",
            Some(
                steps == vec![json!("bar"), json!("pill")]
                    && state["session_id"] == session_before
                    && state["phase"] == json!("playing"),
            ),
            json!({"steps": steps, "session": state["session_id"], "phase": state["phase"]}),
            json!("bar, then pill; the same session still playing"),
        );
        Ok(())
    }

    /// Wait for the picture's room to come to rest (the pilot's `room_settled`), at most a few
    /// motions long.
    fn room_settled(&mut self, run: &mut Run, duration_ms: f64) -> Result<bool, String> {
        let timeout =
            Duration::from_secs_f64(duration_ms.max(0.0) * SETTLE_MOTIONS / 1000.0) + PAINT_TIMEOUT;
        self.wait_for(run, json!({"room_settled": true}), timeout)
    }

    /// The painted frames of the HUD transition `act` starts: a motion started (the pilot's
    /// `video.motions` rose), then at rest, and the frame log over the motion (`duration_ms`
    /// from the first frame the act painted), as `perf::frame_report` with `over_budget`, the
    /// intervals over `TRANSITION_BUDGET_REFRESHES` refreshes, and `moved`.
    fn transition_frames(
        &mut self,
        run: &mut Run,
        act: Value,
        refresh_hz: f64,
        duration_ms: f64,
    ) -> Result<Value, String> {
        let _ = self.pilot.request(
            json!({"cmd": "frames", "reset": true}),
            Duration::from_secs(5),
        );
        let motions_before = self.state(run)?["video"]["motions"]
            .as_u64()
            .unwrap_or_default();
        let answer = self.act(run, act)?;
        let from = answer["t_ms"].as_f64().unwrap_or_default();
        self.room_settled(run, duration_ms)?;
        // A motion started for the act (the pilot's counter: however short, an instant one under
        // Reduce Motion included), not caught live.
        let motions_after = self.state(run)?["video"]["motions"]
            .as_u64()
            .unwrap_or_default();
        let moved = motions_after > motions_before;
        let frames = self
            .pilot
            .request(
                json!({"cmd": "frames", "reset": true}),
                Duration::from_secs(5),
            )
            .unwrap_or(Value::Null);
        let painted: Vec<f64> = frames["painted_ms"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_f64)
            .collect();
        // From the first frame the act painted to the end of the motion.
        let first = painted.iter().copied().find(|t| *t >= from).unwrap_or(from);
        let to = first + duration_ms;
        let mut report = perf::frame_report(&painted, first, to, refresh_hz);
        let budget = TRANSITION_BUDGET_REFRESHES * 1000.0 / refresh_hz.max(1.0);
        let inside: Vec<f64> = painted
            .iter()
            .copied()
            .filter(|t| *t >= first && *t <= to)
            .collect();
        let over = inside
            .windows(2)
            .filter(|pair| pair[1] - pair[0] > budget)
            .count();
        report["over_budget"] = json!(over);
        report["moved"] = json!(moved);
        Ok(report)
    }

    /// `state`'s `video` once the picture's room is at rest.
    fn settled_video(&mut self, run: &mut Run) -> Result<Value, String> {
        let duration_ms = self.state(run)?["video"]["duration_ms"]
            .as_f64()
            .unwrap_or_default();
        self.room_settled(run, duration_ms)?;
        // The layer takes the settled box at that frame's present: one more painted frame.
        self.wait_for(run, json!({"frame_painted": true}), ONE_FRAME_WAIT)?;
        Ok(self.state(run)?["video"].clone())
    }

    fn fetch_verdict(&mut self, run: &mut Run, session: Option<&str>) -> Result<(), String> {
        let (Some(api), Some(session)) = (self.api.clone(), session) else {
            no_verdict(run, "no verdict: no session id or no API token");
            return Ok(());
        };
        match api.verdict(session) {
            Ok(Some(verdict)) => {
                run.criterion(
                    "verdict_recorded",
                    Some(true),
                    verdict["verdict"].clone(),
                    json!("the server's verdict"),
                );
                run.verdict = Some(verdict);
            }
            Ok(None) => {
                run.criterion(
                    "verdict_recorded",
                    None,
                    Value::Null,
                    json!("the server's verdict"),
                );
                run.notes
                    .push("the server has no verdict for this session (404)".into());
            }
            Err(error) => {
                run.criterion(
                    "verdict_recorded",
                    None,
                    Value::Null,
                    json!("the server's verdict"),
                );
                run.notes.push(format!("verdict: {error}"));
            }
        }
        Ok(())
    }

    fn launch_failure(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let Some(api) = self.api.clone() else {
            return Err("no API token for the fake's control API".into());
        };
        let scenario = entry.text("scenario").unwrap_or("ok").to_owned();
        let expect = entry
            .params
            .get("expect")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 20.0));
        let mut body = json!({"launch": scenario});
        for key in ["fail_after_ms", "retry_after_secs"] {
            if let Some(value) = entry.params.get(key) {
                body[key] = value.clone();
            }
        }
        // A session screen left by an earlier scenario (a failed session) goes first.
        self.back_to_library(run)?;
        api.fake_scenario(&body)?;
        // Whatever happens next, the fake goes back to `ok` and the app to its library.
        let outcome = self.launch_failure_run(entry, run, &api, &expect, timeout);
        let reset = api.fake_scenario(&json!({"launch": "ok"}));
        let back = self.back_to_library(run);
        outcome?;
        reset?;
        back?;
        Ok(())
    }

    fn launch_failure_run(
        &mut self,
        entry: &Entry,
        run: &mut Run,
        api: &Api,
        expect: &Map<String, Value>,
        timeout: Duration,
    ) -> Result<(), String> {
        let posts_before = Self::launch_posts(api);
        let (app_id, _) = self.launchable(run, entry.text("app").unwrap_or("first"))?;
        self.act(run, json!({"kind": "play", "app_id": app_id}))?;

        let want_phase = expect
            .get("phase")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let want_problem = expect
            .get("problem")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut played = false;
        // Wait for what the plan expects: a phase, or a problem. Retried refusals have neither:
        // the wait runs its whole time and the fake's log is read after.
        let outcome = self.wait_event(run, timeout, |event| {
            if event["event"] == json!("loader.first_frame") {
                played = true;
            }
            let phase = event["phase"].as_str();
            if let Some(want) = &want_phase {
                if event["event"] == json!("phase") && phase == Some(want.as_str()) {
                    return Some(event.clone());
                }
            }
            if want_problem.as_deref().is_some_and(|kind| kind != "none")
                && event["event"] == json!("problem")
                && event["kind"] != json!("none")
            {
                return Some(event.clone());
            }
            None
        });
        let state = self.state(run)?;
        self.shot(run, "outcome");
        let screen = &state["screen"];
        let props = &screen["props"];
        // The problem's words wherever the screen says them: the frame's banner, a refused
        // launch's toast, or the failure card.
        let shown_text = [
            props["problem"].as_str(),
            props["toast"]["body"].as_str(),
            props["failure"]["message"].as_str(),
        ]
        .into_iter()
        .flatten()
        .find(|text| !text.is_empty())
        .map(str::to_owned);
        let shown_problem = shown_text.as_deref();
        let shown = json!({
            "screen": screen["kind"],
            "problem": props["problem"],
            "toast": props["toast"],
            "failure": props["failure"]["title"],
            "phase": props["phase"],
            "detail": props["detail"],
        });
        run.observed.insert("shown".into(), shown.clone());
        run.observed
            .insert("problem".into(), state["problem"].clone());
        run.observed.insert("phase".into(), state["phase"].clone());

        if let Some(want) = &want_phase {
            run.criterion(
                &format!("reached_{want}"),
                // Only the phase itself: a problem that ended the wait is not reaching it.
                Some(
                    state["phase"] == json!(want)
                        || outcome
                            .as_ref()
                            .is_some_and(|event| event["event"] == json!("phase")),
                ),
                state["phase"].clone(),
                json!(want),
            );
        }
        if let Some(kind) = &want_problem {
            let classification = &state["problem"];
            let mut matches = if kind == "none" {
                classification.is_null()
            } else {
                classification["kind"] == json!(kind)
            };
            let mut expected = json!({"kind": kind});
            for key in ["launch_refusal", "retryable"] {
                if let Some(value) = expect.get(key) {
                    matches &= classification[key] == *value;
                    expected[key] = value.clone();
                }
            }
            run.criterion(
                "problem_classified",
                Some(matches),
                json!({
                    "kind": classification["kind"],
                    "launch_refusal": classification["launch_refusal"],
                    "retryable": classification["retryable"],
                    "launch_failure": classification["launch_failure"],
                }),
                expected,
            );
            if kind != "none" {
                run.criterion(
                    "problem_shown",
                    Some(shown_problem.is_some()),
                    json!(shown_problem),
                    json!("the problem's words on screen"),
                );
            }
        }
        if expect.get("played_first") == Some(&json!(true)) {
            let played = played
                || run
                    .seen
                    .iter()
                    .any(|e| e["event"] == json!("loader.first_frame"));
            run.criterion("played_first", Some(played), json!(played), json!(true));
        }
        if let Some(at_least) = expect.get("launches_at_least").and_then(Value::as_u64) {
            let posts = Self::launch_posts(api).saturating_sub(posts_before);
            run.criterion(
                "launches_retried",
                Some(posts >= at_least),
                json!(posts),
                json!(format!(">= {at_least} launch requests")),
            );
            // A refusal core retries is a wait, not a problem: the session screen says why it
            // waits (its detail) while it does.
            if want_phase.is_none() {
                let waiting = props["loader"]["waiting"]["title"]
                    .as_str()
                    .or_else(|| props["detail"].as_str())
                    .filter(|d| !d.is_empty())
                    .or_else(|| {
                        run.seen
                            .iter()
                            .any(|event| event["event"] == json!("loader.waiting"))
                            .then_some("loader.waiting")
                    });
                run.criterion(
                    "waiting_shown",
                    Some(waiting.is_some() || shown_problem.is_some()),
                    json!(waiting.or(shown_problem)),
                    json!("why it waits (or the problem) on screen"),
                );
            }
        }

        Ok(())
    }

    /// `POST /v1/sessions` requests the fake has logged.
    fn launch_posts(api: &Api) -> u64 {
        api.fake_requests()
            .unwrap_or_default()
            .iter()
            .filter(|request| {
                request["method"] == json!("POST") && request["path"] == json!("/v1/sessions")
            })
            .count() as u64
    }

    /// End whatever session is on screen and wait for the library.
    fn back_to_library(&mut self, run: &mut Run) -> Result<bool, String> {
        let state = self.state(run)?;
        if state["screen"]["kind"] == json!("session") {
            // End session, the loader's Cancel or the failure card's Back to game, whichever the
            // screen offers (a Cancel lands where Play was pressed, Back to game on the game's
            // page).
            self.act(run, json!({"kind": "end_session"}))?;
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            let state = self.state(run)?;
            if state["screen"]["kind"] == json!("library") {
                return Ok(true);
            }
            if !state["route"].is_null() {
                let _ = self.act(run, json!({"kind": "navigate", "to": "library"}));
                return self.wait_for(run, json!({"screen": "library"}), Duration::from_secs(10));
            }
            let _ = self.wait_event(run, Duration::from_millis(250), |event| {
                (event["event"] == json!("screen")).then_some(())
            });
        }
        Ok(false)
    }

    fn stop(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 20.0));
        let state = self.state(run)?;
        let session = state["session_id"].as_str().map(str::to_owned);
        let on_session = state["screen"]["kind"] == json!("session");
        run.observed
            .insert("session_on_screen".into(), json!(on_session));
        if on_session {
            self.act(run, json!({"kind": "end_session"}))?;
        }
        // Where the session was played from: the library, or the game page for a launch from
        // its launch options (`launch-hold` with `codec`).
        let back_to = entry.text("back_to").unwrap_or("library").to_owned();
        let back = self.wait_for(run, json!({"screen": back_to}), timeout)?;
        let state = self.state(run)?;
        run.criterion(
            &format!("back_to_{back_to}"),
            Some(back),
            state["screen"]["kind"].clone(),
            json!(back_to),
        );
        self.shot(run, &format!("{back_to}-again"));
        if let (Some(api), Some(id)) = (self.api.clone(), session.as_deref()) {
            match api.session_state(id) {
                Ok(server) => {
                    let released = server.as_deref().is_none_or(|s| {
                        matches!(s, "stopping" | "stopped" | "failed" | "rejected")
                    });
                    run.criterion(
                        "session_released",
                        Some(released),
                        json!(server),
                        json!("stopping or stopped"),
                    );
                }
                Err(error) => run.notes.push(format!("session state: {error}")),
            }
        }
        if entry.flag("verdict", true) {
            self.fetch_verdict(run, session.as_deref())?;
        }
        Ok(())
    }

    // --- the scenario's files --------------------------------------------------------------------

    fn finish(&mut self, entry: &Entry, run: &mut Run, forced: Option<(&str, String)>) {
        self.pump(run);
        // What the app cost while it ran (the sampler's samples labelled with its id; a
        // resource scenario records its own, finer, numbers under `resources`).
        if self.sampler.is_some() {
            let summary = crate::resources::summary(&self.sampler_samples(), &entry.id);
            run.observed.entry("resource_summary").or_insert(summary);
            self.boundary(&format!("{} end", entry.id));
        }
        let any_failed = run.criteria.iter().any(|c| c["pass"] == json!(false));
        let any_passed = run.criteria.iter().any(|c| c["pass"] == json!(true));
        let (status, reason) = match forced {
            Some((status, reason)) => (status.to_owned(), Some(reason)),
            None if any_failed => {
                let failed: Vec<String> = run
                    .criteria
                    .iter()
                    .filter(|c| c["pass"] == json!(false))
                    .filter_map(|c| c["id"].as_str().map(str::to_owned))
                    .collect();
                (
                    "fail".to_owned(),
                    Some(format!("failed: {}", failed.join(", "))),
                )
            }
            None if any_passed => ("pass".to_owned(), None),
            None => (
                "error".to_owned(),
                Some("no criterion could be judged".to_owned()),
            ),
        };
        let mut scenario = json!({
            "id": entry.id,
            "scenario": entry.scenario,
            "params": entry.params,
            "status": status,
            "sessions": run.sessions.iter().collect::<Vec<_>>(),
            "clock_offset_ms": null,
            "criteria": run.criteria,
            "started_at_ms": run.started_at_ms,
            "ended_at_ms": now_ms(),
        });
        if let Some(reason) = &reason {
            scenario["reason"] = json!(reason);
        }
        let result = json!({
            "id": entry.id,
            "status": status,
            "reasons": reason.iter().chain(run.notes.iter()).collect::<Vec<_>>(),
            "criteria": run.criteria,
            "observed": run.observed,
            "screenshots": run.screenshots,
            "events": run.seen.len(),
            "retried": run.retried.as_ref().map(|reason| json!({"retried": true, "reason": reason})),
        });
        let dir = run.dir.clone();
        let writes = [
            write_json(&dir.join("stats.json"), &json!(run.stats)),
            write_json(&dir.join("result.json"), &result),
            match &run.verdict {
                Some(verdict) => write_json(&dir.join("verdict.json"), verdict),
                None => Ok(()),
            },
            // Last: the supervisor reads a scenario without it as one the worker never finished.
            write_json(&dir.join("scenario.json"), &scenario),
        ];
        for error in writes.into_iter().filter_map(Result::err) {
            say!("{}: write failed: {error}", entry.id);
        }
        let _ = fs::remove_dir(dir.join("screenshots"));
        say!(
            "{} {status}{}",
            entry.id,
            reason.map(|r| format!(": {r}")).unwrap_or_default()
        );
    }
}

/// How long [`Worker::bring_back`] waits for the app to report its window key after reactivating.
pub const KEY_WINDOW_TIMEOUT: Duration = Duration::from_secs(5);
/// How often [`Worker::bring_back`] polls `state` while waiting for the window to become key.
pub const KEY_WINDOW_POLL: Duration = Duration::from_millis(100);
/// Re-issue `activate` every this many polls if AppKit has not yet made the window key.
const REACTIVATE_EVERY_POLLS: usize = 10;

/// What the app's `state["window"]` reports about key and visible status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowFocus {
    pub key: Option<bool>,
    pub visible: Option<bool>,
}

impl WindowFocus {
    pub fn from_state(state: &Value) -> Self {
        let window = &state["window"];
        Self {
            key: window["key"].as_bool(),
            visible: window["visible"].as_bool(),
        }
    }

    /// True when the app explicitly reports its window key and not hidden (`visible` may be
    /// `None` before the first visibility callback on a newly opened window).
    pub fn is_key_and_visible(self) -> bool {
        self.key == Some(true) && self.visible != Some(false)
    }
}

/// The frontmost GUI application observed when Photon failed to regain key focus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontmostApp {
    pub bundle_id: Option<String>,
    pub name: Option<String>,
    pub pid: Option<i32>,
}

impl FrontmostApp {
    /// Parse `state["window"]["frontmost_app"]` if the pilot reports it.
    pub fn from_state(state: &Value) -> Option<Self> {
        let app = state["window"].get("frontmost_app")?.as_object()?;
        let bundle_id = app
            .get("bundle_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let name = app
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let pid = app
            .get("pid")
            .and_then(Value::as_i64)
            .and_then(|p| i32::try_from(p).ok());
        if bundle_id.is_none() && name.is_none() && pid.is_none() {
            return None;
        }
        Some(Self {
            bundle_id,
            name,
            pid,
        })
    }

    /// Parse `lsappinfo -all info -only bundleid -only name -only pid <asn>` output, e.g.
    /// `{ "CFBundleIdentifier"="com.apple.finder", "LSASN"=..., "LSDisplayName"="Finder", "pid"=42 }`.
    pub fn parse_lsappinfo(output: &str) -> Option<Self> {
        let bundle_id = parse_lsappinfo_string(output, "CFBundleIdentifier");
        let name = parse_lsappinfo_string(output, "LSDisplayName");
        let pid = parse_lsappinfo_int(output, "pid");
        if bundle_id.is_none() && name.is_none() && pid.is_none() {
            return None;
        }
        Some(Self {
            bundle_id,
            name,
            pid,
        })
    }

    /// True when this identifies a concrete application that is definitely NOT Photon.
    pub fn is_other_app(&self, app_pid: Option<i32>) -> bool {
        if let (Some(pid), Some(app_pid)) = (self.pid, app_pid) {
            if pid == app_pid {
                return false;
            }
        }
        if let Some(bundle_id) = &self.bundle_id {
            if bundle_id == "com.quasar.photon.gpui" || bundle_id.starts_with("com.quasar.photon.")
            {
                return false;
            }
        }
        if self.pid.is_none() && self.bundle_id.is_none() {
            if let Some(name) = &self.name {
                if name.eq_ignore_ascii_case("photon") {
                    return false;
                }
            }
        }
        self.bundle_id.is_some() || self.name.is_some()
    }

    /// Human-readable label for logs and reasons.
    pub fn label(&self) -> String {
        match (&self.name, &self.bundle_id) {
            (Some(name), Some(id)) => format!("{name} ({id})"),
            (Some(name), None) => name.clone(),
            (None, Some(id)) => id.clone(),
            (None, None) => "unknown".into(),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "bundle_id": self.bundle_id,
            "name": self.name,
            "pid": self.pid,
        })
    }
}

fn parse_lsappinfo_string(output: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"=\"");
    let start = output.find(&needle)? + needle.len();
    let rest = &output[start..];
    let mut out = String::new();
    let mut escaped = false;
    for ch in rest.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return (!out.is_empty()).then_some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

fn parse_lsappinfo_int(output: &str, key: &str) -> Option<i32> {
    let needle = format!("\"{key}\"=");
    let start = output.find(&needle)? + needle.len();
    let rest = output[start..].trim_start();
    let digits: String = rest
        .chars()
        .enumerate()
        .take_while(|(i, c)| c.is_ascii_digit() || (*i == 0 && *c == '-'))
        .map(|(_, c)| c)
        .collect();
    digits.parse().ok()
}

/// How long one `lsappinfo` call may take before the frontmost app counts as unknown. A wedged
/// Launch Services must not stretch the key-window wait past its own deadline.
#[cfg(target_os = "macos")]
const LSAPPINFO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

/// Run `lsappinfo` with `args`, killing it if it runs past `timeout`.
#[cfg(target_os = "macos")]
fn lsappinfo_within(args: &[&str], timeout: std::time::Duration) -> Option<std::process::Output> {
    run_within(
        std::process::Command::new("/usr/bin/lsappinfo").args(args),
        timeout,
    )
}

/// Run `command` to completion, or kill it and return `None` once `timeout` has passed.
fn run_within(
    command: &mut std::process::Command,
    timeout: std::time::Duration,
) -> Option<std::process::Output> {
    let mut child = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().ok(),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Ask macOS Launch Services (`lsappinfo`) which application is currently frontmost.
#[cfg(target_os = "macos")]
fn query_frontmost_app() -> Option<FrontmostApp> {
    let front = lsappinfo_within(&["front"], LSAPPINFO_TIMEOUT)?;
    if !front.status.success() {
        return None;
    }
    let asn = String::from_utf8_lossy(&front.stdout).trim().to_owned();
    if asn.is_empty() || asn.contains("NULL") {
        return None;
    }
    let info = lsappinfo_within(
        &[
            "-all", "info", "-only", "bundleid", "-only", "name", "-only", "pid", &asn,
        ],
        LSAPPINFO_TIMEOUT,
    )?;
    if !info.status.success() {
        return None;
    }
    FrontmostApp::parse_lsappinfo(&String::from_utf8_lossy(&info.stdout))
}

#[cfg(not(target_os = "macos"))]
fn query_frontmost_app() -> Option<FrontmostApp> {
    None
}

/// How to classify a failed [`KeyWindowWait`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyWindowFailure {
    /// Evidence shows another application is frontmost: environment `error`.
    EnvironmentError {
        reason: String,
        frontmost: FrontmostApp,
    },
    /// No evidence another application is frontmost (Photon is frontmost, or frontmost app is
    /// unavailable / `"unknown"`): keep as a product `fail`.
    ProductFail {
        reason: String,
        frontmost: Option<FrontmostApp>,
    },
    /// Polling `state` failed with a pilot transport/protocol error.
    PilotError { reason: String },
}

/// Outcome of reactivating Photon and polling until the app reports its window key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyWindowWait {
    /// The app reported its window key (and not hidden) within the wait bound.
    BecameKey { polls: usize },
    /// The wait timed out without the window becoming key.
    TimedOut {
        polls: usize,
        last: Option<WindowFocus>,
        frontmost: Option<FrontmostApp>,
    },
    /// Polling `state` failed (the pilot connection went away or refused).
    Error(String),
}

impl KeyWindowWait {
    pub fn is_key(&self) -> bool {
        matches!(self, KeyWindowWait::BecameKey { .. })
    }

    /// Classify a failed key-window wait for `scenario.json`. Returns `None` when
    /// [`Self::BecameKey`]. A timeout is labelled an environment `error` ONLY when evidence shows
    /// another application is frontmost; otherwise it stays a product `fail` (recording `"unknown"`
    /// if the frontmost app could not be determined).
    pub fn classify(
        &self,
        app_pid: Option<i32>,
        trigger: &str,
        timeout: Duration,
    ) -> Option<KeyWindowFailure> {
        match self {
            KeyWindowWait::BecameKey { .. } => None,
            KeyWindowWait::TimedOut {
                polls,
                last,
                frontmost,
            } => {
                let state = match last {
                    Some(w) => format!("key={:?}, visible={:?}", w.key, w.visible),
                    None => "no state".into(),
                };
                if let Some(app) = frontmost.as_ref().filter(|app| app.is_other_app(app_pid)) {
                    let reason = format!(
                        "window not key after reactivating: frontmost app is {} (waited {:.1}s, \
                         {polls} polls, last {state}; triggered by: {trigger})",
                        app.label(),
                        timeout.as_secs_f64()
                    );
                    Some(KeyWindowFailure::EnvironmentError {
                        reason,
                        frontmost: app.clone(),
                    })
                } else {
                    let who = frontmost
                        .as_ref()
                        .map_or_else(|| "unknown".into(), FrontmostApp::label);
                    let reason = format!(
                        "window not key after reactivating: frontmost app is {who} (waited {:.1}s, \
                         {polls} polls, last {state}; triggered by: {trigger})",
                        timeout.as_secs_f64()
                    );
                    Some(KeyWindowFailure::ProductFail {
                        reason,
                        frontmost: frontmost.clone(),
                    })
                }
            }
            KeyWindowWait::Error(err) => Some(KeyWindowFailure::PilotError {
                reason: format!(
                    "window not key: could not verify window state after reactivating ({err}; \
                     triggered by: {trigger})"
                ),
            }),
        }
    }
}

/// Result of a single bounded `poll_focus` call inside [`wait_for_key_window_with`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollFocus {
    State(WindowFocus),
    /// The pilot call timed out within its remaining deadline.
    TimedOut,
    /// The pilot connection failed or refused.
    Error(String),
}

/// Operations used by [`wait_for_key_window_with`]: polling the app's reported window focus,
/// re-issuing activation, and waiting between polls. Each pilot call receives the remaining
/// deadline and must not wait past it.
pub trait KeyWindowPoller {
    fn elapsed(&self) -> Duration;
    fn poll_focus(&mut self, within: Duration) -> PollFocus;
    fn reactivate(&mut self, within: Duration);
    fn wait_step(&mut self, step: Duration);
}

/// Poll `poller` until the app reports its window key (and not hidden) or `timeout` elapses.
/// Caps every pilot call to the remaining deadline and checks elapsed time after each response so
/// a late key response is not accepted past `timeout`.
pub fn wait_for_key_window_with(
    timeout: Duration,
    poll_interval: Duration,
    poller: &mut impl KeyWindowPoller,
) -> KeyWindowWait {
    let mut polls = 0usize;
    let mut last = None;
    loop {
        let remaining = timeout.saturating_sub(poller.elapsed());
        if remaining.is_zero() {
            return KeyWindowWait::TimedOut {
                polls,
                last,
                frontmost: None,
            };
        }
        polls += 1;
        let focus = match poller.poll_focus(remaining) {
            PollFocus::State(focus) => {
                last = Some(focus);
                if poller.elapsed() >= timeout {
                    return KeyWindowWait::TimedOut {
                        polls,
                        last,
                        frontmost: None,
                    };
                }
                if focus.is_key_and_visible() {
                    return KeyWindowWait::BecameKey { polls };
                }
                focus
            }
            PollFocus::TimedOut => {
                return KeyWindowWait::TimedOut {
                    polls,
                    last,
                    frontmost: None,
                };
            }
            PollFocus::Error(error) => return KeyWindowWait::Error(error),
        };
        if polls.is_multiple_of(REACTIVATE_EVERY_POLLS) {
            let remaining = timeout.saturating_sub(poller.elapsed());
            if remaining.is_zero() {
                return KeyWindowWait::TimedOut {
                    polls,
                    last: Some(focus),
                    frontmost: None,
                };
            }
            poller.reactivate(remaining);
        }
        let remaining = timeout.saturating_sub(poller.elapsed());
        if remaining.is_zero() {
            return KeyWindowWait::TimedOut {
                polls,
                last: Some(focus),
                frontmost: None,
            };
        }
        let step = poll_interval.min(remaining);
        poller.wait_step(step);
    }
}

/// Why a scenario that `failed` should run once more: another app took the foreground while it
/// ran (the window hidden, or no longer key, in `seen`, its own events), or it began that way.
/// `None` when it did not fail, or the window stayed in front throughout: then a failure is real.
pub fn retry_reason(
    seen: &[Value],
    visible_at_start: bool,
    key_at_start: bool,
    failed: bool,
) -> Option<String> {
    if !failed {
        return None;
    }
    if !visible_at_start {
        return Some("the window was hidden when it began".into());
    }
    if !key_at_start {
        return Some("the window was not key when it began".into());
    }
    seen.iter().find_map(|event| match event["event"].as_str() {
        Some("window_visibility") if event["visible"] == json!(false) => Some(format!(
            "the window was hidden at {} ms (another app took the foreground)",
            event["t_ms"]
        )),
        Some("window_key") if event["key"] == json!(false) => Some(format!(
            "the window stopped being key at {} ms (another app took the foreground)",
            event["t_ms"]
        )),
        _ => None,
    })
}

/// Whether `dir` holds a scenario the worker finished.
pub fn finished(dir: &Path) -> bool {
    dir.join("scenario.json").is_file()
}

/// Why a wait that timed out could not have been answered, when the app's window was hidden at
/// the time (`state.window.visible` false: another app's window covered it, or it was minimized,
/// on another Space, or the display slept). GPUI draws nothing while its window is hidden, so a
/// predicate on the painted screen cannot hold however the app behaves: the run says so rather
/// than leave it to read as the app's fault. `None` when the window was visible or not reported.
pub fn hidden_window_note(answer: &Value, predicate: &Value) -> Option<String> {
    let window = &answer["state"]["window"];
    if window["visible"] != json!(false) {
        return None;
    }
    Some(format!(
        "wait_for {predicate} timed out while the app's window was hidden (covered by another \
         app's window, minimized, or the display asleep; key: {}): nothing is painted while it \
         is hidden, so the screen could not change on screen",
        window["key"]
    ))
}

/// Where in `seen` the stream of the launch from the scenario's last act was revealed
/// (`loader.revealed`), if it has been. Only what came after that act counts: a reveal before it
/// is an earlier session's. A press made while the session before it is still stopping waits
/// behind it under its loader (the model's queued launch). The earlier session's reveal is still
/// in `seen`, and the shared cursor need not have passed it; read as this launch's, it had the
/// scenario end the press's loader, which is its Cancel and goes to the game page (#73).
fn launch_reveal(seen: &[Value], since: usize) -> Option<usize> {
    seen.iter()
        .enumerate()
        .skip(since)
        .find(|(_, event)| event["event"] == json!("loader.revealed"))
        .map(|(at, _)| at)
}

fn is_problem(event: &Value) -> bool {
    event["event"] == json!("problem") && event["kind"] != json!("none")
}

/// Where the launch began in `seen`: the first event at or after `t_ms`, when its Play arrived.
fn since(seen: &[Value], t_ms: i64) -> usize {
    seen.iter()
        .position(|event| event["t_ms"].as_i64().is_some_and(|at| at >= t_ms))
        .unwrap_or(seen.len())
}

/// What [`sound_hold`] found: `pass` is `None` when there was nothing to measure, and `note` why.
struct SoundHold {
    pass: Option<bool>,
    observed: Value,
    note: Option<&'static str>,
}

/// Whether the host's sound was held under this launch's loader, from its events alone (`seen` from
/// Play on). An engine is told to hold before it is first seen attached, so none may be attached
/// without the hold (`audio_hold`) until every step the loader waits for has come
/// (`signal.input_open`); the model lets the sound go when it hands over, and that is later. That it does
/// is `audio_released_at_handoff`. A connection lost under the loader detaches the engine, and the next
/// attach says the hold again: that is no fault.
fn sound_hold(seen: &[Value]) -> SoundHold {
    // A launch that fails takes the engine away too.
    let problem = seen.iter().position(is_problem);
    let seen = &seen[..problem.unwrap_or(seen.len())];
    let unmeasured = |observed: Value, note: &'static str| SoundHold {
        pass: None,
        observed,
        note: Some(note),
    };
    if !seen.iter().any(|event| {
        event["event"]
            .as_str()
            .is_some_and(|name| name.starts_with("loader."))
    }) {
        return unmeasured(Value::Null, "no loader was shown");
    }
    // Their own times: `t_ms` is later for an event that was said after a later one.
    let at = |event: &Value| {
        let own = event["source_t_ms"].as_i64();
        own.or(event["t_ms"].as_i64()).unwrap_or(0)
    };
    let when = |name: &str| {
        seen.iter()
            .find(|event| event["event"] == json!(name))
            .map(at)
    };
    let revealed = when("loader.revealed");
    let ready = when("signal.input_open").or(revealed);
    let holds: Vec<&Value> = seen
        .iter()
        .filter(|event| event["event"] == json!("audio_hold"))
        .collect();
    let held = |event: &&&Value| event["held"] == json!(true);
    let open = holds.iter().any(|event| {
        !held(&event)
            && event["attached"] == json!(true)
            && ready.is_none_or(|ready| at(event) < ready)
    });
    let refused = holds
        .iter()
        .filter(held)
        .any(|event| event["engine"] == json!(false));
    let ever = holds.iter().any(|event| held(&event));
    let observed = json!({"holds": holds, "ready_ms": ready, "revealed_ms": revealed});
    if open || refused {
        return SoundHold {
            pass: Some(false),
            observed,
            note: None,
        };
    }
    match (revealed, problem) {
        (Some(_), _) => SoundHold {
            pass: Some(ever),
            observed,
            note: None,
        },
        (None, Some(_)) => unmeasured(observed, "the launch failed under its loader"),
        (None, None) => unmeasured(observed, "the loader was still up"),
    }
}

#[cfg(test)]
#[path = "worker_hold_tests.rs"]
mod hold_tests;

/// The index of the last `act` in `seen`: the launching press for [`launch_reveal`].
fn last_act(seen: &[Value]) -> usize {
    seen.iter()
        .rposition(|event| event["event"] == json!("act"))
        .unwrap_or(0)
}

#[cfg(test)]
mod launch_reveal_tests {
    use super::*;

    fn act(kind: &str) -> Value {
        json!({"event": "act", "kind": kind})
    }

    fn revealed(session: &str) -> Value {
        json!({"event": "loader.revealed", "session_id": session})
    }

    fn phase(phase: &str, session: &str) -> Value {
        json!({"event": "phase", "phase": phase, "session_id": session})
    }

    /// #73: ⌘Return pressed while the session before it is still stopping. The earlier
    /// session's reveal is not this launch's; only the reveal after the press is.
    #[test]
    fn an_earlier_sessions_reveal_is_not_the_launchs() {
        let mut seen = vec![
            act("click"),
            phase("playing", "one"),
            revealed("one"),
            act("end_session"),
            act("focus"),
            act("key"),
        ];
        assert_eq!(
            launch_reveal(&seen, last_act(&seen)),
            None,
            "still under the press's loader"
        );
        seen.push(phase("stopped", "one"));
        seen.push(phase("queued", "two"));
        seen.push(phase("playing", "two"));
        seen.push(revealed("two"));
        assert_eq!(launch_reveal(&seen, last_act(&seen)), Some(seen.len() - 1));
    }

    /// A launch with no act of its own (a pad press) counts from where it was pressed, not from
    /// an earlier act: the reveal of a session before the press is not its.
    #[test]
    fn a_pad_launch_counts_from_its_press() {
        let mut seen = vec![
            act("couch_toggle"),
            phase("playing", "one"),
            revealed("one"),
        ];
        let pressed = seen.len();
        assert_eq!(
            launch_reveal(&seen, last_act(&seen)),
            Some(2),
            "the act bound is too early"
        );
        assert_eq!(launch_reveal(&seen, pressed), None);
        seen.push(revealed("two"));
        assert_eq!(launch_reveal(&seen, pressed), Some(3));
    }

    /// The reveal read before the wait began (a wait that went past it) still counts.
    #[test]
    fn a_reveal_already_read_counts() {
        let seen = vec![act("play"), phase("playing", "one"), revealed("one")];
        assert_eq!(launch_reveal(&seen, last_act(&seen)), Some(2));
    }
}

/// A scenario's run that writes into `dir`, for tests.
#[cfg(test)]
fn run_in(dir: &std::path::Path) -> Run {
    let file = |name: &str| File::create(dir.join(name)).unwrap();
    Run {
        visible_at_start: true,
        key_at_start: true,
        start: 0,
        retried: None,
        dir: dir.to_path_buf(),
        events: file("events.jsonl"),
        timeline: file("timeline.jsonl"),
        metrics: file("metrics.jsonl"),
        seen: Vec::new(),
        cursor: 0,
        stats: Vec::new(),
        criteria: Vec::new(),
        sessions: BTreeSet::new(),
        screenshots: Vec::new(),
        notes: Vec::new(),
        observed: Map::new(),
        verdict: None,
        started_at_ms: 0,
    }
}

#[cfg(test)]
#[path = "worker_escape_tests.rs"]
mod escape_tests;

#[cfg(test)]
mod verdict_tests {
    use super::*;

    /// `fetch_verdict(run, None)` (a hold whose session id never arrived): the verdict criterion
    /// is not judged rather than failed, no verdict is kept, and the note says why.
    #[test]
    fn no_session_leaves_the_verdict_unjudged() {
        let dir = std::env::temp_dir().join(format!("photon-e2e-verdict-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut run = run_in(&dir);
        no_verdict(&mut run, "no verdict: no session id or no API token");
        assert_eq!(run.criteria.len(), 1);
        assert_eq!(run.criteria[0]["id"], "verdict_recorded");
        assert_eq!(run.criteria[0]["pass"], Value::Null);
        assert_eq!(run.criteria[0]["observed"], Value::Null);
        assert!(run.verdict.is_none());
        assert_eq!(run.notes, ["no verdict: no session id or no API token"]);
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod hidden_window_tests {
    use super::*;

    /// A failure is retried once only when another app took the foreground during the scenario
    /// (or it began without the window in front); a pass, or a failure with the window in front
    /// throughout, is not.
    #[test]
    fn only_a_failure_with_the_window_disturbed_is_retried() {
        let hidden = json!({"event": "window_visibility", "visible": false, "t_ms": 1200});
        let unkeyed = json!({"event": "window_key", "key": false, "t_ms": 900});
        let calm = vec![
            json!({"event": "frame_painted", "t_ms": 10}),
            json!({"event": "window_key", "key": true, "t_ms": 20}),
        ];
        // Passed: never retried, however disturbed.
        assert_eq!(
            retry_reason(std::slice::from_ref(&hidden), true, true, false),
            None
        );
        // Failed with the window in front throughout: a real failure.
        assert_eq!(retry_reason(&calm, true, true, true), None);
        // Failed with the window hidden, or no longer key, during it.
        let reason = retry_reason(&[calm[0].clone(), hidden], true, true, true).unwrap();
        assert!(reason.contains("hidden at 1200 ms"), "{reason}");
        let reason = retry_reason(&[unkeyed], true, true, true).unwrap();
        assert!(reason.contains("stopped being key at 900 ms"), "{reason}");
        // Began hidden, or not key.
        assert!(retry_reason(&calm, false, true, true)
            .unwrap()
            .contains("hidden when it began"));
        assert!(retry_reason(&calm, true, false, true)
            .unwrap()
            .contains("not key when it began"));
    }

    #[test]
    fn a_timeout_with_the_window_hidden_says_so() {
        let predicate = json!({"screen": "library"});
        let hidden = json!({"ok": false, "error": "timeout",
            "state": {"window": {"key": false, "visible": false}}});
        let note = hidden_window_note(&hidden, &predicate).expect("a note");
        assert!(note.contains("hidden"), "{note}");
        assert!(note.contains("library"), "{note}");
        let visible = json!({"state": {"window": {"key": false, "visible": true}}});
        assert_eq!(hidden_window_note(&visible, &predicate), None);
        assert_eq!(hidden_window_note(&json!({}), &predicate), None);
    }

    struct FakePoller {
        responses: std::collections::VecDeque<(Duration, PollFocus)>,
        default_call_cost: Duration,
        reactivate_cost: Duration,
        elapsed: Duration,
        reactivations: usize,
        poll_caps: Vec<Duration>,
        reactivate_caps: Vec<Duration>,
    }

    impl FakePoller {
        fn new(responses: impl IntoIterator<Item = (Duration, PollFocus)>) -> Self {
            Self {
                responses: responses.into_iter().collect(),
                default_call_cost: Duration::ZERO,
                reactivate_cost: Duration::ZERO,
                elapsed: Duration::ZERO,
                reactivations: 0,
                poll_caps: Vec::new(),
                reactivate_caps: Vec::new(),
            }
        }
    }

    impl KeyWindowPoller for FakePoller {
        fn elapsed(&self) -> Duration {
            self.elapsed
        }
        fn poll_focus(&mut self, within: Duration) -> PollFocus {
            self.poll_caps.push(within);
            let (cost, outcome) = self.responses.pop_front().unwrap_or((
                self.default_call_cost,
                PollFocus::State(WindowFocus {
                    key: Some(false),
                    visible: Some(true),
                }),
            ));
            self.elapsed += cost;
            outcome
        }
        fn reactivate(&mut self, within: Duration) {
            self.reactivate_caps.push(within);
            self.reactivations += 1;
            self.elapsed += self.reactivate_cost;
        }
        fn wait_step(&mut self, step: Duration) {
            self.elapsed += step;
        }
    }

    #[test]
    fn key_window_wait_succeeds_once_app_reports_key_and_visible() {
        let not_key = PollFocus::State(WindowFocus {
            key: Some(false),
            visible: Some(true),
        });
        let hidden_key = PollFocus::State(WindowFocus {
            key: Some(true),
            visible: Some(false),
        });
        let ready = PollFocus::State(WindowFocus {
            key: Some(true),
            visible: None, // before first visibility callback
        });
        let mut poller = FakePoller::new([
            (Duration::from_millis(10), not_key.clone()),
            (Duration::from_millis(10), hidden_key),
            (Duration::from_millis(10), not_key),
            (Duration::from_millis(10), ready),
        ]);
        let wait = wait_for_key_window_with(KEY_WINDOW_TIMEOUT, KEY_WINDOW_POLL, &mut poller);
        assert_eq!(wait, KeyWindowWait::BecameKey { polls: 4 });
        assert!(wait.is_key());
        assert_eq!(
            wait.classify(
                Some(100),
                "the window was not key when it began",
                KEY_WINDOW_TIMEOUT
            ),
            None
        );
        assert_eq!(poller.reactivations, 0);
    }

    #[test]
    fn key_window_wait_times_out_and_reactivates_periodically() {
        let mut poller = FakePoller::new([]);
        let wait = wait_for_key_window_with(
            Duration::from_millis(2500),
            Duration::from_millis(100),
            &mut poller,
        );
        assert_eq!(
            wait,
            KeyWindowWait::TimedOut {
                polls: 25,
                last: Some(WindowFocus {
                    key: Some(false),
                    visible: Some(true),
                }),
                frontmost: None,
            }
        );
        assert!(!wait.is_key());
        assert_eq!(poller.reactivations, 2);
        assert_eq!(
            poller.reactivate_caps,
            vec![Duration::from_millis(1600), Duration::from_millis(600)]
        );
    }

    #[test]
    fn key_window_wait_caps_pilot_calls_and_rejects_late_key_response() {
        // 1. Each pilot call is capped to the remaining deadline, accounting for call latency.
        let mut poller = FakePoller::new([]);
        poller.default_call_cost = Duration::from_millis(400);
        let timeout = Duration::from_millis(1000);
        let wait = wait_for_key_window_with(timeout, Duration::from_millis(100), &mut poller);
        assert!(matches!(wait, KeyWindowWait::TimedOut { polls: 2, .. }));
        assert_eq!(
            poller.poll_caps,
            vec![Duration::from_millis(1000), Duration::from_millis(500)]
        );
        assert_eq!(poller.elapsed, timeout);

        // 2. A stalled `state` call that times out at the remaining deadline stops immediately.
        let mut stalled = FakePoller::new([
            (
                Duration::from_millis(200),
                PollFocus::State(WindowFocus {
                    key: Some(false),
                    visible: Some(true),
                }),
            ),
            (Duration::from_millis(700), PollFocus::TimedOut),
        ]);
        let wait = wait_for_key_window_with(timeout, Duration::from_millis(100), &mut stalled);
        assert!(matches!(wait, KeyWindowWait::TimedOut { polls: 2, .. }));
        assert_eq!(
            stalled.poll_caps,
            vec![Duration::from_millis(1000), Duration::from_millis(700)]
        );

        // 3. A key=true response that arrives AFTER the deadline is rejected (not BecameKey).
        let mut late = FakePoller::new([
            (
                Duration::from_millis(300),
                PollFocus::State(WindowFocus {
                    key: Some(false),
                    visible: Some(true),
                }),
            ),
            (
                Duration::from_millis(700), // elapsed = 300 + 100 + 700 = 1100 ms > 1000 ms
                PollFocus::State(WindowFocus {
                    key: Some(true),
                    visible: Some(true),
                }),
            ),
        ]);
        let wait = wait_for_key_window_with(timeout, Duration::from_millis(100), &mut late);
        assert!(
            matches!(wait, KeyWindowWait::TimedOut { polls: 2, .. }),
            "late key=true response must time out, got {wait:?}"
        );
        assert_eq!(
            late.poll_caps,
            vec![Duration::from_millis(1000), Duration::from_millis(600)]
        );
    }

    #[test]
    fn focus_loss_is_environment_error_only_when_another_app_is_frontmost() {
        let last = Some(WindowFocus {
            key: Some(false),
            visible: Some(true),
        });
        let trigger = "the window was not key when it began";

        // Another app is frontmost -> EnvironmentError with bundle id and name recorded.
        let finder = FrontmostApp {
            bundle_id: Some("com.apple.finder".into()),
            name: Some("Finder".into()),
            pid: Some(42),
        };
        let wait = KeyWindowWait::TimedOut {
            polls: 5,
            last,
            frontmost: Some(finder.clone()),
        };
        match wait.classify(Some(100), trigger, KEY_WINDOW_TIMEOUT) {
            Some(KeyWindowFailure::EnvironmentError { reason, frontmost }) => {
                assert_eq!(frontmost, finder);
                assert!(reason.contains("Finder (com.apple.finder)"), "{reason}");
            }
            other => panic!("expected EnvironmentError, got {other:?}"),
        }

        // Photon itself is frontmost (same pid or Photon bundle id) -> ProductFail, not error.
        let photon_by_pid = FrontmostApp {
            bundle_id: Some("com.quasar.photon.gpui.dev".into()),
            name: Some("Photon".into()),
            pid: Some(100),
        };
        let wait_photon = KeyWindowWait::TimedOut {
            polls: 5,
            last,
            frontmost: Some(photon_by_pid.clone()),
        };
        assert!(matches!(
            wait_photon.classify(Some(100), trigger, KEY_WINDOW_TIMEOUT),
            Some(KeyWindowFailure::ProductFail { .. })
        ));
        assert!(matches!(
            wait_photon.classify(None, trigger, KEY_WINDOW_TIMEOUT),
            Some(KeyWindowFailure::ProductFail { .. })
        ));

        // Frontmost app unavailable -> recorded as "unknown" and kept as ProductFail.
        let wait_unknown = KeyWindowWait::TimedOut {
            polls: 5,
            last,
            frontmost: None,
        };
        match wait_unknown.classify(Some(100), trigger, KEY_WINDOW_TIMEOUT) {
            Some(KeyWindowFailure::ProductFail { reason, frontmost }) => {
                assert_eq!(frontmost, None);
                assert!(reason.contains("frontmost app is unknown"), "{reason}");
            }
            other => panic!("expected ProductFail with unknown frontmost, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_frontmost_query_is_killed_at_its_deadline() {
        let started = std::time::Instant::now();
        let output = run_within(
            std::process::Command::new("/bin/sleep").arg("5"),
            std::time::Duration::from_millis(200),
        );
        assert!(output.is_none(), "a hung command reads as unknown");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        let ok = run_within(
            std::process::Command::new("/bin/echo").arg("front"),
            std::time::Duration::from_secs(2),
        )
        .expect("a quick command completes");
        assert_eq!(String::from_utf8_lossy(&ok.stdout).trim(), "front");
    }

    #[test]
    fn frontmost_app_parses_lsappinfo_and_pilot_state() {
        let with_bundle = r#"{ "CFBundleIdentifier"="com.google.Chrome", "LSASN"=ASN:0x0-0x685084a:, "LSDisplayName"="Google Chrome", "pid"=80237 }"#;
        assert_eq!(
            FrontmostApp::parse_lsappinfo(with_bundle),
            Some(FrontmostApp {
                bundle_id: Some("com.google.Chrome".into()),
                name: Some("Google Chrome".into()),
                pid: Some(80237),
            })
        );

        let no_bundle =
            r#"{ "LSASN"=ASN:0x0-0x7007:, "LSDisplayName"="universalaccessd", "pid"=965 }"#;
        assert_eq!(
            FrontmostApp::parse_lsappinfo(no_bundle),
            Some(FrontmostApp {
                bundle_id: None,
                name: Some("universalaccessd".into()),
                pid: Some(965),
            })
        );

        assert_eq!(FrontmostApp::parse_lsappinfo(""), None);

        let state = json!({
            "window": {
                "key": false,
                "visible": true,
                "frontmost_app": {
                    "bundle_id": "com.apple.Terminal",
                    "name": "Terminal",
                    "pid": 555
                }
            }
        });
        assert_eq!(
            FrontmostApp::from_state(&state),
            Some(FrontmostApp {
                bundle_id: Some("com.apple.Terminal".into()),
                name: Some("Terminal".into()),
                pid: Some(555),
            })
        );
    }

    #[test]
    fn key_window_wait_reports_pilot_error_immediately() {
        let mut poller = FakePoller::new([
            (
                Duration::from_millis(5),
                PollFocus::State(WindowFocus {
                    key: Some(false),
                    visible: Some(true),
                }),
            ),
            (
                Duration::from_millis(5),
                PollFocus::Error("pilot connection is gone".into()),
            ),
        ]);
        let wait = wait_for_key_window_with(KEY_WINDOW_TIMEOUT, KEY_WINDOW_POLL, &mut poller);
        assert_eq!(
            wait,
            KeyWindowWait::Error("pilot connection is gone".into())
        );
        match wait.classify(
            Some(100),
            "the window was not key when it began",
            KEY_WINDOW_TIMEOUT,
        ) {
            Some(KeyWindowFailure::PilotError { reason }) => {
                assert!(reason.contains("window not key"), "{reason}");
                assert!(reason.contains("pilot connection is gone"), "{reason}");
            }
            other => panic!("expected PilotError, got {other:?}"),
        }
    }

    #[test]
    fn window_focus_parses_state_json() {
        assert!(
            WindowFocus::from_state(&json!({"window": {"key": true, "visible": true}}))
                .is_key_and_visible()
        );
        assert!(
            WindowFocus::from_state(&json!({"window": {"key": true, "visible": null}}))
                .is_key_and_visible()
        );
        assert!(
            !WindowFocus::from_state(&json!({"window": {"key": true, "visible": false}}))
                .is_key_and_visible()
        );
        assert!(
            !WindowFocus::from_state(&json!({"window": {"key": false, "visible": true}}))
                .is_key_and_visible()
        );
        assert!(
            !WindowFocus::from_state(&json!({"window": {"key": null, "visible": true}}))
                .is_key_and_visible()
        );
        assert!(!WindowFocus::from_state(&json!({})).is_key_and_visible());
    }
}

#[path = "worker_loader.rs"]
mod loader;

#[path = "worker_bench.rs"]
mod bench;

#[path = "worker_life.rs"]
mod life;

#[path = "worker_account.rs"]
mod account;

#[path = "worker_audio.rs"]
mod audio;

#[path = "worker_macos.rs"]
pub mod macos;

#[path = "worker_window.rs"]
mod window;

#[path = "worker_couch.rs"]
mod couch;

#[path = "worker_perf.rs"]
mod perf;

#[path = "worker_soak.rs"]
mod soak;

/// How long before a press on a failure card's action: past the app's `CARD_ARM_MS` (400 ms).
const CARD_ARM_PAUSE: Duration = Duration::from_millis(450);

/// The HUD's picture checks (owner review, 2026-11-25), in points: how far two edges may differ
/// and still be one, and the transition's frame budget.
const EDGE_TOLERANCE_PT: f64 = 0.5;
/// A painted interval later than this many refreshes is over budget.
const TRANSITION_BUDGET_REFRESHES: f64 = 2.0;
/// How many intervals of a transition may be over budget (a compositor hiccup).
const TRANSITION_SLOW_FRAMES_ALLOWED: u64 = 1;
/// A transition paints at least this many frames (else it was not seen moving).
const TRANSITION_MIN_FRAMES: u64 = 2;
/// The refresh rate assumed when the pilot did not report one.
const DEFAULT_REFRESH_HZ: f64 = 60.0;
/// How many motions long a settle may take (a busy Mac), before the wait gives up.
const SETTLE_MOTIONS: f64 = 4.0;
/// How long a key's or an act's frame may take to paint.
const PAINT_TIMEOUT: Duration = Duration::from_secs(2);
/// One more frame after a settle, if the screen still paints (a still screen paints nothing).
const ONE_FRAME_WAIT: Duration = Duration::from_millis(100);
/// Escape twice: shelf to bar, bar to rest.
const ESCAPE_STEPS: usize = 2;

/// The pilot's `video` rectangle `key` as (x, y, width, height).
fn video_rect(video: &Value, key: &str) -> Option<(f64, f64, f64, f64)> {
    let r = &video[key];
    Some((
        r["x"].as_f64()?,
        r["y"].as_f64()?,
        r["width"].as_f64()?,
        r["height"].as_f64()?,
    ))
}

fn same_rect(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> bool {
    (a.0 - b.0).abs() < EDGE_TOLERANCE_PT
        && (a.1 - b.1).abs() < EDGE_TOLERANCE_PT
        && (a.2 - b.2).abs() < EDGE_TOLERANCE_PT
        && (a.3 - b.3).abs() < EDGE_TOLERANCE_PT
}

/// The stage layer Core Animation holds (`applied`, read back from the layer) is the model's
/// `fitted` box.
fn layer_holds_fitted(video: &Value) -> Result<(), String> {
    let fitted = video_rect(video, "fitted").ok_or("no fitted box")?;
    let applied = video_rect(video, "applied").ok_or("no applied layer box")?;
    if same_rect(fitted, applied) {
        Ok(())
    } else {
        Err(format!(
            "the layer holds {applied:?}, the model fitted {fitted:?}"
        ))
    }
}

/// The open HUD's room (owner review, 2026-11-25): the picture centred in what the HUD leaves of
/// the region, never larger than the region, not meeting the HUD, and the layer holding it. A
/// picture whose letterbox bars already hold the HUD (a pillarbox on a side dock) keeps its size
/// (scale 1) and is only centred.
pub(crate) fn video_made_room(video: &Value) -> Result<(), String> {
    let region = video_rect(video, "region").ok_or("no region")?;
    let picture = video_rect(video, "picture").ok_or("no picture")?;
    let fitted = video_rect(video, "fitted").ok_or("no fitted box")?;
    video_rect(video, "hud").ok_or("no HUD rectangle (not drawn)")?;
    if video["overlaps_hud"] != json!(false) {
        return Err("the picture meets the HUD".into());
    }
    if fitted.2 > region.2 + EDGE_TOLERANCE_PT {
        return Err("the picture is scaled up".into());
    }
    let ins = &video["insets"];
    let get = |k: &str| ins[k].as_f64().unwrap_or_default();
    let room_cx = region.0 + get("left") + (region.2 - get("left") - get("right")) / 2.0;
    let room_cy = region.1 + get("top") + (region.3 - get("top") - get("bottom")) / 2.0;
    let (cx, cy) = (picture.0 + picture.2 / 2.0, picture.1 + picture.3 / 2.0);
    if (cx - room_cx).abs() > EDGE_TOLERANCE_PT || (cy - room_cy).abs() > EDGE_TOLERANCE_PT {
        return Err(format!(
            "not centred: picture centre ({cx:.1}, {cy:.1}), room centre ({room_cx:.1}, {room_cy:.1})"
        ));
    }
    layer_holds_fitted(video)
}

/// The HUD closed: the picture's box is the whole region again, and the layer holds it.
pub(crate) fn video_whole(video: &Value) -> Result<(), String> {
    let region = video_rect(video, "region").ok_or("no region")?;
    let fitted = video_rect(video, "fitted").ok_or("no fitted box")?;
    if !same_rect(region, fitted) {
        return Err(format!("fitted {fitted:?} is not the region {region:?}"));
    }
    layer_holds_fitted(video)
}

#[cfg(test)]
mod room_tests {
    use super::*;

    fn video(fitted: (f64, f64, f64, f64), picture: (f64, f64, f64, f64), left: f64) -> Value {
        let rect =
            |r: (f64, f64, f64, f64)| json!({"x": r.0, "y": r.1, "width": r.2, "height": r.3});
        json!({
            "region": rect((0.0, 0.0, 1000.0, 1000.0)),
            "fitted": rect(fitted),
            "applied": rect(fitted),
            "picture": rect(picture),
            "hud": rect((0.0, 0.0, left, 1000.0)),
            "overlaps_hud": false,
            "insets": {"top": 0.0, "right": 0.0, "bottom": 0.0, "left": left},
        })
    }

    /// A 1:2 picture in a square region is pillarboxed (250 pt bars); a 100 pt left dock fits in
    /// its bar, so the picture keeps its size (scale 1) and only moves to the room's centre: right.
    #[test]
    fn a_pillarbox_wider_than_the_dock_keeps_scale_one() {
        let fits = video(
            (50.0, 0.0, 1000.0, 1000.0),
            (300.0, 0.0, 500.0, 1000.0),
            100.0,
        );
        assert_eq!(video_made_room(&fits), Ok(()));
        // Left where it was (centred in the region, not the room): refused.
        let stayed = video(
            (0.0, 0.0, 1000.0, 1000.0),
            (250.0, 0.0, 500.0, 1000.0),
            100.0,
        );
        assert!(video_made_room(&stayed).is_err());
    }

    #[test]
    fn the_layer_must_hold_the_fitted_box() {
        let mut v = video(
            (50.0, 0.0, 1000.0, 1000.0),
            (300.0, 0.0, 500.0, 1000.0),
            100.0,
        );
        v["applied"]["x"] = json!(90.0);
        assert!(video_made_room(&v).is_err());
    }
}
