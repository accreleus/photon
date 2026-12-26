//! Android's video surface as a media engine receives it: the target a
//! [`NativeSurfaceKind::AndroidSurface`] handle names, the twin of [`super::WaylandSurfaceTarget`].
//! The shell makes it and the engine produces into it (ADR-0008 §2). Nothing here calls Android, so
//! it is tested on every target.
//!
//! **The handle.** A number of the target's own, never an address: [`AndroidSurfaceTarget::resolve`]
//! looks it up among the targets the shell holds in this process, so a stale one resolves to
//! nothing. The same number names the target's video view to the Java host.
//!
//! **The surface comes and goes.** The system takes a view's surface away whenever the app leaves
//! the screen or the view is hidden, and brings another one later, while the session goes on. So a
//! target is not a window but a place to get one: an engine asks for a [`Lease`]
//! ([`AndroidSurfaceTarget::acquire`]), connects its decoder to the lease's window, looks at
//! [`Lease::is_current`] between frames, and once that is false disconnects the decoder, drops the
//! lease and asks again.
//!
//! **Letting go in time.** Nothing may produce into a surface once the view's `surfaceDestroyed`
//! has returned. [`AndroidSurfaceTarget::surface_destroyed`], which that callback runs, therefore
//! waits until the lease is dropped, but not for long: it holds the activity's UI thread. An
//! engine that is late still has valid memory (the lease holds a reference on the window); only its
//! frames fail.
//!
//! **Whether anybody could see it.** A missing surface means nothing by itself: the app may be in
//! the background, or the view hidden. [`AndroidSurfaceTarget::is_visible`] tells that from a
//! window that is on the screen and stays black, and is made of two flags, both the shell's:
//!
//! - **The app's window** ([`AndroidSurfaceTarget::set_window_on_screen`]), one for the process. The
//!   host sets it from the activity: true at its start (`onStart`), false at its stop (`onStop`). A
//!   pause changes nothing, for the window still shows.
//! - **The target's view** ([`AndroidSurfaceTarget::set_shown`]). The shell's video surface sets it:
//!   true when a layout places the view, false when it hides the view. A new target has no view
//!   placed; a retired one shows nothing any more.
//!
//! The system takes the surface before the activity's stop is heard, and brings a new one after its
//! start. In both gaps the target is visible with no surface, for as long as the message takes. An
//! engine therefore gives up on a visible target only after some seconds without a surface.
//!
//! **One producer.** A surface takes one producer at a time, and one that was painted by the CPU
//! (`ANativeWindow_lock`) never takes a decoder again. There is one lease at a time, and a new
//! player gets a new target (`VideoSurface::replace_layer`).

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, MutexGuard, PoisonError, Weak};

use super::{NativeSurface, NativeSurfaceKind, NATIVE_SURFACE_ABI_VERSION};
use crate::sync::Mutex;
use crate::timing::{Duration, Instant};

/// One reference on an `ANativeWindow`, given back when dropped.
pub struct HeldWindow {
    window: NonNull<c_void>,
    release: unsafe fn(NonNull<c_void>),
}

// SAFETY: an `ANativeWindow` is reference-counted and thread-safe; `new`'s caller promises that
// `release` may run on any thread.
unsafe impl Send for HeldWindow {}
// SAFETY: as above; nothing here is changed through a shared reference.
unsafe impl Sync for HeldWindow {}

impl HeldWindow {
    /// # Safety
    /// `window` is an `ANativeWindow*` with a reference the caller hands over, and `release` gives
    /// back exactly that one, from any thread.
    pub unsafe fn new(window: NonNull<c_void>, release: unsafe fn(NonNull<c_void>)) -> Self {
        HeldWindow { window, release }
    }
}

impl Drop for HeldWindow {
    fn drop(&mut self) {
        // SAFETY: `new`'s contract, and this is the only release.
        unsafe { (self.release)(self.window) };
    }
}

