//! The threads around a session's decoder: the pipeline's streaming thread hands units over, one
//! thread of its own calls the codec, and the engine's tick and its teardown look after that thread.
//! The rules are [`decode_loop`](super::decode_loop)'s. The codec is a [`Codec`] and the rest of the
//! engine a [`Host`], so a test drives these very threads with a codec of its own.
//!
//! **Only the codec thread calls the codec, and never with a lock held.** A codec that hangs then has
//! that thread and nothing else: units are dropped, the tick says that it hangs, the teardown ends in
//! time, and the next session is refused or gets a codec on a surface of its own.
//!
//! **One wait for everything.** The codec tells by callbacks that an input buffer is free or a frame is
//! out ([`Event`]), so the thread sleeps until a unit, an event or the end wakes it. The other way, to
//! wait inside the codec for an output, can be interrupted by nothing: it would have to be cut into
//! waits of a millisecond or two for the whole session, and each unit would lose that time.
//!
//! **What must not be done under the lock** ([`Decoder::side`]): call the codec, write to the log, tell
//! the engine anything. The list of codecs left behind is taken after it and nothing after that; every
//! other lock here is taken alone.
//!
//! **The surface that goes.** Android's main thread is in `surfaceDestroyed` then, and waits there for
//! the lease to be dropped, for `LET_GO` at most (500 ms, `shells/photon/src/platform/android/video.rs`).
//! The target tells the codec thread at once that the surface is gone ([`AndroidSurfaceTarget::watch`]),
//! so that time is for the codec to stop, whose length is the decoder's. If it takes longer, the main thread goes on with a
//! warning in the log. The lease still holds a reference on the window, so the codec draws into valid
//! memory and only its frames are lost. The next surface is not taken before the lease is dropped, and
//! after `CLOSE_LIMIT` (2 s) the session ends as `CodecStuck`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, MutexGuard, PoisonError};

use super::access_unit::{AccessUnit, PtsLedger, Stamp, StreamFormat};
use super::decode_loop::{
    Action, DecodeLoop, Dropped, Facts, Fed, HeldUnit, LeftBehind, Outcome, Output, Phase, Queued,
    Refusal, Show, SurfaceId, Unit,
};
use crate::media_candidate::{AndroidSurfaceTarget, Lease, SurfaceWatcher};
use crate::sync::Mutex;
use crate::timing::{Duration, Instant};

/// The longest the codec thread sleeps. The limits of the rules are seconds long, and a signal that was
/// lost costs no more than this.
pub(crate) const LOOK_EVERY: Duration = Duration::from_secs(1);

/// The shortest, when something is due.
const LOOK_SOON: Duration = Duration::from_millis(20);

/// A codec that owes frames and has told nothing for this long is asked whether it still works.
pub(crate) const ASK_AFTER: Duration = Duration::from_secs(1);

/// The longest a teardown waits for the codec thread to let go of everything, counted from
/// [`Decoder::begin_stop`]. The engine's own callers wait 2 s for the whole teardown (`TEARDOWN_WAIT`),
/// so a codec that hangs is on the list of those left behind before the next session asks.
pub(crate) const STOP_WAIT: Duration = Duration::from_millis(1_500);

/// Units whose times are remembered until their frame comes out.
const STAMPS: usize = 128;

/// What a codec tells. It may tell it on any thread, from when it is opened until its drop returns.
#[derive(Debug)]
pub(crate) enum Event {
    /// This input buffer is free.
    Room(usize),
    /// A frame is in this output buffer, from the unit with this timestamp. `bytes`: 0 if it only
    /// carries the end of the stream, which a session never sends.
    Frame {
        index: usize,
        pts_us: i64,
        // The proof of a decoder looks at it, on Android alone.
        #[cfg_attr(not(target_os = "android"), allow(dead_code))]
        bytes: i32,
    },
    /// The frames that follow have another format.
    Format,
    Failed(String),
}

/// Where a codec tells it.
pub(crate) type Tell = Box<dyn Fn(Event) + Send + Sync>;

