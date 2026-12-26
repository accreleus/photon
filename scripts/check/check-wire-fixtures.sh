#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root"

fixture_tmp="$(mktemp -d)"
trap 'rm -rf "$fixture_tmp"' EXIT

for pack in git-597b704 git-ab2f4ac p9-02; do
  sdp_root="fixtures/quasar-wire/$pack/sdp"
  cargo run --quiet -p quasar-client-core --example normalize-sdp -- "$sdp_root" \
    > "$fixture_tmp/$pack.json"
  diff -u "$sdp_root/signatures.json" "$fixture_tmp/$pack.json"
done

# The derivable half of the fixtures, re-read from `protocol/` and the Quasar source rather than
# trusted because someone typed it.
#
# Three outcomes, and the distinction between the last two is the point: 0 means the fixtures match
# their sources; 2 means a source could not be *read* (no Quasar checkout, a missing document, no
# python3) and nothing was proved either way; anything else means a source parsed and disagreed,
# which is drift and fails the gate. Reporting an unreadable source as drift would make this cry
# wolf on every machine that has not checked out a second repository, and a gate that fails
# everywhere is one people learn to ignore.
if ! command -v python3 >/dev/null 2>&1; then
  echo "==> derive-wire-fixtures: SKIPPED (no python3 on PATH)"
else
  set +e
  python3 scripts/check/derive-wire-fixtures.py --check
  derive_status=$?
  set -e
  case "$derive_status" in
    0) ;;
    2) echo "==> derive-wire-fixtures: SKIPPED (a source could not be read; see the reason above)" ;;
    *)
      echo "ERROR: the committed fixtures no longer match their sources" >&2
      exit "$derive_status"
      ;;
  esac
fi

# shellcheck source=scripts/lib/some-tests.sh
source "$repo_root/scripts/lib/some-tests.sh"
some_tests cargo test -p quasar-client-core --lib wire::
some_tests cargo test -p quasar-client-core --test wire_fixtures
