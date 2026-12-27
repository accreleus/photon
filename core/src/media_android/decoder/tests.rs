//! The real threads around a scripted codec. It gives out frames on a thread of its own, as Android's
//! does, and joins it when it is deleted.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::AtomicUsize;
use std::sync::Weak;

use super::super::access_unit::UnitCodec;
use super::*;
use crate::media_candidate::android_target::tests::Window;
use crate::media_candidate::HeldWindow;
use crate::test_rng::Rng;

const SOON: Duration = Duration::from_secs(5);

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let from = Instant::now();
    while !done() {
        assert!(from.elapsed() < SOON, "never: {what}");
        std::thread::sleep(Duration::from_micros(500));
    }
}

/// The calls into a codec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Call {
    Open,
    Queue,
    Picture,
    Show,
    Discard,
    Works,
    Delete,
}

/// What the codecs of a session do, and what they saw.
#[derive(Default)]
struct World {
    /// This call does not come back.
    hangs: Mutex<Option<Call>>,
    /// The codec thread is in a call that hangs.
    hanging: AtomicBool,
    /// This call takes that long.
    slow: Mutex<Option<(Call, Duration)>>,
    /// `Open` or `Show` fails.
    fails: Mutex<Option<Call>>,
    /// The codec stopped working, and its word of that was lost.
    dead: AtomicBool,
    /// It stops working at the next unit, and says so.
    errs: AtomicBool,
    /// Units do not fit.
    small: AtomicBool,
    /// It takes units and gives nothing.
    mute: AtomicBool,
    /// It takes its time for a frame, after it has given the unit's buffer back.
    decodes: AtomicBool,
    /// The surface goes right after the codec thread looked at it.
    surface_goes: AtomicBool,
    /// It goes between the thread's look at it and the thread's sleep.
    surface_goes_unseen: AtomicBool,
    /// The engine's part of the codec thread panics.
    panics: AtomicBool,
    opened: AtomicUsize,
    deleted: AtomicUsize,
    /// When each unit got to the codec.
    queued: Mutex<Vec<Instant>>,
    /// When each frame got to the surface.
    shown: Mutex<Vec<Instant>>,
    given_to_surface: AtomicUsize,
    /// Frames that came with the time of their unit.
    timed: AtomicUsize,
    asked: AtomicUsize,
    /// The codec thread's looks at the session.
    looks: AtomicUsize,
    /// What the engine was told, in order.
    told: Mutex<Vec<String>>,
    /// The calls into the codec, in the order they began.
    calls: Mutex<Vec<Call>>,
    /// What must never happen.
    violations: Mutex<Vec<String>>,
}

impl World {
    fn violation(&self, what: &str) {
        lock(&self.violations).push(what.to_owned());
    }

    fn told(&self) -> Vec<String> {
        lock(&self.told).clone()
    }

    fn count(&self, what: &str) -> usize {
        self.told().iter().filter(|told| *told == what).count()
    }

    fn hang(&self, call: impl Into<Option<Call>>) {
        *lock(&self.hangs) = call.into();
    }

    fn is_clean(&self) -> bool {
        lock(&self.violations).is_empty()
    }
}

/// A session, as the engine makes one.
struct Session {
    decoder: Decoder,
    world: Arc<World>,
    me: Weak<Session>,
}

/// Input buffers of a scripted codec.
const BUFFERS: usize = 4;

struct Script {
    session: Arc<Session>,
    /// No other codec has its buffers' numbers.
    first: usize,
    /// Of the input and the output buffers, those that are the codec thread's now.
    ours: Arc<Mutex<Vec<usize>>>,
    /// The frames it gave out and that are not back yet, in order.
    out: Arc<Mutex<VecDeque<usize>>>,
    units: Option<mpsc::Sender<(usize, i64)>>,
    looper: Option<std::thread::JoinHandle<()>>,
    /// The window it draws on: how often that was released.
    window: &'static AtomicUsize,
    target: Arc<AndroidSurfaceTarget>,
}

impl Session {
    /// Every call into the codec begins here.
    fn call(&self, call: Call) {
        lock(&self.world.calls).push(call);
        // Whoever holds the lock holds it for a moment, unless it is this very thread.
        let from = Instant::now();
        while self.decoder.side.try_lock().is_err() {
            if from.elapsed() > ms(1_000) {
                self.world
                    .violation(&format!("{call:?} with the lock held"));
                break;
            }
            std::thread::sleep(Duration::from_micros(50));
        }
        let slow = *lock(&self.world.slow);
        if let Some((_, time)) = slow.filter(|(slow, _)| *slow == call) {
            std::thread::sleep(time);
        }
        while *lock(&self.world.hangs) == Some(call) {
            self.world.hanging.store(true, Ordering::SeqCst);
            std::thread::sleep(ms(1));
        }
        self.world.hanging.store(false, Ordering::SeqCst);
    }

    fn fails(&self, call: Call) -> Result<(), String> {
        match *lock(&self.world.fails) {
            Some(fails) if fails == call => Err(format!("{call:?} failed")),
            _ => Ok(()),
        }
    }
}

