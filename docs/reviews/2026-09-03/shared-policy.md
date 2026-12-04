# Photon shared-policy review — `core/` (branch `main`, HEAD `e0c1e64`)

Scope: `core/src/player.rs`, `signaling.rs`, `wire.rs`, `control/{mod,model,error}.rs`, `input.rs`,
`keymap.rs`, `capability.rs`, `health.rs`, `session.rs`, `ffi.rs`, `media_candidate.rs`,
`fixtures/quasar-wire/git-14bc428/*`, `harness/src/{fake,expectations,lib}.rs`.
Reference: `photon/protocol/*` (pin `git-14bc428`) and `/Users/dev/code/quasar_development/quasar`.

---

## (a) Verdict

`player.rs` is a promising **sketch of the interface** and an unsound **foundation for the policy**, and
should be restructured before more is built on it. Three structural problems, not cosmetic ones. First,
it is not actually the shared policy: it is reachable from nothing that ships — `ffi.rs` exports the
*legacy* `session::SessionState` FSM plus `SessionRecovery`, never `Player`/`PlayerAction`/`PlayerState`
(`core/src/ffi.rs:20-25,418`), and the macOS shell carries its own 302-line HTTP client and 568-line
orchestrator (`shells/macos/Sources/QuasarClient/Models/ControlClient.swift`,
`ViewModels/AppState.swift`), so today there are three competing lifecycle implementations and the newest
one has no users outside tests. Second, its two authorities over `PlaybackPhase` contradict each other:
the documented transition table `next_playback_phase` (`player.rs:109-132`) is unconditionally overwritten
by `reconcile_phase` (`player.rs:825-860`) at the end of nearly every dispatch, which makes the
`Reconnecting` phase literally unobservable (POL-01) and makes the six state-machine tests in the file
tests of a decorative function. Third, its adapter seam is too narrow to express the protocol: `MediaEngine`
(`player.rs:434-439`) has no ICE restart, no close code, no microphone, no app-swap, no reattach-without-
teardown and no clock, so the ICE-restart recovery path, the 4410/4409/4500 close-code semantics, the mic
m-line, held-input release and any backoff are unimplementable behind it — while a *second*, far richer
seam that does model all of those (`media_candidate.rs:158-172,207-253`) already exists in the same crate
and is the one the shipping GStreamer engine and harness actually use. The pure sub-components are in
better shape: `keymap.rs` is correct on a full spot-check (all 110 entries verified against `HIToolbox`
`kVK_*` and `linux/input-event-codes.h`), `health.rs` is a faithful port, `wire.rs`'s SDP normalization is
sound. The correct move is to keep those, collapse `session.rs`/`player.rs`/`media_candidate.rs` into one
policy module over the *wider* seam, make signaling state a policy concern rather than an engine concern,
and only then wire the shells to it.

---

## (b) Findings

### Critical

