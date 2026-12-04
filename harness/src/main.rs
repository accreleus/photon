use clap::{Parser, ValueEnum};
use quasar_client_core::media_candidate::{
    CandidateKind, MeasurementClock, MediaCandidate, NativeSurface, SystemMeasurementClock,
};
use quasar_harness::evidence::{
    sanitized_evidence, write_runtime_evidence, DeviceIdentity, DiscoveryRecord, StreamIdentity,
};
use quasar_harness::expectations::{FixturePack, WireSignature};
use quasar_harness::fake::{FakeCandidate, FakeCandidateExt as _, FakeControl, FakeProbe};
use quasar_harness::network::{NetworkProfile, NetworkProfileKind, NoopNetworkController};
use quasar_harness::runner::{EvidenceIdentity, HarnessRunner, RunPlan, ScenarioKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(feature = "candidate-gstreamer")]
use std::time::Duration;

/// Subcommands. Everything else about the harness is a flag, because a run is one shape; this is
/// the one operation that is not a run.
#[derive(Debug, clap::Subcommand)]
enum Command {
    /// Delete sessions left behind by runs whose process died before it could clean up.
    Recover {
        /// Only act on records whose control plane URL contains this substring.
        #[arg(long)]
        host: Option<String>,
    },
    /// Print the launch profiles this device is offered, and the rungs under each.
    ///
    /// The ladder is per-device: the host walks a launch profile's rungs and picks the highest
    /// one the client claims to decode, so what a run negotiates is only explicable with this in
    /// front of you. Reads `GET /v1/me/profiles` after posting the same capability report a run
    /// posts, because the answer depends on it.
    Profiles {
        /// Emit the ladder as JSON instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// Print the app catalogue this identity is offered, id first.
    ///
    /// Which app a run launches decides what its evidence is evidence *of*, and a rig offers
    /// several. The id is printed first so it can be pasted straight into `QUASAR_APP`, which is
    /// the one form of the query that cannot be ambiguous.
    ListApps {
        /// Emit the catalogue as JSON instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// Run the launch -> first frame -> stop -> DELETE cycle N times against a real host.
    ///
    /// The specification's soak gate. Each cycle is a whole session: admitted, negotiated,
    /// decoded, stopped and deleted. Nothing is held open, because what is under test is the
    /// lifecycle rather than the stream.
    Cycles {
        /// How many cycles to attempt.
        #[arg(long, default_value_t = 100)]
        count: usize,
        /// Launch profile to use for every cycle.
        #[arg(long, default_value = "1080p60")]
        profile: String,
        /// Stop after this many consecutive failures rather than grinding a struggling rig.
        #[arg(long, default_value_t = 3)]
        abort_after: usize,
        /// Where to write the per-cycle record.
        #[arg(long, default_value = "artifacts/runtime/cycles.json")]
        out: PathBuf,
    },
    /// The NCR-17 impaired-network certification matrix (#69).
    ///
    /// Two halves, deliberately separate. `--plan` prints the conditions and the impairment each
    /// one needs, which is what an operator applies on the rig side; `--from-evidence` reduces the
    /// per-condition evidence files a run produced into the matrix, with a verdict per row.
    ///
    /// They are separate because the impairment is applied on the *rig*, not by this process:
    /// netem lives on the host's interface, and a harness that pretended to apply it would be
    /// reporting a link it never touched. The `network_applied` flag each evidence file carries is
    /// what connects the two, and a row whose impairment never applied is reported inconclusive
    /// rather than passed.
    Impaired {
        /// Print the condition matrix and the impairment each row needs, then exit.
        #[arg(long, conflicts_with = "from_evidence")]
        plan: bool,
        /// Reduce a directory of per-condition evidence JSON into the matrix.
        ///
        /// Files are matched by their condition name (`clean.json`, `loss1.json`, …), so the
        /// mapping from a file to the row it describes is not positional.
        #[arg(long, value_name = "DIR")]
        from_evidence: Option<PathBuf>,
    },
    /// CONNECT-SPEC Step 0: log in, launch, negotiate, hold, and stop — one line per transition.
    ///
    /// Reads `QUASAR_URL`, `QUASAR_EMAIL`, `QUASAR_PASSWORD`, `QUASAR_APP` (required, exact match
    /// on id or name), `QUASAR_PROFILE`, `QUASAR_HOLD_SECS` (default 20) and `QUASAR_TLS_SHA256`
    /// (optional pin; derived from the server when absent). Available without the
    /// `candidate-gstreamer` feature: without it, media is a [`quasar_harness::fake::FakeCandidate`]
    /// rather than the real GStreamer engine, so the run still proves the control-plane sequence
    /// end to end but not real decode — `quasar-harness trace` says which it used.
    Trace,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Adapter {
    FakeGstreamer,
    FakeLibwebrtc,
    #[cfg(feature = "candidate-gstreamer")]
    Gstreamer,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Topology {
    CleanLan,
    Wifi,
    ImpairedWifi,
    Vpn,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Scenario {
    Baseline,
    Microphone,
    Recovery,
    Reattach,
    Takeover,
    Swap,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Wire {
    H264Basic,
    H264AbrFec,
    H265,
    Av1,
}

impl From<Wire> for WireSignature {
    fn from(value: Wire) -> Self {
        match value {
            Wire::H264Basic => Self::H264Basic,
            Wire::H264AbrFec => Self::H264AbrFec,
            Wire::H265 => Self::H265,
            Wire::Av1 => Self::Av1,
        }
    }
}

impl From<Scenario> for ScenarioKind {
    fn from(value: Scenario) -> Self {
        match value {
            Scenario::Baseline => Self::Baseline,
            Scenario::Microphone => Self::Microphone,
            Scenario::Recovery => Self::Recovery,
            Scenario::Reattach => Self::Reattach,
            Scenario::Takeover => Self::Takeover,
            Scenario::Swap => Self::Swap,
        }
    }
}

impl From<Topology> for NetworkProfileKind {
    fn from(value: Topology) -> Self {
        match value {
            Topology::CleanLan => Self::CleanLan,
            Topology::Wifi => Self::Wifi,
            Topology::ImpairedWifi => Self::ImpairedWifi,
            Topology::Vpn => Self::Vpn,
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "quasar-harness",
    about = "Candidate-neutral Quasar media conformance harness"
)]
struct Args {
    #[arg(long, value_enum, default_value_t = Adapter::FakeGstreamer)]
    adapter: Adapter,
    #[arg(long, value_enum, default_value_t = Topology::CleanLan)]
    topology: Topology,
    #[arg(long, value_enum, default_value_t = Scenario::Baseline)]
    scenario: Scenario,
    #[arg(long, value_enum, default_value_t = Wire::H264Basic)]
    wire: Wire,
    #[arg(long, default_value = "1080p120")]
    profile: String,
    #[arg(long, default_value = "artifacts/runtime")]
    evidence_dir: PathBuf,
    #[arg(long, default_value = "local-contract-run")]
    evidence_name: String,
    /// How long `--adapter gstreamer` holds a live session open and collects, in seconds.
    #[arg(long, default_value_t = 60)]
    duration_s: u64,
    #[command(subcommand)]
    command: Option<Command>,
    /// Internal: run the media engine half of a live run, under a supervisor.
    ///
    /// Hidden because it is not a mode anyone should select. `--adapter gstreamer` spawns this
    /// automatically; running it directly gets you the old, unsupervised behaviour, where a crash
    /// in a C plugin leaks the session.
    #[arg(long, hide = true)]
    worker: bool,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    // Not feature-gated: the control-plane sequence it proves needs no GStreamer at all, and a
    // dry run against a fake candidate is exactly what must keep working in a default build (see
    // `Command::Trace`'s doc comment and `harness/tests/trace_transitions.rs`).
    if matches!(args.command, Some(Command::Trace)) {
        return run_trace();
    }
    #[cfg(feature = "candidate-gstreamer")]
    match &args.command {
        Some(Command::Recover { host }) => return recover_sessions(host.as_deref()),
        Some(Command::Profiles { json }) => return list_profiles(*json),
        Some(Command::ListApps { json }) => return list_apps(*json),
        Some(Command::Cycles {
            count,
            profile,
            abort_after,
            out,
        }) => return run_cycles(&args, *count, profile, *abort_after, out),
        // Offline: it plans the matrix or reduces recorded evidence, and never touches a rig.
        Some(Command::Impaired {
            plan,
            from_evidence,
        }) => return run_impaired(*plan, from_evidence.as_deref()),
        Some(Command::Trace) => unreachable!("handled unconditionally above"),
        None => {}
    }
    #[cfg(not(feature = "candidate-gstreamer"))]
    if let Some(Command::Impaired {
        plan,
        from_evidence,
    }) = &args.command
    {
        return run_impaired(*plan, from_evidence.as_deref());
    }
    #[cfg(not(feature = "candidate-gstreamer"))]
    if args.command.is_some() {
        return Err(
            "this subcommand needs the candidate-gstreamer feature (it talks to a rig)".into(),
        );
    }
    // The live adapter no longer refuses outright (MED-03): real control, real TLS and a real
    // candidate now exist, so a live session can be *observed*. What has not moved is the
    // certification gate — `observe_live` records `certifying: false` and lists every metric the
    // certification path would still have demanded. See `HarnessRunner::observe_live`.
    #[cfg(feature = "candidate-gstreamer")]
    if matches!(args.adapter, Adapter::Gstreamer) {
        // Two halves, two processes. The supervisor holds no engine and outlives a crash in one;
        // see `quasar_harness::supervisor` for why an in-process lease is not enough.
        return if args.worker {
            run_live(&args)
        } else {
            supervise_live(&args)
        };
    }
    let candidate_kind = match args.adapter {
        Adapter::FakeGstreamer => CandidateKind::Gstreamer,
        Adapter::FakeLibwebrtc => CandidateKind::Libwebrtc,
        #[cfg(feature = "candidate-gstreamer")]
        Adapter::Gstreamer => CandidateKind::Gstreamer,
    };
    let network = NetworkProfile::named(args.topology.into());
    let wire_signature = args.wire.into();
    let mut plan = RunPlan::new(
        args.scenario.into(),
        network,
        NativeSurface::headless(1920, 1080),
        args.profile.clone(),
    );
    plan.wire_signature = wire_signature;
    let identity = EvidenceIdentity {
        client_revision: env!("CARGO_PKG_VERSION").into(),
        discovery: DiscoveryRecord {
            server_name: "deterministic-local".into(),
            server_url: "none".into(),
            quasar_revision: "fixture".into(),
            protocol_revision: quasar_client_core::CONTRACT_VERSION.into(),
            gstreamer_version: "pending-ncr-05".into(),
            libnice_version: "pending-ncr-05".into(),
            advertised_codecs: vec!["h264".into()],
            configured_encoder: "deterministic-fake".into(),
            enabled_rungs: vec![args.profile.clone()],
            audio_stack: "deterministic-fake-opus".into(),
            microphone_enabled: true,
            fec_enabled: true,
            input_channel: "reliable-ordered".into(),
            ice_servers_present: false,
        },
        device: DeviceIdentity {
            model: "contract-harness".into(),
            os: std::env::consts::OS.into(),
            architecture: std::env::consts::ARCH.into(),
            display: "headless-1920x1080".into(),
        },
        stream: StreamIdentity {
            profile_id: args.profile,
            codec_signature: wire_label(wire_signature).into(),
            encoder_family: "deterministic-fake".into(),
        },
    };

    let clock: Arc<dyn MeasurementClock> = Arc::new(SystemMeasurementClock::new());
    let runner = HarnessRunner::with_clock(Arc::clone(&clock));
    let mut control = FakeControl::default();
    let mut candidate: Box<dyn MediaCandidate> = match args.adapter {
        Adapter::FakeGstreamer | Adapter::FakeLibwebrtc => Box::new(FakeCandidate::new(
            candidate_kind,
            FixturePack::Current,
            plan.wire_signature,
            Arc::clone(&control.state),
        )),
        #[cfg(feature = "candidate-gstreamer")]
        Adapter::Gstreamer => unreachable!("the live adapter returns from run_live above"),
    };
    let mut network = NoopNetworkController::default();
    let mut probe = FakeProbe::new(clock);
    let report = runner.run(
        &mut control,
        &mut network,
        &mut probe,
        candidate.as_mut(),
        &plan,
        identity,
    )?;
    let path = write_runtime_evidence(&args.evidence_dir, &args.evidence_name, &report)
        .map_err(std::io::Error::other)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&sanitized_evidence(&report)?)?
    );
    eprintln!("runtime evidence: {}", path.display());
    Ok(())
}

/// The supervising half of a live run: spawn the worker, then clean up after it whatever it did.
///
/// This process never initialises GStreamer, never constructs a candidate and never touches a
/// decoded frame — everything that has ever crashed the harness is on the other side of the fork.
/// What it does own is the DELETE, and it issues one on every ending, including the ones where
/// the worker could not run a single line of its own cleanup.
#[cfg(feature = "candidate-gstreamer")]
fn supervise_live(args: &Args) -> Result<(), Box<dyn std::error::Error>> {
    use quasar_harness::live::LiveConfig;
    use quasar_harness::supervisor::{
        clean_up_after, supervise, RunScratch, CRASH_FILE_ENV, SESSION_FILE_ENV, WORKER_ENV,
    };
    use std::process::Command;

    let config = LiveConfig::from_env()?;
    let scratch = RunScratch::create(&config.api_base)?;
    eprintln!(
        "harness-supervisor: supervising a live run; the worker records its session at {}",
        scratch.session_file.display()
    );

    let executable = std::env::current_exe()?;
    let forwarded: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    // Before the child exists, so no interrupt can land on the supervisor at all. The worker
    // resets the inherited disposition and installs its own handler; see `ignore_interrupt`.
    quasar_harness::supervisor::ignore_interrupt();
    let end = supervise(Duration::from_secs(args.duration_s), || {
        Command::new(executable)
            .args(forwarded)
            .arg("--worker")
            .env(WORKER_ENV, "1")
            .env(SESSION_FILE_ENV, &scratch.session_file)
            .env(CRASH_FILE_ENV, &scratch.crash_file)
            .spawn()
    })?;

    // Before the exit code is honoured: a run that ends badly is exactly the run whose session
    // most needs deleting, so cleanup is never skipped on the way out.
    let cleanup = clean_up_after(&config, &scratch, end);

    match (end.exit_code(), cleanup) {
        (0, Ok(())) => Ok(()),
        (0, Err(error)) => Err(error.into()),
        (code, cleanup) => {
            if let Err(error) = cleanup {
                eprintln!("harness-supervisor: cleanup also failed: {error}");
            }
            // The worker's ending, reported as this process's ending. A crash must not be able to
            // look like a pass just because the supervisor exited tidily. `process::exit` runs no
            // destructors, so the record directory is removed here rather than left for a `Drop`
            // that will not run — a leftover record would be swept later as an abandoned run and
            // provoke a DELETE for a session that was already cleaned up.
            eprintln!("harness-supervisor: exiting {code} because the worker {end}");
            drop(scratch);
            std::process::exit(code)
        }
    }
}

/// Print the app catalogue, so a run can name an app instead of guessing at one.
#[cfg(feature = "candidate-gstreamer")]
fn list_apps(json: bool) -> Result<(), Box<dyn std::error::Error>> {
    use quasar_harness::live::{format_app_catalogue, LiveConfig, LiveControl, DEFAULT_APP};

    let config = LiveConfig::from_env()?;
    let control = LiveControl::connect(config)?;
    let catalogue = control.app_catalogue()?;

    if json {
        let rows: Vec<_> = catalogue
            .iter()
            .map(|app| serde_json::json!({ "id": app.id, "name": app.name }))
            .collect();
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }

    println!("{}", format_app_catalogue(&catalogue));
    eprintln!(
        "harness-list-apps: QUASAR_APP takes an id, an exact name, or a substring matching \
         exactly one of the above. Default: {DEFAULT_APP:?}"
    );
    Ok(())
}

/// Print the ladder this device is offered.
#[cfg(feature = "candidate-gstreamer")]
fn list_profiles(json: bool) -> Result<(), Box<dyn std::error::Error>> {
    use quasar_harness::live::{LiveConfig, LiveControl};

    let config = LiveConfig::from_env()?;
    let control = LiveControl::connect(config)?;
    let ladder = control.profile_ladder()?;

    if json {
        println!("{}", serde_json::to_string_pretty(&ladder)?);
        return Ok(());
    }

    for profile in &ladder {
        println!(
            "{:<10} {:<9} {}x{}@{} {} kbps  {}",
            profile.id,
            profile.eligibility,
            profile.width,
            profile.height,
            profile.fps,
            profile.bitrate_kbps,
            profile.display_name
        );
        for rung in &profile.rungs {
            println!(
                "    {:<22} {:<5} {}x{}@{:<4} {}",
                rung.id, rung.codec, rung.width, rung.height, rung.fps, rung.eligibility
            );
        }
    }
    eprintln!("{} launch profile(s)", ladder.len());
    Ok(())
}

/// The specification's soak gate: N whole sessions, one after another.
///
/// Each cycle is a launch, a first frame, a stop and a DELETE. Nothing is held open — what is
/// under test is the lifecycle, not the stream — so a cycle costs about as long as a launch.
///
/// Two things make this trustworthy rather than a loop that prints "done". The supervised
/// harness's own machinery deletes a session on every ending, so a cycle that dies still cleans
/// up; and `GET /v1/sessions` is read at the end, so "none leaked" is a reading rather than an
/// assumption. It stops early after `--abort-after` consecutive failures, because grinding a rig
/// that is already failing produces worse data and a worse rig.
#[cfg(feature = "candidate-gstreamer")]
fn run_cycles(
    args: &Args,
    count: usize,
    profile: &str,
    abort_after: usize,
    out: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    use quasar_harness::live::{AbsentProbe, LiveConfig, LiveControl};
    use quasar_harness::runner::{CycleArtifact, CycleDiagnosis, CycleRecord, LiveObservation};
    use std::sync::atomic::{AtomicBool, Ordering};

    let config = LiveConfig::from_env()?;
    eprintln!("harness-cycles: control plane {}", config.api_base);

    let interrupt = Arc::new(AtomicBool::new(false));
    let signal_flag = Arc::clone(&interrupt);
    ctrlc::set_handler(move || {
        eprintln!("harness-cycles: interrupt received; finishing the current cycle and stopping");
        signal_flag.store(true, Ordering::SeqCst);
    })?;

    let clock: Arc<dyn MeasurementClock> = Arc::new(SystemMeasurementClock::new());
    let runner = HarnessRunner::with_clock(Arc::clone(&clock));
    let started = std::time::Instant::now();
    let mut records: Vec<CycleRecord> = Vec::with_capacity(count);
    let mut consecutive_failures = 0usize;

    for cycle in 1..=count {
        if interrupt.load(Ordering::SeqCst) {
            eprintln!("harness-cycles: stopping before cycle {cycle} at the operator's request");
            break;
        }

        // Wait for the previous session to be gone before launching the next one.
        //
        // DELETE is accepted with 202 and the session passes through `stopping`, so the slot is
        // not free the instant a cycle returns. A rig with one encode slot answers the next
        // POST /v1/sessions with `capacity exhausted` — which is the rig behaving correctly and
        // the loop being impatient. Found on lab-host: cycle 1 passed, cycles 2-4 failed on capacity
        // within four seconds.
        if let Err(error) = wait_for_capacity(&config, Duration::from_secs(60)) {
            records.push(CycleRecord {
                cycle,
                session_id: None,
                first_frame_ms: None,
                first_frame_seen: false,
                stop_ms: None,
                diagnosis: None,
                failure: Some(format!("the previous session never cleared: {error}")),
            });
            eprintln!("harness-cycles: {cycle}/{count} FAILED: {error}");
            consecutive_failures += 1;
            if consecutive_failures >= abort_after {
                eprintln!(
                    "harness-cycles: {consecutive_failures} consecutive failures; stopping rather \
                     than grinding a rig that is already struggling"
                );
                break;
            }
            continue;
        }

        // Setup failures are this cycle's failures, not the run's. A `?` here abandoned the loop
        // on a transient control-plane blip and threw away every cycle still to come, which is
        // the opposite of what a soak test is for: the abort rule below already decides when a
        // rig has had enough.
        let mut control = match LiveControl::connect(config.clone()) {
            Ok(control) => control,
            Err(error) => {
                consecutive_failures += 1;
                eprintln!("harness-cycles: {cycle}/{count} FAILED: {error}");
                records.push(CycleRecord {
                    cycle,
                    session_id: None,
                    first_frame_ms: None,
                    first_frame_seen: false,
                    stop_ms: None,
                    diagnosis: None,
                    failure: Some(format!("could not reach the control plane: {error}")),
                });
                if consecutive_failures >= abort_after {
                    eprintln!(
                        "harness-cycles: {consecutive_failures} consecutive failures; stopping"
                    );
                    break;
                }
                continue;
            }
        };
        control.watch_interrupt(Arc::clone(&interrupt));
        let resolved = match control.resolve_profile(profile) {
            Ok(resolved) => resolved,
            Err(error) => {
                consecutive_failures += 1;
                eprintln!("harness-cycles: {cycle}/{count} FAILED: {error}");
                records.push(CycleRecord {
                    cycle,
                    session_id: None,
                    first_frame_ms: None,
                    first_frame_seen: false,
                    stop_ms: None,
                    diagnosis: None,
                    failure: Some(format!(
                        "profile {profile:?} could not be resolved: {error}"
                    )),
                });
                if consecutive_failures >= abort_after {
                    eprintln!(
                        "harness-cycles: {consecutive_failures} consecutive failures; stopping"
                    );
                    break;
                }
                continue;
            }
        };

        let mut plan = RunPlan::new(
            args.scenario.into(),
            NetworkProfile::named(args.topology.into()),
            NativeSurface::headless(1920, 1080),
            resolved.clone(),
        );
        plan.wire_signature = args.wire.into();
        plan.candidate_config.trust = quasar_client_core::media_candidate::TrustPolicy {
            pin: match signaling_pin_override()?.or(config.tls_pin) {
                Some(sha256) => quasar_client_core::media_candidate::ServerPin::Leaf { sha256 },
                None => quasar_client_core::media_candidate::ServerPin::None,
            },
            // Rigs serve HTTPS/WSS; nothing here ever speaks plaintext.
            allow_insecure_http: false,
        };

        let mut candidate = quasar_client_core::media_gstreamer::GstreamerCandidate::new();
        let mut network = NoopNetworkController::default();
        let mut probe = AbsentProbe;
        let identity = live_identity(&control, &resolved);
        let announced = Arc::new(std::sync::Mutex::new(None::<uuid::Uuid>));
        let announce = Arc::clone(&announced);

        // A short hold, not zero: the lifecycle is the subject, but the first-frame metric is
        // emitted on the frame and collected on the next drain, so a cycle that tore down
        // instantly could decode a frame and still record no measurement of it. Half a second is
        // long enough to drain and short enough that a hundred cycles stay a soak test rather
        // than an evening. (Found the hard way: a 100/100 run where two cycles had no
        // FirstFrameMs sample despite stopping cleanly.)
        let observation = LiveObservation::new(
            Duration::from_millis(500),
            Arc::clone(&interrupt),
            Box::new(move |session_id| {
                if let Ok(mut slot) = announce.lock() {
                    *slot = Some(session_id);
                }
            }),
        );

        let outcome = runner.observe_live(
            &mut control,
            &mut network,
            &mut probe,
            &mut candidate,
            &plan,
            identity,
            observation,
        );
        let session_id = announced.lock().ok().and_then(|slot| *slot);

        let record = match outcome {
            Ok(report) => {
                let first_frame = first_frame_of(&report);
                let first_frame_seen = CycleDiagnosis::saw_first_frame(&report);
                // The gate is "launch -> first frame -> stop -> DELETE", so it is judged on
                // whether a frame arrived, not on whether the measurement of it survived. Those
                // came apart on lab-host: four cycles in a hundred reached the milestone at ~2.4 s,
                // stopped cleanly, and left no `FirstFrameMs` sample. Judging on the metric
                // called them failures and sent the investigation after signaling, which was
                // never involved.
                let failure = match (report.candidate_stopped, first_frame_seen) {
                    (false, _) => Some("the candidate did not report a clean stop".to_owned()),
                    (true, false) => Some("no first frame arrived".to_owned()),
                    (true, true) => None,
                };
                CycleRecord {
                    cycle,
                    session_id: Some(report.session_id),
                    first_frame_ms: first_frame,
                    first_frame_seen,
                    stop_ms: Some(report.stop_ms),
                    // Kept for a failure, and for the frame-without-measurement case, which is
                    // not a failure but is the only trace of an instrumentation gap.
                    diagnosis: (failure.is_some() || first_frame.is_none())
                        .then(|| CycleDiagnosis::from_report(&report)),
                    failure,
                }
            }
            Err(error) => CycleRecord {
                cycle,
                session_id,
                first_frame_ms: None,
                first_frame_seen: false,
                stop_ms: None,
                diagnosis: None,
                failure: Some(error.to_string()),
            },
        };

        match &record.failure {
            None => {
                consecutive_failures = 0;
                eprintln!(
                    "harness-cycles: {cycle}/{count} ok  first_frame={:.0}ms stop={:.0}ms  elapsed={:.0}s",
                    record.first_frame_ms.unwrap_or(f64::NAN),
                    record.stop_ms.unwrap_or(f64::NAN),
                    started.elapsed().as_secs_f64()
                );
            }
            Some(failure) => {
                consecutive_failures += 1;
                eprintln!("harness-cycles: {cycle}/{count} FAILED: {failure}");
                if let Some(diagnosis) = &record.diagnosis {
                    eprintln!("harness-cycles:   reached: {:?}", diagnosis.reached);
                    eprintln!("harness-cycles:   missing: {:?}", diagnosis.missing);
                    for event in &diagnosis.events {
                        eprintln!("harness-cycles:   event: {event}");
                    }
                }
            }
        }
        records.push(record);

        if consecutive_failures >= abort_after {
            eprintln!(
                "harness-cycles: {consecutive_failures} consecutive failures; stopping rather \
                 than grinding a rig that is already struggling"
            );
            break;
        }
    }

    let artifact = CycleArtifact::new(records);
    let summary = &artifact.summary;
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(out, serde_json::to_string_pretty(&artifact)?)?;

    eprintln!(
        "harness-cycles: {}/{} succeeded in {:.0}s; record at {}",
        summary.succeeded,
        summary.attempted,
        started.elapsed().as_secs_f64(),
        out.display()
    );
    if let Some(first_frame) = &summary.first_frame_ms {
        eprintln!(
            "harness-cycles: first frame p50={:.0}ms p95={:.0}ms max={:.0}ms",
            first_frame.p50, first_frame.p95, first_frame.max
        );
    }
    if let Some(stop) = &summary.stop_ms {
        eprintln!(
            "harness-cycles: stop p50={:.0}ms p95={:.0}ms max={:.0}ms",
            stop.p50, stop.p95, stop.max
        );
    }
    if summary.first_frame_unmeasured > 0 {
        eprintln!(
            "harness-cycles: {} cycle(s) decoded a frame the instrumentation did not measure; \
             they pass the gate and their timings are absent from the figures above",
            summary.first_frame_unmeasured
        );
    }

    // The claim is "none leaked", so it is read rather than assumed.
    let remaining = quasar_harness::live::remaining_sessions(&config)?;
    if remaining.is_empty() {
        eprintln!("harness-cycles: GET /v1/sessions shows no live sessions for this identity");
    } else {
        eprintln!("harness-cycles: WARNING sessions still live: {remaining:?}");
        return Err(format!("{} session(s) survived the cycles", remaining.len()).into());
    }

    if summary.passed(count) {
        Ok(())
    } else {
        Err(format!(
            "{} of {} attempted cycles failed ({count} were requested)",
            summary.failed, summary.attempted
        )
        .into())
    }
}

/// Block until this identity holds no sessions, so the next launch has a slot to land in.
///
/// Polls rather than sleeps a fixed amount: a teardown that finishes in a second should not cost
/// the loop ten, and one that takes twenty should not be raced.
#[cfg(feature = "candidate-gstreamer")]
fn wait_for_capacity(
    config: &quasar_harness::live::LiveConfig,
    budget: Duration,
) -> Result<(), String> {
    let deadline = std::time::Instant::now() + budget;
    loop {
        match quasar_harness::live::remaining_sessions(config) {
            Ok(remaining) if remaining.is_empty() => return Ok(()),
            Ok(remaining) => {
                if std::time::Instant::now() >= deadline {
                    return Err(format!(
                        "still holding {} session(s) after {} s: {remaining:?}",
                        remaining.len(),
                        budget.as_secs()
                    ));
                }
            }
            // A control-plane blip is not a reason to declare the rig full; retry until the
            // deadline and let the deadline be the judge.
            Err(error) => {
                if std::time::Instant::now() >= deadline {
                    return Err(format!("could not read GET /v1/sessions: {error}"));
                }
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// The final reading of a cumulative gauge, for the summary line.
///
/// These counters only ever climb, so the maximum sample *is* the session total. `absent` rather
/// than `0` when nothing was recorded: for FEC that is the difference between "no ULPFEC decoder
/// was ever negotiated" and "FEC was there and recovered nothing", and those are not the same
/// finding.
#[cfg(feature = "candidate-gstreamer")]
fn gauge_summary(
    evidence: &quasar_harness::evidence::RunEvidence,
    name: quasar_client_core::media_candidate::MetricName,
) -> String {
    evidence
        .metrics
        .iter()
        .find(|metric| metric.name == name)
        .map(|metric| format!("{:.0}", metric.distribution.max))
        .unwrap_or_else(|| "absent".to_owned())
}

/// The first-frame measurement a live report recorded, if it got one.
#[cfg(feature = "candidate-gstreamer")]
fn first_frame_of(report: &quasar_harness::runner::LiveReport) -> Option<f64> {
    report
        .evidence
        .metrics
        .iter()
        .find(|metric| {
            matches!(
                metric.name,
                quasar_client_core::media_candidate::MetricName::FirstFrameMs
            )
        })
        .map(|metric| metric.distribution.p50)
}

/// Sweep run records left by supervisors that died before they could clean up.
///
/// The supervisor covers a worker that crashes. Nothing covers a supervisor that is itself killed
/// — `SIGKILL`, a closed laptop, a power cut — so its record stays on disk naming a session
/// nobody will delete. This is how that record is redeemed, and why the records live at a fixed,
/// documented path instead of a random temp directory.
#[cfg(feature = "candidate-gstreamer")]
fn recover_sessions(host: Option<&str>) -> Result<(), Box<dyn std::error::Error>> {
    use quasar_harness::live::LiveConfig;

    let config = LiveConfig::from_env()?;
    eprintln!("harness-recover: control plane {}", config.api_base);
    let deleted = quasar_harness::supervisor::recover(&config, host)?;
    eprintln!("harness-recover: deleted {deleted} abandoned session(s)");
    Ok(())
}

/// Drive one bounded live session against a real rig (MED-03).
///
/// Everything about cleanup here is belt and braces on purpose: a live run holds a real encode
/// reservation on a shared rig, and an orphaned session costs the next person a slot.
///
/// 1. `SessionLease` inside the runner deletes on the normal path, on every error path, and
///    during panic unwind.
/// 2. An interrupt is turned into a `HarnessFailure`, not an exit, at every blocking point in
///    the run — so Ctrl-C leaves through the same unwind as any other failure and the lease
///    still deletes. A second interrupt deletes the session itself before exiting, because
///    `process::exit` runs no destructors.
/// 3. The run re-reads `GET /v1/sessions` afterwards and fails if anything of its own survived,
///    so it proves the cleanup rather than asserting it.
#[cfg(feature = "candidate-gstreamer")]
fn run_live(args: &Args) -> Result<(), Box<dyn std::error::Error>> {
    use quasar_harness::live::{AbsentProbe, LiveConfig, LiveControl};
    use quasar_harness::runner::LiveObservation;
    use std::sync::atomic::{AtomicBool, Ordering};

    let config = LiveConfig::from_env()?;
    eprintln!("harness-live: control plane {}", config.api_base);

    // The supervisor ignores SIGINT and `SIG_IGN` survives exec, so the worker restores the
    // default disposition before `ctrlc` installs its handler below. Without this the worker
    // would inherit the deafness meant for its parent and Ctrl-C would do nothing at all.
    quasar_harness::supervisor::accept_interrupt();

    // Installed before the engine exists, because the thing it guards against is the engine
    // dying before anything else gets to run. An unsupervised run (no `--worker`, no files in
    // the environment) simply has no crash file to write to and keeps its old behaviour.
    let crash_file =
        std::env::var_os(quasar_harness::supervisor::CRASH_FILE_ENV).map(PathBuf::from);
    let session_file =
        std::env::var_os(quasar_harness::supervisor::SESSION_FILE_ENV).map(PathBuf::from);
    if let Some(path) = &crash_file {
        if let Err(error) = quasar_harness::crash_guard::install(path) {
            // Not fatal: the supervisor's DELETE covers the same ground, and refusing to run
            // because the *second* safety net could not be strung would be the wrong trade.
            eprintln!("harness-live: WARNING could not install the crash guard: {error}");
        }
    }
    if session_file.is_none() {
        eprintln!(
            "harness-live: WARNING running unsupervised; a crash in a GStreamer plugin will \
             leak this session. Use `--adapter gstreamer` without `--worker` to be supervised."
        );
    }

    let interrupt = Arc::new(AtomicBool::new(false));
    let signal_flag = Arc::clone(&interrupt);
    // Registered before anything can fail, so even a lost `LiveReport` leaves a session id the
    // operator — and the signal handler — can act on.
    let announced = Arc::new(std::sync::Mutex::new(None::<uuid::Uuid>));
    let signal_session = Arc::clone(&announced);
    let signal_config = config.clone();
    // A second Ctrl-C is the escape hatch, because a handler that swallows every interrupt is
    // worse than none. But `process::exit` runs no destructors, so it would walk straight past
    // `SessionLease` and leave a live session holding an encode slot on a shared rig. The
    // handler therefore deletes the session itself first. `ctrlc` runs this on its own thread,
    // not in an async-signal context, so a blocking HTTP call here is allowed.
    let hard_exit = Arc::new(AtomicBool::new(false));
    let hard_flag = Arc::clone(&hard_exit);
    ctrlc::set_handler(move || {
        if hard_flag.swap(true, Ordering::SeqCst) {
            let session_id = signal_session.lock().ok().and_then(|slot| *slot);
            match session_id {
                Some(session_id) => {
                    eprintln!(
                        "harness-live: second interrupt; deleting session {session_id} before exit"
                    );
                    match quasar_harness::live::delete_session(&signal_config, session_id) {
                        Ok(()) => eprintln!("harness-live: session {session_id} deleted"),
                        Err(error) => eprintln!(
                            "harness-live: could not delete session {session_id}: {error}. \
                             DELETE it manually before the rig runs out of encode slots."
                        ),
                    }
                }
                None => eprintln!("harness-live: second interrupt; no session had been created"),
            }
            std::process::exit(130);
        }
        eprintln!(
            "harness-live: interrupt received; unwinding the run so the session lease deletes it"
        );
        signal_flag.store(true, Ordering::SeqCst);
    })?;

    let mut control = LiveControl::connect(config.clone())?;
    control.watch_interrupt(Arc::clone(&interrupt));
    let profile = control.resolve_profile(&args.profile)?;
    eprintln!("harness-live: profile {profile}");

    let mut plan = RunPlan::new(
        args.scenario.into(),
        NetworkProfile::named(args.topology.into()),
        // Headless: `NullMetalSink` counts frames and drops them. Nothing is presented, so no
        // `presentedTime` exists and the playout controller adapts on submit cadence instead —
        // see `PresentHealth` in the candidate, and the evidence file, which labels the series.
        NativeSurface::headless(1920, 1080),
        profile.clone(),
    );
    plan.wire_signature = args.wire.into();
    // #102: the engine opens the signaling socket, so it needs the rig's trust policy too. Same
    // pin the control-plane client above uses — a run whose two halves disagreed about the rig's
    // certificate would be testing the wrong thing.
    plan.candidate_config.trust = quasar_client_core::media_candidate::TrustPolicy {
        // `QUASAR_SIGNALING_TLS_SHA256` overrides the pin for the signaling half only. It exists
        // so a run can prove the engine enforces the pin *itself*: with one pin for both halves,
        // a wrong value is rejected by the control plane before a session is ever created, and
        // the signaling path is never reached. Harness-only — the shipped client derives both
        // halves from the one server entry.
        pin: match signaling_pin_override()?.or(config.tls_pin) {
            Some(sha256) => quasar_client_core::media_candidate::ServerPin::Leaf { sha256 },
            None => quasar_client_core::media_candidate::ServerPin::None,
        },
        // Rigs serve HTTPS/WSS; nothing here ever speaks plaintext.
        allow_insecure_http: false,
    };

    let clock: Arc<dyn MeasurementClock> = Arc::new(SystemMeasurementClock::new());
    let runner = HarnessRunner::with_clock(Arc::clone(&clock));
    let mut candidate = quasar_client_core::media_gstreamer::GstreamerCandidate::new();
    let mut network = NoopNetworkController::default();
    let mut probe = AbsentProbe;

    let announce = Arc::clone(&announced);
    let worker_session_file = session_file.clone();

    let identity = live_identity(&control, &profile);
    let report = runner.observe_live(
        &mut control,
        &mut network,
        &mut probe,
        &mut candidate,
        &plan,
        identity,
        {
            let mut observation = LiveObservation::new(
                Duration::from_secs(args.duration_s),
                Arc::clone(&interrupt),
                Box::new(move |session_id| {
                    eprintln!("harness-live: session {session_id} created");
                    if let Ok(mut slot) = announce.lock() {
                        *slot = Some(session_id);
                    }
                    // Tell the supervisor what this process is holding, twice over: an ordinary
                    // file write for every ending, and the signal handler's pre-opened
                    // descriptor for the ending where no ordinary code runs at all.
                    quasar_harness::crash_guard::arm(session_id);
                    if let Some(path) = &worker_session_file {
                        if let Err(error) =
                            quasar_harness::supervisor::record_session(path, session_id)
                        {
                            eprintln!(
                                "harness-live: WARNING could not record session {session_id} for \
                                 the supervisor: {error}"
                            );
                        }
                    }
                    // The deliberate crash, if this run asked for one. Armed here rather than at
                    // startup so it lands where a real crash does: with a live session held.
                    if let Some(after) = quasar_harness::supervisor::scheduled_abort() {
                        eprintln!(
                            "harness-live: deliberate abort scheduled in {} s",
                            after.as_secs()
                        );
                        quasar_harness::supervisor::arm_scheduled_abort(after);
                    }
                }),
            );
            // Give the device-change step a real capture device when this machine has one; the
            // run skips that step rather than inventing a UID.
            observation.microphone_device =
                quasar_client_core::media_gstreamer::list_audio_devices(
                    quasar_client_core::media_gstreamer::AudioDirection::Input,
                )
                .unwrap_or_default()
                .into_iter()
                .find(|device| device.is_default)
                .map(|device| {
                    eprintln!(
                        "harness-live: microphone device-change target {:?} ({})",
                        device.name, device.uid
                    );
                    device.uid
                });
            // Read discovery from the live session, before the lease deletes it. Its own client:
            // the run's is borrowed by the session lease for the whole window.
            let finalize_config = config.clone();
            observation.on_finalize = Box::new(move |session_id| {
                match quasar_harness::live::session_discovery(&finalize_config, session_id) {
                    Ok(discovery) => Some(discovery),
                    Err(error) => {
                        // Loudly, not silently: falling back to the pre-launch record would put
                        // session-scoped defaults in evidence and assert them as observations.
                        eprintln!(
                            "harness-live: WARNING could not read discovery from the live \
                             session: {error}. The evidence record keeps its pre-launch values, \
                             which are NOT observations of this session."
                        );
                        None
                    }
                }
            });
            let health_config = config.clone();
            observation.on_tick = Box::new(move |session_id, elapsed| {
                if let Some(health) =
                    quasar_harness::live::session_health(&health_config, session_id)
                {
                    eprintln!("harness-live: t+{:.0}s {health}", elapsed.as_secs_f64());
                }
            });
            observation
        },
    );

    let report = match report {
        Ok(report) => report,
        Err(error) => {
            if let Ok(slot) = announced.lock() {
                if let Some(session_id) = *slot {
                    eprintln!(
                        "harness-live: run failed after session {session_id} was created; \
                         the lease deleted it on the way out"
                    );
                }
            }
            return Err(error.into());
        }
    };

    let mut report = report;
    // What the host actually negotiated, not what the run asked for.
    report.evidence.stream.codec_signature = report.evidence.effective_encoder.family.clone();
    report.evidence.stream.encoder_family = report.evidence.effective_encoder.factory.clone();
    let path = write_runtime_evidence(&args.evidence_dir, &args.evidence_name, &report.evidence)
        .map_err(std::io::Error::other)?;
    // Through `sanitized`, not `to_string_pretty`: the report embeds the evidence rather than
    // being it, and printing it directly walked straight past the redactor the file write uses.
    println!(
        "{}",
        serde_json::to_string_pretty(
            &quasar_harness::evidence::sanitized(&report).map_err(std::io::Error::other)?
        )?
    );
    eprintln!("runtime evidence: {}", path.display());
    eprintln!(
        "harness-live: session {} stopped_cleanly={} stop_ms={:.0} cleanup_succeeded={}",
        report.session_id,
        report.candidate_stopped,
        report.stop_ms,
        report.evidence.cleanup_succeeded,
    );
    // The loss-recovery outcome, on the summary line rather than only in the evidence file: a run
    // whose NACK count climbed while FEC recovered nothing is a different result from one where
    // the redundancy did the work, and that difference should not need a JSON reader to see
    // (#160). "absent" is not zero — see `MetricName::FecRecovered`.
    eprintln!(
        "harness-live: fec (video) recovered={} unrecovered={}",
        gauge_summary(
            &report.evidence,
            quasar_client_core::media_candidate::MetricName::FecRecovered
        ),
        gauge_summary(
            &report.evidence,
            quasar_client_core::media_candidate::MetricName::FecUnrecovered
        ),
    );
    for unmet in &report.unmet_requirements {
        eprintln!(
            "harness-live: NOT certifying — {} has {}/{} samples, owed by {}",
            unmet.metric, unmet.observed, unmet.required, unmet.owed_by
        );
    }

    // The session is gone, so a crash from here on orphans nothing — and telling the supervisor
    // so keeps it from issuing a DELETE for an id that is already reaped.
    quasar_harness::crash_guard::disarm();

    if session_file.is_some() {
        // Supervised: the parent re-reads `GET /v1/sessions` after its own DELETE, which is
        // strictly later and therefore the check that means something. Doing it here as well
        // would fail runs the supervisor is about to clean up.
        return Ok(());
    }
    let remaining = quasar_harness::live::remaining_sessions(&config)?;
    if remaining.is_empty() {
        eprintln!("harness-live: GET /v1/sessions shows no live sessions for this identity");
    } else {
        eprintln!("harness-live: WARNING sessions still live after cleanup: {remaining:?}");
        return Err(format!("{} session(s) survived cleanup", remaining.len()).into());
    }
    Ok(())
}

/// A signaling-only pin override, for proving the engine enforces the pin on its own half.
#[cfg(feature = "candidate-gstreamer")]
fn signaling_pin_override() -> Result<Option<[u8; 32]>, Box<dyn std::error::Error>> {
    match std::env::var("QUASAR_SIGNALING_TLS_SHA256") {
        Ok(pin) if !pin.trim().is_empty() => {
            let pin = quasar_client_core::tls_pin::parse_pin(pin.trim())?;
            eprintln!(
                "harness-live: signaling pin overridden to {}",
                quasar_client_core::tls_pin::hex_lower(&pin)
            );
            Ok(Some(pin))
        }
        _ => Ok(None),
    }
}

/// Evidence identity for a live run, read from the server and the host rather than asserted.
#[cfg(feature = "candidate-gstreamer")]
fn live_identity(control: &quasar_harness::live::LiveControl, profile: &str) -> EvidenceIdentity {
    EvidenceIdentity {
        client_revision: env!("CARGO_PKG_VERSION").into(),
        discovery: control.discovery(None),
        device: DeviceIdentity {
            model: "photon-harness-live".into(),
            os: std::env::consts::OS.into(),
            architecture: std::env::consts::ARCH.into(),
            // Stated plainly: this run had no display at all.
            display: "headless (NullMetalSink; decoded frames counted and dropped)".into(),
        },
        stream: StreamIdentity {
            profile_id: profile.to_owned(),
            // Deliberately not `--wire`. That flag selects which recorded fixture the
            // certification path compares SDP against; it does not decide what the host
            // negotiates. A gpu-test run launched with `--wire h265` was served h264, and
            // labelling the evidence from the flag would have recorded a codec the run never
            // decoded. The real value is written back from the effective encoder after the run.
            codec_signature: "negotiated-at-runtime".into(),
            encoder_family: "host-selected".into(),
        },
    }
}

fn wire_label(wire: WireSignature) -> &'static str {
    match wire {
        WireSignature::H264Basic => "h264/constrained-baseline",
        WireSignature::H264AbrFec => "h264/high/abr-fec",
        WireSignature::H265 => "h265/main",
        WireSignature::Av1 => "av1/main",
    }
}

// --- NCR-17: the impaired-network matrix (#69) -------------------------------------------

/// Print the matrix, or reduce recorded evidence into it.
fn run_impaired(
    plan: bool,
    from_evidence: Option<&Path>,
) -> Result<(), Box<dyn std::error::Error>> {
    use quasar_harness::impaired::{
        summarize_condition, Condition, ImpairedReport, Thresholds, Verdict,
    };

    if plan || from_evidence.is_none() {
        println!(
            "NCR-17 impaired-network matrix — {} conditions",
            Condition::ALL.len()
        );
        println!(
            "Apply each impairment on the rig side with scripts/dev/rig-netem.sh, run one fixed"
        );
        println!("rung under it, write that run's evidence to <dir>/<condition>.json, then reduce");
        println!("the directory with `quasar-harness impaired --from-evidence <dir>`.\n");
        println!("Per condition:");
        println!("  RIG_HOST=<rig> scripts/dev/rig-netem.sh apply <condition>");
        println!("  ... run the rung, writing <dir>/<condition>.json ...");
        println!("  RIG_HOST=<rig> scripts/dev/rig-netem.sh clear\n");
        println!("The script shapes the rig's egress to the client's UDP media only, on a `prio`");
        println!(
            "root whose priomap keeps every unclassified flow — the control plane and the SSH"
        );
        println!(
            "session driving all this — out of the shaped band. Its delay figures are the full"
        );
        println!("RTT: egress-only shaping crosses the impaired path once per round trip.\n");
        println!(
            "{:<24} {:>8} {:>10} {:>8} {:>12}  file",
            "condition", "rtt_ms", "jitter_ms", "loss_%", "burst_ms"
        );
        for condition in Condition::ALL {
            let profile = condition.profile();
            println!(
                "{:<24} {:>8} {:>10} {:>8.1} {:>12}  {}.json",
                condition.label(),
                profile.rtt_ms,
                profile.jitter_ms,
                profile.random_loss_percent,
                profile.burst_loss_ms,
                condition_file_stem(condition),
            );
        }
        println!("\nClear after every condition — `rig-netem.sh clear`, which the script's own");
        println!("EXIT/INT/TERM/HUP trap also does. A row whose impairment was not cleared fails,");
        println!("because the next row inherits it and so does the next person on the rig. The");
        println!("blackout row is the exception that needs no clear: it holds total loss for two");
        println!("seconds and restores the link itself, because the row measures the recovery.\n");
        println!("All eight rows are required. A directory holding fewer has not certified the");
        println!("matrix, however good the rows it does hold.");
        return Ok(());
    }

    let dir = from_evidence.expect("checked above");
    let thresholds = Thresholds::default();
    let mut summaries = Vec::new();
    let mut absent = Vec::new();

    for condition in Condition::ALL {
        let path = dir.join(format!("{}.json", condition_file_stem(condition)));
        if !path.is_file() {
            absent.push(condition);
            continue;
        }
        let raw = std::fs::read_to_string(&path)?;
        let evidence: quasar_harness::impaired::EvidenceView =
            serde_json::from_str(&raw).map_err(|error| format!("{}: {error}", path.display()))?;
        summaries.push(summarize_condition(condition, &evidence));
    }

    if summaries.is_empty() {
        return Err(format!(
            "no per-condition evidence found in {}. Expected files named {}",
            dir.display(),
            Condition::ALL
                .iter()
                .map(|c| format!("{}.json", condition_file_stem(*c)))
                .collect::<Vec<_>>()
                .join(", "),
        )
        .into());
    }

    let report = ImpairedReport::new(thresholds, summaries);
    println!("{}", serde_json::to_string_pretty(&report)?);

    for row in &report.rows {
        let label = row.summary.condition.label();
        match &row.verdict {
            Verdict::Pass => eprintln!("harness-impaired: {label}: PASS"),
            Verdict::PassWithFinding(findings) => {
                for finding in findings {
                    eprintln!("harness-impaired: {label}: PASS (finding) — {finding}");
                }
            }
            Verdict::Fail(reasons) => {
                for reason in reasons {
                    eprintln!("harness-impaired: {label}: FAIL — {reason}");
                }
            }
            Verdict::Inconclusive(reasons) => {
                for reason in reasons {
                    eprintln!("harness-impaired: {label}: INCONCLUSIVE — {reason}");
                }
            }
        }
    }

    // Named rather than silently missing: a matrix with a row absent has not certified that row,
    // and a summary that only lists what it found reads as though it found everything.
    for condition in &absent {
        eprintln!(
            "harness-impaired: {}: NOT RUN — no evidence file",
            condition.label()
        );
    }

    if report.certified() && absent.is_empty() {
        eprintln!("harness-impaired: every condition certified");
        Ok(())
    } else {
        Err("harness-impaired: the matrix did not certify".into())
    }
}

/// The evidence file name for a condition. Stable, so the mapping is not positional.
fn condition_file_stem(condition: quasar_harness::impaired::Condition) -> &'static str {
    use quasar_harness::impaired::Condition;
    match condition {
        Condition::Clean => "clean",
        Condition::Loss1 => "loss1",
        Condition::Loss3 => "loss3",
        Condition::Rtt50 => "rtt50",
        Condition::Jitter30 => "jitter30",
        Condition::Loss2Jitter40 => "loss2-jitter40",
        Condition::CombinedFloor => "combined-floor",
        Condition::Blackout2s => "blackout2s",
    }
}

/// `quasar-harness trace` (CONNECT-SPEC Step 0). See [`Command::Trace`]'s doc comment for the
/// env vars and the fake-vs-real split.
fn run_trace() -> Result<(), Box<dyn std::error::Error>> {
    use quasar_client_core::media_candidate::{
        MeasurementClock, ServerPin, SystemMeasurementClock, TrustPolicy,
    };
    use quasar_harness::live::{bootstrap_tls_pin, verifies_against_public_roots, PinnedTransport};
    use quasar_harness::trace::TraceConfig;
    use std::sync::atomic::{AtomicBool, Ordering};

    let config = TraceConfig::from_env()?;
    eprintln!("trace: control plane {}", config.api_base);

    let trust = match config.tls_pin {
        Some(pin) => {
            eprintln!("trace: using configured QUASAR_TLS_SHA256 pin");
            TrustPolicy {
                pin: ServerPin::Leaf { sha256: pin },
                allow_insecure_http: false,
            }
        }
        None if verifies_against_public_roots(&config.api_base) => {
            eprintln!(
                "trace: {} already verifies against the public root store; skipping the \
                 insecure pin-derivation GET",
                config.api_base
            );
            TrustPolicy {
                pin: ServerPin::None,
                allow_insecure_http: false,
            }
        }
        None => {
            eprintln!(
                "trace: no QUASAR_TLS_SHA256 and no public-root trust; deriving a pin from \
                 GET /v1/tls/certificate.pem"
            );
            let pin = bootstrap_tls_pin(&config.api_base)?;
            eprintln!(
                "trace: derived TLS pin {}",
                quasar_client_core::tls_pin::hex_lower(&pin)
            );
            TrustPolicy {
                pin: ServerPin::Leaf { sha256: pin },
                allow_insecure_http: false,
            }
        }
    };

    let transport = Arc::new(PinnedTransport::with_trust(
        &config.api_base,
        trust.clone(),
    )?);

    let interrupt = Arc::new(AtomicBool::new(false));
    let signal_flag = Arc::clone(&interrupt);
    ctrlc::set_handler(move || {
        eprintln!("trace: interrupt received; unwinding so Player's Stop guard deletes it");
        signal_flag.store(true, Ordering::SeqCst);
    })?;

    let clock: Arc<dyn MeasurementClock> = Arc::new(SystemMeasurementClock::new());

    #[cfg(feature = "candidate-gstreamer")]
    let candidate: Box<dyn quasar_client_core::media_candidate::MediaCandidate> =
        Box::new(quasar_client_core::media_gstreamer::GstreamerCandidate::new());
    #[cfg(not(feature = "candidate-gstreamer"))]
    let candidate: Box<dyn quasar_client_core::media_candidate::MediaCandidate> = {
        eprintln!(
            "trace: built without --features candidate-gstreamer; media is a FakeCandidate. \
             The control-plane sequence below is real; the media transitions are synthetic."
        );
        Box::new(quasar_harness::fake::FakeCandidate::new(
            quasar_client_core::media_candidate::CandidateKind::Gstreamer,
            quasar_harness::expectations::FixturePack::Current,
            quasar_harness::expectations::WireSignature::H264Basic,
            std::sync::Arc::new(std::sync::Mutex::new(
                quasar_harness::fake::FakeControlState::default(),
            )),
        ))
    };

    let outcome = quasar_harness::trace::run(
        transport,
        candidate,
        clock,
        &config,
        trust,
        interrupt,
        |transition| {
            println!("[{:>9.1}ms] {}", transition.at_ms, transition.line);
        },
    );

    match outcome {
        Ok(outcome) => {
            eprintln!(
                "trace: session {} completed the full sequence",
                outcome.session_id
            );
            Ok(())
        }
        Err(error) => {
            eprintln!("trace: FAILED — {error}");
            Err(error.into())
        }
    }
}
