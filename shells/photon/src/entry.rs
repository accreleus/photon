//! What every `extern "C"` entry point a host calls (`apple-mobile`'s C ABI) runs its body in.
//!
//! A panic may not unwind across `extern "C"`: the runtime aborts the process instead. So each
//! entry point's body runs in [`guarded`], which catches a panic, logs it (through `log_line!`, which
//! cannot itself panic) and returns the entry point's fallback value, and the host carries on.

use std::any::Any;
use std::panic::{self, AssertUnwindSafe};

/// Run `body`; if it panics, log the panic as from `entry` and return `fallback`.
///
/// `AssertUnwindSafe`: after a caught panic the entry point returns its fallback and the next call
/// starts afresh; GPUI's and the model's `RefCell` borrows are released by the unwind.
pub fn guarded<R>(entry: &str, fallback: R, body: impl FnOnce() -> R) -> R {
    match panic::catch_unwind(AssertUnwindSafe(body)) {
        Ok(value) => value,
        Err(panic) => {
            crate::log_line!(
                "photon: {entry} panicked ({}); the panic was stopped at the C boundary",
                message(panic.as_ref())
            );
            fallback
        }
    }
}

fn message(panic: &(dyn Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("no message")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body that panics comes back as the fallback, through an `extern "C"` function as the
    /// host calls it; one that does not returns its value.
    #[test]
    fn a_panic_stops_at_the_c_boundary() {
        extern "C" fn entry(panics: bool) -> i32 {
            guarded("entry", -1, || {
                if panics {
                    let empty: Vec<i32> = Vec::new();
                    return empty[0];
                }
                7
            })
        }
        assert_eq!(entry(false), 7);
        assert_eq!(entry(true), -1);
    }
}