| ID | Sev | Location | Problem | Evidence | Proposed fix |
|----|-----|----------|---------|----------|--------------|
| POL-01 | Critical | `core/src/player.rs:832-854` | `Reconnecting` is unreachable as an observable phase. `apply_media_observation(Reconnecting)` sets `phase = Reconnecting` (`:733-737`), then `reconcile_phase` runs in the same `synchronize` (`:614`). Its guard is `phase == Reconnecting && !self.media_ready` — but `media_ready` is only ever cleared in `shutdown_media` (`:873`), never on a `Reconnecting` observation. So with `server_state == Running` it falls through to `:851` and immediately maps `Reconnecting + Ready → Playing`. A media interruption is invisible to every shell. | Spec user story 19 & "clear … reconnecting … states" (`docs/spec/native-client-architecture-reset.md:54,58`). Web reference makes this state explicit: `quasar/web/src/webrtc/session.ts:118-120` fires `restart_ice` from a `RecoveryController` state. | Clear `media_ready` in the `Reconnecting`/`Disconnected` arms, and delete `reconcile_phase`'s independent phase mapping — feed server states into `next_playback_phase` as events only. |
| POL-02 | Critical | `core/src/signaling.rs:383-397, 24-26` | A second inbound `offer` on the same PC is treated as a contract violation and closes the socket with 4400. But ICE restart *requires* it: the client sends `restart_ice`, "the host, as offerer, performs the ICE restart and sends a fresh `offer` for that PC". Photon therefore hangs up on every ICE restart and every reattach re-offer. The module comment asserting "One offer per session … renegotiation a contract violation" (`:24-26`) is factually wrong. | `protocol/signaling.md:200-204` (`{"type":"restart_ice","pc":"video"}` → fresh offer); `quasar/control-plane/internal/signal/negotiation.go:72-94` exists precisely to sequence repeat offers; `quasar/web/src/webrtc/session.ts:183-186` fires `restart_ice` on both PCs at `ws.onopen`. | Replace the single-offer guard with per-PC negotiation state mirroring `negotiation.go`: an offer is legal whenever no unanswered offer is outstanding for that PC. Add `SignalingMessage::RestartIce`/`SignalingAction::SendRestartIce`. |
| POL-03 | Critical | `core/src/signaling.rs:129-154` | `SignalingMessage` has **no `pc` field**. It cannot serialize an audio `answer` or audio `ice`, so any frame this type emits is read by the server as the *video* PC (absent `pc` ⇒ video). Audio and mic negotiation are unrepresentable through the public signaling type. `wire.rs:24-49` defines a parallel `SignalingFrame` that *does* carry `pc` — two incompatible models of the same wire. | `protocol/signaling.md:50-70`; `quasar/control-plane/internal/signal/negotiation.go:22-30,75-77` ("`answer` must carry the same `pc` as the offer"); `quasar/web/src/webrtc/session.ts:253-276`. | Delete `SignalingMessage`; make `wire::SignalingFrame` the single type and have `SignalingDriver` emit/consume it with an explicit `pc`. |
| POL-04 | Critical | `core/src/player.rs:475-493, 617-629` | `dispatch` deep-clones the entire `PlayerState` (including `LibraryState::Ready(Vec<LibraryItem>)`) and bumps `revision` on **every** action, including `SendInput`. At a 1000 Hz mouse that is 1000 full library clones + 1000 shell state deliveries per second. Worse, `send_input` outside `Playing` calls `invalid(...)` (`:618`), so every pre-connect mouse sample publishes an `InvalidAction` problem. | Spec user story 35 ("input callbacks avoid UI and FFI stalls") and Implementation Decision "Frames, PCM, raw pointer samples … never cross UniFFI" (`docs/spec/…reset.md:74,164`). | Route input through a separate non-state-returning entry point (`fn send_input(&mut self, …) -> Result<(),_>`) that does not touch `revision`, `problem`, or clone state; drop input silently when not `Playing`. |

### High

