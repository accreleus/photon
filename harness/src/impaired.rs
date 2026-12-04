//! The NCR-17 impaired-network certification matrix (#69).
//!
//! One fixed rung, run once per named network condition, reduced to a row a person can read. The
//! acceptance criterion this serves — "survives clean LAN, ordinary Wi-Fi, impaired Wi-Fi, and VPN
//! profiles, including the provisional 80 ms RTT, ±20 ms jitter, 2 percent loss, and burst-loss
//! floor" — is the one item of #69 with no evidence behind it.
//!
//! ## Why the conditions are named rather than parameterised
//!
//! A matrix of every knob crossed with every value is a run that takes a day and answers nothing:
//! the question is not "what does 1.7% loss do", it is "does the client hold up on a link that is
//! plausibly bad". Each condition below is one recognisable failure mode of a real link, and the
//! set is small enough to run in an afternoon and re-run after a change.
//!
//! ## What is measured, and why each one
//!
//! Loss, latency and jitter do not degrade a stream in the same way, and a single "it worked"
//! verdict hides which of them the client is bad at:
//!
//! * **first frame** — a link that eventually works but takes eight seconds to show anything is a
//!   different product from one that takes eighty milliseconds.
//! * **present jitter** and **freeze count** — what the user actually sees. Loss shows up here
//!   before it shows up anywhere else.
//! * **NACK and FEC recovery** — whether the repair machinery is *doing anything*. A stream that
//!   survives 3% loss with zero NACKs sent is not resilient; it is lucky, or the loss never
//!   reached it.
//! * **audio underruns** — audio breaks up long before video does, and users report it first.
//! * **glass-to-glass p50/p95** — the number the certification is against.
//! * **playout adaptation** — whether the jitter buffer *moved*. A receive buffer that sits at its
//!   start value through 30 ms of jitter is not adapting, whatever the other numbers say.
//!
//! ## Verdicts are computed, not asserted
//!
//! [`ConditionSummary::verdict`] compares against [`Thresholds`] and returns a
//! [`Verdict`] per condition. Nothing here decides that a run "looks fine": either a number is
//! inside the threshold or it is not, and a measurement that is missing is
//! [`Verdict::Inconclusive`] rather than a pass — an absent `GlassToGlassMs` series means the
//! sender never offered `abs-capture-time`, not that latency was zero.

use serde::{Deserialize, Serialize};

use crate::evidence::RunEvidence;
use crate::metrics::Distribution;
use crate::network::{NetworkProfile, NetworkProfileKind};
use quasar_client_core::media_candidate::MetricName;

/// One named link condition in the matrix.
///
/// The values are the *impairment applied on the rig side*, not what the client observed — the
/// client's own view of the link is what the metrics report, and the two disagreeing is itself a
/// finding.
// `Ord` so a set of conditions can be taken: `certified()` needs "which conditions are present",
// which is a set question, not a list one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    /// No impairment. The control: every other row is only meaningful against this one.
    Clean,
    /// 1% random loss. Below the threshold where most codecs visibly break, so this is the row
    /// that shows whether repair is engaged *before* anything looks wrong.
    Loss1,
    /// 3% random loss. Above the provisional 2% floor in the acceptance criteria.
    Loss3,
    /// 50 ms added RTT, no loss. Latency without damage: isolates queueing from repair.
    Rtt50,
    /// 30 ms jitter, no loss. The condition the playout controller exists for.
    Jitter30,
    /// 2% loss with 40 ms jitter. Loss and jitter together, which is what a congested Wi-Fi link
    /// actually looks like — and the combination the criteria name.
    Loss2Jitter40,
    /// The spec's own provisional floor: 80 ms RTT, ±20 ms jitter, 2% loss, together.
    ///
    /// Its own row rather than being approximated by `Loss2Jitter40`, because it is the number
    /// #69 actually commits to — "the provisional 80 ms RTT, ±20 ms jitter, 2 percent loss, and
    /// burst-loss floor". A matrix that certifies against a nearby combination and reports it as
    /// the floor is answering a question nobody asked.
    CombinedFloor,
    /// A 2 s total blackout. Not a degradation: the reconnect/reattach path, which is a different
    /// mechanism from everything above and the one that leaks sessions when it goes wrong.
    Blackout2s,
}

impl Condition {
    /// Every condition, in the order the matrix runs them.
    ///
    /// Clean first, so a rig that is already unhealthy fails the control rather than being blamed
    /// on an impairment; the blackout last, because it is the only one that ends the session.
    pub const ALL: [Condition; 8] = [
        Condition::Clean,
        Condition::Loss1,
        Condition::Loss3,
        Condition::Rtt50,
        Condition::Jitter30,
        Condition::Loss2Jitter40,
        Condition::CombinedFloor,
        Condition::Blackout2s,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Condition::Clean => "clean",
            Condition::Loss1 => "1% loss",
            Condition::Loss3 => "3% loss",
            Condition::Rtt50 => "50 ms RTT",
            Condition::Jitter30 => "30 ms jitter",
            Condition::Loss2Jitter40 => "2% loss + 40 ms jitter",
            Condition::CombinedFloor => "spec floor 80/20/2%",
            Condition::Blackout2s => "2 s blackout",
        }
    }

    /// The impairment to apply, as the shared [`NetworkProfile`] the rest of the harness speaks.
    ///
    /// The blackout is expressed as a burst-loss window rather than a loss percentage: it is a
    /// link that is *gone* for two seconds, and 100% loss for a duration is exactly what
    /// `burst_loss_ms` means.
    pub fn profile(self) -> NetworkProfile {
        let (rtt_ms, jitter_ms, random_loss_percent, burst_loss_ms) = match self {
            Condition::Clean => (0, 0, 0.0, 0),
            Condition::Loss1 => (0, 0, 1.0, 0),
            Condition::Loss3 => (0, 0, 3.0, 0),
            Condition::Rtt50 => (50, 0, 0.0, 0),
            Condition::Jitter30 => (0, 30, 0.0, 0),
            Condition::Loss2Jitter40 => (0, 40, 2.0, 0),
            Condition::CombinedFloor => (80, 20, 2.0, 0),
            Condition::Blackout2s => (0, 0, 0.0, 2_000),
        };
        NetworkProfile {
            kind: match self {
                Condition::Clean => NetworkProfileKind::CleanLan,
                Condition::Rtt50 => NetworkProfileKind::Vpn,
                _ => NetworkProfileKind::ImpairedWifi,
            },
            rtt_ms,
            jitter_ms,
            random_loss_percent,
            burst_loss_ms,
        }
    }

    /// Whether this condition is expected to end the session and exercise recovery.
    ///
    /// Read by the verdict: a blackout that produced no recovery attempt has not tested the thing
    /// it exists to test, and a degradation that *did* end the session has failed.
    pub fn expects_recovery(self) -> bool {
        matches!(self, Condition::Blackout2s)
    }
}

