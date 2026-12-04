// swift-tools-version:5.9
import Foundation
import PackageDescription

// PHOTON_DEV_TOOLS: compiles in the dev-only rig token-login path (Sources/QuasarClient/Models/
// DevTokenLogin.swift, gated `#if DEBUG || PHOTON_DEV_TOOLS`) — see AGENTS.md "Live test rigs".
// `swift build -c release` (what scripts/dev/dev-app.sh runs) does NOT define `DEBUG`, so that flow
// needs its own explicit flag; this reads a plain env var at MANIFEST-evaluation time (this file
// itself runs as Swift) so a target's swiftSettings can be conditioned on how the build was
// invoked. scripts/dev/dev-app.sh sets `PHOTON_DEV_TOOLS=1` before calling `swift build`;
// scripts/release/package-macos.sh (the actual release/notarized build) never sets it, so the flag — and
// therefore all the code behind it — is entirely absent from a shipped build by default.
let photonDevToolsSwiftSettings: [SwiftSetting] =
    ProcessInfo.processInfo.environment["PHOTON_DEV_TOOLS"] == "1" ? [.define("PHOTON_DEV_TOOLS")] : []

// HUD_PREVIEW_ENABLE_TESTING: the `HudPreview` target (Track: HUD visual-verification harness,
// scripts/dev/hud-preview.sh) needs `@testable import Photon` to reach `SessionShelf`, `AppState`,
// `Settings`, and `MediaSessionController` -- all `internal`, none `public`, and none of them
// should become `public` just so a dev-only preview binary can see them. `@testable import` only
// works against a module built with `-enable-testing`, which is why this exists as its own flag
// rather than folding into `photonDevToolsSwiftSettings` above: every other build of `Photon`
// (scripts/dev/dev-app.sh, scripts/release/package-macos.sh, plain `swift build`) should keep shipping without
// testability metadata in the binary. Only `scripts/dev/hud-preview.sh` sets this env var.
let hudPreviewSwiftSettings: [SwiftSetting] =
    ProcessInfo.processInfo.environment["HUD_PREVIEW_ENABLE_TESTING"] == "1"
        ? [.unsafeFlags(["-enable-testing"])] : []

