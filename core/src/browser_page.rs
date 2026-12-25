//! What a browser's page is told when a session attaches or re-attaches (`shells/photon-web`,
//! `web/media.js`): the message, and what the connection details then say. Here rather than in the
//! browser crate, which builds for wasm alone, so that it is tested on every target.

use serde_json::{json, Value};

use crate::media_candidate::{CandidateEvent, PeerConnection, ReattachMode};
use crate::player::{IceServerConfig, MediaSession};
use crate::relay::BrowserIce;

/// One message for the page.
#[derive(Clone, PartialEq)]
pub struct PageOrder {
    pub message: Value,
    /// The connection details' summary of the served ICE server list, for policy.
    pub relays: CandidateEvent,
    /// For the diagnostic log: each address left out of the list, without the address.
    pub log: Vec<String>,
}

impl PageOrder {
    /// `message` with its `iceServers`. The served list never reaches the page as it came: one
    /// address a browser cannot read refuses the whole connection ([`BrowserIce`]).
    fn with_ice(mut message: Value, served: &[IceServerConfig]) -> Self {
        let ice = BrowserIce::new(served);
        message["iceServers"] = ice
            .servers
            .iter()
            .map(|server| {
                let mut entry = json!({ "urls": server.urls });
                if let Some(username) = &server.username {
                    entry["username"] = json!(username);
                }
                if let Some(credential) = &server.credential {
                    entry["credential"] = json!(credential);
                }
                entry
            })
            .collect();
        Self {
            message,
            relays: CandidateEvent::RelaysConfigured {
                relays: ice.summary,
            },
            log: ice.log,
        }
    }
}

/// The attach of `session` as the page's `generation`, signaling over `url`.
pub fn attach(generation: u32, url: &str, session: &MediaSession) -> PageOrder {
    let message = json!({
        "gen": generation,
        "url": url,
        "playout0Ms": session.stream.playout0_ms,
        // Coordinates minted for a session already launched: ask for offers on open
        // (CONNECT-SPEC step 8), as the web client does.
        "offers": if session.reattach {
            json!({ "video": true, "audio": true })
        } else {
            Value::Null
        },
        // Planned onto WebTransport (and claimed by this browser): the page connects there first
        // and falls back to the signaling above on its own (`web/wt.js`).
        "wt": session.webtransport.as_ref().map(|wt| json!({
            "url": wt.url,
            "token": wt.token,
            "sessionId": session.session_id.to_string(),
            "certHashes": wt.cert_hashes.iter().map(|(algorithm, value)| json!({
                "algorithm": algorithm,
                "value": value,
            })).collect::<Vec<_>>(),
        })),
    });
    PageOrder::with_ice(message, &session.signaling.ice_servers)
}

/// The re-attach of the page's `generation` over `url`, with fresh `servers`.
pub fn reattach(
    generation: u32,
    url: &str,
    servers: &[IceServerConfig],
    mode: ReattachMode,
) -> PageOrder {
    let message = json!({
        "gen": generation,
        "url": url,
        "rebuild": mode == ReattachMode::Rebuild,
        // Only the peers core names (`signaling.md`: a peer whose media never stopped is not asked
        // again); `Reattached` comes only when video stays in place.
        "offers": {
            "video": mode.requests(PeerConnection::Video),
            "audio": mode.requests(PeerConnection::Audio),
        },
    });
    PageOrder::with_ice(message, servers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::{SignalingCoordinates, StreamDescription, WebTransportCoordinates};
    use crate::relay::RelaySummary;

    fn servers(urls: &[&str]) -> Vec<IceServerConfig> {
        vec![IceServerConfig {
            urls: urls.iter().map(|url| (*url).to_owned()).collect(),
            username: Some("alice".into()),
            credential: Some("s3cret".into()),
        }]
    }

    fn session(ice_servers: Vec<IceServerConfig>) -> MediaSession {
        MediaSession {
            session_id: uuid::Uuid::nil(),
            signaling: SignalingCoordinates {
                url: "wss://host.example/v1/signal".into(),
                token: "token".into(),
                ice_servers,
            },
            stream: StreamDescription {
                width: 1280,
                height: 720,
                fps: 60,
                bitrate_kbps: 8000,
                codec: None,
                microphone_granted: false,
                rungs: Vec::new(),
                external_resize_supported: None,
                external_width: None,
                external_height: None,
                external_owner: None,
                render_width: None,
                render_height: None,
                ui_scale: None,
                playout0_ms: Some(40),
            },
            reattach: false,
            webtransport: None,
            advertised_codecs: Default::default(),
            udp_relays_only: false,
        }
    }

    /// An attach and a re-attach both give the page only the addresses a browser can read, and
    /// tell policy when there are none.
    #[test]
    fn the_page_is_given_only_what_a_browser_can_read() {
        let mixed = servers(&["turn:h.example:nonsense", "TURN://h.example"]);
        let bad = servers(&["turn:h.example:nonsense"]);
        let orders = |served: &[IceServerConfig]| {
            [
                attach(7, "wss://host/s", &session(served.to_vec())),
                reattach(7, "wss://host/s", served, ReattachMode::InPlace),
            ]
        };
        for order in orders(&mixed) {
            assert_eq!(
                order.message["iceServers"],
                json!([{ "urls": ["turn:h.example"], "username": "alice", "credential": "s3cret" }])
            );
            let relays = RelaySummary::default();
            assert_eq!(order.relays, CandidateEvent::RelaysConfigured { relays });
            assert_eq!(order.log, ["ICE server 1.1: skipped: no usable port"]);
        }
        for order in orders(&bad) {
            assert_eq!(order.message["iceServers"], json!([]));
            let relays = RelaySummary {
                unusable: Some(crate::relay::Unusable::Relays),
                ..Default::default()
            };
            assert_eq!(order.relays, CandidateEvent::RelaysConfigured { relays });
        }
    }

    /// The rest of both messages, as `web/media.js` reads them.
    #[test]
    fn the_messages_keep_the_pages_shape() {
        let mut session = session(Vec::new());
        assert_eq!(
            attach(7, "wss://host/s", &session).message,
            json!({ "gen": 7, "url": "wss://host/s", "iceServers": [], "playout0Ms": 40,
                    "offers": null, "wt": null })
        );
        session.reattach = true;
        session.webtransport = Some(WebTransportCoordinates {
            url: "https://host/wt".into(),
            token: "wt".into(),
            cert_hashes: vec![("sha-256".into(), "AA==".into())],
        });
        let message = attach(7, "wss://host/s", &session).message;
        assert_eq!(message["offers"], json!({ "video": true, "audio": true }));
        assert_eq!(
            message["wt"],
            json!({ "url": "https://host/wt", "token": "wt",
                    "sessionId": uuid::Uuid::nil().to_string(),
                    "certHashes": [{ "algorithm": "sha-256", "value": "AA==" }] })
        );
        for (mode, rebuild, video, audio) in [
            (ReattachMode::InPlace, false, false, false),
            (ReattachMode::Rebuild, true, true, true),
            (
                ReattachMode::RequestOffers {
                    video: false,
                    audio: true,
                },
                false,
                false,
                true,
            ),
        ] {
            assert_eq!(
                reattach(8, "wss://host/s", &[], mode).message,
                json!({ "gen": 8, "url": "wss://host/s", "iceServers": [], "rebuild": rebuild,
                        "offers": { "video": video, "audio": audio } })
            );
        }
    }
}
