//! Repeatable media-candidate conformance and measurement harness.

pub mod crash_guard;
pub mod evidence;
pub mod expectations;
pub mod fake;
/// The NCR-17 impaired-network certification matrix (#69).
pub mod impaired;
// Not feature-gated: everything in here is control-plane HTTP (`Client`, `PinnedTransport`,
// TLS-pin bootstrap) with no GStreamer dependency. It used to be gated because its only consumer
// was the `candidate-gstreamer`-gated live run in `main.rs`; `trace` (CONNECT-SPEC Step 0) needs
// the same control-plane plumbing for its fake-backed dry run, which must build and test with
// default features (see `trace::TraceConfig`).
pub mod live;
pub mod metrics;
pub mod network;
pub mod runner;
pub mod supervisor;
pub mod trace;

#[cfg(test)]
mod tests {
    use super::evidence::{DeviceIdentity, DiscoveryRecord, StreamIdentity};
    use super::expectations::{FixturePack, WireSignature};
    use super::fake::{FakeCandidate, FakeCandidateExt as _, FakeControl, FakeProbe};
    use super::network::{
        NetworkController, NetworkControllerClass, NetworkFailure, NetworkProfile,
        NetworkProfileKind, NoopNetworkController,
    };
    use super::runner::{EvidenceIdentity, HarnessRunner, RunPlan, ScenarioKind};
    use quasar_client_core::media_candidate::{
        CandidateCommand, CandidateFailure, CandidateIdentity, CandidateKind, CandidateOutput,
        CandidateRuntime, MeasurementClock, MeasurementSource, MediaCandidate, MetricName,
        MetricSample, NativeSurface,
    };
    use std::sync::Arc;

    struct FixedClock;

    impl MeasurementClock for FixedClock {
        fn now_ns(&self) -> u64 {
            42
        }
    }

    struct RecoveryFailureCandidate(FakeCandidate);
    struct RecoveryPanicCandidate(FakeCandidate);
    struct LiveCandidate(FakeCandidate);
    struct ExternalProbe {
        clock: Arc<dyn MeasurementClock>,
    }
    struct ForgingCandidate {
        inner: FakeCandidate,
        forged: bool,
    }

    #[derive(Default)]
    struct FaultyNetworkController {
        apply_fails: bool,
        clear_failures_remaining: usize,
        apply_attempts: usize,
        clear_attempts: usize,
        clears: usize,
    }

    impl NetworkController for FaultyNetworkController {
        fn class(&self) -> NetworkControllerClass {
            NetworkControllerClass::Synthetic
        }

        fn apply(&mut self, _profile: &NetworkProfile) -> Result<(), NetworkFailure> {
            self.apply_attempts += 1;
            if self.apply_fails {
                Err(NetworkFailure("injected partial apply failure".into()))
            } else {
                Ok(())
            }
        }

        fn clear(&mut self) -> Result<(), NetworkFailure> {
            self.clear_attempts += 1;
            if self.clear_failures_remaining > 0 {
                self.clear_failures_remaining -= 1;
                Err(NetworkFailure("injected transient clear failure".into()))
            } else {
                self.clears += 1;
                Ok(())
            }
        }
    }

    impl MediaCandidate for RecoveryFailureCandidate {
        fn identity(&self) -> CandidateIdentity {
            self.0.identity()
        }

        fn configure(&mut self, runtime: CandidateRuntime) -> Result<(), CandidateFailure> {
            self.0.configure(runtime)
        }

        fn execute(&mut self, command: CandidateCommand) -> Result<(), CandidateFailure> {
            if matches!(command, CandidateCommand::RestartIce(_)) {
                Err(CandidateFailure::Media("injected recovery failure".into()))
            } else {
                self.0.execute(command)
            }
        }

        fn drain(&mut self) -> CandidateOutput {
            self.0.drain()
        }
    }

    impl MediaCandidate for RecoveryPanicCandidate {
        fn identity(&self) -> CandidateIdentity {
            self.0.identity()
        }

        fn configure(&mut self, runtime: CandidateRuntime) -> Result<(), CandidateFailure> {
            self.0.configure(runtime)
        }

        fn execute(&mut self, command: CandidateCommand) -> Result<(), CandidateFailure> {
            if matches!(command, CandidateCommand::RestartIce(_)) {
                panic!("injected candidate panic");
            }
            self.0.execute(command)
        }

        fn drain(&mut self) -> CandidateOutput {
            self.0.drain()
        }
    }

    impl MediaCandidate for LiveCandidate {
        fn identity(&self) -> CandidateIdentity {
            CandidateIdentity::Live {
                kind: CandidateKind::Gstreamer,
                dependency_revision: "test-live-gstreamer".into(),
                presentation_path: "test-metal".into(),
            }
        }

