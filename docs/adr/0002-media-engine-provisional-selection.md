---
status: provisional
---

# Select GStreamer webrtcbin as the provisional production media engine (macOS)

Photon selects tuned GStreamer `webrtcbin` as the **provisional** production media engine for the
macOS reference client, per the bake-off rule in `docs/spec/native-client-architecture-reset.md`:
"If both candidates meet the gates within measurement error, choose GStreamer." Provisional means
the decision stands on the evidence gathered so far and is reopened if any rejection condition
below is met; it is not a final release sign-off.

## Status before this decision

`docs/reviews/2026-09-03/media-engine.md` reviewed the GStreamer candidate (PR #76) as "a working
demo, not yet a credible bake-off base," with three Critical findings: no jitter policy
(MED-01, `webrtcbin.latency` pinned to `0`), a shared presentation seam that CPU-mapped every
frame for both candidates and made the zero-copy gate unsatisfiable by construction (MED-02), and
a harness that could not run the live candidate at all (MED-03). PR #86 closed MED-01/04/05/06/07
(jitter policy ported from `quasar/web/src/webrtc/playout.ts`, NACK/ULPFEC wired, audio queue
moved and clocked, microphone attached pre-answer, bus watch added). PR #87 closed MED-02 and
MED-09/12 (native `CvPixelBuffer`/IOSurface path through a `CVMetalTextureCache`, 10-bit capsfilter,
real surface descriptor). PR #97 closed the live half of MED-03 (`--adapter gstreamer` runs a real
control plane, pinned TLS, and the real candidate against `observe_live`, which reports
`certifying: false` and names the lane that owes each unmet metric).

## Evidence this decision relies on

`docs/evidence/ncr-20-live-2026-09-03.md` (lab-host, AMD iGPU VA, session `b352fd58`; gpu-test, NVIDIA
RTX 5090, session `cc8d1323`) and `docs/evidence/ncr-21-2026-09-03.md` (zero-copy present path).

**Gates satisfied on live rigs today:**
- `FullFrameCpuCopies = 0` across 3665 frames (lab-host) and 3661 frames (gpu-test) — the zero-copy
  present path (NCR-21) is live on a real decoded stream, not only unit-tested.
- First frame from track attach: 84 ms (lab-host), 68 ms (gpu-test).
- `DecodeMs` p50 1.43–1.45 ms, p95 ~1.9–2.0 ms on both rigs.
- Jitter buffers adopted as designed: video opens at 100 ms and drops on latency; audio holds
  80 ms and never drops.
- NACK reaches the wire and repairs loss: 1941 NACKs over the lab-host run against 2 packets lost out
  of 46,960 received; gpu-test shows 353 NACKs against 0 lost of 19,913 received.
- The recovery ladder was exercised end to end against a real rig-app failure (three bounded
  attempts, growing backoff, exhaustion reported, session still deleted cleanly) — a genuine app
  defect on the rig, not a client fault.
- Clean stop and session hygiene verified live: `stop_ms` 71–75 ms, `cleanup_succeeded=true`, and
  `GET /v1/sessions` re-read shows no survivors after every run, including two Ctrl-C interrupts
  unwound through `SessionLease` to a `stopped` session.
- 100-cycle `configure → Attach → Stop` lifecycle test passes headless with `worst_shutdown=5.4ms`
  (MED-26), and the full verification matrix in NCR-21 §6 is clean (clippy, workspace tests,
  Swift typecheck, binding-drift check).

**Gates that remain unmeasured, stated plainly:**
- **Glass-to-glass and present cadence** are not measured. The receive-side plumbing
  (`abs-capture-time` extmap parse, NTP-64 conversion, PTS correlation) is implemented and
  unit-tested, and the harness confirmed the extension negotiated on the wire
  (`extmap-6`), but both runs were headless (`NullMetalSink`): there is no `CAMetalDrawable`, so
  `PresentIntervalMs` has zero samples and no g2g figure has ever been observed. This needs a
  display session, not a harness run.
- **Impaired-network profiles are not run.** Only `clean-lan` has live evidence; the spec's
  provisional floor (80 ms RTT ± 20 ms jitter, 2% random loss, short burst loss) is unexercised.
