use crate::evidence::EffectiveEncoder;
use crate::expectations::{baseline_sdp, FixturePack, WireSignature};
use crate::runner::{HarnessFailure, MeasurementProbe, ScenarioControl};
use quasar_client_core::media_candidate::{
    CandidateIdentity, CandidateKind, MeasurementSource, MetricName, MetricSample, PeerConnection,
    SdpRole,
};
use quasar_client_core::media_fake::{FakeEngine, FakeEngineConfig, FakeFrames, FakeSdp};
use quasar_client_core::player::{
    IceServerConfig, MediaSession, PlayerCodec, SignalingCoordinates, StreamDescription,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

/// The harness's media candidate: core's one fake engine (`quasar_client_core::media_fake`),
/// configured by [`FakeCandidateExt::new`] with a fixture pack's SDP signatures, no delays, one
/// burst of baseline metrics, and a `4410` close once the fake control plane is asked for a
/// takeover.
pub type FakeCandidate = FakeEngine;

/// Builds the harness's [`FakeCandidate`] (`FakeCandidate::new(..)`, with this trait in scope).
pub trait FakeCandidateExt {
    fn new(
        simulated_kind: CandidateKind,
        fixture_pack: FixturePack,
        wire_signature: WireSignature,
        control_state: Arc<Mutex<FakeControlState>>,
    ) -> Self;
}

impl FakeCandidateExt for FakeEngine {
    fn new(
        simulated_kind: CandidateKind,
        fixture_pack: FixturePack,
        wire_signature: WireSignature,
        control_state: Arc<Mutex<FakeControlState>>,
    ) -> FakeEngine {
        FakeEngine::with_config(FakeEngineConfig {
            identity: CandidateIdentity::Synthetic {
                simulated_kind,
                dependency_revision: "deterministic-fake-2".into(),
                presentation_path: "headless-contract-surface".into(),
            },
            sdp: Box::new(move |microphone| fixture_sdp(fixture_pack, wire_signature, microphone)),
            step_delay: Duration::ZERO,
            frames: FakeFrames::Burst,
            close_when: Some(Box::new(move || {
                control_state
                    .lock()
                    .expect("fake control state")
                    .takeover_requested
            })),
        })
    }
}

/// The SDP an attach reports: the fixture pack's baseline, plus an audio `ClientAnswer`.
///
/// `baseline_sdp` never contains an audio `ClientAnswer`: it exists to feed exact
/// wire-conformance checks (`HarnessRunner::validate_sdp`), and no fixture pack has ever recorded
/// one. The real candidate answers the audio offer unconditionally (`core/src/media_gstreamer`'s
/// answer path is generic over `peer`, not video-only), so a fake missing the event entirely would
/// under-model what a real attach does. Synthesized from the audio offer's own signature: it
/// stands in for "an answer was sent", not for its exact bytes, which no consumer checks.
fn fixture_sdp(
    fixture_pack: FixturePack,
    wire_signature: WireSignature,
    microphone: bool,
) -> Result<Vec<FakeSdp>, String> {
    let expected_sdp = baseline_sdp(fixture_pack, wire_signature, microphone)?;
    let audio_offer_signature = expected_sdp
        .iter()
        .find(|expected| {
            expected.peer == PeerConnection::Audio && expected.role == SdpRole::HostOffer
        })
        .map(|expected| expected.signature.clone());
    let mut out: Vec<FakeSdp> = expected_sdp
        .into_iter()
        .map(|expected| FakeSdp {
            peer: expected.peer,
            role: expected.role,
            signature: expected.signature,
        })
        .collect();
    if let Some(signature) = audio_offer_signature {
        out.push(FakeSdp {
            peer: PeerConnection::Audio,
            role: SdpRole::ClientAnswer,
            signature,
        });
    }
    Ok(out)
}

#[derive(Debug, Default)]
pub struct FakeControlState {
    pub creates: usize,
    pub prepares: usize,
    pub stops: usize,
    pub stop_attempts: usize,
    pub stop_failures_remaining: usize,
    pub fail_during_prepare: bool,
    pub takeover_requested: bool,
    pub microphone: bool,
}

pub struct FakeControl {
    pub state: Arc<Mutex<FakeControlState>>,
}

impl Default for FakeControl {
    fn default() -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeControlState::default())),
        }
    }
}

