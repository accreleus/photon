#!/usr/bin/env bash
# Build, install, run and bundle Photon's Flatpak (com.accreleus.Photon.yml beside this script).
#
#   photon-flatpak.sh build            build into a local repo (flatpak-builder, --user)
#   photon-flatpak.sh install          install (or reinstall) the build for this user
#   photon-flatpak.sh run [ARGS...]    preflight the sandbox's decoders, then run the app
#   photon-flatpak.sh bundle           write a single-file photon.flatpak
#   photon-flatpak.sh preflight        only the decoder check
#   photon-flatpak.sh runtime          prove the sandbox loads only the bundled GStreamer and libnice
#   photon-flatpak.sh size             the build's installed size, with and without the bundled media
#   photon-flatpak.sh notices          gather the licence notices the build ships (needs cargo-about)
#   photon-flatpak.sh rust             which Rust compiles the build (its `rustc -vV`)
#   photon-flatpak.sh sources DIR      download the bundled media's source, checked against its pins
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
  sed -n '2,18p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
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
  # shellcheck disable=SC2016 # expanded in the sandbox
  flatpak run --user --command=sh "$APP_ID" -c '
    missing=0
    echo "GStreamer:      $(gst-inspect-1.0 --version | sed -n "s/^GStreamer //p")"
    for element in webrtcbin nicesrc dtlssrtpdec sctpdec opusdec pulsesink; do
      gst-inspect-1.0 --exists "$element" || { echo "MISSING: $element"; missing=1; }
    done
    va=$(gst-inspect-1.0 va 2>/dev/null | sed -n "s/^ *\(va[A-Za-z0-9]*\(h264\|h265\|av1\)dec\):.*/\1/p")
    for element in $va; do
      echo "VA decoder:     $element ($(gst-inspect-1.0 "$element" | sed -n "s/.*Default: \"\(\/dev\/dri\/[^\"]*\)\".*/\1/p" | head -1))"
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