impl Host for Session {
    type Codec = Script;

    fn decoder(&self) -> &Decoder {
        &self.decoder
    }

    fn open(&self, _: &StreamFormat, lease: &Lease, tell: Tell) -> Result<Script, String> {
        let session = self.me.upgrade().unwrap();
        let world = &self.world;
        let number = world.opened.fetch_add(1, Ordering::SeqCst);
        let first = number * 100;
        // SAFETY: the test's windows are `&'static AtomicUsize` (see `window`).
        let window = unsafe { &*(lease.window().as_ptr() as *const AtomicUsize) };
        let ours = Arc::new(Mutex::new(Vec::new()));
        let out = Arc::new(Mutex::new(VecDeque::new()));
        let (units, taken) = mpsc::channel::<(usize, i64)>();
        let looper = {
            let (world, ours) = (Arc::clone(world), Arc::clone(&ours));
            let out = Arc::clone(&out);
            std::thread::spawn(move || {
                let give = |event: Event, index: usize| {
                    lock(&ours).push(index);
                    tell(event);
                };
                for index in first..first + BUFFERS {
                    give(Event::Room(index), index);
                }
                tell(Event::Format);
                for (index, pts_us) in taken {
                    if world.errs.swap(false, Ordering::SeqCst) {
                        tell(Event::Failed("gone".to_owned()));
                        tell(Event::Failed("what comes of it".to_owned()));
                    }
                    give(Event::Room(index), index);
                    if world.decodes.load(Ordering::SeqCst) {
                        std::thread::sleep(ms(10));
                    }
                    if !world.mute.load(Ordering::SeqCst) {
                        let index = index + 50;
                        lock(&out).push_back(index);
                        let bytes = 1;
                        let frame = Event::Frame {
                            index,
                            pts_us,
                            bytes,
                        };
                        give(frame, index);
                    }
                }
            })
        };
        let codec = Script {
            session,
            first,
            ours,
            out,
            units: Some(units),
            looper: Some(looper),
            window,
            target: lock(&self.decoder.target).clone().unwrap(),
        };
        self.call(Call::Open);
        if window.load(Ordering::SeqCst) > 0 {
            world.violation("opened on a released window");
        }
        self.fails(Call::Open).map(|()| codec)
    }

    fn recovering(&self) -> bool {
        assert!(!self.world.panics.load(Ordering::SeqCst), "on purpose");
        self.world.looks.fetch_add(1, Ordering::SeqCst);
        if self.world.surface_goes_unseen.swap(false, Ordering::SeqCst) {
            let target = lock(&self.decoder.target).clone().unwrap();
            target.surface_destroyed(Duration::ZERO);
        }
        false
    }

    fn request_keyframe(&self) {
        self.decoder.asked();
        self.world.asked.fetch_add(1, Ordering::SeqCst);
    }

    fn blame(&self) {
        lock(&self.world.told).push("blame".to_owned());
    }

    fn fail(&self, words: String, this_device: bool) {
        let whose = if this_device { "" } else { ", not this device" };
        lock(&self.world.told).push(format!("fail{whose}: {words}"));
    }

    fn decoded(&self, stamp: Option<Stamp>, _: Instant) {
        let timed = usize::from(stamp.is_some());
        self.world.timed.fetch_add(timed, Ordering::SeqCst);
    }

    fn shown(&self, _: Instant, size: Option<(u32, u32)>) {
        assert_eq!(size, Some((1920, 1080)));
        lock(&self.world.told).push("shown".to_owned());
    }

    fn interrupted(&self) {}

    fn dropped(&self, _: Dropped) {
        // Between a step and what it says.
        if self.world.surface_goes.swap(false, Ordering::SeqCst) {
            let target = lock(&self.decoder.target).clone().unwrap();
            target.surface_destroyed(Duration::ZERO);
        }
    }
}

impl Script {
    /// Buffer `index` goes back to the codec.
    fn back(&self, index: usize) {
        let mut ours = lock(&self.ours);
        match ours.iter().position(|ours| *ours == index) {
            Some(at) => drop(ours.swap_remove(at)),
            None => {
                let codec = self.first;
                let what = format!("buffer {index} is not ours to give to codec {codec}");
                self.session.world.violation(&what);
            }
        }
    }
}

impl Script {
    /// Frame `index` goes back to the codec. In the order they came, or time would run backwards.
    fn frame_back(&self, index: usize) {
        if lock(&self.out).pop_front() != Some(index) {
            self.session.world.violation("a frame out of its turn");
        }
        self.back(index);
    }
}

impl Codec for Script {
    fn queue(&self, index: usize, _: &[u8], pts_us: i64) -> Result<Queued, String> {
        let world = &self.session.world;
        self.session.call(Call::Queue);
        if world.small.load(Ordering::SeqCst) {
            return Ok(Queued::TooLarge { space: 1 });
        }
        self.back(index);
        lock(&world.queued).push(Instant::now());
        self.units
            .as_ref()
            .unwrap()
            .send((index, pts_us))
            .map_err(|_| "it is gone".to_owned())?;
        Ok(Queued::Taken)
    }

