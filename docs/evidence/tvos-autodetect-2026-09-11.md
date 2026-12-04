# tvOS automatic stream selection — implementation and validation

Worktree: `feat/tvos-simulator-prototype`, local changes. The control plane still
chooses the stream: native launch sends neither a profile override nor a stream block.
The tvOS client fetches the app-specific recommendation after probing, leaving the
server to resolve app defaults, user preference, and recommendation.

## Changes

- Real short H.264 constrained-baseline/main/high and HEVC Main fixtures pass through
  the same parser, VideoToolbox decoder, output caps, and native surface handoff used
  by playback. Hardware API support alone never enables HEVC. The probe independently
  tests 1080p and 2160p. AV1 remains false. Simulator permits software H.264 at at most
  1080p and never claims HEVC. These are format/size tests, not sustained-fps certification.
- tvOS supplies current screen-mode dimensions, display-link cadence, HDR capability,
  and measured network values. RTT warms the connection then takes the minimum of three
  HEAD requests. Bandwidth uses a same-origin web script of at least 50 KB and URLSession
  response-body timing/bytes; failures and cache-only results remain unknown. Requests
  use the selected server's trust policy and do not carry account credentials.
- Successful probes are cached for 24 hours, scoped to account, origin, OS, display,
  and binary modification date. A cached report still registers the actual decoder guard
  in the new policy runtime. Changed playback evidence can be posted without repeating
  network measurement. No post on each foreground.
- GStreamer's receive-only answer omitted TWCC/capture-time extension attributes. The
  fix supplies supported receive-extension caps before answer creation. GStreamer itself
  creates the answer; no SDP text rewrite or codec/profile selection is introduced.
  NACK/PLI, RTX, RED/ULPFEC and offered H.264 profile-level-id remain intact.
- Stats report the codec after a decoded buffer actually emerges, rather than echoing
  the launch response. Existing 1 Hz sampling / 5-second batching and device-key binding
  remain. Later probes include a bounded map of actual per-rung decode success, parsed
  H.264 profile when observed, presentation FPS when measured, and observation time.
  This map is in memory and cleared at authentication boundaries. It does not claim an
  unmeasured pacing pass, mean decode time, or presentation drop ratio, and is not a
  durable certification database.
- HUD shows the server-resolved codec, bitrate, FPS and resolution (including an external
  resolution override). It does not present nominal profile metadata as actual output.
- Debug tvOS tracing reads back only the current device's sanitized capabilities,
  app-specific recommendation, resolved stream/codec decision, and accepted stats.
  Bearers, device keys, account details, and raw HTTP responses are not logged.

## Automated evidence

Logs live in `/Users/dev/code/photon-tvos-checkpoints/`.

- `autodetect-twcc-test.log`: original answer regression failed with missing TWCC extension;
  same real answer test passed after receive caps were configured.
- `autodetect-native-tests.log`: 468 passed, 2 hardware tests excluded from routine suite.
  Includes offered baseline/main/high profile retention and HEVC answer acceptance.
- `autodetect-resize-probe.log`: both explicit Mac hardware tests pass. H.264 and HEVC
  decode at 1080p/2160p; a single pipeline handles 1080→2160→1080 without signaling.
- `autodetect-codec-policy.log`: telemetry uses observed H265 even when launch says H264;
  no observation reports unknown; rung evidence is posted later and cleared on sign-out.
- `autodetect-workspace.log`, `autodetect-clippy.log`, `autodetect-native-clippy.log`: pass.
- `autodetect-apple-checks.log`: full no-flags Apple checks pass (macOS, bindings, iOS both).
- `scripts/test-tvos-probe.sh`, controller routing and real callback tests: pass.
- Initial tvOS Simulator build passes. Final device/Simulator packaging and live checks
  are recorded separately below when complete.

The Mac hardware result does not certify Apple TV hardware, HDMI cadence, or live pacing.
The in-band fixture test establishes decode/native surface reconfiguration, not a bound
on live black-frame duration. Live TWCC feedback remains a separate verification.

## Handoff and reference differences

