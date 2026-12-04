# Evidence index

Per-run evidence files land here, one file per verification run
(`<topic>-<date>.md`/`.json`). This file is the operator-facing index of what each one proves;
see `docs/STATUS.md` for the platform-level summary that cites them.

## `quasar-harness trace` (CONNECT-SPEC Step 0)

`quasar-harness trace` is the headless tracer CONNECT-SPEC Step 0 calls for: it runs the whole
sign-in -> probe -> library -> profiles -> launch -> signaling -> media -> input -> stop sequence
against a real control plane and prints exactly one line per transition, in order. It is not a
second implementation of the sequence — control-plane calls go through
`quasar_client_core::control::Client`, the same client the shell uses, and media goes through the
same `quasar_client_core::media_candidate::MediaCandidate` trait object
`HarnessRunner::observe_live` already drives for a live GStreamer session
(`harness/src/runner.rs`).

### Required environment

| Variable | Required | Meaning |
| --- | --- | --- |
| `QUASAR_URL` | yes | Control-plane base URL, e.g. `https://192.0.2.4:18443`. |
| `QUASAR_EMAIL` | yes | Account email for `POST /v1/auth/login`. |
| `QUASAR_PASSWORD` | yes | Account password. Never logged, never written to evidence, never `Debug`-printed (`TraceConfig` hand-rolls its `Debug` impl to redact it). |
| `QUASAR_APP` | yes | The app to launch — **exact** match on id or name, not a substring. A run that asked for one app and measured another is evidence about the wrong thing. |
| `QUASAR_PROFILE` | no | Launch profile id. Defaults to the server's `recommended_id` from `GET /v1/me/profiles?app_id=…`. |
| `QUASAR_HOLD_SECS` | no | How long to hold the session open after "first pong", before `DELETE`. Default 20. |
| `QUASAR_TLS_SHA256` | no | Pin the control plane's certificate. When absent, the run fetches `GET /v1/tls/certificate.pem` and derives a pin from it (trust-on-first-use), printing the fingerprint it used. |

### What it proves

Every line of the 17-line transition log corresponds to one step of CONNECT-SPEC Step 0: login,
device-capability probe, library, profiles, launch (session id + server-resolved codec), the
signaling socket opening, each peer connection's offer/answer, both ICE connections, the first
decoded frame, the input channel opening, the first `ping`/`pong` round trip, `DELETE`
acknowledgement, and the final `GET` confirming the session actually left `running`. A run that
prints all 17, in order, with a session id and a codec, is proof the sequence works end to end
against that server on that day — nothing more. It does not certify picture quality, sustained
throughput, or recovery under network impairment; see `quasar-harness --scenario recovery` /
`impaired` for those.

### Reading the log

Each line is `[<elapsed-ms>ms] <transition>`, elapsed since the run started (the same monotonic
convention as `Milestone::at_ms` elsewhere in this crate). On failure the process prints which
transition it was waiting for, the last WebSocket close code observed (if any) or the HTTP
status/error code, and exits non-zero. The session is always `DELETE`d on the way out — success,
failure, an interrupt, or a panic — so a failed run does not leak a session on a shared rig.

### Dry-run vs. real

Built without `--features candidate-gstreamer`, `trace` still runs the whole control-plane
sequence for real but drives a `FakeCandidate` for the media half — useful for exercising the
sequencing and cleanup logic without a GStreamer build, but **not evidence of real decode**. The
unit test proving the 17-line order (`harness/tests/trace_transitions.rs`) uses this fake-backed
path exclusively, against a scripted control plane, and is what `cargo test --workspace` runs.

**As of this writing, `quasar-harness trace` has only been run dry (fake control plane, fake
candidate, in `harness/tests/trace_transitions.rs`) — it has not yet been run against a real
Quasar server.** A real run, its session id, and the codec the server resolved belong in a new
`trace-<rig>-<date>.md` file here once one exists.