    fn picture(&self) -> Option<(u32, u32)> {
        self.session.call(Call::Picture);
        Some((1920, 1080))
    }

    fn show(&self, index: usize) -> Result<(), String> {
        self.session.call(Call::Show);
        self.frame_back(index);
        lock(&self.session.world.shown).push(Instant::now());
        if self.window.load(Ordering::SeqCst) > 0 {
            self.session.world.violation("drew on a released window");
        }
        self.session.fails(Call::Show)?;
        self.session
            .world
            .given_to_surface
            .fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn discard(&self, index: usize) -> Result<(), String> {
        self.session.call(Call::Discard);
        self.frame_back(index);
        Ok(())
    }

    /// As the adapter's: a codec in error still gives a format, and it is empty.
    fn works(&self) -> bool {
        self.session.call(Call::Works);
        let keys = !self.session.world.dead.swap(false, Ordering::SeqCst);
        has_output_format(keys, keys)
    }
}

impl Drop for Script {
    fn drop(&mut self) {
        self.session.call(Call::Delete);
        drop(self.units.take());
        if let Some(looper) = self.looper.take() {
            looper.join().unwrap();
        }
        // The codec goes before its surface: nobody else has the lease yet.
        if self.target.acquire(Duration::ZERO).is_some() {
            let world = &self.session.world;
            world.violation("the lease was back before the codec was deleted");
        }
        self.session.world.deleted.fetch_add(1, Ordering::SeqCst);
    }
}

// --- a session, as the engine makes one -------------------------------------------------------------

/// A process of its own: tests run beside each other.
fn process() -> &'static Mutex<LeftBehind> {
    Box::leak(Box::new(Mutex::new(LeftBehind::none())))
}

fn window() -> HeldWindow {
    unsafe fn release(count: NonNull<c_void>) {
        // SAFETY: the `&'static AtomicUsize` below.
        unsafe { count.cast::<AtomicUsize>().as_ref() }.fetch_add(1, Ordering::SeqCst);
    }
    let released: &'static AtomicUsize = Box::leak(Box::default());
    // SAFETY: a static outlives every window.
    unsafe { HeldWindow::new(NonNull::from(released).cast(), release) }
}

struct Rig {
    process: &'static Mutex<LeftBehind>,
    target: Arc<AndroidSurfaceTarget>,
    session: Arc<Session>,
    thread: CodecThread<Session>,
}

fn target() -> Arc<AndroidSurfaceTarget> {
    let target = AndroidSurfaceTarget::new();
    target.set_shown(true);
    target.surface_created(window());
    target
}

impl Rig {
    fn on(
        process: &'static Mutex<LeftBehind>,
        target: &Arc<AndroidSurfaceTarget>,
    ) -> Result<Self, Refusal> {
        let decoder = Decoder::new(Some(Arc::clone(target)), process)?;
        let session = Arc::new_cyclic(|me| Session {
            decoder,
            world: Arc::default(),
            me: Weak::clone(me),
        });
        let thread = CodecThread::start(&session).unwrap();
        Ok(Rig {
            process,
            target: Arc::clone(target),
            session,
            thread,
        })
    }

    fn new() -> Self {
        Rig::on(process(), &target()).unwrap()
    }

    fn playing() -> Self {
        let rig = Rig::new();
        rig.play();
        rig
    }

    fn world(&self) -> &World {
        &self.session.world
    }

    fn unit(&self, unit: &[u8], discont: bool) -> Fed {
        let read = AccessUnit::read(UnitCodec::H264, (1920, 1080), unit);
        let from = Instant::now();
        let fed = self.session.decoder.offer(unit, read, None, discont);
        // The streaming thread waits for nobody. Generous for a busy machine.
        assert!(from.elapsed() < ms(500), "{:?}", from.elapsed());
        fed
    }

    fn key(&self) -> Fed {
        let unit = [
            &[0, 0, 1, 0x67, 0x64, 0, 0x28][..],
            &[0, 0, 1, 0x68, 1],
            &[0, 0, 1, 0x65, 0x88],
        ];
        self.unit(&unit.concat(), false)
    }

    fn delta(&self) -> Fed {
        self.unit(&[0, 0, 1, 0x41, 0x9a], false)
    }

    fn shown(&self) -> usize {
        self.world().count("shown")
    }

    /// Another picture, by a keyframe.
    fn play(&self) {
        let before = self.shown();
        let mut asked = self.world().asked.load(Ordering::SeqCst);
        self.key();
        until("a picture", || {
            // The host answers.
            let now = self.world().asked.load(Ordering::SeqCst);
            if std::mem::replace(&mut asked, now) != now {
                self.key();
            }
            self.shown() > before
        });
    }

    /// The codec thread is in this call, for good.
    fn hang(&self, call: Call) {
        self.world().hang(call);
        let hanging = || self.world().hanging.load(Ordering::SeqCst);
        match call {
            // The teardown is what gets there.
            Call::Delete => {}
            // Once the codec is silent.
            Call::Works => {
                self.world().mute.store(true, Ordering::SeqCst);
                self.delta();
                until("it hangs", hanging);
            }
            _ => until("it hangs", || {
                self.delta();
                hanging()
            }),
        }
    }