| ID | Sev | Location | Problem | Evidence | Proposed fix |
|----|-----|----------|---------|----------|--------------|
| POL-05 | High | `core/src/player.rs:476` | `self.state.problem = None` at the top of every dispatch. `Synchronize` is the runtime heartbeat, so any error survives exactly one snapshot: a `Launch` failure is wiped by the next tick and never restored (the terminal branch at `:586-589` returns without re-setting it). Errors are systematically lost. | Interface contract in the module doc: "Failures are state, not a second callback channel, so every shell observes identical ordering" (`player.rs:473-474`) — the code does not honour it. | Keep `problem` sticky until an action explicitly clears it (add `PlayerAction::DismissProblem`), or attach the problem to the phase that produced it. |
| POL-06 | High | `core/src/player.rs:751-784, 727-749` | No backoff and no clock anywhere in the policy. `MediaObservation.observed_at_monotonic_ms` is explicitly discarded (`:728` `let _timestamp = …`). Reattach fires immediately on every `Synchronize` tick, at whatever rate the shell ticks. Additionally, if `shutdown_media()` fails, `begin_reattach` returns at `:761` **before** incrementing `reconnect_attempt`, so the bounded-retry budget (`MAX_REATTACH_ATTEMPTS`) never applies and the loop is unbounded. | Spec Testing Decisions: "retry/backoff" is a required covered behaviour (`docs/spec/…reset.md:207`). `Retry-After` is a real server signal on `503 capacity_exhausted` (`quasar/web/src/api/client.ts:70-79`). | Add a monotonic-time input to `Synchronize` (`Synchronize { now_monotonic_ms: u64 }`), store a `next_attempt_at`, apply exponential backoff, and count the attempt before the shutdown attempt rather than after. |
| POL-07 | High | `core/src/control/mod.rs:196-208`, `core/src/api/generated.rs:18323-18338` | Compatibility negotiation is off by default and additive decoding is not additive. `send_version_handshake` defaults `false` (`control/mod.rs:151-157`), so `contract_version`/`client_version` are normally not sent. The generated enums (`SessionState`, `Codec`, `LoginResponseTokenType`, `StatsRequestSamplesItemClientHealth`) have **no `#[serde(other)]` fallback**, so one new server-side `state` value makes `GET /v1/sessions/{id}` fail to decode → `ApiError::Decode` → `ControlFailure::Other{retryable:false}` → session dead. | Spec: "optional features degrade additively … ordinary server and client upgrades do not force lockstep" and "Support the current and previous compatible protocol releases through explicit negotiation, additive decoding" (`docs/spec/…reset.md:48,172-173`). `protocol/openapi.yaml:3395-3396`. | Default the handshake on (the deployed-server rejection cited in `control/mod.rs:29-35` is from a P9-03 spike, not the current pin). Post-process the generator output — or hand-wrap — so every closed enum gets an `Unknown(String)` variant, and project unknown values to a benign policy default. |
| POL-08 | High | `core/src/control/mod.rs:404-424`, `error.rs:101-115` | The `X-Quasar-Client-Version` header is never sent, `426 client_too_old` is not mapped, and the `ClientTooOldError` body's `min_client_version`/`latest_client_version` are discarded. A version-skew rejection surfaces to the user as `ControlFailure::Other{message:"server error 426", retryable:false}`. | `protocol/openapi.yaml:3039-3053` (header accepted on **every** bearer endpoint, enforced in shared auth middleware), `:3125-3136` and `:3355-3369` (426 body shape). Spec user story 8 (`docs/spec/…reset.md:47`). | Attach the header in `Client::send`; add `ApiError::ClientTooOld{min,latest}` and map it to `ControlFailure::Incompatible` with the server-supplied floor in the message. |
| POL-09 | High | `core/src/control/model.rs:36-55`, `core/src/player.rs:206-226` | The microphone is unreachable. `LaunchRequest::native*` hard-codes `mic: None`, `PlayerAction::Launch` has no mic parameter, and `MediaEngine` has no mic command. Because the mic m-line rides the **first and only** audio offer and is never renegotiated, a Photon session can never gain a microphone afterwards. | `protocol/signaling.md:88-107`; `protocol/openapi.yaml:4172-4189` (`mic` on `LaunchRequest`); `quasar/web/src/webrtc/session.ts:222-225,281-324`. Spec user stories 31/32 (`docs/spec/…reset.md:70-71`). | Add `mic: bool` to `PlayerAction::Launch`, thread it into `LaunchRequest.mic`, and adopt `media_candidate::CandidateCommand::SetMicrophone` on the engine seam. |
| POL-10 | High | `core/src/player.rs:434-439` vs `core/src/media_candidate.rs:158-172, 207-253` | Two media seams. `MediaEngine` = `attach/poll/send_input/shutdown`. `MediaCandidate` = `RestartIce(PeerConnection)`, `SetMicrophone`, `Reattach(SignalingCoordinates)`, `SourceSwapped`, `Stop`, with `CandidateEvent::CloseObserved{code}`, `MicrophoneChanged`, `SwapContinuous`, `Recovered{peer}`. The shipping GStreamer engine and the harness drive `MediaCandidate` (`media_gstreamer_macos.rs:31`, `ffi_media.rs:646`); `Player` drives the narrower one. Every recovery/mic/swap behaviour is expressible in the seam Player does not use. | Spec: "media engines … satisfy **one** narrow interface" (`docs/spec/…reset.md:100,120-125`). | Delete `MediaEngine`; have `Player` drive `MediaCandidate` directly (or make `MediaEngine` a strict superset and delete `MediaCandidate`). |
| POL-11 | High | `core/src/player.rs:284-352` vs `442-467` | `SessionRecovery` is a *separate object* from `Player` with its own selected-session state and its own `Present(MediaSession)` effect. Nothing prevents a shell from presenting a recovered session while `Player` also holds a live session — the "one Photon process, one active stream" invariant is enforced only inside `Player` (`:554`). Recovery also requires the shell to fetch `GET /v1/sessions` itself and hand records in via `RecoveryAction::SessionsObserved`, i.e. the shell orders a protocol step. | Spec: "One Photon process presents one active stream and avoids duplicate launches"; "callers do not orchestrate protocol steps themselves" (`docs/spec/…reset.md:118-119,182`). `Client::list_sessions` already exists (`control/mod.rs:293-316`) and `Player` never calls it. | Fold recovery into `Player` as `PlayerAction::DiscoverSessions` / `ReattachTo(Uuid)`; drive `list_sessions` from inside the policy. |
| POL-12 | High | `core/src/player.rs:206-226`, `control/mod.rs:341-355` | App swap without renegotiation is not in the policy. `Client::swap_session` exists and is documented, but there is no `PlayerAction::Swap`, no phase handling, and no engine command wiring (`CandidateCommand::SourceSwapped` is unused by `Player`). | Spec user story 21 and Implementation Decision (`docs/spec/…reset.md:60,182`); `protocol/signaling.md:123-132`; `protocol/agent-api.md:13-18`. | Add `PlayerAction::SwapApp{app_id}`, POST swap, poll `state_detail` `swapping → …` while `state` stays `running`, and forward `SourceSwapped` to the engine so it can re-key the presentation without renegotiation. |
| POL-13 | High | `core/src/player.rs` (absent) | Held-input release does not exist. There is no held-key/held-button/held-gamepad set, and no release-all on focus loss, disconnect, reconnect, or takeover. The web reference maintains `heldKeys` and force-releases on capture loss, and zeroes every gamepad's buttons/axes on release. | `quasar/web/src/input/capture.ts:323-328,330-344,709-753`. Spec user story 38 and Testing Decision "Golden tests cover … held-input release behavior" (`docs/spec/…reset.md:77,215`). | Track pressed evdev codes / buttons / pad state inside `Player::send_input`; emit the release burst on any transition out of `Playing` and on an explicit `PlayerAction::FocusLost`. |
| POL-14 | High | `core/src/input.rs:137-145` | Gamepad buttons are `Vec<u8>`, which destroys analog values. (The `gp` wire *shape* is fixture-replayed through `Player::dispatch` at `player_policy.rs:323-372`, so this looks covered; the analog loss is invisible because the fixture uses 0/1 values only.) W3C standard buttons 6 and 7 (triggers) are analog `0.0..1.0`, and the host scales them into `ABS_Z`/`ABS_RZ` (`v * TRIGGER_MAX`); a `u8` collapses every trigger to fully-on or fully-off. | `quasar/node-agent/src/session/virtual_input.rs:873-884,1049-1052`; host type is `Gamepad { buttons: Vec<f64>, axes: Vec<f64> }` (`quasar/node-agent/src/session/input.rs:61-69`); `protocol/input.md:20`. Spec user story 36. | Change `buttons` to `Vec<f64>`. Add a gamepad-release/zero-state helper (ties to POL-13). |
| POL-15 | High | `core/src/input.rs:113-120` | Scroll is `i32` and the core owns no macOS→wire scaling policy, unlike keys (which `keymap.rs` deliberately centralises). The wire unit is the browser's high-resolution wheel delta, where the host treats **120 units = 1 legacy tick**; macOS `NSEvent.scrollingDeltaY` is ~1–10 per notch and fractional. Sending raw macOS deltas as `i32` yields scrolling roughly 120× too slow and drops all trackpad sub-unit motion. | `protocol/input.md:18`; `quasar/node-agent/src/session/virtual_input.rs:823-848` (`(dy/120.0).round()` for legacy ticks); `quasar/web/src/input/capture.ts:503-505` sends raw `WheelEvent.delta*` (floats). | Make `dx`/`dy` `f64` and add a `scroll_units_from_macos(delta) -> f64` alongside `evdev_from_macos_keycode`, with a golden test. |

