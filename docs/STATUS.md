# Photon status — 2026-09-03

> Historical snapshot. The SwiftUI and GTK4 shells and the UniFFI layer it describes were deleted on
> 2026-12-06 (last commit with them: `c882d603`); the GPUI app in `shells/photon` is the only UI.
> Script names below (`dev-app.sh`, `check-apple-shells.sh`, `build-ios-shell.sh`) are gone with them.
> See `docs/legacy-shell-parity.md`.

Operator-facing snapshot of the architecture-reset rebuild (spec: `docs/spec/native-client-architecture-reset.md`,
[#52](https://github.com/accreleus/photon/issues/52)). Factual only — no marketing language. Every
number cites the file it came from.

## 1. What works, per platform

### macOS (primary certified target)

Proven **headless**, against real Quasar control planes and rigs (gpu-test, lab-host), through the
`quasar-harness` binary and the shell's own self-tests:

- Sign-in, certificate trust/pin, HTTP-not-acknowledged and version-floor outcomes
  (`docs/evidence/ncr-102-wss-pin-2026-09-03.md`; delivered per
  [issue #61](https://github.com/accreleus/photon/issues/61)'s latest comment).
- Library states (loading/empty/populated/stale/failure), debounced off-main search + filter chips,
  a 2,000-item budget test ([issue #62](https://github.com/accreleus/photon/issues/62)'s latest
  comment, PR #106).
- Launch through every named rung to first presented frame, with typed `LaunchFailure` cards and a
  Retry-After countdown ([issue #63](https://github.com/accreleus/photon/issues/63)'s latest
  comment, PR #124).
- A real live stream: H.264, H.265, and (after the `vtdec` patch) AV1 decode on VideoToolbox
  hardware, zero-copy present, adaptive playout, loss recovery (NACK/RTX/ULPFEC negotiated and
  exercised), microphone send, audio output selection — see the evidence index below.
- Session preservation: Continue-playing card, reconnect/reattach with a backoff countdown, a
  session-in-use takeover card ([issue #64](https://github.com/accreleus/photon/issues/64)'s latest
  comment, PR #132).
- Fullscreen, gamepad regions, native input capture, audio/mic settings
  ([issue #65](https://github.com/accreleus/photon/issues/65),
  [issue #66](https://github.com/accreleus/photon/issues/66)).
- Accessibility: Dynamic-Type-scaling fonts, VoiceOver announcements on state changes, a committed
  WCAG contrast self-test, SessionShelf reachable by keyboard and by a reserved gamepad chord
  ([issue #68](https://github.com/accreleus/photon/issues/68)'s latest comment, PRs #129/#131). The
  one item that comment still lists as remaining — `MetalLayerView`'s missing accessibility label —
  was closed by PR #139 (`shells/macos/Sources/QuasarClient/Media/MetalLayerView.swift`).
- Crash-safe live verification: a two-process supervisor/worker split so a fatal signal inside a
  GStreamer C plugin cannot leak a running session
  (`docs/evidence/harness-crash-safe-cleanup-2026-09-03.md`).
- A 100-cycle attach/stop lifecycle test with a per-cycle deadline, worst observed shutdown
  5.38 ms (`docs/evidence/ncr-21-2026-09-03.md`, §5, `attach_stop_cycles_shut_down_within_budget`).

**Not verified: anything on-screen.** Every number above comes from a headless `NullMetalSink` (no
`WindowServer` in this environment) or from the shell's own typecheck/self-test suite
(`scripts/check/check-apple-shells.sh`). No screenshot, no manual VoiceOver pass, no on-screen
glass-to-glass or cadence measurement exists yet — this is called out explicitly in
`docs/evidence/ncr-20-live-2026-09-03.md` ("What these runs are not") and in the latest comments on
issues #61–#66 and #68 ("visual pass when a display is available" / "needs a display session").

### iOS / iPadOS

Shell scaffolded on the same `FfiPlayer` policy the macOS shell drives (PR #108), with sign-in,
library, launch ladder, session-preservation cards, and accessibility parity with the macOS shell
(VoiceOver announcements shared via `QuasarPlayerKit`, launch-ladder rung announcements, labelled
Continue-playing actions — PR #139). **No media engine**: `shells/ios/Photon/Views/PlayView.swift`
states this on screen rather than rendering a black rectangle
(`docs/research/ios-media-engine-feasibility-2026-09-03.md`). The build compiles and typechecks for
device and simulator (`scripts/build/build-ios-shell.sh`, part of `scripts/check/check-apple-shells.sh`), but
has not been run on a device or in the simulator UI.

### Linux (Wayland, GTK4)

**Not yet merged.** A GTK4/libadwaita shell driving `quasar_client_core::player` as a plain Rust
library (no UniFFI) is on PR #137, stacked on #135 (engine/platform-adapter split) and #133 (ICE
restart-timing fix) — review those first. On gpu-test, headless weston, against the rig's real
control plane, H.264 pinned:

```
photon-smoke: SUMMARY … session=Playing … codec=h264 cpu_copies_per_frame=1.00 teardown=Clean
```

1,800 frames decoded by `nvh264dec` and presented through `gtk4paintablesink`, both peer
connections negotiated, ICE completed, clean teardown (PR #137 description).
`cpu_copies_per_frame=1.00` is expected on headless weston (no GL renderer for the sink to import
into, so the decoder falls back to system-memory NV12) — zero-copy on a GL-capable Wayland display
is unmeasured. NCR-08's tracking issue ([#60](https://github.com/accreleus/photon/issues/60)) has
no comment yet; PR #137's own description is the current source of truth.

**Further Linux work on gpu-test is paused as of today**: the host's disk is at 98% used and
Docker's build cache alone accounts for 43 GB reported active — see the gpu-test disk item in §4.

## 2. Merged PRs, #82–#139, by theme

Pulled via `gh pr list --state merged --limit 80`, restricted to this range (48 PRs; #82 is the
start of the current architecture-reset spec era — see `docs/spec/native-client-architecture-reset.md`).

**Compatibility, trust, control plane**
- #83 — negotiate compatibility and keep server error detail (NCR-19a)
- #84 — NCR-22: remove ATS bypass, add HTTP/cert trust policy, modifier-key input
- #110 — pin the signaling WSS to the per-server certificate (#102)
- #121 — carry #102's trust policy into the shared `PlayerRuntime`, gate the iOS build

**Media engine — GStreamer candidate, presentation, playout**
- #85 — fix macOS media-bindings default, add CI feature coverage, close hygiene gaps (BLD-01..09)
- #86 — adaptive playout, loss recovery, microphone, and bounded lifecycle (NCR-20)
- #87 — zero-copy `CVPixelBuffer` present path with measured copy counts (NCR-21)
- #91 — run the libwebrtc comparator job on macos-15 (Xcode 16)
- #93 — pin macos-gstreamer to the locked homebrew/core commit (BLD-04)
- #96 — gate hardware-decode tests on real VideoToolbox and make first-frame timing exact
- #97 — live GStreamer runs against real rigs (MED-03)
- #98 — record provisional GStreamer selection for macOS (ADR-0002)
- #100 — audio output device selection, live microphone evidence
- #105 — re-export the engine's cadence percentiles through the policy (#101)
- #109 — honest sigma, live input round trip, readable HUD rows (#101 follow-ups)
- #115 — survive a crash in the media engine without leaking a session
- #119 — refuse a stream `vtdec_hw` would crash on, and name what is missing (AV1)
- #127 — patch `vtdec` to read the HEVC SPS (269 ms → 1.3 ms)
- #134 — decode AV1 on `vtdec_hw`, and advertise it only where it works
- #136 — lifecycle torture gate, revision-gated snapshots, invariants after a poisoned lock (#103)

**Policy / shared Rust core**
- #92 — make `Player` the single policy over the media seam (NCR-19b)
- #99 — drive the shell from the shared player policy (refactor)
- #112 — launch sub-phases and a stage-attributed first-frame watchdog (NCR-11)
- #120 — release-path corrections, exhaustive phase sweeps, shell self-test gate

**macOS shell — sign-in, library, session UI**
- #88 — add `rig-dev-login.sh` for unattended live-rig auth
- #94 — dev-only rig token-login (no trust-on-first-contact)
- #104 — guard `@retroactive` behind a Swift 6 compiler check
- #106 — library states, off-actor filtering, filter chips (NCR-10)
- #107 — distinct sign-in outcomes, About panel, off-actor Keychain (NCR-09)
- #117 — NCR-13/14: fullscreen/focus/gamepad shell controls + audio/mic settings
- #124 — distinct launch rungs + consolidated session HUD (NCR-11)
- #128 — a redacted, inspectable diagnostic bundle (NCR-15)
- #132 — session-preservation UI: resumable, takeover, reconnect progress (NCR-12)
- #138 — shell-side diagnostics inspector (NCR-15, issue #67)

**Visual system**
- #89 — v3 visual system restyle — theme, fonts, screens (NCR-23)
- #90 — bundle IBM Plex Sans/Mono and Michroma (SIL OFL)

**Accessibility**
- #129 — Dynamic Type fallback, VoiceOver announcements, clipping, contrast (NCR-16 part 1)
- #131 — SessionShelf gamepad reach, keyboard focus, dock menu (NCR-16 part 2)
- #139 — bring the iOS shell to parity with macOS (NCR-16 follow-up)

**iOS shell**
- #108 — scaffold the Photon iOS shell on `FfiPlayer`
- #122 — launch ladder, filter chips, split view, settings and about

**Docs / process**
- #82 — record 2026-09-03 architecture and code review
- #95 — record Linux client host discovery (2026-09-03)
- #111 — allow skipping workspace-intelligence when the server is down
- #114 — exercise H.265 on gpu-test, and find the AV1 crash
- #118 — diagnose the 269 ms decode latency — it is the receiver
- #123 — `rustfmt core/src/ffi_player.rs`
- #126 — record the NCR-16 accessibility audit (2026-09-03)

## 3. Evidence index

Every file is under `docs/evidence/`, dated 2026-09-03, from the same gpu-test/lab-host rigs unless
stated otherwise.

| File | Headline numbers |
| --- | --- |
| `ncr-07-codecs-gpu-test-2026-09-03.md` | H.264 `DecodeMs` p50 **0.62 ms** / p95 1.39 ms (720p60); H.265 (stock `vtdec`) p50 **269.0–269.2 ms** / p95 337.6–338.5 ms at 1080p60 and 1440p60 (resolution-independent); first frame from track attach 173 ms (1080p60) / 81 ms (1440p60); `FullFrameCpuCopies` 0 across both H.265 runs; NACKs 129/196, 0 lost; AV1 crashes the process (`EXC_BAD_ACCESS` in `libgstapplemedia`, first frame). |
| `hevc-decode-latency-2026-09-03.md` | Diagnosis: `vtdec` computes a 16-frame DPB (266.67 ms at 60 fps) from an assumed worst-case level rather than reading the stream's own SPS (`sps_max_num_reorder_pics=0`). |
| `hevc-vtdec-patch-2026-09-03.md` | Patched vs. stock: computed DPB 16 → **0**; `DecodeMs` p50 269.19 ms → **0.88 ms** (306× less); p95 338.89 ms → **1.71 ms**; first frame 154 ms → **58 ms**; `FullFrameCpuCopies` 0 in both. |
| `av1-vtdec-codec-data-2026-09-03.md` | Root cause of the AV1 crash: `create_format_description_from_codec_data` dereferences `codec_data`, which a live RTP AV1 source never supplies (that's an ISOBMFF/demuxer construct). |
| `av1-vtdec-patch-2026-09-03.md` | Patched: negotiates `av1` (was withheld); `DecodeMs` p50 **1.01 ms** / p95 **3.11 ms** (final patch; first attempt was 133.22/204.66 ms before a second defect was fixed); first frame **55 ms**; `FullFrameCpuCopies` 0/1852. For scale on the same rig: HEVC 0.88 ms p50 patched, H.264 0.57 ms. |
| `ncr-102-wss-pin-2026-09-03.md` | Live signaling-WSS pin proof on lab-host, h264 1080p60; first frame **60 ms**; clean stop **68 ms**; input RTT (`InputRttMs`, 1 Hz, 21 samples/run) p50 **4.72–5.03 ms**, p95 **55.92–67.13 ms**, min 2.72–2.77 ms, max 79.57–90.02 ms. |
| `ncr-20-2026-09-03.md` / `ncr-20-live-2026-09-03.md` | First live GStreamer-candidate runs (MED-03); explicitly headless (`NullMetalSink`), no on-screen glass-to-glass or `presentedTime` possible in this environment. |
| `ncr-20-mic-gpu-test-2026-09-03.md` | First live proof of the microphone send path (gpu-test has the instance gate enabled; lab-host does not). |
| `ncr-21-2026-09-03.md` | Zero-copy present measured **0 CPU copies per presented frame** on real VideoToolbox hardware decode; 100-cycle `attach → Stop` lifecycle test, worst shutdown **5.38 ms** (§5); full verification matrix (clippy/test, both feature sets) all clean/passing (§6). |
| `harness-crash-safe-cleanup-2026-09-03.md` | Two-process supervisor/worker harness proven against the same AV1-crash rig that previously leaked a session; supervisor DELETEs on every worker exit path. |

## 4. Open decisions for the maintainer

- **GitHub Actions billing.** `.github/workflows/ci.yml`'s header comment: the six-target
  cross-compile matrix is kept manual-only (`workflow_dispatch`) "because its macOS and Windows
  runners are materially more expensive." Required PR/push CI still runs macOS runners
  (`runs-on: macos-latest` / `macos-14` / `macos-15` in the same file) — whether that spend is
  acceptable at the project's current CI volume is a maintainer call, not one recorded in-repo.
- **Ship the patched `applemedia` plugin in signed releases, and submit the upstream MR.**
  `docs/upstream/gst-plugins-bad-vtdec-hevc-dpb.md`: three of four patches are prepared and ready to
  submit to `gitlab.freedesktop.org/gstreamer/gstreamer` but require a maintainer's GitLab account
  ("written by an agent working in this repo... a maintainer submits them"). Separately,
  `scripts/release/package-macos.sh` does not reference the patched plugin at all today — dev builds stage
  it by default (`scripts/dev/dev-app.sh`) but signed releases currently ship stock `libgstapplemedia`,
  meaning HEVC decodes ~267 ms late in a shipped build unless this is deliberately changed. Tracked
  on [issue #116](https://github.com/accreleus/photon/issues/116)'s latest comment ("Still open:
  submit the patch upstream... decide whether signed releases ship the patched plugin").
- **iOS: LGPL and App Store distribution.** No decision or research doc exists yet on whether the
  macOS shell's dynamically-linked LGPL GStreamer stack (`docs/licenses/gstreamer-macos.md`) is
  compatible with an App Store-distributed iOS binary, and the iOS shell currently has no media
  engine at all (`docs/research/ios-media-engine-feasibility-2026-09-03.md`) — the question is
  open, not answered.
- **gpu-test disk — now critical, Linux builds paused.** The 2026-09-03 host survey
  (`docs/research/linux-client-host-discovery-2026-09-03.md`) recorded 78% used; a same-day
  coordinator probe (`df -h /`, `docker system df`) found it has since climbed to **98% used
  (193/198 GB, 5.4 GB free)**. `docker system df` attributes 43 GB to the build cache — reported
  **active**, so `docker builder prune -af` will not release it — plus 25 GB of images. A further
  ~49 GB sits in the operator's own worktrees under `/home/dev`: `gwd-vulkanscale` 11 GB,
  `quasar.preclean` 7 GB, `gwd-forkbatch` 6 GB, `gwd-504` 5 GB (partial list). Photon's own
  directory on the host is 220 MB — negligible. **Linux builds are paused until this clears.**
- **On-screen bake-off and screenshots need a display session.** Repeated across
  `docs/evidence/ncr-20-live-2026-09-03.md` and the latest comments on issues #61, #62, #63, #64,
  #65, #66, #68: every macOS/iOS number in this document is headless or typecheck-only. No
  screenshot, manual VoiceOver pass, or on-screen cadence/glass-to-glass measurement exists.
- **libwebrtc comparator deferred.** `docs/adr/0002-media-engine-provisional-selection.md` and
  [issue #59](https://github.com/accreleus/photon/issues/59)'s latest comment: GStreamer `webrtcbin`
  is the provisional macOS media engine on live H.264 evidence (0 CPU copies, 68–84 ms first frame,
  NACK live, clean lifecycle); the libwebrtc comparator ([#58](https://github.com/accreleus/photon/issues/58))
  is deferred because the pinned 0.3.37 binding cannot expose a `CVPixelBuffer` and so structurally
  fails the zero-copy gate. The ADR lists its own reopen conditions. #59 stays open until on-screen
  and impaired-network evidence lands.

## 5. Open issues by NCR ticket

Latest comment on each, read via `gh api repos/accreleus/photon/issues/<n>/comments`.

| Issue | What remains |
| --- | --- |
| [#58 NCR-06](https://github.com/accreleus/photon/issues/58) — libwebrtc comparator | No comments. Deferred per ADR-0002 (see §4); not started. |
| [#59 NCR-07](https://github.com/accreleus/photon/issues/59) — select/record media engine | On-screen g2g/cadence, impaired-network floor, 120 Hz/4K rungs unmeasured; libwebrtc comparator deferred. Held open until on-screen and impaired-network evidence lands. |
| [#60 NCR-08](https://github.com/accreleus/photon/issues/60) — Linux Wayland | No comments on the issue. In progress on PR #137 (stacked on #135, #133) — see §1. |
| [#61 NCR-09](https://github.com/accreleus/photon/issues/61) — macOS sign-in | Shell must switch to the Rust WSS pin now that #102/#110 landed; visual pass needs a display session. |
| [#62 NCR-10](https://github.com/accreleus/photon/issues/62) — library/launch-profile journey | Settings surface for saved servers/preferences (partly done in the NCR-09 branch); visual screenshot pass; `LibraryState::Failed` should carry its own reason. |
| [#63 NCR-11](https://github.com/accreleus/photon/issues/63) — launch to first frame | On-screen verification with a display session. |
| [#64 NCR-12](https://github.com/accreleus/photon/issues/64) — reconnect/reattach/takeover | Live proof through the harness with a second client; current/previous protocol fixture coverage. |
| [#65 NCR-13](https://github.com/accreleus/photon/issues/65) — fullscreen/native input | Golden evdev coverage sweep; 1000 Hz mouse ordering/seq diagnostics under load on real hardware; a physical-controller pass. |
| [#66 NCR-14](https://github.com/accreleus/photon/issues/66) — audio/microphone | Interruption/backgrounding/device-removal outcome tests on hardware; drift measurement under a display session; `AudioOutputChanged` reason field. |
| [#68 NCR-16](https://github.com/accreleus/photon/issues/68) — accessibility certification | `MetalLayerView` accessibility label — **closed by PR #139**, comment not yet updated. Still open: a recorded manual VoiceOver pass (needs a display session); automated `accessibilityAudit` needs an XCTest target. |
| [#69 NCR-17](https://github.com/accreleus/photon/issues/69) — streaming quality/resilience certification | No comments; not started. |
| [#70 NCR-18](https://github.com/accreleus/photon/issues/70) — signed distribution/updates | No comments; not started. |
| [#113](https://github.com/accreleus/photon/issues/113) — TrustPolicy CA-pin DER | No comments; not started. |
| [#116](https://github.com/accreleus/photon/issues/116) — HEVC DPB latency | Fix merged (#127). Still open: submit upstream MR; decide whether signed releases ship the patched plugin (see §4). |

## 6. How to run things

**Live-rig login (no operator credential):**
```sh
eval "$(scripts/dev/rig-dev-login.sh gpu-test --ttl 2h)"   # or lab-host / aux-infra
```
Mints a throwaway dev-agent session on the named rig over SSH and exports `QUASAR_API` plus either
`EMAIL`/`PASSWORD` or a bearer token, depending on what the rig's control plane accepts
(`scripts/dev/rig-dev-login.sh`, header comment).

**Harness — live, supervised by default:**
```sh
QUASAR_MEDIA_DEBUG=1 QUASAR_APP=Steam ./target/release/quasar-harness \
  --adapter gstreamer --wire h264-basic --profile 1080p60 --duration-s 20 \
  --scenario baseline --topology clean-lan --evidence-name my-run
```
`--adapter gstreamer` automatically spawns a supervised worker process (`harness/src/main.rs`,
`Args::worker` doc comment: "`--adapter gstreamer` spawns this automatically; running it directly
gets you the old, unsupervised behaviour, where a crash in a C plugin leaks the session"). To
recover a session a crashed run leaked:
```sh
./target/release/quasar-harness recover --host <rig-host>
```
(`harness/src/main.rs`, `Command::Recover`; needs the `candidate-gstreamer` feature.)

**Dev app with the patched `applemedia` plugin:**
```sh
scripts/build/build-gstreamer-patched-macos.sh   # builds third_party/build/applemedia/libgstapplemedia.dylib
scripts/dev/dev-app.sh                          # stages it by default (PHOTON_PATCHED_APPLEMEDIA=1)
```
Set `PHOTON_PATCHED_APPLEMEDIA=0` to build against the stock plugin instead — e.g. to reproduce a
report from a released build, which ships stock today (`scripts/dev/dev-app.sh`, comments around the
`PATCHED_PLUGIN` variable).

**The one command to run after touching anything the Apple shells depend on:**
```sh
scripts/check/check-apple-shells.sh
```
Runs the macOS shell typecheck, both macOS/apple-shared UniFFI drift checks, every apple-shared and
macOS self-test, and the iOS core XCFramework + app build (device and simulator). See the script's
own header comment for why it exists (#110) and what each restricting flag
(`--skip-ios` / `--ios-only` / `--simulator-only`) is for.

**Linux (not yet merged — PR #137):** no `scripts/` entry point exists yet on `main`; the shell and
its build instructions live entirely on the PR #137 branch stack pending review.
