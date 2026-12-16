//! `std::sync::{Mutex, RwLock}` that never block a browser page's thread (#23).
//!
//! In the threaded browser build (feature `web-threads`), a lock shared with a worker thread
//! (the player, the artwork decoders, the storage queue) can be contended on the page's thread.
//! std's lock then waits with `memory.atomic.wait32`, which a browser refuses on its page thread:
//! the module traps ("Atomics.wait cannot be called in this context"). On the page thread these
//! spin on `try_lock` instead; every critical section here is short, so the spin is too (bounded:
//! past two seconds it panics, and the page falls back to the classic view). A `Condvar` wait
//! still blocks: never wait on one on the page's thread. Worker threads, and every native build,
//! use std's own locks.
//!
//! The guards are std's, so `std::sync::Condvar` works with them as before. Core and the shell
//! take their locks from here (`scripts/check/check-core-wasm.sh` refuses std's elsewhere).
#[cfg(not(all(target_family = "wasm", feature = "web-threads")))]
pub use std::sync::{Mutex, RwLock};

#[cfg(all(target_family = "wasm", feature = "web-threads"))]
pub use page::{Mutex, RwLock};

#[cfg(all(target_family = "wasm", feature = "web-threads"))]
mod page {
    use std::fmt;
    use std::sync::{
        LockResult, MutexGuard, RwLockReadGuard, RwLockWriteGuard, TryLockError, TryLockResult,
    };

    std::thread_local! {
        /// Whether this thread is the page's (the one with a `window`): it may not block.
        static PAGE_THREAD: bool = web_sys::window().is_some();
    }

    fn on_page_thread() -> bool {
        PAGE_THREAD.with(|page| *page)
    }

    /// The longest the page's thread spins for one lock. Every critical section shared with it is
    /// short; a lock held this long is a deadlock (its holder waits on something only the page's
    /// thread does, or this thread holds it already), and a panic (the bootstrap falls back to the
    /// classic view) beats a frozen tab.
    const SPIN_LIMIT: crate::timing::Duration = crate::timing::Duration::from_secs(2);

    /// Spin on `attempt` until it stops answering `WouldBlock`.
    #[track_caller]
    fn spin<G>(mut attempt: impl FnMut() -> TryLockResult<G>) -> LockResult<G> {
        let started = crate::timing::Instant::now();
        let mut tries: u32 = 0;
        loop {
            match attempt() {
                Ok(guard) => return Ok(guard),
                Err(TryLockError::Poisoned(poisoned)) => return Err(poisoned),
                Err(TryLockError::WouldBlock) => {
                    std::hint::spin_loop();
                    tries = tries.wrapping_add(1);
                    // Read the clock now and then, not on every turn.
                    if tries % 1024 == 0 && started.elapsed() > SPIN_LIMIT {
                        panic!(
                            "a lock was held for over {SPIN_LIMIT:?} while the page's thread waited \
                             for it (at {})",
                            std::panic::Location::caller()
                        );
                    }
                }
            }
        }
    }

    /// `std::sync::Mutex`, spinning on the page's thread.
    #[derive(Default)]
    pub struct Mutex<T: ?Sized>(std::sync::Mutex<T>);

    impl<T> Mutex<T> {
        pub const fn new(value: T) -> Self {
            Mutex(std::sync::Mutex::new(value))
        }

        pub fn into_inner(self) -> LockResult<T> {
            self.0.into_inner()
        }
    }

    impl<T: ?Sized> Mutex<T> {
        #[track_caller]
        pub fn lock(&self) -> LockResult<MutexGuard<'_, T>> {
            if on_page_thread() {
                spin(|| self.0.try_lock())
            } else {
                self.0.lock()
            }
        }

        pub fn try_lock(&self) -> TryLockResult<MutexGuard<'_, T>> {
            self.0.try_lock()
        }

        pub fn get_mut(&mut self) -> LockResult<&mut T> {
            self.0.get_mut()
        }

        pub fn is_poisoned(&self) -> bool {
            self.0.is_poisoned()
        }

        pub fn clear_poison(&self) {
            self.0.clear_poison();
        }
    }

    impl<T> From<T> for Mutex<T> {
        fn from(value: T) -> Self {
            Mutex::new(value)
        }
    }

    impl<T: ?Sized + fmt::Debug> fmt::Debug for Mutex<T> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            self.0.fmt(f)
        }
    }

    /// `std::sync::RwLock`, spinning on the page's thread.
    #[derive(Default)]
    pub struct RwLock<T: ?Sized>(std::sync::RwLock<T>);

    impl<T> RwLock<T> {
        pub const fn new(value: T) -> Self {
            RwLock(std::sync::RwLock::new(value))
        }

        pub fn into_inner(self) -> LockResult<T> {
            self.0.into_inner()
        }
    }

    impl<T: ?Sized> RwLock<T> {
        #[track_caller]
        pub fn read(&self) -> LockResult<RwLockReadGuard<'_, T>> {
            if on_page_thread() {
                spin(|| self.0.try_read())
            } else {
                self.0.read()
            }
        }

        #[track_caller]
        pub fn write(&self) -> LockResult<RwLockWriteGuard<'_, T>> {
            if on_page_thread() {
                spin(|| self.0.try_write())
            } else {
                self.0.write()
            }
        }

        pub fn try_read(&self) -> TryLockResult<RwLockReadGuard<'_, T>> {
            self.0.try_read()
        }

        pub fn try_write(&self) -> TryLockResult<RwLockWriteGuard<'_, T>> {
            self.0.try_write()
        }

        pub fn get_mut(&mut self) -> LockResult<&mut T> {
            self.0.get_mut()
        }

        pub fn is_poisoned(&self) -> bool {
            self.0.is_poisoned()
        }

        pub fn clear_poison(&self) {
            self.0.clear_poison();
        }
    }

    impl<T> From<T> for RwLock<T> {
        fn from(value: T) -> Self {
            RwLock::new(value)
        }
    }

    impl<T: ?Sized + fmt::Debug> fmt::Debug for RwLock<T> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            self.0.fmt(f)
        }
    }
}