    fn stop(&self) -> Duration {
        let from = Instant::now();
        self.thread.stop();
        from.elapsed()
    }

    fn deleted(&self) -> bool {
        let world = self.world();
        world.opened.load(Ordering::SeqCst) == world.deleted.load(Ordering::SeqCst)
    }

    /// It hung, and goes on.
    fn recover(&self) {
        self.world().hang(None);
        until("the codec is deleted", || self.deleted());
        until("the list forgets it", || {
            lock(self.process).start(self.target.handle()).is_ok()
        });
        assert!(self.world().is_clean(), "{:?}", self.world().violations);
    }
}

// --- a session that goes well -----------------------------------------------------------------------

#[test]
fn a_session_plays_every_unit_and_stops_at_once() {
    let rig = Rig::playing();
    assert_eq!(rig.target.picture(), Some((1920, 1080)));
    assert!(!rig.session.decoder.parked.load(Ordering::SeqCst));
    for shown in 2..=50 {
        assert_eq!(rig.delta(), Fed::Held);
        until("shown", || rig.shown() == shown);
    }
    assert_eq!(rig.session.decoder.decoded.load(Ordering::SeqCst), 50);
    assert_eq!(rig.world().timed.load(Ordering::SeqCst), 50);
    let took = rig.stop();
    assert!(took < ms(500), "{took:?}");
    assert!(rig.deleted());
    assert!(rig.target.surface_destroyed(Duration::ZERO), "the lease");
    assert_eq!(rig.world().told().len(), 50, "no blame and no failure");
    assert_eq!(rig.world().opened.load(Ordering::SeqCst), 1);
    assert!(lock(rig.process).start(rig.target.handle()).is_ok());
    assert!(rig.world().is_clean(), "{:?}", rig.world().violations);
    // Whatever comes now goes nowhere.
    let ask_keyframe = false;
    assert_eq!(rig.key(), Fed::Dropped { ask_keyframe });
    assert!(rig.stop() < ms(100));
}

/// How long units wait for the codec thread: `every` apart, the middle one of 101.
fn hand_over(rig: &Rig, every: Duration) -> Duration {
    let before = lock(&rig.world().queued).len();
    let mut waits: Vec<Duration> = (0..101)
        .map(|nth| {
            std::thread::sleep(every);
            let offered = Instant::now();
            assert_eq!(rig.delta(), Fed::Held);
            until("queued", || {
                lock(&rig.world().queued).len() == before + nth + 1
            });
            lock(&rig.world().queued)[before + nth].saturating_duration_since(offered)
        })
        .collect();
    waits.sort();
    waits[50]
}

/// The thread is woken for a unit and does not find it at its next look, up to [`LOOK_EVERY`] later. In
/// the middle of many, for a machine may be busy for a moment.
#[test]
fn a_unit_gets_to_the_codec_as_soon_as_it_comes() {
    let rig = Rig::playing();
    let idle = hand_over(&rig, ms(3));
    assert!(idle < ms(5), "{idle:?}");
}

/// The same for a frame, which the codec gives out at once here.
#[test]
fn a_frame_gets_to_the_surface_as_soon_as_it_is_out() {
    let rig = Rig::playing();
    let (units, frames) = (
        lock(&rig.world().queued).len(),
        lock(&rig.world().shown).len(),
    );
    hand_over(&rig, ms(3));
    until("all are shown", || {
        lock(&rig.world().shown).len() == frames + 101
    });
    let queued = lock(&rig.world().queued)[units..].to_vec();
    let shown = lock(&rig.world().shown)[frames..].to_vec();
    let waits = shown.iter().zip(&queued);
    let mut waits: Vec<Duration> = waits.map(|(shown, queued)| *shown - *queued).collect();
    waits.sort();
    assert!(waits[50] < ms(5), "{:?}", waits[50]);
}

/// And with no unit after it, whose coming wakes the thread as well: the codec's word alone does.
#[test]
fn a_frame_with_nothing_behind_it_wakes_the_thread() {
    let rig = Rig::playing();
    rig.world().decodes.store(true, Ordering::SeqCst);
    for _ in 0..4 {
        std::thread::sleep(ms(30));
        let before = rig.shown();
        let from = Instant::now();
        rig.delta();
        until("shown", || rig.shown() > before);
        assert!(from.elapsed() < LOOK_EVERY / 2, "{:?}", from.elapsed());
    }
}

