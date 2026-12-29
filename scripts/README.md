# scripts/

Everything is run from anywhere; each script finds the repo root itself.

## Start here

| I want to… | Run |
| --- | --- |
| Build and run the macOS app | `scripts/build/photon-macos-app.sh --run` |
| Build Photon on macOS, Linux, tvOS or iOS | `scripts/build/photon-build.sh doctor`, then `photon-build.sh <platform>` |
| Check the macOS app (fmt, clippy, tests, snapshots, bundle) | `scripts/check/check-photon-macos.sh` |
| Check the design tokens | `scripts/check/check-design-tokens.sh` |

## Logs

The build and check scripts write everything they print to `build/logs/<script>-<time>.log`, headed
with your macOS, Xcode, Swift, Rust and Homebrew GStreamer versions. The last lines of a run print
the log's path; that file is what to share when something fails. `PHOTON_NO_LOG=1` turns it off.
Scripts that handle credentials (`dev/rig-dev-login.sh`, `release/`) do not log.

## Folders

**`build/`: produce build artifacts**

| Script | What it does |
| --- | --- |
| `photon-macos-app.sh` | Builds `Photon.app` from the GPUI shell (`shells/photon`): dev bundle by default, `--release` for the release profile, `--run` to launch. |
| `photon-build.sh` | Builds Photon from source on macOS, Linux, tvOS or iOS; `doctor` checks what a build needs first. |
| `fetch-tvos-gstreamer.sh` | Downloads the pinned official GStreamer tvOS XCFramework (checksum-verified). |
| `build-gstreamer-patched-macos.sh` | Photon's patched `applemedia` plugin (fixes HEVC decode latency) for the pinned GStreamer (1.28.10). |
| `build-libnice-macos.sh` | `libnice.10.dylib` from the pinned source, with OpenSSL as its crypto library instead of GnuTLS. Needs `meson`, `ninja` and `pkg-config`. |
| `build-libintl-macos.sh` | `libintl.8.dylib` from the pinned gettext source, without gnulib's `alloca.h`. |
| `compiled_files.py` | Lists what the compiler read for one of these two, with the licence in each header, and refuses the GPL (`test_compiled_files.py` tests it). |
| `build-gstreamer-patched-tvos.sh` | The same patched plugin cross-built for tvOS (device and simulator) as one static object with a renamed entry point, from the pinned tvOS framework's headers. Needs `meson`, `ninja`, `pkg-config` and `glib-mkenums`. `--force` rebuilds. |
| `stage-gstreamer-macos.sh` | Copies the GStreamer runtime into a `Photon.app`. Used by `photon-macos-app.sh`. |

**`dev/`: local development**

| Script | What it does |
| --- | --- |
| `dev-cert.sh` | Creates the stable "Quasar Dev" signing identity `photon-macos-app.sh` uses. |
| `rig-dev-login.sh` | Mints a throwaway login on a live test rig. Prints credentials; never logged. |
| `rig-netem.sh` | Applies network impairment on a rig (the harness's impaired-network matrix reads it). |
| `oklch-to-srgb.py` | Converts the web design's `oklch()` colours to sRGB (imported by `design/`'s token generator). |

**`check/`: verify**

| Script | What it does |
| --- | --- |
| `check-photon-macos.sh` | The macOS gate: fmt, clippy, tests with and without `snapshots`, offscreen snapshots, a dev `Photon.app`. |
| `check-design-tokens.sh` | Generated tokens current, no colour or size literal in the GPUI views. |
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
licence-compliance record; `runtime_notices.py` completes and checks the media runtime's licence
texts (`test_runtime_notices.py` tests it); `test-package-macos-layout.sh` checks a packaged app's layout.
`plugin_licences.py`, which the bundle check runs, reads the licence that each GStreamer plugin gives itself
(`test_plugin_licences.py` tests it).
`test_macos_stun_signing.py` checks that a built app's libnice signs whatever OpenSSL configuration the Mac has.
`test_macos_runtime_paths.py` checks that its libraries look for modules and configuration in the app only.
`test_linux_system_notices.py` checks that the notices of the start files and the kernel headers in a program for
Linux go into the Flatpak and nowhere else.

`cache-gitlab-sources.sh` (`test-cache-gitlab-sources.sh` tests it) fetches the runtime's GitLab source
archives for the release's source bundle, also when the server compresses them with gzip.
`gather_homebrew_sources.py` puts the formula of each bundled bottle and everything that it downloads into that
bundle, compared with the release lock (`test_gather_homebrew_sources.py` tests it), and `gather-own-builds.sh`
the source of the libraries that Photon builds itself. `gpl_headers.py` looks through all of it for files that name
the GPL, and each has to be in `docs/licenses/gstreamer-macos-gpl-files.tsv` with its reason (`test_gpl_headers.py` tests it).

**`lib/`: sourced by other scripts, not run directly**

`log.sh` (the logging above), `applemedia-patches.sh` (the pinned gst-plugins-bad source and hash-checked patch list shared by the macOS and tvOS plugin builds), `own-library.sh` (what the builds of libnice and libintl share), `macos-bundle-rpath.sh` (runtime paths inside a staged app).
