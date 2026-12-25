use crate::evidence::{
    is_certifying, DeviceIdentity, DiscoveryRecord, EffectiveEncoder, RunEvidence, StreamIdentity,
};
use crate::expectations::{
    baseline_sdp, canonical_ping, takeover_close_code, FixturePack, WireSignature,
};
use crate::metrics::{summarize, Distribution};
use crate::network::{
    NetworkController, NetworkControllerClass, NetworkFailure, NetworkProfile, NetworkProfileKind,
};
use quasar_client_core::media_candidate::{
    CandidateCommand, CandidateConfig, CandidateEvent, CandidateFailure, CandidateRuntime,
    FailureKind, MeasurementSource, MediaCandidate, MetricName, MetricSample, NativeSurface,
    PeerConnection, ReattachMode, SystemMeasurementClock, TrackKind,
};
use quasar_client_core::player::{MediaSession, SignalingCoordinates, StreamDescription};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use uuid::Uuid;

const CLEANUP_ATTEMPTS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScenarioKind {
    Baseline,
    Microphone,
    Recovery,
    Reattach,
    Takeover,
    Swap,
}

impl ScenarioKind {
    fn label(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Microphone => "microphone",
            Self::Recovery => "recovery",
            Self::Reattach => "reattach",
            Self::Takeover => "takeover",
            Self::Swap => "swap",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RunPlan {
    pub fixture_pack: FixturePack,
    pub scenario: ScenarioKind,
    pub wire_signature: WireSignature,
    pub network: NetworkProfile,
    pub surface: NativeSurface,
    pub stream_profile_id: String,
    pub operation_timeout: Duration,
    /// Recovery budget every candidate in the run is given, so a bake-off compares recovery
    /// behaviour rather than each engine's private hard-coded limits (NCR-20 review item 8).
    pub candidate_config: CandidateConfig,
}

impl RunPlan {
    pub fn new(
        scenario: ScenarioKind,
        network: NetworkProfile,
        surface: NativeSurface,
        stream_profile_id: String,
    ) -> Self {
        Self {
            fixture_pack: FixturePack::Current,
            scenario,
            wire_signature: WireSignature::H264Basic,
            network,
            surface,
            stream_profile_id,
            operation_timeout: Duration::from_secs(10),
            candidate_config: CandidateConfig::default(),
        }
    }

    fn microphone(&self) -> bool {
        self.scenario == ScenarioKind::Microphone
    }
}

#[derive(Debug, Clone)]
pub struct EvidenceIdentity {
    pub client_revision: String,
    pub discovery: DiscoveryRecord,
    pub device: DeviceIdentity,
    pub stream: StreamIdentity,
}

/// Control operations split creation from preparation so the cleanup lease exists as soon as a
/// server-side session ID does, even if signaling decoding fails afterward.
pub trait ScenarioControl: Send {
    fn create_session(
        &mut self,
        profile_id: &str,
        microphone: bool,
    ) -> Result<Uuid, HarnessFailure>;
    fn prepare_session(&mut self, session_id: Uuid) -> Result<MediaSession, HarnessFailure>;
    fn effective_encoder(&mut self, session_id: Uuid) -> Result<EffectiveEncoder, HarnessFailure>;
    fn mint_reattach(&mut self, session_id: Uuid) -> Result<SignalingCoordinates, HarnessFailure>;
    fn request_takeover(&mut self, session_id: Uuid) -> Result<(), HarnessFailure>;
    fn swap_source(
        &mut self,
        session_id: Uuid,
    ) -> Result<(Uuid, StreamDescription), HarnessFailure>;
    fn stop(&mut self, session_id: Uuid) -> Result<(), HarnessFailure>;
}

/// Independent instrument lane. Glass-to-glass and input-to-photon samples cannot originate from
/// the media candidate being compared.
pub trait MeasurementProbe: Send {
    fn drain(&mut self) -> Vec<MetricSample>;
}

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum HarnessFailure {
    #[error("control operation failed: {0}")]
    Control(String),
    #[error(transparent)]
    Candidate(#[from] CandidateFailure),
    #[error(transparent)]
    Network(#[from] NetworkFailure),
    #[error("timed out waiting for {0}")]
    Timeout(String),
    #[error("wire conformance failed: {0}")]
    Conformance(String),
    #[error("measurement contract failed: {0}")]
    Measurement(String),
    /// The operator interrupted the run. Carried as a failure so it unwinds through the same
    /// path every other failure does — which is what makes `SessionLease` delete the session.
    #[error("run interrupted during {0}")]
    Interrupted(String),
}

struct SessionLease<'a> {
    control: &'a mut dyn ScenarioControl,
    session_id: Uuid,
    stop_attempts: usize,
    stopped: bool,
}

impl<'a> SessionLease<'a> {
    fn new(control: &'a mut dyn ScenarioControl, session_id: Uuid) -> Self {
        Self {
            control,
            session_id,
            stop_attempts: 0,
            stopped: false,
        }
    }

    fn stop(&mut self) -> Result<(), HarnessFailure> {
        let mut last_error = None;
        while !self.stopped && self.stop_attempts < CLEANUP_ATTEMPTS {
            self.stop_attempts += 1;
            match self.control.stop(self.session_id) {
                Ok(()) => self.stopped = true,
                Err(error) => last_error = Some(error),
            }
        }
        if self.stopped {
            Ok(())
        } else {
            Err(last_error.unwrap_or_else(|| {
                HarnessFailure::Control("session cleanup exhausted without an attempt".into())
            }))
        }
    }
}

impl Drop for SessionLease<'_> {
    fn drop(&mut self) {
        if !self.stopped {
            let _ = self.stop();
        }
    }
}

struct NetworkLease<'a> {
    controller: &'a mut dyn NetworkController,
    armed: bool,
    applied: bool,
    cleared: bool,
    clear_attempts: usize,
}

impl<'a> NetworkLease<'a> {
    fn apply(
        controller: &'a mut dyn NetworkController,
        profile: &NetworkProfile,
    ) -> Result<Self, HarnessFailure> {
        let mut lease = Self {
            controller,
            armed: true,
            applied: false,
            cleared: false,
            clear_attempts: 0,
        };
        lease.controller.apply(profile)?;
        lease.applied = true;
        Ok(lease)
    }

    fn clear(&mut self) -> Result<(), HarnessFailure> {
        let mut last_error = None;
        while !self.cleared && self.clear_attempts < CLEANUP_ATTEMPTS {
            self.clear_attempts += 1;
            match self.controller.clear() {
                Ok(()) => self.cleared = true,
                Err(error) => last_error = Some(error),
            }
        }
        if self.cleared {
            Ok(())
        } else {
            Err(HarnessFailure::Network(last_error.unwrap_or_else(|| {
                NetworkFailure("network cleanup exhausted without an attempt".into())
            })))
        }
    }
}

impl Drop for NetworkLease<'_> {
    fn drop(&mut self) {
        if self.armed && !self.cleared {
            let _ = self.clear();
        }
    }
}

/// How often a live observation drains the candidate. The candidate's metric ring is bounded, so
/// a long hold with no drain would silently discard the early part of the run.
const DRAIN_INTERVAL: Duration = Duration::from_millis(250);
/// Time left between microphone steps so each one's effect is observable on its own rather
/// than folded into the next.
const MICROPHONE_SETTLE: Duration = Duration::from_secs(2);
/// How often the caller's health hook is invoked during the hold.
const HEALTH_TICK_INTERVAL: Duration = Duration::from_secs(5);

