# Protocol delta: Photon pin vs Quasar origin/integration/0.6

## 1. Revisions
- Photon pin: quasar-protocol 14bc428 (2026-08-31, "point every address at the accreleus org"; protocol.pin = git-14bc428, submodule describe p9-02-118-g14bc428).
- Quasar origin/integration/0.6 (tip 2026-11-14) pins submodule `protocol` at ab2f4ac (2026-11-14, merge of PR #44, amendment 69). This is also protocol main tip.
- 14bc428 is an ancestor of ab2f4ac: 233 commits. 10 files changed, +17026/-1329. About 3 months. Roughly amendments 45 to 69.
- Files: control-api.md +6.5k lines, openapi.yaml (+6k, 189 vs 138 operations), agent-api.md +2.6k, schema.md +1.7k, signaling.md +247, NEW codec-pyrowave.md, NEW transport-webtransport.md, NEW proposals/rh05-home-hold.md. native-client.md and input.md essentially unchanged (input.md 1 line).

## 2. Contract changes
REST (openapi path diff): 51 operations ADDED, 0 removed (no path deleted).
- Added, user-facing: POST /v1/sessions/{id}/transport-token (WebTransport coordinates; 409 transport_unavailable for webrtc sessions), GET /v1/me/play-history, GET+PATCH /v1/me/region-input (amend 49), PUT /v1/me/steam-warm.
- Added, admin/agent only (irrelevant to a player client): compat-tools (amend 56), host enrollments, host policy/idle-apply/images cleanup/readiness overrides, platform apply/releases/webhook (amend 48), storage home-claims, app placement, host webtransport, agent publish-permit.
- Changed behaviour on endpoints Photon uses:
  - Amend 50: POST /v1/auth/login, /v1/auth/register, POST /v1/me/password refused over plain HTTP with 403 forbidden. Sign-in works only over TLS (control plane's own HTTPS port or a named proxy). NOTE: Photon dev/LAN flows over http:// would break.
  - POST /v1/sessions: new optional request `transport` ("webrtc"|"webtransport"); response gains transport / transport_reason / transport_options. Launch profile gains `transport` (incl. `default`, amend 61). Instance default_transport defaults to webrtc, so no session's transport changes on upgrade. WT is only chosen if the device probe (capabilities) says webtransport.available && datagrams && webcodecs; otherwise falls back to webrtc with transport_reason device_no_webtransport.
  - GET /v1/me/profiles: launch profiles gain codec `pyrowave` (amend 55/58). pyrowave is never a session's stream.codec. PyroWave implies WebTransport; a webrtc-only client is not offered it (reason device_no_webgpu / not_webtransport).
  - Steam library sharing (amend 53/60/62), Hot Loading (59), entitlement sweep stopping sessions (amend ~35-40), session state_detail / error_message wording: additive or server-side.
  - Mid-session PATCH /v1/sessions/{id}/pyrowave was proposed then withdrawn from 0.6 (not in openapi).
Signaling (/v1/signal WebSocket, signaling.md): NO new message types, no new close codes except usage notes.
- Frames still offer/answer/ice/restart_ice/error/bye with pc: "video"|"audio".
- Amend 27: host may send MORE than one `offer` per pc (after restart_ice, or when a "new peer" attaches). Client must apply every offer to the existing PeerConnection, serialise, newer supersedes. Mic m-line is in every audio offer or none.
- restart_ice: host does NOT really restart ICE (same creds, no new candidates); it is only a way to ask for an offer. Reload/close of PeerConnections ends the session (grace 1s); loss without close keeps session 120 s.
- New rule: signaling loss with media intact => re-mint token, reopen WS, keep PCs, MUST NOT send restart_ice. 4401/4404/4410 end in-place re-attach.
- Amend 29/30/43: answer MUST carry a=fingerprint (sha-256 lower-case, colon-separated upper-hex) per non-inactive m-section; host verifies the DTLS cert against it. If it mismatches or is missing, media flows but the "input" DataChannel, mic and RTCP feedback are silently dropped. Applies from host built with GStreamer 1.28.8 / quasar#569.
- Amend 42: `error` frame gains optional `code` (takeover_abandoned, takeover_rate_limited) and `pc`. Amend 54: error code `taken_over` then WS closes 4410. /v1/signal refuses WT transport tokens with 4401. All additive; `code` is an open string.
Version/compat negotiation: ALREADY PRESENT at the pin. X-Quasar-Client-Version: MAJOR.MINOR.PATCH header, 426 with min_client_version / latest_client_version, plus contract_version on login; absent header = no gate. This text exists in control-api.md at 14bc428 too (grep: 8 min_client_version hits). Photon core already parses the 426 (core/src/control/error.rs). No per-message protocol version in signaling. There is no new handshake in the delta.
Client capability / kind declaration: POST /v1/me/devices `capabilities` blob (native-client.md, report_version 1, client_version, os, decode caps). native-client.md unchanged since the pin. The server consults the fresh probe for WT eligibility and PyroWave. No explicit client_kind enum; "native" is just the shape of the report.
Auth: bearer tokens unchanged except the TLS-only rule (amend 50). Host enrollment token reworked (ENROLLMENT_TOKEN retired; admin-only).
New whole transport (not signaling): transport-webtransport.md + codec-pyrowave.md (WebTransport datagrams, PyroWave wavelet codec, WebGPU decode, stats keys wt_*). Fully optional for a WebRTC client.

## 3. Verdict for current Photon core
Photon core calls only: /v1/auth/login|logout, /v1/me, /v1/me/{devices,profiles,highlights,favourites/{id},password}, /v1/apps(/{id}), /v1/sessions (POST/GET/DELETE), /v1/sessions/{id}/{signaling-token,stats,swap}, /v1/signal, plus /v1/admin/* helpers. Every one of these still exists in ab2f4ac with no removal.
- Probably works as built against a 0.6 server with default config: all used endpoints exist; default_transport=webrtc so launches stay WebRTC; codegen (scripts/codegen/postprocess-api.py) adds an Unknown(String) variant to generated enums, so new enum values (e.g. `pyrowave` in profile codec) should not fail deserialization. I confirmed the Unknown-variant mechanism exists in generated.rs (CatalogCodec). I did NOT run a live test.
- Likely/possible breakers (need a check against a real 0.6 instance, I did not run one):
  1. HTTP-only login (amend 50): 403 forbidden on login/register/password over plain HTTP. Hard break for http:// LAN URLs unless a TLS proxy or the control plane's HTTPS port is used. Photon needs to handle 403 forbidden distinct from bad credentials.
  2. SDP answer a=fingerprint (amend 29/30): if Photon's webrtc stack (gst webrtcbin) emits a proper RFC 8122 fingerprint, fine. Otherwise the input DataChannel silently dies. Check the format (lower-case sha-256, colon upper-hex). Photon's wire.rs/signaling.rs does not itself build the SDP.
  3. Multiple offers per pc (amend 27) and restart_ice semantics: Photon's reconnect logic (wire.rs RestartIce, signaling.rs) must tolerate repeat offers, not rebuild PCs on loss-with-media, and not send restart_ice on in-place re-attach. wire.rs SignalingFrame::Error has only `message`, so `code`/`pc` are dropped (serde ignores unknown fields, so no error, but takeover/taken_over(4410) handling would be missing).
  4. SignalingFrame::Error lacks `code`: `taken_over` is only recognisable through close code 4410.
  5. No WebTransport/PyroWave support in Photon (grep for webtransport in core/src hits only HttpTransport trait): Photon will never get the lowest-latency path. Needs to NOT claim webtransport in its capabilities report (otherwise the server would pick WT and Photon would fail), which is the default today.
- Not breaking: all admin additions, the new /me endpoints, and the version gate (already implemented).

## 4. Codegen / multi-platform
- quasar-protocol itself has NO generated artifacts and no codegen config: only prose .md contracts + one hand-curated openapi.yaml (OpenAPI 3.1, 189 ops, "faithful rendering of control-api.md", drift-tested in the quasar repo). Signaling and agent/WebTransport protocols are prose only, with no JSON Schema/AsyncAPI. So only the REST layer is machine-readable.
- Photon generates its own Rust models: scripts/codegen/gen-api.sh -> extract-openapi-schemas.py + postprocess-api.py (adds Unknown variants) -> core/src/api/generated.rs (progenitor/typify-style types). Signaling frames (wire.rs, signaling.rs) and DataChannel input (input.rs) are hand-written Rust.
- Platform strategy already in Photon: one Rust core with UniFFI bindings (uniffi-bindgen bin in core/Cargo.toml) consumed by Swift shells (shells/macos|ios|tvos|linux). UniFFI also supports Kotlin, so a Kotlin shell can reuse the same Rust core with generated.rs; no separate Kotlin/Swift REST codegen is needed or offered upstream. If someone wanted native types per language, openapi.yaml (3.1) could feed openapi-generator for Swift/Kotlin, but the web-style type arrays like `type: [string, "null"]` need 3.1-capable tools.
- Bumping the pin means re-running gen-api.sh against ab2f4ac openapi.yaml (large regenerated diff, mostly admin types). Per CLAUDE.md, the protocol submodule bump must follow quasar-protocol sign-off.