/// One open codec: Android's, or a test's. Dropping it stops and deletes it. The codec thread makes
/// all calls.
pub(crate) trait Codec {
    /// Fill input buffer `index`. After [`Queued::TooLarge`] the buffer is still free.
    fn queue(&self, index: usize, unit: &[u8], pts_us: i64) -> Result<Queued, String>;
    /// The size of the frames that come out now, once it is known.
    fn picture(&self) -> Option<(u32, u32)>;
    /// Show output buffer `index` at once, which gives it back.
    fn show(&self, index: usize) -> Result<(), String>;
    /// Give output buffer `index` back, not shown.
    fn discard(&self, index: usize) -> Result<(), String>;
    /// Whether it still works. For a codec whose [`Event::Failed`] may be lost.
    fn works(&self) -> bool;
}

/// The rest of the engine. Everything is called with no lock held, and all but
/// [`Host::blame`] and [`Host::fail`] on the codec thread.
pub(crate) trait Host: Send + Sync + 'static {
    type Codec: Codec;

    fn decoder(&self) -> &Decoder;
    /// Open the decoder for `format` onto the lease's window. It is the one that [`Host::blame`] is
    /// about from here on.
    fn open(&self, format: &StreamFormat, lease: &Lease, tell: Tell)
        -> Result<Self::Codec, String>;
    /// The connection is being repaired.
    fn recovering(&self) -> bool;
    fn request_keyframe(&self);
    /// The decoder opened last failed this session.
    fn blame(&self);
    /// End the session with these words. `this_device`: [`Outcome::is_this_device`]. Called once at
    /// most, and after [`Host::blame`].
    fn fail(&self, words: String, this_device: bool);
    /// A frame came out; `stamp` is its unit's.
    fn decoded(&self, stamp: Option<Stamp>, now: Instant);
    /// The frame that came out at `decoded_at` was given to the surface; `size` is the picture's.
    fn shown(&self, decoded_at: Instant, size: Option<(u32, u32)>);
    /// The codec goes.
    fn interrupted(&self);
    /// The units dropped so far.
    fn dropped(&self, dropped: Dropped);
}

/// What the open codec has told and the thread has not handled yet. Bounded by the codec's buffers.
#[derive(Default)]
struct Inbox {
    room: VecDeque<usize>,
    frames: VecDeque<(usize, i64)>,
    format: bool,
    failed: Option<String>,
    heard_at: Option<Instant>,
}

/// What there is to do with the open codec.
enum Work {
    Nothing,
    Feed {
        index: usize,
        unit: HeldUnit,
    },
    Frame {
        index: usize,
        render: bool,
        stamp: Option<Stamp>,
    },
    Picture,
    Ask,
}

/// Under the one lock: the rules, the units' times, and what the codec told.
struct Side {
    video: DecodeLoop,
    stamps: PtsLedger,
    inbox: Inbox,
    /// The target or its surface changed, maybe since the codec thread looked at it.
    moved: bool,
}

impl Side {
    /// The next thing to do. A frame goes before a unit: it is what the person waits for.
    fn work(&mut self, now: Instant) -> Work {
        let Side {
            video,
            stamps,
            inbox,
            ..
        } = self;
        if std::mem::take(&mut inbox.format) {
            return Work::Picture;
        }
        if let Some((index, pts_us)) = inbox.frames.pop_front() {
            let stamp = stamps.take(pts_us);
            return match video.output(Output::Frame { index, pts_us }, now) {
                Show::Frame { index, render, .. } => Work::Frame {
                    index,
                    render,
                    stamp,
                },
                Show::Nothing | Show::Picture { .. } => Work::Nothing,
            };
        }
        if let Some(unit) = video.take(!inbox.room.is_empty(), now) {
            if let Some(index) = inbox.room.pop_front() {
                return Work::Feed { index, unit };
            }
        }
        let heard_at = *inbox.heard_at.get_or_insert(now);
        if video.owes_frames() && now.saturating_duration_since(heard_at) >= ASK_AFTER {
            inbox.heard_at = Some(now);
            return Work::Ask;
        }
        Work::Nothing
    }