impl ScenarioControl for FakeControl {
    fn create_session(
        &mut self,
        _profile_id: &str,
        microphone: bool,
    ) -> Result<Uuid, HarnessFailure> {
        let mut state = self.state.lock().expect("fake control mutex");
        state.creates += 1;
        state.microphone = microphone;
        Ok(Uuid::from_u128(1))
    }

    fn prepare_session(&mut self, _session_id: Uuid) -> Result<MediaSession, HarnessFailure> {
        let mut state = self.state.lock().expect("fake control mutex");
        state.prepares += 1;
        if state.fail_during_prepare {
            return Err(HarnessFailure::Control(
                "injected post-create signaling failure".into(),
            ));
        }
        let microphone = state.microphone;
        drop(state);
        Ok(fake_session(microphone))
    }

    fn effective_encoder(&mut self, _session_id: Uuid) -> Result<EffectiveEncoder, HarnessFailure> {
        Ok(EffectiveEncoder {
            family: "synthetic".into(),
            factory: "fake-encoder".into(),
            plugin_revision: "fixture".into(),
        })
    }

    fn mint_reattach(&mut self, _session_id: Uuid) -> Result<SignalingCoordinates, HarnessFailure> {
        Ok(fake_signaling("replacement-token"))
    }

    fn request_takeover(&mut self, _session_id: Uuid) -> Result<(), HarnessFailure> {
        self.state
            .lock()
            .expect("fake control mutex")
            .takeover_requested = true;
        Ok(())
    }

    fn swap_source(
        &mut self,
        _session_id: Uuid,
    ) -> Result<(Uuid, StreamDescription), HarnessFailure> {
        Ok((Uuid::from_u128(3), fake_stream(false)))
    }

    fn stop(&mut self, _session_id: Uuid) -> Result<(), HarnessFailure> {
        let mut state = self.state.lock().expect("fake control mutex");
        state.stop_attempts += 1;
        if state.stop_failures_remaining > 0 {
            state.stop_failures_remaining -= 1;
            return Err(HarnessFailure::Control("injected stop failure".into()));
        }
        state.stops += 1;
        Ok(())
    }
}

pub struct FakeProbe {
    clock: Arc<dyn quasar_client_core::media_candidate::MeasurementClock>,
}

impl FakeProbe {
    pub fn new(clock: Arc<dyn quasar_client_core::media_candidate::MeasurementClock>) -> Self {
        Self { clock }
    }
}

impl MeasurementProbe for FakeProbe {
    fn drain(&mut self) -> Vec<MetricSample> {
        let mut samples = Vec::new();
        for index in 0..20 {
            for (name, value) in [
                (MetricName::GlassToGlassMs, 35.0 + f64::from(index) / 10.0),
                (MetricName::InputToPhotonMs, 30.0 + f64::from(index) / 10.0),
            ] {
                samples.push(MetricSample {
                    name,
                    source: MeasurementSource::SyntheticProbe,
                    observed_at_ns: self.clock.now_ns(),
                    value,
                });
            }
        }
        samples
    }
}

pub fn fake_session(microphone: bool) -> MediaSession {
    MediaSession {
        session_id: Uuid::from_u128(1),
        signaling: fake_signaling("initial-token"),
        stream: fake_stream(microphone),
        reattach: false,
        webtransport: None,
        advertised_codecs: Default::default(),
        udp_relays_only: false,
    }
}

fn fake_signaling(token: &str) -> SignalingCoordinates {
    SignalingCoordinates {
        url: "wss://quasar.invalid/signal".into(),
        token: token.into(),
        ice_servers: vec![IceServerConfig {
            urls: vec!["stun:quasar.invalid".into()],
            username: None,
            credential: None,
        }],
    }
}

fn fake_stream(microphone: bool) -> StreamDescription {
    StreamDescription {
        width: 1920,
        height: 1080,
        fps: 120,
        bitrate_kbps: 30_000,
        codec: Some(PlayerCodec::H264),
        microphone_granted: microphone,
        rungs: Vec::new(),
        external_resize_supported: None,
        external_width: None,
        external_height: None,
        external_owner: None,
        render_width: None,
        render_height: None,
        ui_scale: None,
        playout0_ms: None,
    }
}