/// While the thread is in a call, a unit waits for the rest of that call and not for a second one, nor
/// for the thread's next look. Told by the calls: how long one takes is the machine's affair.
#[test]
fn a_unit_that_comes_during_a_call_waits_for_that_call_alone() {
    let rig = Rig::playing();
    let world = rig.world();
    let queued = || lock(&world.queued).len();
    let discarded = || {
        let calls = lock(&world.calls);
        calls.iter().filter(|call| **call == Call::Discard).count()
    };
    for _ in 0..20 {
        // A frame that is out goes before a unit, so none may be but the one whose call is held.
        until("no frame is out", || {
            queued() == lock(&world.shown).len() + discarded()
        });
        world.hang(Call::Show);
        assert_eq!(rig.delta(), Fed::Held);
        until("the call", || world.hanging.load(Ordering::SeqCst));
        let (units, calls) = (queued(), lock(&world.calls).len());
        assert_eq!(rig.delta(), Fed::Held);
        let from = Instant::now();
        world.hang(None);
        until("queued", || queued() > units);
        assert!(from.elapsed() < LOOK_EVERY / 2, "{:?}", from.elapsed());
        assert_eq!(lock(&world.calls)[calls], Call::Queue, "the next call");
    }
    assert!(world.is_clean(), "{:?}", world.violations);
}

#[test]
fn a_unit_that_does_not_fit_costs_no_buffer_and_no_codec() {
    let rig = Rig::playing();
    for _ in 0..3 * BUFFERS {
        rig.world().small.store(true, Ordering::SeqCst);
        let lost = |rig: &Rig| rig.session.decoder.side().video.dropped().too_large;
        let before = lost(&rig);
        rig.key();
        until("lost", || lost(&rig) > before);
        rig.world().small.store(false, Ordering::SeqCst);
        rig.play();
    }
    assert_eq!(rig.world().opened.load(Ordering::SeqCst), 1);
    assert!(rig.world().is_clean(), "{:?}", rig.world().violations);
}

// --- the surface --------------------------------------------------------------------------------------

#[test]
fn a_surface_that_goes_is_let_go_and_the_next_one_gets_a_codec_of_its_own() {
    let rig = Rig::playing();
    for opened in 2..6 {
        let from = Instant::now();
        assert!(rig.target.surface_destroyed(SOON));
        assert!(from.elapsed() < ms(300), "{:?}", from.elapsed());
        until("parked", || {
            rig.session.decoder.parked.load(Ordering::SeqCst)
        });
        rig.target.surface_created(window());
        rig.play();
        assert_eq!(rig.world().opened.load(Ordering::SeqCst), opened);
    }
    assert!(rig.world().is_clean(), "{:?}", rig.world().violations);
}

/// A session with nothing to do looks once a second, and one that is not on the screen too, however
/// many units come.
#[test]
fn an_idle_session_wakes_once_a_second() {
    let playing = Rig::playing();
    let parked = Rig::playing();
    assert!(parked.target.surface_destroyed(SOON));
    std::thread::sleep(ms(100));
    let looks = |rig: &Rig| rig.world().looks.load(Ordering::SeqCst);
    // The calmest of four times 1.2 s: other tests hide and show the process's one window.
    let calmest = (0..4)
        .map(|_| {
            let before = [looks(&playing), looks(&parked)];
            let from = Instant::now();
            while from.elapsed() < ms(1_200) {
                parked.delta();
                std::thread::sleep(ms(10));
            }
            (looks(&playing) - before[0]).max(looks(&parked) - before[1])
        })
        .min();
    assert!((1..=2).contains(&calmest.unwrap()), "{calmest:?} in 1.2 s");
}

/// The thread is not asleep yet when it is told, and does not go to sleep then. Some rounds: another
/// test that hides and shows the process's one window wakes it too.
#[test]
fn a_surface_that_goes_right_after_the_look_is_not_slept_through() {
    let rig = Rig::playing();
    for _ in 0..4 {
        std::thread::sleep(ms(50));
        rig.world()
            .surface_goes_unseen
            .store(true, Ordering::SeqCst);
        let from = Instant::now();
        rig.session.decoder.set_target(Arc::clone(&rig.target));
        // Not by the target, which would tell the thread again.
        until("it is let go of", || {
            rig.session.decoder.parked.load(Ordering::SeqCst)
        });
        assert!(from.elapsed() < ms(500), "{:?}", from.elapsed());
        rig.target.surface_created(window());
        rig.play();
    }
}

/// With no unit coming, nothing but the time makes the thread ask again.
#[test]
fn a_keyframe_is_asked_for_twice_a_second_until_it_comes() {
    let rig = Rig::playing();
    assert!(rig.target.surface_destroyed(SOON));
    rig.target.surface_created(window());
    let asked = || rig.world().asked.load(Ordering::SeqCst);
    let before = asked();
    until("the first", || asked() > before);
    let from = Instant::now();
    until("three more", || asked() >= before + 4);
    let took = from.elapsed();
    assert!((ms(1_400)..ms(2_300)).contains(&took), "{took:?}");
    rig.play();
}

/// The one before lets go of the surface, and the next session does not wait for its next look.
#[test]
fn the_next_session_gets_the_surface_as_soon_as_it_is_free() {
    let first = Rig::playing();
    let next = Rig::on(process(), &first.target).unwrap();
    // It is asleep.
    std::thread::sleep(ms(100));
    first.stop();
    let from = Instant::now();
    until("the lease", || {
        let _ = next.key();
        next.world().opened.load(Ordering::SeqCst) == 1
    });
    assert!(from.elapsed() < ms(500), "{:?}", from.elapsed());
}