### Medium

| ID | Sev | Location | Problem | Evidence | Proposed fix |
|----|-----|----------|---------|----------|--------------|
| POL-16 | Medium | `core/src/signaling.rs:213-223` | `CloseCode::from_u16` maps every unrecognised code to `Normal` and calls it "benign". `1006` (abnormal closure — the common real-world network drop), `1011`, and `1001` all become "graceful end". A dropped socket is indistinguishable from `bye`. | `protocol/signaling.md:214-224`; `quasar/control-plane/internal/signal/handler.go:43-52,346`. | Add `CloseCode::Abnormal(u16)`; only `1000` is normal. |
| POL-17 | Medium | `core/src/signaling.rs:343-350` | An in-band `{"type":"error","message":…}` is swallowed: the driver closes with `Normal` and the message is dropped on the floor with a comment claiming it is "for logging" — nothing logs or returns it. | `protocol/signaling.md:46`; `quasar/node-agent/src/session/signaling.rs:91`. Task requirement: "error message handling". | Return `SignalingAction::ReportError{message}` before the close, and close with a distinct code. |
| POL-18 | Medium | `core/src/input.rs:177-186` | `ClockSync::Pong` requires `tc`, so decoding a real host pong fails. The shipped agent replies `json!({"t":"pong","id":id,"ts":host_ts})` with **no** `tc`, and `ts` is wall-clock UNIX ms, not monotonic as the Rust doc comment (`:184-185`) and `input.md` claim. The whole `ClockSync` type is also dead code — no call site outside its own tests. | `quasar/node-agent/src/session/pipeline/webrtc.rs:702-736` (esp. `:719-724`); `protocol/input.md:44-52` (doc is stale vs. the agent). | Make `tc: Option<f64>`, rename/redocument `ts` as host wall-clock ms, and either wire ping/pong into the policy (needed for the latency HUD, user story 40) or delete the type. |
| POL-19 | Medium | `core/src/control/mod.rs:104-112` | `HttpResponse` has no headers field, so `Retry-After` on `503 capacity_exhausted` can never be read. Combined with POL-06 there is no server-directed backoff at all. | `quasar/web/src/api/client.ts:70-79`; `protocol/openapi.yaml` `Unavailable` response. | Add `headers: Vec<(String,String)>` to `HttpResponse` and surface `Retry-After` on `ControlFailure`. |
| POL-20 | Medium | `core/src/control/error.rs:108`, `player.rs:1122-1140` | `409` collapses to `ApiError::Conflict(code)`, discarding the error body's `session_id`. The `409 home_in_use` payload carries the id of the conflicting live session — the only affordance the server offers for "go to / take over your running session". Photon therefore cannot implement the explicit takeover flow. `profile_ineligible` and `profile_not_launchable_for_app` likewise become opaque. | `protocol/openapi.yaml:3313-3335` (`Error.session_id`), `:1431-1586`. Spec user story 20 (`docs/spec/…reset.md:59`). | Carry the full error object into `ApiError::Conflict`; add `ControlFailure::SessionInUse{session_id}` and a `PlayerAction::TakeOver{session_id}`. |
| POL-21 | Medium | `core/src/player.rs` (absent), `control/mod.rs:363-370` | Capability reporting is not in the policy. `post_device_capabilities` exists and `capability.rs` builds the report, but `Player` never posts it, and `login` never sends `device_key`. Native profile lift requires `client_type: "native"` **plus a matching stored device probe**, so every Photon launch resolves against a missing probe. | `control/model.rs:36-44` comment states the requirement; `protocol/openapi.yaml:288-311`, `:3388-3394` (`device_key` on login). Spec user story 13, and "capability reporting" is listed as owned by shared policy (`docs/spec/…reset.md:52,116`). | Add `PlayerAction::ReportCapabilities(Capabilities)` posted right after sign-in, and thread `device_key` into login. |
| POL-22 | Medium | `core/src/player.rs:917-936` | `fail_active_stream` sets a control-failure problem at `:928` and then unconditionally overwrites it with `media_problem(message,false)` at `:932`. If the teardown `DELETE` also failed, the user is told about the media error and never about the leaked server session. | — (self-evident from the ordering). | Merge, or keep the first problem and append. |
| POL-23 | Medium | `core/src/player.rs:544-553` | If `shutdown_media()` keeps failing, `media_started` stays `true` and every subsequent `Launch` is rejected with `"previous stream cleanup is still in progress"` forever. There is no escape hatch and no attempt bound. | Spec: "deterministic teardown" (`docs/spec/…reset.md:207`). | Bound the cleanup retries; after the bound, force-drop the engine instance and allow a new launch. |
| POL-24 | Medium | `core/src/player.rs:1029-1053` | The health post is impoverished. `BrowserMetrics` is built from four fields plus `..Default::default()` — no fps, RTT, jitter, packet loss, bitrate, or `codec_mime_type`/`device_key`. And every `ReportHealth` posts exactly one sample synchronously, so the ≤64-sample chunking in `post_session_stats` is dead. | `protocol/openapi.yaml:6084-6110` (`StatsRequest.samples[].metrics`); `quasar/web/src/api/library.ts:165-181`. Spec user story 41. | Batch samples in the policy and populate the full `BrowserMetrics` shape. |
| POL-25 | Medium | `core/src/session.rs` (whole file) vs `player.rs:73-132` | Two lifecycle FSMs. `session.rs` is richer — it distinguishes a transient ICE blip recovered over the existing PC from a full drop needing a new token (`session.rs:15-22`), and models `HostLost`, `Failover`, `NoHost`, `QuotaExceeded`, `TakenOver`. `player.rs` has none of that: `Disconnected` always tears the engine down and mints a new token, so the cheap ICE-restart recovery path is gone. `session.rs` is `pub(crate)` and still exported over UniFFI via `ffi.rs`. | `player.rs:738` (`Disconnected → begin_reattach`); `protocol/signaling.md:200-208`. Spec: "one deterministic shared policy implementation" and "no parallel legacy/v2 implementation trees" (`docs/spec/…reset.md:99,198`). | Port the transient-vs-full distinction and `HostLost`/`Failover` into `player.rs`; delete `session.rs` and re-point `ffi.rs`. |
| POL-26 | Medium | `core/src/player.rs:739-744` | `TakenOver` is reachable only from a `MediaObservation` the engine synthesises. Because `MediaEngine` has no close-code channel, the 4410 semantics (terminal, must **not** re-mint) live entirely in engine code, per engine. A `Disconnected` misclassification re-mints a token and fights the new owner. | `protocol/signaling.md:221,226-230`; `quasar/control-plane/internal/signal/handler.go:377-389`; `quasar/web/src/webrtc/session.ts:35,192-194`. | Put `CloseObserved{code}` on the engine seam (it already exists on `MediaCandidate`, `media_candidate.rs:242-244`) and classify close codes in policy. |
| POL-27 | Medium | `core/src/control/mod.rs:196-208`, `api/generated.rs:14689` | `LoginResponse.expires_at` is decoded and then never used. There is no expiry tracking, no proactive re-auth, and no 401-triggered re-login — and there is **no refresh endpoint** on the server, so expiry is a hard cliff mid-session. | `protocol/openapi.yaml:3397-3404`; confirmed absent: no `/v1/auth/refresh` route in `quasar/control-plane/internal/`. | Store `expires_at` in policy; surface `AuthenticationState::Expiring/Expired` and require re-login before it bites mid-stream. |

