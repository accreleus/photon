#!/usr/bin/env bash
# Build the macOS SwiftUI shell (P9-06) without a full Xcode build.
#
# refactor/apple-shared-dedup: this used to be a `swiftc -typecheck` of every source against a
# hand-assembled `QuasarCore` module, specifically because `swift build` would *link* and used to
# fail until the Rust staticlib was hand-supplied via linker flags. That is no longer the
# situation this script is written against: `shells/macos/Package.swift` now depends on
# `shells/apple-shared`'s `QuasarCore` (a binary target wrapping an xcframework that carries a
# `macos-arm64` slice, built with `gstreamer-macos`) and `QuasarPlayerKit`, both of which resolve
# and link automatically -- so a real `swift build` is both possible and, being an actual link
# rather than a per-file typecheck, strictly more thorough. The one thing `swift build` still
# cannot do on its own is find GStreamer/GLib's own shared libraries (a Rust staticlib carries no
# record of the dylibs its `-sys` crates would have auto-linked into a `cargo build`-produced
# dylib) or two Apple frameworks nothing else names (VideoToolbox, CoreMedia) -- see
# scripts/lib/macos-gstreamer-link-flags.sh for why those are computed here rather than baked into
# the package manifest.
#
# Requires: swift (a full Xcode's toolchain, not just the Command Line Tools -- SwiftPM binary
# targets need it), pkg-config, and a Homebrew `gstreamer` + `glib` install (scripts/dev/dev-app.sh's
# prerequisites; this script shares them since it now performs the same kind of link).
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/log.sh
source "$REPO_ROOT/scripts/lib/log.sh"
photon_log "$@"
cd "$REPO_ROOT"

SHELL_DIR="shells/macos"
XCFRAMEWORK="$REPO_ROOT/shells/apple-shared/Artifacts/QuasarCoreFFI.xcframework"

if ! command -v swift >/dev/null 2>&1; then
  echo "ERROR: swift not found" >&2
  exit 1
fi

# `$SHELL_DIR`'s package graph links apple-shared's `QuasarCoreFFI` binary target directly; SwiftPM
# refuses to resolve the graph at all -- not just fail to link -- when the xcframework it points at
# is missing, which it is on a fresh checkout (a build product, not tracked in git). Build it here
# rather than assuming a caller already ran build-ios-core.sh: `scripts/check/check-apple-shells.sh
# --skip-ios` never does, and without this guard this script's own PASS could be proving nothing
# against a stale artifact left over from an earlier, unrelated full run.
if [[ ! -d "$XCFRAMEWORK" ]]; then
  echo "==> $XCFRAMEWORK missing; building it first"
  bash "$REPO_ROOT/scripts/build/build-ios-core.sh"
fi

# shellcheck source=scripts/lib/macos-gstreamer-link-flags.sh
source "$REPO_ROOT/scripts/lib/macos-gstreamer-link-flags.sh"

echo "==> swift build ($SHELL_DIR, arm64, debug)"
# PHOTON_DEV_TOOLS=1: compiles Models/DevTokenLogin.swift's `#if DEBUG || PHOTON_DEV_TOOLS` body
# too (see Package.swift's photonDevToolsSwiftSettings) -- a debug build already defines DEBUG, so
# this only adds the one flag a plain `swift build` would otherwise leave unexercised here.
PHOTON_DEV_TOOLS=1 swift build --package-path "$SHELL_DIR" --arch arm64 \
  "${MACOS_GSTREAMER_LINK_ARGS[@]}"
echo "==> swift build PASSED"

# --- shell self-tests ---------------------------------------------------------------------
#
# These build and run the `shells/macos/Tests/*.swift` harnesses against the *generated*
# bindings, so they are the only thing that catches a Rust-side record gaining a field: a
# type-check of the app alone passes, because the app never constructs those records by hand —
# the test fixtures do. `FfiPlayerProblem` gaining `launchFailure` (#112) broke
# `SignInOutcomeTests` and nothing in any agent's matrix ran it.
#
# Run here, at the tail of the gate agents already run, so the failure surfaces with the change
# that caused it rather than in someone else's lane. scripts/check/swift-tests.sh runs every Swift
# self-test (macOS, apple-shared and tvOS) from one table.
echo "==> Swift self-tests"
bash "$REPO_ROOT/scripts/check/swift-tests.sh"

echo "==> Done."