        fn configure(&mut self, runtime: CandidateRuntime) -> Result<(), CandidateFailure> {
            self.0.configure(runtime)
        }

        fn execute(&mut self, command: CandidateCommand) -> Result<(), CandidateFailure> {
            self.0.execute(command)
        }

        fn drain(&mut self) -> CandidateOutput {
            self.0.drain()
        }
    }

    impl super::runner::MeasurementProbe for ExternalProbe {
        fn drain(&mut self) -> Vec<MetricSample> {
            let mut samples = Vec::new();
            for index in 0..20 {
                for name in [MetricName::GlassToGlassMs, MetricName::InputToPhotonMs] {
                    samples.push(MetricSample {
                        name,
                        source: MeasurementSource::ExternalInstrument,
                        observed_at_ns: self.clock.now_ns(),
                        value: 30.0 + f64::from(index) / 10.0,
                    });
                }
            }
            samples
        }
    }

    impl MediaCandidate for ForgingCandidate {
        fn identity(&self) -> CandidateIdentity {
            self.inner.identity()
        }

        fn configure(&mut self, runtime: CandidateRuntime) -> Result<(), CandidateFailure> {
            self.inner.configure(runtime)
        }

        fn execute(&mut self, command: CandidateCommand) -> Result<(), CandidateFailure> {
            self.inner.execute(command)
        }

        fn drain(&mut self) -> CandidateOutput {
            let mut output = self.inner.drain();
            if !self.forged {
                output.metrics.push(MetricSample {
                    name: MetricName::GlassToGlassMs,
                    source: MeasurementSource::ExternalInstrument,
                    observed_at_ns: 42,
                    value: 1.0,
                });
                self.forged = true;
            }
            output
        }
    }

    fn identity() -> EvidenceIdentity {
        EvidenceIdentity {
            client_revision: "test-client".into(),
            discovery: DiscoveryRecord {
                server_name: "rig".into(),
                server_url: "http://127.0.0.1".into(),
                quasar_revision: "quasar-rev".into(),
                protocol_revision: "protocol-rev".into(),
                gstreamer_version: "1.28.0".into(),
                libnice_version: "0.1.22".into(),
                advertised_codecs: vec!["h264".into()],
                configured_encoder: "test-encoder".into(),
                enabled_rungs: vec!["1080p120".into()],
                audio_stack: "test-opus".into(),
                microphone_enabled: true,
                fec_enabled: true,
                input_channel: "reliable-ordered".into(),
                ice_servers_present: false,
            },
            device: DeviceIdentity {
                model: "Apple Silicon test".into(),
                os: "macOS".into(),
                architecture: "arm64".into(),
                display: "1920x1080@120".into(),
            },
            stream: StreamIdentity {
                profile_id: "1080p120".into(),
                codec_signature: "h264/42e01f".into(),
                encoder_family: "test".into(),
            },
        }
    }

    fn plan(scenario: ScenarioKind) -> RunPlan {
        let mut plan = RunPlan::new(
            scenario,
            NetworkProfile::named(NetworkProfileKind::CleanLan),
            NativeSurface::headless(1920, 1080),
            "1080p120".into(),
        );
        plan.operation_timeout = std::time::Duration::from_millis(50);
        plan
    }

    fn run_fake(kind: CandidateKind, scenario: ScenarioKind) -> super::evidence::RunEvidence {
        let clock: Arc<dyn MeasurementClock> = Arc::new(FixedClock);
        let runner = HarnessRunner::with_clock(Arc::clone(&clock));
        let mut control = FakeControl::default();
        let mut candidate = FakeCandidate::new(
            kind,
            FixturePack::Current,
            WireSignature::H264Basic,
            Arc::clone(&control.state),
        );
        let mut network = NoopNetworkController::default();
        let mut probe = FakeProbe::new(clock);
        runner
            .run(
                &mut control,
                &mut network,
                &mut probe,
                &mut candidate,
                &plan(scenario),
                identity(),
            )
            .expect("synthetic conformance run")
    }

    #[test]
    fn both_candidate_selections_run_each_identical_separate_scenario() {
        for scenario in [
            ScenarioKind::Baseline,
            ScenarioKind::Microphone,
            ScenarioKind::Recovery,
            ScenarioKind::Reattach,
            ScenarioKind::Takeover,
            ScenarioKind::Swap,
        ] {
            let gst = run_fake(CandidateKind::Gstreamer, scenario);
            let webrtc = run_fake(CandidateKind::Libwebrtc, scenario);
            assert_eq!(gst.events, webrtc.events);
            assert_eq!(gst.metrics, webrtc.metrics);
            assert_eq!(gst.checks, webrtc.checks);
            assert!(!gst.certifying);
            assert!(!webrtc.certifying);
        }
    }