# The bundled GStreamer is the only one in play: the app and every plugin resolve GStreamer and libnice
# to /app, every element's plugin is under /app, and the runtime's plugin directory is really there to
# be ignored (else this proves nothing). Needs an installed build, no display and no GPU.
runtime() {
  local table="$HERE/../../docs/licenses/gstreamer-linux-runtime.tsv" want want_nice
  want=$(awk -F '\t' '$1 == "gstreamer" { print $2 }' "$table")
  want_nice=$(awk -F '\t' '$1 == "libnice" { print $2 }' "$table")
  # shellcheck disable=SC2016 # expanded in the sandbox
  flatpak run --user --env=WANT="$want" --env=WANT_NICE="$want_nice" --command=sh "$APP_ID" -c '
    bad=0
    have=$(gst-inspect-1.0 --version | sed -n "s/^GStreamer //p")
    echo "GStreamer: $have"
    [ "$have" = "$WANT" ] || { echo "ERROR: GStreamer is $have, the package bundles $WANT"; bad=1; }
    env | grep "^GST_" | sort
    [ -x "$GST_PLUGIN_SCANNER_1_0" ] || { echo "ERROR: no plugin scanner at $GST_PLUGIN_SCANNER_1_0"; bad=1; }
    for file in /app/lib/gstreamer-1.0/*.so; do
      echo "plugin: ${file##*/} $(gst-inspect-1.0 "$file" | sed -n "s/^  *Version  *//p" | head -1)"
    done

    loader=$(ls /lib64/ld-linux-x86-64.so.2 /lib/ld-linux-aarch64.so.1 2>/dev/null | head -1)
    for file in /app/bin/photon /app/lib/gstreamer-1.0/*.so; do
      deps=$("$loader" --list "$file") || { echo "ERROR: $file does not load"; bad=1; continue; }
      if echo "$deps" | grep "not found"; then echo "ERROR: $file misses a library"; bad=1; fi
      outside=$(echo "$deps" | grep -E "lib(gst[a-z]*|gstreamer|nice)[-.]" | grep -v " /app/lib/" || true)
      [ -z "$outside" ] || { echo "ERROR: $file takes from outside /app: $outside"; bad=1; }
    done

    # Named and printed, because libnice is half of the point: the file the nice plugin and GStreamer'"'"'s
    # WebRTC library take it from, and the plugin'"'"'s own version.
    for file in /app/lib/gstreamer-1.0/libgstnice.so /app/lib/libgstwebrtcnice-1.0.so.0; do
      nice=$("$loader" --list "$file" | sed -n "s/^.*libnice\.so[^ ]* => \([^ ]*\) .*/\1/p")
      echo "libnice for ${file##*/}: ${nice:-none} -> $(readlink -f "${nice:-/nonexistent}")"
      case "$nice" in
        /app/lib/*) ;;
        *) echo "ERROR: ${file##*/} does not take libnice from /app"; bad=1 ;;
      esac
    done
    have=$(gst-inspect-1.0 nice | sed -n "s/^  *Version  *//p" | head -1)
    echo "nice plugin: $have"
    [ "$have" = "$WANT_NICE" ] || { echo "ERROR: the nice plugin is $have, the package bundles $WANT_NICE"; bad=1; }

    elements=$(gst-inspect-1.0 | sed -n "s/^[^ :]*:  *\([A-Za-z0-9_-]*\): .*/\1/p" | sort -u)
    [ -n "$elements" ] || { echo "ERROR: no GStreamer elements"; bad=1; }
    for element in $elements; do
      file=$(gst-inspect-1.0 "$element" 2>/dev/null | sed -n "s/^  *Filename  *//p" | head -1)
      case "$file" in
        /app/*|"(null)"|"") ;;
        *) echo "ERROR: $element is from $file"; bad=1 ;;
      esac
    done
    for element in webrtcbin nicesrc dtlssrtpdec srtpdec sctpdec rtpbin rtpulpfecdec rtph264depay h264parse \
      rtph265depay h265parse rtpav1depay av1parse rtpopusdepay opusdec opusenc audioconvert audioresample \
      pulsesink pulsesrc videotestsrc videoconvert svtav1enc appsink; do
      gst-inspect-1.0 --exists "$element" || { echo "ERROR: missing element $element"; bad=1; }
    done
    others=$(find /usr/lib /usr/lib64 -name "libgstcoreelements.so" 2>/dev/null | head -1)
    if [ -z "$others" ]; then
      echo "ERROR: found no plugin directory of the runtime, so this does not show that it is ignored"
      bad=1
    fi
    [ $bad = 1 ] || echo "elements: $(echo "$elements" | wc -l), all from /app; ignored: the runtime'"'"'s in ${others%/*}"
    exit $bad
  '
}

# Installed bytes, and how many of them are the bundled GStreamer and libnice. Without them the package
# is what it was when it used the runtime's. Debug symbols are a separate, optional extension.
size() {
  local files="$DIR/build/files" all media
  [[ -d "$files" ]] || { echo "photon-flatpak: no build yet; run '$0 build'" >&2; exit 1; }
  bytes() { find "$@" -path "$files/lib/debug" -prune -o -type f -printf '%s\n' | awk '{ n += $1 } END { print n + 0 }'; }
  all=$(bytes "$files")
  media=$(bytes "$files"/lib/libgst* "$files"/lib/libnice* "$files/lib/gstreamer-1.0" \
    "$files/libexec/gstreamer-1.0" "$files/bin/gst-inspect-1.0" \
    "$files/share/licenses/$APP_ID/gstreamer")
  awk -v all="$all" -v media="$media" 'BEGIN {
    printf "installed size:       %.1f MB\n", all / 1e6
    printf "bundled media:        %.1f MB\n", media / 1e6
    printf "without bundled media %.1f MB\n", (all - media) / 1e6 }'
  if [[ -f "$DIR/bundle/photon.flatpak" ]]; then
    awk -v n="$(stat -c %s "$DIR/bundle/photon.flatpak")" 'BEGIN { printf "download (bundle):    %.1f MB\n", n / 1e6 }'
  fi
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

# The compiler that the manifest's modules find on their PATH: the SDK's rust-stable extension, which moves
# with Flathub and is not the toolchain that the other builds pin. Its standard library is in the build.
rust() {
  local branch
  branch=$(sed -n 's/^runtime-version: "\(.*\)"$/\1/p' "$MANIFEST")
  [[ -n "$branch" ]] || { echo "photon-flatpak: no runtime-version in $MANIFEST" >&2; exit 1; }
  flatpak run --user --command=/usr/lib/sdk/rust-stable/bin/rustc "org.freedesktop.Sdk//$branch" -vV
}

# The start files in LINUX-SYSTEM-NOTICES.txt come from the SDK's GCC and C library, which move with Flathub too. The
# file names their versions; another one stops here.
start_files() {
  local branch have named
  branch=$(sed -n 's/^runtime-version: "\(.*\)"$/\1/p' "$MANIFEST")
  have=$(flatpak run --user --command=sh "org.freedesktop.Sdk//$branch" \
    -c 'echo "GCC $(gcc -dumpfullversion), the GNU C Library $(ldd --version | sed -n "1s/.* //p")"' \
    | sed -E 's/([0-9]+\.[0-9]+)\.[0-9]+/\1/g')
  named=$(tr '\n' ' ' <"$HERE/LINUX-SYSTEM-NOTICES.txt" \
    | sed -nE 's/.*are those of (GCC [0-9.]+[0-9]) and of (the GNU C Library [0-9]+\.[0-9]+).*/\1, \2/p')
  if [[ -z "$named" || "$have" != "$named" ]]; then
    echo "photon-flatpak: the SDK has $have; LINUX-SYSTEM-NOTICES.txt has the notices of ${named:-nothing}." >&2
    echo "  Compare the headers of libgcc/crtstuff.c, sysdeps/x86_64/{start,crti,crtn}.S and csu/{abi-note,init}.c with it." >&2
    return 1
  fi
  echo "==> start files: $have, as in LINUX-SYSTEM-NOTICES.txt"
}