/// The target outlives the session, and may tell it something at any time.
#[test]
fn a_target_keeps_no_session_alive() {
    let rig = Rig::playing();
    let (target, session) = (Arc::clone(&rig.target), Arc::downgrade(&rig.session));
    drop(rig);
    until("it is gone", || session.upgrade().is_none());
    target.surface_created(window());
}

#[test]
fn the_video_moves_to_another_target() {
    // Another test's would wake the thread as well.
    let _window = Window::take();
    let rig = Rig::playing();
    let next = target();
    rig.session.decoder.set_target(Arc::clone(&next));
    until("the old surface is free", || {
        rig.target.acquire(Duration::ZERO).is_some()
    });
    rig.play();
    // It hears of the new one's surface from now on.
    let from = Instant::now();
    assert!(next.surface_destroyed(SOON));
    assert!(from.elapsed() < ms(300), "{:?}", from.elapsed());
    next.surface_created(window());
    rig.play();
    assert_eq!(next.picture(), Some((1920, 1080)));
    assert!(next.acquire(Duration::ZERO).is_none(), "in use");
    assert!(rig.world().is_clean(), "{:?}", rig.world().violations);
}

/// The shell's main thread waits for the surface, and should not have to wait for a codec to open and
/// to stop again on a surface that is gone.
#[test]
fn no_codec_is_opened_on_a_surface_that_just_went() {
    let rig = Rig::new();
    rig.world().surface_goes.store(true, Ordering::SeqCst);
    rig.key();
    until("it went", || {
        !rig.world().surface_goes.load(Ordering::SeqCst)
    });
    until("the lease is back", || {
        rig.target.surface_destroyed(Duration::ZERO)
    });
    assert_eq!(rig.world().opened.load(Ordering::SeqCst), 0);
    // And it was no error.
    rig.target.surface_created(window());
    rig.play();
    assert!(!rig.world().told().iter().any(|told| told != "shown"));
}

// --- a codec that hangs --------------------------------------------------------------------------------

/// Whatever call it is: the streaming thread goes on (see [`Rig::unit`]), the teardown ends within the
/// 2 s of its caller, the next session is refused on this surface and gets a codec on another, and
/// nothing is shown any more when the call comes back after all.
fn a_codec_that_hangs_in(call: Call) {
    let rig = Rig::playing();
    if call == Call::Open {
        rig.world().hang(call);
        rig.target.surface_destroyed(SOON);
        rig.target.surface_created(window());
    }
    rig.hang(call);
    for _ in 0..200 {
        rig.delta();
    }
    let took = rig.stop();
    assert!(took >= STOP_WAIT - ms(50), "{call:?}: {took:?}");
    assert!(took < ms(1_900), "{call:?}: {took:?}");
    assert_eq!(rig.world().count("blame"), 1, "{call:?}");
    let refused = Rig::on(rig.process, &rig.target).err();
    assert_eq!(refused, Some(Refusal::SurfaceTaken), "{call:?}");
    let other = Rig::on(rig.process, &target()).unwrap();
    other.play();
    drop(other);
    let shown = rig.shown();
    rig.recover();
    assert_eq!(rig.shown(), shown, "{call:?}: shown after the end");
    let next = Rig::on(rig.process, &rig.target).unwrap();
    next.play();
}

#[test]
fn a_codec_that_hangs_has_its_own_thread_and_nothing_else() {
    std::thread::scope(|scope| {
        for call in [
            Call::Open,
            Call::Queue,
            Call::Show,
            Call::Works,
            Call::Delete,
        ] {
            scope.spawn(move || a_codec_that_hangs_in(call));
        }
    });
}

#[test]
fn a_fourth_codec_is_refused_while_three_hang() {
    let process = process();
    let hung: Vec<Rig> = (0..3)
        .map(|_| {
            let rig = Rig::on(process, &target()).unwrap();
            rig.play();
            rig.hang(Call::Queue);
            rig
        })
        .collect();
    std::thread::scope(|scope| {
        for rig in &hung {
            scope.spawn(|| rig.stop());
        }
    });
    let fourth = Rig::on(process, &target()).err();
    assert_eq!(fourth, Some(Refusal::TooMany));
    for rig in &hung {
        rig.recover();
    }
    Rig::on(process, &target()).unwrap().play();
}

/// The engine's tick finds it while the session runs. Told once, whoever else finds it later.
#[test]
fn a_codec_that_hangs_ends_the_session_by_the_engine_s_tick() {
    let rig = Rig::playing();
    rig.hang(Call::Queue);
    let from = Instant::now();
    until("the words", || {
        std::thread::sleep(ms(100));
        watch(&*rig.session);
        rig.world().told().last().unwrap() != "shown"
    });
    assert!(from.elapsed() > ms(2_500), "{:?}", from.elapsed());
    let told = rig.world().told();
    let ends = &told[told.len() - 2..];
    assert_eq!(ends, ["blame", "fail: the video decoder does not answer"]);
    // The teardown's time began with the words: what the engine does first is not added.
    std::thread::sleep(STOP_WAIT);
    let waited = rig.stop();
    assert!(waited < ms(300), "{waited:?}");
    watch(&*rig.session);
    // It comes back, and fails in a way of its own.
    rig.world().panics.store(true, Ordering::SeqCst);
    rig.recover();
    assert_eq!(rig.world().told(), told, "told twice");
}

