#!/usr/bin/env bash
# Real file-based Keychain regression: a changed app identity must fail closed without
# an authorization dialog. Only synthetic data in an isolated temporary vault is used.
set -euo pipefail
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TEST_DIR="$(mktemp -d -t photon-keychain-interaction)"
cleanup() {
  if [[ -f "$TEST_DIR/vault.keychain-db" ]]; then
    "$TEST_DIR/creator" cleanup "$TEST_DIR/vault.keychain" || true
  fi
  rm -rf "$TEST_DIR"
}
trap cleanup EXIT
swiftc -suppress-warnings \
  "$REPO_ROOT/shells/apple-shared/Sources/QuasarPlayerKit/Models/ServerTrustEvaluator.swift" \
  "$REPO_ROOT/shells/apple-shared/Sources/QuasarPlayerKit/Models/Keychain.swift" \
  "$REPO_ROOT/shells/macos/Tests/KeychainInteractionTests.swift" -o "$TEST_DIR/creator"
cp "$TEST_DIR/creator" "$TEST_DIR/reader"
codesign -s - -f -i com.quasar.photon.tests.creator "$TEST_DIR/creator"
codesign -s - -f -i com.quasar.photon.tests.reader "$TEST_DIR/reader"
python3 - "$TEST_DIR" <<'PY'
import pathlib, subprocess, sys
root = pathlib.Path(sys.argv[1])
for binary, mode in [('creator', 'seed'), ('creator', 'authorized'), ('reader', 'unauthorized'), ('creator', 'authorized')]:
    try:
        subprocess.run([str(root / binary), mode, str(root / 'vault.keychain')], check=True, timeout=5)
    except subprocess.TimeoutExpired:
        sys.exit('FAIL: Keychain operation blocked for user interaction (>5s)')
PY
