#!/usr/bin/env bash
# Self-test of scripts/release/cache-gitlab-sources.sh. curl is a stand-in that copies local files, so
# nothing is downloaded.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/photon-test-gitlab-sources.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
fail() { echo "ERROR: $*" >&2; exit 1; }
sha256() { shasum -a 256 | cut -d' ' -f1; }

mkdir -p "$tmp/bin" "$tmp/server"
cat >"$tmp/bin/curl" <<'STUB'
#!/usr/bin/env bash
while [[ $# -gt 0 ]]; do
    case "$1" in
        https://*) url="$1" ;;
        -o) out="$2"; shift ;;
    esac
    shift
done
echo "$url" >>"$SERVER/calls"
cp "$SERVER/$(basename "$url")" "$out"
STUB
chmod +x "$tmp/bin/curl"
export PATH="$tmp/bin:$PATH" SERVER="$tmp/server"

base=https://gitlab.example.invalid/group/project/-/archive/1.0
echo "the source" >"$tmp/file"
tar -C "$tmp" -cf "$tmp/one.tar" file
bzip2 -9 -c "$tmp/one.tar" >"$tmp/one.tar.bz2"
want="$(sha256 <"$tmp/one.tar.bz2")"
cat >"$tmp/formula.rb" <<RB
class Example < Formula
  stable do
    url "$base/one-1.0.tar.bz2"
    sha256 "$want"

    resource "rs" do
      url "$base/two-1.0.tar.bz2"
      sha256 "$want"
    end
  end

  bottle do
    sha256 arm64_tahoe: "0000"
  end

  head do
    url "https://gitlab.example.invalid/group/project.git", branch: "main"
  end

  resource "elsewhere" do
    url "https://example.invalid/three-1.0.tar.bz2"
    sha256 "$want"
  end
end
RB
run() { "$REPO_ROOT/scripts/release/cache-gitlab-sources.sh" "$tmp/cache" "$tmp/formula.rb" >"$tmp/out" 2>&1; }
cached() { echo "$tmp/cache/downloads/$(printf '%s' "$base/$1" | sha256)--$1"; }

# One archive as the formula names it, one that the server sends as gzip.
cp "$tmp/one.tar.bz2" "$tmp/server/one-1.0.tar.bz2"
gzip -c "$tmp/one.tar" >"$tmp/server/two-1.0.tar.bz2"
run || { cat "$tmp/out" >&2; fail "good archives were refused"; }
for name in one-1.0.tar.bz2 two-1.0.tar.bz2; do
    [[ "$(sha256 <"$(cached "$name")")" == "$want" ]] || fail "$name is not in the cache with its checksum"
done
[[ "$(wc -l <"$tmp/server/calls" | tr -d ' ')" == 2 ]] || fail "it asked for something else than the two archives"

# Another tar inside the gzip file, or a file that is no archive, is an error and is not kept.
rm -rf "$tmp/cache"
echo "changed" >"$tmp/file"
tar -C "$tmp" -czf "$tmp/server/two-1.0.tar.bz2" file
! run || fail "a gzip file with other contents was accepted"
[[ ! -e "$(cached two-1.0.tar.bz2)" ]] || fail "a refused archive was left in the cache"
echo "<html>" >"$tmp/server/two-1.0.tar.bz2"
! run || fail "an error page was accepted"
grep -q "ERROR: $base/two-1.0.tar.bz2" "$tmp/out" || fail "the error does not name the address"

echo "cache-gitlab-sources: ok"
