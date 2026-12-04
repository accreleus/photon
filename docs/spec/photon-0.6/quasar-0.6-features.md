# Quasar 0.6 -- what a native player client (Photon) must implement or can use

Prepared 2026-11-14. Read-only research. Sources:
- `origin/integration/0.6` @ b46c2c99 (2026-11-14): CHANGELOG.md (Unreleased + 0.3.0..0.5.2), docs/, GLOSSARY.
- Protocol submodule pinned by integration/0.6: `ab2f4ac6` (control-api.md, signaling.md, input.md, native-client.md,
  transport-webtransport.md, codec-pyrowave.md, openapi.yaml). NB: the `protocol/` dir checked out in the quasar worktree is
  an OLDER commit (b6c0a59) and lacks transport-webtransport.md and codec-pyrowave.md. Read from `ab2f4ac6` via git.
- GitHub milestones 0.6.0 (open 44 / closed 107, no due date) and 0.6.1 (open 38 / closed 1); tracking issue #1023.

Priority tags: MUST = client breaks without it; SHOULD = feature parity / expected behaviour; NICE = optional.
Note: the contracts were written for a browser first. Where a feature is web-API-specific (WebCodecs, WebGPU), the item says what the
native equivalent is, and which parts are my inference rather than text in the contract.

---------------------------------------------------------------------------------------------------
## 0. Release status