### Low

| ID | Sev | Location | Problem | Proposed fix |
|----|-----|----------|---------|--------------|
| POL-28 | Low | `core/src/player.rs:1142-1143` | Comment claims an unparsable version "warns elsewhere"; nothing warns anywhere. | Fix the comment or add the warning. |
| POL-29 | Low | `core/src/player.rs:513-521` | `compatibility_warning` fires whenever `latest_client_version != CLIENT_VERSION`, including when the local build is *newer* than the server's advisory. | Compare with `version_is_older`. |
| POL-30 | Low | `core/src/signaling.rs:32-53` | `authenticated_websocket_url` — the only token-handling helper — is gated behind `media-macos`/`gstreamer-macos`, so it does not exist in the default build or in the policy tests. | Ungate it. |
| POL-31 | Low | `core/src/signaling.rs:177-195` | `CloseCode::ProtocolError` (4400) is a client-invented code not in the server's table; the doc comment admits it. Harmless but undocumented on the wire. | Document in `signaling.md` or use 1002. |
| POL-32 | Low | `core/src/input.rs:50-54` | Only `BTN_LEFT/RIGHT/MIDDLE` are provided; `BTN_SIDE` (275) / `BTN_EXTRA` (276) back/forward have no constants and no macOS mapping helper. | Add them beside the keymap. |
| POL-33 | Low | `core/src/capability.rs:38-39` | `RENDER_PATH_MACOS = "libwebrtc+videotoolbox+metal"` is hard-coded, but the shipping engine is GStreamer (`media_gstreamer_macos.rs`). The reported render path is wrong for the build that ships. | Derive from the active engine. |
| POL-34 | Low | `core/src/input.rs:1-7` | Module doc asserts the `input` DataChannel is "reliable + ordered by default" — true — but also that this module "owns the platform-independent model", while `keymap.rs` (also core) owns part of the mapping and scroll/button/gamepad mapping owns none. Inconsistent boundary. | State the boundary once, in one module. |
| POL-35 | Low | `core/src/wire.rs:24-49` | `SignalingFrame::Error` and `Bye` have no `pc`, which is correct, but `RestartIce` is defined here and never referenced by `signaling.rs` — the type exists only to satisfy fixture decoding. | Fold into the single signaling type (POL-03). |

