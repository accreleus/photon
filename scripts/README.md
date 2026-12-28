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
| `fetch-android-gstreamer.sh` | Downloads GStreamer's official Android archive, as `docs/licenses/gstreamer-android-lock.json` pins it, and unpacks the listed arm64 libraries. |
| `build-openssl.sh` | Builds the OpenSSL that `docs/licenses/openssl-lock.json` pins as static libraries, for the platform given as its target: Android, iOS and tvOS, the last two for devices and for simulators. |
| `build-apple-media.sh` | Makes the libraries that the iOS and tvOS apps link for the media engine: the framework's archive without its OpenSSL, and the locked OpenSSL. `apple-mobile/build.sh` runs it. |
| `check-apple-media.py` | Looks at those libraries before they are used: each member is a whole object, as many as there must be, and one build of the locked OpenSSL. `test_check_apple_media.py` makes wrong ones for each case. |
| `link-gstreamer-android.py` | Links the listed libraries, and no other, into `libgstreamer_android.so`, with a record of what went in. |
| `build-gstreamer-patched-macos.sh` | Photon's patched `applemedia` plugin (fixes HEVC decode latency) for the pinned GStreamer (1.28.10). |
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
| `test-some-tests.sh` | Self-test of `lib/some-tests.sh`, which fails a test step whose name filter matched no test. Builds nothing. |
| `check-photon-mobile-sim.sh` | `ios` or `tvos`: builds the simulator app, boots a headless simulator and checks that the app signs in and shows the library against `fake-quasar`. Heavy; run by hand. |
| `check-photon-ios-text-fields.sh` | On an iPhone and an iPad simulator: each text field keeps its own native text and a secure field keeps none (gpui-ios unit tests, then an XCUITest over fixtures). Heavy; run by hand. |
| `check-photon-android.sh` | `cargo check` of the Android app (`shells/photon/android`) for arm64, with its debug features, with none and with the media engine, and of core's tests with that engine. Builds no APK. Run it after a change to code the shells share; the macOS gate does not compile that crate. |
| `check-design-tokens.sh` | Generated tokens current, no colour or size literal in the GPUI views. |
| `check-tests-have-a-gate.py` | Every Rust test is compiled and picked by a command of `ci.yml`, `photon-portable.yml` or `check-photon-macos.sh`, or stands in `tests-without-a-gate.txt` with a reason. Reads the source, builds nothing; its docstring says what it cannot see (`test_check_tests_have_a_gate.py` tests it). Needs Python 3.11. |
| `check-photon-starts.py` | Every place in our code that starts the app, installs it, or sets `PHOTON_DATA=mine` (a person's own data) stands in its list with a reason; no test, script or CI job may set that. Reads the source; `test_check_photon_starts.py` tests it. |
| `check-photon-secure-fields.sh` | Every unit test of the vendored kit and macOS backend, and what a secure text field guarantees: the iOS backend's rules for its native text input and the code that asks each rule. No window, no browser, no simulator. Run by `check-photon-macos.sh`. |
| `check-photon-web-fork.sh` | The browser's crates in Photon's fork of gpui, read from cargo's checkout: no std clock, the web backend's rules for a composition and for its hidden text element, and the code that asks them. Fails when it does not find the source. Run by `check-photon-web.sh`. |
| `check-lock-files.sh` | No `Cargo.lock` has a second `gpui`, the fork at two revisions, or one of the GPL crates of gpui's repository. Needs no cargo. `test-check-lock-files.sh` tests it. Both are run by `ci.yml` and `check-photon-web.sh`. |
| `check-web-clock.sh` | Nothing that `/play` is built from names std's clock, which panics in a browser. Without arguments it reads what is in this repository; `check-photon-web-fork.sh` gives it the folders of the fork. Run by `check-core-wasm.sh` and `ci.yml`. |
| `check-web-glyphs.py` | Every character of the app's own text is in a font that the browser build ships. Run by `check-photon-web.sh`. |
| `check-protocol-contracts.sh` | The `protocol/` submodule matches `protocol.pin`. |
| `check-protocol-pin-history.py` | Against the base branch: every commit's gitlink matches `protocol.pin`, the pin only moves forward, and a move is marked (`test_check_protocol_pin_history.py` tests it). |
| `check-wire-fixtures.sh`, `derive-wire-fixtures.py` | The wire fixtures still derive from their sources. |
| `check-third-party-docs.py` | Against the base branch: every `third_party/` crate has its record and licence, and `PHOTON.md` names each changed file (`test_check_third_party_docs.py` tests it). |

**`web/`: the browser player, `/play`**

| Script | What it does |
| --- | --- |
| `build-play.sh` | Builds the bundle into `target/play-web`. |
| `serve-play.py` | Serves a bundle locally with the control plane's headers (`test_serve_play.py` tests it). |
| `check-play-drawing.mjs` | Draws four screens of a bundle in a headless Chrome and compares them with the pictures in `play-drawing/`. By hand, on a Mac, before a merge that touches the UI kit, the web shell or the gpui revision; [`docs/web/README.md`](../docs/web/README.md) has the setup and how to renew the pictures. `play-drawing/rules.test.mjs` tests its rules without a browser, run by `check-photon-web.sh`. |
| `check-play-a11y.mjs` | Reads what a screen reader can find on a bundle with the fixed screens, from Chrome's accessibility tree: the trees in `play-a11y/`, presses, focus, a typed password, a game with the input. By hand, on a Mac; [`docs/web/README.md`](../docs/web/README.md) says how. `play-a11y/rules.test.mjs` tests its rules without a browser, run by `check-photon-web.sh`. |

**`codegen/`: generated Rust models**

`gen-api.sh` regenerates `core/src/api/generated.rs` from `protocol/openapi.yaml`, using
`extract-openapi-schemas.py` and `postprocess-api.py` (`test_extract_openapi_schemas.py` tests the
first).

**`release/`: signed macOS releases**

`package-macos.sh` signs, notarizes and packages a release; it requires the exact pinned GStreamer
and libnice. `generate-gstreamer-sbom.sh`, `validate-gstreamer-compliance.sh`,
`verify-gstreamer-release-toolchain.sh` and `test-gstreamer-compliance.sh` produce and check the
licence-compliance record; `test-package-macos-layout.sh` checks a packaged app's layout.
`test-gstreamer-sbom-licences.sh` tests `generate-gstreamer-sbom.sh`'s licence-file finder.

`mobile_backend_licences.py` puts the licence texts of the vendored UI crates into the iOS, tvOS and
Android builds and fails a build without them (`test_mobile_backend_licences.py` tests it).

`check_desktop_notice.py` stops a desktop release when gpui-mobile code may be in the binary and the
notices do not name it (`docs/release-checklist.md`; `test_check_desktop_notice.py` tests it).

`check-android-apk.py` compares a finished Android app that has GStreamer in it with the lock, the lists and the
licence texts, and names every difference (`docs/licenses/gstreamer-android.md`). `test_check_android_apk.py`
makes a wrong APK for each case.

`check-apple-mobile-app.py` looks at a finished iOS or tvOS app: its program has the media engine and the text of one
OpenSSL, the version in `docs/licenses/openssl-lock.json`. It finds many programs with parts of two OpenSSLs, not all; that
the linker is offered only one is the work of `build-apple-media.sh`. `apple-mobile/build.sh` runs the check on every app with
the engine. `test_check_apple_mobile_app.py` makes a wrong app for each case.

**`lib/`: sourced or imported by other scripts, not run directly**

`log.sh` (the logging above), `applemedia-patches.sh` (the pinned gst-plugins-bad source and hash-checked patch list shared by the macOS and tvOS plugin builds), `macos-bundle-rpath.sh` (runtime paths inside a staged app), `gstreamer-lock.sh` (the installed media runtime against the release lock), `locked-download.sh` (a download with its SHA-256), `gstreamer_android.py` (the locks and lists of the Android media library, and what the finished one is compared with), `openssl_lock.py` (the texts by which a finished app shows its OpenSSL, against the lock, and those of GnuTLS; for the Android and the iOS and tvOS checks), `elf.py` and `macho.py` (what a check reads from a native library of Android and of Apple's systems).
