#!/usr/bin/env bash
# Sourced. `some_tests <command...>` runs a test command and fails when it ran no test.
#
# libtest ends green when a name filter matches nothing, so a test that is renamed, moved or put
# behind a feature leaves such a step without a word. Use this for every command with a filter.
# Self-test: scripts/check/test-some-tests.sh.
some_tests() (
    set -o pipefail
    log="$(mktemp "${TMPDIR:-/tmp}/some-tests.XXXXXX")" || exit 1
    trap 'rm -f "$log"' EXIT
    "$@" | tee "$log" || exit
    # One line for each test program: "test result: ok. 26 passed; 0 failed; ...".
    ran="$(awk '/^test result: / { ran += $4 } END { print ran + 0 }' "$log")"
    if [[ "$ran" == 0 ]]; then
        echo "ERROR: no test ran: $*" >&2
        exit 1
    fi
)