---

## (c) Missing behaviour vs. the spec

Owned by shared policy per `docs/spec/native-client-architecture-reset.md:114-119`, absent from `player.rs`:

1. **Signaling state.** `Player` hands `SignalingCoordinates` to the engine and forgets them. The WS lifecycle, offer/answer sequencing, per-PC routing, close-code classification, and even the one-shot ICE-restart suppression (`media_gstreamer_macos.rs:1441-1442`, an `AtomicBool::swap`, cleared at `:1605`) live inside the engine — the exact leak the spec forbids, and duplicated per engine. (POL-03, POL-26)
2. **ICE restart.** No action, no engine command, no signaling message. (POL-02, POL-25)
3. **Reattach after process restart.** Only via the detached `SessionRecovery` object, driven by the shell. (POL-11)
4. **Explicit takeover.** No action; the `409 home_in_use` `session_id` is discarded. (POL-20)
5. **App swap without renegotiation.** No action. (POL-12)
6. **Capability reporting.** Built but never posted; `device_key` never sent at login. (POL-21)
7. **Compatibility negotiation.** Handshake fields default off; no `X-Quasar-Client-Version`; 426 unmapped; closed enums break additive decoding. (POL-07, POL-08)
8. **Retry/backoff.** No clock, no delay, no `Retry-After`. (POL-06, POL-19)
9. **Held-input release.** Entirely absent. (POL-13)
10. **Microphone.** Unreachable, and irrecoverably so once the audio offer has been answered. (POL-09)
11. **Profiles.** `Client::profiles()` exists; no `PlayerAction::LoadProfiles`. Launch takes a bare `profile_id: Option<String>` with no eligibility surface (user story 12).
12. **Sign-out.** No `PlayerAction::SignOut` despite `Client::logout` existing (user story 7).
13. **Telemetry aggregation.** Listed as a policy responsibility; `ReportHealth` is a pass-through of a single caller-supplied sample. (POL-24)
14. **Cancellation semantics.** `Cancel` and `Stop` are the same branch (`player.rs:489`). Because `ControlPlane` is synchronous and `dispatch` takes `&mut self`, a launch cannot be in flight while a `Cancel` is dispatched — so "cancel a launch from every non-terminal state" (user story 16) is satisfied only vacuously.

