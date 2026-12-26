#!/usr/bin/env bash
# scripts/check/test-some-tests.sh — self-test of scripts/lib/some-tests.sh. Builds nothing.
set -euo pipefail
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# shellcheck source=scripts/lib/some-tests.sh
source "$REPO_ROOT/scripts/lib/some-tests.sh"

# A stand-in for a test program: <exit code> <tests passed in each program>...
program() {
    local code="$1" passed
    shift
    for passed in "$@"; do
        echo "test result: ok. $passed passed; 0 failed; 1 ignored; 0 measured; 9 filtered out"
    done
    return "$code"
}
# check <what> <expected exit code> <the stand-in's arguments>...
check() {
    local what="$1" want="$2" got=0
    shift 2
    some_tests program "$@" >/dev/null 2>&1 || got=$?
    [[ "$got" == "$want" ]] || { echo "ERROR: $what: exit $got, not $want" >&2; exit 1; }
}
check "tests that pass" 0 0 26
check "one program of several has the test" 0 0 0 1 0
check "no test passed the filter" 1 0 0
check "no test program at all" 1 0
check "a failed test keeps its exit code" 101 101 5
echo "some-tests: ok"