    fn told(&mut self, event: Event) {
        let inbox = &mut self.inbox;
        inbox.heard_at = Some(Instant::now());
        match event {
            Event::Room(index) => inbox.room.push_back(index),
            Event::Frame { index, pts_us, .. } => inbox.frames.push_back((index, pts_us)),
            Event::Format => inbox.format = true,
            // The first says why; what follows is what comes of it.
            Event::Failed(error) => {
                inbox.failed.get_or_insert(error);
            }
        }
    }
}

/// A session's decoder.
pub(crate) struct Decoder {
    side: Mutex<Side>,
    /// A unit is held, the codec told something, the session stops, or the target or its surface is
    /// another.
    wake: Condvar,
    /// The codecs of this process that hang.
    left: &'static Mutex<LeftBehind>,
    /// `None`: nothing to show on (the harness).
    target: Mutex<Option<Arc<AndroidSurfaceTarget>>>,
    /// The session is over.
    stopping: AtomicBool,
    /// When the teardown waits no longer.
    stop_by: Mutex<Option<Instant>>,
    /// The session was told to end.
    failed: AtomicBool,
    /// Frames the codec gave out (`FlowReading::decoded`).
    pub(crate) decoded: Arc<AtomicU64>,
    /// `FlowReading::parked`.
    pub(crate) parked: Arc<AtomicBool>,
}

/// Whether a codec works, by what its output format says. Android's NDK never answers that there is no
/// format: for a codec in error it makes an empty one (`AMediaCodec_getOutputFormat`). One that works
/// has its keys from the configuration on, before a frame came: `ACodec` puts both of these in, and
/// `CCodec` reads the width from it that early. Either will do, so that no decoder is blamed for the
/// other.
pub(crate) fn has_output_format(mime: bool, width: bool) -> bool {
    mime || width
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Decoder {
    /// `Err`: codecs of earlier sessions hang, and this one gets none.
    pub(crate) fn new(
        target: Option<Arc<AndroidSurfaceTarget>>,
        left: &'static Mutex<LeftBehind>,
    ) -> Result<Self, Refusal> {
        // Handles count from 1, so no codec is ever left behind on 0.
        let handle = target.as_ref().map_or(0, |target| target.handle());
        let video = lock(left).start(handle)?;
        Ok(Decoder {
            side: Mutex::new(Side {
                video,
                stamps: PtsLedger::with_capacity(STAMPS),
                inbox: Inbox::default(),
                moved: false,
            }),
            wake: Condvar::new(),
            left,
            target: Mutex::new(target),
            stopping: AtomicBool::new(false),
            stop_by: Mutex::new(None),
            failed: AtomicBool::new(false),
            decoded: Arc::default(),
            parked: Arc::default(),
        })
    }

    fn side(&self) -> MutexGuard<'_, Side> {
        lock(&self.side)
    }

    fn note_phase(&self, side: &Side) {
        // The connection's stall watch leaves this decoder alone meanwhile (`FlowReading::parked`): it
        // has no surface, or its codec is still being opened. The decoder's own loop ends both.
        let parked = matches!(side.video.phase(), Phase::Parked | Phase::Opening);
        self.parked.store(parked, Ordering::Relaxed);
    }

    /// Wake the codec thread. What it is woken for was done with the lock held, or it might look just
    /// before that and sleep through this.
    fn wake(&self, side: MutexGuard<'_, Side>) {
        drop(side);
        self.wake.notify_all();
    }

    /// The codec thread has to look at the target again.
    fn moved(&self) {
        let mut side = self.side();
        side.moved = true;
        self.wake(side);
    }

    /// Show the video on `target` from now on. The codec thread sees it at its next step.
    pub(crate) fn set_target(&self, target: Arc<AndroidSurfaceTarget>) {
        *lock(&self.target) = Some(target);
        self.moved();
    }

    /// A unit from the streaming thread, which hands it over and never waits for the codec.
    pub(crate) fn offer(
        &self,
        data: &[u8],
        read: AccessUnit,
        pts_ns: Option<u64>,
        discont: bool,
    ) -> Fed {
        let mut side = self.side();
        let now = Instant::now();
        let unit = Unit {
            data,
            pts_us: side.stamps.stamp(pts_ns, now),
            read,
            discont,
        };
        let fed = side.video.offer(unit, now);
        self.note_phase(&side);
        if fed == Fed::Held {
            self.wake(side);
        }
        fed
    }

    /// The sender was asked for a keyframe, by whomever.
    pub(crate) fn asked(&self) {
        self.side().video.asked(Instant::now());
    }

    /// The session ends: nothing goes in or on the screen any more, and [`STOP_WAIT`] begins. Waits for
    /// nothing. For whoever tears the pipeline down, before it does anything that may take time.
    pub(crate) fn begin_stop(&self) {
        lock(&self.stop_by).get_or_insert_with(|| Instant::now() + STOP_WAIT);
        let side = self.side();
        self.stopping.store(true, Ordering::SeqCst);
        self.wake(side);
    }

    /// Nobody waits for a frame any more.
    fn is_over(&self) -> bool {
        self.stopping.load(Ordering::SeqCst) || self.side().video.phase() == Phase::Ended
    }
}