Correctly implemented and worth keeping: the client never sends a codec (`LaunchRequest::native` leaves `stream: None`, `control/model.rs:36-44`), which is exactly user story 14; `keymap.rs` is correct across all 110 mappings; `health.rs` matches `clientHealth.ts` thresholds and precedence; `wire.rs::normalize_sdp` correctly retains BUNDLE-tag and payload-preference order while excluding ufrag/pwd/fingerprint/candidates/SSRC.

---

## (d) Test gaps

**Distribution.** The core crate has ~197 `#[test]` functions (179 inline + 18 in `core/tests/`), not 126 —
worth knowing, because the number flatters the coverage. The 1,329-line `player.rs` carries **6**, of which
4 test the pure `next_playback_phase`/`SessionRecovery` helpers and 1 tests `version_is_older` — **zero unit
tests of `Player` itself**. `Player` is exercised only by the 10 integration tests in
`core/tests/player_policy.rs`. `signaling.rs` has 12 and the legacy `session.rs` has 13 — the module being
replaced is better tested than its replacement. `control/mod.rs` (30) and `media_macos/*` (33) inflate the total.

**Tests of the wrong thing.**

- `player.rs:1278-1320` `every_allowed_nonterminal_transition_is_covered` and `:1240-1275`
  `cancellation_is_terminal_from_every_nonterminal_phase` exhaustively verify `next_playback_phase`, which
  `reconcile_phase` overrides on nearly every real dispatch (POL-01). The suite proves a table that is not
  the effective policy — and POL-01 slipped through precisely there.
- `wire_fixtures.rs:295` `recovery_sequences_replay_one_shot_suppression_and_per_pc_independence` is the
  worst offender. The real one-shot ICE-restart suppression is an `AtomicBool::swap` in
  `core/src/media_gstreamer_macos.rs:1441-1442` (cleared at `:1605`); the test never calls it. It
  re-implements the suppression bookkeeping inside the test (local `BTreeSet`/`BTreeMap`, lines 300-355) and
  asserts the fixture's own scripted step sequence is internally consistent. It tests a model of itself.
  Nothing in the crate tests `request_restart_ice`.
- `wire_fixtures.rs:97` is half `assert_eq!(manifest.field, CONST_DEFINED_AT_LINE_18_OF_THIS_FILE)`. The
  `protocol.pin` cross-check (lines 108-112) is real; the constant comparisons cannot catch drift a single
  PR would introduce.
- `wire_fixtures.rs:396` `previous_pack_preserves_the_intentional_additive_boundary` invokes no production
  code at all — it reads two JSON files and `.contains()`-greps their serialized text for `"H265"`/`"AV1"`.
- `wire_fixtures.rs:158-169`: the forbidden-credential scan runs over the fixture's own already-redacted
  golden. It guards against fixture authors, not against `normalize_sdp` regressions.
- `harness/src/lib.rs:265` `both_candidate_selections_run_each_identical_separate_scenario` asserts
  `gst.events == webrtc.events` where both sides are the same `FakeCandidate` type with a different label
  (`harness/src/fake.rs:15`). Equality holds by construction.
- `harness/src/expectations.rs:189,205` test `baseline_sdp`, which is the harness's own `include_str!`
  lookup table (`:65-124`) — harness testing harness.

**Uncovered, and each maps to a finding above:**

