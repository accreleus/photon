//! `std::thread` with threads a browser can start (#23).
//!
//! On `wasm32-unknown-unknown`, `std::thread::spawn` fails ("operation not supported on this
//! platform"). `wasm_thread` starts a Web Worker over the module's shared memory instead, with
//! std's API, so the browser build (built with atomics, `shells/photon-web`) runs the same
//! worker threads as a native one. Everywhere else this is `std::thread` itself.
//!
//! [`recv_timeout`] replaces `Receiver::recv_timeout`, whose deadline reads std's clock (which
//! panics in a browser).
//!
//! Without feature `web-threads` (a plain `cargo check --target wasm32-unknown-unknown`) the
//! browser build gets std's, whose `spawn` fails at run time.
#[cfg(not(all(target_family = "wasm", feature = "web-threads")))]
pub use std::thread::*;
#[cfg(all(target_family = "wasm", feature = "web-threads"))]
pub use wasm_thread::*;

use std::sync::mpsc::{Receiver, RecvTimeoutError};

use crate::timing::Duration;

/// `rx.recv_timeout(timeout)`. In a browser it polls (`try_recv`, then a sleep of at most 2 ms,
/// an atomics wait inside a worker) up to a deadline on the browser clock. Never call it on a
/// browser's main thread, which may not block.
pub fn recv_timeout<T>(
    rx: &Receiver<T>,
    timeout: Duration,
) -> std::result::Result<T, RecvTimeoutError> {
    #[cfg(not(target_family = "wasm"))]
    {
        rx.recv_timeout(timeout)
    }
    #[cfg(target_family = "wasm")]
    {
        use std::sync::mpsc::TryRecvError;
        let Some(deadline) = crate::timing::Instant::now().checked_add(timeout) else {
            return rx.recv().map_err(|_| RecvTimeoutError::Disconnected);
        };
        loop {
            match rx.try_recv() {
                Ok(value) => return Ok(value),
                Err(TryRecvError::Disconnected) => return Err(RecvTimeoutError::Disconnected),
                Err(TryRecvError::Empty) => {}
            }
            let now = crate::timing::Instant::now();
            if now >= deadline {
                return Err(RecvTimeoutError::Timeout);
            }
            std::thread::sleep((deadline - now).min(Duration::from_millis(2)));
        }
    }
}

/// `std::process::id()`, or 0 in a browser, which has no process id (std's panics there).
pub fn process_id() -> u32 {
    #[cfg(not(target_family = "wasm"))]
    {
        std::process::id()
    }
    #[cfg(target_family = "wasm")]
    {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn recv_timeout_returns_a_value_or_times_out() {
        let (tx, rx) = mpsc::channel();
        tx.send(7).unwrap();
        assert_eq!(recv_timeout(&rx, Duration::from_millis(1)), Ok(7));
        assert_eq!(
            recv_timeout(&rx, Duration::from_millis(1)),
            Err(RecvTimeoutError::Timeout)
        );
        drop(tx);
        assert_eq!(
            recv_timeout(&rx, Duration::from_millis(1)),
            Err(RecvTimeoutError::Disconnected)
        );
    }
}
