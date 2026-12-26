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
//! It also counts peer-pipeline builds and can swap the microphone capture source for
//! `audiotestsrc`, so the microphone branch always builds without opening a capture device.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Condvar;

/// How long a held callback waits for the offer that supersedes it before letting go. Only reached
/// when a test names an epoch that is never superseded, and then the test fails on its answers.
const HOLD_LIMIT: Duration = Duration::from_secs(10);

type OfferQueue = Arc<Mutex<Option<(String, u64)>>>;

/// One peer the engine built, without keeping any of it alive.
#[derive(Clone)]
pub(crate) struct BuiltPeer {
    pub(crate) peer: PeerConnectionId,
    pub(crate) pipeline: glib::WeakRef<gst::Pipeline>,
    pub(crate) webrtc: glib::WeakRef<gst::Element>,
    /// The ICE agent, which has the sockets. Of a probe for whole sessions.
    pub(crate) ice: glib::WeakRef<gst::Object>,
}

/// The engine's pad-added callbacks while they have their pipeline, seen from outside: from the first
/// element that one adds to it until the callback is over. And where the pipelines were disposed of.
#[derive(Default)]
struct PadCallbacks {
    begun: Option<Instant>,
    running: Vec<(PeerConnectionId, std::thread::ThreadId)>,
    over: Vec<(PeerConnectionId, std::thread::ThreadId)>,
    /// Keep the callback of this peer until so long after the session's end.
    hold: Option<(PeerConnectionId, Duration)>,
    ended: Option<Instant>,
    /// How many callbacks lasted longer than the session.
    late: usize,
    disposed_on: Vec<(PeerConnectionId, std::thread::ThreadId)>,
}

thread_local! {
    static OF_THIS_THREAD: std::cell::RefCell<Option<Arc<EngineProbe>>> =
        const { std::cell::RefCell::new(None) };
}

/// The probe that a session started on this thread runs with ([`EngineProbe::watch_this_thread`]).
pub(super) fn of_this_thread() -> Option<Arc<EngineProbe>> {
    OF_THIS_THREAD.with_borrow(Clone::clone)
}

/// Let `webrtc` gather on 127.0.0.1 alone, and return its ICE agent. Before it leaves `Null`.
pub(super) fn keep_to_loopback(webrtc: &gst::Element) -> glib::WeakRef<gst::Object> {
    let ice = webrtc.property::<gst::Object>("ice-agent");
    assert!(ice.emit_by_name::<bool>("add-local-ip-address", &[&"127.0.0.1"]));
    // webrtcbin's own reference is a floating one, and the binding takes that over: then the agent
    // would go with this one.
    let agent = ice.downgrade();
    if ice.ref_count() == 1 {
        std::mem::forget(ice);
    }
    agent
}

#[derive(Default)]
struct ProbeState {
    hold: BTreeSet<(PeerConnectionId, u64)>,
    held: Vec<(PeerConnectionId, u64)>,
    admitted: BTreeMap<PeerConnectionId, Vec<u64>>,
    written: Vec<(PeerConnectionId, u64)>,
    builds: BTreeMap<PeerConnectionId, u32>,
    exchanges: BTreeMap<PeerConnectionId, (Arc<AtomicBool>, OfferQueue)>,
    on_driver_close: Option<Box<dyn FnOnce() + Send>>,
    peers: Vec<BuiltPeer>,
    pads: PadCallbacks,
}

pub(crate) struct EngineProbe {
    state: Mutex<ProbeState>,
    changed: Condvar,
    /// Build the microphone branch on `audiotestsrc` instead of the platform capture source.
    pub(crate) fake_microphone: bool,
    /// Make the microphone source fail like a machine with no capture device.
    pub(crate) no_microphone_device: bool,
    /// Every peer gathers on 127.0.0.1 alone.
    loopback: bool,
}

