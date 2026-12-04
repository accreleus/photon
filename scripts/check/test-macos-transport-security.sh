#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
OUT="$(mktemp -t quasar-transport-security.XXXXXX)"
CERT_DIR="$(mktemp -d -t quasar-transport-security-certs.XXXXXX)"
trap 'rm -f "$OUT"; rm -rf "$CERT_DIR"' EXIT

# Certificate fixtures for the anchored-pin SecTrust tests (SH-06 follow-up) — a real MITM
# chain-building failure, a real CA-issued-leaf validation, and real hostname (SAN) checking
# can't be reproduced from a fingerprint string alone; they need genuine SecCertificate/SecTrust
# objects with actual key material and Subject Alternative Names (modern Apple TLS validation
# ignores the CN for hostname matching and requires a `dNSName` SAN entry).

# Two unrelated, self-signed leaves — victim.quasar.test (the one the player pins) and
# attacker.quasar.test (an unrelated MITM leaf that never issued anything).
# `extendedKeyUsage=serverAuth` is required: SecPolicyCreateSSL rejects a leaf whose EKU doesn't
# include serverAuth ("certificate is not permitted for this usage" / -67609), even for a
# locally-anchored trust — a plain `openssl req -x509` leaf has no EKU by default.
openssl req -x509 -newkey rsa:2048 -nodes -days 1 \
  -subj "/CN=victim.quasar.test" \
  -addext "subjectAltName=DNS:victim.quasar.test" -addext "extendedKeyUsage=serverAuth" \
  -keyout "$CERT_DIR/victim.key" -out "$CERT_DIR/victim.pem" >/dev/null 2>&1
openssl x509 -in "$CERT_DIR/victim.pem" -outform der -out "$CERT_DIR/victim.der"
openssl req -x509 -newkey rsa:2048 -nodes -days 1 \
  -subj "/CN=attacker.quasar.test" \
  -addext "subjectAltName=DNS:attacker.quasar.test" -addext "extendedKeyUsage=serverAuth" \
  -keyout "$CERT_DIR/attacker.key" -out "$CERT_DIR/attacker.pem" >/dev/null 2>&1
openssl x509 -in "$CERT_DIR/attacker.pem" -outform der -out "$CERT_DIR/attacker.der"

# A long-lived self-signed leaf (3,650 days) and an already-expired one, for the exact-leaf pin
# path (SH-06 follow-up). Apple caps server-certificate lifetime at 398 days and fails anything
# longer as "not standards compliant" before anchoring is consulted, so a decade-long self-signed
# certificate — what self-hosting tools generate, and what both Quasar rigs present — can only be
# trusted by byte-identity to the certificate the player reviewed. The expired one proves that
# path still enforces the certificate's own validity window.
openssl req -x509 -newkey rsa:2048 -nodes -days 3650 \
  -subj "/CN=longlived.quasar.test" \
  -addext "subjectAltName=DNS:longlived.quasar.test" -addext "extendedKeyUsage=serverAuth" \
  -keyout "$CERT_DIR/longlived.key" -out "$CERT_DIR/longlived.pem" >/dev/null 2>&1
openssl x509 -in "$CERT_DIR/longlived.pem" -outform der -out "$CERT_DIR/longlived.der"
openssl req -x509 -newkey rsa:2048 -nodes \
  -not_before 20200101000000Z -not_after 20200102000000Z \
  -subj "/CN=expired.quasar.test" \
  -addext "subjectAltName=DNS:expired.quasar.test" -addext "extendedKeyUsage=serverAuth" \
  -keyout "$CERT_DIR/expired.key" -out "$CERT_DIR/expired.pem" >/dev/null 2>&1
openssl x509 -in "$CERT_DIR/expired.pem" -outform der -out "$CERT_DIR/expired.der"

# A private CA plus a leaf it actually issued (private-CA pin case — proves a CA pin validates a
# leaf it signed, not just a self-signed leaf pin matching itself).
openssl req -x509 -newkey rsa:2048 -nodes -days 1 \
  -subj "/CN=quasar-test-ca" -addext "basicConstraints=critical,CA:true" \
  -keyout "$CERT_DIR/ca.key" -out "$CERT_DIR/ca.pem" >/dev/null 2>&1
