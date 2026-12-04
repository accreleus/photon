// swift-tools-version:5.9
import Foundation
import PackageDescription

// Common Apple product behaviour, shared by the macOS and iOS shells (NCR spec
// "Apple: … common Apple product behaviour in shared Swift packages").
//
// Targets:
//   * QuasarCoreFFI      — a binary target wrapping `Artifacts/QuasarCoreFFI.xcframework`: the
//     Rust staticlib slices plus the UniFFI-generated C header and modulemap. Produced by
//     `scripts/build/build-ios-core.sh`; a build product, so it is NOT tracked in git. Run that script
//     once before opening/building anything here.
//   * QuasarCore         — the UniFFI-generated Swift bindings (`Sources/QuasarCore/`, tracked).
//     App code does `import QuasarCore` and drives `FfiPlayer`.
//   * QuasarPlayerKit    — the adapter around `FfiPlayer` shared by both Apple shells: the
//     serial-queue runtime, the URLSession transport and its security gate, the trust evaluator,
//     the Keychain and server stores, and the v3 theme tokens. It vends one API on both
//     platforms; two files carry a `#if canImport(AppKit)` split internally, for font-family
//     enumeration and for reading a certificate's validity window. See README.md.
//
// The xcframework carries three slices — the two iOS ones plus a `macos-arm64` one built with the
// `gstreamer-macos` feature — because both Apple shells consume this package now
// (refactor/apple-shared-dedup): `shells/macos/Package.swift` depends on it too, and its own
// former local copies of `QuasarCore`/`QuasarCoreFFI` are deleted. See README.md for the
// file-by-file provenance.
// PHOTON_DEV_TOOLS (ACC-135): namespaces the Keychain service names for dev builds, so a dev launch
// never touches the real install's items (see Keychain.swift `KeychainNamespace`). It also compiles
// `AppState`'s dev-only hooks (the rig token login and the preview harness's fixture injection,
// gated `#if DEBUG || PHOTON_DEV_TOOLS`) into the release builds `scripts/dev/dev-app.sh` and
// `scripts/dev/hud-preview.sh` make (ACC-71). Read from the environment at manifest-evaluation
// time, like shells/macos/Package.swift; release packaging never sets it, and
// scripts/release/package-macos.sh refuses to run if it is set.
let photonDevToolsSwiftSettings: [SwiftSetting] =
    ProcessInfo.processInfo.environment["PHOTON_DEV_TOOLS"] == "1" ? [.define("PHOTON_DEV_TOOLS")] : []

let package = Package(
    name: "QuasarPlayerKit",
    platforms: [.macOS(.v13), .iOS(.v17), .tvOS(.v17)],
    products: [
        .library(name: "QuasarCore", targets: ["QuasarCore"]),
        .library(name: "QuasarPlayerKit", targets: ["QuasarPlayerKit"]),
    ],
    targets: [
        .binaryTarget(
            name: "QuasarCoreFFI",
            path: "Artifacts/QuasarCoreFFI.xcframework"
        ),
        .target(
            name: "QuasarCore",
            dependencies: ["QuasarCoreFFI"],
            path: "Sources/QuasarCore"
        ),
        .target(
            name: "QuasarPlayerKit",
            dependencies: ["QuasarCore"],
            path: "Sources/QuasarPlayerKit",
            swiftSettings: photonDevToolsSwiftSettings
        ),
    ]
)