/// Knobs for one live observation window.
pub struct LiveObservation {
    /// How long each attach expectation may take before it is recorded as unmet and the run
    /// continues. A live run reports what it reached; it does not abort on the first gap.
    pub attach_timeout: Duration,
    /// How long to hold the session open and collect.
    pub hold: Duration,
    /// Bound on the candidate's own teardown.
    pub stop_timeout: Duration,
    /// Set by the signal handler. Checked once per drain so Ctrl-C ends the hold early and still
    /// runs the whole cleanup path.
    pub interrupt: Arc<AtomicBool>,
    /// Called with the server-side session id the moment it exists, so a caller can register it
    /// for out-of-band cleanup before anything else can fail.
    pub on_session: Box<dyn Fn(Uuid) + Send>,
    /// A capture-device UID to exercise `SetMicrophone`'s device-change path with, when the
    /// host has one to offer. `None` skips that step rather than inventing an identifier.
    pub microphone_device: Option<String>,
    /// Called once, with the session still live, just before teardown begins.
    ///
    /// Anything read here is read from a running session. The alternative — reading it after the
    /// run returns — reads a session that has already been `DELETE`d, which is how a mic-granted
    /// gpu-test run came to record `microphone_enabled: false`.
    pub on_finalize: Box<dyn Fn(Uuid) -> Option<DiscoveryRecord> + Send>,
    /// Called periodically during the hold with the elapsed time, so the caller can sample the
    /// host's own view of the session while it is still alive. The run's control client is
    /// borrowed by the session lease for the whole window, and once the run ends the session is
    /// deleted, so anything not observed here cannot be observed at all.
    pub on_tick: Box<dyn Fn(Uuid, Duration) + Send>,
}

impl LiveObservation {
    pub fn new(
        hold: Duration,
        interrupt: Arc<AtomicBool>,
        on_session: Box<dyn Fn(Uuid) + Send>,
    ) -> Self {
        Self {
            attach_timeout: Duration::from_secs(30),
            hold,
            stop_timeout: Duration::from_secs(10),
            interrupt,
            on_session,
            microphone_device: None,
            on_finalize: Box::new(|_| None),
            on_tick: Box::new(|_, _| {}),
        }
    }

    fn interrupted(&self) -> bool {
        self.interrupt.load(Ordering::SeqCst)
    }

    /// Fail the run if the operator has interrupted it, naming what was in progress.
    ///
    /// Returning an error rather than exiting is the whole point: the error unwinds through
    /// `SessionLease`, which deletes the session. Anything that leaves by another route —
    /// `process::exit` above all — orphans it.
    fn check_interrupt(&self, during: &str) -> Result<(), HarnessFailure> {
        if self.interrupted() {
            return Err(HarnessFailure::Interrupted(during.to_owned()));
        }
        Ok(())
    }
}

/// One named point in a live run, with when it happened.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Milestone {
    pub name: String,
    /// Milliseconds from the start of the run, or `None` when the milestone was never reached.
    pub at_ms: Option<f64>,
}

impl Milestone {
    fn new(name: &str, elapsed: Duration) -> Self {
        Self {
            name: name.to_owned(),
            at_ms: Some(elapsed.as_secs_f64() * 1000.0),
        }
    }

    fn missing(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            at_ms: None,
        }
    }
}

/// A certification requirement a live observation did not meet, and why.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnmetRequirement {
    pub metric: String,
    pub observed: usize,
    pub required: usize,
    /// Which lane owes this metric, so the gap reads as an assignment rather than a complaint.
    pub owed_by: String,
}

/// The result of [`HarnessRunner::observe_live`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveReport {
    pub evidence: RunEvidence,
    pub session_id: Uuid,
    pub milestones: Vec<Milestone>,
    /// Everything `run`'s certification gate would have demanded and did not get. Empty here
    /// would mean the live path is ready to be promoted to the certification path.
    pub unmet_requirements: Vec<UnmetRequirement>,
    pub candidate_stopped: bool,
    pub stop_ms: f64,
}

struct ObservedRun {
    effective_encoder: EffectiveEncoder,
    network_applied: bool,
    network_cleared: bool,
    reached: Vec<&'static str>,
    /// Read from the live session before teardown; `None` when the caller supplied no reader.
    discovery: Option<DiscoveryRecord>,
}

/// The engine's own "I have stopped" report, if it has made one.
///
/// The candidate contract has no terminal event — `Stopped` is the answer to a `Stop` command,
/// not a failure — so this reads the diagnostic the observer emits when the media path fails.
/// Matching on the message is unlovely; it is what the contract currently exposes, and a false
/// negative here only costs the run the timeouts it would have taken anyway.
fn engine_failure(events: &[CandidateEvent]) -> Option<&str> {
    events.iter().find_map(|event| match event {
        CandidateEvent::Failed { message, .. } => Some(message.as_str()),
        CandidateEvent::Diagnostic { message }
            if message.contains("media pipeline failed")
                || message.contains("media transport dropped") =>
        {
            Some(message.as_str())
        }
        _ => None,
    })
}

/// What a `cycles` run writes out.
///
/// A named, versioned struct rather than a bare tuple: this file is read by people and by future
/// tooling, months after the run, and `(summary, records)` says nothing about which criterion
/// produced it. The version is what lets a reader tell a pre-#153 artifact — where a missing
/// measurement was a failure — from one written under the current gate.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CycleArtifact {
    /// Bumped whenever the meaning of `summary` or `records` changes.
    pub schema_version: u32,
    /// What the run was judged on, in words, so the number is never read without its criterion.
    pub criterion: String,
    pub summary: CycleSummary,
    pub records: Vec<CycleRecord>,
}

impl CycleArtifact {
    /// Current schema. 1 was the unnamed `(summary, records)` tuple written before #153, whose
    /// records have no `first_frame_seen` and whose failures include frames that had arrived.
    pub const SCHEMA_VERSION: u32 = 2;

    pub const CRITERION: &'static str =
        "a cycle succeeds when a first frame arrived (the attach milestone, not the metric) and \
         the candidate reported a clean stop";

    pub fn new(records: Vec<CycleRecord>) -> Self {
        Self {
            schema_version: Self::SCHEMA_VERSION,
            criterion: Self::CRITERION.to_owned(),
            summary: CycleSummary::from_records(&records),
            records,
        }
    }
}

/// The attach expectation that stands for "a frame was decoded".
pub const FIRST_FRAME_MILESTONE: &str = "first frame";

/// One launch-to-teardown cycle of the 100-cycle gate.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CycleRecord {
    /// 1-based, so a failure reads the way an operator counts.
    pub cycle: usize,
    pub session_id: Option<Uuid>,
    /// The measured time to first frame. `None` does **not** mean no frame arrived — see
    /// `first_frame_seen`, which is what the gate is judged on.
    pub first_frame_ms: Option<f64>,
    /// Whether the run observed a first frame at all, from the attach milestone rather than the
    /// metric.
    ///
    /// These come apart, and the difference cost a day: on lab-host, four cycles in a hundred
    /// reached the first-frame milestone at ~2.4 s, stopped cleanly, and recorded no
    /// `FirstFrameMs` sample. The frame arrived; the measurement of it did not survive the drain.
    /// Judging the gate on the metric turned those into failures and pointed the investigation at
    /// signaling, which was never the problem.
    #[serde(default)]
    pub first_frame_seen: bool,
    pub stop_ms: Option<f64>,
    /// `None` when the cycle completed; the failure text when it did not.
    pub failure: Option<String>,
    /// Populated only for a failing cycle: what it reached, and what the engine reported.
    ///
    /// A cycle that fails for "no first frame" returns no error to attach a cause to — it stopped
    /// cleanly, it simply never measured a frame. Without the milestones and the events, the
    /// record says a cycle failed and nothing about where, which is not enough to tell a client
    /// stall from a host one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnosis: Option<CycleDiagnosis>,
}

