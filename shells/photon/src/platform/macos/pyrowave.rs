//! The PyroWave decoder piece (OF2-P, `docs/spec/photon-pyrowave-webtransport.md`): core's Metal
//! decoder (`quasar_client_core::pyrowave::metal`), which core's engine runs on a WebTransport
//! session and presents through the same `CAMetalLayer` as WebRTC's frames. The decoder and the
//! transport are compiled in with this backend only (`platform-macos` turns on core's
//! `webtransport` feature); the wire format, reassembly and the WebTransport client stay shared in
//! core.
//!
//! Ready when core's `WEBTRANSPORT_CLAIMS` switch is on **and** the decoder's pipelines build on
//! this Mac's GPU (`capability::webtransport_ready`), the same condition under which the
//! capability report claims WebTransport. Probed once.

use std::sync::OnceLock;

use crate::device::PyroWaveDecoder;

/// What decodes PyroWave here.
pub fn decoder() -> PyroWaveDecoder {
    static PROBED: OnceLock<PyroWaveDecoder> = OnceLock::new();
    *PROBED.get_or_init(|| {
        let decoder = if quasar_client_core::capability::webtransport_ready() {
            PyroWaveDecoder::Metal
        } else {
            PyroWaveDecoder::NotYet
        };
        crate::log_line!("photon: PyroWave decoder: {decoder:?}");
        decoder
    })
}
