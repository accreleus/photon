//! `std::time` with a clock that works in a browser.
//!
//! On `wasm32-unknown-unknown`, `std::time::Instant::now()` and `SystemTime::now()` panic ("time
//! not implemented on this platform"). `web-time` reads `performance.now()` and `Date.now()`
//! there, and is `std::time` itself on every other target. Core and the shell take their clock
//! from here (`scripts/check/check-core-wasm.sh` refuses std's `Instant` and `SystemTime`
//! elsewhere), so the same code runs natively and in the browser build (#23).
pub use std::time::{Duration, TryFromFloatSecsError};

#[cfg(not(target_family = "wasm"))]
pub use std::time::{Instant, SystemTime, SystemTimeError, UNIX_EPOCH};
#[cfg(target_family = "wasm")]
pub use web_time::{Instant, SystemTime, SystemTimeError, UNIX_EPOCH};