/// What a failing cycle reached and saw.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CycleDiagnosis {
    /// Attach expectations that were reached, with their timings.
    pub reached: Vec<String>,
    /// Attach expectations that were never reached. The first of these is where it stalled.
    pub missing: Vec<String>,
    /// Every candidate event, in order, rendered for a log.
    pub events: Vec<String>,
}

impl CycleDiagnosis {
    /// Whether the run reached the first-frame milestone, whatever the metrics say.
    pub fn saw_first_frame(report: &LiveReport) -> bool {
        report
            .milestones
            .iter()
            .any(|milestone| milestone.name == FIRST_FRAME_MILESTONE && milestone.at_ms.is_some())
    }

    pub fn from_report(report: &LiveReport) -> Self {
        CycleDiagnosis {
            reached: report
                .milestones
                .iter()
                .filter_map(|milestone| {
                    milestone
                        .at_ms
                        .map(|at| format!("{} @{:.0}ms", milestone.name, at))
                })
                .collect(),
            missing: report
                .milestones
                .iter()
                .filter(|milestone| milestone.at_ms.is_none())
                .map(|milestone| milestone.name.clone())
                .collect(),
            events: report
                .evidence
                .events
                .iter()
                .map(|event| format!("{event:?}"))
                .collect(),
        }
    }
}

impl CycleRecord {
    pub fn succeeded(&self) -> bool {
        self.failure.is_none()
    }
}

/// What a run of cycles amounts to.
///
/// Separate from the loop that produces it so the arithmetic — which is the part a reader has to
/// trust when the conclusion is "100 for 100" — can be tested without a rig.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CycleSummary {
    pub attempted: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub first_frame_ms: Option<Distribution>,
    pub stop_ms: Option<Distribution>,
    /// Cycles that decoded a frame but produced no measurement of it. Not failures — a gap in the
    /// harness's own instrumentation, counted so it cannot be mistaken for one or hidden.
    pub first_frame_unmeasured: usize,
    /// Every cycle that failed, with its reason. Empty is the only passing shape.
    pub failures: Vec<CycleRecord>,
}

impl CycleSummary {
    pub fn from_records(records: &[CycleRecord]) -> Self {
        let failures: Vec<CycleRecord> = records
            .iter()
            .filter(|record| !record.succeeded())
            .cloned()
            .collect();
        CycleSummary {
            attempted: records.len(),
            succeeded: records.len() - failures.len(),
            failed: failures.len(),
            // Succeeded cycles only, throughout. A failed cycle's timings describe a session
            // that did not do what the gate asks, so folding them into the distribution reports
            // the latency of something other than the thing being measured — and a failed cycle
            // that happens to lack a measurement is a failure, not an instrumentation gap.
            first_frame_ms: distribution_of(records, |record| {
                record
                    .succeeded()
                    .then_some(record.first_frame_ms)
                    .flatten()
            }),
            stop_ms: distribution_of(records, |record| {
                record.succeeded().then_some(record.stop_ms).flatten()
            }),
            first_frame_unmeasured: records
                .iter()
                .filter(|record| {
                    record.succeeded() && record.first_frame_seen && record.first_frame_ms.is_none()
                })
                .count(),
            failures,
        }
    }

    /// The gate: every attempted cycle completed. A run that stopped early fails it, because the
    /// cycles it never attempted are not evidence of anything.
    pub fn passed(&self, required: usize) -> bool {
        self.failed == 0 && self.attempted >= required
    }
}

fn distribution_of(
    records: &[CycleRecord],
    pick: impl Fn(&CycleRecord) -> Option<f64>,
) -> Option<Distribution> {
    let samples: Vec<MetricSample> = records
        .iter()
        .filter_map(&pick)
        .filter(|value| value.is_finite())
        .enumerate()
        .map(|(index, value)| MetricSample {
            name: MetricName::FirstFrameMs,
            source: MeasurementSource::CandidateInternal,
            value,
            // Ordinal, not a clock reading: `summarize` only groups and sorts by value, and a
            // cycle's wall-clock time is recorded on the CycleRecord itself.
            observed_at_ns: index as u64,
        })
        .collect();
    if samples.is_empty() {
        return None;
    }
    crate::metrics::summarize(&samples)
        .into_iter()
        .next()
        .map(|entry| entry.distribution)
}

/// A failure the engine says no retry can fix — an unplayable codec, today.
///
/// Separated from [`engine_failure`] because the two want different endings. A transport drop
/// leaves a report worth writing: the run got somewhere and the numbers describe how far. A
/// stream the decoder refuses produces nothing to report, and a run that ends with "worker exited
/// cleanly" after refusing to decode anything is a run that lied about its outcome.
fn terminal_engine_failure(events: &[CandidateEvent]) -> Option<HarnessFailure> {
    events.iter().find_map(|event| match event {
        CandidateEvent::Failed {
            message,
            kind: FailureKind::DecodeUnsupported { codec },
        } => Some(HarnessFailure::Candidate(CandidateFailure::Media(format!(
            "{codec} cannot be decoded on this device: {message}"
        )))),
        _ => None,
    })
}

/// The certification requirements this sample set does not satisfy.
///
/// Same table `require_metrics` enforces — deliberately, so the two can never drift into
/// disagreeing about what certification means. This reports; that one refuses.
fn unmet_requirements(samples: &[MetricSample], scenario: ScenarioKind) -> Vec<UnmetRequirement> {
    metric_requirements(scenario)
        .into_iter()
        .filter_map(|(name, required)| {
            let observed = samples.iter().filter(|sample| sample.name == name).count();
            (observed < required).then(|| UnmetRequirement {
                metric: format!("{name:?}"),
                observed,
                required,
                owed_by: owed_by(name).to_owned(),
            })
        })
        .collect()
}

/// Which lane is responsible for a metric the live run did not see.
fn owed_by(name: MetricName) -> &'static str {
    match name {
        MetricName::CpuPercent | MetricName::GpuPercent => {
            "host-telemetry adapter (not implemented)"
        }
        MetricName::GlassToGlassMs | MetricName::InputToPhotonMs => {
            "external instrument lane (no instrument on this host)"
        }
        MetricName::PresentIntervalMs | MetricName::StaleFrameDrops => {
            "presentation adapter (headless run presents nothing)"
        }
        // Deliberately not in `metric_requirements`: webrtcbin inserts `rtpulpfecdec` only once
        // ULPFEC is negotiated, and even then a clean link recovers nothing, so requiring these
        // would fail every healthy run. Named here anyway, so that a scenario which *does*
        // require them reports the right owner rather than a generic one (#160).
        MetricName::FecRecovered | MetricName::FecUnrecovered => {
            "media candidate (no ULPFEC decoder negotiated, or no loss to recover)"
        }
        _ => "media candidate",
    }
}

pub struct HarnessRunner {
    clock: Arc<dyn quasar_client_core::media_candidate::MeasurementClock>,
}

impl Default for HarnessRunner {
    fn default() -> Self {
        Self {
            clock: Arc::new(SystemMeasurementClock::new()),
        }
    }
}