/// The engine's tick: whether the codec thread hangs in its codec.
pub(crate) fn watch(host: &impl Host) {
    let decoder = host.decoder();
    let outcome = {
        let mut side = decoder.side();
        side.video.overdue(&mut lock(decoder.left), Instant::now())
    };
    if let Some(outcome) = outcome {
        ended(host, &outcome);
    }
}

/// The session's decoding is over, whoever found out. A decoder that is to blame is marked first, so
/// that a session the person starts at once chooses again.
fn ended(host: &impl Host, outcome: &Outcome) {
    crate::log_line!("photon-mediacodec: {outcome}");
    if outcome.blames_decoder() {
        host.blame();
    }
    if *outcome != Outcome::Stopped {
        fail(host, outcome.to_string(), outcome.is_this_device());
    }
}

/// End the session with these words. Only the first ones count.
fn fail(host: &impl Host, words: String, this_device: bool) {
    if !host.decoder().failed.swap(true, Ordering::SeqCst) {
        // What the teardown does before it comes to the decoder is part of its time.
        host.decoder().begin_stop();
        host.fail(words, this_device);
    }
}

// --- the codec thread ----------------------------------------------------------------------------

/// A running codec thread. Dropping it ends the thread, so none is ever forgotten.
pub(crate) struct CodecThread<H: Host> {
    host: Arc<H>,
    /// Hangs up when the thread has let go of everything.
    ended: Mutex<Option<mpsc::Receiver<()>>>,
}

impl<H: Host> CodecThread<H> {
    pub(crate) fn start(host: &Arc<H>) -> std::io::Result<Self> {
        let (running, ended) = mpsc::channel::<()>();
        let shared = Arc::clone(host);
        std::thread::Builder::new()
            .name("photon-amc".into())
            .spawn(move || {
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&shared)));
                let dropped = {
                    let decoder = shared.decoder();
                    let mut side = decoder.side();
                    let mut left = lock(decoder.left);
                    // Nothing after a run that came to its end; after a panic it is over now.
                    let _ = side.video.abandon(&mut left);
                    side.video.let_go(&mut left);
                    side.video.dropped()
                };
                crate::log_line!("photon-mediacodec: thread ends; units {dropped:?}");
                if result.is_err() {
                    fail(
                        &*shared,
                        "the video decoder's thread failed".to_owned(),
                        true,
                    );
                }
                drop(running);
            })?;
        Ok(CodecThread {
            host: Arc::clone(host),
            ended: Mutex::new(Some(ended)),
        })
    }

    /// End the session's decoding and wait for it, until [`STOP_WAIT`] after
    /// [`Decoder::begin_stop`], which may have been called before. A codec that hangs is left behind
    /// then. Again: nothing.
    pub(crate) fn stop(&self) {
        let decoder = self.host.decoder();
        decoder.begin_stop();
        let Some(ended_rx) = lock(&self.ended).take() else {
            return;
        };
        let stop_by = lock(&decoder.stop_by).unwrap_or_else(Instant::now);
        let wait = stop_by.saturating_duration_since(Instant::now());
        if ended_rx.recv_timeout(wait) != Err(RecvTimeoutError::Timeout) {
            return;
        }
        crate::log_line!(
            "photon-mediacodec: WARNING: the codec thread did not stop in {} ms and is left behind",
            STOP_WAIT.as_millis(),
        );
        let outcome = decoder.side().video.abandon(&mut lock(decoder.left));
        // The session is over, so nobody reads the words; the decoder is blamed all the same.
        if let Some(outcome) = outcome {
            ended(&*self.host, &outcome);
        }
    }
}