/// What a condition is allowed to do before it counts as a failure.
///
/// Deliberately a struct rather than constants: the numbers are provisional (the acceptance
/// criteria say so), and a threshold that has to be edited in six places is one that gets edited
/// in five.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Thresholds {
    /// A first frame later than this is a failure whatever the link.
    pub first_frame_ms: f64,
    /// Glass-to-glass p95 ceiling.
    pub glass_to_glass_p95_ms: f64,
    /// Present-interval p95 ceiling — the judder the user sees.
    pub present_p95_ms: f64,
    /// Freezes tolerated over the run.
    pub freezes: u32,
    /// Audio underruns tolerated over the run.
    pub audio_underruns: u64,
}

impl Default for Thresholds {
    fn default() -> Self {
        // Provisional, from #69's acceptance criteria and the clean-link numbers already recorded
        // on lab-host (first frame 51-85 ms, present p95 well under a frame at 60). They are a floor
        // to argue with, not a measured target: the criteria call them provisional too.
        Thresholds {
            first_frame_ms: 1_000.0,
            glass_to_glass_p95_ms: 150.0,
            present_p95_ms: 50.0,
            freezes: 2,
            audio_underruns: 20,
        }
    }
}

/// Whether the playout controller moved its target buffer over the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayoutAdaptation {
    /// The held depth changed over the run — the controller is responding to the link.
    Adapted,
    /// It never moved. On an impaired condition this is a finding: the buffer is supposed to grow
    /// into jitter and shrink out of it.
    Static,
    /// No `JitterTargetMs` samples at all, so there is nothing to say. Not the same as `Static`.
    Unobserved,
}

/// One row of the matrix.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConditionSummary {
    pub condition: Condition,
    pub applied: NetworkProfile,
    /// `false` when the controller could not apply the impairment, which invalidates the row.
    pub impairment_applied: bool,
    pub impairment_cleared: bool,
    pub first_frame_ms: Option<f64>,
    pub present_interval_ms: Option<Distribution>,
    pub glass_to_glass_ms: Option<Distribution>,
    pub freezes: Option<u32>,
    pub audio_underruns: Option<u64>,
    /// ICE restarts the engine reported, per the recovery ladder.
    pub recovery_attempts: u32,
    /// Whether recovery completed. `None` when none was attempted.
    pub recovered: Option<bool>,
    pub nack_count: Option<u64>,
    pub packets_lost: Option<i64>,
    /// Full-frame CPU copies per presented frame; 0 is the zero-copy path.
    pub cpu_copies_per_frame: Option<f64>,
    /// Adaptation, judged from the **target** series: the target is what the controller decides,
    /// and the held depth is downstream of arrival timing as well as of that decision.
    pub playout: PlayoutAdaptation,
    /// Range of the target the controller asked for, so the trajectory is readable.
    pub jitter_target_first_ms: Option<f64>,
    pub jitter_target_last_ms: Option<f64>,
    /// Range of the depth actually held, reported alongside because the two disagreeing is itself
    /// a finding: a target at the cap with nothing held is not a full buffer.
    pub jitter_held_first_ms: Option<f64>,
    pub jitter_held_last_ms: Option<f64>,
    pub session_ended: bool,
}

/// What the **clean control row** showed, for judging the rows that follow it.
///
/// Adaptation is the one measurement in this matrix that cannot be read from a row in isolation.
/// A jitter row reporting `Static` means "the controller did not respond to jitter" *only if the
/// controller was free to move in the first place* — and `ncr-17-lab-host-2026-09-03.md` recorded it
/// sitting at its 150 ms cap in five of six runs on a **clean** link, which on a headless run is
/// most likely the submit-cadence fallback rather than anything about the link (#161).
///
/// So the control row is carried forward. A controller already saturated with no impairment
/// applied makes every downstream adaptation verdict unreadable, and the honest answer there is
/// `Inconclusive`, not `Static`: "it did not move" and "it could not have moved" are different
/// findings, and only the first is about the client's response to jitter.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ControlObservation {
    /// The clean row's playout verdict, from the target series.
    pub playout: PlayoutAdaptation,
    /// The target it sat at, when it reported one.
    ///
    /// `JitterTargetMs`, not `JitterHeldMs`. The cap bounds what the controller *asks for*; the
    /// held depth is what the buffer happened to contain, and on the headless lab-host run that read
    /// 0 throughout while the target sat at the 150 ms ceiling. Keying saturation on the held
    /// depth therefore missed the exact condition this exemption was written for.
    pub target_ms: Option<f64>,
}

impl ControlObservation {
    /// The controller's ceiling, from the core rather than restated here.
    pub const CAP_MS: f64 = quasar_client_core::playout::PLAYOUT_CAP_MS as f64;

    /// Whether the clean row shows the controller pinned at its cap.
    ///
    /// Pinned, not merely "reached the cap": a controller that wandered and happened to end high
    /// was still responding, and only one that never moved *and* sat at the ceiling has nothing
    /// left to say about a later row.
    pub fn saturated(&self) -> bool {
        self.playout == PlayoutAdaptation::Static
            && self
                .target_ms
                .is_some_and(|target| target >= Self::CAP_MS - f64::EPSILON)
    }
}

impl From<&ConditionSummary> for ControlObservation {
    fn from(summary: &ConditionSummary) -> Self {
        ControlObservation {
            playout: summary.playout,
            target_ms: summary.jitter_target_first_ms,
        }
    }
}

/// The verdict for one row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "verdict", content = "detail")]
pub enum Verdict {
    Pass,
    /// Held up, but something about the row is worth a person's attention — repair machinery that
    /// never engaged, a buffer that never moved.
    PassWithFinding(Vec<String>),
    Fail(Vec<String>),
    /// A measurement the verdict depends on is absent. Never silently a pass.
    Inconclusive(Vec<String>),
}

