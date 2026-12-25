#!/usr/bin/env bash
# Pinned official upstream artifact; no system-wide install or host package modifications.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
DEST="$ROOT/build/tvos-deps"
mkdir -p "$DEST"
cd "$DEST"
ARCHIVE=gstreamer-1.28.10-xcframework.tar.xz
curl -fL --retry 2 -C - "https://gstreamer.freedesktop.org/data/pkg/ios/1.28.10/$ARCHIVE" -o "$ARCHIVE"
printf '%s  %s\n' 2b6a37d8923712a549e029ed376438fc5bfd5a4ff929d365cc68c00ebdb59a36 "$ARCHIVE" | shasum -a 256 -c -
rm -rf GStreamer.xcframework # an earlier pin's, which tar would only write over
tar -xf "$ARCHIVE"
