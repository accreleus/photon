//! A replaced or closed player runtime, parked with the layer its media engine was given.
//!
//! The engine holds that layer's address unretained, and it is reachable for as long as anything
//! holds the runtime: the worker (until its teardown ends), the runtime's `PresentSink`, and any
//! `Rc` clone a rendered callback captured (`launch`, `end_session`), which lives until the next
//! frame. So a retired runtime is reaped only when its worker has finished **and** nothing else
//! holds it; only then may the layer go.
//!
//! Retiring starts with the runtime's game input ([`retire_with`]): it is detached, and the pointer
//! unlocked, before the runtime is taken from the view.

use std::cell::RefCell;
use std::rc::Rc;

/// Retire the live runtime, game input first: `detach` runs first (unlocking the pointer and
/// dropping the input path to that runtime's engine) before the runtime is taken and parked, so
/// the cursor is given back and no input reaches an engine being torn down or the runtime
/// installed next. `detach` runs even when no runtime is live.
pub fn retire_with<R: ?Sized>(
    detach: impl FnOnce(),
    live: &RefCell<Option<Rc<R>>>,
    park: impl FnOnce(Rc<R>),
) {
    detach();
    let runtime = live.borrow_mut().take();
    if let Some(runtime) = runtime {
        park(runtime);
    }
}

/// What the reap rule asks of a runtime.
pub trait Finishes {
    /// Whether the worker has finished. Never blocks.
    fn is_finished(&self) -> bool;
}

/// A retired runtime and the layer its engine was given.
pub struct Retiring<R: ?Sized, L> {
    // Field order is drop order: the runtime (and with it the engine) goes before its layer.
    runtime: Rc<R>,
    _layer: L,
}

impl<R: Finishes + ?Sized, L> Retiring<R, L> {
    pub fn new(runtime: Rc<R>, layer: L) -> Self {
        Self {
            runtime,
            _layer: layer,
        }
    }

    pub fn runtime(&self) -> &R {
        &self.runtime
    }

    /// The worker has finished and no other `Rc` holds the runtime.
    pub fn can_reap(&self) -> bool {
        Rc::strong_count(&self.runtime) == 1 && self.runtime.is_finished()
    }
}

/// Drop the retired runtimes that can be reaped, each with its layer. Never blocks.
pub fn reap<R: Finishes + ?Sized, L>(retiring: &mut Vec<Retiring<R, L>>) {
    retiring.retain(|entry| !entry.can_reap());
}
