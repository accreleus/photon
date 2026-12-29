# scripts/

Everything is run from anywhere; each script finds the repo root itself.

## Start here

| I want to… | Run |
| --- | --- |
| Build and run the macOS app, on your own servers and sign-ins (for a person, in a terminal) | `scripts/build/photon-macos-app.sh --run` |
| Build Photon on macOS, Linux, tvOS, iOS or Android | `scripts/build/photon-build.sh doctor`, then `photon-build.sh <platform>` |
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
| `photon-macos-app.sh` | Builds `Photon.app` from the GPUI shell (`shells/photon`): dev bundle by default, `--release` for the release profile, `--run` to launch, `--install` to copy it to `~/Applications`. The last two use your own data: for a person, never for a script or an agent. `--run` with a folder of its own is in `shells/photon/README.md`, "Whose data a debug build uses". |
| `photon-build.sh` | Builds Photon from source on macOS, Linux, tvOS, iOS or Android; `doctor` checks what a build needs first. |
| `fetch-tvos-gstreamer.sh` | Downloads the pinned official GStreamer tvOS XCFramework (checksum-verified). |
| `build-openssl.sh` | Builds the OpenSSL that `docs/licenses/openssl-lock.json` pins as static libraries, for the platform given as its target: Android, iOS and tvOS, the last two for devices and for simulators. |
| `build-apple-media.sh` | Makes the libraries that the iOS and tvOS apps link for the media engine: the framework's archive without its OpenSSL, and the locked OpenSSL. `apple-mobile/build.sh` runs it. |
| `check-apple-media.py` | Looks at those libraries before they are used: each member is a whole object, as many as there must be, and one build of the locked OpenSSL. `test_check_apple_media.py` makes wrong ones for each case. |
| `build-gstreamer-patched-macos.sh` | Photon's patched `applemedia` plugin (fixes HEVC decode latency) for the pinned GStreamer (1.28.10). |
| `build-libnice-macos.sh` | `libnice.10.dylib` from the pinned source, with OpenSSL as its crypto library instead of GnuTLS. Needs `meson`, `ninja` and `pkg-config`. |
| `build-libintl-macos.sh` | `libintl.8.dylib` from the pinned gettext source, without gnulib's `alloca.h`. |
| `compiled_files.py` | Lists what the compiler read for one of these two, with the licence in each header, and refuses the GPL (`test_compiled_files.py` tests it). |
| `build-gstreamer-patched-tvos.sh` | The same patched plugin cross-built for tvOS (device and simulator) as one static object with a renamed entry point, from the pinned tvOS framework's headers. Needs `meson`, `ninja`, `pkg-config` and `glib-mkenums`. `--force` rebuilds. |
| `install-locked-gstreamer.sh` | Installs exactly the Homebrew media runtime of the release lock. Lists what it would replace; `--yes` does it, and leaves a clone of `homebrew/core` at the lock's commit (its header says how to go back). |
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
| `check-photon-macos.sh` | The macOS gate: fmt, clippy, tests with and without `snapshots`, offscreen snapshots, a dev `Photon.app`. Fails when any package of the installed media runtime is not the release lock's (`PHOTON_ALLOW_GSTREAMER_DRIFT=1` overrides, loudly). |
| `test-gstreamer-lock.sh` | Self-test of that version check. Builds nothing. |
| `test-install-locked-gstreamer.sh` | Self-test of `install-locked-gstreamer.sh --yes` against a stand-in Homebrew. Installs nothing. |
| `check-photon-mobile-sim.sh` | `ios` or `tvos`: builds the simulator app, boots a headless simulator and checks that the app signs in and shows the library against `fake-quasar`. Heavy; run by hand. |
| `check-photon-ios-text-fields.sh` | On an iPhone and an iPad simulator: each text field keeps its own native text and a secure field keeps none (gpui-ios unit tests, then an XCUITest over fixtures). Heavy; run by hand. |
| `check-photon-android.sh` | `cargo check` of the Android app (`shells/photon/android`) for arm64, with and without its debug features. Builds no APK. Run it after a change to code the shells share; the macOS gate does not compile that crate. |
| `check-design-tokens.sh` | Generated tokens current, no colour or size literal in the GPUI views. |
| `check-photon-starts.py` | Every place in our code that starts the app, installs it, or sets `PHOTON_DATA=mine` (a person's own data) stands in its list with a reason; no test, script or CI job may set that. Reads the source; `test_check_photon_starts.py` tests it. |
| `check-photon-secure-fields.sh` | Secure text fields: the unit tests of the vendored kit's input, the macOS backend's secure event input guard, the web backend's rules for its hidden text element and the iOS backend's for its native text input. No window, no browser, no simulator. |
| `check-web-glyphs.py` | Every character of the app's own text is in a font that the browser build ships. Run by `check-photon-web.sh`. |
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
`test-gstreamer-sbom-licences.sh` tests `generate-gstreamer-sbom.sh`'s licence-file finder and how it
tells a patched plugin, and Photon's own builds of libnice and libintl, from Homebrew's (`mach_o_same_code.py`).
`test_macos_stun_signing.py` checks that a built app's libnice signs whatever OpenSSL configuration the Mac has.
`test_macos_runtime_paths.py` checks that its libraries look for modules and configuration in the app only.
`test_linux_system_notices.py` checks that the notices of the start files and the kernel headers in a program for
Linux go into the Flatpak and nowhere else. `gather_interface_files.py` puts the LGPL interface descriptions that code
in the Linux app is made from into the source archive (`test_gather_interface_files.py` tests it).

`cache-gitlab-sources.sh` (`test-cache-gitlab-sources.sh` tests it) fetches the runtime's GitLab source
archives for the release's source bundle, also when the server compresses them with gzip.
`gather_homebrew_sources.py` puts the formula of each bundled bottle and everything that it downloads into that
bundle, compared with the release lock (`test_gather_homebrew_sources.py` tests it), and `gather-own-builds.sh`
the source of the libraries that Photon builds itself. `gpl_headers.py` looks through all of it for files that name
the GPL, and each has to be in `docs/licenses/gstreamer-macos-gpl-files.tsv` with its reason (`test_gpl_headers.py` tests it).

`mobile_backend_licences.py` puts the licence texts of the vendored UI crates into the iOS, tvOS and
Android builds and fails a build without them (`test_mobile_backend_licences.py` tests it).

`check_desktop_notice.py` stops a desktop release when gpui-mobile code may be in the binary and the
notices do not name it (`docs/release-checklist.md`; `test_check_desktop_notice.py` tests it).

`check-apple-mobile-app.py` looks at a finished iOS or tvOS app: its program has the media engine and the text of one
OpenSSL, the version in `docs/licenses/openssl-lock.json`. It finds many programs with parts of two OpenSSLs, not all; that
the linker is offered only one is the work of `build-apple-media.sh`. `apple-mobile/build.sh` runs the check on every app with
the engine. `test_check_apple_mobile_app.py` makes a wrong app for each case.

**`lib/`: sourced or imported by other scripts, not run directly**

`log.sh` (the logging above), `applemedia-patches.sh` (the pinned gst-plugins-bad source and hash-checked patch list shared by the macOS and tvOS plugin builds), `own-library.sh` (what the builds of libnice and libintl share), `macos-bundle-rpath.sh` (runtime paths inside a staged app), `gstreamer-lock.sh` (the installed media runtime against the release lock), `locked-download.sh` (a download with its SHA-256), `gstreamer_android.py` (the texts by which a media library is recognised; the rest of it is for the Android app and not used on this branch), `openssl_lock.py` (the texts by which a finished app shows its OpenSSL, against the lock, and those of GnuTLS; for the iOS and tvOS check), `elf.py` and `macho.py` (what a check reads from a native library of Android and of Apple's systems).
