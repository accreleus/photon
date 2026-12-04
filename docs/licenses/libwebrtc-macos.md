# Photon `media-macos` (libwebrtc) provenance record

`media-macos` is the libwebrtc bake-off comparator against the shipped `gstreamer-macos`
candidate (AGENTS.md: "Neither GStreamer nor libwebrtc is selected until the bake-off gate is
recorded"). Unlike `gstreamer-macos`, it does not link an audited Homebrew bottle — it links a
prebuilt Google WebRTC binary that the `libwebrtc`/`webrtc-sys-build` crates download from a
third-party GitHub release at `cargo build` time. This was invisible to `cargo audit`/OSV, the
SBOM, and every other `docs/licenses/*` doc before this record (BLD-03).

## What gets fetched

- `core/Cargo.toml`: `libwebrtc = { version = "0.3.37", optional = true }` (behind the
  `media-macos` feature).
- `libwebrtc` 0.3.37 depends on `webrtc-sys-build` 0.3.18, whose `build.rs`
  (`~/.cargo/registry/src/*/webrtc-sys-build-0.3.18/src/lib.rs`) defines:
  ```rust
  pub const WEBRTC_TAG: &str = "webrtc-51ef663";
  pub fn download_url() -> String {
      format!(
          "https://github.com/livekit/rust-sdks/releases/download/{}/{}.zip",
          WEBRTC_TAG, format!("webrtc-{}", webrtc_triple())
      )
  }
  ```
  `webrtc_triple()` on an Apple Silicon `cargo build`/`clippy`/`test` (release profile off by
  default, i.e. `LK_DEBUG_WEBRTC` unset → `use_debug() == false`) resolves to `mac-arm64-release`.
- Resolved download for this pin:
  `https://github.com/livekit/rust-sdks/releases/download/webrtc-51ef663/webrtc-mac-arm64-release.zip`
  — **253.5 MB**, **SHA-256
  `f9be49b9fee9cd1588da8a40c85bda21f5ea49c4ed82662dc889b1c919569a08`** (downloaded and hashed
  directly from the LiveKit release asset while compiling this record; recompute with
  `curl -sL <url> | shasum -a 256` to reverify against a future `Cargo.lock` bump).
- The archive is cached at build time under `scratch::path("livekit_webrtc")`, which resolves to
  `target/{debug,release}/build/scratch-<hash>/out/livekit_webrtc/...` — inside this repo's own
  `target/` tree, not a global cache. CI job `macos-libwebrtc` (`.github/workflows/ci.yml`) caches
  that path keyed on `Cargo.lock` so it isn't re-fetched on every run.
- `webrtc-sys-build` itself does not verify a checksum of the downloaded archive against any
  value pinned in this repo or in the crate. The tag is pinned transitively via `Cargo.lock`
  (`libwebrtc = "0.3.37"` → `webrtc-sys-build = "0.3.18"` → `WEBRTC_TAG` baked into that exact
  crate version), but nothing here fails closed the way
  `scripts/release/verify-gstreamer-release-toolchain.sh` does for the GStreamer bottle. **This is a real
  gap, not just a documentation gap** — see BLD-04/BLD-09 notes in
  `docs/security/dependency-advisory-policy.md`.

## Licensing

- `webrtc-sys-build` 0.3.18 (the crate that performs the download) and `libwebrtc` 0.3.37 (the
  Rust bindings crate) are both **Apache-2.0**, published by LiveKit, Inc.
  (`https://github.com/livekit/rust-sdks`).
- The downloaded `webrtc-mac-arm64-release.zip` is a compiled checkout of **Google WebRTC**
  (**BSD-3-Clause**, `Copyright (c) 2011, The WebRTC project authors`), statically bundling its
  own third-party dependency tree. The archive ships a combined `LICENSE.md` at its root
  (`mac-arm64-release/LICENSE.md`, ~179 KB) with one license block per bundled component. As of
  `webrtc-51ef663` the bundled components are:

  | Component | Typical upstream license |
  |---|---|
  | webrtc (core) | BSD-3-Clause |
  | abseil-cpp | Apache-2.0 |
  | boringssl | mixed OpenSSL/SSLeay + ISC (Google's BoringSSL combined notice) |
  | crc32c | BSD-3-Clause |
  | dav1d | BSD-2-Clause |
  | ffmpeg | LGPL/GPL depending on build configuration — **verify the exact build flags before
    any redistribution decision; do not assume LGPL-only** |
  | fft, fiat, g711, g722, ooura, pffft, spl_sqrt_floor | BSD-style / public-domain-derived |
  | libaom | BSD-2-Clause + AOM patent grant |
  | libc++ | Apache-2.0 WITH LLVM-exception |
  | libjpeg_turbo | IJG / BSD-3-Clause / zlib (mixed) |
  | libsrtp | BSD-3-Clause |
  | libvpx | BSD-3-Clause |
  | libyuv | BSD-3-Clause |
  | openh264 | BSD-2-Clause (Cisco; also carries a separate binary/patent notice upstream) |
  | opus | BSD-3-Clause |
  | perfetto | Apache-2.0 |
  | portaudio | MIT-style ("PortAudio license") |
  | protobuf | BSD-3-Clause |
  | rnnoise | BSD-3-Clause |
  | zlib | zlib |

  This table is a provenance summary, not a redistribution clearance — it is sourced from the
  archive's bundled `LICENSE.md` component list, not independently re-verified license text by
  text. Treat it the same way `docs/licenses/gstreamer-macos.md` treats its Homebrew formula
  summary: sufficient to know what obligations exist, not sufficient on its own to ship a binary.

## What is NOT done here

- No SBOM entry: `scripts/release/generate-gstreamer-sbom.sh` only walks the *staged app bundle's*
  GStreamer runtime closure (`Contents/Frameworks`, `PlugIns/gstreamer`, `Helpers`); `media-macos`
  is not staged into any `.app` today (`gstreamer-macos` is the shipped candidate per #76), so
  there is nothing on disk for that script to walk. If `media-macos` is ever shipped, extend
  `generate-gstreamer-sbom.sh` (or add a sibling script) to walk the `libwebrtc` prebuilt's own
  `lib/`/binary output the same way, using this document's tag/URL/SHA-256 as the pinned inputs.
- No archive checksum verification wired into the build (`webrtc-sys-build` doesn't support one,
  and nothing in this repo intercepts the download to add one) — see BLD-09.
- No `cargo audit`/OSV visibility into the bundled BoringSSL/libvpx/libaom/etc. — those scanners
  only see `Cargo.lock`, and this binary isn't a `Cargo.lock` entry — see BLD-09.

Before `media-macos` could ship (i.e. win the bake-off, or ship alongside `gstreamer-macos`), the
same obligations `docs/licenses/gstreamer-macos.md` lists for GStreamer apply here: full
corresponding license texts bundled in the app, redistribution/patent review (H.264/AVC via
`openh264` and `ffmpeg` in particular carry patent licensing considerations distinct from their
copyright license), and an explicit compliance-approval record before packaging.
