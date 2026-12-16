#!/usr/bin/env bash
# scripts/dev/dev-cert.sh — create the stable self-signed "Quasar Dev" code-signing identity
# used by scripts/build/photon-macos-app.sh for LOCAL testing. Run once per machine.
#
# See photon-macos-app.sh for why a stable identity is needed (ad-hoc's cdhash-based designated
# requirement changes every rebuild). A self-signed identity does NOT stabilize modern
# Keychain partition ACLs; see docs/keychain-development.md for that limitation.
#
# This identity is self-signed and for local dev only — it is NEVER used for distribution
# (that is scripts/release/package-macos.sh with a real Developer ID). It is not trusted for
# Gatekeeper; locally built, non-quarantined apps run regardless.
#
# To remove it later:
#   security delete-identity -c "Quasar Dev"
#   # then, in each server's per-server Keychain items, they are recreated on next login.
set -euo pipefail

IDENTITY="${DEV_IDENTITY:-Quasar Dev}"
LOGIN_KC="$(security default-keychain | tr -d ' "')"

if security find-certificate -c "$IDENTITY" >/dev/null 2>&1; then
    echo "==> '$IDENTITY' already exists in $LOGIN_KC — nothing to do."
    exit 0
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

cat > "$TMP/cert.cnf" <<'EOF'
[req]
distinguished_name = dn
x509_extensions = v3
prompt = no
[dn]
CN = Quasar Dev
[v3]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
EOF

openssl genrsa -out "$TMP/key.pem" 2048 2>/dev/null
openssl req -x509 -new -key "$TMP/key.pem" -out "$TMP/cert.pem" -days 3650 -config "$TMP/cert.cnf" 2>/dev/null
# macOS Security framework cannot read OpenSSL 3.x default PKCS#12 encryption — use legacy PBE.
openssl pkcs12 -export -inkey "$TMP/key.pem" -in "$TMP/cert.pem" -out "$TMP/id.p12" \
    -passout pass:quasar -name "$IDENTITY" \
    -legacy -keypbe PBE-SHA1-3DES -certpbe PBE-SHA1-3DES -macalg sha1 2>/dev/null

# -A: allow any app to use the private key (so codesign never prompts for key access).
security import "$TMP/id.p12" -k "$LOGIN_KC" -P quasar -A -T /usr/bin/codesign

echo "==> imported '$IDENTITY' into $LOGIN_KC"
echo "    (self-signed, so it will not appear in 'security find-identity -p codesigning',"
echo "     but codesign -s \"$IDENTITY\" works — signing needs only the private key.)"