| Behaviour | Covered? |
|---|---|
| `restart_ice` frame shape | Yes — `wire_fixtures.rs:226-292` asserts `restart_pcs == {"audio","video"}` |
| `restart_ice` **behaviour** through `SignalingDriver` or `Player` | No. The frame is decoded and never dispatched — which is exactly why POL-02 is invisible |
| A second offer after an ICE restart | Only as fixture narrative (`wire_fixtures.rs:340-352` counts `host_offer_count: 2/3`). `signaling.rs:479` `second_offer_is_protocol_error` *asserts the bug* |
| `pc` on an outbound `answer`/`ice` | Fixture-level yes (`wire_fixtures.rs:245-249`); through `SignalingMessage`, impossible (POL-03) |
| Close codes driving `PlayerState` | Only 4410, and only via a synthesised `MediaObservationKind::TakenOver` (`player_policy.rs:275`). 4401/4404/4409/4500 round-trip in isolation at `signaling.rs:546-560` and never reach a phase. `fake.rs:248` can only ever emit 4410 |
| `1006`/abnormal close | No |
| Token expiry / re-auth | No — reconnect re-mints, expiry is never simulated |
| `X-Quasar-Client-Version` | No — the header does not exist in the codebase (POL-08) |
| Microphone m-line / mic on/off | Only as a `microphone_granted: bool` field in a fixture record; no negotiation or mute path |
| App swap through the policy | No — `swap_source` exists only in `harness/src/fake.rs:327` |
| Active-session discovery through the policy | No — `list_sessions` is tested on `Client` only (`control/mod.rs:1024,1044`) |
| Capability report through the policy | Only at the FFI layer (`ffi.rs:894,937`), never through `Player` |
| Gamepad input | Wire shape yes (`input.json` replayed through `Player::dispatch`, `player_policy.rs:323-372`). Analog triggers, controller identity, and disconnect-zeroing: no (POL-14) |
| Held-input release | No — the concept does not exist in `core/` |
| Backoff timing / retry delays | No — retries are immediate and there is no clock to assert against |
| Unknown enum variant decoding | No — and it would fail (POL-07). No `#[serde(other)]` test, no surprise-field test |
| Cancel from `Connecting`/`Playing`/`Reconnecting` | No — only `fake_shell_can_cancel_while_queued` (`player_policy.rs:381`) |
| Duplicate-launch prevention | No |
| The 1,000-sequence lifecycle torture gate the spec mandates (`…reset.md:216-218`) | No |

**Fixtures.** Provenance is recorded and partly machine-checked, which is better than most of the crate:
`fixtures/quasar-wire/git-14bc428/manifest.json` pins protocol revision `14bc428…` (matching `protocol.pin`
and the submodule gitlink), a Quasar source revision, and a `derived_from` list naming exact Quasar files;
`wire_fixtures.rs:98-112` asserts that coherence against `protocol.pin`. Two caveats:

- **They are hand-authored, not source-derived.** `fixtures/quasar-wire/README.md` says so outright ("not
  recordings from a live server… All SDP is synthetic"). Only `sdp/signatures.json` is regenerable —
  `scripts/check/check-wire-fixtures.sh` re-runs `normalize-sdp` over the `.sdp` files and diffs. Every
  `signaling.json`/`control.json`/`input.json`/`invariants.json` entry and every raw `.sdp` body is typed by
  hand. `derived_from` is asserted only to have `len() >= 10` (`wire_fixtures.rs:108`) — nothing checks the
  named upstream files contain what the fixture claims. The spec's "source-derived wire tests"
  (`…reset.md:219-222`) is therefore not yet satisfied.
- **Several fixture assets are never exercised as protocol.** `sdp/video-av1.sdp`, `sdp/video-h265.sdp`, and
  `sdp/audio-no-mic.sdp` are normalized by `wire_fixtures.rs:127` but are not referenced from
  `signaling.json`, so they never appear inside an `Offer`/`Answer` frame or reach `Player`; only the
  separate harness crate loads them. The `error` and `bye` frames are decoded for shape and never dispatched
  — production handling of both lives solely in `media_gstreamer_macos.rs:447-454`, untested by `core`.

**Fake realism.** `harness/src/fake.rs` cannot produce most of the real failure surface. `FakeControl`'s
`create_session`/`prepare_session`/`mint_reattach`/`swap_source` (`:285-330`) always succeed apart from one
`fail_during_prepare` boolean; `stop` (`:322-333`) fails a configured number of times then always succeeds,
with a generic error carrying no status code — no 401, 409, 429, 5xx, or `Retry-After`. `FakeCandidate::attach`
(`:145-190`) unconditionally emits the full happy-path event sequence with `hardware: true`; there is no SDP
negotiation failure, ICE failure, or restart timeout. `drain` (`:242-251`) can emit only close code 4410.
`emit_baseline_metrics` (`:69-124`) produces clean monotonic synthetic numbers with no loss, gaps, or
NaN/negative edge cases. Tests asserting "the policy is deterministic" against this fake are weaker than
they read.
