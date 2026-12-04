# P10-03 Secure Transport and Secret Lifecycle — Evidence

**Status:** IMPLEMENTATION COMPLETE; LIVE STREAM PROOF PENDING

**Date:** 15 July 2026

**Branch:** `feat/P10-03-secure-transport`

## Implemented boundary

- The production `Info.plist` permits self-hosted HTTP endpoints, including IP-addressed servers
  that cannot use static ATS exception domains. Application-level validation accepts only HTTP or
  HTTPS control-plane URLs and WS or WSS signaling URLs.
- URL validation is structural and rejects embedded credentials, query/fragment-bearing base URLs,
  unsupported schemes, and base paths. HTTPS/WSS is optional and preferred only when backed by an
  operator-trusted certificate.
- HTTP requests have 15-second request and 60-second resource limits. Redirects are same-origin
  only and HTTPS-to-HTTP downgrades are rejected before replaying request bodies or authorization.
- Timeout, certificate, authentication, HTTP, decode, and generic network failures have distinct
  client error categories.
- Signaling endpoint and token cross Swift/UniFFI separately. Rust independently validates WS/WSS,
  rejects embedded tokens, percent-encodes the secret only while constructing the WebSocket
  request, and does not include connection errors or secrets in logs/FFI errors.
- Password persistence is opt-in for new sign-ins, remains Keychain-only, and can be removed from
  server settings without ending the current token session. No refresh-token endpoint is present.
- `com.apple.security.cs.disable-library-validation` was removed. The Rust dylib and host are
  signed inside-out with the same identity and hardened-runtime verification succeeds.

## Verification evidence

Passed:

```text
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p quasar-client-core --features media-macos --all-targets -- -D warnings
cargo test --workspace                              # 110 core + 7 harness
cargo test -p quasar-client-core --features media-macos transport_security_tests  # 2
./scripts/check/test-macos-transport-security.sh
./scripts/check/typecheck-macos-shell.sh
./scripts/dev/dev-app.sh
codesign --verify --deep --strict build/macos-dev/QuasarClient.app
```

The co-signed app launched without an immediate hardened-runtime/library-validation failure. Its
extracted entitlement dictionary is empty.

## Remaining gate

The first native UI probe timed out while two bundles sharing `com.quasar.client` were visible. The
original HTTPS-only implementation then reached a path-targeted bundle and exposed the policy
mistake. That implementation was corrected before acceptance: HTTP/WS is a normal self-hosted path,
not a developer exception.

One bounded live check remains before P10-03 may be marked accepted:

1. Close or distinguish the existing client instance.
2. Launch `build/macos-dev/QuasarClient.app`.
3. Confirm an existing HTTP rig loads without a security exception flow.
4. Launch one target and observe the first decoded frame.
5. End the session immediately and record the rig/session ID.

No additional audit or refactor is required for this gate.
