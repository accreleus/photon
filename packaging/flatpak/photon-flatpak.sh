#!/usr/bin/env bash
# Build, install, run and bundle Photon's Flatpak (com.accreleus.Photon.yml beside this script).
#
#   photon-flatpak.sh build            build into a local repo (flatpak-builder, --user)
#   photon-flatpak.sh install          install (or reinstall) the build for this user
#   photon-flatpak.sh run [ARGS...]    preflight the sandbox's decoders, then run the app
#   photon-flatpak.sh bundle           write a single-file photon.flatpak
#   photon-flatpak.sh preflight        only the decoder check
#   photon-flatpak.sh notices          gather the licence notices the build ships (needs cargo-about)
#
# State, build tree, repo and bundle live outside the repository, under
# $PHOTON_FLATPAK_DIR (default ~/.cache/photon-flatpak). Needs, for this user:
#   flatpak install --user flathub org.flatpak.Builder org.freedesktop.Platform//26.08 \
#     org.freedesktop.Sdk//26.08 org.freedesktop.Sdk.Extension.rust-stable//26.08
set -euo pipefail

APP_ID=com.accreleus.Photon
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
MANIFEST="$HERE/$APP_ID.yml"
DIR=${PHOTON_FLATPAK_DIR:-$HOME/.cache/photon-flatpak}
REMOTE=photon-local

usage() {
  sed -n '2,14p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
  exit "${1:-0}"
}

build() {
  mkdir -p "$DIR"
  # CARGO_BUILD_JOBS=4 is set in the manifest; --jobs caps flatpak-builder's own parallelism.
  flatpak run --user org.flatpak.Builder --user --force-clean \
    --jobs=4 \
    --state-dir="$DIR/state" \
    --repo="$DIR/repo" \
    "$DIR/build" "$MANIFEST"
  echo "photon-flatpak: built into $DIR/repo"
}

install_app() {
  [[ -d "$DIR/repo" ]] || { echo "photon-flatpak: no build yet; run '$0 build'" >&2; exit 1; }
  flatpak --user remote-add --if-not-exists --no-gpg-verify "$REMOTE" "$DIR/repo"
  flatpak --user install -y --reinstall "$REMOTE" "$APP_ID"
  flatpak --user info "$APP_ID" | sed -n '/Installed/p'
}

# What the sandbox can decode with: the hardware decoders core may choose, and the transport.
preflight() {
  flatpak run --user --command=sh "$APP_ID" -c '
    missing=0
    for element in webrtcbin nicesrc dtlssrtpdec sctpdec opusdec pulsesink; do
      gst-inspect-1.0 --exists "$element" || { echo "MISSING: $element"; missing=1; }
    done
    va=$(gst-inspect-1.0 va 2>/dev/null | sed -n "s/^ *\(va[A-Za-z0-9]*\(h264\|h265\|av1\)dec\):.*/\1/p")
    nv=$(gst-inspect-1.0 nvcodec 2>/dev/null | sed -n "s/^ *\(nv\(h264\|h265\|av1\)dec\):.*/\1/p")
    for element in $va; do
      echo "VA decoder:     $element ($(gst-inspect-1.0 "$element" | sed -n "s/.*Default: \"\(\/dev\/dri\/[^\"]*\)\".*/\1/p" | head -1))"
    done
    for element in $nv; do
      echo "NVIDIA decoder: $element (not used by the Wayland video surface: nvcodec cannot export dmabufs)"
    done
    if gst-inspect-1.0 --exists vah264dec; then
      echo "OK: hardware H.264 decode for the Wayland video surface: vah264dec"
    else
      echo "NO VA-API H.264 DECODER: sessions will fail. Install the runtime extension for this GPU"
      echo "  (org.freedesktop.Platform.VAAPI.Intel//26.08 for Intel; Mesa in GL.default for AMD)."
      missing=1
    fi
    exit $missing
  '
}

run_app() {
  if ! preflight; then
    echo "photon-flatpak: the preflight found something missing (above); running anyway" >&2
  fi
  exec flatpak run --user "$APP_ID" "$@"
}

bundle() {
  [[ -d "$DIR/repo" ]] || { echo "photon-flatpak: no build yet; run '$0 build'" >&2; exit 1; }
  mkdir -p "$DIR/bundle"
  flatpak build-bundle --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
    "$DIR/repo" "$DIR/bundle/photon.flatpak" "$APP_ID"
  ls -l "$DIR/bundle/photon.flatpak"
}

# The notices the Flatpak must carry beside the binary: the Rust crates' (cargo-about, which needs
# the network and the host's cargo, so it runs here rather than inside the build), the bundled fonts'
# OFL texts, and those of the system files in a program for Linux: start files and the kernel's headers.
# The manifest installs whatever is in packaging/flatpak/generated/.
notices() {
  local out="$HERE/generated"
  local root
  root=$(cd "$HERE/../.." && pwd)
  rm -rf "$out"
  mkdir -p "$out"
  bash "$root/scripts/release/third-party-notices.sh" "$out/THIRD-PARTY-NOTICES.txt"
  cp "$HERE/LINUX-SYSTEM-NOTICES.txt" "$out/"
  cp "$root"/docs/licenses/fonts.md "$root"/docs/licenses/*-OFL.txt "$out/"
  ls "$out"
}

case "${1:-}" in
  build) build ;;
  notices) notices ;;
  install) install_app ;;
  run) shift; run_app "$@" ;;
  bundle) bundle ;;
  preflight) preflight ;;
  -h | --help | help) usage ;;
  *) usage 2 ;;
esac
