# Phase 10 Product Decisions and Release Scope

> **SUPERSEDED** — predates the native client architecture reset (2026-09-02). See [native-client-architecture-reset.md](native-client-architecture-reset.md) for the current architecture and plan.

**Status:** APPROVED for P10-01

**Date:** 15 July 2026

**Applies to:** Phase 10 Product Experience and Client Hardening

**North star:** `product-ux-specification.md`

**Execution plan:** `plan-2026-07-15-product-experience-hardening.md`

This document closes the product questions required to start Phase 10 implementation. It defines
the terms used by tickets and fixes the initial release boundary. A later change to one of these
decisions requires an explicit decision-record update; implementation work must not silently invent
a different meaning.

---

## 1. Binding terminology

### Stream Target

Anything Quasar can launch and stream through the shared Library experience. Initial user-visible
types are Game, App, and Desktop. “Stream Target” is a product/domain term; it does not require an
immediate rename of the frozen wire `App` types.

### Provider

The mechanism that discovered or launches a target, such as Steam, Docker, a manual definition, or
a desktop environment. Provider is supporting metadata, not the primary Library hierarchy.

### Recent

A system-managed list of targets successfully launched most recently by the current user on the
current Quasar server. Recent replaces “Continue Playing.” It does not imply that a session is
still alive or resumable.

### Pinned

A user-controlled placement that puts a target in the immediate-access shelf at the top of the
Library. Pinning changes placement, not value or ownership.

### Favourite

A durable user-curated membership in the Favourites filter. A target may be Favourite without being
Pinned, Pinned without being Favourite, both, or neither.

### Hidden

A user preference that suppresses a discovered target from normal Library results without deleting
the target or its provider source. Hidden targets remain recoverable through an explicit management
surface; search does not reveal them unless that surface is active.

### Launch

Create a new session for a target using the recommended or remembered eligible profile.

### Resume

Continue an existing live/resumable session without replacing it or losing its running state. The
client must use “Resume” only when the server explicitly reports that capability.

### Relaunch

Start a new session for the same target after interruption or termination. Relaunch may lose remote
application state and must never be labelled Resume.

### Launch With…

The progressive-disclosure path for selecting an explicit profile or advanced stream settings.
It is not part of the normal one-action launch path.

---

## 2. Closed Phase 10 product decisions

### D1 — Pinned uses a compact shelf

Pinned appears as a horizontally compact shelf between Recent and the main Library. It uses the
same poster-card component and focus/action semantics as the Library rather than introducing a
dock-specific interaction model. When Pinned is empty, the shelf is omitted; the client does not
show a large instructional placeholder.

**Why:** the shelf provides immediate access, fits the Recent/Pinned/Library hierarchy, and remains
portable to keyboard, controller, VoiceOver, and future tvOS focus behavior.

### D2 — Personalisation is canonically user + server scoped

Recent, Pinned, Favourite, Hidden, and remembered profile choices belong to the signed-in user on a
specific Quasar control-plane server. Device-local storage is an offline/cache implementation, not
the conceptual owner.

For the first Phase 10 release:

- a repository interface is mandatory;
- a local implementation may ship when server endpoints are not approved/available;
- keys include server identity and stable user identity;
- the storage shape must support later server sync and one-time migration;
- logout retains preferences, while removing a server removes that server's local cache after an
  explicit destructive action.

**Conflict rule for future sync:** server state wins for membership and ordering; a pending local
mutation may be shown optimistically but must roll back on rejection.

### D3 — Resume is capability-gated; otherwise say Relaunch

The current client may offer Relaunch using a new session. It may show Resume only when the server
reports an existing session as resumable and supplies a supported reconnection/signaling flow.
Recent items use Launch by default and never infer Resume from recency alone.

### D4 — Do not automatically merge provider duplicates in Phase 10

The initial stable identity is the composite of server identity and server-provided target ID.
Targets with the same title from different providers remain separate. Cards/details show provider
or server context only when needed to distinguish them.

Automatic merging is deferred until the contract supplies stable provider/source identity and a
reviewed deduplication rule. Title matching is never sufficient.

### D5 — Initial Library sorting is A-Z plus Last used

The main Library defaults to **A-Z** for stable, predictable browsing. The initial alternate sort is
**Last used**. Recent already provides the primary recency shortcut; Phase 10 does not add custom
ordering for the main Library. Pinned retains explicit user order.

Search preserves the selected sort. Type/Favourites filters and sorting operate on the same unified
catalogue.

### D6 — Stale status becomes Unknown, never Offline by inference

