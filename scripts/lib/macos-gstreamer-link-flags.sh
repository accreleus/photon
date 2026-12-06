# shellcheck shell=bash
# Sourced, not executed: computes the linker flags a macOS `swift build`/`swiftc` link of the
# Photon executable needs for the GStreamer/GLib stack `quasar-client-core`'s `gstreamer-macos`
# feature pulls in, plus the two Apple frameworks (VideoToolbox, CoreMedia) nothing in
# the (removed) SwiftPM manifest's own `linkerSettings` named because no Rust `-sys` crate's build
# script auto-links them for a *staticlib* the way it would for a `cargo build`-produced dylib.
#
# WHY THIS IS COMPUTED HERE, NOT HARDCODED IN A SwiftPM manifest. `pkg-config --libs` resolves to this
# machine's actual Homebrew Cellar paths (versioned, e.g. `/opt/homebrew/Cellar/gstreamer/1.28.6_1
# /lib`) — baking a specific version into the package manifest would break on the next `brew
# upgrade`. A SwiftPM manifest also cannot portably shell out to `pkg-config` at evaluation time
# (Foundation's `Process` is technically reachable from a root package's own manifest, but running
# an external process during package *resolution* is exactly the kind of manifest behavior SwiftPM
# increasingly sandboxes against, and there is no upside to relying on it working) — so the two
# only remaining caller (`scripts/release/package-macos.sh`, which still builds the removed Swift
# shell and awaits replacement) computes these flags itself, each time, from whatever GStreamer is
# actually installed on the machine running it.
#
# Sets: MACOS_GSTREAMER_LINK_ARGS (a bash array), for the caller to expand as
# "${MACOS_GSTREAMER_LINK_ARGS[@]}" alongside `swift build`/`swiftc`'s other arguments.
set -euo pipefail

if ! command -v pkg-config >/dev/null 2>&1; then
  echo "ERROR: pkg-config not found -- required to link the macOS gstreamer-macos build" >&2
  exit 1
fi

_GST_PKGS=(gstreamer-webrtc-1.0 gstreamer-video-1.0 gstreamer-rtp-1.0 gstreamer-app-1.0 gstreamer-sdp-1.0 gstreamer-base-1.0 gstreamer-1.0 gio-2.0)
_GST_LIBS="$(pkg-config --libs "${_GST_PKGS[@]}")"

MACOS_GSTREAMER_LINK_ARGS=()
for flag in $_GST_LIBS; do
  case "$flag" in
    # `-Xlinker` forwards exactly one argument per occurrence, so a combined `-Wl,-rpath,<path>`
    # (clang's passthrough spelling, which is what `pkg-config --libs` emits) has to be split into
    # the two separate linker arguments `-rpath <path>` it actually represents.
    -Wl,-rpath,*)
      MACOS_GSTREAMER_LINK_ARGS+=(-Xlinker -rpath -Xlinker "${flag#-Wl,-rpath,}")
      ;;
    -Wl,*)
      # No other -Wl, passthrough is expected from these packages; fail loudly rather than
      # silently drop a flag a future GStreamer/GLib upgrade starts emitting.
      echo "ERROR: unhandled pkg-config linker passthrough: $flag" >&2
      exit 1
      ;;
    *)
      MACOS_GSTREAMER_LINK_ARGS+=(-Xlinker "$flag")
      ;;
  esac
done

# VideoToolbox: `media_gstreamer::apple::hardware_decode_supported` calls
# `VTIsHardwareDecodeSupported` directly (no `-sys` crate, so nothing else links this).
# CoreMedia: VideoToolbox's own dependency; not auto-linked for a staticlib either.
MACOS_GSTREAMER_LINK_ARGS+=(-Xlinker -framework -Xlinker VideoToolbox)
MACOS_GSTREAMER_LINK_ARGS+=(-Xlinker -framework -Xlinker CoreMedia)
