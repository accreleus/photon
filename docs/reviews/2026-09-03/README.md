# Photon architecture and code review — 2026-09-03

- **Baseline reviewed:** `main` @ `e0c1e64` (NCR-01..05 merged, PRs #72–#76).
- **Method:** five independent read-only review lanes (shared policy, media engine, macOS shell, UI vs Quasar v3, build/CI), each verified against the pinned `quasar-protocol` (`git-14bc428`) and the Quasar server/web-client source.
- **Spec of record:** `docs/spec/native-client-architecture-reset.md`, issue #52.

## Verdict

The NCR-01..05 tree builds and its default-feature tests pass, but it is not yet a foundation for the reference client. The new shared policy (`core/src/player.rs`) is unreachable from any shell, disagrees with itself about playback phase, and sits on a media seam too narrow for the protocol. The GStreamer candidate reaches first frame but has no jitter policy, no loss recovery, unclocked audio, no microphone, and a presentation seam that forces full-frame CPU copies for every engine. The macOS shell orchestrates the protocol itself over the legacy FFI, ships a global ATS bypass, and drops modifier keys. The visual layer implements the retired v1 design.

None of this is a rewrite. Each lane found sound pieces to keep: `keymap.rs` (all 110 mappings verified), `health.rs`, `wire.rs::normalize_sdp`, the answerer sequencing and dual-PC lifecycle in the GStreamer engine, the Keychain/input-capture/gamepad/display-link plumbing in Swift, the FSM-driven orb loader and session overlays.

## Findings by lane (Critical/High only; full tables in the lane reports)

### Shared policy (`core/`) — report `shared-policy.md`, ticket #77
| ID | Sev | Finding |
|---|---|---|
| POL-01 | Critical | `Reconnecting` unobservable: `reconcile_phase` overrides `next_playback_phase` in the same tick |
| POL-02 | Critical | Second host offer closes socket with 4400; ICE restart and reattach require it (`signaling.md` §Mid-session reconnection) |
| POL-03 | Critical | `SignalingMessage` has no `pc`; audio answer/ICE read by server as video. Parallel `wire::SignalingFrame` is correct |
| POL-04 | Critical | `dispatch(SendInput)` deep-clones full state and bumps revision per sample (1000 Hz) |
| POL-05 | High | `problem` cleared on every dispatch; errors survive one snapshot |
| POL-06 | High | No clock, no backoff; reattach budget bypassed when shutdown fails |
| POL-07 | High | Version handshake off by default; generated enums have no unknown-variant fallback |
| POL-08 | High | `X-Quasar-Client-Version` never sent; 426 unmapped |
| POL-09 | High | Microphone unreachable and irrecoverable after first audio answer |
| POL-10 | High | Two media seams (`MediaEngine` vs `MediaCandidate`); Player drives the narrow one |
| POL-11 | High | `SessionRecovery` detached from `Player`; shell orders protocol steps |
| POL-12 | High | No app swap in policy |
| POL-13 | High | No held-input release |
| POL-14 | High | Gamepad buttons `Vec<u8>` destroys analog triggers |
| POL-15 | High | Scroll `i32` with no macOS→wire scaling (~120× too slow) |

### Media engine — report `media-engine.md`, tickets #78, #79
| ID | Sev | Finding |
|---|---|---|
| MED-01 | Critical | `webrtcbin.latency = 0`: no jitter policy; browser receiver documents this micro-stutters (#108) |
| MED-02 | Critical | `MetalSink` accepts only `Vec<u8>` planes; zero-copy unreachable for both candidates (5 CPU copies/frame today) |
| MED-03 | Critical | Candidate emits 5 of 13 required harness metrics; CLI refuses the live adapter; no bake-off path |
| MED-04 | High | Audio leaky queue before depayloader; `osxaudiosink sync=false` |
| MED-05 | High | No `do-nack`, no FEC; sender's RTX/ULPFEC dead weight |
| MED-06 | High | Microphone unimplemented |
| MED-07 | High | No bus watch; errors seen by 1 Hz poll |
| MED-08 | High | Input, vsync tick and 2 s blocking stop serialize on one mutex on the Swift main actor |
| MED-09 | High | NV12-only caps; P010/10-bit fails negotiation |
| MED-10 | High | Recovery/first-frame timeouts terminal, not bounded retry |

### macOS shell — report `macos-shell.md`, ticket #80
| ID | Sev | Finding |
|---|---|---|
| SH-01 | Critical | `NSAllowsArbitraryLoads=true` — global ATS bypass |
| SH-02 | Critical | No `flagsChanged` handling: bare modifier keys never sent |
| SH-03 | High | `player.rs` has zero UniFFI exports; shell orchestrates over legacy `ffi.rs` |
| SH-04 | High | Duplicate control-plane clients (Rust + Swift) |
| SH-05 | High | Hand-rolled `ControlModels.swift` instead of generated models |
| SH-06 | High | No custom-CA / pinned-certificate support |
| SH-07 | High | `contentsScale` never updated on display change |

### UI vs Quasar v3 — report `ui-vs-quasar-v3.md`, ticket #81
Theme is entirely v1 (Space Grotesk/JetBrains Mono, six-stop violet→cyan, hex ink scale, 5-tier radii); v3 is oklch surfaces, single violet accent, IBM Plex Sans/Mono + Michroma, 4/8/12 radii, glass materials. HUD is three fixed overlays, not the v3 dockable pill/shelf. Missing screens: HTTP-warning/CA-trust, version skew/about, audio/mic settings, diagnostics bundle. Accessibility: one `accessibilityHint` in the whole view tree, no Dynamic Type. Keep: `NavigationSplitView` IA, orb loader, session overlays, search pill, roving gamepad focus (extend shell-wide).

### Build/CI — report `build-ci.md`
| ID | Sev | Finding |
|---|---|---|
| BLD-01 | High | `gen-bindings.sh --media` defaults to `media-macos`, dropping `mediaRuntimeProbe` the app calls |
| BLD-02 | High | CI never builds either macOS media feature |
| BLD-03 | High | libwebrtc prebuilt fetched at build time; invisible to audit/SBOM/licenses |

Healthy: fmt/clippy/tests green on all features locally; OpenAPI regeneration byte-identical; CI is PR-gated; no stale `contracts/` snapshot.

## Remediation plan

| Ticket | Branch | Scope | Lane |
|---|---|---|---|
| #77 NCR-19 | `feat/NCR-19a-control-compat`, `feat/NCR-19b-player-policy` | Player as the single policy over `MediaCandidate`, exported via UniFFI; all POL-* | Opus |
| #78 NCR-20 | `feat/NCR-20-gst-transport` | Jitter policy, NACK/FEC, audio clock, mic, bus watch, bounded recovery, lock contention, stats | Opus |
| #79 NCR-21 | `feat/NCR-21-zero-copy-present` | CVPixelBuffer→CVMetalTextureCache path, P010, honest presentation metrics, g2g from abs-capture-time, 100-cycle test | Opus |
| #80 NCR-22 | `feat/NCR-22-shell-security-input` | Remove ATS bypass, per-server HTTP acknowledgement + cert pinning, flagsChanged, contentsScale | Sonnet |
| #81 NCR-23 | `feat/NCR-23-v3-visual-system` | v3 tokens/fonts, restyle login/library/details/loader/overlays, accessibility labels | Sonnet |
| — | `chore/build-hygiene-bld` | BLD-01..09 | Sonnet |

Follow-ons after these land: shell migration onto exported `Player` (deletes `ControlClient.swift`, `ControlModels.swift`, most of `AppState.swift`); HUD consolidation to the v3 pill/shelf; NCR-06 libwebrtc comparator on the new presentation seam; NCR-07 bake-off; then NCR-09..18 product tickets, and the iOS/iPadOS and Linux shells on the same policy and seam.