// Quasar macOS SwiftUI shell (P9-06).
//
// Targets:
//   * QuasarGamepadMapping — the pure W3C-Standard-Gamepad mapping (Track D step 1). Zero
//     dependencies (no GameController, no QuasarCore) on purpose, so it is exercisable without
//     hardware or the Rust dylib link.
//   * GamepadMapperSelfTest — a plain executable (NOT an XCTest target: this CI/dev environment
//     only has the Command Line Tools, not a full Xcode.app, so the `XCTest` module is
//     unavailable — matching why the rest of this shell verifies via `swiftc -typecheck`, not
//     `swift test`) that asserts the button/axis-order + sign-convention mapping and exits
//     non-zero on any failure. Run with `swift run GamepadMapperSelfTest`.
//   * QuasarClient   — the SwiftUI app itself.
//
// QuasarCore / QuasarCoreFFI (refactor/apple-shared-dedup): this shell no longer declares its own
// copies of these -- it depends on shells/apple-shared's instead (below), the same ones the iOS
// shell links. That became possible once two things were true: every `#[uniffi::export]` in
// `core/` is exported unconditionally (a build with no media engine answers "unavailable" rather
// than omitting the function, so the FFI surface — and therefore UniFFI's per-function checksum,
// verified at module init — no longer varies by feature), and `scripts/build/build-ios-core.sh` gained a
// `macos-arm64` xcframework slice built with `gstreamer-macos`. See
// shells/apple-shared/README.md "De-duplication" for the full account.
//
// NOTE on linking: SwiftPM cannot itself build the Rust staticlib for `QuasarGamepadMapping`'s
// sibling targets, but `QuasarCoreFFI` is a binary target (the xcframework) now, so it resolves
// and links automatically -- no more `-Xlinker -L<dir> -Xlinker -lquasar_client_core` hand-off for
// that half. The verification this repo performs day to day is still `swiftc -typecheck` /
// `swift build` of the sources; `scripts/dev/dev-app.sh` is the actual run-it build. See
// shells/macos/README.md.
let package = Package(
    name: "Photon",
    platforms: [.macOS(.v13)],
    products: [
        // `Photon` is now a library target (below) so `HudPreview` can depend on it through
        // ordinary cross-target linking — see that target's comment for why. This renames the
        // actual app EXECUTABLE's product back to `Photon`, so every existing
        // `swift build --product Photon` call site (scripts/dev/dev-app.sh, scripts/release/package-macos.sh,
        // scripts/check/check-apple-shells.sh, CI) keeps working unchanged; only the underlying target
        // that owns the entry point is now `PhotonApp` (`Sources/PhotonApp/main.swift`, which
        // does nothing but call `QuasarClientApp.main()`).
        .executable(name: "Photon", targets: ["PhotonApp"]),
    ],
    dependencies: [
        // shells/apple-shared: QuasarCore (the UniFFI bindings, now the single source for both
        // shells) and QuasarPlayerKit (the transport/trust/keychain/server-store/theme/
        // presentation code both shells need). See the header comment above and
        // shells/apple-shared/README.md "De-duplication".
        .package(path: "../apple-shared"),
    ],
    targets: [
        .target(
            name: "QuasarGamepadMapping",
            path: "Sources/QuasarGamepadMapping"
        ),
        .executableTarget(
            name: "GamepadMapperSelfTest",
            dependencies: ["QuasarGamepadMapping"],
            path: "Sources/GamepadMapperSelfTest"
        ),
        // HudPreview: a standalone window that mounts the REAL `SessionShelf` (via `@testable
        // import Photon`, see `hudPreviewSwiftSettings` above) over a fake dark stage, with mock
        // library/telemetry data injected through the preview-only hooks added to `AppState`,
        // `MediaSessionController`, and `SessionShelf` (each gated `#if DEBUG ||
        // PHOTON_DEV_TOOLS`). Built and run by `scripts/dev/hud-preview.sh`, never by
        // scripts/dev/dev-app.sh or scripts/release/package-macos.sh. See Sources/HudPreview/main.swift.
        .executableTarget(
            name: "HudPreview",
            dependencies: [
                "Photon",
                .product(name: "QuasarCore", package: "apple-shared"),
                .product(name: "QuasarPlayerKit", package: "apple-shared"),
            ],
            path: "Sources/HudPreview",
            swiftSettings: [.define("PHOTON_DEV_TOOLS")],
            linkerSettings: [
                .linkedFramework("SwiftUI"),
                .linkedFramework("AppKit"),
                .linkedFramework("CoreGraphics"),
            ]
        ),
        // `Photon`: the SwiftUI app's actual code, as a LIBRARY target (was `.executableTarget`
        // until this harness). See the `products:` entry above and `PhotonApp` below for why —
        // in short, `HudPreview` needs to link this target's compiled objects, and SwiftPM only
        // does that automatically for `.testTarget`s depending on an `.executableTarget`, not for
        // another ordinary target. Nothing about this target's sources, settings, or behavior
        // changed by becoming a library; `@main struct QuasarClientApp: App` inside it (see
        // QuasarClientApp.swift) still declares the app's entry point exactly as before, it is
        // just `PhotonApp`'s `main.swift` that now actually invokes it.
        .target(
            name: "Photon",
            dependencies: [
                .product(name: "QuasarCore", package: "apple-shared"),
                "QuasarGamepadMapping",
                .product(name: "QuasarPlayerKit", package: "apple-shared"),
            ],
            path: "Sources/QuasarClient",
            swiftSettings: photonDevToolsSwiftSettings + hudPreviewSwiftSettings,
            linkerSettings: [
                .linkedFramework("SwiftUI"),
                .linkedFramework("AppKit"),
                .linkedFramework("Metal"),
                .linkedFramework("MetalKit"),
                .linkedFramework("QuartzCore"),
                .linkedFramework("Security"),
                .linkedFramework("LocalAuthentication"),
                // Required by the Rust staticlib's Core Audio playback path (coreaudio-rs →
                // CoreAudioSink) under `--features media-macos`.
                .linkedFramework("CoreAudio"),
                .linkedFramework("AudioToolbox"),
            ]
        ),
        // The actual app executable now lives here rather than on `Photon` directly (see that
        // target's comment) -- one file, `main.swift`, that does nothing but call
        // `QuasarClientApp.main()`. The `products:` entry above renames its output back to
        // `Photon` so no other script needs to know this target exists.
        .executableTarget(
            name: "PhotonApp",
            dependencies: ["Photon"],
            path: "Sources/PhotonApp"
        ),
    ]
)