/// The pipeline takes its time to stop after the decoder was told, and that is not added.
#[test]
fn the_teardown_s_time_counts_from_when_the_decoder_was_told() {
    let rig = Rig::playing();
    rig.hang(Call::Show);
    let from = Instant::now();
    rig.session.decoder.begin_stop();
    assert!(from.elapsed() < ms(300), "{:?}", from.elapsed());
    std::thread::sleep(ms(1_000));
    rig.thread.stop();
    let took = from.elapsed();
    assert!(took >= STOP_WAIT - ms(50) && took < ms(1_900), "{took:?}");
    // Longer than all of it: no wait at all is left.
    let other = Rig::playing();
    other.hang(Call::Show);
    other.session.decoder.begin_stop();
    std::thread::sleep(STOP_WAIT);
    assert!(other.stop() < ms(300));
    assert_eq!(
        Rig::on(other.process, &other.target).err(),
        Some(Refusal::SurfaceTaken)
    );
    rig.recover();
    other.recover();
}

/// A frame was given to the surface in a call that came back after the end. The engine's observer has
/// gone on to the next session.
#[test]
fn no_frame_is_told_once_the_session_stops() {
    let rig = Rig::playing();
    rig.hang(Call::Show);
    let (shown, given) = (
        rig.shown(),
        rig.world().given_to_surface.load(Ordering::SeqCst),
    );
    rig.session.decoder.begin_stop();
    rig.world().hang(None);
    rig.stop();
    let world = rig.world();
    assert_eq!(world.given_to_surface.load(Ordering::SeqCst), given + 1);
    assert_eq!(rig.shown(), shown);
}

#[test]
fn a_thread_nobody_stopped_ends_with_its_handle() {
    let Rig {
        target,
        session,
        thread,
        ..
    } = Rig::playing();
    drop(thread);
    assert_eq!(session.world.deleted.load(Ordering::SeqCst), 1);
    assert!(target.surface_destroyed(Duration::ZERO));
    until("the thread is gone", || Arc::strong_count(&session) == 1);
}

// --- a codec that fails --------------------------------------------------------------------------------

/// Three errors end the session. The decoder is blamed before the words are out, for the person may
/// start the next session on them.
#[test]
fn three_errors_blame_the_decoder_and_then_end_the_session_once() {
    for call in [Call::Open, Call::Show] {
        let rig = Rig::new();
        *lock(&rig.world().fails) = Some(call);
        until("the end", || {
            rig.key();
            rig.world().told().len() >= 2
        });
        rig.stop();
        let words = format!("fail: the video decoder failed: {call:?} failed");
        assert_eq!(rig.world().told(), ["blame", &words]);
        assert_eq!(rig.world().opened.load(Ordering::SeqCst), 3);
        assert!(rig.deleted());
        assert!(rig.world().is_clean(), "{:?}", rig.world().violations);
    }
}

#[test]
fn a_codec_that_says_it_failed_is_replaced_at_once() {
    let rig = Rig::playing();
    for opened in 2..4 {
        rig.world().errs.store(true, Ordering::SeqCst);
        rig.world().mute.store(true, Ordering::SeqCst);
        let from = Instant::now();
        rig.delta();
        until("another codec", || {
            rig.world().opened.load(Ordering::SeqCst) == opened
        });
        // The pause before a decoder is opened again, and not the second after which it is asked.
        assert!(from.elapsed() < ms(900), "{:?}", from.elapsed());
        rig.world().mute.store(false, Ordering::SeqCst);
        rig.play();
    }
    assert!(rig.world().is_clean(), "{:?}", rig.world().violations);
}

/// Android 9 loses the word of an error. The thread asks a codec that owes frames and is silent. That
/// Android's own codec then answers as [`Script`] does is by reading (`has_output_format`).
#[test]
fn a_codec_that_died_without_a_word_is_replaced() {
    let rig = Rig::playing();
    rig.world().mute.store(true, Ordering::SeqCst);
    rig.delta();
    rig.world().dead.store(true, Ordering::SeqCst);
    until("another codec", || {
        rig.world().opened.load(Ordering::SeqCst) == 2
    });
    rig.world().mute.store(false, Ordering::SeqCst);
    rig.play();
    assert!(rig.world().is_clean(), "{:?}", rig.world().violations);
}

