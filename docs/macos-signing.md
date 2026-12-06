# Photon — macOS Signing, Notarization & Release

This document covers everything an operator needs to produce and verify a notarized
`.dmg` for Photon.  It describes the required secrets, how to create them, the
local packaging flow, the CI release flow, and the Gatekeeper verification steps.

---

## Table of Contents

1. [Architecture overview](#1-architecture-overview)
2. [Required GitHub secrets](#2-required-github-secrets)
3. [Creating the secrets](#3-creating-the-secrets)
4. [Version wiring](#4-version-wiring)
5. [Local packaging flow](#5-local-packaging-flow)
6. [CI release flow](#6-ci-release-flow)
7. [Gatekeeper verification](#7-gatekeeper-verification)
8. [Entitlements rationale](#8-entitlements-rationale)
9. [Troubleshooting](#9-troubleshooting)

---

## 1. Architecture overview

```
core/Cargo.toml  (version = "X.Y.Z")
      │
      ├── CARGO_PKG_VERSION ──► core::CLIENT_VERSION  (P9-08 handshake)
      │
      └── scripts/release/package-macos.sh
            │  cargo metadata → CARGO_VERSION
            │
            ├── scripts/build/photon-macos-app.sh --release  (shells/photon: cargo build, bundle,
            │      pinned GStreamer runtime, notices and SBOM, signed with PHOTON_SIGN_IDENTITY;
            │      PlistBuddy stamps CFBundleShortVersionString from the crate version)
            ├── check-macos-bundle-licences.sh + test-package-macos-layout.sh
            │
            ├── re-sign nested code and Photon.app: --options runtime --timestamp
            │    --entitlements shells/photon/macos/Photon.entitlements
            │
            ├── xcrun notarytool submit --wait
            ├── xcrun stapler staple Photon.app
            └── hdiutil create Photon-X.Y.Z-arm64.dmg (Photon.app + an Applications link)
```

The **single source of truth** for the release version is `core/Cargo.toml`.
The Git tag (`v1.2.3`), `CFBundleShortVersionString`, and `CLIENT_VERSION` (the value
sent in the P9-08 login handshake) are all derived from it.  See §4 for details.

---

## 2. Required GitHub secrets

Add these in **Settings → Secrets and variables → Actions** in the quasar-client repo.
All are **repository secrets** (not environment secrets).

| Secret name                        | Purpose                                              |
|------------------------------------|------------------------------------------------------|
| `DEVELOPER_ID_CERT_P12_BASE64`     | Base64-encoded PKCS#12 (.p12) Developer ID cert + key |
| `DEVELOPER_ID_CERT_PASSWORD`       | Password used when the P12 was exported              |
| `NOTARY_APPLE_ID`                  | Apple ID / App Store Connect account e-mail          |
| `NOTARY_TEAM_ID`                   | 10-character Team ID (developer.apple.com/account)   |
| `NOTARY_APP_PASSWORD`              | App-specific password (appleid.apple.com)            |

No other secrets are used.  `GITHUB_TOKEN` is provided automatically by Actions and is
sufficient for uploading the release asset (the workflow requests `contents: write`).

---

## 3. Creating the secrets

### 3a. Developer ID Application certificate

1. In Xcode → Settings → Accounts, select your Apple ID and team, then click
   **Manage Certificates** → **+** → **Developer ID Application**.
   Alternatively, download an existing one from developer.apple.com/account/resources/certificates.

2. In Keychain Access, right-click the **Developer ID Application** certificate
   (make sure the private key is collapsed under it), choose **Export**, and save as
   `DevID.p12` with a strong password.

3. Base64-encode the P12:

   ```sh
   base64 -i DevID.p12 | pbcopy   # macOS: copies to clipboard
   # or
   base64 -i DevID.p12 > DevID.p12.b64
   ```

4. Add to GitHub secrets:
   - `DEVELOPER_ID_CERT_P12_BASE64` ← the base64 string (no newlines; `tr -d '\n'` if needed)
   - `DEVELOPER_ID_CERT_PASSWORD` ← the export password

### 3b. Notarization credentials (app-specific password)

1. Go to <https://appleid.apple.com/account/manage> → **Sign-In and Security** →
   **App-Specific Passwords** → **+** and generate one (label it "quasar-notarize").

2. Add to GitHub secrets:
   - `NOTARY_APPLE_ID` ← your Apple ID email
   - `NOTARY_TEAM_ID` ← your 10-character Team ID (visible in developer.apple.com/account)
   - `NOTARY_APP_PASSWORD` ← the app-specific password (e.g. `abcd-efgh-ijkl-mnop`)

### 3c. Notarization credentials (App Store Connect API key — alternative)

For CI environments that run notarytool repeatedly, an App Store Connect API key avoids
app-specific password expiry.  See `xcrun notarytool --help` for `--key`, `--key-id`,
`--issuer-id` options.  Store the private key as a secret and adjust the workflow's
notarytool invocation accordingly.

---

## 4. Version wiring

```
core/Cargo.toml          version = "1.2.3"
        │
        │  (env! macro at compile time)
        ▼
core/src/lib.rs          CLIENT_VERSION = env!("CARGO_PKG_VERSION")  → "1.2.3"
        │
        │  (P9-08 login handshake, runtime)
        ▼
server                   validates client_version == "1.2.3"

        │  (cargo metadata at packaging time)
        ▼
Photon.app/Contents/Info.plist
                         CFBundleShortVersionString = "1.2.3"
                         CFBundleVersion            = "<build number>"

        │  (git push v1.2.3)
        ▼
.github/workflows/release.yml
                         asserts GITHUB_REF_NAME == "v1.2.3"
                         asserts cargo metadata version == "1.2.3"
```

**To cut a release:**

1. Bump `version` in `core/Cargo.toml` (e.g. `"0.1.0"`).
2. Commit: `git commit -am "chore: bump version to 0.1.0"`.
3. Tag: `git tag v0.1.0 && git push origin v0.1.0`.
4. The release workflow fires, asserts the tag matches the crate, and publishes the DMG.

The server's P9-08 acceptance check will see `client_version = "0.1.0"` in the handshake,
and `CFBundleShortVersionString` in the DMG will also be `"0.1.0"`.

---

## 5. Local packaging flow

### Prerequisites

- Apple Silicon macOS with full Xcode (and its Metal toolchain), the pinned Rust toolchain, the pinned Homebrew GStreamer runtime and `cargo-about`, as for `scripts/build/photon-macos-app.sh --release`.
- Developer ID Application certificate in your default keychain (or specify a custom one).
- Notarization credentials stored in a keychain profile **or** set as environment variables.

### One-time: store notarytool credentials

```sh
xcrun notarytool store-credentials "quasar-notary" \
  --apple-id you@example.com \
  --team-id ABCDE12345 \
  --password "@keychain:quasar-notary-pw"
# (stores an app-specific password named "quasar-notary-pw" in your keychain first)
```

### Run the packaging script

```sh
# Method A: keychain profile (recommended)
DEVELOPER_ID="Developer ID Application: Acme Corp (ABCDE12345)" \
NOTARY_PROFILE="quasar-notary" \
bash scripts/release/package-macos.sh

# Method B: direct credentials
DEVELOPER_ID="Developer ID Application: Acme Corp (ABCDE12345)" \
APPLE_ID="you@example.com" \
APPLE_TEAM_ID="ABCDE12345" \
APPLE_APP_PW="abcd-efgh-ijkl-mnop" \
bash scripts/release/package-macos.sh
```

Output: `build/photon-macos/Photon-<version>-arm64.dmg` (the bundle id is `com.quasar.photon.gpui`)

---

## 6. CI release flow

The workflow `.github/workflows/release.yml` runs on version tags (`v*.*.*`):

1. **Checkout** with submodules (protocol pin).
2. **Verify tag** == `v{core/Cargo.toml version}` — hard failure if mismatch.
3. **Install Rust stable** (`dtolnay/rust-toolchain@stable`).
4. **Import P12** from `DEVELOPER_ID_CERT_P12_BASE64` / `DEVELOPER_ID_CERT_PASSWORD`
   into a **temporary keychain** scoped to the job.
5. **Store notarytool profile** in the temporary keychain using `NOTARY_APPLE_ID`,
   `NOTARY_TEAM_ID`, `NOTARY_APP_PASSWORD`.
6. **`scripts/release/package-macos.sh`** — builds `Photon.app` with
   `scripts/build/photon-macos-app.sh --release` (the GPUI shell in `shells/photon`; the Rust core is
   statically linked into the executable), checks the bundle's licences and layout, re-signs it with a
   secure timestamp and `shells/photon/macos/Photon.entitlements`, then notarizes, staples, and creates the DMG.
7. **Upload DMG** to the GitHub Release via `softprops/action-gh-release@v2`.
8. **Delete temporary keychain** (always runs, even on failure).

**The temporary keychain is created and destroyed within a single job run.**  No
certificate or credential persists on the runner between jobs.

---

## 7. Gatekeeper verification

After downloading the DMG on a **clean macOS machine** (i.e. one that has never seen
this build before, ideally with SIP enabled and no developer exceptions):

```sh
# 1. Verify the DMG signature.
spctl -a -t open --context context:primary-signature -v Photon-1.2.3-arm64.dmg

# 2. Mount the DMG and verify the app.
hdiutil attach Photon-1.2.3-arm64.dmg
spctl -a -vvv /Volumes/Photon/Photon.app
# Expected: source=Notarized Developer ID

# 3. Validate the stapled ticket.
xcrun stapler validate /Volumes/Photon/Photon.app
# Expected: The validate action worked!

# 4. Inspect code signature details.
codesign -dv --verbose=4 /Volumes/Photon/Photon.app

# 5. Check entitlements.
codesign --display --entitlements - /Volumes/Photon/Photon.app
# Should show only: com.apple.security.device.audio-input = true

# 6. Eject.
hdiutil detach /Volumes/Photon
```

All five checks must pass before marking the acceptance criterion done.

---

## 8. Entitlements rationale

The entitlements file (`shells/photon/macos/Photon.entitlements`) contains **one entitlement**,
`com.apple.security.device.audio-input`, and the app is not sandboxed. Each entitlement and the
reason for each omission (sandbox, network, library validation, JIT) are in
[`legacy-shell-parity.md`](legacy-shell-parity.md#2-entitlements-rationale).

---

## 9. Troubleshooting

| Symptom | Likely cause | Fix |
|---------|-------------|-----|
| `errSecInternalComponent` during `security import` | P12 password wrong | Check `DEVELOPER_ID_CERT_PASSWORD` |
| `No identity found` after import | P12 does not contain the private key | Re-export with private key included |
| `cs_invalid_lib` crash at launch | dylib Team ID mismatch | Confirm every staged dylib was re-signed with the same Developer ID (library validation is on) |
| Notarization rejected: `The binary is not signed` | codesign step failed | Check that `--options runtime` was passed; re-run `scripts/release/package-macos.sh` |
| Notarization rejected: `The executable does not have the hardened runtime enabled` | Missing `--options runtime` in codesign | Same as above |
| `spctl` reports `rejected` on clean machine | Staple step failed or ticket not attached | Re-run `xcrun stapler staple`; check `notarytool log` for errors |
| Tag/version mismatch in CI | `core/Cargo.toml` version not bumped before tagging | Bump version, commit, then re-tag |
| `xcrun notarytool store-credentials` fails in CI | Temporary keychain not unlocked | Check that `security unlock-keychain` ran before `store-credentials` |
