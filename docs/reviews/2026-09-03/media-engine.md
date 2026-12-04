# Photon media engine review — NCR-05 GStreamer candidate (PR #76, HEAD e0c1e64)

Reviewer lane: senior real-time media / systems. Read-only. No live rig sessions.

---

## (a) Verdict

The GStreamer candidate is a working demo, not yet a credible bake-off base. It gets three
structural things right — one webrtcbin per Quasar PC, remote-description-before-answer with early
ICE queueing, and a leaky queue placed after (not before) VideoToolbox decode — and it is honest in
its logging about the CPU-mapped frame path. Everything downstream of "pixels arrive" is either
missing or set to a value the reference implementation already measured as harmful.

Three findings make a same-hardware bake-off unrunnable today, in priority order.

First, jitter policy does not exist. `webrtcbin.latency` is pinned to `0` ms
(`media_gstreamer_macos.rs:38,832`). The spec flagged the 200 ms default as a *rejection risk*; the
response was to jump to the opposite extreme rather than to build the policy the seam is supposed to
own. Quasar's working browser receiver does the opposite: `web/src/webrtc/playout.ts:8-10` records
that "a near-zero jitter buffer micro-stutters at presentation (invisible to getStats loss/freeze)"
(issue #108) and runs a per-tier adaptive playout controller with a floor that never re-inflates.
Meanwhile the sender deliberately negotiates NACK/RTX with `rtx-time=125`
(`quasar/node-agent/src/session/pipeline/webrtc.rs:62,302-310`) and ULPFEC/RED with an auto
percentage controller (ibid. 325-355, 420-510). A 0 ms receive buffer cannot hold a packet long
enough for either mechanism to land, and Photon never sets `do-nack` on its receive transceiver at
all, so it never emits the NACKs the sender's RTX exists to answer. On the spec's own impaired floor
(80 ms RTT, ±20 ms jitter, 2 % loss, 250 ms bursts) this candidate will corrupt or freeze while
reporting a flattering latency number. Browser parity is the stated release floor and this is below
it by construction.

Second, the copy path is not merely non-zero-copy — the *shared* Apple presentation adapter makes
zero-copy unreachable for **both** candidates. `MetalSink::upload` accepts only
`FramePixels::{I420,Nv12}`, which are `Vec<u8>` (`media_macos/present.rs:38-63,137-141`). Any engine
that wants to present must first CPU-map and repack. So NCR-06/07 as currently seamed would compare
two CPU-copy paths and could never satisfy the spec's zero-copy gate ("no full-frame CPU
map/readback/upload from hardware decode to presentation"). The seam, not the GStreamer code, is the
blocker: `MetalSink` needs a `CVPixelBuffer`/`IOSurface` variant plus a `CVMetalTextureCache` render
path before either candidate is measured.

Third, the measurement lane is not wired. The candidate emits five of the thirteen metrics the
harness itself demands: `FirstFrameMs`, `DecodeMs`, `PresentIntervalMs`, `RecoveryMs`,
`FullFrameCpuCopies`. `harness/src/runner.rs:699-714` requires `FrameAgeMs`, `QueueToPresentMs`,
`StaleFrameDrops`, `AudioQueueDepthMs`, `AudioUnderruns`, `CpuPercent`, `GpuPercent`, `GlassToGlassMs`
and `InputToPhotonMs` as well, so `HarnessRunner::run` would reject a live GStreamer run before it
produced any evidence. The CLI never gets that far — `harness/src/main.rs:108-114` hard-refuses
`--adapter gstreamer`. The "refuses to emit live evidence with fakes" claim therefore holds, but only
because the harness cannot run the live candidate at all; there is currently no path from this code
to a bake-off number. Note the asymmetry: the libwebrtc comparator already polls real receiver stats
(`media_macos/mod.rs:480`, jitter-buffer depth, freeze count) while the GStreamer candidate calls
`get-stats` on webrtcbin never. A comparison run today would be instrumented on one side only.

Two further gaps make the candidate incomplete against the spec independent of the bake-off: audio
is unclocked and structurally lossy (`osxaudiosink sync=false` behind a 20 ms leaky queue placed
*in front of* the depayloader — the exact mistake fixed on the video branch), and microphone is
absent, returning a `Contract` error, so the `Microphone` harness scenario cannot pass and Quasar's
two-m-line audio offer (`protocol/signaling.md:80-105`) is unanswered. AV1 is rejected at caps
(`media_gstreamer_macos.rs:1950-1956`) though the harness models a `WireSignature::Av1`.

**What the bake-off must measure**, once the above are fixed:

- Glass-to-glass p50/p95/p99 derived from the sender's always-on `abs-capture-time` RTP header
  extension (`quasar/node-agent/src/session/pipeline/rtp_ext.rs:112-124`), not from a luma overlay.
  `media_macos/latency.rs:5-11` asserts g2g is unreadable without an overlay; that claim is stale
  and is the single cheapest honest-latency win available to both engines.
- Held jitter-buffer depth and its target over time, sampled the same way on both engines, on all
  four network profiles. Median-only wins are excluded by the spec; a candidate that wins p50 by
  running a 0 ms buffer must be visibly losing on buffer depth and freeze count.
- Present cadence measured at `CAMetalDrawable.presentedTime`, not at command-buffer submit.
- Full-frame CPU map/copy count per frame, on the same presentation adapter, after the adapter gains
  a native-surface variant. A zero-copy claim from either engine is otherwise untestable.
- Recovery: post-restart nominated candidate-pair change *and* time to first post-restart presented
  frame, on both PCs, with the sender's RTX/FEC actually reachable.
- 100 connect/teardown cycles with bounded shutdown. No such test exists in the repository today.

---

## (b) Findings

| ID | Sev | file:line | Problem | Evidence | Proposed fix |
|---|---|---|---|---|---|
| MED-01 | Critical | `core/src/media_gstreamer_macos.rs:38,832` | `WEBRTC_LATENCY_MS = 0` disables the receive jitter buffer entirely. No adaptive playout, no floor, no target, no drop-on-latency policy — the spec assigns "jitter policy" to this seam and it is unimplemented. | Constant `const WEBRTC_LATENCY_MS: u32 = 0;` passed as `.property("latency", WEBRTC_LATENCY_MS)`. The reference receiver does the opposite: `quasar/web/src/webrtc/playout.ts:8-10` "a near-zero jitter buffer micro-stutters at presentation (invisible to getStats loss/freeze)" (#108), with a tiered `playout0_ms` and an adaptive descent-with-floor controller. | Port the browser's playout policy: start at the tier's `playout0_ms`, adapt down toward a floor, never re-inflate. Drive `webrtcbin.latency` (or the `rtpjitterbuffer` directly via `new-jitterbuffer`) from that controller, and expose the current target as a metric. |
| MED-02 | Critical | `core/src/media_apple/present.rs:38-63,137-141`; `core/src/media_gstreamer_macos.rs:2133-2153` | The shared presentation seam accepts only CPU byte planes, so every candidate must full-frame CPU-map. The spec's zero-copy gate cannot be satisfied by any engine through this interface, which invalidates the copy-path axis of NCR-06/07. | `MetalSink::upload(&mut self, pixels: &FramePixels)`; `FramePixels::Nv12 { y: Vec<u8>, uv: Vec<u8> }`. `sample_to_nv12` maps the decoded buffer readable and `copy_rows` repacks both planes into fresh `Vec`s. | Add a `FrameSurface::CvPixelBuffer(IOSurface handle)` variant to the sink trait and a `CVMetalTextureCache`-backed render path. Keep `FramePixels` only as the software fallback. Gate NCR-06 on this landing first. |
| MED-03 | Critical | `core/src/media_gstreamer_macos.rs` (whole file); `harness/src/runner.rs:699-714`; `harness/src/main.rs:108-114` | The live candidate emits 5 of the 13 metrics the harness requires, and the CLI refuses to run it, so no bake-off evidence can be produced. | Only `FullFrameCpuCopies` (l.569), `PresentIntervalMs` (l.1080), `RecoveryMs` (l.1623), `FirstFrameMs` (l.1691), `DecodeMs` (l.2060) are emitted. `require_metrics` demands `FrameAgeMs`, `QueueToPresentMs`, `StaleFrameDrops`, `AudioQueueDepthMs`, `AudioUnderruns`, `CpuPercent`, `GpuPercent`, `GlassToGlassMs`, `InputToPhotonMs` in addition. `main.rs` returns an error for `Adapter::Gstreamer` before setup. | Emit the presentation metrics from the present worker (frame age at dequeue, queue-to-present, drop counter), audio metrics from an audio-branch probe, host metrics from a telemetry adapter, and g2g/input-to-photon from the external probe lane. Then enable the live adapter behind a real control/probe/surface adapter set. |
| MED-04 | High | `core/src/media_gstreamer_macos.rs:2206-2231` | Audio leaky queue sits **in front of** `rtpopusdepay` with `max-size-time = 20 ms` — the identical fragment-level drop mistake the PR says it fixed on video — and `osxaudiosink` runs `sync=false`, so playback has no clock. | `source.link(&queue…)` then `queue → rtpopusdepay → opusdec → audioconvert → audioresample → osxaudiosink`; `AUDIO_QUEUE_TIME_NS = 20_000_000`; `.property("sync", false)` on the sink. `opusdec` sets `use-inband-fec` and `plc`, both of which need the *following* packet / a detectable gap, which a silent upstream leak destroys. | Move the leaky queue after `opusdec`, size it in decoded time, keep the RTP side non-leaky and bounded by the jitter policy of MED-01. Clock the sink (`sync=true`) or implement explicit drift correction, and count underruns/queue depth as metrics. |
| MED-05 | High | `core/src/media_gstreamer_macos.rs:822-834` | The receive transceiver never enables NACK, and no FEC is configured, so the sender's negotiated RTX (`rtx-time=125`) and ULPFEC/RED are dead weight. Combined with MED-01 the client has no loss recovery whatsoever. | Only `latency` and `bundle-policy` are set on `webrtcbin`; there is no `do-nack`, no `fec-type`, and no transceiver configuration anywhere in the file. Sender side: `quasar/node-agent/src/session/pipeline/webrtc.rs:302-310` (`do-nack=true`), `325-355` (`fec-type=ulp-red`), `62-72` (`rtx-time=125`). `rtpulpfecdec` is listed as a required element at `media_gstreamer_macos.rs:206` but never wired. | Set `do-nack` on the video transceiver and verify `red`/`ulpfec` payload types survive into the answer; assert in a wire test that the answer keeps the sender's `rtcp-fb nack` and `red/ulpfec` lines. |
| MED-06 | High | `core/src/media_gstreamer_macos.rs:1862-1864` | Microphone is unimplemented (`SetMicrophone` returns a `Contract` failure), so a mic-granted session cannot be answered correctly and the `Microphone` harness scenario can never pass. The spec makes mic a first-release requirement with no renegotiation. | `CandidateCommand::SetMicrophone { .. } => Err(CandidateFailure::Contract("microphone capture is not part of the NCR-05 candidate"))`. `protocol/signaling.md:80-105`: the mic m-line is present in the **first** audio offer or not at all, and the client answers `sendonly`, attaching/replacing the track with no signaling. | Add an `osxaudiosrc`-backed sendonly path on the audio webrtcbin, attached at answer time and swapped via the sender's pad, so enable/disable/device-change never renegotiates. |
| MED-07 | High | `core/src/media_gstreamer_macos.rs:1484-1497,1519-1521,542-544` | There is no bus watch. Pipeline errors and EOS are discovered by a 1 Hz poll from `run_engine`'s ticker, so a fatal element error can go unobserved for up to a second and the terminal state is delayed by that much. | `check_bus` is only reached from `_ = ticker.tick()` where `ticker = interval(Duration::from_secs(1))`. `MessageView::Error` returns an `anyhow` error from the poll, not from a watch. | Attach `bus.add_watch`/`bus.set_sync_handler` and forward errors onto the existing `fatal_tx` channel; keep the ticker for latency reporting only. |
| MED-08 | High | `core/src/ffi_media.rs:695,707,716,752`; `core/src/media_gstreamer_macos.rs:174-182` | `send_input`, `present_tick`, `set_present_pacing` and `stop` all serialize on one `Mutex<Option<ActiveMediaSession>>`; `stop` holds it while blocking up to 2 s, and it is called from the Swift main actor. A 1000 Hz mouse contends with a 120 Hz vsync tick on that lock, and teardown can stall the UI thread. | `self.session.lock().expect("session lock")` in all four methods; `InteractiveSession::stop` does `rx.recv_timeout(Duration::from_secs(2))`, and `Drop for InteractiveSession` additionally drops the tokio `Runtime` inline. `MediaSessionController.stop()` (`shells/macos/.../MediaSessionController.swift:175-188`) is `@MainActor`. | Hold input and tick senders in `Arc`s cloned out of the mutex once at `start`, so the hot paths never take it. Make `stop` non-blocking (signal + detached join) or move the wait off the main actor. |
| MED-09 | High | `core/src/media_gstreamer_macos.rs:1995-2002,2116` | The video branch hard-codes an NV12 capsfilter with no converter, so any non-NV12 decoder output (P010 for 10-bit HEVC, or any driver-side format drift) fails negotiation and kills the session. There is no path to 10-bit/HDR, contrary to "the pipeline remains 10-bit/HDR-ready". | `capsfilter` with `video/x-raw, format=NV12`; `sample_to_nv12` additionally errors on any other format (l.2135-2137). No `videoconvert` is staged in `scripts/build/stage-gstreamer-macos.sh` plugin list. | Accept `NV12` and `P010_10LE` in the capsfilter, carry the caps' colorimetry into the presentation adapter, and select the Metal texture format from the frame rather than assuming 8-bit BT.709. |
| MED-10 | High | `core/src/media_gstreamer_macos.rs:1484-1497,533-541` | Recovery failure and slow start are terminal, not bounded-retry. An 8 s unsuccessful ICE restart or 12 s without a frame returns `Err` from `run_engine`, ending the session. The spec requires automatic reconnection across transient loss. | `check_bus` returns `"{} ICE recovery exceeded {} ms"` when `recovery_deadline` passes; the `first_frame_timeout` arm returns `"no decoded video frame within {} ms"`. Both propagate to `observer.on_conn_event(Failed)` at l.136. | Convert both into bounded retry with backoff (fresh restart request, then token re-mint / reattach) before declaring a terminal state, and report the attempt count. |
| MED-11 | Medium | `core/src/media_gstreamer_macos.rs:849-855` | Local trickle candidates are emitted with `sdp_mid: None`. The protocol documents `sdpMid` alongside `sdpMLineIndex` on every candidate. | `IceCandidate { candidate, sdp_mid: None, sdp_mline_index: Some(index) }`; `core/src/signaling.rs:113-118` skips serializing `sdpMid` when `None`; `protocol/signaling.md:35,41` show both fields. Inbound candidates are also reduced to `sdp_mline_index.unwrap_or(0)` (l.1309, l.1382). | Read the mid from the local description's m-line at `index` and populate `sdp_mid`; prefer inbound `sdpMid` over the mline index when both are present. |
| MED-12 | Medium | `core/src/ffi_media.rs:634-641` | The `NativeSurface` handed to the candidate reports `width_px: 1, height_px: 1` and a constant `generation: 1` — values chosen only to pass `NativeSurface::validate()`. The engine never learns the real layer size, and a recreated layer is indistinguishable from the old one. | Literal `width_px: 1, height_px: 1, generation: 1` in the `gstreamer-macos` branch of `MediaSession::start`. `media_candidate.rs:56-66` rejects zero dimensions, which is why 1 was chosen. | Pass the layer's real `drawableSize`/backing size and bump `generation` whenever the shell rebinds a layer; have the engine reconfigure on a generation change. |
| MED-13 | Medium | `core/src/media_gstreamer_macos.rs:283-313` | `configure_plugin_environment` falls back to `/opt/homebrew/...gst-plugin-scanner` when the bundled scanner is missing, contradicting the release claim of "no external runtime search paths". It also calls `std::env::set_var` from a process that already has AppKit/tokio threads running. | `scanner_candidates = bundled_scanner.into_iter().chain([PathBuf::from("/opt/homebrew/libexec/..."), ...])`. `set_var` at l.292-295,307 (edition 2021, so not compiler-rejected, but a documented data race against concurrent `getenv`). | Drop the Homebrew fallbacks in packaged builds (gate on the bundle being present) and set the environment once, before any thread is spawned, at process start. |
| MED-14 | Medium | `core/src/media_gstreamer_macos.rs:1064-1085`; `core/src/media_macos/latency.rs:180-193` | `PresentIntervalMs` and `present_inter_frame_ms` are measured around `sink.upload()`, which returns after `cmd.commit()` — an asynchronous submit. They are submit cadence, not on-screen cadence, but are reported as presentation intervals. | `present_started = Instant::now(); sink.upload(&pixels)` then `presented_at = Instant::now()`; `metal_render.rs:344-352` `present_and_commit` calls `presentDrawable` + `commit` and returns immediately. `CAMetalDrawable.presentedTime` is never read. | Record the interval from `drawable.presentedTime` (or a `addPresentedHandler`/`addCompletedHandler`) and label the existing number `PresentSubmitIntervalMs`. |
| MED-15 | Medium | `core/src/media_gstreamer_macos.rs:2022-2031,2049-2064` | `DecodeMs` is measured from the parser's src pad to the appsink callback, so it includes the decoded-frame queue residency and excludes depay/jitter. It is also survivor-biased: frames dropped by the leaky queue never produce a sample. | Probe records `Instant` at `parser_src`; the appsink callback takes it by PTS. The `queue` (l.1978-1984, leaky downstream, depth 2) sits between decoder and appsink. `DecodeStarts` evicts by capacity (l.2168-2183), silently discarding dropped-frame entries. | Take the end timestamp on the decoder's src pad probe (which already exists at l.2014-2020) so `DecodeMs` is decoder-only, and emit queue residency separately as `QueueToPresentMs`. |
| MED-16 | Medium | `core/src/media_gstreamer_macos.rs:766-771,1978-1984,2003-2007` | Three independent latest-wins drop stages (queue `leaky=downstream` depth 2, `appsink drop=true max-buffers=1`, and `PresentSlot.frame = Some(frame)` overwriting) and none of them counts a drop. `StaleFrameDrops` is required evidence and is never emitted. | `PresentPacer::push` unconditionally replaces `slot.frame`; the appsink and queue drops happen inside GStreamer with no probe. | Count overwrite in `push`, add a queue `overrun`/`drop` signal handler and an appsink drop probe, and emit the sum as `StaleFrameDrops` from the presentation adapter. |
| MED-17 | Medium | `core/src/media_macos/latency.rs:44-49`; `core/src/media_gstreamer_macos.rs:335,360` | The report documents `first_frame_ms` as "time from track-attach to the first presented frame"; under GStreamer the instrument is constructed before the WebSocket connect, so the value also contains connect, offer/answer, ICE and DTLS. The metric is exported over FFI to the HUD under the documented meaning. | `LatencyInstrument::new()` at `run_engine:335`, before `connect_async` at l.358. Doc comment: `/// When the instrument was started (≈ when the video track attached).` | Reset the instrument's origin when the video pad is added, or rename the field to `first_frame_from_attach_ms` and add a separate `time_to_track_ms`. |
| MED-18 | Medium | `core/src/media_gstreamer_macos.rs` (absent); `core/src/media_macos/mod.rs:480` | The GStreamer candidate never calls `webrtcbin`'s `get-stats`, so jitter-buffer depth, packet loss, RTT and freeze accounting are unavailable. The FFI `FfiLatencyReport` still advertises `jitter_buffer_ms`, `jitter_buffer_target_ms`, `freeze_count`, `total_freeze_ms` — permanently `None` on the shipped engine. The libwebrtc comparator *does* poll them, so a bake-off would be instrumented on one side only. | No `get-stats` occurrence in `media_gstreamer_macos.rs`. `LatencyInstrument::set_jitter` is `#[allow(dead_code)]` (`latency.rs:155`). | Add a 1 Hz `get-stats` poll on both webrtcbins, feed `set_jitter`, and surface it in the HUD. Spec story 45 ("adaptation does not hide a growing buffer") depends on it. |
| MED-19 | Medium | `core/src/media_gstreamer_macos.rs:1950-1956` | AV1 is rejected at caps negotiation with no decoder branch, though the spec lists hardware AV1 as a user story and the harness models `WireSignature::Av1` (`harness/src/main.rs:46,197`). | `match encoding … other => Err("unsupported negotiated video codec")`; the test at l.2388-2392 asserts AV1 errors. | Either add an `rtpav1depay → av1parse → vtdec_hw` branch gated on hardware support, or document AV1 as explicitly deferred and remove `WireSignature::Av1` from the harness surface so it cannot be selected. |
| MED-20 | Medium | `docs/licenses/gstreamer-macos-release-lock.json`; `scripts/build/stage-gstreamer-macos.sh:19-38` | The release lock pins bottle digests for only the two top-level formulas (`gstreamer`, `libnice-gstreamer`); the transitive closure (glib, openssl, gnutls, orc, opus, srtp, pcre2…) is pinned by *source archive* hash in the TSV, which does not attest the binary actually shipped. Developer builds stage from whatever `brew --prefix` yields, version-checked only. | `"bottles": { "gstreamer": …, "libnice-gstreamer": … }` — two entries. `docs/licenses/gstreamer-macos-runtime.tsv` header is `package version SPDX-license source-archive SHA256`. Stage script: `GST_PREFIX="$(brew --prefix gstreamer)"` with only `pkg-config --modversion` equality checks. | Record bottle digests for the full closure (or build from source in the release job) and hash the staged files themselves into the manifest, so the SBOM attests the shipped bytes rather than upstream tarballs. |
| MED-21 | Low | `core/src/media_gstreamer_macos.rs:71-90` | The telemetry ring silently drops the oldest quarter of samples at 32 768, so percentiles over a long unattended run are computed on a tail-biased window with no marker in the evidence. | `if output.metrics.len() == CANDIDATE_METRIC_BUFFER_CAPACITY { output.metrics.drain(..CAPACITY / 4); }` | Count discards and emit the count alongside the distribution, or use reservoir sampling so the distribution stays unbiased. |
| MED-22 | Low | `core/src/ffi_media.rs:589,601,606,614,683,695,707,716,734,752` | Ten `.expect("… lock")` calls on runtime mutexes at the FFI boundary. One panic anywhere poisons the mutex and every subsequent Swift call aborts the process. | e.g. `self.session.lock().expect("session lock")` in `send_input`, called on every input event. | Use `unwrap_or_else(PoisonError::into_inner)` (the data is still valid) or map poisoning to `FfiMediaError`. |
| MED-23 | Low | `core/src/media_gstreamer_macos.rs:1799-1804` | `CandidateIdentity::Live` hard-codes `dependency_revision: "gstreamer-1.28.6+libnice-0.1.23"` and `presentation_path: "VideoToolbox NV12 -> shared Metal adapter"` as string literals; the evidence record can disagree with the runtime that actually loaded. | Literal strings; the real values are available from `gst::version_string()` and the plugin metadata already logged at l.222-227. | Populate both from the live runtime at `configure` time. |
| MED-24 | Low | `core/src/media_gstreamer_macos.rs:1866-1870` | `SourceSwapped` emits `SwapContinuous` unconditionally without observing anything, so the swap conformance check in `runner.rs:494-517` is self-fulfilling for this candidate. | `CandidateCommand::SourceSwapped { .. } => { output.events.push(CandidateEvent::SwapContinuous); Ok(()) }` | Assert continuity from an observable (frames continued to arrive across the swap window, no new SDP/ICE on either PC) before emitting the event. |
| MED-25 | Low | `core/src/media_macos/metal_render.rs:1-2,44-49`; `core/src/media_macos/present.rs:1-23` | Module docs still describe P9-05/P9-06 status ("BEST-EFFORT scaffold", "on-screen verification deferred", "live color re-verification is OPEN") and reason entirely about libwebrtc's `BoxVideoFrame`, though this is now the shared adapter the shipped GStreamer path depends on. | Header comments as cited; `present.rs:84-87` explains the zero-copy gap in terms of libwebrtc only. | Rewrite the headers for the shared-adapter role and restate the copy-path limitation in engine-neutral terms. |
| MED-26 | Low | repository-wide | No 100-cycle connect/reconnect/teardown test and no FFI/lifecycle torture harness exist, though both are named gates in the spec's testing decisions. | No match for cycle/torture test names under `core/src`, `harness/src`, or `tests`. | Add a headless loop over `configure → Attach → Stop` with a bounded-shutdown assertion, runnable against the `Headless`/`NullMetalSink` surface. |

**Counts:** Critical 3 (MED-01, 02, 03) · High 7 (MED-04…10) · Medium 10 (MED-11…20) · Low 6 (MED-21…26).

---

## (c) Copy-path diagram — RTP to Metal drawable, as implemented

```
 [network]
     │  SRTP/RTP packets
     ▼
 webrtcbin (latency=0 ms — no jitter buffer, no NACK, no FEC decode)   ◀── MED-01, MED-05
     │  src pad, application/x-rtp
     ▼
 rtph264depay / rtph265depay
     │
     ▼
 h264parse / h265parse (config-interval=-1)
     │            └── pad probe: DecodeStarts.record(pts)             ── MED-15
     ▼
 vtdec_hw  ── VideoToolbox, hardware only, no software fallback
     │
     │  GstBuffer wrapping a CVPixelBuffer (IOSurface-backed, GPU-resident)
     │  ★ this is where zero-copy is still possible and is abandoned
     ▼
 queue  (max-size-buffers=2, leaky=downstream)   ── drops uncounted    ── MED-16
     │
     ▼
 capsfilter video/x-raw,format=NV12  — hard-fails P010/10-bit         ── MED-09
     │
     ▼
 appsink (sync=false, max-buffers=1, drop=true)  ── drops uncounted    ── MED-16
     │
     ▼
 sample_to_nv12()                          media_gstreamer_macos.rs:2133
     │
     ├─ COPY 1  VideoFrameRef::from_buffer_ref_readable  → CVPixelBufferLockBaseAddress
     │           (GPU→CPU map; forces a VideoToolbox surface sync)
     ├─ COPY 2  copy_rows(plane 0) → Vec<u8>   (Y, stride→tight, w×h bytes)
     └─ COPY 3  copy_rows(plane 1) → Vec<u8>   (UV, stride→tight, w×h/2 bytes)
     │
     ▼
 PresentPacer::push  →  PresentSlot.frame = Some(..)   (move, no copy;
     │                   overwrites an unpresented frame — uncounted)  ── MED-16
     ▼
 present worker thread  ── woken by Condvar; one frame per CADisplayLink tick
     │                     (tick path: CADisplayLink → main thread → UniFFI
     │                      present_tick → tokio unbounded channel → select! →
     │                      Mutex+Condvar → worker)                    ── MED-08
     ▼
 CaMetalLayerSink::upload  →  GpuConverter::render          metal_render.rs:427
     │
     ├─ COPY 4  upload_plane(y_tex,  R8Unorm)  replaceRegion → shared MTLTexture
     ├─ COPY 5  upload_plane(uv_tex, RG8Unorm) replaceRegion → shared MTLTexture
     │
     ├─ GPU: fullscreen triangle, BT.709 limited-range fragment shader
     │        (hard-coded 8-bit BT.709; no colorimetry from caps)      ── MED-09
     ▼
 CAMetalDrawable  →  presentDrawable + commit  (async; timing not read) ── MED-14
```

**Full-frame CPU copies per presented frame: 5** (1 map + 2 pack + 2 texture uploads).
The `full_frame_cpu_map` counter at l.2067 counts 1 per frame — it counts *frames that were mapped*,
not copies, so `FullFrameCpuCopies` under-reports the actual per-frame copy count by 5×.

CPU-convert fallback (`QUASAR_GPU_CONVERT=off`, or GPU pipeline build failure — which falls back
**silently** apart from a stderr line, `metal_render.rs:169-185`) adds two more:
`convert_to_bgra` into a `Vec<u8>` (COPY 6) and `replaceRegion` into the staging texture (COPY 7),
plus a GPU blit.

The zero-copy path that is being abandoned: `vtdec_hw` output already carries a `CVPixelBuffer`
backed by an `IOSurface`. `CVMetalTextureCacheCreateTextureFromImage` would produce Y and UV
`MTLTexture`s over that same surface with **zero** copies, feeding the existing fragment shader
unchanged. The blocker is the `MetalSink`/`FramePixels` seam (MED-02), not GStreamer.

---

## (d) Missing behavior vs spec

Grouped by the spec's own commitments.

**Media-engine seam responsibilities the seam does not yet own**

- *Jitter policy* — absent (MED-01). The seam is specified to own it; the implementation sets one
  constant to 0.
- *Microphone source replacement* — unimplemented (MED-06). Spec: first-release requirement, mute
  and source change without renegotiation.
- *Stats* — no `get-stats` on either PC (MED-18).
- *Recovery operations* — present but terminal on failure rather than bounded-retry (MED-10). The
  PR itself reports that the stricter restart probe times out because the host does not nominate a
  replacement candidate pair; that is an unresolved interop question, not a passing gate.
- *Shutdown* — bounded to 2 s by a blocking wait on the caller's thread, which is the Swift main
  actor (MED-08).

**Presentation and codec coverage**

- 10-bit / HDR readiness: not present. NV12-only capsfilter with no converter and an 8-bit
  BGRA8Unorm drawable with hard-coded BT.709 limited-range constants (MED-09). Spec story 28 and
  the "10-bit surfaces and color metadata preserved" out-of-scope carve-out are both unmet.
- Hardware AV1: absent (MED-19).
- Display-synced presentation: partially present. One present is triggered per `CADisplayLink`
  tick, but the present executes asynchronously on a worker at an arbitrary phase relative to
  vsync, `presentsWithTransaction` is not used, and cadence is measured at submit, not at scanout
  (MED-14).
- Stale-frame drop: the *policy* is right (three latest-wins stages, `leaky=downstream` drops the
  oldest) but nothing is counted, so the spec's `StaleFrameDrops` evidence cannot be produced
  (MED-16).
- Fullscreen resize: handled implicitly — `drawableSize` is pinned to the *video* resolution and
  CoreAnimation scales with `contentsGravity = .resizeAspect`
  (`MetalLayerView.swift:34`, `metal_render.rs:519-522`). Correct visually; it means the drawable
  is never display-native and upscaling is CA's, which should be stated in the bake-off evidence
  rather than left implicit.
- Audio output device selection (spec story 30): absent — `osxaudiosink` uses the default device
  with no `device` property and no device-change handling.

**Measurement and evidence**

- Glass-to-glass: unmeasured, and the code asserts it is unmeasurable without a luma overlay
  (`latency.rs:5-11`). The sender stamps an always-on `abs-capture-time` RTP header extension
  (`quasar/node-agent/src/session/pipeline/rtp_ext.rs:112-124`), which makes real g2g available to
  both candidates. This is the highest-value correction in the report after MED-01/02.
- Input-to-photon: unmeasured; no probe lane implementation exists (`FakeProbe` only).
- CPU/GPU/power/thermal: unmeasured; no host-telemetry adapter exists.
- p50/p95/p99 arithmetic itself is correct — `harness/src/metrics.rs:52-62` does a proper
  linear-interpolated percentile on a fully sorted sample set with no truncation.
- Honesty of the fake gate: the claim holds. `FakeCandidate` reports `CandidateIdentity::Synthetic`
  (`harness/src/fake.rs:35`), `is_certifying` requires `Live` (`evidence.rs:91-93`), probe samples
  from a fake candidate must carry `SyntheticProbe` (`runner.rs:571-593`), the candidate lane is
  forbidden from emitting `GlassToGlassMs`/`InputToPhotonMs` at all (`runner.rs:553-569`), and the
  CLI refuses the live adapter outright (`main.rs:108-114`). The gate is real; what is missing is
  anything on the other side of it.
- One soft spot: `network_is_certifying` (`runner.rs:607-610`) accepts a `Noop` controller as
  certifying on `CleanLan`, and `network_applied: true` is then recorded from a counter that shaped
  nothing. Defensible (clean LAN needs no shaping) but the field name reads as evidence of an
  applied impairment; `network_controller: "noop"` is the only disambiguator.

**Signaling — what is correct, and the two gaps**

Correct: the answerer sequence is properly ordered — `set-remote-description` completes, buffered
ICE is flushed *inside* the same promise while the pending lock is held, `remote_description_set`
flips, and only then is `create-answer` issued (l.1297-1372); `apply_answer_actions` refuses to send
an answer before `set-local-description` (l.688-699). Early inbound ICE is queued
(l.1376-1389). `restart_ice` is client-only and a host-sent one is rejected (l.614-618). Both PCs are
independent with their own driver, pipeline and recovery state. The `input` DataChannel is
host-created, and a non-ordered or non-reliable channel is closed rather than used (l.1187-1193).
Close codes route `4410` to `TakenOver` vs `FullDrop` (l.473-477).

Gaps: `sdpMid` is never sent and inbound mids are discarded (MED-11); app swap emits its
continuity event without observing anything (MED-24).

**Threading and lifecycle**

There is no glib main loop; every callback runs on a GStreamer/libnice thread and is wrapped in
`catch_unwind` (`run_gstreamer_callback`, l.1903-1912) with errors funnelled to `fatal_tx` — that is
the right shape. Locks held across GObject signal emission are narrow (`pending_remote_ice` across
`add-ice-candidate`, l.1304-1312, l.1377-1387) and are the only real deadlock candidates; both are
leaf locks, so the risk is low but the pattern should be documented or restructured. `PeerPipeline`
has both an explicit `shutdown(mut self)` and a `Drop` that call `stop_pipeline`, so the pipeline is
set to NULL twice on the normal path — harmless, but the intent is unclear. `stop_pipeline` sets the
pipeline to NULL *before* stopping the pacer and joining the present worker, so if the worker is
blocked in `nextDrawable()` (documented as up to ~1 s when the drawable pool is exhausted) the join
extends teardown past the caller's 2 s budget, after which `Drop for InteractiveSession` blocks
again on the tokio runtime — on the main actor (MED-08).

**Libwebrtc comparator (`media_macos/*`) — status and reusability**

The comparator is intact and still builds under `media-macos` (mutually exclusive with
`gstreamer-macos` via the `ActiveMediaSession` type alias, `ffi_media.rs:39-46`). It is *more*
instrumented than the selected candidate: a real stats poll feeding jitter-buffer depth and freeze
counts (`mod.rs:480`), an SDP profile-reconciliation module (`sdp.rs`) that makes VideoToolbox
decode the server's High-profile bitstream, and a Core Audio sink (`audio.rs`). All of that is
reusable for NCR-06 as-is. It shares the same fatal limitation: libwebrtc 0.3.37 hands the app
already-downconverted CPU planes rather than a `VideoBufferType::Native` `CVPixelBuffer`
(`present.rs:84-87`, `mod.rs:796` logs `zero_copy_cvpixelbuffer_available=false`), so neither
candidate can currently demonstrate zero-copy — for different reasons, and both fixable only above
the `MetalSink` seam.

**Is the seam engine-neutral?**

`media_candidate.rs` itself is clean: opaque versioned surface descriptor, control-and-observation
commands, no frames or PCM, no GStreamer types. Two leaks:

1. The *presentation* seam it delegates to is not neutral in the way that matters — `FramePixels`
   fixes CPU byte planes as the only currency (MED-02). Engine-neutral in type, copy-mandating in
   effect.
2. `CandidateIdentity::Live { dependency_revision, presentation_path }` are free-form strings
   hard-coded per candidate (MED-23), so the identity that lands in evidence is authored rather than
   observed.

Neither is a GStreamer-shaped assumption leaking into the trait; both are places where the trait
declines to constrain what matters. Fix the first before NCR-06 is scheduled.
