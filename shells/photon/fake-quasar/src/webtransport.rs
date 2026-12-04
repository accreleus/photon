//! The `pyrowave` launch scenario (OF2-P): a real WebTransport agent per launch, streaming the
//! PyroWave golden fixtures, so an offline run plays Ultra-low latency end to end.
//!
//! The agent is core's scripted one (`quasar_client_core::webtransport::agent`): a loopback QUIC
//! listener with a 13-day self-signed P-256 leaf, whose hash the launch response names in
//! `cert_hashes`, exactly as a real control plane names its agent's. `pyrowave_pin_mismatch`
//! names another hash instead, for the client's fallback to WebRTC.

use std::sync::Mutex;

use base64::Engine;
use quasar_client_core::webtransport::agent::{self, AgentScript, AgentVideo, FakeAgent};
use serde_json::{json, Value};
use uuid::Uuid;

/// Three 320x192 frames, cycled (`core/testdata/pyrowave`, synthetic, MIT).
const FRAMES: [&[u8]; 3] = [
    include_bytes!("../../../../core/testdata/pyrowave/detail_320x192_hi.pwv1"),
    include_bytes!("../../../../core/testdata/pyrowave/flat_320x192_hi.pwv1"),
    include_bytes!("../../../../core/testdata/pyrowave/detail_320x192_lo.pwv1"),
];

fn video() -> AgentVideo {
    let mut frames = Vec::new();
    for file in FRAMES {
        let (_, f) = quasar_client_core::pyrowave::parse_pwv1(file).expect("a fixture");
        frames.push(f[0].to_vec());
    }
    AgentVideo::PyroWave {
        pwv1_header: FRAMES[0][..24].to_vec(),
        frames,
    }
}

/// The agents of this run's PyroWave launches, kept until the fake stops.
#[derive(Default)]
pub struct Agents {
    running: Mutex<Vec<FakeAgent>>,
}

impl Agents {
    /// Starts an agent for `session` and returns `transport_options`. With `pin_mismatch` the
    /// options pin a hash that is not the agent's certificate's (each byte inverted), so a client
    /// that pins refuses the handshake.
    pub fn launch(&self, session: Uuid, fps: u32, pin_mismatch: bool) -> Result<Value, String> {
        let token = format!("fake-transport-{}", session.simple());
        let mut script = AgentScript::new(&token, &session.to_string(), video());
        script.fps = fps.clamp(1, 240);
        // A second of host start-up before the first frame, so the loader (and its audio hold)
        // is on screen long enough to be seen, as it is against a real host.
        script.media_after = std::time::Duration::from_secs(1);
        let agent = agent::start(&tokio::runtime::Handle::current(), script, 0)?;
        let mut pinned = agent.cert_sha256;
        if pin_mismatch {
            for byte in pinned.iter_mut() {
                *byte = !*byte;
            }
        }
        let options = json!({"webtransport": {
            "url": agent.url(),
            "token": token,
            "expires_at": crate::routes::rfc3339(chrono::Utc::now() + chrono::Duration::minutes(1)),
            "cert_hashes": [{"algorithm": "sha-256",
                             "value": base64::engine::general_purpose::STANDARD.encode(pinned)}],
        }});
        self.running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(agent);
        Ok(options)
    }
}

/// A profile's `pyrowave` entry while the scenario is in force: available, picked explicitly.
pub fn profile_entry() -> Value {
    json!({"mode": "allow", "available": true, "reason": null, "auto": false, "auto_reason": null})
}

/// The session's `pyrowave` object for a launch that asked for it.
pub fn session_entry() -> Value {
    json!({"allowed": true, "reason": null, "wanted": true, "choice": "explicit",
           "auto_reason": null, "active": true, "used": true, "target_kbps": 200000,
           "switch_reason": "launch"})
}
