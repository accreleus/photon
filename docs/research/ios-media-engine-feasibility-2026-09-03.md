# iOS media engine: what it would take

2026-09-03. Written alongside the iOS shell scaffold (spec user story 56), which ships with
`NoMediaEngine` and therefore plays nothing. This asks what the engine should be.

**Sourcing.** Claims come from three different places and this document distinguishes them,
because they are worth very different amounts:

* **Sourced** — everything about the GStreamer iOS package (§2) was read from upstream
  documentation and source over the web on 2026-09-03. Each claim names its source; §Sources
  lists them.
* **Unsourced knowledge** — statements about Apple's own frameworks (§3.1) and the whole of the
  licensing discussion (§4) were written from the author's existing knowledge, not verified
  against Apple documentation or a licence text on the day. They are flagged inline as such.
  Treat them as leads to check, not as findings.
* **Not measured** — nothing here was downloaded, built, or run. There is no measured iOS number
  in this document, and §7 says what that leaves open.

**§4 is not legal advice.** It is an engineer's reading of a licensing situation, written to make
the shape of the problem visible so the right person can be asked. The decision it describes needs
counsel; do not act on this section alone.

---

## 1. What the macOS engine actually needs

Read out of `core/src/media_gstreamer_macos.rs`, which is the thing that would be ported:

| Element | Plugin | Role |
| --- | --- | --- |
| `webrtcbin` | `webrtc` (bad) | the whole transport: SDP, ICE, DTLS-SRTP, RTP |
| `rtpjitterbuffer` | `rtpmanager` (good) | the playout policy ported from the web client |
| `vtdec_hw` | `applemedia` (bad) | VideoToolbox hardware decode |
| `rtpopusdepay` / `rtpopuspay` | `rtp` (good) | audio de/payloading |
| `opusdec` / `opusenc` | `opus` (base) | audio codec |
| `osxaudiosink` / `osxaudiosrc` | `osxaudio` (good) | CoreAudio playback and microphone |
| `audioconvert`, `audioresample` | base | audio conversion |
| `appsink`, `queue`, `valve`, `capsfilter` | core/base | plumbing; `appsink` is where decoded frames leave the pipeline for the Metal present path |

Plus the presentation half, which is not GStreamer at all: `core/src/media_apple.rs` →
`media_macos/present.rs` and `metal_render.rs`, taking the decoded `CVPixelBuffer`'s IOSurface
through a `CVMetalTextureCache` into a `CAMetalLayer` with no full-frame CPU copy (NCR-21, the
gate ADR-0002 turns on).

## 2. What the official iOS package provides

**Packaging.** Since 1.28.0 GStreamer ships iOS as an `.xcframework` rather than the old
lipo'd `GStreamer.framework`, which is deprecated and slated for removal. 1.28.1 (February 2026)
added official tvOS support and folded the tvOS binaries into the same xcframework. Slices: iOS
arm64, iOS Simulator arm64 and x86_64, tvOS arm64, tvOS Simulator arm64 and x86_64.
*(gstreamer.freedesktop.org "Installing for iOS/tvOS development"; Centricular devlog
"Improved Support for iOS and new tvOS support in GStreamer 1.28", 2026-04.)*

**Linking and plugin registration.** iOS builds are **static**. Plugins are not discovered at
runtime; each one must be declared and registered by the application with
`GST_PLUGIN_STATIC_DECLARE` / `GST_PLUGIN_STATIC_REGISTER` before use. The Xcode template does
this in `gst_ios_init.m`, driven by a `GST_IOS_PLUGINS` build setting that expands to
`GST_IOS_PLUGINS_CORE`, `_CODECS`, `_NET`, `_SYS`, `_EFFECTS` and friends; an application that
links the xcframework directly, as ours would from Rust, has to make those registration calls
itself. *(gst-docs `examples/tutorials/xcode iOS/Tutorial 1/gst_ios_init.m`, master.)*