impl HarnessRunner {
    pub fn with_clock(
        clock: Arc<dyn quasar_client_core::media_candidate::MeasurementClock>,
    ) -> Self {
        Self { clock }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run(
        &self,
        control: &mut dyn ScenarioControl,
        network: &mut dyn NetworkController,
        probe: &mut dyn MeasurementProbe,
        candidate: &mut dyn MediaCandidate,
        plan: &RunPlan,
        identity: EvidenceIdentity,
    ) -> Result<RunEvidence, HarnessFailure> {
        plan.surface.validate()?;
        candidate.configure(CandidateRuntime {
            surface: plan.surface,
            clock: Arc::clone(&self.clock),
            // A bake-off run measures the candidate's recovery behaviour, so every candidate
            // gets the same budget rather than whatever each hard-coded for itself.
            config: plan.candidate_config.clone(),
        })?;

        let session_id = control.create_session(&plan.stream_profile_id, plan.microphone())?;
        let mut session = SessionLease::new(control, session_id);
        let candidate_identity = candidate.identity();
        let candidate_is_live = is_certifying(&candidate_identity);
        let network_controller = network.class();
        let mut events = Vec::new();
        let mut candidate_samples = Vec::new();

        let run_result: Result<(EffectiveEncoder, bool, bool), HarnessFailure> = (|| {
            let media_session = session.control.prepare_session(session_id)?;
            self.attach_and_conform(
                candidate,
                plan,
                media_session,
                &mut events,
                &mut candidate_samples,
            )?;
            let effective_encoder = session.control.effective_encoder(session_id)?;

            // The operating contract requires shaping only after cold-start/keyframe delivery.
            let mut impairment = NetworkLease::apply(network, &plan.network)?;
            let scenario_result = self.run_one_scenario(
                session.control,
                candidate,
                plan,
                session_id,
                &mut events,
                &mut candidate_samples,
            );
            let clear_result = impairment.clear();
            let network_applied = impairment.applied;
            let network_cleared = impairment.cleared;
            scenario_result?;
            clear_result?;
            Ok((effective_encoder, network_applied, network_cleared))
        })();

        let stop_cursor = events.len();
        let candidate_stop = candidate.execute(CandidateCommand::Stop);
        let candidate_stopped = if candidate_stop.is_ok() {
            self.wait_for_since(
                candidate,
                plan.operation_timeout,
                "candidate stop",
                &mut events,
                &mut candidate_samples,
                stop_cursor,
                |event| matches!(event, CandidateEvent::Stopped),
            )
        } else {
            Ok(())
        };
        let probe_samples = probe.drain();
        validate_probe_samples(&probe_samples, candidate_is_live)?;
        let cleanup_result = session.stop();
        let cleanup_attempted = session.stop_attempts > 0;
        let cleanup_succeeded = session.stopped;

        let (effective_encoder, network_applied, network_cleared) = run_result?;
        candidate_stop?;
        candidate_stopped?;
        cleanup_result?;
        let mut samples = candidate_samples;
        samples.extend(probe_samples);
        require_metrics(&samples, plan.scenario)?;

        Ok(RunEvidence {
            schema_version: 3,
            client_revision: identity.client_revision,
            certifying: candidate_is_live
                && probe_is_external(&samples)
                && network_is_certifying(plan.network.kind, network_controller)
                && network_applied
                && network_cleared
                && cleanup_succeeded,
            candidate: candidate_identity,
            fixture_pack: match plan.fixture_pack {
                FixturePack::Current => "current".into(),
                FixturePack::Previous => "previous".into(),
                FixturePack::Legacy => "legacy".into(),
            },
            scenario: plan.scenario.label().into(),
            discovery: identity.discovery,
            effective_encoder,
            device: identity.device,
            stream: identity.stream,
            network: plan.network.clone(),
            network_controller,
            events,
            metrics: summarize(&samples),
            checks: checks_for(plan.scenario),
            network_applied,
            network_cleared,
            cleanup_attempted,
            cleanup_succeeded,
        })
    }

    /// Drive one bounded **live** session and record what the candidate actually reported.
    ///
    /// This is not [`Self::run`] with real adapters swapped in, and it must never be mistaken for
    /// it. `run` is the certification path: it demands the full thirteen-metric set and fails the
    /// run when any of them is missing. A live GStreamer session on this host cannot produce all
    /// thirteen — `CpuPercent`/`GpuPercent` need a host-telemetry adapter nobody has written,
    /// `GlassToGlassMs`/`InputToPhotonMs` need an instrument outside the media path, and a
    /// headless surface presents nothing, so the presentation-adapter metrics that depend on a
    /// drawable are absent by construction.
    ///
    /// Running the certification path anyway would produce one `Measurement` error naming the
    /// first missing metric and no evidence at all, which is how MED-03 stayed unaddressed: the
    /// harness could reject a live run but never observe one. So this path collects everything the
    /// candidate does report, records every requirement it did *not* meet, and returns evidence
    /// that is explicitly `certifying: false`. The gate is not weakened — it is moved from "refuse
    /// to look" to "look, and say exactly what is missing".
    ///
    /// Cleanup is unconditional: the `SessionLease` deletes the session on the success path, on
    /// every error path, and during panic unwind.
    #[allow(clippy::too_many_arguments)]
    pub fn observe_live(
        &self,
        control: &mut dyn ScenarioControl,
        network: &mut dyn NetworkController,
        probe: &mut dyn MeasurementProbe,
        candidate: &mut dyn MediaCandidate,
        plan: &RunPlan,
        identity: EvidenceIdentity,
        observation: LiveObservation,
    ) -> Result<LiveReport, HarnessFailure> {
        plan.surface.validate()?;
        candidate.configure(CandidateRuntime {
            surface: plan.surface,
            clock: Arc::clone(&self.clock),
            config: plan.candidate_config.clone(),
        })?;

        let session_id = control.create_session(&plan.stream_profile_id, plan.microphone())?;
        (observation.on_session)(session_id);
        let mut session = SessionLease::new(control, session_id);
        let candidate_identity = candidate.identity();
        let network_controller = network.class();
        let mut events = Vec::new();
        let mut samples = Vec::new();
        let mut milestones = Vec::new();

        let observed: Result<ObservedRun, HarnessFailure> = (|| {
            let started = Instant::now();
            // Waiting for a session to reach `running` is the longest blocking stretch of the
            // run (up to 90 s), and it is where an operator is most likely to give up. The
            // control adapter polls the interrupt itself; this catches the case where it fired
            // between the poll returning and here.
            observation.check_interrupt("session start")?;
            let media_session = session.control.prepare_session(session_id)?;
            milestones.push(Milestone::new("session_running", started.elapsed()));

            observation.check_interrupt("attach")?;
            candidate.execute(CandidateCommand::Attach(media_session))?;
            milestones.push(Milestone::new("attach_issued", started.elapsed()));

            // Each attach expectation is waited for individually so the report says which one a
            // failed run got to, rather than only that the set was incomplete.
            let mut reached = Vec::new();
            for (description, predicate) in attach_expectations() {
                // Nine expectations, each with its own timeout: without this an interrupt during
                // negotiation waits out the whole set before anything unwinds.
                observation.check_interrupt(description)?;
                // Same for an engine that has already given up. A media path reporting failure
                // will never satisfy the remaining expectations, so waiting for each of them in
                // turn just delays the report: a wrong-pin run spent 292 s timing out nine times
                // over a session the engine had refused in under a second.
                // A codec this device cannot decode ends the run rather than shortening it.
                // Checked before the softer case below, which only stops waiting.
                if let Some(failure) = terminal_engine_failure(&events) {
                    eprintln!("harness-live: {failure}");
                    return Err(failure);
                }
                if let Some(reason) = engine_failure(&events) {
                    eprintln!("harness-live: engine reported failure, stopping the wait: {reason}");
                    milestones.push(Milestone::missing(description));
                    continue;
                }
                match self.wait_for_since(
                    candidate,
                    observation.attach_timeout,
                    description,
                    &mut events,
                    &mut samples,
                    0,
                    predicate,
                ) {
                    Ok(()) => {
                        milestones.push(Milestone::new(description, started.elapsed()));
                        reached.push(description);
                    }
                    Err(HarnessFailure::Timeout(_)) => {
                        milestones.push(Milestone::missing(description));
                    }
                    Err(error) => return Err(error),
                }
            }

            if plan.scenario == ScenarioKind::Microphone {
                self.exercise_microphone(
                    candidate,
                    &observation,
                    &mut events,
                    &mut samples,
                    &mut milestones,
                    started,
                )?;
            }

            let effective_encoder = session.control.effective_encoder(session_id)?;
            let mut impairment = NetworkLease::apply(network, &plan.network)?;

            // The observation window. Draining on a cadence keeps the candidate's bounded metric
            // ring from discarding samples on a long run.
            let deadline = Instant::now() + observation.hold;
            let mut next_tick = Instant::now();
            while Instant::now() < deadline {
                if observation.interrupted() {
                    milestones.push(Milestone::new("interrupted", started.elapsed()));
                    break;
                }
                let output = candidate.drain();
                validate_candidate_samples(&output.metrics)?;
                events.extend(output.events);
                samples.extend(output.metrics);
                if Instant::now() >= next_tick {
                    next_tick = Instant::now() + HEALTH_TICK_INTERVAL;
                    (observation.on_tick)(session_id, started.elapsed());
                }
                thread::sleep(DRAIN_INTERVAL);
            }
            let output = candidate.drain();
            validate_candidate_samples(&output.metrics)?;
            events.extend(output.events);
            samples.extend(output.metrics);
            milestones.push(Milestone::new("hold_complete", started.elapsed()));

            let clear_result = impairment.clear();
            let network_applied = impairment.applied;
            let network_cleared = impairment.cleared;
            clear_result?;
            // Last chance to read anything from a live session: the lease deletes it below.
            let discovery = (observation.on_finalize)(session_id);
            Ok(ObservedRun {
                effective_encoder,
                network_applied,
                network_cleared,
                reached,
                discovery,
            })
        })();

        // Stop the candidate before the session is deleted, in both orders of failure: a
        // candidate that will not stop must not stop the session from being released.
        let stop_started = Instant::now();
        let stop_cursor = events.len();
        let candidate_stop = candidate.execute(CandidateCommand::Stop);
        let candidate_stopped = candidate_stop.is_ok()
            && self
                .wait_for_since(
                    candidate,
                    observation.stop_timeout,
                    "candidate stop",
                    &mut events,
                    &mut samples,
                    stop_cursor,
                    |event| matches!(event, CandidateEvent::Stopped),
                )
                .is_ok();
        let stop_ms = stop_started.elapsed().as_secs_f64() * 1000.0;

        let probe_samples = probe.drain();
        validate_probe_samples(&probe_samples, is_certifying(&candidate_identity))?;
        samples.extend(probe_samples);

        let cleanup_result = session.stop();
        let cleanup_attempted = session.stop_attempts > 0;
        let cleanup_succeeded = session.stopped;
        drop(session);

        let observed = observed?;
        cleanup_result?;

        let unmet = unmet_requirements(&samples, plan.scenario);
        Ok(LiveReport {
            evidence: RunEvidence {
                schema_version: 3,
                client_revision: identity.client_revision,
                // A live *observation* is never certifying, whatever the adapters report. The
                // probe lane is absent and the surface is headless; both are stated in `unmet`.
                certifying: false,
                candidate: candidate_identity,
                fixture_pack: match plan.fixture_pack {
                    FixturePack::Current => "current".into(),
                    FixturePack::Previous => "previous".into(),
                    FixturePack::Legacy => "legacy".into(),
                },
                scenario: plan.scenario.label().into(),
                // Prefer what was read from the live session over what was assembled before the
                // launch: fields that are properties of the session, `microphone_enabled` above
                // all, are only true once there is a session to read them from.
                discovery: observed.discovery.clone().unwrap_or(identity.discovery),
                effective_encoder: observed.effective_encoder,
                device: identity.device,
                stream: identity.stream,
                network: plan.network.clone(),
                network_controller,
                events,
                metrics: summarize(&samples),
                checks: observed
                    .reached
                    .iter()
                    .map(|check| (*check).to_owned())
                    .collect(),
                network_applied: observed.network_applied,
                network_cleared: observed.network_cleared,
                cleanup_attempted,
                cleanup_succeeded,
            },
            session_id,
            milestones,
            unmet_requirements: unmet,
            candidate_stopped,
            stop_ms,
        })
    }

    /// Drive the microphone through enable, device change and disable on a live session.
    ///
    /// Every step is recorded and **no step fails the run**. The whole point of MED-06's design
    /// is that a microphone which will not open is a degraded session rather than a dead one, so
    /// a harness that aborted here could never observe that property holding. A step that reports
    /// `MicrophoneChanged { error: Some(..) }`, or that reports nothing at all before its
    /// timeout, is a milestone with no timestamp and a session that keeps streaming — which is
    /// exactly the evidence wanted.
    #[allow(clippy::too_many_arguments)]
    fn exercise_microphone(
        &self,
        candidate: &mut dyn MediaCandidate,
        observation: &LiveObservation,
        events: &mut Vec<CandidateEvent>,
        samples: &mut Vec<MetricSample>,
        milestones: &mut Vec<Milestone>,
        started: Instant,
    ) -> Result<(), HarnessFailure> {
        let mut steps: Vec<(&'static str, bool, Option<String>)> = vec![
            ("microphone enable", true, None),
            ("microphone disable", false, None),
        ];
        if let Some(device) = observation.microphone_device.clone() {
            // Between enable and disable, so the device change is applied to a live capture.
            steps.insert(1, ("microphone device change", true, Some(device)));
        }

        for (description, enabled, device_id) in steps {
            observation.check_interrupt(description)?;
            let cursor = events.len();
            candidate.execute(CandidateCommand::SetMicrophone { enabled, device_id })?;
            match self.wait_for_since(
                candidate,
                observation.attach_timeout,
                description,
                events,
                samples,
                cursor,
                |event| matches!(event, CandidateEvent::MicrophoneChanged { .. }),
            ) {
                Ok(()) => milestones.push(Milestone::new(description, started.elapsed())),
                Err(HarnessFailure::Timeout(_)) => milestones.push(Milestone::missing(description)),
                Err(error) => return Err(error),
            }
            thread::sleep(MICROPHONE_SETTLE);
        }
        Ok(())
    }

    fn attach_and_conform(
        &self,
        candidate: &mut dyn MediaCandidate,
        plan: &RunPlan,
        media_session: MediaSession,
        events: &mut Vec<CandidateEvent>,
        samples: &mut Vec<MetricSample>,
    ) -> Result<(), HarnessFailure> {
        let cursor = events.len();
        candidate.execute(CandidateCommand::Attach(media_session))?;
        for (description, predicate) in attach_expectations() {
            self.wait_for_since(
                candidate,
                plan.operation_timeout,
                description,
                events,
                samples,
                cursor,
                predicate,
            )?;
        }
        self.validate_sdp(plan, &events[cursor..])?;
        candidate.execute(CandidateCommand::SendInput(canonical_ping(
            plan.fixture_pack,
        )))?;
        Ok(())
    }

    fn validate_sdp(
        &self,
        plan: &RunPlan,
        events: &[CandidateEvent],
    ) -> Result<(), HarnessFailure> {
        for expected in baseline_sdp(plan.fixture_pack, plan.wire_signature, plan.microphone())
            .map_err(HarnessFailure::Conformance)?
        {
            let found = events.iter().any(|event| {
                matches!(
                    event,
                    CandidateEvent::SdpObserved { peer, role, signature }
                        if *peer == expected.peer
                            && *role == expected.role
                            && *signature == expected.signature
                )
            });
            if !found {
                return Err(HarnessFailure::Conformance(format!(
                    "missing normalized {:?} {:?} fixture signature",
                    expected.peer, expected.role
                )));
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn run_one_scenario(
        &self,
        control: &mut dyn ScenarioControl,
        candidate: &mut dyn MediaCandidate,
        plan: &RunPlan,
        session_id: Uuid,
        events: &mut Vec<CandidateEvent>,
        samples: &mut Vec<MetricSample>,
    ) -> Result<(), HarnessFailure> {
        match plan.scenario {
            ScenarioKind::Baseline => Ok(()),
            ScenarioKind::Microphone => {
                let cursor = events.len();
                candidate.execute(CandidateCommand::SetMicrophone {
                    enabled: false,
                    device_id: Some("harness-default".into()),
                })?;
                self.wait_for_since(
                    candidate,
                    plan.operation_timeout,
                    "microphone source change",
                    events,
                    samples,
                    cursor,
                    // `error: None` is load-bearing: a candidate that reports the microphone
                    // could not be changed now fails this scenario instead of satisfying it.
                    |event| {
                        matches!(
                            event,
                            CandidateEvent::MicrophoneChanged {
                                enabled: false,
                                error: None
                            }
                        )
                    },
                )
            }
            ScenarioKind::Recovery => {
                for peer in [PeerConnection::Video, PeerConnection::Audio] {
                    let cursor = events.len();
                    candidate.execute(CandidateCommand::RestartIce(peer))?;
                    self.wait_for_since(
                        candidate,
                        plan.operation_timeout,
                        "ICE recovery",
                        events,
                        samples,
                        cursor,
                        move |event| {
                            matches!(event, CandidateEvent::Recovered { peer: p } if *p == peer)
                        },
                    )?;
                }
                Ok(())
            }
            ScenarioKind::Reattach => {
                let signaling = control.mint_reattach(session_id)?;
                let cursor = events.len();
                // The scenario replaces a socket on a session that is playing, so the media path
                // is intact: the replacement keeps the peer connections and asks for nothing.
                candidate.execute(CandidateCommand::Reattach {
                    signaling,
                    mode: ReattachMode::InPlace,
                })?;
                self.wait_for_since(
                    candidate,
                    plan.operation_timeout,
                    "reattach",
                    events,
                    samples,
                    cursor,
                    |event| matches!(event, CandidateEvent::Reattached),
                )
            }
            ScenarioKind::Takeover => {
                let expected = takeover_close_code(plan.fixture_pack).ok_or_else(|| {
                    HarnessFailure::Conformance(
                        "previous fixture pack has no dedicated takeover close code".into(),
                    )
                })?;
                let cursor = events.len();
                control.request_takeover(session_id)?;
                self.wait_for_since(
                    candidate,
                    plan.operation_timeout,
                    "externally induced takeover",
                    events,
                    samples,
                    cursor,
                    move |event| {
                        matches!(event, CandidateEvent::CloseObserved { code } if *code == expected)
                    },
                )
            }
            ScenarioKind::Swap => {
                let cursor = events.len();
                let (app_id, stream) = control.swap_source(session_id)?;
                candidate.execute(CandidateCommand::SourceSwapped { app_id, stream })?;
                self.wait_for_since(
                    candidate,
                    plan.operation_timeout,
                    "swap continuity",
                    events,
                    samples,
                    cursor,
                    |event| matches!(event, CandidateEvent::SwapContinuous),
                )?;
                if events[cursor..].iter().any(|event| {
                    matches!(
                        event,
                        CandidateEvent::SdpObserved { .. } | CandidateEvent::TrickleIce { .. }
                    )
                }) {
                    return Err(HarnessFailure::Conformance(
                        "swap emitted signaling or ICE".into(),
                    ));
                }
                Ok(())
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn wait_for_since<F>(
        &self,
        candidate: &mut dyn MediaCandidate,
        timeout: Duration,
        description: &'static str,
        events: &mut Vec<CandidateEvent>,
        samples: &mut Vec<MetricSample>,
        cursor: usize,
        predicate: F,
    ) -> Result<(), HarnessFailure>
    where
        F: Fn(&CandidateEvent) -> bool,
    {
        let deadline = Instant::now() + timeout;
        loop {
            let output = candidate.drain();
            validate_candidate_samples(&output.metrics)?;
            events.extend(output.events);
            samples.extend(output.metrics);
            if events[cursor..].iter().any(&predicate) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(HarnessFailure::Timeout(description.into()));
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
}

fn validate_candidate_samples(samples: &[MetricSample]) -> Result<(), HarnessFailure> {
    for sample in samples {
        // The candidate lane may never claim an independent probe's authority…
        let forges_probe_authority = matches!(
            sample.source,
            MeasurementSource::ExternalInstrument | MeasurementSource::SyntheticProbe
        );
        // …and input-to-photon still has no in-band derivation, so it stays probe-only.
        // Glass-to-glass does have one — the sender's always-on `abs-capture-time` RTP header
        // extension measured against `CAMetalDrawable.presentedTime` — and is accepted from the
        // presentation adapter, which is where that measurement is physically taken.
        let claims_probe_only_metric = match sample.name {
            MetricName::InputToPhotonMs => true,
            MetricName::GlassToGlassMs => sample.source != MeasurementSource::PresentationAdapter,
            _ => false,
        };
        if forges_probe_authority || claims_probe_only_metric {
            return Err(HarnessFailure::Measurement(format!(
                "candidate output attempted to emit independent-probe metric {:?} from {:?}",
                sample.name, sample.source
            )));
        }
    }
    Ok(())
}

fn validate_probe_samples(
    samples: &[MetricSample],
    candidate_is_live: bool,
) -> Result<(), HarnessFailure> {
    let expected_source = if candidate_is_live {
        MeasurementSource::ExternalInstrument
    } else {
        MeasurementSource::SyntheticProbe
    };
    for sample in samples {
        if !matches!(
            sample.name,
            MetricName::GlassToGlassMs | MetricName::InputToPhotonMs
        ) || sample.source != expected_source
        {
            return Err(HarnessFailure::Measurement(format!(
                "probe lane emitted {:?} from {:?}; expected only physical latency metrics from {expected_source:?}",
                sample.name, sample.source
            )));
        }
    }
    Ok(())
}

fn probe_is_external(samples: &[MetricSample]) -> bool {
    samples
        .iter()
        .filter(|sample| {
            matches!(
                sample.name,
                MetricName::GlassToGlassMs | MetricName::InputToPhotonMs
            )
        })
        .all(|sample| sample.source == MeasurementSource::ExternalInstrument)
}

fn network_is_certifying(profile: NetworkProfileKind, controller: NetworkControllerClass) -> bool {
    controller == NetworkControllerClass::Live
        || (profile == NetworkProfileKind::CleanLan && controller == NetworkControllerClass::Noop)
}

type EventPredicate = fn(&CandidateEvent) -> bool;

fn attach_expectations() -> [(&'static str, EventPredicate); 9] {
    [
        ("video trickle ICE", |event| {
            matches!(
                event,
                CandidateEvent::TrickleIce {
                    peer: PeerConnection::Video
                }
            )
        }),
        ("audio trickle ICE", |event| {
            matches!(
                event,
                CandidateEvent::TrickleIce {
                    peer: PeerConnection::Audio
                }
            )
        }),
        ("video peer", |event| {
            matches!(
                event,
                CandidateEvent::PeerConnected {
                    peer: PeerConnection::Video
                }
            )
        }),
        ("audio peer", |event| {
            matches!(
                event,
                CandidateEvent::PeerConnected {
                    peer: PeerConnection::Audio
                }
            )
        }),
        ("video track", |event| {
            matches!(
                event,
                CandidateEvent::TrackReady {
                    track: TrackKind::Video
                }
            )
        }),
        ("audio track", |event| {
            matches!(
                event,
                CandidateEvent::TrackReady {
                    track: TrackKind::Audio
                }
            )
        }),
        ("reliable ordered input", |event| {
            matches!(
                event,
                CandidateEvent::InputChannelReady {
                    ordered: true,
                    reliable: true
                }
            )
        }),
        ("hardware decoder", |event| {
            matches!(
                event,
                CandidateEvent::DecoderObserved { hardware: true, .. }
            )
        }),
        (FIRST_FRAME_MILESTONE, |event| {
            matches!(event, CandidateEvent::FirstFrame)
        }),
    ]
}

fn checks_for(scenario: ScenarioKind) -> Vec<String> {
    let mut checks = vec![
        "normalized_fixture_sdp".into(),
        "dual_peer_connections".into(),
        "trickle_ice".into(),
        "ordered_reliable_input".into(),
        "hardware_decode".into(),
        "audio".into(),
        "terminal_stop".into(),
    ];
    checks.push(scenario.label().into());
    checks
}

/// The certification requirement table. One definition, two readers: [`require_metrics`]
/// enforces it, `unmet_requirements` reports against it. Keeping them on the same table is what
/// stops a live observation from quietly disagreeing with certification about what is required.
fn metric_requirements(scenario: ScenarioKind) -> BTreeMap<MetricName, usize> {
    let mut requirements = BTreeMap::from([
        (MetricName::FirstFrameMs, 1usize),
        (MetricName::DecodeMs, 20),
        (MetricName::FrameAgeMs, 20),
        (MetricName::QueueToPresentMs, 20),
        (MetricName::PresentIntervalMs, 20),
        (MetricName::StaleFrameDrops, 1),
        (MetricName::AudioQueueDepthMs, 20),
        (MetricName::AudioUnderruns, 1),
        (MetricName::AudioQueueUnderruns, 1),
        (MetricName::AudioStalledMs, 1),
        (MetricName::CpuPercent, 5),
        (MetricName::GpuPercent, 5),
        (MetricName::GlassToGlassMs, 20),
        (MetricName::InputToPhotonMs, 20),
        (MetricName::FullFrameCpuCopies, 1),
    ]);
    if scenario == ScenarioKind::Recovery {
        requirements.insert(MetricName::RecoveryMs, 2);
    }
    requirements
}

fn require_metrics(samples: &[MetricSample], scenario: ScenarioKind) -> Result<(), HarnessFailure> {
    for (name, minimum) in metric_requirements(scenario) {
        let matching: Vec<_> = samples
            .iter()
            .filter(|sample| sample.name == name)
            .collect();
        if matching.len() < minimum {
            return Err(HarnessFailure::Measurement(format!(
                "{name:?} has {} samples; requires {minimum}",
                matching.len()
            )));
        }
        let allowed_sources = allowed_sources(name);
        if matching
            .iter()
            .any(|sample| !allowed_sources.contains(&sample.source))
        {
            return Err(HarnessFailure::Measurement(format!(
                "{name:?} contains a sample from an invalid source; expected {allowed_sources:?}"
            )));
        }
    }
    Ok(())
}

fn allowed_sources(name: MetricName) -> &'static [MeasurementSource] {
    use MeasurementSource::{
        AudioAdapter, CandidateInternal, ExternalInstrument, HostTelemetry, PresentationAdapter,
        SyntheticProbe,
    };
    match name {
        // A first frame timed at scanout is the presentation adapter's measurement; the
        // submit-side fallback is the candidate's own. Both are legitimate authors, and which
        // one spoke is how a reader tells a time-to-glass from a time-to-submit.
        MetricName::FirstFrameMs => &[CandidateInternal, PresentationAdapter],
        MetricName::DecodeMs | MetricName::FramesDecoded => &[CandidateInternal],
        MetricName::FramesPresented => &[CandidateInternal, PresentationAdapter],
        // Receive-side facts the engine reads from its own `get-stats` poll and freeze accounting.
        MetricName::FreezeCount
        | MetricName::JitterTargetMs
        | MetricName::JitterHeldMs
        | MetricName::PacketsLost
        | MetricName::NackCount
        // Same `get-stats` inbound-RTP poll as `PacketsLost`/`NackCount` — a `bytes-received`
        // delta the engine computes from its own reading, not an independent probe (NEEDS CORE
        // #3).
        | MetricName::ReceivedBitrateKbps
        // Read off `rtpulpfecdec` rather than `get-stats`, which does not carry them — but still
        // the engine's own reading of its own pipeline, so the same author (#160).
        | MetricName::FecRecovered
        | MetricName::FecUnrecovered => &[CandidateInternal],
        // Frame age has two legitimate authors: an engine that tracks a frame's age internally,
        // and the presentation adapter, which reads it at the moment the frame reaches the
        // drawable. The GStreamer engine takes the latter reading.
        MetricName::FrameAgeMs => &[CandidateInternal, PresentationAdapter],
        MetricName::QueueToPresentMs
        | MetricName::PresentIntervalMs
        | MetricName::PresentSubmitIntervalMs
        | MetricName::StaleFrameDrops
        | MetricName::FullFrameCpuCopies => &[PresentationAdapter],
        MetricName::AudioQueueDepthMs
        | MetricName::AudioUnderruns
        | MetricName::AudioQueueUnderruns
        | MetricName::AudioStalledMs => &[AudioAdapter],
        MetricName::RecoveryMs => &[CandidateInternal],
        // The engine measures its own channel round trip; a shell-measured one arrives through
        // `PlayerAction::ObserveRoundTrip` rather than through the candidate lane.
        MetricName::InputRttMs => &[CandidateInternal],
        // The clock estimate rides the same pongs, so it has the same author.
        MetricName::ClockOffsetMs | MetricName::ClockOffsetUncertaintyMs => &[CandidateInternal],
        // The engine's own count of what the video peer receives.
        MetricName::VideoPeerHeard => &[CandidateInternal],
        MetricName::CpuPercent | MetricName::GpuPercent => &[HostTelemetry],
        // Glass-to-glass is now an in-band measurement: the sender's always-on `abs-capture-time`
        // RTP header extension read against `CAMetalDrawable.presentedTime`. That is a real
        // capture→scanout interval, not a candidate's self-assessment, so the presentation adapter
        // is a legitimate source for it alongside an external instrument.
        MetricName::GlassToGlassMs => &[PresentationAdapter, ExternalInstrument, SyntheticProbe],
        MetricName::InputToPhotonMs => &[ExternalInstrument, SyntheticProbe],
    }
}

#[cfg(test)]
mod cycle_tests {
    use super::*;

    fn ok(cycle: usize, first_frame: f64, stop: f64) -> CycleRecord {
        CycleRecord {
            cycle,
            session_id: Some(Uuid::new_v4()),
            first_frame_ms: Some(first_frame),
            first_frame_seen: true,
            stop_ms: Some(stop),
            diagnosis: None,
            failure: None,
        }
    }

    #[test]
    fn a_clean_hundred_passes_the_gate() {
        let records: Vec<CycleRecord> = (1..=100)
            .map(|cycle| ok(cycle, 60.0 + cycle as f64, 50.0))
            .collect();
        let summary = CycleSummary::from_records(&records);

        assert_eq!(summary.attempted, 100);
        assert_eq!(summary.succeeded, 100);
        assert_eq!(summary.failed, 0);
        assert!(summary.failures.is_empty());
        assert!(summary.passed(100));
        let first_frame = summary.first_frame_ms.expect("first-frame distribution");
        assert_eq!(first_frame.count, 100);
        assert_eq!(first_frame.min, 61.0);
        assert_eq!(first_frame.max, 160.0);
    }

    #[test]
    fn one_failure_fails_the_gate_and_is_reported_with_its_cycle() {
        // The number that matters when this fails is *which* cycle, because a failure at 3 and a
        // failure at 97 are different findings — a broken rig versus something that degrades.
        let mut records: Vec<CycleRecord> = (1..=100).map(|c| ok(c, 60.0, 50.0)).collect();
        records[96] = CycleRecord {
            cycle: 97,
            session_id: None,
            first_frame_ms: None,
            first_frame_seen: false,
            stop_ms: None,
            diagnosis: None,
            failure: Some("host agent connection lost".into()),
        };
        let summary = CycleSummary::from_records(&records);

        assert_eq!(summary.succeeded, 99);
        assert_eq!(summary.failed, 1);
        assert_eq!(summary.failures.len(), 1);
        assert_eq!(summary.failures[0].cycle, 97);
        assert!(!summary.passed(100));
        assert_eq!(
            summary.first_frame_ms.expect("distribution").count,
            99,
            "a cycle with no first frame contributes no sample rather than a zero"
        );
    }

    /// A frame that arrived but was not measured is a gap in the instrumentation, not a failure.
    ///
    /// This is the distinction the lab-host run turned on: four cycles in a hundred reached the
    /// first-frame milestone and left no `FirstFrameMs` sample. Counting them as failures was
    /// wrong twice over — it failed a gate the system had actually passed, and it pointed the
    /// investigation at signaling, which was never involved.
    #[test]
    fn a_frame_that_arrived_unmeasured_passes_but_is_counted() {
        let mut records: Vec<CycleRecord> = (1..=100).map(|c| ok(c, 60.0, 50.0)).collect();
        for index in [0, 4, 20, 48] {
            records[index].first_frame_ms = None;
        }
        let summary = CycleSummary::from_records(&records);

        assert_eq!(
            summary.failed, 0,
            "the frames arrived; the gate is about frames"
        );
        assert!(summary.passed(100));
        assert_eq!(
            summary.first_frame_unmeasured, 4,
            "and the instrumentation gap is counted rather than hidden"
        );
        assert_eq!(
            summary.first_frame_ms.expect("distribution").count,
            96,
            "the unmeasured cycles contribute no timing rather than a zero"
        );
    }

    #[test]
    fn a_cycle_with_no_frame_at_all_still_fails() {
        let mut records: Vec<CycleRecord> = (1..=10).map(|c| ok(c, 60.0, 50.0)).collect();
        records[3].first_frame_ms = None;
        records[3].first_frame_seen = false;
        records[3].failure = Some("no first frame arrived".into());
        let summary = CycleSummary::from_records(&records);

        assert_eq!(summary.failed, 1);
        assert_eq!(summary.failures[0].cycle, 4);
        assert_eq!(
            summary.first_frame_unmeasured, 0,
            "a cycle that saw no frame is a failure, not an unmeasured success"
        );
        assert!(!summary.passed(10));
    }

    /// A failed cycle contributes no timings and is never counted as an instrumentation gap.
    ///
    /// Both directions matter. Folding a failed cycle's stop time into the distribution reports
    /// the latency of a session that did not do what the gate asks; and counting a *failed*
    /// cycle's missing measurement as "unmeasured" would inflate a number whose whole purpose is
    /// to say how often a good session goes unrecorded.
    #[test]
    fn a_failed_cycle_contributes_neither_timings_nor_an_unmeasured_count() {
        let mut records: Vec<CycleRecord> = (1..=10).map(|c| ok(c, 60.0, 50.0)).collect();
        // A failure that still carries timings — a clean stop with no frame, say.
        records[2].first_frame_ms = None;
        records[2].first_frame_seen = false;
        records[2].stop_ms = Some(9_999.0);
        records[2].failure = Some("no first frame arrived".into());

        let summary = CycleSummary::from_records(&records);

        assert_eq!(summary.failed, 1);
        assert_eq!(
            summary.first_frame_unmeasured, 0,
            "a failed cycle is a failure, not an unmeasured success"
        );
        let stop = summary.stop_ms.expect("stop distribution");
        assert_eq!(stop.count, 9, "the failed cycle's stop time is excluded");
        assert_eq!(stop.max, 50.0, "and cannot skew the tail");
    }

    /// The artifact says which criterion produced it, and which schema it is.
    ///
    /// The number in a cycles run means nothing without the rule it was judged by — a fact this
    /// evidence lane learned by reporting three different totals for the same behaviour.
    #[test]
    fn the_artifact_carries_its_schema_and_criterion() {
        let records: Vec<CycleRecord> = (1..=3).map(|c| ok(c, 60.0, 50.0)).collect();
        let artifact = CycleArtifact::new(records);

        assert_eq!(artifact.schema_version, CycleArtifact::SCHEMA_VERSION);
        assert!(artifact.criterion.contains("attach milestone"));
        assert_eq!(artifact.summary.succeeded, 3);
        assert_eq!(artifact.records.len(), 3);

        let json = serde_json::to_string(&artifact).expect("serialises");
        let back: CycleArtifact = serde_json::from_str(&json).expect("round-trips");
        assert_eq!(back, artifact);
    }

    #[test]
    fn stopping_early_does_not_pass_the_gate() {
        // An aborted loop is not a partial pass: the cycles never attempted are not evidence.
        let records: Vec<CycleRecord> = (1..=40).map(|c| ok(c, 60.0, 50.0)).collect();
        let summary = CycleSummary::from_records(&records);

        assert_eq!(summary.failed, 0);
        assert!(
            !summary.passed(100),
            "40 clean cycles are not 100 clean cycles"
        );
        assert!(summary.passed(40));
    }

    #[test]
    fn no_cycles_at_all_summarises_to_nothing_rather_than_dividing_by_zero() {
        let summary = CycleSummary::from_records(&[]);
        assert_eq!(summary.attempted, 0);
        assert!(summary.first_frame_ms.is_none());
        assert!(summary.stop_ms.is_none());
        assert!(!summary.passed(1));
        assert!(summary.passed(0), "zero required is vacuously met");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every blocking point in a live run must turn an interrupt into a `HarnessFailure`, never
    /// an early exit: the failure unwinds through `SessionLease`, which is what deletes the
    /// session. `process::exit` runs no destructors and orphans it on a shared rig.
    #[test]
    fn an_interrupt_becomes_a_failure_that_can_unwind() {
        let interrupt = Arc::new(AtomicBool::new(false));
        let observation = LiveObservation::new(
            Duration::from_secs(1),
            Arc::clone(&interrupt),
            Box::new(|_| {}),
        );

        observation
            .check_interrupt("session start")
            .expect("an uninterrupted run proceeds");

        interrupt.store(true, Ordering::SeqCst);
        let failure = observation.check_interrupt("session start").unwrap_err();
        assert!(
            matches!(&failure, HarnessFailure::Interrupted(during) if during == "session start"),
            "unexpected failure: {failure:?}"
        );
        assert!(
            failure.to_string().contains("session start"),
            "the failure must name what was in progress: {failure}"
        );
    }
}
