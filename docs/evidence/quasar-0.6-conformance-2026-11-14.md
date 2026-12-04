# Quasar 0.6 conformance run (P06-021 / ACC-47)

- **Date:** 2026-11-14
- **Server:** `https://quasar.example.com`, Quasar 0.6 (the owner confirmed the version).
  qdev was unavailable (Caddy 502 because the gpu-test upstream is down), and the owner authorised
  this run against example for this occasion. The run used the API only; nothing on the rig was
  changed.
- **Server SHA:** not exposed to clients. The unauthenticated `/v1/version` and `/v1/health`
  return 404, and the login response carries no build identifier. Recorded as unknown.
- **Protocol SHA:** `ab2f4ac603bae2a14fffeeeef7fff782b4997d0b` (Photon's `protocol` submodule pin).
- **Client:** `quasar-harness trace`, release build of `main` at `0949ef1` plus this branch's tracer
  change, `--features candidate-gstreamer`. GStreamer 1.28.7 (Homebrew) with Photon's patched
  `applemedia` (`GST_PLUGIN_PATH=third_party/build/applemedia`), Apple M4 Pro.
- **Account:** the owner's account (admin role), device key `photon-harness-trace`.
- **App / profile:** `KDE Desktop`, profile `1080p60`, 15 s hold, microphone negotiated.

## Result

| Rung | Session | Transitions | First frame | First pong RTT | Stats POST | Final state |
|---|---|---|---|---|---|---|
| H.264 (`1080p60-h264`) | `fe6c4135-…` | 17/17 | 2.7 s after launch | 3.0 ms | 202 | stopped |
| HEVC (`1080p60-hevc`) | `7eed5471-…` | 17/17 | 1.9 s | 3.0 ms | 202 | stopped |
| AV1 (`1080p60-av1`) | `f65b6d0e-…` | 17/17 | 1.7 s | 3.1 ms | 202 | stopped |

The H.264 run's absolute timestamps start 5.9 s late because GStreamer rebuilt its plugin registry
on first load; the first-frame column is measured from `session created`.

Acceptance criteria:

- [x] All trace transitions complete for the H.264, HEVC and AV1 rungs the server offers
  (each launched explicitly through `PlayerAction::LaunchWithCodec`, `QUASAR_CODEC`; the server
  reported the requested codec on every session, and the tracer now fails a run on a mismatch).
- [x] Input ping/pong works (first pong 3.0 to 3.1 ms). Microphone: the mic m-line was offered and
  answered `sendonly` (muted, no device opened) on every run; the server accepted the answer.
- [x] Stats: the endpoint accepts a native batch. One hand-built `POST /v1/sessions/{id}/stats`
  per run returned 202. This does not show that Photon emits stats; it does not (defect 2).
- [x] `GET /v1/sessions` showed no non-terminal session after the runs (checked after each batch).
- [x] 1200-byte RTP: see below.

### Video path per run

Every run attached `<codec> -> parse -> vtdec_hw -> zero-copy surface -> Metal`, reported
`full-frame CPU copies = 0`, and passed the 600-decoded-frame log mark inside the hold.

### RTP packet size (C13)

A separate 6 s H.264 1080p60 run (the highest-bitrate rung, 8 Mbps nominal) ran under
`GST_TRACERS=stats`. On the receive pads, the largest buffer was **1190 bytes** (SRTP, including
the auth tag) and the average was 991 bytes, over 5,741 packets. The server's 0.6 default of RTP
packets of at most 1200 bytes holds, and the receive path decoded the stream cleanly. No receiver
change is needed.

## Defects and observations

Found by this run. None of them are server-side.

1. **Photon: explicit codec refused on a "risky" ladder.** On the first attempt the tracer's GStreamer
   was stock (no patched `applemedia`), so the device report said `av1: false`. The server then
   marked the `1080p60` profile `risky` (its AV1 rung is `ineligible`), while the HEVC and H.264
   rungs stayed `eligible`. `Player::launch` requires `profile.eligible` for an explicit codec, and a
   risky profile projects to `eligible = false`. So Photon refused the eligible HEVC and H.264
   rungs with "the selected codec and profile are no longer eligible". Any Mac without AV1 decode
   (M1/M2) hits this on every multi-codec ladder. The explicit-codec gate should check the chosen
   rung, not the profile aggregate.
2. **Photon: `Player` never posts session stats.** `Client::post_session_stats` has no production
   caller, so the native client sends no `session_metrics` today. The tracer posts one batch itself
   for this check.
3. **Audio start-up loss.** The audio jitter buffer counts 48 to 122 lost packets in the first
   second (rtpsource probation), with a few queue overruns while the 500 ms queue fills. Steady
   state shows 0 overruns and 0 underruns. Worth a look alongside the delay budget, but it does not
   block anything.
4. **Harness: the device report must match what the engine can decode.** The tracer's report
   follows the loaded `applemedia`. Run it with Photon's patched plugin, or AV1 is reported
   unsupported and the AV1 rung cannot be tested.

Filed: defect 1 as ACC-141, defect 2 as ACC-142.

## Reproduce

```sh
cargo build -p quasar-harness --features candidate-gstreamer --release
QUASAR_URL=https://quasar.example.com QUASAR_EMAIL=… QUASAR_PASSWORD=… \
QUASAR_APP="KDE Desktop" QUASAR_PROFILE=1080p60 QUASAR_CODEC=av1 QUASAR_HOLD_SECS=15 \
GST_PLUGIN_PATH=third_party/build/applemedia \
  target/release/quasar-harness trace
```

P06-082 repeats this run when 0.6.0 is tagged, and on qdev once it is back.
