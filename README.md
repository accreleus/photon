# Photon

Photon is the first-party, player-only native client for
[Quasar](https://github.com/accreleus/quasar), a self-hosted game-streaming system.

## Status

Photon entered an architecture reset on 2026-09-02. The existing Rust, Swift, and Phase 9 work is
an initial experiment retained as evidence; it is not the production direction or a compatibility
constraint. The approved specification is
[`docs/spec/native-client-architecture-reset.md`](docs/spec/native-client-architecture-reset.md)
and [GitHub issue #52](https://github.com/accreleus/photon/issues/52).

The first certified client targets Apple Silicon macOS. Linux x86_64 Wayland is the portability
proof and second production platform, followed by iOS/iPadOS, tvOS, Android, and Windows.

For a concrete, cited snapshot of what works today per platform, the merged PR history, the
evidence index, and open decisions for the maintainer, see
[`docs/STATUS.md`](docs/STATUS.md).

## Architecture direction

- Shared Rust policy owns Quasar control behavior, session state, compatibility, input meaning,
  capability reporting, and telemetry behind one state/action interface.
- The player shell owns accessibility, navigation, credentials, lifecycle, permissions,
  windows, focus, and input capture. It is one Rust application on GPUI; see
  [ADR-0004](docs/adr/0004-one-rust-ui-on-gpui.md).
- A replaceable media engine owns the dual-WebRTC receive path and input DataChannel.
- Hardware-native presentation adapters retain decoded frames in platform media or GPU memory;
  decoded frames and PCM never cross a shell boundary.
- GStreamer `webrtcbin` is provisionally selected as the macOS production media engine on the
  evidence recorded so far, with libwebrtc deferred as the mandatory comparator; see
  [ADR-0002](docs/adr/0002-media-engine-provisional-selection.md).

- On macOS a session can also stream over WebTransport, with PyroWave decoded on Metal
  ([`docs/spec/photon-pyrowave-webtransport.md`](docs/spec/photon-pyrowave-webtransport.md)).
  The agent's certificate hashes are fixed in the launch response, and only a launch's first
  attach uses WebTransport. If the agent rotates its certificate during a session, the session
  falls back to WebRTC; the next launch carries the new hashes.

The design decisions and primary-source comparison are documented in
[`docs/adr/`](docs/adr/) and
[`docs/research/native-client-architecture-options.md`](docs/research/native-client-architecture-options.md).

## Quasar Protocol

[`protocol/`](protocol/) is a Git submodule of the canonical
[`quasar-protocol`](https://github.com/accreleus/quasar-protocol) repository. Photon generates
control models from the exact OpenAPI document at the pinned submodule revision; contract changes
land in `quasar-protocol`, not in a Photon copy.

Clone or initialize with submodules:

```sh
git clone --recurse-submodules https://github.com/accreleus/photon.git
# Existing checkout:
git submodule update --init --recursive
```

NCR-01 established `protocol/openapi.yaml` as Photon's sole contract source and CI now rejects
protocol-pin or generated-model drift. See [#53](https://github.com/accreleus/photon/issues/53).

## Current experimental build

These commands verify the retained experiment while its implementation is replaced ticket by
ticket:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The engine's tests run with `cargo test -p quasar-client-core --features gstreamer-macos` on an
Apple Silicon Mac. Tests that need VideoToolbox skip, saying why, where it cannot run: a VM with
no GPU, or a sandboxed process (macOS Seatbelt) that cannot reach the VideoToolbox services. Set
`PHOTON_REQUIRE_VT=1` to make that skip a failure, on a machine that must exercise the real
decoder.

## Licence

Photon is released under the [MIT License](LICENSE), the same licence as Quasar.

Builds that bundle third-party components, such as the GStreamer runtime staged into the macOS app,
carry those components' own licences and obligations. They are recorded in
[docs/licenses](docs/licenses/).
