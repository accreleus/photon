#!/usr/bin/env bash
# scripts/release/cache-gitlab-sources.sh: puts the GitLab source archives of Homebrew formulae into
# a Homebrew cache, with the checksums that the formulae name.
#
#   scripts/release/cache-gitlab-sources.sh <homebrew cache> <formula.rb>...
#
# GitLab makes the archive of a tag on request, and gitlab.freedesktop.org has answered a .tar.bz2
# address with a gzip file. The tar inside is the same, but `brew fetch` rightly refuses the file. This
# writes such an answer again with bzip2, as GitLab does, and keeps it only if it then has the
# formula's checksum. `brew fetch` finds the file in its cache and checks it once more.
#
# Self-test: scripts/release/test-cache-gitlab-sources.sh.
set -euo pipefail

if [[ $# -lt 2 ]]; then
    echo "usage: $0 <homebrew cache> <formula.rb>..." >&2
    exit 2
fi
downloads="$1/downloads"
shift
mkdir -p "$downloads"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/photon-gitlab-sources.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

sha256() { shasum -a 256 | cut -d' ' -f1; }

# Each GitLab .tar.bz2 address of a formula, with the checksum on the line after it.
sources="$(awk -F'"' '
    /^[[:space:]]*url "https:\/\/gitlab[^"]*\/-\/archive\/[^"]*\.tar\.bz2"/ { url = $2; next }
    url != "" && /^[[:space:]]*sha256 "/ { print url "\t" $2 }
    { url = "" }
' "$@")"

while IFS=$'\t' read -r url want; do
    [[ -n "$url" ]] || continue
    # The name under which Homebrew looks for a download.
    cached="$downloads/$(printf '%s' "$url" | sha256)--$(basename "$url")"
    curl -fsSL --retry 3 --connect-timeout 30 --max-time 600 "$url" -o "$tmp/answer"
    if [[ "$(sha256 <"$tmp/answer")" == "$want" ]]; then
        echo "==> $(basename "$url"): as the formula names it"
    elif gzip -t "$tmp/answer" 2>/dev/null; then
        gzip -dc <"$tmp/answer" | bzip2 -9 -c >"$tmp/again"
        mv "$tmp/again" "$tmp/answer"
        echo "==> $(basename "$url"): the server sent gzip, written again as bzip2"
    fi
    got="$(sha256 <"$tmp/answer")"
    if [[ "$got" != "$want" ]]; then
        echo "ERROR: $url has SHA-256 $got; the formula names $want" >&2
        exit 1
    fi
    mv "$tmp/answer" "$cached"
done <<<"$sources"
