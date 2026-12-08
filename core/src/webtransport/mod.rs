//! The WebTransport media client (`protocol/transport-webtransport.md`, `wt_proto` 1, with
//! PyroWave per `codec-pyrowave.md`). The plan of record is
//! `docs/spec/photon-pyrowave-webtransport.md`.
//!
//! The pure parts compile everywhere and are unit-tested without a network: the wire format
//! ([`wire`]), the PyroWave packing ([`packing`]) and receiver ([`pyrowave_rx`]), access-unit
//! reassembly with NACK and FEC ([`reassembly`]), receiver feedback ([`feedback`]), the audio
//! de-duplication ([`audio`]), and the connection's rules without the connection ([`machine`]: a
//! sans-IO state machine for a client that owns its I/O, the browser build). The connection
//! itself ([`trust`], [`session`]) needs the
//! `webtransport` feature; the scripted agent fake-quasar serves ([`agent`]) needs
//! `webtransport-agent`.

pub mod audio;
pub mod feedback;
pub mod machine;
pub mod packing;
pub mod pyrowave_rx;
pub mod reassembly;
pub mod wire;

#[cfg(feature = "webtransport")]
pub mod session;
#[cfg(feature = "webtransport")]
pub mod trust;

#[cfg(feature = "webtransport-agent")]
pub mod agent;

/// Whether the scripted agent ([`agent`]: self-signed certificates, scripted streams) is
/// compiled into this build. A shell that ships asserts it is not in a release build.
pub const AGENT_COMPILED: bool = cfg!(feature = "webtransport-agent");
