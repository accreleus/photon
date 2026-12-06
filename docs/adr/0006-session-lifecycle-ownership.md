---
status: proposed
---

# The server says what the session is doing; core decides how to react; shells only draw

Session lifecycle is split three ways. **Quasar** owns the facts: where a launch is, whether the
stream may be revealed, what the user must do, why a session ended, whether it can be resumed.
It pushes them. **`core`** owns the client's reaction: one session presentation model (phase,
copy, reveal, stall, failure, end and return-to-library, retry and reconnect) that every form
renders. **The shell** owns presentation only: layout, motion and per-device UX. Proposed
2026-12-06; owner agreed the direction the same day.

## Why

A Photon and Quasar audit on 2026-12-06 (fact-checked against `develop` and the Quasar source)
found that both clients reconstruct the session's progress from free text and their own clocks:

- Photon's GPUI shell already mirrors the web client: it holds the reveal while the app boots
  (`state_detail == "app booting"` or `app_launch_state: starting`, `core/src/player.rs`), caps
  the wait at the web client's 180 s (`shells/photon/src/model/loader.rs`), and reads
  `failure_code` and `launch_progress`. But it does so by copying the web client's string
  matching, and the copies drift: the loader branches on `failure_code == "host_lost"`, which the
  server never writes (host loss is `state_detail` text from the reaper), so the host-lost path
  never fires against a real server.
- `app presented` is overloaded: the agent emits it when the game draws, but also when Steam needs
  the user, when its reveal cap fires, and when there is no launch helper. Neither client can tell
  "the game is up" from "sign in to Steam".
- Three clocks disagree: Photon's four-stage watchdog (150 / 30 / 20 / 5 s), the web client's stall
  timers (30 / 120 / 45 / 12 s, 180 s reveal cap), and the agent's per-host boot timeout (default
  300 s) and reveal cap, which no client can see.
- Lifecycle decisions are spread over core and the shell rather than one model, and the legacy
  Swift and GTK shells hold further copies (phase wording, return-to-library, capability probing,
  credential storage). The game switcher and leave-session behave and look different depending on
  the surface.

Quasar has gaps too, which hit the web client as much as Photon: sub-phases are free-text
`state_detail` that clients match; the SSE session stream was specified and then reverted, so every
client polls; `app_launch_state` is specified but not served; Steam's "waiting for the user"
reasons never leave the agent; end reasons and reconnectability are not machine-readable.

ADR-0004 removed per-platform UI copies; this removes per-client lifecycle guesses.

## Decision

1. **Quasar owns lifecycle facts and pushes them.** The contract change is proposed in
   quasar-protocol `proposals/session-lifecycle-push.md` (P-SESSION-LIFECYCLE): a per-generation
   typed `launch_phase`, `reveal_ready` with `reveal_reason`, a `needs_user{reason}` flag, a closed
   `end_reason` (needs an agent-api field), per-transport `reconnectable`, agent-reported
   `budgets`, `failure_code: codec_unsupported`, `app_launch_state` actually served, and the
   specified SSE stream registered. Additive; the state machine is unchanged. Needs its own owner
   sign-off before Photon depends on it.
2. **`core` owns one session presentation model.** Phase → copy key, reveal gate, stall state,
   failure presentation, end reason → return-to-library, retry and reconnect policy, and the
   game-switcher and leave-session flows. Shells render it; no shell decides lifecycle.
   `state_detail` text is read in exactly one place in `core`, as the fallback for an older server.
3. **Until the contract lands, `core` consolidates what exists**: the boot/reveal rules, failure
   codes, shader progress, `health_state`, host loss and game exit move into the one model, with
   `state_detail` matched only there (and the `host_lost` check fixed to match what the server
   sends); fail-opens are evaluated per generation (a swap or reboot starts a new one); "presented"
   is never taken to mean "the game is running". Session discovery feeds "Continue playing", and
   settings use the server preference endpoints where a field exists.
4. **Device-local state stays local only where it must:** credentials, TLS pins, device key,
   server list, and per-device UX choices that have no server field.

## Considered options

- **Keep client heuristics and align the copies.** Rejected: it fixes Photon's copies but leaves
  Photon and the web client guessing differently, and the server still knows things neither
  client can see (needs-user, end reasons).
- **Server-driven UI** (the server sends screens). Rejected: per-device UX is a Photon goal
  (owner, 2026-11-24: match web *features*, not looks), and it couples presentation to the
  control plane.
- **Wait for the contract before touching Photon.** Rejected: the server already sends enough to
  fix readiness, failures and progress today (decision 3).

## Consequences

- One behaviour for reveal, stall, failure, end, game switch and leave on every form (macOS,
  iOS/iPadOS, tvOS, Linux; Android and a GPUI web player when their gate opens). The web client
  can adopt the same server fields and drop its string matching.
- The watchdog's stage timers become copy timing; the authority for "this launch failed" is the
  server's `failure_code` / `launch_phase` (with the client watchdog kept only as an older-server
  fallback for one release).
- `core` grows the presentation model; the legacy Swift and GTK shells, which hold copies of this
  logic, are deleted rather than updated (ADR-0004).
- A Quasar change and a protocol amendment are on the critical path for `needs_user`, end reasons
  and push; Photon's interim (decision 3) does not wait for them.
- Work: Photon interim on branch `feat/photon-session-lifecycle` (owner-approved 2026-12-06);
  Quasar implementation after the proposal is signed.
