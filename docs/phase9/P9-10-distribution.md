# P9-10 — Distribution: notarized macOS `.dmg`

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [../spec/native-client-architecture-reset.md](../spec/native-client-architecture-reset.md) for the current architecture and plan.

- **Tier:** Sonnet — packaging/signing against a clear target; no latency-path risk.
- **Depends on:** P9-06 (a runnable app to package).
- **Touches:** `quasar-client` CI/release. No monorepo code.

## Read first
- `docs/phase9/P9-00-overview.md` — DoD ends at a **notarized `.dmg`**; Sparkle auto-update
  + Mac App Store are **fast-follow**, not this ticket.
- Apple notarization + hardened-runtime requirements; the **network entitlements**
  libwebrtc needs (UDP/ICE) under the hardened runtime.

## Scope
- Code-sign with a Developer ID; **hardened runtime** with the minimal entitlements that
  still let libwebrtc open UDP sockets / do ICE.
- **Notarize** + staple; package as a `.dmg`.
- CI release job (macOS runner): build → sign → notarize → staple → `.dmg` artifact,
  versioned to the `client_version` P9-08 sends.
- Document the signing-secret handling (no secrets in the repo).

## Acceptance
- A downloaded `.dmg` installs and launches on a clean macOS box with **no Gatekeeper
  warning** (notarization stapled).
- The app opens UDP/ICE under the hardened runtime (a real session plays from the
  packaged build, not just a dev build).
- `client_version` in the build matches what the handshake (P9-08) reports.

## Fast-follow (not this ticket)
- Sparkle auto-update; Mac App Store build (sandbox entitlements differ).
