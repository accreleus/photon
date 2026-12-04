#!/usr/bin/env bash
# Run the Swift self-tests.
#
# Each test is an `@main` executable compiled with `swiftc` from a handful of shell sources plus its
# test file, rather than an XCTest target. The table below replaces the one-wrapper-script-per-test
# layout (scripts/test-*.sh) this repo used to have: adding a test means adding one line here.
#
# Usage: scripts/check/swift-tests.sh [--list] [NAME...]
#   (no NAME)  run every test and print a summary; exits non-zero if any failed
#   NAME...    run only the named tests (names as printed by --list)
#   --list     print the test names and kinds, run nothing
#
# Kinds:
#   plain    the listed sources and test file, nothing else
#   core     also the QuasarCore UniFFI bindings, linked against the macos-arm64 slice of
#            shells/apple-shared/Artifacts/QuasarCoreFFI.xcframework (build that first with
#            scripts/build/build-apple-core.sh or scripts/build/build-ios-core.sh)
#   plain-dev  as plain, compiled with -D PHOTON_DEV_TOOLS (the dev-build code paths)
#   gamepad  also the QuasarGamepadMapping module (shells/macos/Sources/QuasarGamepadMapping)
#   script   a test that needs its own setup (code signing, generated certificates); runs the
#            listed script
#
# Needs macOS with Xcode or the Command Line Tools. Env vars a test reads (for example
# PHOTON_MANUAL_ADVISORY_REPRO for tvos-launch-settings) pass straight through.
set -euo pipefail
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/log.sh
source "$REPO_ROOT/scripts/lib/log.sh"
photon_log "$@"
cd "$REPO_ROOT"

