//! Bench mode: read the `quasar-benchapp` marker out of decoded frames and turn it into
//! glass-to-glass and input-to-photon (plan §5, Phase 2; the web client's `?bench=1`,
//! `web/src/bench/benchController.ts` in quasar).
//!
//! The bench app paints a marker into every frame it renders ([`marker`]): its frame index, the
//! host's wall clock just before render, and a pulse it lights when it sees input. A client that
//! reads it back from the frame it is about to present knows:
//!
//! - **glass-to-glass** (`g2g`): present time + the client→host clock offset − the marker's host
//!   time. It ends where this client measures "present" (see the engine's tap for where that is),
//!   so it covers the app's render, capture, encode, network, decode and the client's queue.
//!   Without a measured clock offset the difference is raw and `offset_unknown` says so.
//! - **input-to-photon** (`i2p`): a key sent through the input channel, to the first frame whose
//!   marker shows the echo pulse rising. Both ends are this client's clock, so it carries no
//!   offset error.
//!
//! The pieces: [`BenchMeter`] (pure: frames in, one [`BenchWindow`] per second out, a
//! [`BenchReport`] on demand), and [`BenchTap`], the meter behind a lock that a media engine is
//! handed (`CandidateCommand::SetBenchTap`) and feeds from its decode thread, and that the shell
//! reads. The windows also go to the server as `bench.window` trace events.

pub mod marker;
mod meter;

pub use meter::{
    BenchMeter, BenchReport, BenchTap, BenchWindow, Crop, Percentiles, FULL_SEARCH_MIN_INTERVAL_MS,
    I2P_TIMEOUT_MS, REACQUIRE_AFTER_FAILURES, SEARCH_FRACTION, SEARCH_MIN_PX, WINDOW_MS,
};