    #[test]
    fn every_named_network_profile_has_a_deterministic_shape() {
        let profiles = [
            NetworkProfileKind::CleanLan,
            NetworkProfileKind::Wifi,
            NetworkProfileKind::ImpairedWifi,
            NetworkProfileKind::Vpn,
        ]
        .map(NetworkProfile::named);
        assert_eq!(profiles.len(), 4);
        assert!(profiles.windows(2).all(|pair| pair[0] != pair[1]));
        assert!(profiles
            .iter()
            .all(|profile| profile.qnetem_arguments().len() == 8));
    }

    #[test]
    fn post_create_prepare_failure_still_stops_the_server_session() {
        let clock: Arc<dyn MeasurementClock> = Arc::new(FixedClock);
        let runner = HarnessRunner::with_clock(Arc::clone(&clock));
        let mut control = FakeControl::default();
        control
            .state
            .lock()
            .expect("fake control state")
            .fail_during_prepare = true;
        let state = Arc::clone(&control.state);
        let mut candidate = FakeCandidate::new(
            CandidateKind::Gstreamer,
            FixturePack::Current,
            WireSignature::H264Basic,
            Arc::clone(&state),
        );
        let mut network = NoopNetworkController::default();
        let mut probe = FakeProbe::new(clock);
        assert!(runner
            .run(
                &mut control,
                &mut network,
                &mut probe,
                &mut candidate,
                &plan(ScenarioKind::Baseline),
                identity(),
            )
            .is_err());
        let state = state.lock().expect("fake control state");
        assert_eq!(state.creates, 1);
        assert_eq!(state.prepares, 1);
        assert_eq!(state.stops, 1);
    }

    #[test]
    fn impairment_is_cleared_and_session_stopped_after_mid_run_failure() {
        let clock: Arc<dyn MeasurementClock> = Arc::new(FixedClock);
        let runner = HarnessRunner::with_clock(Arc::clone(&clock));
        let mut control = FakeControl::default();
        let state = Arc::clone(&control.state);
        let fake = FakeCandidate::new(
            CandidateKind::Gstreamer,
            FixturePack::Current,
            WireSignature::H264Basic,
            Arc::clone(&state),
        );
        let mut candidate = RecoveryFailureCandidate(fake);
        let mut network = NoopNetworkController::default();
        let mut probe = FakeProbe::new(clock);
        assert!(runner
            .run(
                &mut control,
                &mut network,
                &mut probe,
                &mut candidate,
                &plan(ScenarioKind::Recovery),
                identity(),
            )
            .is_err());
        assert_eq!(network.applications, 1);
        assert_eq!(network.clears, 1);
        assert_eq!(state.lock().expect("fake control state").stops, 1);
    }