# name | kind | sources (repo-relative; the test file last)
TESTS="$(cat <<'TABLE'
apple-shared-accessibility-announcer|core|shells/apple-shared/Sources/QuasarPlayerKit/Models/ProblemPresentation.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/AccessibilityAnnouncer.swift shells/apple-shared/Tests/QuasarPlayerKitTests/AccessibilityAnnouncerTests.swift
apple-shared-artwork-url-resolver|core|shells/apple-shared/Sources/QuasarPlayerKit/Models/ArtworkURLResolver.swift shells/apple-shared/Tests/QuasarPlayerKitTests/ArtworkURLResolverTests.swift
apple-shared-diagnostics|core|shells/apple-shared/Sources/QuasarPlayerKit/Models/DiagnosticsPresentation.swift shells/apple-shared/Tests/QuasarPlayerKitTests/DiagnosticsPresentationTests.swift
apple-shared-launch-cancel-plan|plain|shells/apple-shared/Sources/QuasarPlayerKit/Models/LaunchCancelPlan.swift shells/apple-shared/Tests/QuasarPlayerKitTests/LaunchCancelPlanTests.swift
apple-shared-increase-contrast|plain|shells/apple-shared/Sources/QuasarPlayerKit/Theme/QuasarTheme.swift shells/apple-shared/Sources/QuasarPlayerKit/Theme/IncreaseContrast.swift shells/apple-shared/Tests/QuasarPlayerKitTests/IncreaseContrastTests.swift
apple-shared-player-runtime-trust|core|shells/apple-shared/Sources/QuasarPlayerKit/Models/ControlTransport.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/TransportSecurity.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/ServerTrustEvaluator.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/Keychain.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/PlayerTransport.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/ArtworkURLResolver.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/PlayerRuntime.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/CertificateOffer.swift shells/apple-shared/Tests/QuasarPlayerKitTests/PlayerRuntimeTrustTests.swift
apple-shared-problem-presentation|core|shells/apple-shared/Sources/QuasarPlayerKit/Models/ProblemPresentation.swift shells/apple-shared/Tests/QuasarPlayerKitTests/ProblemPresentationTests.swift
apple-shared-resumable-session|core|shells/apple-shared/Sources/QuasarPlayerKit/Models/LibraryApp.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/ResumableSessionPresentation.swift shells/apple-shared/Tests/QuasarPlayerKitTests/ResumableSessionPresentationTests.swift
apple-shared-session-ended-notice|core|shells/apple-shared/Sources/QuasarPlayerKit/Models/ProblemPresentation.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/SessionEndedNotice.swift shells/apple-shared/Tests/QuasarPlayerKitTests/SessionEndedNoticeTests.swift
apple-shared-signin-outcome|core|shells/apple-shared/Sources/QuasarPlayerKit/Models/ControlTransport.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/TransportSecurity.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/SignInOutcome.swift shells/apple-shared/Tests/QuasarPlayerKitTests/SignInOutcomeTests.swift
apple-shared-server-store-removal|plain|shells/apple-shared/Sources/QuasarPlayerKit/Models/ServerTrustEvaluator.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/Keychain.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/ServerStore.swift shells/apple-shared/Tests/QuasarPlayerKitTests/ServerStoreRemovalTests.swift
macos-controller-identity|gamepad|shells/macos/Tests/GamepadSlotAssignerTests.swift
macos-detail-spec-formatting|plain|shells/macos/Sources/QuasarClient/Views/Library/DetailSpecFormatting.swift shells/macos/Tests/DetailSpecFormattingTests.swift
macos-gamepad-focus|plain|shells/macos/Sources/QuasarClient/Media/GamepadRovingFocus.swift shells/macos/Tests/GamepadRovingFocusTests.swift
macos-hud-auto-hide|plain|shells/macos/Sources/QuasarClient/Views/Hud/HudAutoHide.swift shells/macos/Tests/HudAutoHideTests.swift
macos-hud-bar-visibility|plain|shells/macos/Sources/QuasarClient/Views/Hud/HudDockLayout.swift shells/macos/Sources/QuasarClient/Views/Hud/HudBarVisibility.swift shells/macos/Tests/HudBarVisibilityTests.swift
macos-hud-dock-layout|plain|shells/macos/Sources/QuasarClient/Views/Hud/HudDockLayout.swift shells/macos/Tests/HudDockLayoutTests.swift
macos-loader-hud-inset|plain|shells/macos/Sources/QuasarClient/Views/Hud/HudDockLayout.swift shells/macos/Sources/QuasarClient/Models/LoaderHudInset.swift shells/macos/Tests/LoaderHudInsetTests.swift
macos-hud-power-action|core|shells/macos/Sources/QuasarClient/Models/LaunchLadderStage.swift shells/macos/Sources/QuasarClient/Models/SessionRungPresentation.swift shells/macos/Sources/QuasarClient/Models/HudPowerAction.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/LaunchCancelPlan.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/ProblemPresentation.swift shells/macos/Sources/QuasarClient/Models/AdmissionFailure.swift shells/macos/Tests/HudPowerActionTests.swift
macos-hud-metrics|plain|shells/macos/Sources/QuasarClient/Views/Hud/HudMetrics.swift shells/macos/Tests/HudMetricsTests.swift
macos-input-forwarding|plain|shells/macos/Sources/QuasarClient/Media/InputForwardingPolicy.swift shells/macos/Tests/InputForwardingPolicyTests.swift
apple-shared-certificate-review-safety|core|shells/apple-shared/Sources/QuasarPlayerKit/Models/ControlTransport.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/TransportSecurity.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/ServerTrustEvaluator.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/Keychain.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/CertificateOffer.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/ServerAddressChange.swift shells/apple-shared/Tests/QuasarPlayerKitTests/CertificateReviewSafetyTests.swift
apple-shared-keychain-namespace|plain|shells/apple-shared/Sources/QuasarPlayerKit/Models/ServerTrustEvaluator.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/Keychain.swift shells/apple-shared/Tests/QuasarPlayerKitTests/KeychainNamespaceTests.swift
apple-shared-keychain-namespace-dev|plain-dev|shells/apple-shared/Sources/QuasarPlayerKit/Models/ServerTrustEvaluator.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/Keychain.swift shells/apple-shared/Tests/QuasarPlayerKitTests/KeychainNamespaceTests.swift
apple-shared-device-key-store|plain|shells/apple-shared/Sources/QuasarPlayerKit/Models/ServerTrustEvaluator.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/Keychain.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/DeviceKeyStore.swift shells/apple-shared/Tests/QuasarPlayerKitTests/DeviceKeyStoreTests.swift
macos-keychain-interaction|script|scripts/check/test-macos-keychain-interaction.sh
macos-keychain-resilience|plain|shells/apple-shared/Sources/QuasarPlayerKit/Models/ServerTrustEvaluator.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/Keychain.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/ServerStore.swift shells/macos/Tests/KeychainResilienceTests.swift
macos-keychain-signout|plain|shells/apple-shared/Sources/QuasarPlayerKit/Models/ServerTrustEvaluator.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/Keychain.swift shells/macos/Tests/KeychainSignOutTests.swift
macos-last-profile-store|plain|shells/apple-shared/Sources/QuasarPlayerKit/Models/LastProfileStore.swift shells/macos/Tests/LastProfileStoreTests.swift
macos-library-sectioning|core|shells/apple-shared/Sources/QuasarPlayerKit/Models/LibraryApp.swift shells/macos/Sources/QuasarClient/Models/LibrarySectioning.swift shells/macos/Tests/LibrarySectioningTests.swift
macos-loader-phase|plain|shells/macos/Sources/QuasarClient/Models/LaunchLadderStage.swift shells/macos/Sources/QuasarClient/Models/LoaderPhase.swift shells/macos/Sources/QuasarClient/Models/AccretionKeyframes.swift shells/macos/Tests/LoaderPhaseTests.swift
macos-main-window-policy|plain|shells/macos/Sources/QuasarClient/Models/MainWindowPolicy.swift shells/macos/Tests/MainWindowPolicyTests.swift
macos-manual-launch|core|shells/apple-shared/Sources/QuasarPlayerKit/Models/ManualLaunchPolicy.swift shells/macos/Tests/ManualLaunchPolicyTests.swift
macos-mouse-button-mapping|plain|shells/macos/Sources/QuasarClient/Media/MouseButtonMapping.swift shells/macos/Tests/MouseButtonMappingTests.swift
macos-session-rungs|core|shells/macos/Sources/QuasarClient/Models/LaunchLadderStage.swift shells/macos/Sources/QuasarClient/Models/SessionRungPresentation.swift shells/apple-shared/Sources/QuasarPlayerKit/Models/ProblemPresentation.swift shells/macos/Sources/QuasarClient/Models/AdmissionFailure.swift shells/macos/Tests/SessionRungPresentationTests.swift
macos-shelf-chord|gamepad|shells/macos/Sources/QuasarClient/Media/GamepadShelfChord.swift shells/macos/Tests/GamepadShelfChordTests.swift
macos-sidebar-visibility-policy|plain|shells/macos/Sources/QuasarClient/Models/SidebarVisibilityPolicy.swift shells/macos/Tests/SidebarVisibilityPolicyTests.swift
macos-signal-quality|plain|shells/macos/Sources/QuasarClient/Views/Hud/SignalQuality.swift shells/macos/Tests/SignalQualityTests.swift
macos-stale-session-cleanup|core|shells/apple-shared/Sources/QuasarPlayerKit/Models/StaleSessionCleanup.swift shells/macos/Tests/StaleSessionCleanupTests.swift
macos-stream-window-sizing|plain|shells/macos/Sources/QuasarClient/Media/StreamWindowSizing.swift shells/macos/Tests/StreamWindowSizingTests.swift
macos-tier-list-layout|plain|shells/macos/Sources/QuasarClient/Views/TierListLayout.swift shells/macos/Tests/TierListLayoutTests.swift
macos-transport-security|script|scripts/check/test-macos-transport-security.sh
macos-window-close-decision|core|shells/macos/Sources/QuasarClient/Models/WindowCloseDecision.swift shells/macos/Tests/WindowCloseDecisionTests.swift
tvos-controller-callbacks|core|shells/tvos/Photon/TVControllerRouter.swift shells/tvos/Photon/TVGamepadRouting.swift shells/macos/Sources/QuasarGamepadMapping/GamepadMapper.swift shells/tvos/Tests/TVControllerRouterTests.swift
tvos-controller-routing|plain|shells/macos/Sources/QuasarGamepadMapping/GamepadMapper.swift shells/tvos/Photon/TVGamepadRouting.swift shells/tvos/Tests/TVGamepadRoutingTests.swift
tvos-launch-settings|core|shells/tvos/Photon/TVLaunchPolicy.swift shells/tvos/Photon/TVLastProfileStore.swift shells/tvos/Tests/TVLaunchPolicyTests.swift
tvos-probe|plain|shells/tvos/Photon/TVProbePolicy.swift shells/tvos/Tests/TVProbePolicyTests.swift
TABLE
)"

