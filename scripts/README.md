# scripts/

Everything is run from anywhere; each script finds the repo root itself.

## Start here

| I want to… | Run |
| --- | --- |
| Build and run the macOS app | `scripts/dev/dev-app.sh --run` |
| Build and run the tvOS or iOS app in a simulator | `scripts/dev/dev-sim.sh tvos` or `scripts/dev/dev-sim.sh ios` |
| Build the Rust core for every Apple app (iOS, macOS, tvOS) | `scripts/build/build-apple-core.sh` |
| Check the Apple apps build and their tests pass | `scripts/check/check-apple-shells.sh` |
| Run the Swift tests (all, or some) | `scripts/check/swift-tests.sh [name…]`, `--list` to see names |

Rerun `build-apple-core.sh` after any change under `core/`: the Apple apps link the core it builds.

## Logs

The build and check scripts write everything they print to `build/logs/<script>-<time>.log`, headed
with your macOS, Xcode, Swift, Rust and Homebrew GStreamer versions. The last lines of a run print
the log's path; that file is what to share when something fails. `PHOTON_NO_LOG=1` turns it off.
Scripts that handle credentials (`dev/rig-dev-login.sh`, `release/`) do not log.

## Folders

**`build/`: produce build artifacts**

| Script | What it does |
| --- | --- |
| `build-apple-core.sh` | Every Apple slice of `QuasarCoreFFI.xcframework`, in the order that works (iOS/macOS, then tvOS). Builds the patched tvOS `applemedia` first; `--stock-applemedia` skips it, `--skip-tvos` skips tvOS. |
| `build-ios-core.sh` | iOS device, iOS simulator and macOS slices, plus the shared Swift bindings. `--check` diffs the bindings only. |
| `build-tvos-core.sh` | One tvOS slice (simulator, or `--device`), added to the existing xcframework. Folds in Photon's patched `applemedia` when `build-gstreamer-patched-tvos.sh` has built it. |
| `fetch-tvos-gstreamer.sh` | Downloads the pinned official GStreamer tvOS XCFramework (checksum-verified). |
| `build-ios-shell.sh` | The iOS app, unsigned. |
| `build-gstreamer-patched-macos.sh` | Photon's patched `applemedia` plugin (fixes HEVC decode latency) for GStreamer 1.28.6. |
| `build-gstreamer-patched-tvos.sh` | The same patched plugin cross-built for tvOS (device and simulator) as one static object with a renamed entry point, from the pinned tvOS framework's headers. Needs `meson`, `ninja`, `pkg-config` and `glib-mkenums`. `--force` rebuilds. |
| `stage-gstreamer-macos.sh` | Copies the GStreamer runtime into a `Photon.app`. Used by `dev-app.sh` and `package-macos.sh`. |

**`dev/`: local development**

| Script | What it does |
| --- | --- |
| `dev-app.sh` | A runnable, dev-signed `Photon.app`. `--run` launches it. Accepts a newer Homebrew GStreamer/libnice than the pins, with a warning. |
| `dev-sim.sh` | Builds the core and the tvOS or iOS app, boots a simulator, installs and launches it with its output in the log. `--device NAME` picks the simulator. |
| `dev-cert.sh` | Creates the stable "Quasar Dev" signing identity `dev-app.sh` uses. |
| `hud-preview.sh` | Opens the session HUD in a standalone window with mock data. |
| `rig-dev-login.sh` | Mints a throwaway login on a live test rig. Prints credentials; never logged. |
| `rig-netem.sh` | Applies network impairment on a rig (the harness's impaired-network matrix reads it). |
| `oklch-to-srgb.py` | Converts the web design's `oklch()` colours to the sRGB values in the shared theme. |

**`check/`: verify**

| Script | What it does |
| --- | --- |
| `check-apple-shells.sh` | The one Apple gate: macOS build and Swift tests, bindings drift, iOS build, accessibility floor. |
| `typecheck-macos-shell.sh` | macOS `swift build` plus all Swift tests (a step of `check-apple-shells.sh`). |
| `typecheck-tvos-shell.sh` | tvOS sources typechecked against tvOS-simulator QuasarCore/QuasarPlayerKit modules, no link (a step of `check-apple-shells.sh`). |
| `swift-tests.sh` | The Swift self-tests, listed in one table inside the script. |
| `test-macos-keychain-interaction.sh`, `test-macos-transport-security.sh` | The two Swift tests needing their own setup; `swift-tests.sh` runs them too. |
| `check-accessibility-labels.py` | Flags interactive SwiftUI controls with no accessibility label. |
| `check-protocol-contracts.sh` | The `protocol/` submodule matches `protocol.pin`. |
| `check-wire-fixtures.sh`, `derive-wire-fixtures.py` | The wire fixtures still derive from their sources. |

**`codegen/`: generated Rust models**

`gen-api.sh` regenerates `core/src/api/generated.rs` from `protocol/openapi.yaml`, using
`extract-openapi-schemas.py` and `postprocess-api.py` (`test_extract_openapi_schemas.py` tests the
first).

**`release/`: signed macOS releases**

`package-macos.sh` signs, notarizes and packages a release; it requires the exact pinned GStreamer
and libnice. `generate-gstreamer-sbom.sh`, `validate-gstreamer-compliance.sh`,
`verify-gstreamer-release-toolchain.sh` and `test-gstreamer-compliance.sh` produce and check the
licence-compliance record; `test-package-macos-layout.sh` checks a packaged app's layout.

**`lib/`: sourced by other scripts, not run directly**

`log.sh` (the logging above), `applemedia-patches.sh` (the pinned gst-plugins-bad source and hash-checked patch list shared by the macOS and tvOS plugin builds), `macos-gstreamer-link-flags.sh` (linker flags for the Homebrew
GStreamer), `macos-bundle-rpath.sh` (runtime paths inside a staged app).
