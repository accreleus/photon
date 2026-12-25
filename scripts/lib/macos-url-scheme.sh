# shellcheck shell=bash
# scripts/lib/macos-url-scheme.sh — sourced: which Photon.app claims photon:// links (#205).

# url_scheme_for MODE INFO_PLIST: keep CFBundleURLTypes in a release bundle and take it out of any
# other. macOS gives a link to one of the apps that claim its scheme, so a development or e2e
# build that claimed it could take the links meant for the installed Photon.
url_scheme_for() {
    local mode="$1" info_plist="$2" buddy=/usr/libexec/PlistBuddy
    if [[ "$mode" != release ]]; then
        "$buddy" -c "Delete :CFBundleURLTypes" "$info_plist"
    fi
}
