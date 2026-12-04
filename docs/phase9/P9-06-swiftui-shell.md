# P9-06 — SwiftUI shell (macOS)

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [../spec/native-client-architecture-reset.md](../spec/native-client-architecture-reset.md) for the current architecture and plan.

- **Tier:** Sonnet — UI against a clear spec + an established core API (UniFFI). Escalate
  to Opus only if the Metal-surface-in-SwiftUI handoff fights back.
- **Depends on:** P9-04 (UniFFI core), P9-05 (media + present surface).
- **Touches:** `quasar-client/shells/macos` (SwiftUI). ~80% reused for iOS/tvOS later.

## Read first
- `docs/phase9/P9-00-overview.md` — macOS DoD; user surface only (no admin).
- `web/src/pages/app/` — the user surface to mirror (library, search, launch, play,
  settings) for parity of behavior, not pixels.
- The UniFFI-generated Swift API from P9-04.

## Scope (the macOS user surface)
- **Login**: email/password → bearer; store token in **Keychain**; refresh; logout. (The
  app owns its own login form — no third-party SSO this phase.)
- **Library**: list launchable apps + search + detail.
- **Launch**: profile selection; surface the full state machine — queued / no-host /
  quota / host-lost / failover — with clear messaging (drive off the core FSM).
- **Play**: embed the P9-05 **Metal present surface**; capture keyboard/mouse → core
  `InputEvent`; fullscreen; end-session.
- **Settings**: server URL.
- **Latency HUD**: toggle showing g2g p50/p95 + present σ from the core instrument.

## Acceptance
- A running macOS app: log in → browse/search → launch with profile → play one app with
  kb/mouse → end session, against the live server.
- Keychain stores/refreshes the token; no token in plaintext/UserDefaults.
- State-machine cases render correct UX (at minimum: no-host, quota, host-lost).
- Latency HUD reflects live numbers.