Status is shown only when it comes from an active local session or a server response no more than
60 seconds old. After 60 seconds without refresh, transient availability is displayed as
**Unknown** (or omitted in dense card layouts), not Offline. Offline/Unavailable requires an
explicit server verdict.

Colour is never the only status signal. The initial vocabulary is:

- Ready
- Running
- Starting
- Stopping
- Offline
- Unavailable
- Unknown

“Resumable” is added only with the capability in D3.

### D7 — Hidden is user + server scoped

Hidden follows the same ownership rule as other personalisation. The first release may persist it
locally behind the repository interface, but it must be isolated by user and server and be
migratable to server truth. Hidden is not a provider deletion and must have a recovery surface.

---

## 3. Phase 10 Must Ship

This is the release-blocking scope. A Phase 10 completion claim requires every item below or an
explicit operator-approved scope change.

### Product and interaction

- Approved information architecture and responsive wireframes for the Wave 0 surfaces.
- Unified Stream Target presentation over the current API, with Game/App/Desktop fallbacks.
- Persistent All, Games, Apps, Desktops, and Favourites filters.
- Recent, compact Pinned shelf, and main Library hierarchy.
- A-Z and Last used sorting plus universal search.
- Responsive 2:3 poster grid and responsive Target Details.
- Distinguishable artwork fallback and intentional handling of legacy landscape artwork.
- One-action Launch/Relaunch through pointer, Return, controller A, and Command-K.
- Advanced `Launch With…` profile selection outside the normal launch path.
- Favourite, Pinned, Recent, Hidden, and remembered-profile repositories with migration from the
  current local history.
- Consistent Ready/Running/Starting/Stopping/Offline/Unavailable/Unknown status treatment.
- Settings/server/session surfaces rewritten in user language, with developer diagnostics behind
  progressive disclosure.

### Accessibility and input

- Equivalent primary/secondary actions for pointer, keyboard, controller, and VoiceOver.
- Semantic cards and labelled icon controls; hover is never the only access path.
- Reduced Motion, Increase Contrast, larger text, and colour-independent status support.
- Escape releases or dismisses and never ends a session.

### Security and delivery

- Approved self-hosted transport policy supports HTTP/WS and HTTPS/WSS with structural validation,
  downgrade protection, and separated secrets.
- Signaling secrets separated from general-purpose URLs and redacted from logs/errors.
- Minimum proven hardened-runtime entitlement set.
- Automatic cheap PR gates for Rust and the macOS shell.
- Release provenance check for the exact validated `main` SHA and pinned build actions/tools.
- Automated dependency advisory reporting and remediation of RUSTSEC-2026-0190.

### Architecture, quality, and performance

- StreamTarget/repository boundary keeps persistence, Keychain, and raw wire models out of views.
- One generated-spec path for control-plane models; no growing parallel Swift wire surface.
- Operation-specific async state with stale-task cancellation/generation protection.
- Library performance budgets and bounded artwork cache from P10-12.
- Media copy-path spike decision; production optimisation is required only if the measured current
  path fails the release media gates or the spike selects an in-scope low-risk improvement.
- Signed candidate passes the bounded Wave 4 security, migration, accessibility, and rig gates.
- Browser-openable Phase 10 completion report.

---

## 4. Deferred from the initial Phase 10 release

These are not hidden requirements and do not block the Wave gates unless explicitly promoted.

- Automatic merging of duplicate targets across providers.
- Server-synchronised personalisation when its contract/control-plane work is not approved in time;
  the repository-backed local implementation remains required.
- True Resume without the server capability/signaling renewal described in D3.
- User-created collections, smart collections, tags, and arbitrary main-Library ordering.
- User artwork editing and metadata overrides.
- Provider administration/discovery management as a primary Library feature.
- More sorting modes than A-Z and Last used.
- Light theme.
- Transparent WAN/TURN product work beyond the accepted transport policy.
- Sparkle, Mac App Store packaging, or additional update channels.
- Full iOS, tvOS, Windows, Android, or Linux product shells.
- Gamepad force feedback without the approved protocol amendment.
- Clipboard integration.
- A zero-copy media implementation when the Wave 1 spike is no-go or would require an unbounded
  binding fork and the current path still passes release gates.

Deferred functionality must not appear as enabled but nonfunctional controls.

---

## 5. P10-01 acceptance record

- Product UX specification promoted to `docs/spec/product-ux-specification.md`: **done**.
- Binding terminology recorded: **done**.
- Seven open product decisions resolved: **done**.
- One-page-equivalent Must Ship/Deferred boundary recorded: **done**.
- Application/protocol implementation: **not part of P10-01**.
- Next bounded unit: **P10-02 information architecture, flows, and responsive wireframes**.
