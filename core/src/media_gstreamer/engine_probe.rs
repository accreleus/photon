//! Test-only probe into the engine's offer/answer exchange (P06-012).
//!
//! A real `webrtcbin` decides when its promises resolve, so a test that sends two offers
//! back-to-back cannot otherwise say whether the second arrived before the first was answered.
//! The probe gives the repeated-offer tests three things, none of which changes what the engine
//! does when no probe is attached (production never attaches one; this module is `cfg(test)`):
//!
//! * a **gate**: the set-remote-description callback of an epoch the test names waits until a
//!   newer offer on that pc has been admitted, so the supersede path runs every time;
//! * a **record**: which epochs were admitted, which were held, and which answer epochs actually
//!   reached the socket, so a test can map each answer to the offer it answers;
//! * an **idle signal**: whether a pc has an exchange in flight or an offer queued, so settling
//!   waits on the engine rather than on a sleep.
//!
//! It can also drive a peer connection's `connection-state` handler with a state the real
//! handshake would reach (no DTLS peer runs in these tests), and it counts peer-pipeline builds and can swap the microphone capture source for
//! `audiotestsrc`, so the microphone branch always builds without opening a capture device.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Condvar;

/// How long a held callback waits for the offer that supersedes it before letting go. Only reached
/// when a test names an epoch that is never superseded, and then the test fails on its answers.
const HOLD_LIMIT: Duration = Duration::from_secs(10);

type OfferQueue = Arc<Mutex<Option<(String, u64)>>>;

#[derive(Default)]
struct ProbeState {
    hold: BTreeSet<(PeerConnectionId, u64)>,
    held: Vec<(PeerConnectionId, u64)>,
    admitted: BTreeMap<PeerConnectionId, Vec<u64>>,
    written: Vec<(PeerConnectionId, u64)>,
    builds: BTreeMap<PeerConnectionId, u32>,
    exchanges: BTreeMap<PeerConnectionId, (Arc<AtomicBool>, OfferQueue)>,
    connection_state: BTreeMap<PeerConnectionId, pipeline::ConnectionStateHandler>,
}

pub(crate) struct EngineProbe {
    state: Mutex<ProbeState>,
    changed: Condvar,
    /// Build the microphone branch on `audiotestsrc` instead of the platform capture source.
    pub(crate) fake_microphone: bool,
    /// Make the microphone source fail like a machine with no capture device.
    pub(crate) no_microphone_device: bool,
}

impl EngineProbe {
    pub(crate) fn new(fake_microphone: bool) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(ProbeState::default()),
            changed: Condvar::new(),
            fake_microphone,
            no_microphone_device: false,
        })
    }

    /// A probe whose microphone source always fails, as with no capture device.
    pub(crate) fn without_microphone_device() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(ProbeState::default()),
            changed: Condvar::new(),
            fake_microphone: false,
            no_microphone_device: true,
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, ProbeState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Hold the set-remote-description callback of `epoch` on `pc` until a newer offer arrives.
    pub(crate) fn hold_until_superseded(&self, pc: PeerConnectionId, epoch: u64) {
        self.state().hold.insert((pc, epoch));
    }

    // Engine side.

    pub(super) fn pipeline_built(
        &self,
        pc: PeerConnectionId,
        in_flight: Arc<AtomicBool>,
        queued: OfferQueue,
        on_connection_state: pipeline::ConnectionStateHandler,
    ) {
        let mut state = self.state();
        *state.builds.entry(pc).or_default() += 1;
        state.exchanges.insert(pc, (in_flight, queued));
        state.connection_state.insert(pc, on_connection_state);
    }

    pub(super) fn offer_admitted(&self, pc: PeerConnectionId, epoch: u64) {
        self.state().admitted.entry(pc).or_default().push(epoch);
        self.changed.notify_all();
    }

    /// Called first thing in the set-remote-description callback. Blocks a held epoch until a
    /// newer offer on the same pc has been admitted; returns at once for any other.
    pub(super) fn remote_description_applied(&self, pc: PeerConnectionId, epoch: u64) {
        let mut state = self.state();
        if !state.hold.remove(&(pc, epoch)) {
            return;
        }
        state.held.push((pc, epoch));
        let superseded = |state: &ProbeState| {
            state
                .admitted
                .get(&pc)
                .is_some_and(|epochs| epochs.iter().any(|admitted| *admitted > epoch))
        };
        let deadline = Instant::now() + HOLD_LIMIT;
        while !superseded(&state) {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                crate::log_line!(
                    "engine probe: {} epoch {epoch} was never superseded",
                    pc.as_str()
                );
                return;
            };
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }

    pub(super) fn answer_written(&self, pc: PeerConnectionId, epoch: u64) {
        self.state().written.push((pc, epoch));
    }

    // Test side.

    /// Epochs whose callback the gate actually held, in the order it held them.
    pub(crate) fn held(&self) -> Vec<(PeerConnectionId, u64)> {
        self.state().held.clone()
    }

    /// Every epoch admitted on `pc`, in order.
    pub(crate) fn admitted(&self, pc: PeerConnectionId) -> Vec<u64> {
        self.state().admitted.get(&pc).cloned().unwrap_or_default()
    }

    /// The epoch of every answer on `pc` that reached the socket, in order.
    pub(crate) fn answers_written(&self, pc: PeerConnectionId) -> Vec<u64> {
        self.state()
            .written
            .iter()
            .filter(|(written, _)| *written == pc)
            .map(|(_, epoch)| *epoch)
            .collect()
    }

    /// Run the latest `pc` peer pipeline's `connection-state` handler with `state`, as webrtcbin's
    /// notification does. `Connected` stands for ICE and DTLS having established.
    pub(crate) fn connection_state(
        &self,
        pc: PeerConnectionId,
        state: gst_webrtc::WebRTCPeerConnectionState,
    ) {
        let handler = self
            .state()
            .connection_state
            .get(&pc)
            .cloned()
            .unwrap_or_else(|| panic!("no {} peer pipeline was built", pc.as_str()));
        handler(state);
    }

    /// How many times the engine built the peer pipeline for `pc`.
    pub(crate) fn builds(&self, pc: PeerConnectionId) -> u32 {
        self.state().builds.get(&pc).copied().unwrap_or(0)
    }

    /// No exchange in flight on `pc` and no offer waiting behind one.
    pub(crate) fn idle(&self, pc: PeerConnectionId) -> bool {
        let state = self.state();
        let Some((in_flight, queued)) = state.exchanges.get(&pc) else {
            return false;
        };
        !in_flight.load(Ordering::SeqCst) && queued.lock().map(|q| q.is_none()).unwrap_or(false)
    }
}

/// A live test tone in place of the capture device: the branch, its send pad and the `sendonly`
/// transceiver are all real, and nothing opens a microphone or asks macOS for consent.
pub(super) fn fake_microphone_source() -> anyhow::Result<gst::Element> {
    MICROPHONE_SOURCE_BUILDS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    Ok(gst::ElementFactory::make("audiotestsrc")
        .name("microphone-source")
        .property("is-live", true)
        .build()?)
}

/// Serialises the tests that count microphone source builds, which are process-global.
pub(super) static MICROPHONE_SOURCE_LOCK: Mutex<()> = Mutex::new(());

/// How many times a probe microphone source has been asked for, by either source here.
pub(super) static MICROPHONE_SOURCE_BUILDS: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);

/// A capture source that cannot be built: what `build_microphone_source` does with no device.
pub(super) fn no_device_microphone_source() -> anyhow::Result<gst::Element> {
    MICROPHONE_SOURCE_BUILDS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    Err(anyhow::anyhow!("no capture device"))
}