if [[ "${1:-}" == "--list" ]]; then
  while IFS='|' read -r name kind _; do printf '%-40s %s\n' "$name" "$kind"; done <<<"$TESTS"
  exit 0
fi

if [[ -z "${DEVELOPER_DIR:-}" && -d /Applications/Xcode.app/Contents/Developer ]]; then
  export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
fi

# Which tests to run: all, or the named ones (each must exist).
SELECTED=()
if [[ $# -eq 0 ]]; then
  while IFS='|' read -r name _; do SELECTED+=("$name"); done <<<"$TESTS"
else
  for wanted in "$@"; do
    if ! grep -q "^${wanted}|" <<<"$TESTS"; then
      echo "ERROR: no Swift test named '$wanted' (see: scripts/check/swift-tests.sh --list)" >&2
      exit 2
    fi
    SELECTED+=("$wanted")
  done
fi

BUILD="$REPO_ROOT/build/swift-tests"
rm -rf "$BUILD"
mkdir -p "$BUILD"

# Built at most once per run, and only when a selected test needs them.
CORE_READY=0
GAMEPAD_READY=0
FFI="$REPO_ROOT/shells/apple-shared/Artifacts/QuasarCoreFFI.xcframework/macos-arm64"
CORE_LINK=()

build_core() {
  [[ "$CORE_READY" == 1 ]] && return 0
  if [[ ! -f "$FFI/libquasar_client_core.a" ]]; then
    echo "ERROR: $FFI/libquasar_client_core.a not found." >&2
    echo "       Build the Apple core first: scripts/build/build-apple-core.sh" >&2
    return 1
  fi
  # shellcheck source=scripts/lib/macos-gstreamer-link-flags.sh
  source "$REPO_ROOT/scripts/lib/macos-gstreamer-link-flags.sh"
  mkdir -p "$BUILD/core"
  echo "==> QuasarCore module (tracked bindings + xcframework headers)"
  xcrun swiftc -emit-module -emit-object -parse-as-library -module-name QuasarCore \
    -I "$FFI/Headers" "$REPO_ROOT"/shells/apple-shared/Sources/QuasarCore/*.swift \
    -emit-module-path "$BUILD/core/QuasarCore.swiftmodule" -o "$BUILD/core/QuasarCore.o"
  CORE_LINK=(-I "$BUILD/core" -I "$FFI/Headers" "$BUILD/core/QuasarCore.o" "$FFI/libquasar_client_core.a"
    -framework GameController -framework QuartzCore -framework Metal "${MACOS_GSTREAMER_LINK_ARGS[@]}")
  CORE_READY=1
}

build_gamepad() {
  [[ "$GAMEPAD_READY" == 1 ]] && return 0
  mkdir -p "$BUILD/gamepad"
  echo "==> QuasarGamepadMapping module"
  xcrun swiftc -emit-module -emit-library -parse-as-library -module-name QuasarGamepadMapping \
    -emit-module-path "$BUILD/gamepad/QuasarGamepadMapping.swiftmodule" \
    -o "$BUILD/gamepad/libQuasarGamepadMapping.dylib" \
    "$REPO_ROOT"/shells/macos/Sources/QuasarGamepadMapping/*.swift
  GAMEPAD_READY=1
}

# Build and run one test; returns non-zero on a build or test failure.
run_test() {
  local name="$1" kind="$2" sources="$3"
  local out="$BUILD/$name" files=() src
  for src in $sources; do files+=("$REPO_ROOT/$src"); done
  case "$kind" in
    script)
      bash "${files[0]}"
      ;;
    plain)
      xcrun swiftc -parse-as-library "${files[@]}" -o "$out" && "$out"
      ;;
    plain-dev)
      xcrun swiftc -parse-as-library -D PHOTON_DEV_TOOLS "${files[@]}" -o "$out" && "$out"
      ;;
    core)
      build_core && xcrun swiftc -parse-as-library "${files[@]}" "${CORE_LINK[@]}" -o "$out" && "$out"
      ;;
    gamepad)
      build_gamepad && xcrun swiftc -parse-as-library -I "$BUILD/gamepad" -L "$BUILD/gamepad" \
        -lQuasarGamepadMapping -Xlinker -rpath -Xlinker "$BUILD/gamepad" \
        "${files[@]}" -o "$out" && "$out"
      ;;
    *)
      echo "ERROR: unknown kind '$kind' for $name" >&2
      return 1
      ;;
  esac
}

passed=0
failed=0
failed_names=""
for name in "${SELECTED[@]}"; do
  line="$(grep "^${name}|" <<<"$TESTS")"
  IFS='|' read -r _ kind sources <<<"$line"
  echo "--> $name ($kind)"
  if run_test "$name" "$kind" "$sources"; then
    passed=$((passed + 1))
  else
    failed=$((failed + 1))
    failed_names="$failed_names $name"
    echo "FAILED: $name" >&2
  fi
done

echo
echo "==> Swift self-tests: $passed passed, $failed failed"
if [[ "$failed" -gt 0 ]]; then
  echo "    failed:$failed_names" >&2
  exit 1
fi
