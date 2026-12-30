# Photon

Photon is the native client for [Quasar](https://github.com/accreleus/quasar), a self-hosted
game-streaming system: sign in to a Quasar server, browse its library and play, with hardware
video decode, game input, controllers and audio. It is one Rust app on
[GPUI](https://github.com/pierreaubert/gpui-toolkit) for every platform: macOS, Linux, tvOS,
iOS and iPadOS ([ADR-0004](docs/adr/0004-one-rust-ui-on-gpui.md)).

**Status: alpha.** Expect rough edges.

## Download

Pre-built alpha releases are on the [Releases page](https://github.com/accreleus/photon/releases):

| Platform | File | Notes |
|---|---|---|
| macOS 26+, Apple Silicon | `Photon-<version>-macos-arm64.dmg` | Not notarized yet: the first time, open it from **System Settings → Privacy & Security → Open Anyway** |
| Linux x86_64, Wayland | `Photon-<version>-linux-x86_64.flatpak` | `flatpak install --user Photon-<version>-linux-x86_64.flatpak` (needs the Flathub remote) |

tvOS and iOS are not distributed as downloads; build them yourself (below) and install them
on your own device.

## Build from source

```sh
git clone https://github.com/accreleus/photon.git
cd photon
scripts/build/photon-build.sh doctor        # what your machine still needs, with the command for each
```

[`scripts/build/photon-build.sh`](scripts/build/photon-build.sh) is the front door for every
platform. `doctor` installs nothing; it checks and prints the fix for anything missing.

| Platform | Build on | Command | Result |
|---|---|---|---|
| macOS | Apple Silicon Mac | `scripts/build/photon-build.sh macos --install` | `~/Applications/Photon.app` |
| Linux | Linux (any distro with Flatpak) | `scripts/build/photon-build.sh linux --install` | Flatpak `com.accreleus.Photon` |
| tvOS | Apple Silicon Mac + Apple TV | `scripts/build/photon-build.sh tvos` | installed and launched on the paired Apple TV |
| iOS / iPadOS | Apple Silicon Mac + iPhone/iPad | `scripts/build/photon-build.sh ios` | installed and launched on the connected device |
| Android (early: no video yet) | macOS or Linux + an arm64 Android emulator | `scripts/build/photon-build.sh android` | debug APK, installed and launched on the running emulator |

The `protocol/` submodule (the Quasar API contract) is not public yet. You don't need it to
build or run the apps: the generated API code is committed. Only some of the test suites read it.

### macOS

Needs an Apple Silicon Mac with Xcode, [Homebrew](https://brew.sh) and
[rustup](https://rustup.rs).

```sh
brew install gstreamer libnice-gstreamer pkgconf meson ninja
rustup toolchain install 1.100.0
xcodebuild -downloadComponent MetalToolchain   # GPUI compiles Metal shaders; skip if doctor says ok
scripts/build/photon-build.sh macos --install
```

This builds a development bundle with Homebrew's GStreamer staged inside it, so the app runs on
a Mac without Homebrew. It also builds Photon's patched VideoToolbox decoder plugin, which fixes
HEVC latency and AV1 decode
([details](docs/licenses/gstreamer-macos.md#modified-lgpl-binaries-the-patched-applemedia-plugin)).
The script signs with your Apple Development certificate if you have one, otherwise ad hoc. With
an Apple certificate, Keychain sign-ins survive rebuilds; with ad hoc signing, you sign in again
after each rebuild. The underlying script is
[`scripts/build/photon-macos-app.sh`](scripts/build/photon-macos-app.sh).

A development build has to be told whose data to use, so that no test or script ends up in your own
servers and sign-ins. `--install` writes that into the copy it installs. To build one and start it once
yourself, on your own data, from a terminal:

```sh
scripts/build/photon-macos-app.sh --run
```

A test, a script or an agent uses a folder of its own and a time limit instead. The two answers for a
binary built with `cargo build` in `shells/photon`:

```sh
PHOTON_DATA=mine shells/photon/target/debug/photon
PHOTON_DATA="$(mktemp -d)" PHOTON_TIME_LIMIT_S=600 shells/photon/target/debug/photon
```

More in [`shells/photon/README.md`](shells/photon/README.md#whose-data-a-debug-build-uses).

`--release` builds the release profile. It has stricter requirements:
- **Exact pinned GStreamer**
  ([`docs/licenses/gstreamer-macos-runtime.tsv`](docs/licenses/gstreamer-macos-runtime.tsv)),
  which a plain `brew install` usually doesn't give you.
- **cargo-about**, for the licence notices: `cargo install cargo-about --locked --features cli`.

The published `.dmg` is built by
[`.github/workflows/alpha-release.yml`](.github/workflows/alpha-release.yml), which also installs
Homebrew at the pinned commit and sets `PHOTON_PATCHED_APPLEMEDIA=1` and `PHOTON_SIGN_IDENTITY=-`.

### Linux

Photon is built as a Flatpak, so the same steps work on any distribution and the build brings
its own GStreamer, Mesa and VA-API stack.

```sh
sudo apt install flatpak            # or: sudo dnf install flatpak
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install --user flathub org.flatpak.Builder org.freedesktop.Platform//26.08 \
    org.freedesktop.Sdk//26.08 org.freedesktop.Sdk.Extension.rust-stable//26.08
scripts/build/photon-build.sh linux --install
flatpak run com.accreleus.Photon
```

To run it you need a Wayland session (the X11 video path is not built yet) and hardware H.264
decode through VA-API: Intel, or AMD through Mesa. `--bundle` also writes a single-file
`photon.flatpak` that you can copy to another machine. The underlying script is
[`packaging/flatpak/photon-flatpak.sh`](packaging/flatpak/photon-flatpak.sh), whose `preflight`
command lists the decoders the sandbox can use.

### tvOS (Apple TV)

Build on an Apple Silicon Mac with Xcode. A free Apple ID is enough for development installs,
but apps it signs stop launching after 7 days; a paid developer account lasts a year.

One-time setup:

```sh
brew install xcodegen
rustup toolchain install stable
rustup +stable target add aarch64-apple-tvos aarch64-apple-tvos-sim
```

1. Sign Xcode in to your Apple ID: **Xcode → Settings → Accounts**.
2. Pair the Apple TV with the Mac. On the TV, open **Settings → Remotes and Devices → Remote
   App and Devices**. On the Mac, open **Xcode → Window → Devices and Simulators**, select the
   Apple TV, click **Pair** and type the code the TV shows.
3. If the TV asks, turn on **Settings → Privacy & Security → Developer Mode**.

Then, with the TV awake:

```sh
scripts/build/photon-build.sh tvos            # add --release for an optimised build
```

The script does four things:
- fetches the pinned official GStreamer framework;
- builds Photon's patched decoder for HEVC;
- signs with your team using Xcode's automatic signing;
- installs the app on the TV and launches it.

Options:
- **Bundle id taken:** if Xcode says the bundle id belongs to another team, set your own with
  `PHOTON_TVOS_BUNDLE_ID=com.yourname.photon.tvos`.
- **Several teams or devices:** pick them with `PHOTON_DEVELOPMENT_TEAM=<Team ID>` and
  `PHOTON_DEVICE=<name or UDID>`.
- **Simulator:** `--simulator` builds for the tvOS simulator instead.

The details are in [`shells/photon/apple-mobile/README.md`](shells/photon/apple-mobile/README.md).

### iOS and iPadOS

The setup matches tvOS. Use the iOS targets (`rustup +stable target add aarch64-apple-ios
aarch64-apple-ios-sim`). Connect the device by cable, tap **Trust**, and turn on **Settings →
Privacy & Security → Developer Mode**. Then:

```sh
scripts/build/photon-build.sh ios
```

`PHOTON_IOS_BUNDLE_ID` overrides the bundle id. With a free account, trust your developer profile
on the device after the first install: **Settings → General → VPN & Device Management**.

### Android (early)

Android has the app and its screens, but no video, audio, controllers or saved sign-ins yet
([ADR-0008](docs/adr/0008-android-client-route.md)). Only the emulator is supported.

```sh
scripts/build/photon-build.sh doctor android  # the JDK, SDK, NDK, Rust target and emulator it needs
scripts/build/photon-build.sh android         # --no-install to stop at the APK
```

[`shells/photon/android/README.md`](shells/photon/android/README.md) says how to make the emulator
and what works.

## How it is built

- **Shared Rust core** ([`core/`](core/)): Quasar control behaviour, session state, compatibility,
  input meaning, capability reporting and telemetry, behind one state/action interface.
- **One GPUI app** ([`shells/photon/`](shells/photon/)): accessibility, navigation, credentials,
  lifecycle, permissions, windows, focus and input capture, on every platform.
  - Each platform's own layer lives under `src/platform/`.
  - iOS and tvOS embed the same app in a small Swift host
    ([`shells/photon/apple-mobile/`](shells/photon/apple-mobile/)).
- **Media**: GStreamer `webrtcbin` receives the stream
  ([ADR-0002](docs/adr/0002-media-engine-provisional-selection.md)). Hardware decoders hand
  frames straight to the platform's presentation path, so decoded frames never cross into the UI:
  - VideoToolbox and Metal on Apple platforms;
  - VA-API and Wayland subsurfaces on Linux.
- **macOS WebTransport**: a session can also stream over WebTransport, decoding PyroWave on Metal
  ([spec](docs/spec/photon-pyrowave-webtransport.md)).

Design decisions are recorded in [`docs/adr/`](docs/adr/).

## Development checks

```sh
scripts/check/check-photon-macos.sh      # the GPUI app on a Mac: fmt, clippy, tests, snapshots, bundle
scripts/check/check-photon-portable.sh   # the shared code with the platform stub
cargo test --workspace                   # the core (needs the protocol/ submodule)
```

## Publishing an alpha

[`docs/versioning.md`](docs/versioning.md) says which number a release gets, where to set it, and what a release that
only fixes something needs.

Pushing a tag `v<version>` runs
[`.github/workflows/alpha-release.yml`](.github/workflows/alpha-release.yml), which leaves a draft
pre-release with all files and the notes. The draft is not public until a person publishes it. The
tag and the run are public, and any signed-in GitHub user can download the run's files
(`photon-macos`, `photon-linux`).

A published file is never replaced, so check the draft first. Seeing it needs `gh` signed in with
write access to the repository.

1. The run is green. A failed one can leave a draft without all its files: throw that away.
2. Download every file (`gh release download v<version>`) and compare them with
   `shasum -a 256 -c SHA256SUMS.txt`.
3. Install and start the app from each platform's file (the macOS `.dmg` and the Linux `.flatpak`), and
   play one short session in each video format. Open both source archives (`.tar`).

```sh
gh release edit v<version> --draft=false   # publish the draft
gh release delete v<version>               # throw the draft away (the tag stays)
```

The second command also deletes a release that is already public, so use it only on a draft.

- **Only the run failed** (a runner, the network): after the second command, **Re-run failed jobs** makes a new draft for
  the same tag.
- **What was built is wrong:** its number is given up, and the repaired release takes the next one.

## Licence

Photon is released under the [MIT License](LICENSE).

Release builds carry the licences of the third-party code they ship:
- **macOS and Linux releases:** `THIRD-PARTY-NOTICES.txt` covers the Rust crates compiled in and the
  [Rust standard library](docs/licenses/rust-standard-library.md), generated by
  [`scripts/release/third-party-notices.sh`](scripts/release/third-party-notices.sh).
- **macOS app:** the GStreamer runtime staged inside it is mostly LGPL, shipped as replaceable
  libraries with an SBOM. The app also carries the instructions for substituting your own builds
  ([docs/licenses](docs/licenses/)).

Android has no release yet. `scripts/release/third-party-notices.sh --android <output-file>` collects
the same notices for the Rust crates in `shells/photon/android` (`aarch64-linux-android`), into a
file of its own; the native and `--web` outputs do not list Android-only crates. Until the holders of
seven Android crates are recorded, it stops and names them.
