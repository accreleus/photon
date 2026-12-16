//! The WebTransport media path's rules on the page's thread (#23): core's sans-IO machine
//! (`quasar_client_core::webtransport::machine`), one per attached session, fed by `web/wt.js`.
//!
//! The page owns the connection (`WebTransport` exists only there): `wt.js` hands every
//! control-stream read and every datagram to these exports, and ticks them every few
//! milliseconds. What the machine asks for comes back through `globalThis.photonWt`: control
//! bytes and datagrams to send, whole access units and Opus packets to decode
//! (`web/wt-media.js`), the configuration, the round trip, and the close with its fallback
//! reason. Every protocol rule (handshake, reassembly, NACK, FEC, feedback, ping, silence) is the
//! machine's; this file only carries bytes across.

use std::cell::RefCell;
use std::collections::HashMap;

use quasar_client_core::timing::Instant;
use quasar_client_core::webtransport::machine::{Close, Machine, Output};
use serde_json::{json, Value};
use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = photonWt, js_name = sendControl)]
    fn js_send_control(generation: u32, bytes: &[u8]);
    #[wasm_bindgen(js_namespace = photonWt, js_name = sendDatagram)]
    fn js_send_datagram(generation: u32, bytes: &[u8]);
    #[wasm_bindgen(js_namespace = photonWt, js_name = configured)]
    fn js_configured(generation: u32, json: &str);
    #[wasm_bindgen(js_namespace = photonWt, js_name = unit)]
    fn js_unit(
        generation: u32,
        keyframe: bool,
        recovery: bool,
        config_id: u8,
        frame_seq: u16,
        ts_90khz: u32,
        capture_us: f64,
        data: &[u8],
    );
    #[wasm_bindgen(js_namespace = photonWt, js_name = audio)]
    fn js_audio(generation: u32, packet_seq: u16, ts_48khz: u32, capture_us: f64, data: &[u8]);
    #[wasm_bindgen(js_namespace = photonWt, js_name = pong)]
    fn js_pong(generation: u32, rtt_ms: f64);
    #[wasm_bindgen(js_namespace = photonWt, js_name = closed)]
    fn js_closed(generation: u32, json: &str);
}

thread_local! {
    /// The page's machines, by the bridge's generation. Page thread only.
    static MACHINES: RefCell<HashMap<u32, Machine>> = RefCell::new(HashMap::new());
}

/// Perform what a machine returned.
fn perform(generation: u32, outputs: Vec<Output>) {
    for output in outputs {
        match output {
            Output::Control(bytes) => js_send_control(generation, &bytes),
            Output::Datagram(bytes) => js_send_datagram(generation, &bytes),
            Output::Configured(ack) => {
                if let Ok(text) = serde_json::to_string(&ack) {
                    js_configured(generation, &text);
                }
            }
            Output::AccessUnit(unit) => js_unit(
                generation,
                unit.keyframe,
                unit.recovery,
                unit.config_id,
                unit.frame_seq,
                unit.ts_90khz,
                unit.capture_us as f64,
                &unit.data,
            ),
            Output::Audio(packet) => js_audio(
                generation,
                packet.packet_seq,
                packet.ts_48khz,
                packet.capture_us as f64,
                &packet.opus,
            ),
            Output::Pong { rtt, .. } => js_pong(generation, rtt.as_secs_f64() * 1000.0),
            Output::Closed(close) => {
                MACHINES.with(|machines| machines.borrow_mut().remove(&generation));
                js_closed(generation, &closed_json(&close).to_string());
            }
        }
    }
}

/// How a connection ended, for `wt.js`: the fallback reason (`null`: stop, do not fall back),
/// whether to retry the same token (`session_not_ready`), the close code a takeover or an ended
/// session means (as signaling's 4410 / 4404), and a cause for a person.
fn closed_json(close: &Close) -> Value {
    let code = match close {
        Close::Bye { reason } | Close::Refused { code: reason, .. } if reason == "taken_over" => {
            Some(4410)
        }
        Close::Bye { .. } | Close::Refused { .. } if close.fallback_reason().is_none() => {
            Some(4404)
        }
        _ => None,
    };
    json!({
        "fallback": close.fallback_reason(),
        "retry": close.retry_same_token(),
        "code": code,
        "protocol": matches!(close, Close::Protocol(_)),
        "cause": format!("{close:?}"),
    })
}

/// Run `f` on `generation`'s machine, if it is open, and perform what it returned.
fn with_machine(generation: u32, f: impl FnOnce(&mut Machine) -> Vec<Output>) {
    let outputs = MACHINES.with(|machines| {
        machines
            .borrow_mut()
            .get_mut(&generation)
            .map(f)
            .unwrap_or_default()
    });
    perform(generation, outputs);
}