openssl x509 -in "$CERT_DIR/ca.pem" -outform der -out "$CERT_DIR/ca.der"
openssl req -newkey rsa:2048 -nodes -subj "/CN=issued.quasar.test" \
  -keyout "$CERT_DIR/issued.key" -out "$CERT_DIR/issued.csr" >/dev/null 2>&1
openssl x509 -req -in "$CERT_DIR/issued.csr" -CA "$CERT_DIR/ca.pem" -CAkey "$CERT_DIR/ca.key" \
  -CAcreateserial -days 1 -out "$CERT_DIR/issued.pem" \
  -extfile <(printf 'subjectAltName=DNS:issued.quasar.test\nextendedKeyUsage=serverAuth\n') >/dev/null 2>&1
openssl x509 -in "$CERT_DIR/issued.pem" -outform der -out "$CERT_DIR/issued.der"

# A CA-issued leaf with a validity well past Apple's 398-day cap on publicly-trusted-root
# certificates (PR #158 review, HT211025): the exact-leaf path needs this workaround for a
# self-signed certificate, but the anchored CA path re-evaluates against a caller-pinned root, not
# the public trust store, and HT211025 states the 398-day rule applies only to publicly trusted
# CAs. `runCAPinAcceptsLongLivedIssuedLeafTests` in TransportSecurityTests.swift settles this
# empirically against a real SecTrust rather than trusting the documentation alone.
openssl x509 -req -in "$CERT_DIR/issued.csr" -CA "$CERT_DIR/ca.pem" -CAkey "$CERT_DIR/ca.key" \
  -CAcreateserial -days 1000 -out "$CERT_DIR/issued-longlived.pem" \
  -extfile <(printf 'subjectAltName=DNS:issued.quasar.test\nextendedKeyUsage=serverAuth\n') >/dev/null 2>&1
openssl x509 -in "$CERT_DIR/issued-longlived.pem" -outform der -out "$CERT_DIR/issued-longlived.der"

# All sources here are deliberately Foundation/Security/CryptoKit-only (no AppKit, no QuasarCore)
# so this compiles and runs standalone without linking the Rust static library — see
# shells/macos/Package.swift's header comment on why there is no `swift test` target.
swiftc \
  "$REPO_ROOT/shells/apple-shared/Sources/QuasarPlayerKit/Models/TransportSecurity.swift" \
  "$REPO_ROOT/shells/apple-shared/Sources/QuasarPlayerKit/Models/ControlTransport.swift" \
  "$REPO_ROOT/shells/apple-shared/Sources/QuasarPlayerKit/Models/ServerTrustEvaluator.swift" \
  "$REPO_ROOT/shells/macos/Sources/QuasarClient/Media/ModifierKeyTracker.swift" \
  "$REPO_ROOT/shells/macos/Tests/TransportSecurityTests.swift" \
  -o "$OUT"
"$OUT" "$CERT_DIR/victim.der" "$CERT_DIR/attacker.der" "$CERT_DIR/ca.der" "$CERT_DIR/issued.der" \
  "$CERT_DIR/longlived.der" "$CERT_DIR/expired.der" "$CERT_DIR/issued-longlived.der"

if /usr/libexec/PlistBuddy -c 'Print :NSAppTransportSecurity:NSAllowsArbitraryLoads' \
  "$REPO_ROOT/shells/macos/Info.plist" >/dev/null 2>&1; then
  echo "ERROR: global ATS bypass (NSAllowsArbitraryLoads) is present (SH-01 regression)" >&2
  exit 1
fi

if [[ "$(/usr/libexec/PlistBuddy -c 'Print :NSAppTransportSecurity:NSAllowsLocalNetworking' \
  "$REPO_ROOT/shells/macos/Info.plist" 2>/dev/null)" != "true" ]]; then
  echo "ERROR: NSAllowsLocalNetworking is not enabled — unqualified/.local self-hosted HTTP would be refused" >&2
  exit 1
fi

if /usr/libexec/PlistBuddy -c 'Print :com.apple.security.cs.disable-library-validation' \
  "$REPO_ROOT/shells/macos/Resources/QuasarClient.entitlements" >/dev/null 2>&1; then
  echo "ERROR: broad library-validation entitlement is present" >&2
  exit 1
fi

echo "==> macOS transport-security checks PASSED"