impl EngineProbe {
    pub(crate) fn new(fake_microphone: bool) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(ProbeState::default()),
            changed: Condvar::new(),
            fake_microphone,
            no_microphone_device: false,
            loopback: false,
        })
    }

    /// A probe for whole sessions on loopback, with the test tone for a microphone. Sessions that are
    /// started on this thread run with it until the thread ends.
    pub(crate) fn watch_this_thread() -> Arc<Self> {
        let probe = Arc::new(Self {
            state: Mutex::new(ProbeState::default()),
            changed: Condvar::new(),
            fake_microphone: true,
            no_microphone_device: false,
            loopback: true,
        });
        OF_THIS_THREAD.set(Some(probe.clone()));
        probe
    }

    /// A probe whose microphone source always fails, as with no capture device.
    pub(crate) fn without_microphone_device() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(ProbeState::default()),
            changed: Condvar::new(),
            fake_microphone: false,
            no_microphone_device: true,
            loopback: false,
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

    /// Run `action` when the engine's read of a frame leaves the driver's close queued, before
    /// the engine's next turn: a command it sends is then ahead of that close.
    pub(crate) fn on_driver_close(&self, action: impl FnOnce() + Send + 'static) {
        self.state().on_driver_close = Some(Box::new(action));
    }

    /// Let the pad-added callback of `peer` last until `after` the session's end.
    pub(crate) fn hold_pad_added(&self, peer: PeerConnectionId, after: Duration) {
        self.state().pads.hold = Some((peer, after));
    }

    /// The test ends the session now. How many pad-added callbacks are running.
    pub(crate) fn ends_now(&self) -> usize {
        let mut state = self.state();
        state.pads.ended = Some(Instant::now());
        self.changed.notify_all();
        state.pads.running.len()
    }

    /// When the first pad-added callback began, and how many are running.
    pub(crate) fn pads_begun(&self) -> (Option<Instant>, usize) {
        let state = self.state();
        (state.pads.begun, state.pads.running.len())
    }

    /// Whether the pad-added callback of `peer` is running.
    pub(crate) fn pad_added_runs(&self, peer: PeerConnectionId) -> bool {
        let running = &self.state().pads.running;
        running.iter().any(|(running, _)| *running == peer)
    }

    /// How many pad-added callbacks lasted longer than their session, and how many pipelines were
    /// disposed of on the thread of one, out of how many.
    pub(crate) fn pads_after_the_end(&self) -> (usize, usize, usize) {
        let pads = &self.state().pads;
        let by_callback = |disposed: &&(PeerConnectionId, std::thread::ThreadId)| {
            let mut all = pads.over.iter().chain(&pads.running);
            all.any(|callback| callback.1 == disposed.1)
        };
        let by_callbacks = pads.disposed_on.iter().filter(by_callback).count();
        (pads.late, by_callbacks, pads.disposed_on.len())
    }

    /// Watch the engine's pad-added callback of `pc`. It was connected before this, so the one here runs
    /// when it is over.
    fn watch_pad_added(
        self: &Arc<Self>,
        pc: PeerConnectionId,
        pipeline: &gst::Pipeline,
        webrtc: &gst::Element,
    ) {
        let probe = Arc::downgrade(self);
        pipeline.connect_element_added(move |_, element| {
            if let Some(probe) = probe.upgrade() {
                if element.name().ends_with("-depayloader") {
                    probe.pad_added_begins(pc);
                }
            }
        });
        let probe = Arc::downgrade(self);
        webrtc.connect_pad_added(move |_, _| {
            if let Some(probe) = probe.upgrade() {
                let here = (pc, std::thread::current().id());
                let pads = &mut probe.state().pads;
                let running = pads.running.len();
                pads.running.retain(|callback| *callback != here);
                if pads.running.len() < running {
                    pads.over.push(here);
                    pads.late += usize::from(pads.ended.is_some());
                }
            }
        });
        let probe = Arc::downgrade(self);
        pipeline.add_weak_ref_notify(move || {
            if let Some(probe) = probe.upgrade() {
                let here = (pc, std::thread::current().id());
                probe.state().pads.disposed_on.push(here);
            }
        });
    }

    fn pad_added_begins(&self, pc: PeerConnectionId) {
        let mut state = self.state();
        state.pads.begun.get_or_insert_with(Instant::now);
        state.pads.running.push((pc, std::thread::current().id()));
        let limit = Instant::now() + HOLD_LIMIT;
        while let Some((_, after)) = state.pads.hold.filter(|(held, _)| *held == pc) {
            let until = state.pads.ended.map_or(limit, |ended| ended + after);
            let Some(left) = until.min(limit).checked_duration_since(Instant::now()) else {
                break;
            };
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }

    // Engine side.

    pub(super) fn driver_close_queued(&self) {
        let action = self.state().on_driver_close.take();
        if let Some(action) = action {
            action();
        }
    }

    pub(super) fn pipeline_built(
        self: &Arc<Self>,
        pc: PeerConnectionId,
        in_flight: Arc<AtomicBool>,
        queued: OfferQueue,
        pipeline: &gst::Pipeline,
        webrtc: &gst::Element,
    ) {
        let mut ice = glib::WeakRef::new();
        if self.loopback {
            ice = keep_to_loopback(webrtc);
            self.watch_pad_added(pc, pipeline, webrtc);
        }
        let mut state = self.state();
        state.peers.push(BuiltPeer {
            peer: pc,
            pipeline: pipeline.downgrade(),
            webrtc: webrtc.downgrade(),
            ice,
        });
        *state.builds.entry(pc).or_default() += 1;
        state.exchanges.insert(pc, (in_flight, queued));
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

    /// Every peer the engine built, in order.
    pub(crate) fn peers(&self) -> Vec<BuiltPeer> {
        self.state().peers.clone()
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
