use crate::metrics::MetricDistribution;
use crate::network::{NetworkControllerClass, NetworkProfile};
use quasar_client_core::media_candidate::{CandidateEvent, CandidateIdentity};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveryRecord {
    pub server_name: String,
    pub server_url: String,
    pub quasar_revision: String,
    pub protocol_revision: String,
    pub gstreamer_version: String,
    pub libnice_version: String,
    pub advertised_codecs: Vec<String>,
    pub configured_encoder: String,
    pub enabled_rungs: Vec<String>,
    pub audio_stack: String,
    pub microphone_enabled: bool,
    pub fec_enabled: bool,
    pub input_channel: String,
    pub ice_servers_present: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceIdentity {
    pub model: String,
    pub os: String,
    pub architecture: String,
    pub display: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamIdentity {
    pub profile_id: String,
    pub codec_signature: String,
    pub encoder_family: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveEncoder {
    pub family: String,
    pub factory: String,
    pub plugin_revision: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunEvidence {
    pub schema_version: u32,
    pub client_revision: String,
    pub candidate: CandidateIdentity,
    pub certifying: bool,
    pub fixture_pack: String,
    pub scenario: String,
    pub discovery: DiscoveryRecord,
    pub effective_encoder: EffectiveEncoder,
    pub device: DeviceIdentity,
    pub stream: StreamIdentity,
    pub network: NetworkProfile,
    pub network_controller: NetworkControllerClass,
    pub events: Vec<CandidateEvent>,
    pub metrics: Vec<MetricDistribution>,
    pub checks: Vec<String>,
    pub network_applied: bool,
    pub network_cleared: bool,
    pub cleanup_attempted: bool,
    pub cleanup_succeeded: bool,
}

pub fn write_runtime_evidence(
    root: &Path,
    file_stem: &str,
    evidence: &RunEvidence,
) -> Result<PathBuf, String> {
    let value = sanitized_evidence(evidence)?;
    fs::create_dir_all(root).map_err(|error| error.to_string())?;
    let path = root.join(format!("{file_stem}.json"));
    let bytes = serde_json::to_vec_pretty(&value).map_err(|error| error.to_string())?;
    fs::write(&path, bytes).map_err(|error| error.to_string())?;
    Ok(path)
}

pub fn sanitized_evidence(evidence: &RunEvidence) -> Result<Value, String> {
    sanitized(evidence)
}

/// Serialize anything through the same redactor the evidence file uses.
///
/// The live path prints a `LiveReport`, which *contains* a `RunEvidence` but is not one, and
/// printing it directly walked straight past [`redact`]. One entry point for both, so a new
/// wrapper type cannot quietly reintroduce that.
pub fn sanitized<T: Serialize>(value: &T) -> Result<Value, String> {
    let mut value = serde_json::to_value(value).map_err(|error| error.to_string())?;
    redact(&mut value);
    Ok(value)
}

pub fn is_certifying(identity: &CandidateIdentity) -> bool {
    matches!(identity, CandidateIdentity::Live { .. })
}

pub fn redact(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if map.get("type").and_then(Value::as_str) == Some("diagnostic") {
                if let Some(message) = map.get_mut("message") {
                    *message = Value::String("<redacted>".into());
                }
            }
            for (key, child) in map {
                let normalized = key.to_ascii_lowercase();
                if is_secret_key(&normalized) {
                    *child = Value::String("<redacted>".into());
                } else {
                    redact(child);
                }
            }
        }
        Value::Array(values) => values.iter_mut().for_each(redact),
        Value::String(text) if looks_sensitive(text) => {
            *text = "<redacted>".into();
        }
        _ => {}
    }
}

fn is_secret_key(key: &str) -> bool {
    [
        "token",
        "password",
        "credential",
        "fingerprint",
        "authorization",
        "candidate_address",
        "ip_address",
        "server_url",
    ]
    .iter()
    .any(|secret| key.contains(secret))
}

fn looks_sensitive(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.starts_with("bearer ")
        || lower.contains("token=")
        || lower.contains("ice-pwd:")
        || lower.contains("a=fingerprint:")
        || lower.contains("candidate:")
        || contains_ipv4(value)
        || contains_ipv6(value)
        || contains_mdns(value)
}

fn contains_ipv4(value: &str) -> bool {
    value
        .split(|character: char| !(character.is_ascii_digit() || character == '.'))
        .any(|part| {
            let octets: Vec<_> = part.split('.').collect();
            octets.len() == 4
                && octets
                    .iter()
                    .all(|octet| !octet.is_empty() && octet.parse::<u8>().is_ok())
        })
}

fn contains_ipv6(value: &str) -> bool {
    value
        .split(|character: char| !(character.is_ascii_hexdigit() || character == ':'))
        .any(|part| part.contains(':') && part.parse::<std::net::Ipv6Addr>().is_ok())
}

fn contains_mdns(value: &str) -> bool {
    value.split_whitespace().any(|part| {
        part.trim_matches(|character: char| {
            !character.is_ascii_alphanumeric() && character != '.' && character != '-'
        })
        .to_ascii_lowercase()
        .ends_with(".local")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn runtime_redaction_removes_nested_transport_secrets() {
        let mut value = json!({
            "signaling": {"token": "abc", "url": "wss://rig/signal?token=abc"},
            "turn": [{"credential": "secret"}],
            "server_url": "https://10.0.0.5:8443",
            "candidate": "candidate:1 1 UDP 1 10.0.0.5 5000 typ host",
            "diagnostic": {"message": "peer was 10.0.0.5 before failure"},
            "ipv6": "peer [fd00::1]:5000",
            "mdns": "peer workstation-abc.local failed",
            "query": "wss://host/signal?x=1&token=secret",
            "diagnostic_safe": {"type": "diagnostic", "message": "ordinary unstructured text"},
            "ice_servers_present": true
        });
        redact(&mut value);
        assert_eq!(value["signaling"]["token"], "<redacted>");
        assert_eq!(value["signaling"]["url"], "<redacted>");
        assert_eq!(value["turn"][0]["credential"], "<redacted>");
        assert_eq!(value["server_url"], "<redacted>");
        assert_eq!(value["candidate"], "<redacted>");
        assert_eq!(value["diagnostic"]["message"], "<redacted>");
        assert_eq!(value["ipv6"], "<redacted>");
        assert_eq!(value["mdns"], "<redacted>");
        assert_eq!(value["query"], "<redacted>");
        assert_eq!(value["diagnostic_safe"]["message"], "<redacted>");
        assert_eq!(value["ice_servers_present"], true);
    }
}