# The notices the Flatpak must carry beside the binary: the Rust crates' (cargo-about, which needs
# the network and the host's cargo, so it runs here rather than inside the build), the bundled fonts'
# OFL texts, and those of the system files in a program for Linux: start files and the kernel's headers.
# They ask the SDK for its Rust, so it has to be installed. The manifest installs whatever is in
# packaging/flatpak/generated/.
notices() {
  local out="$HERE/generated"
  local root
  root=$(cd "$HERE/../.." && pwd)
  rm -rf "$out"
  mkdir -p "$out"
  start_files
  bash "$root/scripts/release/third-party-notices.sh" --flatpak "$out/THIRD-PARTY-NOTICES.txt"
  cp "$HERE/LINUX-SYSTEM-NOTICES.txt" "$out/"
  cp "$root"/docs/licenses/fonts.md "$root"/docs/licenses/*-OFL.txt "$out/"
  # The bundled GStreamer and libnice: the record, and the notices of the crates in the Rust plugin,
  # from the source archive the manifest builds.
  cp "$root"/docs/licenses/gstreamer-linux.md "$root"/docs/licenses/gstreamer-linux-runtime.tsv "$out/"
  local source
  source=$(mktemp -d)
  sources "$source" gst-plugin-rtp
  mkdir "$source/tree"
  tar -xzf "$source"/*.tar.gz -C "$source/tree" --strip-components=1
  bash "$root/scripts/release/third-party-notices.sh" --gst-plugin-rtp "$source/tree" \
    "$out/THIRD-PARTY-NOTICES-gst-plugin-rtp.txt"
  rm -rf "$source"
  ls "$out"
}

# The source of the bundled media, one file for each row of the licence table, into DIR: what a release
# attaches. An archive must have the table's SHA-256; a git source is fetched by the table's commit, which
# is its checksum, and packed here. With a package name, only that row.
sources() {
  local dir="$1" only="${2:-}" package url pin file have tree tag n=0
  mkdir -p "$dir"
  while IFS=$'\t' read -r package _ _ url pin || [[ -n "$package" ]]; do
    [[ -n "$package" && "$package" != \#* ]] || continue
    [[ -z "$only" || "$package" == "$only" ]] || continue
    if [[ "$url" == *.git#* ]]; then
      tag="${url#*#}"
      file="$dir/$(basename "${url%%#*}" .git)-$tag.tar.gz"
      tree="$dir/.git-source"
      git init -q "$tree"
      git -C "$tree" fetch -q --depth=1 "${url%%#*}" "$pin" \
        || { echo "photon-flatpak: ${url%%#*} does not give the pinned commit $pin" >&2; exit 1; }
      git -C "$tree" archive --prefix="$package-source/" -o "$file" "$pin"
      rm -rf "$tree"
    else
      file="$dir/$(basename "$url")"
      curl -fsSL --retry 3 -o "$file" "$url" \
        || { echo "photon-flatpak: could not download $url" >&2; exit 1; }
      have=$(shasum -a 256 "$file" | cut -d ' ' -f 1)
      if [[ "$have" != "$pin" ]]; then
        echo "photon-flatpak: $url is not the archive that is pinned: SHA-256 $have, expected $pin" >&2
        exit 1
      fi
    fi
    echo "photon-flatpak: $package: $(basename "$file") matches $pin"
    n=$((n + 1))
  done <"$HERE/../../docs/licenses/gstreamer-linux-runtime.tsv"
  [[ "$n" -gt 0 ]] || { echo "photon-flatpak: no source '$only' in the licence table" >&2; exit 1; }
}

case "${1:-}" in
  build) build ;;
  notices) notices ;;
  rust) rust ;;
  sources) [[ -n "${2:-}" ]] || usage 2; sources "$2" ;;
  install) install_app ;;
  run) shift; run_app "$@" ;;
  bundle) bundle ;;
  preflight) preflight ;;
  runtime) runtime ;;
  size) size ;;
  -h | --help | help) usage ;;
  *) usage 2 ;;
esac
