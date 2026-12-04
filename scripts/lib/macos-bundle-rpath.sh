# shellcheck shell=bash
# Sourced, not executed: the one place that maps a staged Mach-O binary's path inside a
# Photon.app bundle to the single LC_RPATH it must carry (#205).
#
# stage-gstreamer-macos.sh uses this to set the rpath when it stages a binary;
# test-package-macos-layout.sh independently re-derives the same expectation from this same
# function to verify the staged bundle actually got it. One function, not a case statement
# duplicated in both scripts, so the two cannot drift the way
# `scripts/release/test-package-macos-layout.sh`'s header comment already avoids for the plugin manifest.
#
# Defines: expected_rpath_for_bundle_path <APP_BUNDLE> <binary_path> -- echoes the one rpath
# that binary's category expects, given where inside the bundle it lives:
#   - Contents/MacOS/Photon (the main executable): @executable_path/../Frameworks
#   - anything else under Contents/MacOS (none today, but a future helper binary staged there
#     would land here): @loader_path/../Frameworks
#   - Contents/PlugIns/gstreamer/*: @loader_path/../../Frameworks (one directory deeper)
#   - Contents/Helpers/*: @loader_path/../Frameworks
#   - everything else (Contents/Frameworks/* dylibs, which sit right next to their peers):
#     @loader_path
set -euo pipefail

expected_rpath_for_bundle_path() {
    local app_bundle="$1"
    local binary="$2"
    case "$binary" in
        "$app_bundle/Contents/MacOS/Photon") echo '@executable_path/../Frameworks' ;;
        "$app_bundle/Contents/MacOS/"*) echo '@loader_path/../Frameworks' ;;
        "$app_bundle/Contents/PlugIns/gstreamer/"*) echo '@loader_path/../../Frameworks' ;;
        "$app_bundle/Contents/Helpers/"*) echo '@loader_path/../Frameworks' ;;
        *) echo '@loader_path' ;;
    esac
}
