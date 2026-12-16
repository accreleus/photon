---
status: accepted
---

# The server says what the session is doing; core decides how to react; shells only draw

Session lifecycle is split three ways. **Quasar** owns the facts: where a launch is, whether the
stream may be revealed, what the user must do, why a session ended, how the last swap ended,
whether the session can be reconnected and which clocks the server runs. It serves them as typed
fields on the session record. **`core`** owns the client's reaction: one session presentation
model (phase, copy, reveal, stall, failure, end and return-to-library, retry and reconnect) that
every form renders. **The shell** owns presentation only: layout, motion and per-device UX.

Proposed 2026-12-06 (owner agreed the direction the same day). Accepted 2026-12-09, when the
decision had been built: tracking issue #13 here, the server side in Quasar's session-lifecycle
tracking issue, and the contract in quasar-protocol amendment 108.

## Why

A Photon and Quasar audit on 2026-12-06 found that both clients reconstructed the session's
progress from free text and their own clocks:

- The client matched `state_detail` prose (`app booting`, `app presented`, `swapping`, …) and
  copied the web client's string matching, and the copies drifted. One branch waited for a
  `failure_code` of `host_lost` that the server never writes: host loss was only `state_detail`
  text from the reaper.
- `app presented` was overloaded: the agent emitted it when the game drew, but also when Steam
  needed the user, when its reveal cap fired, and when there was no launch helper. No client
  could tell "the game is up" from "sign in to Steam".
- Three clocks disagreed: the client's launch stall timers, the web client's, and the agent's
  boot timeout and reveal cap, which no client could see.
- Lifecycle decisions were spread over core and the shell instead of one model.

ADR-0004 removed per-platform UI copies; this removes per-client lifecycle guesses.

## Decision

1. **Quasar owns the lifecycle facts and serves them typed** (amendment 108, `control-api.md`
   §Session lifecycle fields): `revision`, `launch_phase`, `ready_to_reveal` with
   `reveal_reason`, `needs_user`, a closed `end_reason`, `failure_code`, `generation` and
   `last_swap`, per-route `reconnectable`, and `budgets` (the server's start
   watchdog, swap timeout, the agent's boot timeout and reveal cap). Additive: the session state
   machine is unchanged.
2. **The native client reads them on the poll it already runs.** Core reads the session record it
   polls (`GET /v1/sessions/{id}`) and turns it into `player::lifecycle::SessionLifecycle`. It has
   no reader for the server's session event stream (SSE); the poll is enough for what the client
   decides, and one transport is less to keep right.
3. **A revision gate orders records.** A typed record is applied only if its `revision` is at
   least the one core holds for that session (`lifecycle::accepts`, `Player::stale_record`); an
   older one is dropped and logged. Equal revisions carry equal envelopes.
4. **Older servers go through one legacy module.** A record without `revision` carries no
   `SessionLifecycle`, and core falls back to `player::legacy_lifecycle`, the only place the
   pre-amendment rules live: `state_detail` is read there and nowhere else in core's decisions
   (host loss, app booting and presented, swap progress), the end reason comes from
   `stop_reason` and `app_launch_state`, and the reveal gate keeps its fail-open rules and the
   client's own reveal cap. The session view has older-server branches of its own that take this
   path's facts; one of them, the loader's live status (`loader::status_phase`), still matches
   `state_detail` prose to name the stalled phase and its copy, as the web client does. The module
   and those branches are deleted once the oldest supported server implements amendment 108.
5. **Core owns one session presentation model** (`core::session_view`): the launch loader's
   steps, stalls, waits and failure cards (`session_view::loader`), the game switcher
   (`session_view::switch`), and the card a session that ended badly holds, with its actions
   (`CardKind`). For a typed server the reveal gate is the server's `ready_to_reveal` (its reveal
   deadline is the backstop; the client keeps no app-reveal clock of its own; the loader's 180 s
   cap only stops waiting for an input channel once the picture is up and the reveal allowed),
   and a phase's stall budget is two thirds of the server's own clock for that phase. Shells draw
   what core decided; no shell decides lifecycle.
   Since #84 (2026-12-17), the session's life and the launch's presentation are also core's:
   `session_view::lifecycle::Life` (Continue playing, rejoining, the background grace, the end
   summary) and `session_view::launch` (the followed launch `Follow<O>`, the held card and toast
   `Launches<O>`, and `PendingLaunches`: the press before core answers and a Play queued behind
   a winding-down session). They take the time and the published `PlayerState` as arguments
   rather than reading a clock or the runtime, and return plain data; where a rule needs a shell
   fact (the loader's origin, whether a rejoin failed) the shell passes it in as a closure. The
   shell keeps routes, focus, element ids, dispatch, video and the launch guard, and calls them
   in a fixed order each tick.
6. **What stays client-owned**: signaling and its re-attach, decode, presentation timing, and the
   media recovery ladder (keyframe request, `restart_ice`, new peer connections, fail). These are
   facts only the client observes. So is the launch watchdog's bound on each stage (admission,
   signaling, first decode, presentation), which still fails a launch that stalls; on a typed
   server its admission grace for a booting host is the server's `start_timeout_s`. So are the stall budgets for the host queue and the stream's
   transport, which have no server clock, and device-local state (credentials, TLS pins, device
   key, server list, per-device UX choices that have no server field).

## Considered options

- **Keep client heuristics and align the copies.** Rejected: it fixes Photon's copies but leaves
  Photon and the web client guessing differently, and the server still knows things neither
  client can see (needs-user, end reasons, its own clocks).
- **Server-driven UI** (the server sends screens). Rejected: per-device UX is a Photon goal
  (owner, 2026-11-24: match web *features*, not looks), and it couples presentation to the
  control plane.
- **Read the SSE session stream in the native client.** Not taken: the typed fields arrive on the
  poll the client already runs, and nothing the client decides needs lower latency than that.
  Revisit if a decision ever does.

## Consequences

- One behaviour for reveal, stall, failure, end, game switch and leave on every form (macOS,
  iOS/iPadOS, tvOS, Linux; others when their gate opens). The web client can adopt the same
  server fields and drop its string matching.
- On a typed server, why a launch failed or a session ended is the server's `failure_code` and
  `end_reason`, and the loader's stall copy follows the server's `launch_phase` and clocks. The
  client's launch watchdog remains for the stages only it can see.
- Core carries two paths until older servers age out; the legacy one is isolated so deleting it
  is one module and the branches that name it.
- The client's media recovery stays its own; amendment 108 does not cover it, and the server
  cannot observe it.
- A shell for a new form draws the session from `session_view` and writes no lifecycle rules of
  its own; what it still owns is listed in decision 5. `Launches<O>` and `PendingLaunches` are
  borrowed separately, so the press read before core answers can be taken while a held card is
  set, and `Press::shown_ms` is the one interior-mutable value in `session_view`.
