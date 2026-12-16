//! A wake-up any thread can raise and the UI thread awaits: how a runtime's worker tells the view
//! it has published, so the view follows the new snapshot at once instead of at its next refresh
//! (`view::refresh`, every `VIEW_REFRESH`). A loader step then lights on the frame after its
//! signal, not up to a refresh later.
//!
//! Raises coalesce: however many come before the waiter runs, it wakes once and reads the latest
//! snapshot. std only, so any executor can await it (GPUI's foreground executor on the view).

use quasar_client_core::sync::Mutex;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, PoisonError};
use std::task::{Context, Poll, Waker};

#[derive(Clone, Default)]
pub struct Wake(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    raised: bool,
    waiter: Option<Waker>,
}

impl Wake {
    /// Wake the waiter, now or when it next waits. From any thread; never blocks for long.
    pub fn raise(&self) {
        let waiter = {
            let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            state.raised = true;
            state.waiter.take()
        };
        if let Some(waiter) = waiter {
            waiter.wake();
        }
    }

    /// Whether it was raised since it last resolved or was taken, and clear that: for a UI thread
    /// that looks instead of awaiting (the browser's, whose executor a worker cannot wake).
    pub fn take_raised(&self) -> bool {
        std::mem::take(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner).raised)
    }

    /// Resolves once raised since the last time it resolved.
    pub fn raised(&self) -> Raised {
        Raised(self.clone())
    }
}

/// [`Wake::raised`].
pub struct Raised(Wake);

impl Future for Raised {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut state = (self.0).0.lock().unwrap_or_else(PoisonError::into_inner);
        if std::mem::take(&mut state.raised) {
            Poll::Ready(())
        } else {
            state.waiter = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn poll(future: &mut Raised) -> Poll<()> {
        let mut cx = Context::from_waker(Waker::noop());
        Pin::new(future).poll(&mut cx)
    }

    #[test]
    fn a_raise_can_be_taken_without_waiting() {
        let wake = Wake::default();
        assert!(!wake.take_raised());
        wake.raise();
        wake.raise();
        assert!(wake.take_raised());
        assert!(!wake.take_raised());
    }

    #[test]
    fn a_raise_before_the_wait_is_kept_and_raises_coalesce() {
        let wake = Wake::default();
        let mut raised = wake.raised();
        assert_eq!(poll(&mut raised), Poll::Pending);
        wake.raise();
        wake.raise();
        assert_eq!(poll(&mut raised), Poll::Ready(()));
        assert_eq!(poll(&mut wake.raised()), Poll::Pending);
    }

    #[test]
    fn a_raise_from_another_thread_reaches_the_waiter() {
        let wake = Wake::default();
        let mut raised = wake.raised();
        assert_eq!(poll(&mut raised), Poll::Pending);
        let other = wake.clone();
        std::thread::spawn(move || other.raise()).join().unwrap();
        assert_eq!(poll(&mut raised), Poll::Ready(()));
    }
}
