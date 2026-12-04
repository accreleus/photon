#!/usr/bin/env bash
# Design-token gates (ACC-51 / P06-023): the generated tokens are current, the generator and its
# tests pass, and no new literal colour or font size has entered the macOS views.
#
#   1. scripts/design/test_gen_tokens.py   alias resolution, colour maths, drift detection, and (when
#                                          Chrome and the Quasar source are present) browser parity
#   2. scripts/design/gen-tokens --check   generated files match the pin. Exit 78 (a sentinel Python
#                                          never uses for its own errors) means the generated files
#                                          are self-consistent but no Quasar checkout was found; that
#                                          is reported as SKIPPED (like check-wire-fixtures.sh),
#                                          because a gate that fails on every machine without a second
#                                          checkout gets ignored. Every other non-zero code, including
#                                          a missing script or a checkout lacking the pinned commit,
#                                          fails
#   3. scripts/check/check-design-literals.py   baseline ratchet for literals in macOS views
#   4. scripts/check/check-photon-view-literals.py   no colour/size/duration literal in Photon's
#                                          GPUI views
#
# Needs only python3. Set QUASAR_SOURCE_ROOT to a Quasar checkout that has the pinned commit.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root"

python3 -B -m unittest scripts/design/test_gen_tokens.py

set +e
python3 scripts/design/gen-tokens --check
status=$?
set -e
case "$status" in
  0) ;;
  78) echo "==> gen-tokens --check: source half SKIPPED (no Quasar checkout found; set QUASAR_SOURCE_ROOT)" ;;
  *)
    echo "ERROR: generated design tokens are stale against design/quasar-web.pin" >&2
    exit "$status"
    ;;
esac

python3 scripts/check/check-design-literals.py --self-test
python3 scripts/check/check-design-literals.py
python3 scripts/check/check-photon-view-literals.py --self-test
python3 scripts/check/check-photon-view-literals.py