/// A connection for `generation` is up: a new machine (any earlier one for it is dropped), and
/// the `hello` to write first.
#[wasm_bindgen]
pub fn photon_wt_open(generation: u32, token: &str, session_id: &str) -> Vec<u8> {
    let (machine, hello) = Machine::new(token, session_id, Instant::now());
    MACHINES.with(|machines| machines.borrow_mut().insert(generation, machine));
    hello
}

/// Bytes read from the control stream.
#[wasm_bindgen]
pub fn photon_wt_control(generation: u32, bytes: &[u8]) {
    let now = Instant::now();
    with_machine(generation, |m| m.control_bytes(bytes, now));
}

/// One datagram, as read.
#[wasm_bindgen]
pub fn photon_wt_datagram(generation: u32, bytes: &[u8]) {
    let now = Instant::now();
    with_machine(generation, |m| m.datagram(bytes, now));
}

/// The timers: every few milliseconds.
#[wasm_bindgen]
pub fn photon_wt_tick(generation: u32) {
    let now = Instant::now();
    with_machine(generation, |m| m.tick(now));
}

/// One `input.md` event (JSON). Presses and releases go on the control stream, continuous
/// input as a datagram; the input channel's own ping and pong do not travel here (§Ping and
/// pong: the control stream's carry the round trip).
#[wasm_bindgen]
pub fn photon_wt_input(generation: u32, text: &str) {
    let Ok(event) = serde_json::from_str::<Value>(text) else {
        return;
    };
    let kind = event.get("t").and_then(Value::as_str).unwrap_or_default();
    if matches!(kind, "ping" | "pong") {
        return;
    }
    let reliable = reliable_input(kind, &event);
    with_machine(generation, |m| m.input(event, reliable));
}

/// §Input on the control stream: every press or release (`k`, `mb`, a `gp` whose buttons
/// changed, a touch start or end) reliable; motion, scroll and axis-only pad changes may be lost.
fn reliable_input(kind: &str, event: &Value) -> bool {
    match kind {
        "mm" | "ma" | "ms" => false,
        "gp" => event.get("buttons").is_some() || event.get("b").is_some(),
        "t" | "touch" => !matches!(
            event.get("phase").and_then(Value::as_str),
            Some("move" | "m")
        ),
        _ => true,
    }
}

/// The decoder cannot use what it has: ask for a keyframe (`decode_error`, `late`).
#[wasm_bindgen]
pub fn photon_wt_keyframe(generation: u32, reason: &str) {
    let reason = match reason {
        "late" => "late",
        "loss" => "loss",
        "startup" => "startup",
        _ => "decode_error",
    };
    with_machine(generation, |m| m.keyframe_request(reason));
}

/// The decoder was reset or failed: `decoded` no longer holds.
#[wasm_bindgen]
pub fn photon_wt_decoder_reset(generation: u32) {
    with_machine(generation, |m| {
        m.decoder_reset();
        Vec::new()
    });
}

/// Close it: the `bye` goes out, then `closed`.
#[wasm_bindgen]
pub fn photon_wt_bye(generation: u32) {
    with_machine(generation, Machine::bye);
}

/// The connection died or the control stream ended.
#[wasm_bindgen]
pub fn photon_wt_transport_closed(generation: u32, why: &str) {
    with_machine(generation, |m| m.transport_closed(why));
}

/// The machine's figures, as JSON (`wt.js` folds them into the stream's health once a second).
#[wasm_bindgen]
pub fn photon_wt_stats(generation: u32) -> String {
    MACHINES.with(|machines| {
        machines.borrow().get(&generation).map_or_else(
            || "null".to_owned(),
            |m| {
                let s = m.stats();
                json!({
                    "datagrams": s.datagrams,
                    "bytes": s.bytes,
                    "audioPackets": s.audio_packets,
                    "rttMs": m.rtt().as_secs_f64() * 1000.0,
                    "nacks": s.access_units.nacks,
                    "lateFrames": s.access_units.late_frames,
                    "rebuilt": s.access_units.rebuilt_by_fec,
                })
                .to_string()
            },
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presses_go_reliable_and_motion_may_be_lost() {
        let event = |text: &str| serde_json::from_str::<Value>(text).unwrap();
        assert!(reliable_input("k", &event(r#"{"t":"k"}"#)));
        assert!(reliable_input("mb", &event(r#"{"t":"mb"}"#)));
        assert!(!reliable_input("mm", &event(r#"{"t":"mm"}"#)));
        assert!(!reliable_input("ms", &event(r#"{"t":"ms"}"#)));
    }
}
