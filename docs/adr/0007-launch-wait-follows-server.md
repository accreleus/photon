---
status: proposed
---

# Before the first frame, a launch waits on the server's session state

Before its first frame, a launch attaches nothing while the server reports the session `pending`,
`assigned` or `starting`. It attaches at `running` and ends at `stopping` or a terminal state. The
client runs no clock against the server's progress, only a guard for a dead connection and a
ceiling for a wedged server. A launch sends at most one release (`DELETE`) per session, and only
when the player cancels a session this Press created, when the player chooses End session, or for
the one automatic exception, a launch response this build cannot play (ACC-41). Every other
automatic give-up ends on this device, shows why, and leaves the session to the server.

Proposed 2026-12-25 for Photon 0.6.9 (#113), revised the same day after the review of `49e5088c`
(§7). Design only. It amends ADR-0006 decision 6 and is a separate ADR because ADR-0006 records
who owns what. The rules and the state by event grid are in
[the appendix](0007-appendix-transition-matrix.md), which is part of this decision.

Contract basis: the pinned protocol (`8f35715`) plus amendment 117 (merged 2026-12-25, not yet
pinned), a clarification that changes no shape, status code or server behaviour. The lead decided
the design builds on it now, with no submodule bump (§10).

## Why

0.6.8 attaches at `assigned` and times signaling at 30 s plus one 90 s grace shared by `assigned`
and `starting`. A host that takes 85 s to leave `assigned` and 45 s to boot fails a working launch
(#113 comment). PR #108 tried to pause that clock and four review rounds found 25 holes. They
have four causes:

1. The client attaches before `running`, so every socket and engine event during the boot needs
   its own "is the launch held" check.
2. Every teardown ends in `finish_stop` or `end_active_stream`, and both send `DELETE`.
3. The watchdog judges before the heartbeat's poll is applied and before the media drain.
4. `ControlFailure` cannot say whether the server answered.

The first draft of this ADR fixed those in prose, and its review found 22 places where the prose
left a state and event pair undefined or doubly defined. So the decision is now a function.

## Decision

### 1. The rule

- **D1.** Before the first frame, no attach goes out while the last applied record reads
  `pending`, `assigned` or `starting`: no signaling connect, no WebTransport `hello`, no fallback
  attach, no rejoin attach. Amendment 117 confirms nothing on the server waits for a client
  before `running`, and that the control plane keeps the host's offers for the first attach.
- **D2.** At `running` the client attaches. A launch token is used if it is unused and its
  `expires_at` is more than 5 s away on the wall clock. Otherwise the client mints. The transport
  token is minted only at `running`. Every WebRTC attach asks for offers on open (D8).
- **D3.** At `stopping`, `stopped`, `failed` or a `404`, the launch ends with the server's reason
  and no release.
- **D4. Ceilings, one per state, none shared.** `pending` keeps the admission budget. `starting`
  gets `start_timeout_s` (clamped to 30 s through 900 s, 90 s when absent) plus 60 s from the
  first `starting` record. `assigned` gets `budgets.assign_timeout_s` plus 60 s from `created_at`
  once a server sends it, and 300 s from the first `assigned` record while it is absent or null.
  So 85 s in `assigned` and 45 s in `starting` are both waited out. The server's start watchdog
  runs from the agent's start ack, so its `start_timed_out` end can arrive while the record still
  reads `assigned`, and X5 takes it in any state. A host that must first build
  or pull its image can hold `assigned` for up to 15 min with a null bound. At 300 s that launch
  gives up locally with no release, the card says the server is still preparing and offers Keep
  waiting, and G6 turns that into Rejoin when the record reads `running`.
- **D5. After `running`.** The rungs keep their sizes (signaling 30 s, decode 20 s, presentation
  5 s). One media deadline of 180 s starts at the first `running` record, survives every return
  to a held state, and is paused only by a video takeover hold. A launch gets 5 attaches and
  3 closes with `4409`. Each mint wait gets 120 s, because the contract tells a client to outlast
  the agent's 90 s grace on `503 agent_not_connected`.
- **D6. WebTransport** gets `min(15 s, token expiry minus 5 s)` to reach `hello_ack`, retries of
  `session_not_ready` included and not counted. Past it the engine closes WebTransport and the
  launch falls back to WebRTC on a new epoch with a fresh signaling rung, under the same media
  deadline.
- **D7. A rejoin** (Continue playing, the return from the background, Rejoin on a card) runs the
  same machine with origin `Rejoin`. It attaches the WebRTC tail to any session, `webtransport`
  and PyroWave included, and reports no fallback (amendment 117). `reattach_relaunch` goes.
- **D8. Asking for offers.** The kept offers live in the control plane's memory, so a restart
  loses them, and the host re-offers only when asked. So every WebRTC attach sends `restart_ice`
  for each `pc` at once, as the machine's `AskForOffer` action. Amendment 117 makes that safe:
  the control plane drops the request when it has just delivered the kept offer, and the host
  absorbs one that arrives before its first offer. Until an offer arrives the launch is in its
  own state, W, and 10 s there with no offer is a give-up with Rejoin offered and no release.
  One gap is written into the contract: an offer made for `restart_ice` carries none of the
  host's earlier candidates, so after a control-plane restart the connection completes only if
  the host can reach one of the client's candidates. If it cannot, the Signaling rung or the
  media deadline ends the launch locally with no release (L7). A server fix is planned for
  0.6.9.
- **D9. One gate.** `LaunchPolicy::server_driven_wait`, off by default and on in tests, selects
  this machine. With it off the product behaves as 0.6.8 does. The last slice turns it on and
  deletes `BOOT_GRACE`, `boot_grace_ms` and the old watchdog path (§9).

### 2. The machine

`core/src/player/launch_wait.rs` is sans-IO, like `core/src/webtransport/machine.rs`:
`step(state, event, now) -> (state, actions)`. `player.rs` turns IO into events and performs the
actions. It holds no policy.

| State | Meaning |
|---|---|
| P0 Posting | `POST /v1/sessions` in flight |
| P1 Refusal wait | a retryable refusal, or a `POST` that was never sent, is being waited out |
| P2 Reconciling | a `POST` may have committed without an answer; discovery is looking for it |
| H Held | has an id; record not `running`, or a fresh record is owed; nothing attached |
| M Minting | `running`; waiting for a signaling or transport token, with backoff |
| R Ready | holds a usable token; the attach goes out on the next `Tick` |
| W No offer yet | WebRTC attached; no host offer seen in this epoch |
| A Attaching | attached; rung Signaling, Decode or Presentation; may carry a video hold |
| C Confirming | a close said the session ended; reading the record to learn which end |
| K Closing | the player cancelled while the `POST` was unresolved |
| E Ended | rejected, gave up, server end, taken over, user cancel, detached, or Playing |

`step` works in this order, and the generated matrix test fails on any pair that is missing or
matches twice:

1. It updates the contact record (C1, C2) and maps a media event from a closed epoch to `Stale`.
2. If a global rule names this event for this state, that rule applies. Global rules are keyed by
   event, so two never compete.
3. Otherwise the state's own rule for the event applies. A state has at most one.
4. Otherwise the state's default applies: ignore and log.

| Rule | Event | In | Next | Action |
|---|---|---|---|---|
| X1 | `Stale` | every live state | same | ignore; log the epoch |
| X2 | `Minor` | every live state | same | none. Audio never gates a launch (Q8) |
| X3 | `UpdateRequired` | live except K | E gave up | update required; no release (the same gate would refuse it) |
| X4 | `Unauthorized` | live except K | E gave up | sign in; no release |
| X5 | `RecordEnded` | H, M, R, W, A, C | E server end | stop the engine; the server's `end_reason`, `failure_code`, message |
| X6 | `Gone` | H, M, R, W, A, C | E server end | stop the engine; "no longer exists on the server" |
| X7 | `TakenOver` | M, R, W, A, C | E taken over | stop the engine; no reconnect, no release (as today) |
| X8 | `PollForbidden` | H, M, R, W, A, C | E gave up | stop the engine; access refused, final for this account, no Rejoin (CN-7) |
| X9 | `Stateless` | H, M, R, W, A | same | contact; kept as the last answer; `Retry-After` defers the next poll, 60 s at most |
| X10 | `Cancel` | every live state | K, or E | P0, P2: K. P1: E, nothing to release. K: none. With an id: owned launch, stop the engine and one release; rejoin, stop the engine and detach, no release (G1) |
| X11 | `End` | every live state | K, or E | as X10, but with an id it always releases: End session is explicit |
| X12 | `Resumed` | every live state | same; R to H | clear the silence run; every armed deadline is at least 5 s away (Q2). H and R need a fresh record before any attach; M mints now |

The events, the state rules (P0.1 through K.11) and the full grid are in the appendix. Actions are
`Post`, `Poll`, `Mint`, `Discover`, `Attach`, `AskForOffer`, `StopEngine`, `HoldVideoRestarts`,
`RequestVideoOffer`, `ReportFallback`, `Release`, `Detach` and `Publish`.

The path of a healthy launch is P0.1, H.1 (repeated), H.2, R.14, R.1, W.1, A.1, A.2, A.3.

### 3. Who ends a launch

- **G1. Releases.** The machine emits `Release(id)` at most once per session, from X10 and X11
  (with an id), K.1, K.6 and P0.1's ACC-41 branch, and from nowhere else. The matrix test asserts
  it. The release executor (today's `attempt_server_release`) owns the network retries and
  reports confirmed, gone, gave up or gated. No session created means no release: P1, a refused
  `POST`, a `POST` never sent.
- **G2. An unanswered `POST`** (sent, then a timeout, a reset, or an unreadable `2xx`) is never
  resubmitted blind, because amendment 117 confirms a second `POST` makes a second session. P2
  follows discovery for a session of this app that was created after the `POST` was sent and was
  not in the list the Press saw. A match is adopted as this Press's session. With none after 10 s
  and 3 lists, the `POST` goes again. A cancel in that window goes to K, which releases a match
  and otherwise ends with a note that the launch could not be confirmed. A commit slower than
  the window can still leave a second session, and CN-8 asks for the key that removes that.
- **G3. Automatic give-ups release nothing.** One exception stays, by the lead's decision: a
  launch response whose `transport` this build cannot play (ACC-41). Amendment 117 says such a
  build may attach the WebRTC tail instead, so slice 11 proposes to drop the exception.
- **G4. Cancel keeps today's boundary** (lead decision C). On a session this Press created,
  Cancel, Leave, quit, window close, sign-out and iOS/tvOS backgrounding release it. On a
  rejoin they detach, as `cancelling_a_resume_detaches_and_never_ends_the_session` pins today
  through `CancelPlan::detach_only`. Only End session releases a rejoined session. Leave after a
  takeover dismisses the card. Today a rejoin that is backgrounded or quit in `Launching` or
  `Connecting` is stopped, and this ADR makes that a detach too, on the same reasoning. The
  lead should confirm that extension.
- **G5. Every end that is not the player's own publishes a problem**, because
  `session_view::launch::ending` shows nothing without one. Update required and sign in come
  before any Rejoin.

| End | The card says | Actions | Session claimed live? |
|---|---|---|---|
| update required; sign in | as today | Update; Sign in | no claim |
| rejected | the server's refusal (toast, as today) | as today | none exists |
| server end with `end_reason` | keyed on `end_reason`, never on `state`. `idle_timeout` and `client_disconnected` in the app's words: nobody connected, so the server closed it | Try again | ended |
| server end with no reason, or `404` | "The server stopped this session before it started", or "no longer exists" | Try again | ended |
| lost contact; certificate | the cause; "it may still be starting" | Check again, Back | unknown |
| server stalled (D4 ceiling) | still preparing on the server | Keep waiting, End session | live at last read |
| could not connect (rung, media deadline, mint, ladder, no offer, `4409`) | the stage and the last error | Rejoin, End session | live at last read |
| unplayable here | the codec or engine | End session, Back | live at last read |
| takeover refused or abandoned | the host would not hand it over | Rejoin, Back | live |
| host closed; reconnect refused (from C) | what the read said | Rejoin if live, else Check again | as read |
| access refused (`403`) | this account cannot open this session | Back | no claim |
| launch unconfirmed (P2) | could not confirm that the launch started | Check again, Back | unknown |
| taken over | as today | Take back, Leave | on another device |

The server ends a session nobody connects to about 120 s after `running`, or 120 s after the
last failed transport (amendment 117). The card states that and shows no countdown. The rejoin
window is whatever the follow in G6 reads.

- **G6. The abandoned launch.** After a give-up core keeps the session id, app, cause and last
  known state, and follows it by id with `GET /v1/sessions/{id}`: every 5 s while its card is up
  or a Play waits on it, every 30 s otherwise. A failed read marks it unknown, never gone.
  Discovery cannot do this job. It drops `stopping` and terminal records, empties its list on an
  error, and runs only while Home or a game page is showing.

| Next Press | Abandoned session | Client |
|---|---|---|
| Play, same game | live or unknown | rejoin by id (D7). Required: a second `POST` would make a second session |
| Launch again on its card | live or unknown | End-and-replace, an explicit choice |
| Play, different game | live or unknown | ask first: "End ⟨game⟩ and play ⟨other⟩?" with End and play, and Keep. Nothing is released without that answer (lead decision D), since another device may have rejoined it |
| any | `stopping` | Queued Play behind it |
| any | ended or `404` | plain launch |

End-and-replace is one release, then a Queued Play that waits for the by-id follow to read ended
or `404`. It waits 45 s at most, then sends the Play anyway and shows what the server says. A
newer Press replaces the queued Play. Cancelling the queued Play drops it and leaves the release
standing. A late `running` on the abandoned record makes Rejoin the card's primary action.

### 4. What a control answer means

- **C1. Contact** is an HTTP status line for a request about this launch, whatever the status
  and whether or not the body could be read. **C2. Silence** is a request with none: DNS,
  connect, TLS, pin, timeout, reset.
- **C3. The meaning depends on the route.** The mapping below is the only place a status
  becomes an event.

| Route | readable `2xx` | unreadable `2xx` | `403` | `404` | `409` | `429`, `5xx`, other | no status |
|---|---|---|---|---|---|---|---|
| `POST /v1/sessions` | `LaunchCreated` | `LaunchUnknown` | `LaunchFinal` (the contract makes it terminal here) | `LaunchFinal` | holder closing: `LaunchRetryable`; else `LaunchFinal` | per `launch_outcome` | request written: `LaunchUnknown`; else `LaunchNotSent` |
| `GET /v1/sessions/{id}` | a `Record…` event | `Stateless` | `PollForbidden` | `Gone` | `Stateless` | `Stateless` | `Unanswered` |
| signaling or transport token | `MintToken` | `MintRetry` (the lost token is unused and expires) | `MintRetry` | `Gone` | `MintNotReconnectable`, `MintTransportUnavailable`, else `MintRetry` | `MintRetry`, `503 agent_not_connected` included | `Unanswered` |
| `GET /v1/sessions` (P2, K) | `Found` or `NotFound` | `DiscoveryFailed` | `DiscoveryFailed` | `DiscoveryFailed` | `DiscoveryFailed` | `DiscoveryFailed` | `DiscoveryFailed` |

  On every route `401` is `Unauthorized` and `426` is `UpdateRequired`. The release route is the
  executor's and keeps today's handling, where a `426` on a release replaces a standing sign-in
  problem.
- **C4.** The native transport reports a body lost after the status as an answer. The browser
  transport is a synchronous XHR that reports status 0 for every send failure, so for a `POST`
  it cannot tell "never sent" from "sent" and maps both to `LaunchUnknown`. Slice 2 covers both
  transports.
- **C5.** `Stateless` changes no state, is not silence, publishes nothing while the launch
  waits, and is never non-retryable, after the first frame too.
- **C6. Silence guard.** Three unanswered requests in a row and 45 s awake since the first was
  sent. Two certificate or pin failures in a row end the launch as the trust problem. A
  control-plane restart shorter than the guard is ridden out: polls resume, a mint answering
  `503` is retried under D5, and nothing is released.
- **C7. One problem at the end**, in this order: update required, sign in, the server's end, the
  first concrete local cause, cleanup notes. An engine `Stop` failure or a release note appends
  and never replaces. An applied record withdraws a transient poll problem in every phase.

### 5. Time and order

- **Q1. Awake time.** Core measures every deadline here in awake time. Where the platform
  reports suspension, the shell passes it on (`Suspending`, `Resumed`): sleep and wake
  notifications on macOS, the app lifecycle on iOS and tvOS, `visibilitychange`, `freeze` and
  `resume` in the browser. Time between the two counts as zero.
- **Q2. Elsewhere, and for a missed notification.** The driver times its own blocking calls. A
  heartbeat gap more than 3 s longer than those calls, or a wall-clock step more than 2 s longer
  than the monotonic step, is a discontinuity. Its unexplained part counts as zero and the
  machine gets `Resumed`. A hung control plane explains its own gap in full, so it cannot pass
  for a sleep, and requests are limited to 10 s before the first frame. After any `Resumed`
  every armed deadline is at least 5 s away, so a rung with 1 s left does not expire on wake.
- **Q3. Heartbeat order.** Clock and `Resumed`. Then the one control request of this heartbeat
  and its answer. Then the media drain, each event stepped in queue order. Then `Tick`. Then the
  actions. A terminal answer therefore ends the launch before the drain, and a `401` outranks a
  first frame on the same heartbeat. `Attach` is performed only in the last step and behind a
  fence: the driver drains once more and steps those events under the epoch that is still open.
  If the state is no longer R (a first frame, a takeover), the attach is dropped. Only then does
  the command go out and the epoch change.
- **Q4. Queue time.** Engines stamp each event on the clock their metrics use. At each drain
  the driver maps the stamp into awake time, with the event's age capped at the awake time since
  the previous drain. A rung's clock starts at that time.
- **Q5.** `step` performs no IO and calls nothing. The reverted #126 fix drained inside the
  watchdog, and this shape cannot.
- **Q6. Id fence.** A record is an event only if its id is the launch's id.
- **Q7. Epochs.** An attach opens an epoch and the next attach closes it. Engines tag events
  with it and queue nothing from a pipeline they have retired.
- **Q8. Rungs** are monotonic and come from first observations in the open epoch: Signaling
  until the video peer connects (WebRTC) or `hello_ack` arrives (WebTransport), Decode until the
  first decode sample, then Presentation. A decode sample implies the connection. Repeats change
  nothing. Audio never gates a rung and its events are `Minor` to this machine. The existing
  audio path keeps handling them. A video hold stops the rung clock and the elapsed time is
  kept.
- **Q9.** Token expiry is wall time, from the response's `expires_at`.
- **Q10.** `check_invariants` gains: a live launch that has not played is in one machine state
  with a deadline armed.

### 6. Constants

Only the rung sizes, the attach count, the 60 s hold and the 85 s `assigned` case have evidence.

| Constant | Value | Basis | At half | At double |
|---|---|---|---|---|
| `assigned` ceiling, no served bound | 300 s | parts sum to 110 s (amendment 117); 85 s seen | still covers 110 s | a wedged assign shows a loader for 10 min |
| margin over a served clock | 60 s | none; covers poll lag | fine unless polls lag 30 s | the stalled card comes 1 min later |
| silence guard | 3 requests, 45 s | inherited from #108 | a 25 s control-plane restart gives up | a dead link shows a loader for 90 s |
| request limit before the first frame | 10 s | today's connect timeout | slow links read as silence | the guard needs 60 s; Q2's 3 s must grow |
| media deadline | 180 s | above the 120 s mint wait and the server's 120 s idle reap | below the 90 s agent grace | a launch that never connects holds 6 min |
| mint wait | 120 s | contract: outlast 90 s; today's reattach budget | breaks the contract's advice | no effect, the media deadline is shorter |
| WebTransport connect | 15 s | adoption deadline 5 s; signaling rung 30 s | healthy slow handshakes fall back | equals the rung it must leave room for |
| no offer (W) | 10 s | none; an asked offer normally takes one round trip | a loaded control plane or relay fails a healthy launch | a host that never offers holds the loader 20 s |
| `4409` closes | 3 | none | one race ends a launch | more loops, still under the media deadline |
| reconcile window | 10 s, 3 lists | none | a slow commit is missed and duplicated | an uncommitted launch waits 20 s |
| replacement wait | 45 s | today's `CLOSING_WAIT` | slow teardowns answer `home_in_use` | a stuck teardown holds the Play 90 s |
| discontinuity | 3 s gap, 2 s wall step, 5 s grace | none | scheduler stalls read as sleeps, harmless | sleeps under 6 s spend budget on some clocks |

### 7. Findings

Tests: `mx` the generated matrix test and `lw` unit tests in `launch_wait.rs`, `pp`
`player_policy.rs`, `fq` a fake-quasar scenario with its offline test, `tx` a transcript in
`fixtures/transcripts/`, `http` the transport tests, `web` `shells/photon-web/web/*.test.mjs`.

| Finding | Closed by | Test |
|---|---|---|
| R1 reattach exhaustion (`4409`) during a fallback DELETEs | A.8, A.4, G1 | mx; pp `no_automatic_give_up_releases` |
| R1 silence guard fires on the first failed poll after a resume | X12, C6 | lw `a_wake_clears_the_silence_run` |
| R1 `Retry-After` counted as silence | C1, X9 | lw `retry_after_is_contact` |
| R1 hold guards bypass takeover's local-only teardown | G1, A.10 | mx |
| R1 stale poll error hides `entitlement_revoked` | C7, X5 | pp `a_server_end_outranks_a_stale_poll_error` |
| R2 hung control plane resets silence and skips the ceiling | Q2, C6 | lw `a_hung_control_plane_reaches_both_guards`; fq `HungControlPlane` |
| R2 watchdog judges before the poll is applied | Q3 | pp `running_on_the_deadline_heartbeat_wins` |
| R2 `running` on the last reattach inherits a spent ladder | H.2, D5 | lw `running_arms_one_deadline_and_a_full_ladder` |
| R2 close `4500`/HostLost bypasses the hold | D1, A.6, G1 | mx; tx `launch-wait-host-lost.json` |
| R2 HTTP errors without `Retry-After` counted as silence | C1 | lw `any_status_is_contact` |
| R2 end-reason override replaces a mint error | M.16, C7 | pp `the_last_mint_error_is_kept` |
| R3 pre-first-frame ICE recovery escapes the ceiling | Q8, A.19 | lw `a_blip_keeps_rung_and_clock` |
| R3 `4500` on the deadline heartbeat after a takeover refusal DELETEs | A.6, G1 | mx; tx case in `signaling-takeover.json` |
| R3 silence counted across a suspend | Q1, Q2 | lw `suspended_time_counts_as_zero` |
| R3 body truncated after the status counted as silence | C1, C4 | http `a_status_with_a_lost_body_is_an_answer` |
| R3 `start_timeout_s` of `u64::MAX` disables the ceiling | D4 | lw `an_absurd_start_timeout_is_clamped` |
| R4 normal signaling close DELETEs a held launch | A.13, C.5 | pp `a_host_bye_before_the_first_frame_releases_nothing` |
| R4 iOS/tvOS background release DELETEs a held launch | decided, not removed: G4 | pp `backgrounding_an_owned_launch_releases_in_every_state` |
| R4 decode and presentation rungs fire while the record reads `starting` | D1, H.2 | mx |
| R4 `Reconnecting` loses its deadline after `running` | Q8, Q10 | lw; torture invariant |
| R4 a `401` is overridden | X4, Q3, C7 | pp `a_401_outranks_a_first_frame_on_its_heartbeat` |
| R4 WebTransport fallback attaches before `running` | A.15, D1 | pp `a_fallback_goes_through_policy`; web |
| R4 macOS `Instant` excludes sleep | Q1, Q2 | lw `a_wake_is_seen_on_either_kind_of_clock` |
| R4 lingering WebTransport session cannot be resumed | D7 | pp `a_webtransport_session_is_rejoined_over_webrtc` |
| R4 truncated `200` after first play leaves a non-retryable problem | C5 | pp `a_lost_body_while_playing_is_not_a_dead_end` |
| R4 server-`stopping` fixture does not assert zero DELETEs | X5 | fq `StoppingWhileStarting` asserts none |
| #113 comment: 85 s `assigned` then 45 s `starting` | D4 | lw `each_state_has_its_own_ceiling`; fq `SlowAssignedThenStarting` |
| #126 item 1: an event queued in budget is discarded | Q3, Q4 | pp `a_first_frame_queued_in_budget_wins`, `a_frame_found_by_the_fence_drain_wins` |
| #126: old decode metrics re-arm the stage; fallback skips the reset | Q7, A.15 | pp `a_closed_epoch_cannot_advance_the_rung` |
| #126: pre-play `Reconnecting` with both peers stays on Signaling | Q8 | lw `a_connected_video_peer_is_on_decode` |
| #126: failed engine `Stop` replaces the `401`, hiding a `426` | C7 | pp `a_stop_failure_never_replaces_the_cause` |
| #126: repeated-Stop test does not check the second failure | slice 7 | that test asserts both injected failures were taken |
| #130 item 1: queued `1011` hides a buffered `4410` | the rebuild drain reads both the queued close and the socket inside its window, then ranks `4410`, `4404`, the rest | unit beside `drain_before_rebuild`; tx |
| #130 items 2 and 3 | **open**: after the first frame and engine timing; they stay on #130 | none |
| #147 item 1: rejoin ended by the idle deadline shows raw server text | G5 row 3, D7 | pp; fq `RejoinIdleEnd` |
| #147 items 2 and 3 | **open**: test gaps in `adopt_end_reason`; they stay on #147 | none |
| #138: lingering `host_lost` detail restarts recovery | the legacy path raises `LegacyHostLost` only when the previous record did not carry the detail; H.4 keeps it D1-safe | pp `a_lingering_host_lost_detail_is_not_a_new_loss` |

**Review of `49e5088c`.** All 22 findings were checked against the code and the contract. None
is rejected.

| # | Finding | Closed by |
|---|---|---|
| 1 | no state for the first mint | M, with an outcome for every answer (M.1 to M.5, M.16) |
| 2 | five fast `503`s spend the ladder in 15.5 s | mints are bounded by time, 120 s; M.2 keeps the error |
| 3 | unbounded `4409` cycle | A.8: fresh record required, three per launch, one media deadline (D5) |
| 4 | takeover is not a complete state | a video hold is an overlay on A (A.10, A.11, A.19); audio is `Minor` (Q8) |
| 5 | slow `session_not_ready` loses to the Signaling rung | D6; stale events are X1 |
| 6 | universal DELETE is unprovable | G1, G2, K |
| 7 | Cancel on a rejoin would end a game | G4, X10 |
| 8 | replacement can destroy another device's game | G6: nothing released without the player's answer |
| 9 | discovery cannot implement the wait | G6: follow by id, unknown is not gone, bounded |
| 10 | suspend still consumes deadlines | Q1, Q2 |
| 11 | an in-budget frame can disappear | Q3 fence, M.8, R.7 |
| 12 | #161 audit overstated | §8 corrected; D6 carries `expires_at` |
| 13 | native close codes lost; no fresh-token retry | §8; A.14, M.5; slice 4 |
| 14 | intermediate releases break invariants | D9; §9 reordered |
| 15 | no unique transition function | §2 and the appendix |
| 16 | HTTP meaning depends on the route | C3, C4 |
| 17 | visible outcomes incomplete | G5 |
| 18 | rung rules disagree | Q8 |
| 19 | `drain_before_rebuild`; legacy `host_lost` in a held state | #130 and #138 rows above |
| 20 | contract needs lacked defaults | §10 |
| 21 | the SSE claim was false | Considered options |
| 22 | slice 6 was not the first visible change | §9 lists what each slice needs |

### 8. Amendment 106 audit (#161)

Pinned text: `transport-webtransport.md` §Hello. Native is `core/src/webtransport/session.rs`
with `media_gstreamer/mod.rs`. `/play` is `shells/photon-web/web/wt.js` with `media.js`.

| Rule | Native today | `/play` today | After |
|---|---|---|---|
| retry `hello` with the same token after 250 ms | met | met | unchanged |
| inside the token's TTL | **gap**: the handshake has no expiry input; 40 retries, bounded by 60 s | **gap**: 40 attempts (39 retries); the 60 s is checked only when a retry is scheduled, so the last attempt can pass it | D6: `expires_at` and one absolute deadline in both |
| `auth_failed`: mint a fresh token once, then fall back | **gap**: falls back at once; core has no transport-token route | **gap**: same | A.14 and slice 4 |
| budget spent while live: close WebTransport, then attach WebRTC | met | met | A.15 |
| hold that attach while `assigned` or `starting` | **gap**: the engine attaches the launch's signaling itself, or policy mints at once; neither reads `state` | **gap**: same | D1; the engine attaches nothing |
| abandon at `stopping` or terminal | **partial**: a polled `stopping` goes through `finish_stop` and DELETEs | same, shared core | X5 |
| a takeover or an ended session stops the client (`4410`, `4404`) | **gap**: a QUIC read or datagram error becomes `Lost` and falls back, even when the agent's close code was `4410` or `4404` | met (`wt.js` reads the close code) | slice 4 keeps the application close code |
| fallback reason for a passed deadline | `connect_timeout`, but `internal` for a spent retry count | same | `connect_timeout` (CN-6) |

The 0.6.8 deviation (attach at `assigned`, lean on the grace) is followed by the WebTransport
fallback today as well. D1 removes it for both transports and both engines, and amendment 117
confirms the hold applies to every launch.

### 9. Slices

Every slice that changes behaviour sits behind D9's gate. Tests turn the gate on per test until
slice 9. From slice 9 the torture and offline suites also run with it on. Slice 11 only flips
the default and deletes. `player.rs` regions shared with the `Playing` stall watchdog
(#172/#159), judged from those issues' text: `synchronize`, `drain_media_events`, the frame and
recovery arms of `apply_media_event`, `enter_reattach`, `schedule_next_attempt`.

| # | Slice | Needs | Before #172/#159 merges? | Tests |
|---|---|---|---|---|
| 1 | `launch_wait.rs`: `step`, awake clock, constants. Not wired | none | yes | mx, lw |
| 2 | C3, C4: route answers, lost bodies, sent or not sent, both transports | none | yes | http, pp mapping, browser transport |
| 3 | Plumbing, no policy: event queue times, epoch tags, clock mapping | none | engine side yes; `drain_media_events` after | engine units, pp |
| 4 | WebTransport inputs: transport-token route, `expires_at` kept on both kinds of token, one deadline in both handshakes, native close codes, `connect_timeout` | none | yes | `core/tests/webtransport.rs`, web |
| 5 | Suspend evidence from the shells into core (Q1) | 1 | shell side yes | lw, shell tests |
| 6 | G5, G6 in the session presentation model: outcome cards, follow by id, Rejoin, End-and-replace, Queued Play rules | 2 | `session_view` and shell yes | `launch_tests`, snapshots |
| 7 | Policy ordering, part 1: Q3 heartbeat, the driver for P0 through R, C and K, G1 to G4 | 1, 2, 5, 6 | **no** | pp, fq |
| 8 | Policy ordering, part 2: W and A, holds, reattach, fallback through policy in both engines, D7 | 3, 4, 7 | **no** | pp, fq, tx, web |
| 9 | Backgrounding and quit per state; `kept_through_background` needs the first frame | 7 | **no** | pp per state, `life_tests`, torture and offline suites gate-on |
| 10 | #138 and #130 item 1. Own issues, not gated | none | yes | pp, unit, tx |
| 11 | Flip the gate; delete the old path; ADR accepted; ADR-0006 decision 6 and CONTEXT.md; propose dropping ACC-41 | all | **no** | all gates, lab rows |

Slice 6 comes before 7 so that a give-up always has somewhere to land. Slice 4 comes before 8
so that neither engine still attaches a fallback itself when the grace goes.

### 10. Contract needs

Answered by amendment 117 (merged 2026-12-25, not yet pinned):

| # | Answer | Rule it sets |
|---|---|---|
| CN-1 | Hold every first attach (signaling connect and `hello`) until `running`, on every launch. Nothing waits for a client. The control plane keeps the host's offers for the first attach. An unredeemed token is harmless. `409 transport_unavailable` from the transport-token route is temporary while `assigned`; ask again at `starting` or `running` before giving up on WebTransport | D1, D2, M.5. The open-socket alternative is dropped |
| CN-10 | A late attach asks for offers with `restart_ice` for each `pc`, at once. After a control-plane restart that offer lacks the host's earlier candidates (known gap, fix planned for 0.6.9) | D8, R.1, W.12 |
| CN-2 | No single clock for `assigned`: assign ack 10 s, start ack 10 s, then the 90 s start watchdog, which is armed at the start ack. Before those, an image build or pull of up to 15 min. `start_timeout_s` runs from the start ack. A coming amendment, not merged, adds `budgets.assign_timeout_s` (optional, int or null) | D4. The served value replaces the 300 s when present; absent or null keeps it |
| CN-3 | The agent's idle reap ends an unattached `running` session after 120 s, from `running` or from the last failed transport: `stopped`, `end_reason: idle_timeout`, no message. It may later be served as `failed` | G5 keys on `end_reason` |
| CN-4 | A second `POST` creates a second session. Only quota and capacity limit it | G2, G6: rejoin by id is required |
| CN-5 | Any client may attach the WebRTC tail without a `hello`, PyroWave included. A client that cannot use WebTransport asks for `webrtc` and reports nothing | D7, G3 |
| CN-6 | A passed connect deadline or a spent `session_not_ready` budget reports `connect_timeout` | A.15, slice 4 |
| CN-7 | The session read never answers `403` to the owner. It is final for that account | X8 |
| also | An early `hello` gets `session_not_ready` only while its token is valid, then `auth_failed` | D6, A.14 |

Still open. Each has a default for either answer, so no slice waits on one.

- **CN-8. Correlating a `POST /v1/sessions`.** Can the client send a key that the server stores
  on the session and returns in `GET /v1/sessions`, and that makes a repeated `POST` return the
  first session? With it, G2 matches exactly and the retry is safe. Without it, G2's match by
  app and creation time stays, and the leftover risk is a second session after a commit slower
  than 10 s.
- **CN-9. Who is attached.** Can a client learn that another device is attached to a session,
  or make its `DELETE` conditional on nobody being attached? With it, the End-and-replace prompt
  can say so. Without it, the prompt always asks, which is the design.

### 11. Lab checklist

Rows that need a real host. None was run for this document.

- [ ] L1 Cold launch: the first signaling connect comes after `running`; time to first frame
      against 0.6.8 recorded.
- [ ] L2 Declined adoption (`assigned` about 85 s, `starting` about 45 s) reaches `Playing`
      with no card, on WebRTC and on WebTransport.
- [ ] L3 WebTransport with cross-transport adoption on: `hello` after `running`, a forced
      fallback inside 15 s, then WebRTC plays.
- [ ] L4 `running` arrives after the launch tokens expired: minted signaling and transport
      tokens both play.
- [ ] L5 Control plane stopped during `starting` for 20 s (ridden out) and for 2 min
      (lost-contact card, no `DELETE` logged, Rejoin after it returns).
- [ ] L6 Control plane restarted during `assigned`: re-poll, re-mint, no `DELETE`, then plays.
      Not verified by the protocol owner.
- [ ] L7 Control plane restarted after `running`, before the attach: `restart_ice` on open
      brings an offer. Record whether it connects without the host's earlier candidates; if not,
      the card comes from the Signaling rung with no `DELETE`. Read from source, never run.
- [ ] L8 Agent paused in `starting`: the server's `start_timed_out` arrives before the client's
      ceiling.
- [ ] L9 Image build longer than 300 s: stalled card, Keep waiting, then Rejoin plays.
- [ ] L10 Give-up, then the same game rejoins and plays. Give-up, then a different game asks,
      and End and play gives exactly one `user_stopped`.
- [ ] L11 Cancel of an owned launch in each state: one `user_stopped`. Cancel of a rejoin in
      each state: none.
- [ ] L12 `POST` answer dropped by a proxy: one session, adopted, no duplicate.
- [ ] L13 macOS lid closed during `starting` and during Presentation, 30 s and 10 min: no false
      card.
- [ ] L14 iOS and tvOS: backgrounding an owned launch in H and in A releases it; a rejoin is
      left running.
- [ ] L15 `/play` in a browser: L3 and L13 again.
- [ ] L16 Control plane hung (process stopped, port open): give-up inside 60 s.
- [ ] L17 Takeover refusals during a rejoin: held, then played or ended with no `DELETE`.
- [ ] L18 Unattached give-up: the server's `idle_timeout` end reaches the card in the app's
      words about 2 min later.
- [ ] L19 `ready_to_reveal` with no client attached: what the record reads when the attach
      lands. Not verified by the protocol owner.

## Considered options

- **Keep attaching at `assigned` and pause the client's clocks (PR #108).** Rejected. The socket
  and engine are live during the boot, so each of their events needs a hold check.
- **A state table in prose.** That was this ADR's first draft, and its review found 22 undefined
  or doubly defined cases. A function with a generated matrix test replaces it.
- **A drain inside the watchdog, or timestamps alone.** The drain was tried for #126 and
  reverted for re-entering a relaunch mid-heartbeat. Timestamps alone leave the judge ahead of
  the poll.
- **`DELETE` on give-up, so the next launch starts clean.** Rejected by #113. The server owns the
  session's end (ADR-0006).
- **Read the SSE session stream.** The pin serves it. Not taken, for ADR-0006's reason: the poll
  already carries every field the machine reads, and one transport is less to keep right.
  Records reach the machine as events, so an SSE reader could feed it later.

## Consequences

- A launch the server is still working on is never failed by a client clock. The attach starts
  up to one poll (500 ms) after `running`, plus a mint when the launch token has expired. L1
  measures it.
- A given-up launch stays on the server until the server ends it (about 2 min unattached) or the
  player ends, rejoins or replaces it. The card says so.
- Continue playing no longer relaunches by itself when the session cannot be reached, and a
  different game never ends an abandoned session without asking.
- Nothing changes for a player until slice 11. Until then ADR-0006 decision 6 describes the
  product.