**Is everything we need in there?** Yes — read directly from that file's registration list:

| What we need | Set | In the iOS package |
| --- | --- | --- |
| `webrtc` (`webrtcbin`) | `NET` | yes |
| `nice` (ICE), `dtls`, `srtp`, `sdpelem`, `sctp` | `NET` | yes |
| `rtpmanager` (`rtpjitterbuffer`), `rtp` | `NET` | yes |
| `applemedia` (`vtdec`, `vtdec_hw`, `vtenc_*`, `avsamplebufferlayersink`) | `SYS` | yes |
| `osxaudio` (`osxaudiosink`, `osxaudiosrc`) | `SYS` | yes |
| `opus`, `opusparse`, `audioparsers`, `videoparsersbad` | `CODECS` | yes |
| `coreelements`, `app`, `audioconvert`, `audioresample`, `videoconvert` | `CORE` | yes |

`applemedia` is one plugin across both Apple platforms — `vtdec_hw` is
`Codec/Decoder/Video/Hardware` at rank primary+1 and takes H.264, H.265, MPEG-2, JPEG and ProRes,
with AV1 and VP9 added to `vtdec` in 1.28. `osxaudio` is misleadingly named: it is the CoreAudio
plugin and it builds for iOS, where `osxaudiosink` runs on an AudioUnit like everything else on
the platform. The only Apple element upstream calls out as *not* built is `avfvideosrc` /
`avfdeviceprovider`, and only on **tvOS**, which we do not target.
*(gstreamer.freedesktop.org `applemedia` and `vtdec_hw` element docs; Centricular devlog.)*

**So the element inventory is not the problem.** Every element in §1 exists in the shipped iOS
xcframework. That is the single most important finding here, and it is why this document does not
recommend a different engine on capability grounds.

## 3. What would still have to be built

Not "port the pipeline" — the pipeline is a string of element names and it would very likely come
across unchanged. The work is around it.

1. **Widen the cfgs.** `media_gstreamer_macos.rs`, `media_apple.rs` and the `media_macos/`
   presentation modules are gated `target_os = "macos"`, and `core/Cargo.toml`'s
   `gstreamer-macos` feature is documented as macOS-only — those two facts are read from this
   repository. The expectation that the presentation path ports is **unsourced knowledge, not
   verified**: Metal, `CVMetalTextureCache` and `CAMetalLayer` are believed public on iOS, and the
   `objc2-*` crates are believed to support iOS targets, but neither was checked against Apple's
   documentation or the crates' platform matrices for this document. `IOSurface` in particular
   deserves care — it was a *private* framework on iOS until iOS 11 made it public, so anything
   written about it before then is misleading, and its iOS API surface is not identical to the
   macOS one. Verifying this list is part of step 2 below, and if it does not hold the estimate
   changes from "widen the cfgs" to something much larger.
2. **Static plugin registration from Rust.** `gst_ios_init.m` is Objective-C. From Rust the
   equivalent is declaring the `gst_plugin_<name>_register` symbols and calling them after
   `gst_init`, for exactly the plugins we use. Mechanical, but it is genuinely new code with no
   macOS equivalent (macOS discovers plugins from the Homebrew prefix at runtime).
3. **A build/link story.** `scripts/build/stage-gstreamer-macos.sh` stages a Homebrew prefix.
   `scripts/build/build-ios-core.sh` would need the equivalent for the xcframework: point the `gst-*`
   crates' `pkg-config` at the slice for the target being built, and carry the linker flags
   1.28 needs on Apple — the Centricular devlog notes `-no_compact_unwind` is required for
   multiple Rust plugins after the Xcode 26 toolchain change, and that pkg-config users get it
   automatically while Xcode-project users must set it by hand. We are the second kind.
