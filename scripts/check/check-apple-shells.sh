#!/usr/bin/env bash
# The one command to run after touching anything the Apple shells depend on.
#
# WHY IT EXISTS. Photon's Apple side is three artefacts that can each go stale independently, and
# until now each had its own check that an agent had to know to run:
#
#   * the macOS shell's Swift          — scripts/check/typecheck-macos-shell.sh
#   * the tvOS shell's Swift (no link) — scripts/check/typecheck-tvos-shell.sh
#   * the shared QuasarCore bindings   — scripts/build/build-ios-core.sh --check
#   * the iOS app                      — scripts/build/build-ios-shell.sh
#
# #110 is why they are now one command. It changed the `FfiPlayer` constructor, updated the macOS
# `PlayerRuntime`, and missed the second copy of that file in `shells/apple-shared` — so main
# stopped compiling for iOS while every check anyone actually ran stayed green. Neither drift gate
# could have caught it: those compare *generated* files, and `PlayerRuntime.swift` is written by
# hand. Only building the iOS app catches it, so building the iOS app is now part of the routine.
#
# refactor/apple-shared-dedup collapsed what used to be a fourth artefact (a second, macOS-only
# copy of the bindings under `shells/macos/Generated/`, gated by `gen-bindings.sh --media --check`)
# into the one above: macOS now links `shells/apple-shared`'s `QuasarCore` directly, the same
# Swift bindings the iOS build already used. That is also why the macOS shell build below now
# needs `shells/apple-shared/Artifacts/QuasarCoreFFI.xcframework` to exist before it can even
# resolve `shells/macos/Package.swift`'s dependency graph, not just to link — see
# `scripts/check/typecheck-macos-shell.sh`'s own guard, which builds it on demand if missing so this
# script's own step ordering does not have to be load-bearing for that.
#
# Ordering is deliberate. The macOS gates come first because they are the fast ones and the ones
# most changes break; the iOS build comes last because it is the slowest.
#
# Usage: scripts/check/check-apple-shells.sh [--skip-ios | --ios-only] [--simulator-only]
#   (no flags)        everything — this is what to run locally before pushing
#   --skip-ios        macOS typecheck + the bindings drift check only (needs Rust + GStreamer to
#                      build the xcframework the macOS typecheck now depends on; no Xcode needed)
#   --ios-only        the XCFramework + the app build only (no GStreamer needed)
#   --simulator-only  build the iOS app for the simulator SDK only, not the device SDK
#
# The restricting flags exist because CI has to split along the same line, and cannot run this
# whole script in one place: the macOS gates need GStreamer from a locked Homebrew commit
# (`macos-14`), and the iOS build needs an Xcode new enough for this project format
# (objectVersion 77 — `macos-14` ships Xcode 15.4, which cannot open it). So ci.yml keeps the
# macOS gates as individual steps on the GStreamer job, where a failure names itself in the run
# summary, and calls `--ios-only --simulator-only` from a separate job on a newer image. Locally,
# where one machine has everything, run this with no flags.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/log.sh
source "$REPO_ROOT/scripts/lib/log.sh"
photon_log "$@"
cd "$REPO_ROOT"

RUN_IOS="yes"
RUN_MACOS="yes"
IOS_SDKS="both"
for arg in "$@"; do
  case "$arg" in
    --skip-ios) RUN_IOS="no" ;;
    --ios-only) RUN_MACOS="no" ;;
    --simulator-only) IOS_SDKS="simulator" ;;
    *)
      echo "ERROR: unrecognized option '$arg'" >&2
      exit 2
      ;;
  esac
done
if [[ "$RUN_IOS" == "no" && "$RUN_MACOS" == "no" ]]; then
  echo "ERROR: --skip-ios and --ios-only together would check nothing" >&2
  exit 2
fi

FAILED=()

# Run one named step, remembering a failure instead of aborting.
#
# Every step runs even when an earlier one failed, on purpose: these check independent artefacts,
# and an agent that has broken two of them should learn that from one run rather than from two.
step() {
  local name="$1"
  shift
  echo ""
  echo "======================================================================"
  echo "==> $name"
  echo "======================================================================"
  if "$@"; then
    echo "--- PASS: $name"
  else
    echo "--- FAIL: $name" >&2
    FAILED+=("$name")
  fi
}

if [[ "$RUN_MACOS" == "yes" ]]; then
  # scripts/check/typecheck-macos-shell.sh now does a real `swift build` (refactor/apple-shared-dedup:
  # shells/macos/Package.swift links shells/apple-shared's QuasarCore + QuasarPlayerKit, both of
  # which resolve and link automatically, so a full build is possible and strictly more thorough
  # than the `swiftc -typecheck` this step used to run), plus every Swift self-test
  # (scripts/check/swift-tests.sh).
  step "macOS shell build" scripts/check/typecheck-macos-shell.sh

  # There is one UniFFI bindings drift gate now, not two: shells/macos no longer carries its own
  # copy of the generated bindings (Generated/, Sources/QuasarCore) to drift-check against a
  # separate regeneration -- shells/apple-shared's Sources/QuasarCore is the single source both
  # shells link, and this is its gate.
  step "QuasarCore UniFFI bindings no-drift" scripts/build/build-ios-core.sh --check

  # The tvOS app can't be built here (tvOS GStreamer fetch, no tvOS xcframework slice); this
  # typechecks its sources against tvOS-simulator builds of QuasarCore and QuasarPlayerKit.
  step "tvOS shell typecheck (no link)" scripts/check/typecheck-tvos-shell.sh

  # The Swift self-tests (macOS, apple-shared and tvOS, scripts/check/swift-tests.sh) run inside
  # the "macOS shell build" step above.

  step "Accessibility: no bare interactive controls (floor, not a full audit)" python3 scripts/check/check-accessibility-labels.py

  # PhotonTokens.swift is generated from the pinned Quasar tokens.css, and the macOS views may not
  # grow new colour or font-size literals (scripts/design/README.md). Needs only python3.
  step "Design tokens: generated files current, no new literals" scripts/check/check-design-tokens.sh
fi

if [[ "$RUN_IOS" == "yes" ]]; then
  # The xcframework the app links is a build product and is not in git, so build it here rather
  # than assuming a previous run left one behind.
  step "iOS core XCFramework" scripts/build/build-ios-core.sh
  step "iOS app build ($IOS_SDKS)" scripts/build/build-ios-shell.sh "$IOS_SDKS"
else
  echo ""
  echo "==> --skip-ios: the iOS app was NOT built. The drift checks above cannot catch a"
  echo "    hand-written shared file that stopped compiling — that is what the iOS build is for."
fi

echo ""
echo "======================================================================"
if [[ ${#FAILED[@]} -gt 0 ]]; then
  echo "FAILED (${#FAILED[@]}):" >&2
  for name in "${FAILED[@]}"; do
    echo "  - $name" >&2
  done
  exit 1
fi
echo "All Apple shell checks passed."