impl ConditionSummary {
    /// Judge this row against `thresholds`.
    ///
    /// Order matters: a row whose impairment never applied is inconclusive before anything else is
    /// considered, because every number in it describes a link that was never impaired.
    pub fn verdict(&self, thresholds: &Thresholds, control: Option<ControlObservation>) -> Verdict {
        let mut missing = Vec::new();
        let mut failures = Vec::new();
        let mut findings = Vec::new();

        if !self.impairment_applied && self.condition != Condition::Clean {
            missing.push(
                "the impairment was never applied, so this row describes an unimpaired link".into(),
            );
            return Verdict::Inconclusive(missing);
        }
        // The clean row applies nothing, so there is nothing for it to have failed to clear. The
        // flag is meaningless there, and failing on it would fail the control row of every matrix.
        if !self.impairment_cleared && self.condition != Condition::Clean {
            // Loud, because the next row inherits it and so does the next person on the rig.
            failures.push("the impairment was not cleared after the run".into());
        }

        match self.first_frame_ms {
            None => missing.push("no first frame was measured".into()),
            Some(ms) if ms > thresholds.first_frame_ms => failures.push(format!(
                "first frame {ms:.0} ms is over the {:.0} ms budget",
                thresholds.first_frame_ms
            )),
            Some(_) => {}
        }

        match &self.glass_to_glass_ms {
            None => missing.push(
                "no glass-to-glass series: the sender did not offer `abs-capture-time`, so \
                 end-to-end latency is unmeasured rather than zero"
                    .into(),
            ),
            Some(g2g) if g2g.p95 > thresholds.glass_to_glass_p95_ms => failures.push(format!(
                "glass-to-glass p95 {:.0} ms is over the {:.0} ms budget",
                g2g.p95, thresholds.glass_to_glass_p95_ms
            )),
            Some(_) => {}
        }

        if let Some(present) = &self.present_interval_ms {
            if present.p95 > thresholds.present_p95_ms {
                failures.push(format!(
                    "present interval p95 {:.1} ms is over the {:.0} ms budget",
                    present.p95, thresholds.present_p95_ms
                ));
            }
        } else {
            missing.push("no present-interval series".into());
        }

        if let Some(freezes) = self.freezes {
            if freezes > thresholds.freezes {
                failures.push(format!(
                    "{freezes} freezes, over the budget of {}",
                    thresholds.freezes
                ));
            }
        }
        if let Some(underruns) = self.audio_underruns {
            if underruns > thresholds.audio_underruns {
                failures.push(format!(
                    "{underruns} audio underruns, over the budget of {}",
                    thresholds.audio_underruns
                ));
            }
        }

        if self.condition.expects_recovery() {
            if self.recovery_attempts == 0 {
                failures.push(
                    "the blackout produced no recovery attempt, so the reconnect path was not \
                     exercised"
                        .into(),
                );
            } else if self.recovered == Some(false) {
                failures.push("recovery was attempted and did not complete".into());
            }
        } else if self.session_ended && self.condition != Condition::Clean {
            // Only a row that applied an impairment can fail this: the clean row is the control,
            // and a control that dropped is a rig problem the other rows will show anyway.
            failures.push(
                "the session ended: a degradation is supposed to degrade, not disconnect".into(),
            );
        }

        // Findings — true things that are not failures, and that a table of numbers hides.
        if self.is_lossy() && self.nack_count == Some(0) {
            findings.push(
                "loss was applied and the receiver sent no NACKs: the repair machinery did not \
                 engage, so surviving this row does not demonstrate resilience"
                    .into(),
            );
        }
        if self.condition != Condition::Clean && self.playout == PlayoutAdaptation::Static {
            // A static controller means nothing on a row that adds jitter if the control row
            // already showed it saturated: it had nowhere to go before the impairment was applied,
            // so this row measures the cap, not the response.
            if self.adds_jitter() && control.is_some_and(|control| control.saturated()) {
                missing.push(format!(
                    "adaptation is unreadable: the clean control row showed the playout \
                     controller pinned at its {:.0} ms cap, so a static target under {} says \
                     nothing about the client's response to jitter (#161)",
                    ControlObservation::CAP_MS,
                    self.condition.label(),
                ));
            } else {
                findings.push(format!(
                    "the playout target never moved from {:.0} ms under {}",
                    self.jitter_target_first_ms.unwrap_or(f64::NAN),
                    self.condition.label(),
                ));
            }
        }
        if self.playout == PlayoutAdaptation::Unobserved {
            missing.push("no jitter-buffer depth samples, so adaptation is unknown".into());
        }
        if self.cpu_copies_per_frame.is_some_and(|copies| copies > 0.0) {
            findings.push(format!(
                "{:.2} full-frame CPU copies per presented frame: the software fallback was taken",
                self.cpu_copies_per_frame.unwrap_or_default(),
            ));
        }

        if !failures.is_empty() {
            return Verdict::Fail(failures);
        }
        if !missing.is_empty() {
            return Verdict::Inconclusive(missing);
        }
        if !findings.is_empty() {
            return Verdict::PassWithFinding(findings);
        }
        Verdict::Pass
    }

    fn is_lossy(&self) -> bool {
        self.applied.random_loss_percent > 0.0
    }

    /// Whether this row adds jitter, and so has an adaptation verdict worth reading at all.
    fn adds_jitter(&self) -> bool {
        self.applied.jitter_ms > 0
    }
}

/// The part of a run's evidence the matrix actually reads.
///
/// Deliberately not [`RunEvidence`] itself. What a run writes to disk is the **redacted**
/// projection — `sanitized_evidence` replaces credential-adjacent values with `<redacted>` — and
/// that document does not round-trip back into the full struct: an SDP signature's codec map comes
/// back with string keys where the type wants `u16`, so reading the whole record fails on a field
/// the matrix never looks at.
///
/// Narrowing to what is read fixes that and states the dependency. Events are kept as their tag
/// only, because the reduction asks "did recovery happen" and "did the session end", never what
/// was in an offer. `#[serde(default)]` on each field means an evidence file from an older or
/// newer harness still reduces, with the absent measurement reported as absent rather than the
/// whole row failing to parse.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EvidenceView {
    #[serde(default)]
    pub metrics: Vec<crate::metrics::MetricDistribution>,
    #[serde(default)]
    pub events: Vec<EventView>,
    #[serde(default)]
    pub network_applied: bool,
    #[serde(default)]
    pub network_cleared: bool,
}