/// What the person reads: the decoder's failure, or the connection's for a keyframe that never came.
/// That one is not this device's, and another decoder is worth a try only where one is to blame.
#[test]
fn every_end_says_whether_it_is_this_device_s() {
    let on = SurfaceId {
        target: 1,
        generation: 1,
    };
    let no_picture = |keyframe_came| Outcome::NoPicture { keyframe_came };
    let stuck = |opening| Outcome::CodecStuck { on, opening };
    let too_large = Outcome::TooLarge { unit: 2, space: 1 };
    let failed = Outcome::CodecFailed("gone".to_owned());
    for (outcome, told) in [
        (Outcome::Stopped, vec![]),
        (Outcome::NoSurface, vec!["fail: "]),
        (too_large, vec!["fail: "]),
        (no_picture(false), vec!["fail, not this device: "]),
        (no_picture(true), vec!["blame", "fail: "]),
        (failed, vec!["blame", "fail: "]),
        (stuck(false), vec!["blame", "fail: "]),
        (stuck(true), vec!["blame", "fail: "]),
    ] {
        let rig = Rig::new();
        ended(&*rig.session, &outcome);
        let mut expected: Vec<String> = told.into_iter().map(str::to_owned).collect();
        if let Some(words) = expected.last_mut() {
            words.push_str(&outcome.to_string());
        }
        assert_eq!(rig.world().told(), expected);
    }
}

#[test]
fn a_panic_on_the_codec_thread_ends_the_session_with_words() {
    let rig = Rig::playing();
    rig.world().panics.store(true, Ordering::SeqCst);
    until("the words", || {
        rig.world().count("fail: the video decoder's thread failed") == 1
    });
    assert!(rig.stop() < ms(500));
    assert!(rig.deleted());
    assert!(rig.target.surface_destroyed(Duration::ZERO), "the lease");
    assert!(lock(rig.process).start(rig.target.handle()).is_ok());
}

// --- any order ----------------------------------------------------------------------------------------

/// Surfaces come and go, targets change, the codec fails and is slow, units arrive, and the session
/// stops, from threads of their own. What must hold whatever the order is what [`Script`] checks, and:
/// the lease is back and the codec gone after the stop, and a failure is told at most once.
fn any_order(seed: u64) {
    let mut rng = Rng::new(seed);
    let process = process();
    for round in 0..12 {
        let at = format!("seed {seed}, round {round}");
        let mut target = target();
        let rig = Rig::on(process, &target).unwrap();
        let mut has_surface = true;
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let (rig, done) = (&rig, &done);
            scope.spawn(move || {
                for count in 0.. {
                    if done.load(Ordering::SeqCst) {
                        break;
                    }
                    match count % 7 {
                        0 => rig.key(),
                        3 => rig.unit(&[0, 0, 1, 0x41, 0x9a], count % 31 == 30),
                        _ => rig.delta(),
                    };
                    std::thread::sleep(Duration::from_micros(300));
                }
            });
            for _ in 0..5 + rng.below(25) {
                match rng.below(10) {
                    0 | 1 => {
                        target.surface_created(window());
                        has_surface = true;
                    }
                    2 | 3 if has_surface => {
                        assert!(target.surface_destroyed(SOON), "{at}");
                        has_surface = false;
                    }
                    4 => {
                        let fails = rng.chance(3).then_some(Call::Show);
                        *lock(&rig.world().fails) = fails;
                    }
                    5 => {
                        // `replace_layer`, and a rebind to the new target.
                        let old = std::mem::replace(&mut target, AndroidSurfaceTarget::new());
                        old.retire();
                        assert!(old.surface_destroyed(SOON), "{at}");
                        target.set_shown(true);
                        rig.session.decoder.set_target(Arc::clone(&target));
                        has_surface = false;
                    }
                    6 => watch(&*rig.session),
                    7 => {
                        let call = [Call::Open, Call::Queue, Call::Show, Call::Delete];
                        let slow = (call[rng.below(4)], ms(rng.below(4) as u64));
                        *lock(&rig.world().slow) = Some(slow);
                    }
                    _ => std::thread::sleep(Duration::from_micros(rng.below(3_000) as u64)),
                }
            }
            rig.stop();
            done.store(true, Ordering::SeqCst);
        });
        assert!(rig.world().is_clean(), "{at}: {:?}", rig.world().violations);
        assert!(rig.deleted(), "{at}: a codec outlived the stop");
        assert!(target.surface_destroyed(Duration::ZERO), "{at}: the lease");
        let told = rig.world().told();
        let fails = told.iter().filter(|told| told.starts_with("fail"));
        assert!(fails.count() <= 1, "{at}: {told:?}");
        assert!(lock(process).start(target.handle()).is_ok(), "{at}");
    }
}

#[test]
fn no_order_calls_a_deleted_codec_or_draws_on_a_released_window() {
    std::thread::scope(|scope| {
        for seed in 1..=8 {
            scope.spawn(move || any_order(seed));
        }
    });
}

// --- the numbers ----------------------------------------------------------------------------------------

/// The engine's callers wait 2 s for the whole teardown, whose first step may take 200 ms (closing the
/// signaling socket).
#[test]
fn the_waits_are_what_their_callers_can_bear() {
    assert_eq!(STOP_WAIT, ms(1_500));
    assert_eq!(LOOK_EVERY, ms(1_000));
    assert_eq!(ASK_AFTER, ms(1_000));
}

#[test]
fn an_empty_output_format_is_that_of_a_codec_in_error() {
    assert!(!has_output_format(false, false));
    for (mime, width) in [(true, true), (true, false), (false, true)] {
        assert!(has_output_format(mime, width));
    }
}