- **1080p120, 1440p120 and 4K60 are now run** — on lab-host, all three in HEVC
  (`docs/evidence/ncr-17-lab-host-2026-09-03.md`). They are `risky` for this device and the host
  granted them anyway: eligibility is advice, not enforcement. None reaches its nominal rate —
  4K60 sustains 38 fps, 1440p120 sustains 70, 1080p120 sustains 116 — and all three land in a
  240–320 Mpixel/s band, which is the shape of a host encoder limit rather than a client decode
  one (client `DecodeMs` p50 never exceeds 1.81 ms). **What is still unmeasured is 4K and 120 Hz
  at their nominal rates**, which needs a host that can encode them.
- **AV1 is unmeasured on lab-host and cannot be measured there.** The client advertises AV1 and
  lab-host's ladder marks `1440p60-av1` eligible, but every run negotiated HEVC: eligibility
  describes the *client*, and lab-host's iGPU has no AV1 encoder. The AV1 evidence is gpu-test-only.
- **The 100-cycle test passes against a live host: 100/100 on lab-host at `1080p60`**
  (`docs/evidence/ncr-17-lab-host-2026-09-03.md`). First frame p50 6 ms / p95 15 ms, stop p50 62 ms /
  max 109 ms, ~13.6 s per cycle. **No session leaked in any of six runs.**

  The number moved twice before it settled, for reasons unrelated to the system: judged on a clean
  stop, run 1 was 100/100 while two cycles never showed a frame; judged on the first-frame
  *metric*, runs 2–4 were 98, 94 and 95 of 100. Run 4's per-cycle diagnoses settled it — four of
  its five apparent failures **had reached the first-frame milestone and stopped cleanly with no
  `FirstFrameMs` sample**, because that metric is published on a one-second cadence and a session
  ending shortly after its first frame can miss it (#153). The gate is judged on the milestone,
  and run 6 hit that gap twice and passed those cycles, with the count printed.

  **One genuine failure was seen in 225 cycles**, in run 4: exactly one offer and one answer per
  peer, both answered, then the signaling WebSocket reset without a closing handshake after the
  audio answer, and no tracks — not the re-offer stall #133 fixes. Both runs that hit that shape
  were on a rig whose Postgres was about to die of ENOSPC (`quasar#94`); run 6 on the repaired
  stack saw none.

  Still headless, and the first-frame figures are warm-host reattach times rather than cold starts,
  because the host's app stays up between cycles — cycle 1 measures 65 ms against a p50 of 6.
- **H.265 is now exercised; AV1 crashes and remains unmeasured.**
  `docs/evidence/ncr-07-codecs-gpu-test-2026-09-03.md`.

  The original cause was neither the server nor the codecs: the harness never posted a device
  capability probe, and native profile lift requires one, so every run resolved against a missing
  probe and was floored to the H.264 rung whatever profile it asked for. With the probe posted,
  gpu-test resolves `1080p60` and `1440p60` to **hevc**, and the H.265 branch works —
  `h265parse -> vtdec_hw -> CVPixelBuffer` zero-copy, `FullFrameCpuCopies` 0 across ~2 460 frames
  per run, first frame 81–173 ms, clean stop, no leaked sessions.

  Two findings came out of it, and both matter more than the coverage tick:

  1. **H.265 adds ~269 ms of decode-stage latency** (p50), identical at 1080p60 and 1440p60,
     against 0.62 ms for H.264 on the same rig and build. Throughput is unaffected (~60 fps), so
     it is latency, not cost. Diagnosed in
     `docs/evidence/hevc-decode-latency-2026-09-03.md`: GStreamer's `vtdec` does not read the
     HEVC SPS, assumes level 6.2's picture-size limit for any stream, computes a 16-frame decoded
     picture buffer and holds it — 266.67 ms at 60 fps — while the sender sets `bframes=0` and the
     SPS declares `sps_max_num_reorder_pics=0`. Receiver-side, with no property to turn it off.

     **Fixed in the decoder** (#116, `docs/evidence/hevc-vtdec-patch-2026-09-03.md`): a patch to
     `vtdec` that reads `sps_max_num_reorder_pics` takes the same rig from 269.19 ms to
     **0.88 ms** p50, and the first frame from 154 ms to 58 ms. H.264 is unaffected — the patch
     cannot reach its code path, and three control runs agree. The patch is in-tree
     (`third_party/patches/gst-plugins-bad/`) with a reproducible build
     (`scripts/build/build-gstreamer-patched-macos.sh`), and
     `scripts/build/photon-macos-app.sh` stages it by default.

     **HEVC still must not be promoted above H.264 in the ladder** until that plugin actually
     ships: the fix is not upstream, so a stock build is still 269 ms, and the client's own
     capability report is what makes the host offer the rung. The report enforces it (2026-11-25):
     on macOS, as on tvOS, `codecs.hevc` is advertised only when the loaded `vtdec_hw` carries
     the patched plugin's marker (`capability::hevc_advertised`), so a build with the stock
     plugin (`PHOTON_PATCHED_APPLEMEDIA=0`) reports no HEVC. Releases carry the patched one.
     `PHOTON_ALLOW_STOCK_HEVC` overrides that in debug builds only.
  2. **AV1 segfaults the process** inside GStreamer's own `libgstapplemedia.dylib`
     (`create_format_description_from_codec_data` ← `gst_vtdec_handle_frame`, `EXC_BAD_ACCESS` at
     `0x2`) on the first frame handed to `vtdec`, on an M4 Pro whose
     `VTIsHardwareDecodeSupported(av01)` is `true`. The client's `codecs.av1 = false` currently
     keeps the host from ever offering the rung; that default is accidentally protective and
     should become a documented decision. A SIGSEGV also bypasses `SessionLease::Drop`, so the
     experiment that found this leaked a running session (deleted manually, confirmed gone) —
     crash-safe cleanup is not something the client can provide alone.
- **4K and H.265 above 1440p60 are unreachable** while AV1 crashes: the eligible rungs above
  1440p60 are AV1.
- Held jitter-buffer depth is not usably sampled (`rtpjitterbuffer.percent` reads 0 outside active
  buffering); RTT is absent by design for a receive-only client; CPU/GPU/power telemetry and the
  external glass-to-glass instrument lane are unimplemented. Microphone is gated off on lab-host
  (`stream.mic=false`), so MED-06's live send path is untested against a real mic offer.

## Why the libwebrtc comparator is deferred, not skipped

The spec makes pinned libwebrtc the **mandatory** comparator: "if it materially wins p95/p99
latency, recovery, pacing, or Apple viability, it becomes a small C++ media implementation." That
comparison did not run to a bake-off number. The reason is structural, not a scheduling gap: per
`docs/reviews/2026-09-03/media-engine.md` and `docs/licenses/libwebrtc-macos.md`, the pinned
`libwebrtc` 0.3.37 binding hands the application already-downconverted CPU planes rather than a
`VideoBufferType::Native` `CVPixelBuffer` (`media_macos/present.rs:84-87`; `media_macos/mod.rs:796`
logs `zero_copy_cvpixelbuffer_available=false`). It therefore fails the zero-copy gate
("no full-frame CPU map/readback/upload from hardware decode to presentation") regardless of any
latency number it might otherwise post. GStreamer's zero-copy path was reachable only because
`applemedia`'s `GstCoreVideoMeta` exposes the underlying `CVPixelBuffer`/IOSurface even though the
plugin does not officially export it (established empirically per NCR-21 §1); no equivalent path
is available through the current libwebrtc binding. Upgrading or patching the binding to expose a
native surface is a separate effort from this decision and has not been scoped or started.

The comparator remains buildable and more instrumented than GStreamer was at review time (a real
`get-stats` poll for jitter-buffer depth and freeze counts, an SDP profile-reconciliation module,
a Core Audio sink — all reusable if the binding gap closes). It is deferred pending that gap, not
disqualified as an engine family.

## Decision

GStreamer `webrtcbin` is selected **provisionally** as Photon's production media engine on macOS.
The macOS certification envelope, protocol coverage, and lifecycle behavior specified in
`docs/spec/native-client-architecture-reset.md` continue to apply; this record does not certify
any of them beyond what is stated above as measured.

## Rejection conditions

This decision is reopened if any of the following occurs:

- A live, on-screen (non-headless) run shows p95/p99 interaction latency, present cadence, or
  recovery time worse than browser parity on the same hardware and stream profile — the spec's
  release floor.
- A live impaired-network run (80 ms RTT ± 20 ms jitter, 2% loss, burst loss) fails to sustain the
  session or corrupts/freezes output while under-reporting the resulting latency.
- Apple artifact reproducibility or licensing compliance fails: the `gstreamer-macos-release-lock.json`
  chain cannot be reproduced, the compliance-approval record (`docs/licenses/gstreamer-macos.md`)
  cannot be obtained for the intended distribution regions, or the SBOM/relinking obligations
  cannot be met.
- A libwebrtc binding (a newer `libwebrtc` crate release, a patched fork, or a hand-rolled surface
  extraction) gains native `CVPixelBuffer`/IOSurface output, making a real zero-copy bake-off
  possible; if it then wins p95/p99, recovery, pacing, or Apple viability materially, libwebrtc
  becomes the selected engine per the spec's comparator rule.
- H.265/AV1, 1080p120/1440p120/4K60, or on-screen glass-to-glass evidence, once gathered, shows a
  gate failure not visible in the H.264/1080p60/headless evidence this record relies on.

## Fallback rule

A platform-specific adapter is permitted in place of GStreamer where certification evidence shows
a material quality gain on that platform, per the spec: "Prefer a common engine, but permit a
platform-selected adapter when certification shows a material quality gain." This provisional
selection does not foreclose that path on Linux or any later platform.

## Dependency provenance and license posture

- **GStreamer 1.28.10** / **libnice 0.1.24**, staged as an audited Homebrew-derived bundle under
  `Photon.app/Contents/{Frameworks,PlugIns/gstreamer,Helpers}`. License families in the runtime
  closure: LGPL-2.0/2.1-or-later and MIT (GStreamer core), LGPL-2.1-or-later/MPL-1.1
  (libnice-gstreamer), MPL-2.0 (`rsrtp`/`gst-plugin-rtp`, staged only for its AV1 RTP
  depayloader), plus Apache-2.0, BSD, and PCRE2/ORC dependencies. `gstreamer-macos-release-lock.json`
  pins the runner, Xcode, and bottle digests; `scripts/release/generate-gstreamer-sbom.sh` emits a
  file-level SPDX 2.3 manifest. A public release still requires an external compliance-approval
  record naming reviewer, date, and distribution regions (`docs/licenses/gstreamer-macos.md`); the
  committed `gstreamer-macos-compliance-approval.example.json` is a schema example only and does
  not itself authorize a release.
- **libwebrtc 0.3.37** (comparator only, not shipped): Apache-2.0 Rust bindings (LiveKit) around a
  prebuilt Google WebRTC binary (BSD-3-Clause core, mixed third-party licenses including
  LGPL/GPL-configurable `ffmpeg`) fetched at build time from a third-party GitHub release with no
  checksum verification wired into the build (`docs/licenses/libwebrtc-macos.md`, BLD-04/BLD-09). It
  has no SBOM entry today because it is not staged into any `.app`; if ever shipped, the same
  GStreamer-style obligations (license texts, patent/redistribution review, compliance approval)
  apply and are currently unmet.

## Further notes

- Full gate/finding detail: `docs/reviews/2026-09-03/media-engine.md` (MED-01…MED-26),
  `docs/evidence/ncr-20-2026-09-03.md`, `docs/evidence/ncr-20-live-2026-09-03.md`,
  `docs/evidence/ncr-21-2026-09-03.md`.
- The seam this decision selects an implementation for is `core/src/media_candidate.rs`
  (`CandidateRuntime`, `NativeSurface`, `CandidateIdentity`); it stays engine-neutral regardless of
  this selection.
- Superseded status: this record replaces the "pending bake-off" framing in
  [ADR-0001](0001-share-policy-select-media-by-evidence.md) and the corresponding README
  architecture bullet for macOS only; the Linux checkpoint and other platforms remain open per the
  spec.