impl<H: Host> Drop for CodecThread<H> {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The surface the codec thread has, and whose it is.
struct Held {
    target: Arc<AndroidSurfaceTarget>,
    lease: Lease,
}

impl Held {
    fn take(target: &Arc<AndroidSurfaceTarget>) -> Option<Self> {
        Some(Held {
            lease: target.acquire(Duration::ZERO)?,
            target: Arc::clone(target),
        })
    }

    /// Which surface this is, while it is there and `target` is still the one to show on.
    fn id(&self, target: Option<&Arc<AndroidSurfaceTarget>>) -> Option<SurfaceId> {
        let wanted = target.is_some_and(|target| Arc::ptr_eq(target, &self.target));
        (wanted && self.lease.is_current()).then(|| SurfaceId {
            target: self.target.handle(),
            generation: self.lease.generation(),
        })
    }
}

/// The codec thread's body.
fn run<H: Host>(host: &Arc<H>) {
    let decoder = host.decoder();
    // In the order they go: the codec before its surface.
    let mut held: Option<Held> = None;
    let mut open: Option<H::Codec> = None;
    let mut size = None;
    // The targets hold it weakly, so it goes with this thread.
    let moved: Arc<SurfaceWatcher> = {
        let host = Arc::clone(host);
        Arc::new(move || host.decoder().moved())
    };
    let mut watched = None;
    loop {
        let target = lock(&decoder.target).clone();
        if let Some(target) = target.as_ref().filter(|t| watched != Some(t.handle())) {
            // Before the first look at it.
            target.watch(&moved);
            watched = Some(target.handle());
        }
        let id = |held: &Option<Held>| held.as_ref().and_then(|held| held.id(target.as_ref()));
        if open.is_none() && id(&held).is_none() {
            // First, for the shell may wait for it, and there is one lease at a time.
            drop(held.take());
            held = target.as_ref().and_then(Held::take);
        }
        let facts = Facts {
            surface: id(&held),
            visible: target.as_ref().is_some_and(|target| target.is_visible()),
            recovering: host.recovering(),
        };
        let mut side = decoder.side();
        if decoder.stopping.load(Ordering::SeqCst) {
            side.video.stop();
        }
        if let Some(error) = side.inbox.failed.take() {
            side.video.failed(&error);
        }
        let now = Instant::now();
        let action = side.video.step(facts, now);
        decoder.note_phase(&side);
        let dropped = side.video.dropped();
        let idle = action
            == Action::Wait {
                ask_keyframe: false,
            };
        let work = match &open {
            Some(_) if matches!(action, Action::Wait { .. }) => side.work(now),
            _ => Work::Nothing,
        };
        if idle && matches!(work, Work::Nothing) {
            // All of it was seen under this lock, so nothing that came since is slept through. The
            // surface was looked at before, and `moved` says whether to look again.
            if !side.moved {
                let due = side.video.due();
                let sleep = due.map_or(LOOK_EVERY, |due| due.saturating_duration_since(now));
                let sleep = sleep.clamp(LOOK_SOON, LOOK_EVERY);
                let woken = decoder.wake.wait_timeout(side, sleep);
                side = woken.unwrap_or_else(PoisonError::into_inner).0;
            }
            side.moved = false;
            continue;
        }
        drop(side);
        host.dropped(dropped);
        match action {
            Action::Wait { ask_keyframe } => {
                if ask_keyframe {
                    host.request_keyframe();
                }
                let Some(codec) = &open else {
                    continue;
                };
                if let Err(error) = handle(&**host, codec, work, held.as_ref(), &mut size) {
                    crate::log_line!("photon-mediacodec: {error}");
                    decoder.side().video.failed(&error);
                }
            }
            Action::Open { on, format } => {
                // The rules open none while one is open.
                drop(open.take());
                // What the last codec told is not about this one.
                decoder.side().inbox = Inbox::default();
                let from = Instant::now();
                // The surface may have gone since it was looked at, and the shell waits until the codec
                // is opened and stopped again.
                let current = held.as_ref().filter(|held| held.lease.is_current());
                let opened = match current {
                    Some(held) => {
                        let told = Arc::clone(host);
                        let tell = move |event| {
                            let mut side = told.decoder().side();
                            side.told(event);
                            told.decoder().wake(side);
                        };
                        host.open(&format, &held.lease, Box::new(tell))
                    }
                    None => Err("the surface went".to_owned()),
                };
                crate::log_line!(
                    "photon-mediacodec: {} {}x{} on surface {}.{}: {} after {} ms",
                    format.codec.mime(),
                    format.width,
                    format.height,
                    on.target,
                    on.generation,
                    opened.as_ref().err().map_or("open", String::as_str),
                    from.elapsed().as_millis(),
                );
                let result = opened.as_ref().map(|_| ()).map_err(String::clone);
                open = opened.ok();
                let mut side = decoder.side();
                side.video.opened(result, Instant::now());
                decoder.note_phase(&side);
            }
            Action::Close(why) => {
                let from = Instant::now();
                host.interrupted();
                open = None;
                if id(&held).is_none() {
                    // What Android's main thread waits for (the module docs).
                    held = None;
                }
                decoder.side().video.closed();
                crate::log_line!(
                    "photon-mediacodec: closed ({why:?}) after {} ms",
                    from.elapsed().as_millis()
                );
            }
            Action::End(outcome) => {
                // Said first: what follows may hang.
                if let Some(outcome) = &outcome {
                    ended(&**host, outcome);
                }
                drop(open);
                drop(held);
                return;
            }
        }
    }
}

/// Do one thing with the open codec, with no lock held.
fn handle<H: Host>(
    host: &H,
    codec: &H::Codec,
    work: Work,
    held: Option<&Held>,
    size: &mut Option<(u32, u32)>,
) -> Result<(), String> {
    let decoder = host.decoder();
    match work {
        Work::Nothing => {}
        Work::Feed { index, unit } => {
            let result = codec.queue(index, &unit.data, unit.pts_us);
            if let Err(error) = &result {
                crate::log_line!("photon-mediacodec: {error}");
            }
            let mut side = decoder.side();
            if let Ok(Queued::TooLarge { .. }) = result {
                side.inbox.room.push_front(index);
            }
            side.video.queued(&unit, result, Instant::now());
        }
        Work::Frame {
            index,
            render,
            stamp,
        } => {
            let now = Instant::now();
            decoder.decoded.fetch_add(1, Ordering::Relaxed);
            host.decoded(stamp, now);
            if !render {
                return codec.discard(index);
            }
            codec.show(index)?;
            // The call may have taken long enough for the session to be over, or to be given up.
            if !decoder.is_over() {
                host.shown(now, *size);
            }
        }
        Work::Picture => {
            let Some((width, height)) = codec.picture() else {
                return Ok(());
            };
            let output = Output::Format { width, height };
            let show = decoder.side().video.output(output, Instant::now());
            if show != Show::Nothing {
                crate::log_line!("photon-mediacodec: the picture is {width}x{height}");
                *size = Some((width, height));
                if let Some(held) = held {
                    held.target.set_picture(width, height);
                }
            }
        }
        Work::Ask => {
            if !codec.works() {
                return Err("the decoder stopped working".to_owned());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