4. **Binary size.** A statically linked GStreamer with the CORE/CODECS/NET/SYS sets will not be
   small, and the sets are coarse — `CODECS` in particular pulls in far more than `opus`.
   Registering only the individual plugins we name (the macros support that) is the lever, and it
   should be pulled from the start rather than retrofitted. No figure is given here because none
   has been measured: producing one is an explicit success criterion of step 2.
5. **Backgrounding.** iOS suspends the process. A WebRTC session that is not torn down or
   explicitly kept alive dies in a way the policy has never had to model, because macOS never
   does this. The shell already reports the transition (`AppDelegate.didEnterBackground`); what
   the policy should *do* about it is undecided and is a policy question, not an engine one.

## 4. Licensing: the actual gate

> **Unsourced, and not legal advice.** Everything in this section is written from existing
> knowledge — no licence text, court decision, App Store agreement clause, or FSF statement was
> read for it. It is here to show the shape of the question, not to answer it. The answer needs
> counsel, and getting it is step 1 of the recommendation precisely because an engineer cannot
> supply it.

GStreamer core and the base/good plugin sets are **LGPL**; `bad` is an incubator whose plugins
are individually licensed (`webrtc` and `applemedia`, the two we need from it, are LGPL); the
`ugly` set is where the GPL-encumbered things live and we would not link it. Upstream's own
static-linking README warns that when statically linking into proprietary code you must take care
not to link anything less permissive than LGPL. *(gstreamer.freedesktop.org licensing FAQ;
`README.static-linking` in the plugin modules.)*

The problem is not which licence — it is **static linking plus the App Store**. LGPL-2.1 §6
permits linking a proprietary application against an LGPL library only if the user can relink the
application against a modified version of that library. With dynamic linking that is automatic.
With static linking it obliges the distributor to supply something relinkable — object files, or
a linkable archive of the proprietary part. The iOS binaries are static-only, so this obligation
is live for us, and it is a well-worn dispute rather than a settled one: the FSF's position has
been that App Store distribution terms (no redistribution, DRM, per-device provisioning) conflict
with the relinking right, and it is why projects that ship on iOS have generally either
relicensed or published relinkable artefacts.

Two mitigations exist and both need a decision that is not an engineer's to make:

* **Publish relinkable artefacts.** Ship, from our own infrastructure, the object files or a
  static archive of Photon's proprietary part so a user can relink against their own GStreamer.
  This is the conventional reading of §6(a)/(b) and does not require Apple's cooperation.
* **Link GStreamer dynamically.** Embedded frameworks have been permitted in iOS apps since
  iOS 8, so a dynamic `GStreamer.framework` inside the bundle would discharge §6 cleanly. Upstream
  does not ship one for iOS; it would mean a Cerbero build we own and maintain.

**Nothing about the engine choice should be started before this is answered**, because the answer
can invalidate the work. It is the one item on the critical path that is not engineering.

## 5. The alternative: a platform adapter

The shape would be a `MediaCandidate` implemented against Apple frameworks instead of GStreamer.
It splits three ways, and none of the three is obviously better:

* **libwebrtc's iOS SDK.** Google ships one, BSD-licensed, and unlike the Rust binding ADR-0002
  rejected, the ObjC SDK does hand out native `CVPixelBuffer` frames — so the zero-copy gate that
  killed the comparator on macOS is not automatically failed here. But it is Objective-C/Swift,
  which means a second media implementation and a second signaling client living in the shell,
  which is precisely what the architecture reset exists to prevent ("keep policy in Rust; shells
  are thin"). It also puts iOS on a different engine from macOS, so every latency, recovery and
  jitter behaviour would have to be re-argued per platform rather than once.
* **`webrtc-rs` plus VideoToolbox via `objc2`.** All-Rust, no LGPL question at all, and it reuses
  the existing Apple presentation adapter. It is also the largest unknown: `webrtc-rs` has no
  evidence in this repo, and the parts ADR-0002 spent its effort on — NACK/ULPFEC on the wire, the
  ported playout policy, `abs-capture-time` — would all have to be re-established from zero.
* **AVFoundation alone.** Not viable: Apple ships no WebRTC stack, so this is not an option, it is
  the first two options wearing a different name.

## 6. Recommendation

**Take GStreamer to iOS, and put the licensing decision in front of it.**

The engineering case is strong and looks unusually low-risk for a port: every element the macOS
pipeline names is in the shipped iOS xcframework (sourced, §2), `vtdec_hw` is the same
VideoToolbox decoder we already depend on, the zero-copy presentation path is believed to rest on
APIs that are public on iOS (unverified, §3.1), and the whole thing keeps **one** engine and
**one** set of tuning decisions across both Apple platforms. The
alternatives all buy their way out of the licence question by paying in a second implementation
and a second body of evidence, which is a bad trade unless the licence question actually blocks.

Sequence, in this order, because each step can invalidate the next:

1. **Get a licensing answer** on LGPL static linking for App Store distribution, and on which
   mitigation we adopt (relinkable artefacts, or our own dynamic framework). Owner: not
   engineering. Nothing below should start first.
2. **Spike the link**, once, on a real device: the xcframework wired into `build-ios-core.sh`,
   static registration of exactly the plugins in §2 called from Rust, `webrtcbin` reaching
   `vtdec_hw`, one decoded frame on a `CAMetalLayer`. Success criterion is a frame and a binary
   size, nothing else. This answers the two things §3 cannot: whether the Rust link works at all,
   and what it costs in megabytes.
3. **Only then** widen the cfgs and the feature flag and port the candidate properly.

Do not ship a TestFlight build before step 2. A client that browses a library and cannot play
anything is not something to put in front of testers; it is what this branch is, and it belongs in
a repo, not on someone's phone.

## 7. Open questions this document does not answer

* Nothing here is measured. No iOS decode latency, no first-frame time, no binary size, no
  thermal or battery behaviour under a sustained 1080p60 stream on a phone. Step 2 exists to start
  producing those.
* Whether the Apple frameworks the presentation path needs are all available on iOS with the
  same API shape, and whether the `objc2-*` crates cover iOS (§3.1). Believed yes; unverified.
* The licensing question in §4, in every particular. It is written from memory and needs counsel.
* Whether `osxaudiosink` on iOS needs an `AVAudioSession` category configured by the shell before
  it will produce sound, and who owns that call. Almost certainly the shell — it is a platform
  facility, like the Keychain — but it has not been checked.
* What the policy should do when iOS suspends the app mid-session (§3.5).
* Whether the `CODECS` set can be avoided entirely by registering individual plugins, and what
  that saves.

## Sources

- [Installing for iOS/tvOS development](https://gstreamer.freedesktop.org/documentation/installing/for-ios-development.html) — xcframework packaging, supported slices.
- [Improved Support for iOS and new tvOS support in GStreamer 1.28](https://centricular.com/devlog/2026-04/ios-tvos-support/) — 1.28/1.28.1 packaging, Apple plugin availability, `-no_compact_unwind`.
- [`gst_ios_init.m`, gst-docs master](https://github.com/GStreamer/gst-docs/blob/master/examples/tutorials/xcode%20iOS/Tutorial%201/gst_ios_init.m) — the authoritative per-set plugin registration list quoted in §2.
- [applemedia plugin](https://gstreamer.freedesktop.org/documentation/applemedia/index.html) and [vtdec_hw](https://gstreamer.freedesktop.org/documentation/applemedia/vtdec_hw.html) — element inventory, rank, supported caps.
- [GStreamer licensing FAQ](https://gstreamer.freedesktop.org/documentation/frequently-asked-questions/licensing.html) — core/base/good/ugly licensing.
- [`README.static-linking`, gst-plugins-base](https://github.com/GStreamer/gst-plugins-base/blob/master/README.static-linking) — the static-linking-into-proprietary-code warning.