- Handoff says median RTT; reference `web/src/webrtc/capability.ts:125–137` warms once and
  takes `Math.min` across three timed requests. Photon follows the reference.
- Reference `ProfileCertification` at `capability.ts:282–300` has optional fields and its
  comment reserves population for a separate playback harness. The app records only
  available observations; it does not invent pass/fail thresholds or measurements.
- Older H.264-only/placeholder text in native-client.md predates the signed multi-codec
  amendment in control-api.md. Existing shared HEVC support and frozen generated models
  are retained. No protocol edits.
- `GET /v1/me/devices` is now a `devices` list under LP-SEC-01, not the older single-latest
  record. The tracer matches this application's device key and emits only capability fields.
- Upstream GStreamer 1.28.6 `_rtp_caps_from_media` builds codec caps without media attributes;
  the answer builder uses these caps. Explicit receive extension preferences restore the
  implemented TWCC/capture-time extensions through the normal answer path.
  Source: https://github.com/GStreamer/gstreamer/blob/1.28.6/subprojects/gst-plugins-bad/ext/webrtc/utils.c

## Seven live done-lines — not yet observed on Apple TV

1. Stored real Apple TV probe: pending installation and app probe.
2. High-confidence app recommendation / HEVC eligible / AV1 ineligible: pending live probe
   and operator-configured HEVC rung.
3. HEVC auto launch / server `rung resolved`: pending available host/profile and stream.
4. Host `AS-03 ABR live` after answer: pending live stream; answer regression alone is insufficient.
5. Accepted 202 stats and actual negotiated codec: pending live stream.
6. Live smaller/larger display PATCH with continued presentation: pending coordinated test.
7. Server decode-history fallback: not exercised. No false capabilities, fabricated degrading
   telemetry, or server profile/configuration changes were used to manufacture evidence.

No app replacement or session interruption is authorized by stale controller/session-end
messages. Coordinate current physical-session state with the originating task before install.

## Final package ready

- Final signed device and Simulator builds: PASS (`autodetect-device-app.log`,
  `autodetect-simulator-app.log`). Strict deep codesign verification: PASS.
- Device debug dylib SHA-256:
  `e081fe0765f0cfa00c512a749f25dca9c213406956bb8bfd6770257ef05648e3`.
- Device bundle: `build/tvos-device/Build/Products/Debug-appletvos/Photon.app`.
- Final formatting and whitespace checks pass. No installation or relaunch yet.
- Originating task notified for current safe installation window and clarification of
  normal live-display PATCH test scope. All seven hardware done-lines remain pending.

## Apple TV installation and actual hardware observations

After current user confirmation that the stream ended and Photon was at the library:

- Installed the verified signed artifact, preserving existing app data. CoreDevice reports
  bundle container `72FC75B8-AC74-4568-BE1A-DE94C098DBD4`, installation sequence 564.
- Launch confirmed; process 14403 runs from that new bundle. Saved sign-in restored.
- **Actual Apple TV decoder probe**, not the Mac result: hardware H.264 constrained-baseline,
  main, high and HEVC Main all decode through 2160p; AV1 remains false.
- First stored report had unknown display while scene activation was pending. The subsequent
  launch probe invalidated that cache entry and stored **3840×2160, 59.94 Hz, HDR false**,
  bandwidth **303603 kbps**, RTT **1 ms**, HEVC true, max decode height 2160.
- A user-driven launch was observed during capture. Recommendation confidence is **high**,
  recommended chain `720p60`. HEVC `1080p60-hevc` is eligible; AV1 rungs are ineligible with
  `codec_not_supported`. The 1080p60 chain reports existing
  `historical_client_performance_failed` on its H.264 rung. The 4K HEVC rung is risky with
  `browser_playout_unsupported`. Read-only source shows this soft browser-risk check is
  unconditional on native/browser client type (`eligibility.go:184–186`).
- Server resolved **720p60 H.264, 4500 kbps**, not an HEVC stream. Host log:
  `time=2026-09-11T13:32:05.472Z ... msg="rung resolved" ... device_hevc=true device_av1=false device_max_decode_height=2160 failed_rungs=[] floor_fired=false result_rung=720p60-h264 result_codec=h264 err=<nil>`.
