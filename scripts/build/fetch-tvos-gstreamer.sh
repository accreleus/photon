#!/usr/bin/env bash
# Pinned official upstream artifact; no system-wide install or host package modifications.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
DEST="$ROOT/build/tvos-deps"
mkdir -p "$DEST"
cd "$DEST"
ARCHIVE=gstreamer-1.28.6-xcframework.tar.xz
curl -fL --retry 2 -C - "https://gstreamer.freedesktop.org/data/pkg/ios/1.28.6/$ARCHIVE" -o "$ARCHIVE"
printf '%s  %s\n' 48437f2a8f17bc1de40097eec9aedc0d307a30c15d9e996bf75bc07562bd79a5 "$ARCHIVE" | shasum -a 256 -c -
tar -xf "$ARCHIVE"