/// One recorded event, reduced to what the matrix reads.
///
/// The tag alone was not enough: `close_observed` is emitted for a normal end of the signaling
/// socket as well as for a takeover or a drop, and only the code separates them. Every other field
/// a `CandidateEvent` variant carries is ignored, so an evidence file from an older or newer
/// harness still reduces.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EventView {
    /// snake_case tag, as `CandidateEvent` serializes it.
    #[serde(rename = "type")]
    pub tag: String,
    /// The raw WebSocket close code. Present only on `close_observed`.
    #[serde(default)]
    pub code: Option<u16>,
}

impl EventView {
    /// An event with no code, which is every variant but `close_observed`.
    pub fn tag(tag: &str) -> Self {
        EventView {
            tag: tag.to_owned(),
            code: None,
        }
    }
}

impl From<&RunEvidence> for EvidenceView {
    fn from(evidence: &RunEvidence) -> Self {
        EvidenceView {
            metrics: evidence.metrics.clone(),
            events: evidence
                .events
                .iter()
                .filter_map(|event| {
                    serde_json::to_value(event)
                        .ok()
                        .and_then(|value| serde_json::from_value::<EventView>(value).ok())
                })
                .collect(),
            network_applied: evidence.network_applied,
            network_cleared: evidence.network_cleared,
        }
    }
}

/// Reduce one run's evidence to a matrix row.
///
/// Pure, and separate from the run itself, so the reduction can be tested against recorded
/// evidence without a rig. The alternative — computing these inside the run loop — is how a
/// summary ends up untested and subtly wrong about which series it read.
pub fn summarize_condition(condition: Condition, evidence: &EvidenceView) -> ConditionSummary {
    let dist = |name: MetricName| {
        evidence
            .metrics
            .iter()
            .find(|metric| metric.name == name)
            .map(|metric| metric.distribution.clone())
    };
    // A gauge is read at its newest value, not averaged: `max` is the last cumulative reading for
    // a monotonic counter, which is what these are.
    let gauge_max = |name: MetricName| dist(name).map(|d| d.max);

    let recovery_attempts = evidence
        .events
        .iter()
        .filter(|event| event.tag == "recovery_attempt")
        .count() as u32;
    let recovered = (recovery_attempts > 0)
        .then(|| evidence.events.iter().any(|event| event.tag == "recovered"));
    // `stopped` is deliberately absent: the harness stops every run, so every session that ends
    // normally emits it. Counting it as "the session ended" made a clean, healthy run fail the
    // rule that a degradation must not disconnect — found the first time this was pointed at a
    // real lab-host run rather than a fixture.
    //
    // `close_observed` is likewise not a fault on its own. Close code 1000 is the normal end of a
    // signaling socket, which is what a stopped run gets; only an abnormal or application close
    // (1006, 4409/4410/4500) means the session was taken away. The code rides on the event, so it
    // is read rather than assumed.
    // An event carrying no code cannot be judged and is not counted: `CandidateEvent` always
    // records one, so a missing code means a malformed file rather than a silent takeover, and a
    // session that really went away also emits `disconnected` or `failed`.
    let abnormal_close = evidence
        .events
        .iter()
        .any(|event| event.tag == "close_observed" && event.code.is_some_and(|code| code != 1000));
    let session_ended = abnormal_close
        || evidence
            .events
            .iter()
            .any(|event| matches!(event.tag.as_str(), "disconnected" | "failed"));

    let held = dist(MetricName::JitterHeldMs);
    // Adaptation is judged from the target, not the held depth: the target is the controller's
    // output, the held depth is an outcome it only partly controls.
    let target = dist(MetricName::JitterTargetMs);
    let (playout, first, last) = match &target {
        None => (PlayoutAdaptation::Unobserved, None, None),
        Some(d) if d.count == 0 => (PlayoutAdaptation::Unobserved, None, None),
        // `min == max` over the whole run is a buffer that never moved. Using the distribution
        // rather than a first/last pair is deliberate: a controller that wandered and came back
        // did adapt, and a first/last comparison would call that static.
        Some(d) if (d.max - d.min).abs() < f64::EPSILON => {
            (PlayoutAdaptation::Static, Some(d.min), Some(d.max))
        }
        Some(d) => (PlayoutAdaptation::Adapted, Some(d.min), Some(d.max)),
    };

    ConditionSummary {
        condition,
        applied: condition.profile(),
        impairment_applied: evidence.network_applied,
        impairment_cleared: evidence.network_cleared,
        first_frame_ms: dist(MetricName::FirstFrameMs).map(|d| d.p50),
        present_interval_ms: dist(MetricName::PresentIntervalMs)
            .or_else(|| dist(MetricName::PresentSubmitIntervalMs)),
        glass_to_glass_ms: dist(MetricName::GlassToGlassMs),
        freezes: gauge_max(MetricName::FreezeCount).map(|value| value as u32),
        audio_underruns: gauge_max(MetricName::AudioUnderruns).map(|value| value as u64),
        recovery_attempts,
        recovered,
        nack_count: gauge_max(MetricName::NackCount).map(|value| value as u64),
        packets_lost: gauge_max(MetricName::PacketsLost).map(|value| value as i64),
        cpu_copies_per_frame: dist(MetricName::FullFrameCpuCopies).map(|d| d.p50),
        playout,
        jitter_target_first_ms: first,
        jitter_target_last_ms: last,
        jitter_held_first_ms: held.as_ref().map(|d| d.min),
        jitter_held_last_ms: held.as_ref().map(|d| d.max),
        session_ended,
    }
}

/// The whole matrix, as one document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImpairedReport {
    pub schema_version: u32,
    pub thresholds: Thresholds,
    /// The clean row's playout state, which several rows' verdicts depend on.
    pub control: Option<ControlObservation>,
    pub rows: Vec<ConditionRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConditionRow {
    pub summary: ConditionSummary,
    pub verdict: Verdict,
}

impl ImpairedReport {
    pub const SCHEMA_VERSION: u32 = 1;

    pub fn new(thresholds: Thresholds, summaries: Vec<ConditionSummary>) -> Self {
        // The clean row is the control, so the rows that depend on it are judged against a
        // measurement rather than an assumption. A matrix run without it still works; every
        // adaptation verdict simply keeps its own reading.
        let control = summaries
            .iter()
            .find(|summary| summary.condition == Condition::Clean)
            .map(ControlObservation::from);
        let rows = summaries
            .into_iter()
            .map(|summary| {
                let verdict = summary.verdict(&thresholds, control);
                ConditionRow { summary, verdict }
            })
            .collect();
        ImpairedReport {
            schema_version: Self::SCHEMA_VERSION,
            thresholds,
            control,
            rows,
        }
    }