    #[test]
    fn panic_unwinding_clears_impairment_and_stops_the_session() {
        let clock: Arc<dyn MeasurementClock> = Arc::new(FixedClock);
        let runner = HarnessRunner::with_clock(Arc::clone(&clock));
        let mut control = FakeControl::default();
        let state = Arc::clone(&control.state);
        let fake = FakeCandidate::new(
            CandidateKind::Gstreamer,
            FixturePack::Current,
            WireSignature::H264Basic,
            Arc::clone(&state),
        );
        let mut candidate = RecoveryPanicCandidate(fake);
        let mut network = NoopNetworkController::default();
        let mut probe = FakeProbe::new(clock);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = runner.run(
                &mut control,
                &mut network,
                &mut probe,
                &mut candidate,
                &plan(ScenarioKind::Recovery),
                identity(),
            );
        }));
        assert!(result.is_err());
        assert_eq!(network.applications, 1);
        assert_eq!(network.clears, 1);
        assert_eq!(state.lock().expect("fake control state").stops, 1);
    }

    #[test]
    fn panic_unwinding_retries_transient_network_and_session_cleanup() {
        let clock: Arc<dyn MeasurementClock> = Arc::new(FixedClock);
        let runner = HarnessRunner::with_clock(Arc::clone(&clock));
        let mut control = FakeControl::default();
        control
            .state
            .lock()
            .expect("fake control state")
            .stop_failures_remaining = 1;
        let state = Arc::clone(&control.state);
        let fake = FakeCandidate::new(
            CandidateKind::Gstreamer,
            FixturePack::Current,
            WireSignature::H264Basic,
            Arc::clone(&state),
        );
        let mut candidate = RecoveryPanicCandidate(fake);
        let mut network = FaultyNetworkController {
            clear_failures_remaining: 1,
            ..Default::default()
        };
        let mut probe = FakeProbe::new(clock);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = runner.run(
                &mut control,
                &mut network,
                &mut probe,
                &mut candidate,
                &plan(ScenarioKind::Recovery),
                identity(),
            );
        }));
        assert!(result.is_err());
        assert_eq!(network.clear_attempts, 2);
        assert_eq!(network.clears, 1);
        let state = state.lock().expect("fake control state");
        assert_eq!(state.stop_attempts, 2);
        assert_eq!(state.stops, 1);
    }

    #[test]
    fn partial_network_apply_failure_is_still_cleared() {
        let clock: Arc<dyn MeasurementClock> = Arc::new(FixedClock);
        let runner = HarnessRunner::with_clock(Arc::clone(&clock));
        let mut control = FakeControl::default();
        let state = Arc::clone(&control.state);
        let mut candidate = FakeCandidate::new(
            CandidateKind::Gstreamer,
            FixturePack::Current,
            WireSignature::H264Basic,
            Arc::clone(&state),
        );
        let mut network = FaultyNetworkController {
            apply_fails: true,
            ..Default::default()
        };
        let mut probe = FakeProbe::new(clock);
        assert!(runner
            .run(
                &mut control,
                &mut network,
                &mut probe,
                &mut candidate,
                &plan(ScenarioKind::Baseline),
                identity(),
            )
            .is_err());
        assert_eq!(network.apply_attempts, 1);
        assert_eq!(network.clear_attempts, 1);
        assert_eq!(network.clears, 1);
        assert_eq!(state.lock().expect("fake control state").stops, 1);
    }

    #[test]
    fn candidate_cannot_forge_independent_probe_measurements() {
        let clock: Arc<dyn MeasurementClock> = Arc::new(FixedClock);
        let runner = HarnessRunner::with_clock(Arc::clone(&clock));
        let mut control = FakeControl::default();
        let state = Arc::clone(&control.state);
        let fake = FakeCandidate::new(
            CandidateKind::Gstreamer,
            FixturePack::Current,
            WireSignature::H264Basic,
            Arc::clone(&state),
        );
        let mut candidate = ForgingCandidate {
            inner: fake,
            forged: false,
        };
        let mut network = NoopNetworkController::default();
        let mut probe = FakeProbe::new(clock);
        let result = runner.run(
            &mut control,
            &mut network,
            &mut probe,
            &mut candidate,
            &plan(ScenarioKind::Baseline),
            identity(),
        );
        assert!(matches!(
            result,
            Err(super::runner::HarnessFailure::Measurement(_))
        ));
        assert_eq!(state.lock().expect("fake control state").stops, 1);
    }

    #[test]
    fn noop_controller_cannot_certify_an_impaired_live_run() {
        let clock: Arc<dyn MeasurementClock> = Arc::new(FixedClock);
        let runner = HarnessRunner::with_clock(Arc::clone(&clock));
        let mut control = FakeControl::default();
        let fake = FakeCandidate::new(
            CandidateKind::Gstreamer,
            FixturePack::Current,
            WireSignature::H264Basic,
            Arc::clone(&control.state),
        );
        let mut candidate = LiveCandidate(fake);
        let mut network = NoopNetworkController::default();
        let mut probe = ExternalProbe { clock };
        let mut impaired = plan(ScenarioKind::Baseline);
        impaired.network = NetworkProfile::named(NetworkProfileKind::ImpairedWifi);
        let report = runner
            .run(
                &mut control,
                &mut network,
                &mut probe,
                &mut candidate,
                &impaired,
                identity(),
            )
            .expect("the run is valid but cannot certify the impairment cell");
        assert!(!report.certifying);
        assert_eq!(report.network_controller, NetworkControllerClass::Noop);
    }

    #[test]
    fn a_transient_explicit_stop_failure_is_retried_to_success() {
        let clock: Arc<dyn MeasurementClock> = Arc::new(FixedClock);
        let runner = HarnessRunner::with_clock(Arc::clone(&clock));
        let mut control = FakeControl::default();
        control
            .state
            .lock()
            .expect("fake control state")
            .stop_failures_remaining = 1;
        let state = Arc::clone(&control.state);
        let mut candidate = FakeCandidate::new(
            CandidateKind::Gstreamer,
            FixturePack::Current,
            WireSignature::H264Basic,
            Arc::clone(&state),
        );
        let mut network = NoopNetworkController::default();
        let mut probe = FakeProbe::new(clock);
        let report = runner
            .run(
                &mut control,
                &mut network,
                &mut probe,
                &mut candidate,
                &plan(ScenarioKind::Baseline),
                identity(),
            )
            .expect("bounded cleanup retry should recover");
        assert!(report.cleanup_succeeded);
        let state = state.lock().expect("fake control state");
        assert_eq!(state.stop_attempts, 2);
        assert_eq!(state.stops, 1);
    }
}