- 0.6.0 is NOT released. Latest tag is v0.5.2 (2026-11-01). Everything below under "Unreleased" is on `develop`/`integration/0.6`.
- Milestone: 107 closed, 44 open, no due date. Open items are mostly: WebTransport congestion/adaptation tuning (#1375 family,
  #1316, #1330, #1333, #1346), the PyroWave rate loop (#1058), the WGSL fast-path decoder (#1054), FEC (#1046, "cuttable to 0.6.1"),
  hardware/bench gates (#1047, #1061, #1078), the edge path (#1045), compat-tools follow-ups, and the gst-wayland-display rebase (#1079, "last unit").
- Release gates in #1023: every spec closed or moved to 0.6.1; hardware pass and bench report per track; `integration/0.6` merged to
  `develop` and a preview soak; owner sign-off on the release PR. No RC tag yet (changelog says "before the release candidate").
- 0.6.0 headline features: (1) WebTransport as transport #2 (experimental, opt-in, WebRTC stays default and fallback),
  (2) PyroWave "Ultra-low latency (LAN)" over WebTransport, (3) compatibility tools (Proton/GE-Proton; admin side only).
- Deferred to 0.6.1: mid-session PyroWave switching and Auto-on (#1060 follow-ons), WebTransport as the shipped default (#1218),
  transport-neutral Hot Loading parks (#1214), per-frame client records uploaded after the stream (#1323), FEC telemetry (#1302),
  `GET /v1/hosts/{id}` shape bug (#1293), session resource live render size (#996), repair-from-last-confirmed-frame (#1348 is on 0.6.0 list but open).
- Contract is moving fast: protocol amendments 54..69 landed in this release. A Photon rebuild should pin a protocol SHA and
  regenerate its API types from `openapi.yaml` at that SHA.

## 1. Top breaking / compatibility changes for clients (0.3.0 -> 0.6)

1. **HTTPS-only credentials (0.5.2, #604, amendment 50).** `POST /v1/auth/login`, `/v1/auth/register`, `/v1/me/password` return
   `403 forbidden` over plain HTTP (no loopback exception). Setup claim also (0.5.0, #593). Native client must talk https to the
   control plane (HTTPS listener or a proxy that sends X-Forwarded-Proto: https). Self-signed LAN installs: `GET /v1/tls/certificate.pem` exists for pinning.
2. **DTLS `a=fingerprint` enforcement (0.4.2, amendments 29/30/43).** Host (GStreamer 1.28.8) compares the DTLS cert to the answer's
   `a=fingerprint` per `pc`. A client that mismatches or omits it gets video/audio but its input DataChannel, mic and RTCP feedback are
   silently dropped. Answer must carry `a=fingerprint:sha-256 AA:BB:...` (uppercase hex, colon-separated) in the first m-section of the BUNDLE group.
3. **Multiple offers per pc (amendment 27, 0.4.2).** Takeover / restart_ice can deliver more than one `offer` for the same `pc`; mic m-line is in every audio offer or none. Answerer must handle re-offers.
4. **Video RTP packets <= 1200 bytes (0.6 Unreleased, #1131).** Default changed from ~1430; shrinks further mid-session (down to 900) on NACK pattern (#1134). Receiver needs no change, but tune for it.
5. **Launch response gains `transport_options` and Session gains `transport`, `transport_reason`, `transport_fallback_reason` (amendment 54).** Absent fields = webrtc. Additive; client that ignores them gets WebRTC (as long as it does not send `transport:"webtransport"`).
6. **`GET /v1/me/profiles` launch profiles gain `pyrowave` block (amendment 58, #1340).** Additive.
7. **Database migrations 0109..0116 are one-way** (server upgrade concern; native client does not see it, but an upgrade path from 0.3.0 is not in place -- 0.4.0 says "v0.3.0 and earlier are not updated in place").
8. **Client version gate (#380, existing).** `X-Quasar-Client-Version` header on every bearer request; below the operator floor gives `426 client_too_old`. Photon must send a valid semver and handle 426 everywhere, not only at login.
9. **Takeover semantics across transports (amendment 54/27/42).** One media client per session; last wins; close code 4410 / `bye taken_over` is terminal (do not reconnect). Max 6 takeovers per 60 s.
10. **`native-client.md` is stale about codecs.** It still says the launchable codec is H.264-only ("CodecFuture"); changelog shows HEVC and AV1 are live for WebRTC (0.2.x/0.3.x) and over WebTransport (#1043). Treat the codecs bool map as the real eligibility surface.
11. **Classic web layout deprecated (#855)** -- UI-only, irrelevant to native.
12. **Insecure/unknown: `QUASAR_ICE_SERVERS` is EXPERIMENTAL/UNSUPPORTED and off by default** (docs/configuration.md; RH-08 optional STUN/TURN milestone still open with 2 open issues). Client must tolerate `signaling.ice_servers: []` and use LAN host/srflx candidates only; accept servers when present.

---------------------------------------------------------------------------------------------------
## 2. Inventory by area

### 2.1 Auth, sign-in, devices

| Pri | Item | Source |
|---|---|---|
| MUST | Sign-in over HTTPS only; surface the 403 message to the user | 0.5.2 #604, amendment 50; 0.5.0 #593 |
| MUST | Bearer token auth (`Authorization: Bearer`, opaque, from `/v1/auth/login`); 401 on missing/expired; logout `POST /v1/auth/logout` | control-api.md §conventions |
| MUST | `X-Quasar-Client-Version: MAJOR.MINOR.PATCH` on all bearer calls; handle `426 client_too_old` with `min_client_version`; login body `client_version`/`contract_version`, response `min_client_version`/`latest_client_version` | control-api.md #380, P9-01/P9-08 |
| MUST | Send `device_key` (stable per-device id) at login so tokens are revocable per device in Account > Devices | LP-SEC-01 |
| MUST | `GET /v1/apps`, `/v1/apps/{id}`, artwork all require bearer | control-api.md UI-P1 |
| SHOULD | `POST /v1/me/devices` capability report with `client_type:"native"`, `report_version:1`, codecs map, display, `decode{}`, input, metrics, `bandwidth_kbps`, `rtt_ms`. Body cap 8 KB. Re-post when older than ~10 min before launching (PyroWave Auto uses `bandwidth_kbps`/`rtt_ms` only within a 10-minute window) | native-client.md; control-api.md amendment 58 |
| SHOULD | Device probe keys for new transports: `webtransport{available,datagrams}`, `webcodecs{h264,hevc,av1,opus_decode,opus_encode}`, `webgpu{available,features}`. Contract says "a native client reports the same keys". The stream plan reads these names, so a native client that wants WebTransport/PyroWave must populate them truthfully (my inference: map native QUIC datagram support / VideoToolbox-MediaCodec decode / GPU compute decode to them) | control-api.md §The device probe |
| SHOULD | `GET/DELETE /v1/me/devices` (list, revoke) UI; Account devices grouped "in use / unused 90 days" | 0.5.0 #714 |
| SHOULD | Registration/invite flows if Photon owns sign-up (`/v1/auth/register`, invite_url `/register?invite=`) | control-api.md |
| NICE | First-run setup (`/v1/setup/status|claim|complete`) -- admin only, skip | 0.5.0 #593 |
| GAP | No OAuth, passkey, device-pairing, API-key/PAT, or mDNS/host-discovery in the changelog or OpenAPI. Auth is still username/password + opaque bearer, user supplies the server URL | grep of CHANGELOG, openapi paths |

### 2.2 Library, catalog, artwork, personalisation

| Pri | Item | Source |
|---|---|---|
| MUST | `GET /v1/apps` (+ `kind`, `favourite`, entitlement-filtered); paging | control-api.md |
| SHOULD | `GET /v1/artwork/{asset}?w=96|320|480|560` sized copies (2:3 cover, EXIF-upright, cached); original otherwise | 0.5.0 #707/#713/#734, amendment 37 |
| SHOULD | Game page data: genres, developer, publisher, release date, controller support, logo, icon, play history (`/v1/me/play-history`, `/v1/me/highlights`, added-at) | 0.5.0 #720 |
| SHOULD | Favourites `PUT/DELETE /v1/me/favourites/{app_id}` | UI-P1 |
| SHOULD | `GET /v1/me/profiles?app_id=` -> launch profiles with per-rung verdicts + `pyrowave` block; profile preferences `/v1/me/profile-preferences`; user default profile only applies while overrides are on | 0.5.0 #721; amendment 58 |
| SHOULD | Library lists can be 1,500+ titles: virtualise; A-Z index; fuzzy search | 0.5.0 #700/#714 |
| NICE | `/v1/me/ui-preferences` (race-free PATCH since #716) for cross-device prefs | 0.5.0 |
| NICE | `PUT /v1/me/steam-warm` (Hot Loading heartbeat on library open) | 0.5.0 #759, amendment 39 |
| NICE | `/v1/me/region-input` (timezone, language, region format, keyboard layout/variant, mouse sensitivity, raw mouse, flip scroll, Nintendo layout, match-cursor). Server uses these to set TZ/LANG/XKB in the app container; the *client* applies sensitivity, raw input, scroll flip, Nintendo A/B/X/Y swap | 0.5.1 #888, amendment 49 |

### 2.3 Session lifecycle

| Pri | Item | Source |
|---|---|---|
| MUST | `POST /v1/sessions` with optional `client_type:"native"` (needed to unlock H.264 main/high lift; unknown value coerces to browser), `stream.codec`, `transport`, `pyrowave` | control-api.md amendments (SPT-07, 54, 55) |
| MUST | Handle launch errors: `503 capacity_exhausted` with `Retry-After: 2` (Hot Loading claim), `503 steam_restarting`, `503 no_host_available` + `reason: compat_tool_missing` (do not retry), `409 home_in_use`, `home_host_unavailable` (no retry; "saves are on an offline host"), "previous session still closing" wait up to 45 s, Steam "start Steam once first" | 0.5.0 #759; 0.5.x #602/#750/#754; Unreleased #1073/#1133/#1163 |
| MUST | Session states and polling/health: `GET /v1/sessions/{id}` (5 s health poll in web); read `app_id` to know the current app after a swap; `game exited` stop reason means go back to library | 0.5.0 #726; Unreleased #1230 |
| MUST | Reconnect: `POST /v1/sessions/{id}/signaling-token` (WebRTC) and `/transport-token` (WebTransport; 409 `transport_unavailable` -> use WebRTC) | amendment 54 |
| MUST | Treat signaling close 4410 / WT `bye taken_over` as terminal; show "taken over elsewhere" | amendments 27/42/54 |
| SHOULD | `error.code` on signaling `error`: `takeover_abandoned` (video m-line rejected, e.g. cannot decode codec), `takeover_rate_limited`, `taken_over` | amendments 42/54 |
| SHOULD | `POST /v1/sessions/{id}/swap` quick switch between apps (desktop <-> Steam game, game <-> game); show switch screen until new app is on screen; session keeps its transport | 0.5.0 #759; Unreleased #1230-#1249 |
| SHOULD | Launch loader holds until game is on screen (`app.launch_state`: starting, client_only, game_running, game_exited; 90 s reveal cap); mute audio until reveal | 0.5.0 #727/#731 |
| SHOULD | `PATCH /v1/sessions/{id}/display` (render size, UI scale, external/stream size); client scales mouse by compositor size ("Match cursor") | 0.5.2 #898; input.md amendment 52 |
| SHOULD | `DELETE /v1/sessions/{id}` stop; Account > Sessions resume/end | existing |
| NICE | Hot Loading: opening the library keeps a hidden Steam warm; WebTransport launches are NOT parked (WebRTC-only until #1214) | 0.5.0 #759; Unreleased #1163/#1161 |

### 2.4 Signaling and WebRTC media (default transport; floor for every session)

| Pri | Item | Source |
|---|---|---|
| MUST | Client is answerer; host is offerer; WSS `/v1/signal` with signaling token; ICE trickle; `restart_ice` per `pc` ("video", "audio") | signaling.md |
| MUST | SDP answer `a=fingerprint:sha-256` rule (see 1.2); reject-able if missing; per-`pc` | amendments 29/30/43 |
| MUST | Accept re-offers on the same `pc`; keep mic slot in `sendonly` answer | amendment 27 |
| MUST | Input over DataChannel `input` (reliable + ordered), JSON per `input.md` | input.md |
| MUST | Honour `signaling.ice_servers` (may be empty; experimental) | control-api.md; QUASAR_ICE_SERVERS |
| MUST | Host agent now filters ICE candidates (skips docker/veth/link-local unless default route) -- client should not expect hundreds of candidates | 0.6 Unreleased #1199 |
| SHOULD | Codecs: H.264 (baseline..high for native), HEVC, AV1 over WebRTC; report truthful `codecs` map. If the client cannot decode H.264 it can set `codecs.h264:false` and the plan picks another codec | amendment 35 (#605); 0.5.x #817 |
| SHOULD | Audio: Opus 48 kHz stereo; host audio is PipeWire sidecar | 0.4.2 #392 |
| SHOULD | Microphone: send Opus on the mic m-line when granted at launch; availability fixed for the session | signaling.md |
| SHOULD | Post stats: `POST /v1/sessions/{id}/stats` with `client:"native"` (<=64 samples, <=32 KB, rate limited). Running totals for `packets_lost`, `frames_dropped`, `freeze_count` (changed in #1270); add `audio_concealed_samples`, `audio_concealment_events` (#1318), present cadence keys | control-api.md P9-01; Unreleased #1270/#1318 |
| SHOULD | Trace events `POST /v1/sessions/{id}/trace/events` and `/trace/clock`; allow-list now includes `transport.fallback` | amendment 54; docs/session-trace |
| NICE | Client-side RTP-MTU awareness: host may shrink to 1100/1000/900 after NACK pattern, then sends a keyframe | Unreleased #1134 |

### 2.5 WebTransport (transport #2, experimental/opt-in in 0.6; WebRTC remains default)

The Rust core can implement this with a QUIC + WebTransport crate (the agent uses web-transport-quinn). It is an HTTP/3 WebTransport session with datagrams; plain QUIC alone (Network.framework) is not enough on Apple platforms, so the HTTP/3 layer would live in the Rust core.

| Pri | Item | Source |
|---|---|---|
| SHOULD | Whole protocol `wt_proto 1`: opaque https URL from `transport_options.webtransport.url`; hello (token never in URL) with `client:"native"`, `fec`, `audio_red`, `pyrowave`; hello_ack with `config_id`, codec description (avcC/hvcC/av1C), color_space, audio/mic params | transport-webtransport.md; amendment 54 |
| SHOULD (MUST if Photon opts in) | Certificate handling: direct mode = self-signed ECDSA P-256 cert pinned by SHA-256 hashes from `cert_hashes` (<= 2 during rotation, 14-day certs, 72 h/24 h overlap); edge mode = normal trust, no hashes | #1042 |
| SHOULD | Control stream framing: u32 LE length + JSON, <= 64 KiB; messages: keyframe_request, nack/nack_miss (<= 32 ranges), feedback every 50 ms (u16 arrival times, 50 us units), input (press/release on control stream), ping/pong once per second with `tc`/`ts`/`tw` clock offset, bye/error. Close codes 0/4400/4401/4404/4410 | transport-webtransport.md |
| SHOULD | Datagram channels: 0x01 video (25-byte header, fragments, 90 kHz, capture_us), 0x02 audio (10 ms Opus), 0x03 input (JSON, continuous only), 0x04 FEC (xor), 0x05 mic, 0x06 audio redundancy (hello.audio_red) | same |
| SHOULD | Loss recovery: NACK once then repeat after 1 RTT; `nack_miss` -> late frame -> keyframe_request unless `discardable`; hold first NACK <= 8 ms when FEC is arriving | amendments 54/65 |
| SHOULD | Feedback must be sent for the ABR to work; without it QUIC CC only. Host runs GCC-like estimator, smooth-mode ladder (rate first, then resolution rung), and now FEC (5% at 1% loss up to 25%) | Unreleased #1040/#1046/#1376/#1320 |
| SHOULD | Handle re-sent `hello_ack` with new `config_id` (resolution rung step / encoder restart): hold frames of unknown config up to 1 s, reconfigure decoder by `config_id` | transport-webtransport.md; #1320 |
| SHOULD | Fallback to WebRTC: 10 s connect deadline; reasons `connect_timeout|connect_failed|auth_failed|unsupported_version|takeover_rate_limited|decoder_unsupported|decode_error|stream_lost`; close WT first, mint fresh signaling token, post `transport.fallback` trace; one reconnect on a fresh transport token before falling back on `stream_lost`; do not fall back on 4410 | control-api.md §Transport fallback; #1036/#1250/#1297 |
| SHOULD | Wait up to ~60 s for connectivity to return (mobile networks) then reconnect with fresh token | Unreleased #1370 |
| SHOULD | Audio: adaptive jitter buffer, concealment, 0.5% max speed corrections, report `wt_audio_buffer_ms`, `wt_audio_target_ms`, `wt_audio_underruns` | #1346 (amendments 66-68) |
| SHOULD | Display cushion from measured frame-arrival jitter (0..3 frame intervals, max 50 ms); `wt_arrival_jitter_ms` | #1317 (amendment 66) |
| SHOULD | WT telemetry keys: `wt_capture_to_present_ms` (uses ping/pong offset), `wt_keyframe_requests`, present numbers stamped at display frame | #1035/#1328 |
| NICE | Upscale + sharpen when stream < display (ramped by upscale factor); 75 ms cross-fade on size change | #1349/#1377 (web presenter; native analog in Metal/Vulkan) |
| NICE | `?transport=` is a developer switch only; no player-facing transport setting | amendment 58 |
| NOTE | Server picks WebTransport only if profile allows (`webrtc`|`webtransport_opt_in`|`webtransport`, plus instance `default_transport`), host has endpoint, and the device probe reports WT/WebCodecs for the codec. Default remains WebRTC in 0.6; 0.6.1 plans to make WT default (#1218) | amendments 54/61 |

### 2.6 Codecs: HEVC, AV1, PyroWave, HDR

| Pri | Item | Source |
|---|---|---|
| MUST | Report codecs honestly; host has per-GPU codec sets (AV1 not on AMD VCN 3.x etc.) and steps down when the top rung's codec is unavailable | 0.4.0 "Per-GPU codecs"; 0.5.1 #817 |
| SHOULD | HEVC and AV1 decode over both transports (HEVC: length-prefixed NALs + hvcC; AV1: OBUs without temporal delimiter, av1C) | Unreleased #1043 |
| SHOULD | H.264 main/high (native only, needs `client_type:"native"` on launch + native-capable probe) | control-api.md SPT-07 |
| NICE/SHOULD for LAN | PyroWave "Ultra-low latency (PyroWave)": intra-only wavelet codec, ~200 Mbit/s+, WebTransport-only, LAN-only, off unless profile `pyrowave_mode` is `allow`/`prefer`. Client sends `pyrowave:true` at launch (no `stream.codec`); `hello.pyrowave:true`; frames use codec-pyrowave.md block/coverage datagram format; lost blocks are concealed from previous frame; client may be switched back to the standard codec on `codec_fallback`. Reference decoder is WGSL (`web/src/pyrowave/`, fast path subgroups+fp16, fallback fp32). Native port = Metal/Vulkan compute decoder. Gate: `webgpu.available` in the device probe (native must claim equivalent GPU-compute capability), RTT <= 5 ms and bandwidth >= target for Auto | ADR 0011; amendments 55/58; #1048 family |
| NICE | Show PyroWave eligibility from `GET /v1/me/profiles` `pyrowave{mode,available,reason,auto,auto_reason}` (reasons: `no_measurement`, `rtt_too_high`, `link_too_slow`, `device_no_webgpu`, `gpu_pyrowave_busy`, `host_encoder_not_supported`) | #1340 |
| GAP | No HDR / 10-bit / wide-colour support anywhere in the changelog or in `color_space` beyond bt709/bt601 signaling. `native-client.md` has `display.hdr`/`vrr` as forward-data only | grep CHANGELOG |
| GAP | No VP9 or any other new codec. | |

### 2.7 Input

| Pri | Item | Source |
|---|---|---|
| MUST | `input.md` events: `mm`, `ma`, `mb`, `ms`, `k` (Linux evdev codes), `gp` (W3C Standard Gamepad layout), ping/pong with `tc`/`ts`. Relative motion is in compositor pixels (amendment 52) | input.md |
| SHOULD | Client-side mouse scaling "Match cursor" by stream size / shown size, remainder carried; sensitivity 0.25-4x; raw mouse; flip scroll; Nintendo A/B,X/Y swap | 0.5.1 #851-#854, #898, #972 |
| SHOULD | Keyboard layout: server builds XKB keymap from user layout; client still sends evdev codes | 0.5.1 #849 |
| SHOULD | Over WebTransport, send state-changing events (key, button, gamepad button changes, touch start/end) on the control stream; motion/axes as datagrams; repeat last datagram value on the control stream after 100 ms; precede a click with latest absolute position | Unreleased #1032 |
| SHOULD | Release held keys/buttons when the client is silent for 10 s (host does this); also on takeover | #1032/#1041/#1193 |
| NICE | Gamepad remap table for non-standard pads (web has a table keyed by OS+browser); native has its own controller layer (GCController/SDL) so this is mostly moot | 0.6 Unreleased #831 |
| GAP | No rumble, haptics, motion/gyro, touchscreen, pen, or clipboard channel in input.md or control-api. `native-client.md` lists controller `rumble`/`haptics` booleans in the capability report but there is no host->client rumble message in any contract. A Photon feature here needs a new protocol amendment | input.md, native-client.md |

### 2.8 Telemetry, health, trace

| Pri | Item | Source |
|---|---|---|
| SHOULD | Stats POST as above with `client:"native"`; native-client.md `metrics`/`health{class}`/per-profile `profiles` certification map in device report | P9-01, AS10-12 |
| SHOULD | Session trace: `POST /v1/sessions/{id}/trace/clock` and `/trace/events` (allow-lists include `transport.fallback`, `codec.switched` (agent)) | docs/session-trace/trace-format.md |
| SHOULD | Bench marker: `?bench=1` style; WT reads the bench marker off decoded frames | #1035 |
| NICE | Per-frame client records uploaded after the stream (#1323, 0.6.1) | milestone 0.6.1 |
| NICE | E2E suite (`make e2e-run`) drives the web client only; a native runner would need its own harness | #1271 family |

### 2.9 Things that are server/admin only (no client work)

Compatibility tools / Proton / GE-Proton (#1063 family), Steam library sharing in desktops (#1001), console mode/direct display (0.4.x),
owned installs, Podman, updater, release channels (Preview/Edge), HSTS, outbound-fetch guard (#1107), admin audit, host forget/remove.
One client-visible effect: launch of a game mapped to a missing GE-Proton build returns `503 no_host_available` with reason `compat_tool_missing`.

---------------------------------------------------------------------------------------------------
## 3. Suggested sequencing for a Photon rebuild against 0.6

1. Parity floor (all MUST rows): HTTPS login with bearer + device_key + version header, library/artwork, launch/stop/swap with the full error vocabulary, WebRTC signaling with correct `a=fingerprint`, DataChannel input, stats/trace, device report with `client_type:"native"`.
2. HEVC/AV1 decode and honest codecs map; H.264 main/high via `client_type:"native"`.
3. Region/Input preferences applied client-side; Match cursor; display PATCH.
4. WebTransport in the Rust core (quinn-based) as an opt-in transport behind a probe, with WebRTC fallback exactly as specified. Defer until 0.6.1 if the default flips there (#1218) and the protocol settles (several 0.6.0 tuning issues are still open).
5. PyroWave native decoder only if LAN ultra-low latency is a goal. It is the largest unit: compute-shader port plus the WebTransport requirement.
6. Open design questions for the Quasar owner: native rumble/haptics/clipboard/touch/pen/HDR channels do not exist; ICE servers are unsupported; no pairing/discovery/OAuth/passkey.

## 4. Source quality notes

- `native-client.md` and `docs/phase9/*` refer to `quasar-client` (earlier name of Photon) and to H.264-only; these predate HEVC/AV1. The changelog's 0.1.0 "Known limitations" still says "A native client (photon) is in design and spike".
- 0.5.0 #727 says "The native client and console mode are unchanged" regarding audio muting until reveal: no native-specific work was done on the server for 0.4/0.5.
- I did not read the full ~920 KB control-api.md or the 674 KB openapi.yaml; I sampled auth, session, transport, PyroWave, stats and device sections. A full `openapi.yaml` diff against the Photon-pinned SHA is the reliable way to enumerate wire changes.
- `workspace-intelligence` MCP was not used (down, per project memory).