struct State {
    /// The shell still wants frames here; false for good once retired.
    live: bool,
    window: Option<Arc<HeldWindow>>,
    /// Counts the surfaces that have come.
    generation: u64,
    leased: bool,
    /// The view is placed in the window.
    shown: bool,
    /// The decoded picture's size, from the engine.
    picture: Option<(u32, u32)>,
}

/// What an engine is told by when something here has changed ([`AndroidSurfaceTarget::watch`]).
pub type SurfaceWatcher = dyn Fn() + Send + Sync;

/// A place in the shell's window for one player's video. See the module docs.
pub struct AndroidSurfaceTarget {
    handle: u64,
    state: Mutex<State>,
    changed: Condvar,
    watchers: Mutex<Vec<Weak<SurfaceWatcher>>>,
}

/// Every target made in this process. Weak: one nobody holds any more resolves to nothing.
static TARGETS: Mutex<Vec<(u64, Weak<AndroidSurfaceTarget>)>> = Mutex::new(Vec::new());

/// The app's window is on the screen. The host hears of the activity's start only if it began to
/// listen in time, so this is true until a stop is heard.
static WINDOW_ON_SCREEN: AtomicBool = AtomicBool::new(true);

impl AndroidSurfaceTarget {
    /// A live target with no surface yet.
    pub fn new() -> Arc<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let target = Arc::new(AndroidSurfaceTarget {
            handle: NEXT.fetch_add(1, Ordering::Relaxed),
            state: Mutex::new(State {
                live: true,
                window: None,
                generation: 0,
                leased: false,
                shown: false,
                picture: None,
            }),
            changed: Condvar::new(),
            watchers: Mutex::default(),
        });
        let mut targets = TARGETS.lock().unwrap_or_else(PoisonError::into_inner);
        targets.retain(|(_, weak)| weak.strong_count() > 0);
        targets.push((target.handle, Arc::downgrade(&target)));
        target
    }

    /// The target `handle` names, while anybody holds it.
    pub fn resolve(handle: u64) -> Option<Arc<Self>> {
        TARGETS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(named, _)| *named == handle)
            .and_then(|(_, weak)| weak.upgrade())
    }

    pub fn handle(&self) -> u64 {
        self.handle
    }

    /// What the model hands the engine for this target.
    pub fn native_surface(&self, width_px: u32, height_px: u32) -> NativeSurface {
        NativeSurface {
            abi_version: NATIVE_SURFACE_ABI_VERSION,
            kind: NativeSurfaceKind::AndroidSurface,
            handle: self.handle,
            generation: 0,
            width_px,
            height_px,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wake whoever waits here, and call the watchers. With no lock held: a watcher takes its own.
    fn tell(&self) {
        self.changed.notify_all();
        let watchers = self.watchers.lock();
        let watchers = watchers.unwrap_or_else(PoisonError::into_inner).clone();
        for watcher in watchers.iter().filter_map(Weak::upgrade) {
            watcher();
        }
    }

    // --- the shell's side -----------------------------------------------------------------------

    /// The activity started (true) or stopped (false). For every target: the app has one window.
    pub fn set_window_on_screen(on_screen: bool) {
        if WINDOW_ON_SCREEN.swap(on_screen, Ordering::Relaxed) == on_screen {
            return;
        }
        let targets = TARGETS.lock();
        let targets = targets.unwrap_or_else(PoisonError::into_inner).clone();
        for target in targets.iter().filter_map(|(_, target)| target.upgrade()) {
            target.tell();
        }
    }

    /// What [`AndroidSurfaceTarget::set_window_on_screen`] said last.
    pub fn window_on_screen() -> bool {
        WINDOW_ON_SCREEN.load(Ordering::Relaxed)
    }

    /// The view was placed in the window (true) or hidden (false).
    pub fn set_shown(&self, shown: bool) {
        let mut state = self.state();
        let shown = shown && state.live;
        let changed = std::mem::replace(&mut state.shown, shown) != shown;
        drop(state);
        if changed {
            self.tell();
        }
    }

    /// The view has a surface. A retired target gives it straight back.
    pub fn surface_created(&self, window: HeldWindow) {
        let window = Arc::new(window);
        let mut state = self.state();
        if !state.live {
            return;
        }
        state.generation += 1;
        let before = state.window.replace(window);
        drop(state);
        drop(before);
        self.tell();
    }

    /// The view's surface goes when this returns. Waits at most `patience` for the engine to let
    /// go of it, and answers whether it has.
    pub fn surface_destroyed(&self, patience: Duration) -> bool {
        let mut state = self.state();
        let window = state.window.take();
        drop(state);
        let deadline = Instant::now() + patience;
        self.tell();
        state = self.state();
        while state.leased {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        let let_go = !state.leased;
        drop(state);
        drop(window);
        let_go
    }

    /// No engine gets a surface here from now on, and the one that has it is told to let go.
    /// Never waits.
    pub fn retire(&self) {
        let mut state = self.state();
        state.live = false;
        state.shown = false;
        let window = state.window.take();
        drop(state);
        drop(window);
        self.tell();
    }

    /// The decoded picture's size, once the engine has said it.
    pub fn picture(&self) -> Option<(u32, u32)> {
        self.state().picture
    }

    // --- the engine's side ----------------------------------------------------------------------

    /// Call `watcher` whenever a surface comes or goes, a lease is dropped, or
    /// [`AndroidSurfaceTarget::is_visible`] may have changed, for as long as the engine holds it. It is
    /// called on the thread that made the change, Android's main one among them, so it only wakes
    /// somebody. It does not say what changed: look.
    pub fn watch(&self, watcher: &Arc<SurfaceWatcher>) {
        let watcher = Arc::downgrade(watcher);
        let mut watchers = self.watchers.lock().unwrap_or_else(PoisonError::into_inner);
        watchers.retain(|known| known.strong_count() > 0 && !known.ptr_eq(&watcher));
        watchers.push(watcher);
    }

    /// The surface to produce into, waiting at most `patience` for one to come (and for the last
    /// lease to be dropped). `None`: not yet, ask again; or never ([`AndroidSurfaceTarget::is_live`]).
    pub fn acquire(self: &Arc<Self>, patience: Duration) -> Option<Lease> {
        let deadline = Instant::now() + patience;
        let mut state = self.state();
        loop {
            if !state.live {
                return None;
            }
            if let (Some(window), false) = (state.window.clone(), state.leased) {
                state.leased = true;
                return Some(Lease {
                    generation: state.generation,
                    window,
                    target: Arc::clone(self),
                });
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// The shell still wants frames here: worth asking for a surface again.
    pub fn is_live(&self) -> bool {
        self.state().live
    }

    /// Whether a picture here would be seen: the app's window is on the screen and the view is
    /// placed in it (the module docs). It says nothing about a surface.
    pub fn is_visible(&self) -> bool {
        self.state().shown && Self::window_on_screen()
    }

    /// The decoded picture is `width` by `height`: the shell gives the view its shape at its next
    /// layout.
    pub fn set_picture(&self, width: u32, height: u32) {
        self.state().picture = Some((width, height)).filter(|(w, h)| *w > 0 && *h > 0);
    }
}

/// One engine's hold on one surface. Disconnect everything from the window before dropping it.
pub struct Lease {
    generation: u64,
    window: Arc<HeldWindow>,
    target: Arc<AndroidSurfaceTarget>,
}

impl Lease {
    /// The `ANativeWindow*`: valid memory for as long as the lease, a surface that shows for as
    /// long as [`Lease::is_current`].
    pub fn window(&self) -> NonNull<c_void> {
        self.window.window
    }

    /// Which of the target's surfaces this is, from 1.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether the surface is still there. False: stop, and drop the lease now, for the UI thread
    /// may be waiting for that.
    pub fn is_current(&self) -> bool {
        let state = self.target.state();
        state.window.is_some() && state.generation == self.generation
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.target.state().leased = false;
        self.target.tell();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;

    const NOW: Duration = Duration::ZERO;
    const LONG: Duration = Duration::from_secs(20);
    /// Far less than `LONG`: who comes back within it was woken, and did not wait to the end.
    const WOKEN: Duration = Duration::from_secs(5);

    /// A window that counts its releases.
    fn window(released: &'static AtomicUsize) -> HeldWindow {
        unsafe fn release(count: NonNull<c_void>) {
            // SAFETY: the pointer is the `&'static AtomicUsize` below.
            unsafe { count.cast::<AtomicUsize>().as_ref() }.fetch_add(1, Ordering::SeqCst);
        }
        // SAFETY: a static outlives every window, and an atomic is shared freely.
        unsafe { HeldWindow::new(NonNull::from(released).cast(), release) }
    }

    fn counter() -> &'static AtomicUsize {
        Box::leak(Box::default())
    }

    #[test]
    fn a_handle_resolves_to_its_target_until_nobody_holds_it() {
        let target = AndroidSurfaceTarget::new();
        let other = AndroidSurfaceTarget::new();
        let surface = target.native_surface(1080, 608);
        assert_eq!(surface.kind, NativeSurfaceKind::AndroidSurface);
        assert_eq!(surface.handle, target.handle());
        assert!(surface.validate().is_ok());
        let resolved = AndroidSurfaceTarget::resolve(surface.handle).expect("held");
        assert!(Arc::ptr_eq(&resolved, &target));
        assert!(!Arc::ptr_eq(&resolved, &other));
        assert!(AndroidSurfaceTarget::resolve(0).is_none());
        drop(target);
        assert!(AndroidSurfaceTarget::resolve(surface.handle).is_some());
        drop(resolved);
        assert!(AndroidSurfaceTarget::resolve(surface.handle).is_none());
    }

    /// A session may start before its surface comes, and gets it when it does.
    #[test]
    fn an_engine_waits_for_the_surface() {
        let target = AndroidSurfaceTarget::new();
        assert!(target.acquire(NOW).is_none());
        assert!(target.is_live(), "worth asking again");
        let engine = {
            let target = Arc::clone(&target);
            std::thread::spawn(move || target.acquire(LONG).map(|lease| lease.generation()))
        };
        target.surface_created(window(counter()));
        assert_eq!(engine.join().unwrap(), Some(1));
    }

    /// Background and return: the lease goes stale at once, and the next one is another surface.
    #[test]
    fn each_surface_is_a_generation_of_its_own() {
        let released = counter();
        let target = AndroidSurfaceTarget::new();
        target.surface_created(window(released));
        let first = target.acquire(NOW).expect("a surface");
        assert_eq!(first.window(), NonNull::from(released).cast());
        assert!(first.is_current());
        assert!(!target.surface_destroyed(NOW), "still leased");
        assert!(!first.is_current());
        assert_eq!(released.load(Ordering::SeqCst), 0, "the lease holds it");

        target.surface_created(window(released));
        assert!(!first.is_current(), "a new surface is not the old one");
        assert!(target.acquire(NOW).is_none(), "one producer at a time");
        drop(first);
        assert_eq!(released.load(Ordering::SeqCst), 1);
        let second = target.acquire(NOW).expect("the new surface");
        assert_eq!(second.generation(), 2);
        assert!(second.is_current());
    }

    /// `surfaceDestroyed` returns only after the decoder is off the surface.
    #[test]
    fn destroying_waits_for_the_engine_to_let_go() {
        let target = AndroidSurfaceTarget::new();
        target.surface_created(window(counter()));
        let lease = target.acquire(NOW).expect("a surface");
        let (done, waited) = mpsc::channel();
        let ui = {
            let target = Arc::clone(&target);
            std::thread::spawn(move || done.send(target.surface_destroyed(LONG)).unwrap())
        };
        while lease.is_current() {
            std::thread::yield_now();
        }
        assert!(
            waited.recv_timeout(Duration::from_millis(30)).is_err(),
            "returned while the engine still had the surface"
        );
        drop(lease);
        assert_eq!(waited.recv_timeout(WOKEN), Ok(true), "nobody woke it");
        ui.join().unwrap();
    }

    /// Two engines, the next one waiting for the lease of the one before: letting go of it wakes the
    /// next one too.
    #[test]
    fn a_lease_that_is_dropped_wakes_the_engine_that_waits_for_it() {
        let target = AndroidSurfaceTarget::new();
        target.surface_created(window(counter()));
        let lease = target.acquire(NOW).expect("a surface");
        let (got, came) = mpsc::channel();
        let next = {
            let target = Arc::clone(&target);
            std::thread::spawn(move || got.send(target.acquire(LONG).is_some()).unwrap())
        };
        assert!(came.recv_timeout(Duration::from_millis(50)).is_err());
        drop(lease);
        assert_eq!(came.recv_timeout(WOKEN), Ok(true), "nobody woke it");
        next.join().unwrap();
    }

    /// An engine that hangs must not hang the UI thread.
    #[test]
    fn destroying_gives_up_on_an_engine_that_does_not_let_go() {
        let target = AndroidSurfaceTarget::new();
        target.surface_created(window(counter()));
        let _lease = target.acquire(NOW).expect("a surface");
        let started = Instant::now();
        assert!(!target.surface_destroyed(Duration::from_millis(20)));
        assert!(started.elapsed() < LONG);
    }

    /// A replaced player's target: its engine is told, gets nothing more, and a surface that comes
    /// late is not kept.
    #[test]
    fn a_retired_target_hands_out_nothing() {
        let released = counter();
        let target = AndroidSurfaceTarget::new();
        target.surface_created(window(released));
        let lease = target.acquire(NOW).expect("a surface");
        target.retire();
        assert!(!lease.is_current());
        assert!(!target.is_live());
        drop(lease);
        assert_eq!(released.load(Ordering::SeqCst), 1);
        assert!(target.acquire(LONG).is_none(), "at once, not after a wait");
        target.surface_created(window(released));
        assert!(target.acquire(NOW).is_none());
        assert_eq!(released.load(Ordering::SeqCst), 2);
        assert!(target.surface_destroyed(NOW));
    }

    #[test]
    fn retiring_wakes_an_engine_that_waits_for_a_surface() {
        const PATIENCE: Duration = Duration::from_secs(3);
        let target = AndroidSurfaceTarget::new();
        let (waits, started) = mpsc::channel();
        let engine = {
            let target = Arc::clone(&target);
            std::thread::spawn(move || {
                let from = Instant::now();
                waits.send(()).unwrap();
                assert!(target.acquire(PATIENCE).is_none());
                from.elapsed()
            })
        };
        started.recv().unwrap();
        // Until it is (almost surely) inside the wait; earlier would pass without a wake-up.
        std::thread::sleep(Duration::from_millis(50));
        target.retire();
        assert!(engine.join().unwrap() < PATIENCE);
    }

    /// Holds the process's one window flag for a test, and leaves it as it was. Also for a test that no
    /// other one's flag may wake.
    pub(crate) struct Window(#[allow(dead_code)] MutexGuard<'static, ()>);

    impl Window {
        pub(crate) fn take() -> Self {
            static ONE: Mutex<()> = Mutex::new(());
            Window(ONE.lock().unwrap_or_else(PoisonError::into_inner))
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            AndroidSurfaceTarget::set_window_on_screen(true);
        }
    }

    #[test]
    fn a_target_is_visible_with_its_view_placed_in_a_window_on_the_screen() {
        let _window = Window::take();
        let target = AndroidSurfaceTarget::new();
        for (on_screen, shown) in [(true, true), (true, false), (false, true), (false, false)] {
            AndroidSurfaceTarget::set_window_on_screen(on_screen);
            target.set_shown(shown);
            assert_eq!(
                target.is_visible(),
                on_screen && shown,
                "window on screen {on_screen}, view placed {shown}"
            );
        }
    }

    /// What an engine has to look at again is told once, with no lock held, and only to those who live.
    #[test]
    fn a_watcher_hears_of_every_change_and_may_look_at_once() {
        let _window = Window::take();
        let target = AndroidSurfaceTarget::new();
        let heard = Arc::new(AtomicUsize::new(0));
        let another: Arc<SurfaceWatcher> = Arc::new(|| {});
        let watcher: Arc<SurfaceWatcher> = {
            let (heard, target) = (Arc::clone(&heard), Arc::downgrade(&target));
            Arc::new(move || {
                // `state`, the list of watchers and that of targets are free, or this hangs.
                let target = target.upgrade().unwrap();
                target.watch(&another);
                target.is_visible();
                AndroidSurfaceTarget::resolve(target.handle()).unwrap();
                heard.fetch_add(1, Ordering::SeqCst);
            })
        };
        target.watch(&watcher);
        target.watch(&watcher);
        let told = |what: &str, times: usize| {
            assert_eq!(heard.swap(0, Ordering::SeqCst), times, "{what}");
        };
        target.set_shown(true);
        told("the view is placed", 1);
        target.set_shown(true);
        told("a layout that changes nothing", 0);
        AndroidSurfaceTarget::set_window_on_screen(false);
        told("the app is hidden", 1);
        AndroidSurfaceTarget::set_window_on_screen(false);
        told("nothing", 0);
        target.surface_created(window(counter()));
        told("a surface", 1);
        let lease = target.acquire(NOW).expect("a surface");
        told("the engine's own doing", 0);
        assert!(!target.surface_destroyed(NOW));
        told("it goes", 1);
        drop(lease);
        told("the lease is back", 1);
        target.retire();
        told("retired", 1);
        drop(watcher);
        target.surface_created(window(counter()));
        told("nobody", 0);
    }

    /// Leaving the app and coming back, in Android's order: the surface is the first to go and the
    /// last to come, and the view stays placed all along.
    #[test]
    fn the_surface_goes_before_the_app_is_hidden_and_comes_after_it_is_shown() {
        let _window = Window::take();
        let target = AndroidSurfaceTarget::new();
        target.set_shown(true);
        target.surface_created(window(counter()));
        let has_surface = || target.acquire(NOW).is_some();
        assert_eq!((target.is_visible(), has_surface()), (true, true));
        assert!(target.surface_destroyed(NOW));
        assert_eq!((target.is_visible(), has_surface()), (true, false), "gap");
        AndroidSurfaceTarget::set_window_on_screen(false);
        assert_eq!((target.is_visible(), has_surface()), (false, false));
        AndroidSurfaceTarget::set_window_on_screen(true);
        assert_eq!((target.is_visible(), has_surface()), (true, false), "gap");
        target.surface_created(window(counter()));
        assert_eq!((target.is_visible(), has_surface()), (true, true));
    }

    /// The next player's target does not take over that the last one's view was placed, and the
    /// last one's engine, on its way out, is not taken for one that should show something.
    #[test]
    fn a_new_target_has_no_view_placed_and_a_retired_one_never_again() {
        let _window = Window::take();
        let old = AndroidSurfaceTarget::new();
        old.set_shown(true);
        let new = AndroidSurfaceTarget::new();
        assert!(old.is_visible() && !new.is_visible());
        old.retire();
        new.set_shown(true);
        assert!(!old.is_visible() && new.is_visible());
        old.set_shown(true);
        assert!(!old.is_visible(), "a late word from the last layout");
    }

    #[test]
    fn an_empty_picture_is_no_picture() {
        let target = AndroidSurfaceTarget::new();
        assert_eq!(target.picture(), None);
        target.set_picture(1920, 1080);
        assert_eq!(target.picture(), Some((1920, 1080)));
        target.set_picture(0, 1080);
        assert_eq!(target.picture(), None);
    }
}