    /// Whether the matrix certified: every condition ran, and every row that ran passed.
    ///
    /// The *distinct conditions* present are checked against [`Condition::ALL`], not the row
    /// count. Judging only what was collected meant a report holding one row and missing seven
    /// could call itself certified — the strongest available claim from the weakest available
    /// evidence, which is the failure this whole document exists to prevent. Counting rows
    /// instead of conditions only moved that failure: eight copies of the clean row is eight
    /// rows, and certifies nothing about loss or jitter. A finding does not fail it; an
    /// inconclusive row does, because a certification that could not measure something has not
    /// certified it.
    pub fn certified(&self) -> bool {
        let measured: std::collections::BTreeSet<Condition> =
            self.rows.iter().map(|row| row.summary.condition).collect();
        measured.len() == Condition::ALL.len()
            && self
                .rows
                .iter()
                .all(|row| matches!(row.verdict, Verdict::Pass | Verdict::PassWithFinding(_)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::MetricDistribution;
    use quasar_client_core::media_candidate::MeasurementSource;

    /// The evidence file stem for a condition, mirroring `condition_file_stem` in the binary.
    fn file_stem(condition: Condition) -> &'static str {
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

    fn dist(count: usize, min: f64, p50: f64, p95: f64, max: f64) -> Distribution {
        Distribution {
            count,
            min,
            p50,
            p95,
            p99: p95,
            max,
        }
    }

    fn metric(name: MetricName, distribution: Distribution) -> MetricDistribution {
        MetricDistribution {
            name,
            source: MeasurementSource::CandidateInternal,
            distribution,
        }
    }

    /// A clean, healthy run: everything measured, nothing over budget.
    fn healthy() -> EvidenceView {
        EvidenceView {
            metrics: vec![
                metric(MetricName::FirstFrameMs, dist(1, 70.0, 70.0, 70.0, 70.0)),
                metric(
                    MetricName::PresentIntervalMs,
                    dist(600, 16.0, 16.7, 17.5, 20.0),
                ),
                metric(
                    MetricName::GlassToGlassMs,
                    dist(600, 40.0, 60.0, 90.0, 110.0),
                ),
                metric(MetricName::FreezeCount, dist(10, 0.0, 0.0, 0.0, 0.0)),
                metric(MetricName::AudioUnderruns, dist(10, 0.0, 2.0, 5.0, 5.0)),
                metric(
                    MetricName::JitterTargetMs,
                    dist(50, 60.0, 80.0, 110.0, 120.0),
                ),
                metric(MetricName::JitterHeldMs, dist(50, 55.0, 78.0, 105.0, 118.0)),
                metric(MetricName::NackCount, dist(10, 0.0, 20.0, 40.0, 44.0)),
                metric(
                    MetricName::FullFrameCpuCopies,
                    dist(600, 0.0, 0.0, 0.0, 0.0),
                ),
            ],
            events: Vec::new(),
            network_applied: true,
            network_cleared: true,
        }
    }

    #[test]
    fn a_healthy_clean_run_passes() {
        let summary = summarize_condition(Condition::Clean, &healthy());
        assert_eq!(summary.first_frame_ms, Some(70.0));
        assert_eq!(summary.freezes, Some(0));
        assert_eq!(summary.audio_underruns, Some(5));
        assert_eq!(summary.playout, PlayoutAdaptation::Adapted);
        assert_eq!(summary.verdict(&Thresholds::default(), None), Verdict::Pass);
    }

    /// A measurement that is absent must never read as a pass.
    ///
    /// `GlassToGlassMs` is missing whenever the sender did not offer `abs-capture-time`, and
    /// treating that as "latency was fine" would certify a link nobody measured.
    #[test]
    fn an_absent_measurement_is_inconclusive_not_a_pass() {
        let mut evidence = healthy();
        evidence
            .metrics
            .retain(|metric| metric.name != MetricName::GlassToGlassMs);

        let verdict =
            summarize_condition(Condition::Clean, &evidence).verdict(&Thresholds::default(), None);
        match verdict {
            Verdict::Inconclusive(reasons) => assert!(
                reasons
                    .iter()
                    .any(|reason| reason.contains("abs-capture-time")),
                "the reason must name why the series is absent: {reasons:?}"
            ),
            other => panic!("a missing g2g series must be inconclusive, got {other:?}"),
        }
    }

    /// A row whose impairment never applied describes an unimpaired link, whatever its numbers.
    #[test]
    fn an_unapplied_impairment_invalidates_the_row_before_anything_else() {
        let mut evidence = healthy();
        evidence.network_applied = false;

        let verdict =
            summarize_condition(Condition::Loss3, &evidence).verdict(&Thresholds::default(), None);
        match verdict {
            Verdict::Inconclusive(reasons) => {
                assert_eq!(
                    reasons.len(),
                    1,
                    "nothing else should be judged: {reasons:?}"
                );
                assert!(reasons[0].contains("never applied"));
            }
            other => panic!("expected inconclusive, got {other:?}"),
        }
    }

    /// Surviving loss with no NACKs is not resilience.
    #[test]
    fn loss_with_no_nacks_is_a_finding_rather_than_a_clean_pass() {
        let mut evidence = healthy();
        for metric in &mut evidence.metrics {
            if metric.name == MetricName::NackCount {
                metric.distribution = dist(10, 0.0, 0.0, 0.0, 0.0);
            }
        }

        let verdict =
            summarize_condition(Condition::Loss3, &evidence).verdict(&Thresholds::default(), None);
        match verdict {
            Verdict::PassWithFinding(findings) => assert!(
                findings.iter().any(|f| f.contains("did not engage")),
                "{findings:?}"
            ),
            other => panic!("expected a finding, got {other:?}"),
        }
    }

    /// A buffer that never moves under jitter is a finding, and `min == max` is how that is seen.
    #[test]
    fn a_playout_target_that_never_moves_under_jitter_is_a_finding() {
        let mut evidence = healthy();
        for metric in &mut evidence.metrics {
            if metric.name == MetricName::JitterTargetMs {
                metric.distribution = dist(50, 150.0, 150.0, 150.0, 150.0);
            }
        }

        let summary = summarize_condition(Condition::Jitter30, &evidence);
        assert_eq!(summary.playout, PlayoutAdaptation::Static);
        match summary.verdict(&Thresholds::default(), None) {
            Verdict::PassWithFinding(findings) => assert!(
                findings.iter().any(|f| f.contains("never moved from 150")),
                "{findings:?}"
            ),
            other => panic!("expected a finding, got {other:?}"),
        }
    }

    /// A controller that wandered and returned still adapted; a first/last comparison would not
    /// see that, which is why the distribution is used.
    #[test]
    fn a_buffer_that_wandered_and_came_back_counts_as_adapted() {
        let mut evidence = healthy();
        for metric in &mut evidence.metrics {
            if metric.name == MetricName::JitterTargetMs {
                metric.distribution = dist(50, 80.0, 120.0, 150.0, 150.0);
            }
        }
        assert_eq!(
            summarize_condition(Condition::Jitter30, &evidence).playout,
            PlayoutAdaptation::Adapted
        );
    }

    /// A degradation that disconnects has failed, and a blackout that does not recover has too.
    #[test]
    fn the_blackout_and_the_degradations_are_judged_by_opposite_rules() {
        let mut dropped = healthy();
        dropped.events = vec![EventView::tag("disconnected")];

        // A degradation must not end the session.
        match summarize_condition(Condition::Loss3, &dropped).verdict(&Thresholds::default(), None)
        {
            Verdict::Fail(reasons) => assert!(
                reasons.iter().any(|r| r.contains("not disconnect")),
                "{reasons:?}"
            ),
            other => panic!("expected a failure, got {other:?}"),
        }

        // The same evidence under the blackout is a failure for the opposite reason: the drop is
        // expected, and no recovery was attempted.
        match summarize_condition(Condition::Blackout2s, &dropped)
            .verdict(&Thresholds::default(), None)
        {
            Verdict::Fail(reasons) => assert!(
                reasons.iter().any(|r| r.contains("no recovery attempt")),
                "{reasons:?}"
            ),
            other => panic!("expected a failure, got {other:?}"),
        }

        // And a blackout that recovered passes.
        let mut recovered = healthy();
        recovered.events = vec![
            EventView::tag("disconnected"),
            EventView::tag("recovery_attempt"),
            EventView::tag("recovered"),
        ];
        let summary = summarize_condition(Condition::Blackout2s, &recovered);
        assert_eq!(summary.recovery_attempts, 1);
        assert_eq!(summary.recovered, Some(true));
        assert_eq!(summary.verdict(&Thresholds::default(), None), Verdict::Pass);
    }

    /// An uncleared impairment fails loudly: the next row inherits it, and so does the next person
    /// on the rig.
    #[test]
    fn an_uncleared_impairment_fails_the_row() {
        let mut evidence = healthy();
        evidence.network_cleared = false;

        match summarize_condition(Condition::Loss1, &evidence).verdict(&Thresholds::default(), None)
        {
            Verdict::Fail(reasons) => assert!(
                reasons.iter().any(|r| r.contains("not cleared")),
                "{reasons:?}"
            ),
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    /// Every condition has a distinct profile, so no two rows silently measure the same link.
    #[test]
    fn every_condition_applies_a_distinct_impairment() {
        let profiles: Vec<NetworkProfile> = Condition::ALL.iter().map(|c| c.profile()).collect();
        for (index, profile) in profiles.iter().enumerate() {
            for (other_index, other) in profiles.iter().enumerate() {
                if index != other_index {
                    assert_ne!(
                        profile,
                        other,
                        "{} and {} apply the same impairment",
                        Condition::ALL[index].label(),
                        Condition::ALL[other_index].label(),
                    );
                }
            }
        }
        assert_eq!(
            Condition::ALL[0],
            Condition::Clean,
            "the control runs first"
        );
        assert_eq!(
            Condition::ALL[Condition::ALL.len() - 1],
            Condition::Blackout2s,
            "the only condition that ends the session runs last"
        );
    }

    /// A controller pinned at its cap on the *clean* link makes every later adaptation verdict
    /// unreadable, so those rows are inconclusive rather than "static".
    ///
    /// This is the headless artefact `ncr-17-lab-host-2026-09-03.md` recorded — the controller sat at
    /// 150 ms in five of six clean runs — and the difference matters: "the controller did not
    /// respond to jitter" is a defect report about the client, and "the controller had nowhere to
    /// go before the impairment was applied" is a fact about the run. Only the first is worth
    /// filing, and reporting the second as the first is how a certification acquires a defect that
    /// does not exist.
    #[test]
    fn a_saturated_control_row_makes_the_jitter_rows_inconclusive_not_static() {
        let mut pinned = healthy();
        for metric in &mut pinned.metrics {
            if metric.name == MetricName::JitterTargetMs {
                metric.distribution = dist(50, 150.0, 150.0, 150.0, 150.0);
            }
        }

        let control = summarize_condition(Condition::Clean, &pinned);
        assert_eq!(control.playout, PlayoutAdaptation::Static);
        assert!(ControlObservation::from(&control).saturated());

        let report = ImpairedReport::new(
            Thresholds::default(),
            vec![
                control,
                summarize_condition(Condition::Jitter30, &pinned),
                summarize_condition(Condition::CombinedFloor, &pinned),
            ],
        );

        for row in report.rows.iter().skip(1) {
            match &row.verdict {
                Verdict::Inconclusive(reasons) => assert!(
                    reasons.iter().any(|reason| reason.contains("#161")),
                    "the reason must point at the open question: {reasons:?}"
                ),
                other => panic!(
                    "{} should be inconclusive under a saturated control, got {other:?}",
                    row.summary.condition.label()
                ),
            }
        }
        assert!(!report.certified(), "an unreadable row has not certified");
    }

    /// The same static reading, with a control row that was *free to move*, is a real finding.
    ///
    /// Without this the rule above would be indistinguishable from "adaptation is never asserted".
    #[test]
    fn a_static_jitter_row_is_still_a_finding_when_the_control_row_was_free() {
        // Clean: the controller moved, so it was not pinned.
        let free_control = summarize_condition(Condition::Clean, &healthy());
        assert!(!ControlObservation::from(&free_control).saturated());

        // Jitter: it did not move.
        let mut stuck = healthy();
        for metric in &mut stuck.metrics {
            if metric.name == MetricName::JitterTargetMs {
                metric.distribution = dist(50, 90.0, 90.0, 90.0, 90.0);
            }
        }

        let report = ImpairedReport::new(
            Thresholds::default(),
            vec![
                free_control,
                summarize_condition(Condition::Jitter30, &stuck),
            ],
        );
        match &report.rows[1].verdict {
            Verdict::PassWithFinding(findings) => assert!(
                findings.iter().any(|f| f.contains("never moved from 90")),
                "{findings:?}"
            ),
            other => panic!("expected a finding, got {other:?}"),
        }
    }

    /// A row that adds no jitter keeps its own reading whatever the control row did.
    ///
    /// The exemption is about *jitter* adaptation; a static buffer under pure loss is still worth
    /// reporting on its own terms.
    #[test]
    fn the_saturation_exemption_only_covers_rows_that_add_jitter() {
        let mut pinned = healthy();
        for metric in &mut pinned.metrics {
            if metric.name == MetricName::JitterTargetMs {
                metric.distribution = dist(50, 150.0, 150.0, 150.0, 150.0);
            }
        }
        let control = ControlObservation::from(&summarize_condition(Condition::Clean, &pinned));
        assert!(control.saturated());

        // `loss3` adds no jitter, so its static reading is reported as a finding, not excused.
        match summarize_condition(Condition::Loss3, &pinned)
            .verdict(&Thresholds::default(), Some(control))
        {
            Verdict::PassWithFinding(findings) => assert!(
                findings.iter().any(|f| f.contains("never moved")),
                "{findings:?}"
            ),
            other => panic!("expected a finding for a no-jitter row, got {other:?}"),
        }
    }

    /// A control row that merely *reached* the cap while moving is not saturated.
    #[test]
    fn a_control_row_that_wandered_up_to_the_cap_is_not_saturated() {
        let mut wandered = healthy();
        for metric in &mut wandered.metrics {
            if metric.name == MetricName::JitterTargetMs {
                metric.distribution = dist(50, 80.0, 120.0, 150.0, 150.0);
            }
        }
        let control = ControlObservation::from(&summarize_condition(Condition::Clean, &wandered));
        assert_eq!(control.playout, PlayoutAdaptation::Adapted);
        assert!(
            !control.saturated(),
            "a controller that was still responding has something to say about later rows"
        );
    }

    /// Every condition has a `netem` recipe in `scripts/dev/rig-netem.sh`, and vice versa.
    ///
    /// The two lists are in different languages and cannot share a definition, so the only thing
    /// stopping them drifting is this test. A condition added here without a recipe there fails at
    /// 2am on a rig with a shell error; a recipe left behind after a condition is removed shapes a
    /// link nothing measures.
    #[test]
    fn every_condition_has_a_netem_recipe_in_the_rig_script() {
        let script = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .expect("harness/ has a parent")
                .join("scripts/dev/rig-netem.sh"),
        )
        .expect("the rig script is part of this change");

        // The `case` arms of `netem_args`, which is the mapping under test.
        let body = script
            .split_once("netem_args() {")
            .expect("netem_args exists")
            .1
            .split_once("\n}")
            .expect("netem_args is closed")
            .0;

        for condition in Condition::ALL {
            let stem = file_stem(condition);
            let arm = body
                .lines()
                .find(|line| line.trim_start().starts_with(&format!("{stem})")))
                .unwrap_or_else(|| {
                    panic!("{stem} has no netem recipe in scripts/dev/rig-netem.sh")
                });
            let recipe = arm
                .split_once('\'')
                .and_then(|(_, rest)| rest.split_once('\''))
                .map(|(recipe, _)| recipe)
                .unwrap_or_else(|| panic!("{stem}'s arm does not printf a recipe: {arm}"));
            let recipe = recipe.replace("%%", "%");
            let netem = NetemRecipe::parse(&recipe);
            let profile = condition.profile();

            if condition == Condition::Blackout2s {
                // The outage is the one condition whose recipe is not its profile: the profile
                // says "2 s of burst loss", and `tc` expresses that as total loss held for two
                // seconds and then cleared, which the script does around its `sleep`.
                assert!(profile.burst_loss_ms > 0, "the blackout profile is a burst");
                assert_eq!(
                    netem.loss_percent,
                    Some(100.0),
                    "the blackout recipe must drop everything: {recipe}"
                );
                assert!(
                    script.contains("sleep 2") && script.contains("clear_shaping"),
                    "the blackout must be a transient the script itself clears"
                );
                continue;
            }

            assert_eq!(
                netem.delay_ms.unwrap_or(0.0),
                f64::from(profile.rtt_ms),
                "{stem}: the script applies {:?} ms of delay, the profile says {} ms (the recipe \
                 carries the full RTT, not half of it)",
                netem.delay_ms,
                profile.rtt_ms
            );
            assert_eq!(
                netem.jitter_ms.unwrap_or(0.0),
                f64::from(profile.jitter_ms),
                "{stem}: the script applies {:?} ms of jitter, the profile says {} ms",
                netem.jitter_ms,
                profile.jitter_ms
            );
            assert_eq!(
                netem.loss_percent.unwrap_or(0.0),
                f64::from(profile.random_loss_percent),
                "{stem}: the script applies {:?}% loss, the profile says {}%",
                netem.loss_percent,
                profile.random_loss_percent
            );
        }

        // And the usage line lists them, so `--help` is not quietly wrong.
        for condition in Condition::ALL {
            assert!(
                script.contains(file_stem(condition)),
                "{} is missing from the script's usage",
                file_stem(condition)
            );
        }
    }

    /// The numbers out of one `netem_args` arm.
    ///
    /// Checking only that each condition *had* an arm let the arms say anything at all — which is
    /// how `rtt50` shipped applying 25 ms, half the RTT it claimed, and `combined-floor` 40 ms
    /// rather than 80. The recipe is compared against `Condition::profile()` because that is the
    /// number the evidence document reports.
    #[derive(Debug, Default)]
    struct NetemRecipe {
        delay_ms: Option<f64>,
        jitter_ms: Option<f64>,
        loss_percent: Option<f64>,
    }

    impl NetemRecipe {
        fn parse(recipe: &str) -> Self {
            let ms = |token: &str| token.strip_suffix("ms").and_then(|n| n.parse::<f64>().ok());
            let tokens: Vec<&str> = recipe.split_whitespace().collect();
            let mut parsed = NetemRecipe::default();
            for (index, token) in tokens.iter().enumerate() {
                match *token {
                    // `delay <base> [<jitter>]`, netem's own argument order.
                    "delay" => {
                        parsed.delay_ms = tokens.get(index + 1).and_then(|t| ms(t));
                        parsed.jitter_ms = tokens.get(index + 2).and_then(|t| ms(t));
                    }
                    "loss" => {
                        parsed.loss_percent = tokens
                            .get(index + 1)
                            .and_then(|t| t.strip_suffix('%'))
                            .and_then(|n| n.parse::<f64>().ok());
                    }
                    _ => {}
                }
            }
            parsed
        }
    }

    /// Every condition, each measured healthy: the only shape that certifies.
    fn full_matrix() -> Vec<ConditionSummary> {
        Condition::ALL
            .iter()
            .map(|condition| {
                let mut evidence = healthy();
                if *condition == Condition::Blackout2s {
                    // The blackout row is only a pass if the drop was recovered from.
                    evidence.events = vec![
                        EventView::tag("disconnected"),
                        EventView::tag("recovery_attempt"),
                        EventView::tag("recovered"),
                    ];
                }
                summarize_condition(*condition, &evidence)
            })
            .collect()
    }

    /// One inconclusive row means the matrix has not certified anything.
    #[test]
    fn an_inconclusive_row_stops_the_matrix_being_certified() {
        let mut rows = full_matrix();
        let mut unmeasured = healthy();
        unmeasured
            .metrics
            .retain(|metric| metric.name != MetricName::GlassToGlassMs);
        rows[1] = summarize_condition(Condition::Loss1, &unmeasured);

        assert!(!ImpairedReport::new(Thresholds::default(), rows).certified());
        assert!(ImpairedReport::new(Thresholds::default(), full_matrix()).certified());
    }

    /// Eight rows are not eight conditions. Repeating one row cannot stand in for the rest.
    #[test]
    fn a_matrix_of_eight_identical_rows_has_not_certified() {
        let clean = summarize_condition(Condition::Clean, &healthy());
        let repeated = vec![clean; Condition::ALL.len()];
        assert_eq!(repeated.len(), Condition::ALL.len());
        assert!(
            !ImpairedReport::new(Thresholds::default(), repeated).certified(),
            "eight copies of the control row certify nothing about loss or jitter"
        );
    }

    /// A matrix missing rows has not certified, however good the rows it does hold.
    ///
    /// This is the failure mode the NCR-17 run itself hit: one clean row measured and seven
    /// conditions never applied, because the rig's kernel had no `sch_netem`. Judging only the
    /// rows present would have let that report call itself a certification.
    #[test]
    fn a_matrix_missing_conditions_has_not_certified() {
        let rows = full_matrix();
        for missing in 1..rows.len() {
            let partial = rows[..rows.len() - missing].to_vec();
            let report = ImpairedReport::new(Thresholds::default(), partial);
            assert!(
                !report.certified(),
                "a matrix of {} of {} conditions must not certify",
                rows.len() - missing,
                rows.len()
            );
        }
        assert!(ImpairedReport::new(Thresholds::default(), rows).certified());
    }

    /// A normal close is the end of a run, not a session being taken away.
    ///
    /// The harness closes the signaling socket on every teardown, so code 1000 arrives on every
    /// healthy run. Treating the bare `close_observed` tag as a disconnect failed every impaired
    /// row for doing exactly what it was told to do.
    #[test]
    fn a_1000_close_is_not_the_session_ending() {
        let mut graceful = healthy();
        graceful.events = vec![EventView {
            tag: "close_observed".to_owned(),
            code: Some(1000),
        }];
        let summary = summarize_condition(Condition::Loss1, &graceful);
        assert!(!summary.session_ended);
        assert_eq!(summary.verdict(&Thresholds::default(), None), Verdict::Pass);
    }

    /// An abnormal close is: 4410 is a takeover, 1006 is the socket dying under us.
    #[test]
    fn an_abnormal_close_code_ends_the_session() {
        for code in [1006_u16, 4409, 4410, 4500] {
            let mut taken = healthy();
            taken.events = vec![EventView {
                tag: "close_observed".to_owned(),
                code: Some(code),
            }];
            let summary = summarize_condition(Condition::Loss1, &taken);
            assert!(summary.session_ended, "close {code} must end the session");
            match summary.verdict(&Thresholds::default(), None) {
                Verdict::Fail(reasons) => assert!(
                    reasons
                        .iter()
                        .any(|reason| reason.contains("not disconnect")),
                    "{reasons:?}"
                ),
                other => panic!("close {code} should fail the row, got {other:?}"),
            }
        }
    }

    /// The clean row applies nothing, so it cannot have failed to clear anything.
    ///
    /// `network_cleared` is false on the control row of every matrix, because there was no
    /// impairment to clear. Failing on it would have failed the one row that anchors all the
    /// others.
    #[test]
    fn the_clean_row_is_exempt_from_the_cleared_check() {
        let mut evidence = healthy();
        evidence.network_cleared = false;

        assert_eq!(
            summarize_condition(Condition::Clean, &evidence).verdict(&Thresholds::default(), None),
            Verdict::Pass
        );
        // Every other condition still fails on it.
        match summarize_condition(Condition::Rtt50, &evidence).verdict(&Thresholds::default(), None)
        {
            Verdict::Fail(reasons) => assert!(
                reasons.iter().any(|reason| reason.contains("not cleared")),
                "{reasons:?}"
            ),
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    /// Saturation is read off the target, which is the series that pins.
    ///
    /// On the headless lab-host run the held depth read 0 for the whole session while the target sat
    /// at the 150 ms cap: a sink that drains on arrival holds nothing, whatever the controller
    /// asked for. Keying the exemption on the held depth therefore left it switched off in exactly
    /// the situation it exists for.
    #[test]
    fn saturation_is_judged_on_the_target_not_the_held_depth() {
        let mut evidence = healthy();
        for metric in &mut evidence.metrics {
            match metric.name {
                MetricName::JitterTargetMs => {
                    metric.distribution = dist(50, 150.0, 150.0, 150.0, 150.0);
                }
                MetricName::JitterHeldMs => {
                    metric.distribution = dist(50, 0.0, 0.0, 0.0, 0.0);
                }
                _ => {}
            }
        }

        let control = summarize_condition(Condition::Clean, &evidence);
        assert_eq!(control.jitter_target_first_ms, Some(150.0));
        assert_eq!(control.jitter_held_first_ms, Some(0.0));
        assert!(
            ControlObservation::from(&control).saturated(),
            "a target pinned at the cap is saturated even with nothing held"
        );
    }
}