- Current test session: `91890a9d-58d4-4c02-8ca6-ee8d7b56d46b`. Host at 13:32:06.534272Z:
  `remote answer received (1230 bytes) — abs-capture-time extmap=true twcc extmap=true`.
  Earlier old-build answer at 13:30 had both false. The negotiation fix is verified live.
- Stats repeatedly accepted **202**, five-sample batches, actual `video/H264` decoder codec.
- Host logs `AS-03 ABR armed (mode=smooth)` with bounds 1500–4500 kbps. No `ABR live` line
  observed. This is not proof feedback is absent: `abr_glue.rs:689–706` seeds the estimator
  at its ceiling before registering the change notification, and 708–710 explicitly say
  no notification fires while pinned at max. Feedback closure remains unverified; no
  impairment or fabricated telemetry was introduced to make a log appear.

Live done-line status: 1 observed; 2 observed high-confidence/HEVC-eligible/AV1-ineligible,
with higher chain restrictions; 3 server probe binding observed but HEVC stream not observed;
4 answer preservation and ABR armed observed, feedback estimate not observed; 5 stats202 and
actual codec observed (admin UI not inspected); 6 live resize not performed; 7 no fake history.

Bounded diagnostic capture is allowlisted and capped at 256 lines in
`autodetect-hardware-safe.log`. Its console process remains attached to the user-owned app
(exec session 41387); **do not send a catchable signal to devicectl**, which forwards it to the
app. No subsequent install/restart is authorized while this stream is active. Await the
user's picture/audio confirmation in the originating task; no competing launch is needed.

## Read-only admin inspection and resize limit

User verified the updated build's picture at 720p; audio was not explicitly reconfirmed.
The older session 91890a9d ended at 13:32:42; a later user launch started session
`faf8a520-2242-4709-b090-45b467a05b42` at 13:34:47. The opened admin page confirms it is
running. Neither session was modified by the agent.

The user-announced down/up test cannot run within either 720p session: their resolved
`stream.rungs` is exactly `[[1280,720]]`. Frozen control-api.md:3361–3376 requires the
requested external stream size to be in that list, with fixed 16:9 steps filtered to no
larger than launch. 720p is the floor. No invalid PATCH was attempted and no setting needs
restoration. Internal app render size is a different control and would not test decoder
format changes, so it was not substituted.

Admin diagnostics for faf8a520 show:

- Server-resolved and client-decoded codec both H.264; selected rung 720p60-h264.
- Actual Vulkan encoder caps NV12 1280×720 at 60/1, VulkanImage zero-copy, CBR 4500 kbps.
- At observation: agent 60 fps, ~4.5 Mbps, encode p50 ~1.7 ms / p95 ~2.3 ms, no agent drops.
- Client ~59.9 fps, reported round trip ~2.1 ms, decode ~1.7 ms, no freezes, one dropped frame.
  The admin page labels this panel “Browser latest” even though Photon submits native stats.
- Adaptation: 4.5 Mbps setpoint; no GCC estimate, ladder-rung or streamed-height data.
- Trace “Nominal” is explicitly **host-only evidence, clock unmeasured**. Its transport RTT
  and loss series and several client pacing/visibility series have zero samples. Missing
  samples are not zero loss or evidence of a closed RTCP/TWCC loop. The latest summary and
  normalized trace have different available fields; the page alone does not localize that gap.
- A later stored capability echo includes real playback observations for 720p60-h264:
  decode_pass true, h264_profile_decoded constrained-baseline, present_fps 59.9418577.

A screenshot of the visible evidence panel was displayed in the task. Only Diagnostics and
its evidence disclosure were expanded; no configuration, profile, session, authentication,
or credential state was changed. The page and stream remain open.

Remaining gates require an agreed higher-resolution session for HEVC and live resize,
and direct feedback evidence for TWCC. Existing recommendation/history restrictions are
reported for the operator; no server fix or false-history reset is part of this work.
