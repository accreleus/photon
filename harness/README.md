# Photon media-candidate harness

This crate is the conformance and measurement runner for Photon's media engines. It replaces the
prior P9 headless-libwebrtc harness. GStreamer `webrtcbin` is the real candidate today (ADR-0002);
the libwebrtc comparator it was built to compare against structurally fails the zero-copy gate and
was retired from the buildable tree (issue #219, `spike/libwebrtc-media-macos/`). Candidate
implementations plug into `MediaCandidate`; the runner, scenario, native-surface descriptor,
clock, metrics, network profiles, and evidence format do not change between engines.

The default executable is deliberately deterministic and does not contact Quasar:

```sh
cargo run -p quasar-harness -- \
  --adapter fake-gstreamer \
  --topology impaired-wifi \
  --scenario recovery \
  --wire h264-abr-fec \
  --profile 1080p120
```

`fake-gstreamer` and `fake-libwebrtc` prove adapter selection and scenario parity only. Their
reports are never streaming evidence. NCR-05 adds the real, feature-gated GStreamer adapter to the
same CLI.

Every run proves the common baseline: canonical normalized SDP from the selected current/previous
fixture pack, two Quasar peer connections, trickle ICE, ordered/reliable canonical input, hardware
decode, video, audio, and terminal stop. Each run then exercises exactly one isolated scenario:
`baseline`, `microphone`, `recovery`, `reattach`, `takeover`, or `swap`. Takeover and source swap use
different server sessions because takeover terminally closes the first one. The same scenario matrix
is run for each real candidate and wire-signature/encoder-family cell.

A session lease starts immediately after the control plane returns a session ID, before signaling is
prepared. It calls stop after success, ordinary errors, partial-start failures, and panic unwinding;
a failed explicit stop is retried by the guard. Network shaping is applied only after first-frame
delivery and is cleared before teardown, including errors and unwinding.

The runner requires samples for first-frame, decode, frame age, queue-to-present, presentation
interval, stale drops, audio queue depth/underruns, recovery, CPU/GPU use, glass-to-glass,
input-to-photon, and full-frame CPU copies. Continuous measurements require enough samples to make
tail percentiles meaningful. Each sample carries its permitted provenance: media-candidate,
presentation, audio, host telemetry, or an independent physical probe. Glass-to-glass and
input-to-photon are rejected if emitted by the candidate under test. Every distribution preserves
count/min/max and reports p50/p95/p99. Both candidates receive the same versioned opaque
native-surface descriptor and the same injected monotonic clock. Pixel buffers, PCM, and OS objects
never enter the contract.

Runtime reports default to `artifacts/runtime/`, which is ignored by Git and separate from
`fixtures/wire/`. Synthetic adapters are structurally identifiable and can never produce certifying
evidence. The writer and stdout path recursively redact bearer/signaling tokens, credentials,
fingerprints, candidates, server URLs, and network addresses before export. Discovery records
include only non-secret ICE presence, never ICE credentials or candidates.

The four stable network names are `clean-lan`, `wifi`, `impaired-wifi`, and `vpn`. The impaired
profile encodes the provisional release floor: 80 ms RTT, 20 ms jitter, 2% random loss, and a short
250 ms burst. A real run applies shaping after connection and always clears it, as required by the
repository's `quasar-netem` operating instructions. Evidence records whether the controller is
`noop`, `synthetic`, or `live`; a no-op controller cannot certify Wi-Fi, impaired-Wi-Fi, or VPN
cells.
