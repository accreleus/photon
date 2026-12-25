---
status: proposed
---

# Before the first frame, a launch waits on the server's session state

Before its first frame, a launch attaches nothing while the server reports the session `pending`,
`assigned` or `starting`. It attaches at `running` and ends at `stopping` or a terminal state. The
client runs no clock against the server's progress. It keeps two guards, one for a dead connection
to the control plane and one for a wedged server. Only the player's own cancel sends `DELETE`.
Every automatic give-up ends the launch on this device, shows why, and leaves the session to the
server.

Proposed 2026-12-25 for Photon 0.6.9 (#113). Design only, no behaviour changes with this document.
It amends ADR-0006 decision 6, which left the admission and signaling bounds with the client. It is
a separate ADR because ADR-0006 records who owns what, and the state table, finding map and slice
plan here would bury that. Rules are numbered so reviews and tests can cite them.

## Why

0.6.8 attaches at `assigned` and times signaling at 30 s plus one 90 s grace shared by `assigned`
and `starting`. A host that takes 85 s to leave `assigned` and 45 s to boot fails a working launch
(#113 comment). PR #108 tried to pause that clock while the server held the launch. Four review
rounds found 25 holes. They have four causes, and this design removes each cause instead of
patching each hole:

1. The client attaches before `running`, so every socket close and engine event during the boot
   needs its own "is the launch held" check. Rounds 1 to 4 list the ones that were missed.
2. Every teardown ends in `finish_stop` or `end_active_stream`, and both send `DELETE`. A server
   `stopping` record goes through `finish_stop` too.
3. The watchdog judges before the heartbeat's poll is applied and before the media drain.
4. `ControlFailure` cannot say whether the server answered, so a `503` and a dead link look alike.

## Decision

### 1. The rule

- **D1.** Before the first frame, no attach of any kind goes out while the last applied record
  reads `pending`, `assigned` or `starting`. That covers the first WebRTC signaling connect, the
  WebTransport `hello`, the WebRTC fallback after WebTransport, a rejoin and a reattach.
- **D2.** At `running` the client attaches. It uses the launch response's token while that token
  is under 45 s old, and otherwise mints one (`signaling-token` or `transport-token`, both allowed
  in `running`). The reattach ladder and the media rungs start fresh at that moment.
- **D3.** At `stopping`, `stopped`, `failed`, or a `404` for the session, the client abandons the
  attach and ends the launch with the server's reason. It sends no `DELETE`.
- **D4.** While held, there is no client clock on the server's progress. Each state has its own
  wedged-server ceiling, started when that state is first read. `assigned` gets 300 s (the
  contract serves no clock for it, CN-2). `starting` gets the server's `start_timeout_s` plus
  60 s (C8). `pending` keeps today's admission budget and its `Retry-After` grace. Nothing is
  shared between states, so 85 s in `assigned` and 45 s in `starting` are both waited out.
- **D5.** After the attach, the client's rungs keep their sizes (signaling 30 s, decode 20 s,
  presentation 5 s) and are read from this attach's facts (Q8). A media ceiling of 120 s from the
  first attach bounds every path before the first frame, reattaches included. A takeover wait
  pauses it.
- **D6.** `BOOT_GRACE` and `LaunchWatchdog::boot_grace_ms` are deleted.
- **D7.** A rejoin (Continue playing, the return from the background, Rejoin on a card) is a
  launch for this table: held until `running`, then attached on a minted token. It never refuses
  a session for its `transport`; it attaches WebRTC, the contract's floor (CN-5). When it cannot
  land it ends locally. `reattach_relaunch` goes, because its fresh launch needed an automatic
  `DELETE` first.

### 2. State table (before the first frame)

One table for both engines (GStreamer and `/play`) and both transports.

| State | Meaning | Phases it covers |
|---|---|---|
| S0 Submitting | `POST /v1/sessions` in flight or waiting out a refusal; no session id | `Launching` |
| S1 Held | has an id; record reads `pending`, `assigned` or `starting`; nothing attached | `Queued`, `Assigned`, `Starting` |
| S2 Attaching | attached after `running`; rung is Signaling, Decode or Presentation | `Connecting`, `Signaling`, `WaitingForFirstFrame`, pre-play `Reconnecting` |
| S3 Reattaching | socket or peers lost; mint and reattach on backoff, 5 attempts | `Reattaching`, `HostLost` |
| S4 Takeover hold | a peer was refused `takeover_rate_limited`; waiting out 60 s | any S2 phase |

| # | State | Event | Next | Action |
|---|---|---|---|---|
| T1 | S0 | `201` | S1, or S2 if already `running` | keep and time the launch tokens |
| T2 | S0 | retryable refusal | S0 | resubmit loop; admission budget plus `Retry-After` grace, then G3 with the server's refusal |
| T3 | S0 | final refusal, `401`, `426` | ended | server's words; nothing to release |
| T4 | S0 | user cancel during the `POST` | ended | G1: `DELETE` whatever the `POST` created |
| T5 | S1 | record `pending`/`assigned`/`starting` | S1 | contact; a new state starts that state's ceiling |
| T6 | S1 | record `running` | S2 | D2 attach: WebTransport when planned and playable, else WebRTC |
| T7 | S1, S2, S3, S4 | record `stopping`/terminal, or `404` | ended | G2: server's `end_reason`, `failure_code`, message; no `DELETE` |
| T8 | S1 | answer without state (`403`, `429`, `5xx`, lost body) | S1 | C5 |
| T9 | any | `401` or `426` on any request | ended | G3 at once (C4) |
| T10 | S1 | unanswered request | S1 | C6; the silence guard ends it, G3 |
| T11 | S1 | state ceiling passed | ended | G3, retryable, names the state and the last C5 answer |
| T12 | S2 | both peers connected, or `hello_ack` | S2 Decode | clock from the event's queue time (Q4) |
| T13 | S2 | decode sample of this attach | S2 Presentation | same |
| T14 | S2 | `FirstFrame` of this attach | Playing | leaves the table |
| T15 | S2 | rung budget or media ceiling passed | ended | G3 with the stage |
| T16 | S2 | video ICE interrupted, attempt, recovered | S2 | phase shows `Reconnecting`; rung and clock unchanged |
| T17 | S2 | peers lost, `1006`, `1011`, `4401`, WebTransport lost with no fallback left | S3 | schedule a reattach |
| T18 | S2 | `4500` | S3 | host-lost copy, same ladder |
| T19 | S2 | `4409` | S1 | not an attempt; wait for the record |
| T20 | S2 | `4404`, or WebTransport `session_ended` | ended | read the record once; T7 if it ended, else G3 "no longer available" |
| T21 | S2, S4 | `4410` or `taken_over` | ended | taken over; no reconnect, no `DELETE` (as today) |
| T22 | S2 | `1000` (host `bye`) | ended | wait up to 2 s for the record's end, then T7; if still live, G3 |
| T23 | S2 | WebTransport `session_not_ready` | S2 | engine retries the same token every 250 ms, 40 times at most, inside the TTL |
| T24 | S2 | WebTransport gives up (budget spent, connect failed, refused, decoder, stream lost) | S1 wanting WebRTC | engine closes WebTransport first and attaches nothing; policy reports `transport.fallback`; T6 fires at once if the record reads `running` |
| T25 | S2 | `takeover_rate_limited` on a peer | S4 | hold that peer's ICE restarts; rung and ceiling clocks pause |
| T26 | S4 | window passed | S2 | ask for that peer's offer once |
| T27 | S4 | sixth refusal on video, or `takeover_abandoned` on video | ended | G3; the session keeps running |
| T28 | S2, S4 | engine failed, codec not decodable, no engine | ended | G3, marked unplayable here |
| T29 | S3 | backoff over, mint answered | S2 Signaling | new attach epoch (Q7) |
| T30 | S3 | mint `409 session_not_reconnectable` | ended | read the record, T7 |
| T31 | S3 | mint `503`, lost body or unanswered | S3 | counts as an attempt |
| T32 | S3 | attempts spent | ended | G3 with the last close code |
| T33 | S3, S4 | any close or host loss | as the S2 row | never a `DELETE` |
| T34 | any | End, Leave, Cancel, quit, window close, sign-out | ended | G1 |
| T35 | any | iOS/tvOS backgrounding | ended | G1, bounded by the background budget; unconfirmed releases retry on return |
| T36 | any | sleep and wake (macOS lid, iOS suspend) | same state | Q1, Q2; the first act after a wake is a poll |
| T37 | ended by G3 | its record later reads `running` | ended | G5: the card and Home offer the rejoin |

T35 needs one change outside core's table. `kept_through_background` keeps a `Reconnecting` or
`Reattaching` session through the background today even when it never played. It must also
require the first frame, so every pre-play phase takes T35.

### 3. Who ends a launch

- **G1. User cancel sends `DELETE`, in every state.** End, Leave, Cancel on the loader, quit,
  window close, sign-out, the product's iOS/tvOS backgrounding of a launch, and a Press that
  replaces an abandoned launch (G4). The existing release retry and its bounds stay.
- **G2. A server end sends none.** T7, T20, T21, T22. The server already ended it.
- **G3. Every automatic give-up sends none.** Silence guard, state ceiling, rung budget, media
  ceiling, reattach or host-lost ladder spent, takeover refusals, engine failure, a codec this
  device cannot decode, `401`, `426`. The launch ends `Failed` with a card that names the stage or
  cause and says the session is still on the server.
- One function, `end_launch(End)`, is the only way out of the table, and `End::UserCancel` is the
  only variant that reaches `attempt_server_release`. Today's call sites of `fail_launch`,
  `fail_active_stream`, `end_stream_locally` and `finish_stop` before the first frame go through
  it.
- One exception is kept and named. A launch response whose `transport` this build cannot play
  (ACC-41) is undone inside the Press with a `DELETE`, as a cancelled in-flight launch is. It
  never enters the table.
- After the first frame nothing changes. A played session whose recovery is spent still releases
  as today. Whether that should become G3 too is the owner's call.

**G4. The next launch after a give-up.** Core keeps the abandoned launch (session id, app, cause,
unplayable here or not) and follows its record through the session discovery it already runs.

| Next Press | Abandoned session | Server rule (pinned contract) | Client |
|---|---|---|---|
| same game | `pending`, `assigned`, `starting`, `running` | managed-home app answers `409 home_in_use` naming it; other apps would get a second session | rejoin it by id, no `POST`. D7 holds it until `running` |
| same game, unplayable here | live | same | replace |
| different game | live | allowed if quota and capacity allow, else `409 session_quota_exceeded`, `503 capacity_exhausted`, or `home_in_use` inside a Steam family | replace |
| any | `stopping` | `home_in_use` without `reason`, or capacity | Queued Play behind it (existing wait) |
| any | terminal or `404` | none | plain launch |

Replace means the Press is the player's decision to end the abandoned session. Core sends its
`DELETE` (G1), the loader says the earlier session is closing, and the Play is sent as a Queued
Play once it has gone. Takeover is not used, since no other device holds the stream. If the
control plane cannot be reached, nothing can be done until it answers, and the Press fails with
that concrete error.

**G5. Late `running`.** While the abandoned record is live, the failure card's primary action is
Rejoin (Keep waiting while it still reads `assigned` or `starting`), with End session beside it,
and Home offers Continue playing as for any live session. When the record ends, the card falls
back to Try again.

A rejoin the server ends before a new first frame (`idle_timeout`, `client_disconnected`) shows
the could-not-rejoin card in the app's words. The server's text goes to the log (#147 item 1). A
rejoin does not carry "has played" forward.

### 4. Contact and silence

- **C1. Contact** is an HTTP status line from the control plane for any request about this
  session (poll, mint, launch, `DELETE`), whatever the status and whether or not its body could
  be read.
- **C2. Silence** is a request with no status line: DNS, connect, TLS, pin, timeout, or a reset
  before the status.
- **C3.** `ControlFailure` carries which one it was, and for silence the cause (certificate,
  unreachable, timeout). The HTTP transport reports a body lost after the status as an answer.
- **C4.** On one answer, `426` outranks `401`, which outranks a record or a `404`, which outranks
  every other status. `426` and `401` end the launch at once (T9). A `426` sends no `DELETE`, as
  the same gate would refuse it.
- **C5. An answer without state** (`403`, `429`, `5xx`, a truncated or undecodable `2xx`) changes
  no state, is not silence, publishes no problem while the launch waits, and is never
  non-retryable. The latest one is kept as the cause a ceiling reports. `Retry-After` defers the
  next poll by at most 60 s and extends no ceiling.
- **C6. Silence guard.** At least 3 unanswered requests in a row, and 45 s awake (Q1) since the
  first of them was sent. Only an answer or a wake (Q2) ends the run. The card names the cause.
  A certificate or pin failure cannot heal by waiting: two in a row end the launch as the trust
  problem, with the transport's own text.
- **C7.** After the first frame the poll's handling is unchanged, except that C5 answers no
  longer publish a non-retryable problem.
- **C8.** `start_timeout_s` is clamped to 30 s through 900 s with saturating arithmetic, so
  `u64::MAX` gives a 960 s ceiling. An older server that omits it gets 90 s.
- **C9. One problem at the end**, in this order: update required, sign in, the server's end, the
  first concrete local cause, cleanup notes. One function publishes it. An engine `Stop` failure
  or a release note appends to it and never replaces it. A record's arrival withdraws a transient
  poll problem in every phase, so a stale poll error cannot hide `entitlement_revoked`.

### 5. Deadlines, heartbeat order and queue time

- **Q1. Awake clock.** Core keeps its own. Each heartbeat adds the monotonic time since the last
  one, capped at 25 s. Every deadline in this ADR is measured on it. Before the first frame every
  control request is limited to 10 s, so a hung control plane is counted in full (a poll and a
  mint fit under the cap) while a sleep adds at most 25 s. That holds on platforms whose
  monotonic clock stops during sleep (macOS `Instant`, iOS, tvOS, Linux) and on ones where it
  does not.
- **Q2. Wake.** A heartbeat whose wall-clock step exceeds its awake step by more than 10 s is a
  wake. It clears the silence run and makes the next act a poll. It never restarts a ceiling. A
  hung request advances both clocks equally, so it cannot look like a wake.
- **Q3. One judge per heartbeat, last.** The order is: the control answer is applied, the attach
  or reattach is issued, the media queue is drained and its events applied in queue order
  (takeover notices included), then the deadlines are judged once. A terminal answer (T7, T9)
  ends the launch before the drain, and a terminal phase absorbs later events, so a `401`
  outranks a first frame on the same heartbeat. The pre-poll watchdog call stays only for S0,
  which has no id and no media.
- **Q4. Queue time.** Each drained event carries the time the engine queued it, on the clock its
  metrics already use. A rung's clock starts at the queue time of the event that entered it, so a
  blocked request cannot shorten the next rung. Because the drain runs before the judge, every
  event queued inside a budget is applied before that budget is judged. One queued up to a
  heartbeat late also wins, which is the safe side.
- **Q5.** The judge returns a verdict and does nothing else: no drain, no dispatch, no control
  request, no launch. That is what made the reverted #126 fix unsafe.
- **Q6. Id fence.** A record is applied only if its id is the session's id at that moment, and
  anything that replaces the session ends the heartbeat.
- **Q7. Attach epoch.** Each attach, reattach and fallback attach starts a new epoch. An engine
  queues no sample or first frame from a pipeline it has retired, and policy ignores samples
  observed before the epoch began. T24 routes the WebTransport fallback through the same reset.
- **Q8. Rungs come from facts, not the phase.** Signaling until both peers of this attach are
  connected, Decode until this attach has a decode sample, then Presentation. A pre-play
  `Reconnecting` therefore has the rung its facts give it, and never moves back within an attach.
- **Q9.** `check_invariants` gains one line: a live session that has not played is in exactly one
  table state with a deadline armed.

### 6. Findings

Tests: `lw` unit tests in the new `core/src/player/launch_wait.rs`, `pp` `player_policy.rs`, `fq`
a fake-quasar scenario with its offline test, `tx` a transcript in `fixtures/transcripts/`, `http`
`control_http_tests.rs`, `web` `shells/photon-web/web/*.test.mjs`, `lt` `lifecycle_torture.rs`.

| Finding | Closed by | Test |
|---|---|---|
| R1 reattach exhaustion (`4409`) during a fallback DELETEs | T19, T32, G3 | pp `a_4409_returns_to_held`; pp matrix `no_automatic_give_up_sends_delete` (state by cause) |
| R1 silence guard fires on the first failed poll after a resume | C6, Q2 | lw `a_wake_clears_the_silence_run` |
| R1 `Retry-After` counted as silence | C1, C5 | lw `retry_after_is_contact` |
| R1 hold guards bypass takeover's local-only teardown | G3 single exit, T33 | pp matrix |
| R1 stale poll error hides `entitlement_revoked` | C9, T7 | pp `a_server_end_outranks_a_stale_poll_error` |
| R2 hung control plane resets silence and skips the ceiling | Q1, Q2, C6 | lw `a_hung_control_plane_reaches_both_guards`; fq `HungControlPlane` |
| R2 watchdog judges before the poll is applied | Q3 | pp `running_on_the_deadline_heartbeat_wins` |
| R2 `running` on the last reattach inherits a spent ladder | D2, T6 | pp `running_starts_a_fresh_ladder` |
| R2 close `4500`/HostLost bypasses the hold | D1, T18, T32 | pp matrix; tx `launch-wait-host-lost.json` |
| R2 HTTP errors without `Retry-After` counted as silence | C1 | lw `any_status_is_contact` |
| R2 end-reason override replaces a mint error | C9 | pp `the_first_concrete_cause_is_kept` |
| R3 pre-first-frame ICE recovery escapes the ceiling | Q8, T16, T15 | pp `a_pre_play_reconnecting_meets_the_media_ceiling` |
| R3 `4500` on the deadline heartbeat after a takeover refusal DELETEs | T33, G3 | pp `a_4500_in_a_takeover_hold_ends_locally`; tx `signaling-takeover.json` case |
| R3 silence counted across a suspend | Q1, Q2 | lw `a_sleep_adds_at_most_the_cap` |
| R3 body truncated after the status counted as silence | C1, C3 | http `a_status_with_a_lost_body_is_an_answer` |
| R3 `start_timeout_s` of `u64::MAX` disables the ceiling | C8 | lw `an_absurd_start_timeout_is_clamped` |
| R4 normal signaling close DELETEs a held launch | T22 | pp `a_host_bye_before_the_first_frame_sends_no_delete` |
| R4 iOS/tvOS background release DELETEs a held launch | decided, not removed: #113 condition 1 makes it a user cancel (T35) | pp `backgrounding_releases_in_every_state` |
| R4 decode and presentation rungs fire while the record reads `starting` | D1, D2 | pp `no_rung_runs_before_running` |
| R4 `Reconnecting` loses its deadline after `running` | Q8, Q9 | pp; lt invariant |
| R4 a `401` is overridden | C4, C9, Q3 | pp `a_401_outranks_a_first_frame_on_its_heartbeat` |
| R4 WebTransport fallback attaches before `running` | T24 | pp `a_fallback_before_running_is_held`; web `wt.test.mjs` |
| R4 macOS `Instant` excludes sleep | Q1, Q2 | lw `a_wake_is_seen_on_either_kind_of_clock` |
| R4 lingering WebTransport session cannot be resumed | D7 (pending CN-5) | pp `a_webtransport_session_is_rejoined_over_webrtc` |
| R4 truncated `200` after first play leaves a non-retryable problem | C5, C7 | pp `a_lost_body_while_playing_is_not_a_dead_end` |
| R4 server-`stopping` fixture does not assert zero DELETEs | T7 | fq `StoppingWhileStarting` asserts none |
| #113 comment: 85 s `assigned` then 45 s `starting` | D4 | lw `each_state_has_its_own_ceiling`; fq `SlowAssignedThenStarting` |
| #126 item 1: first frame or takeover refusal queued in budget is discarded | Q3, Q4, Q5 | pp `a_first_frame_queued_in_budget_wins`, `a_refusal_queued_in_budget_arms_its_hold` |
| #126: old decode metrics re-arm the stage advance; fallback skips the reset | Q7, T24 | pp `a_retired_attach_cannot_advance_the_rung` |
| #126: pre-play `Reconnecting` with both peers stays on the Signaling budget | Q8 | pp `connected_peers_move_reconnecting_to_decode` |
| #126: failed first engine `Stop` replaces the `401`, hiding a `426` | C9 | pp `a_stop_failure_never_replaces_the_cause` |
| #126: repeated-Stop test does not check the second failure was consumed | slice 3 | that test asserts both injected failures were taken |
| #130 item 1: queued `1011` hides a buffered `4410` | close precedence `4410`, `4404`, then the rest, in the rebuild drain | unit test beside `drain_before_rebuild`; tx case |
| #130 item 2: second `/play` signaling drop strands the audio peer | **not closed**: after the first frame, audio only, no row here; stays on #130 | none |
| #130 item 3: ready frames overrun the 20 ms drain | **not closed**: engine timing, Low, no player-visible rule | none |
| #147 item 1: rejoin ended by the idle deadline shows the server's raw text | D7, G5 | pp `a_rejoin_the_server_ends_says_so_in_our_words`; fq `RejoinIdleEnd` (also gives #147 item 4 its idle end) |
| #138: lingering `host_lost` detail restarts recovery | legacy path acts on the detail only when the previous applied record did not carry it | pp `a_lingering_host_lost_detail_is_not_a_new_loss` |

#109 and #110 (merged in 0.6.8) stay true under C4 and Q8. #126 items 2 to 4 merged in #128.

### 7. Amendment 106 audit (#161)

Pinned text: `transport-webtransport.md` §Hello, last paragraph. Native is
`core/src/webtransport/session.rs` with `media_gstreamer/mod.rs`; `/play` is
`shells/photon-web/web/wt.js` with `media.js`.

| Rule | Native today | `/play` today | After this ADR |
|---|---|---|---|
| retry `hello` with the same token after 250 ms, inside the TTL and the client's budget | met: 40 retries, 10 s per attempt, 60 s connect | met: same values | unchanged (T23) |
| budget spent while live: close WebTransport, then attach WebRTC to the same session | met; close comes first | met; `stop()` resolves before the fallback | met (T24) |
| hold that attach while `assigned` or `starting`, attach at `running` | **gap**: the engine attaches the launch's signaling itself under 45 s, else policy mints and reattaches at once; neither reads `state` | **gap**: same | met by T24 and T6 |
| abandon at `stopping` or terminal | **partial**: `session_ended` stops, but a polled `stopping` goes through `finish_stop` and DELETEs | same, shared core | met by T7 |

The amendment scopes the hold to "a fresh build after a declined adoption". A client cannot tell
that case from any other launch, so the hold has to apply whenever the state is not `running`. The
0.6.8 deviation (attach at `assigned`, lean on the grace) is followed by the WebTransport fallback
today as well, and it is not acceptable to keep: with cross-transport adoption on, the early
attach is the case the amendment describes. D1 removes the deviation for both transports and both
engines, and D6 removes the grace it relied on.

### 8. Slices

Each is its own PR, green alone. `player.rs` regions shared with the `Playing` stall watchdog
(#172/#159) are `synchronize`, `drain_media_events`, the `FirstFrame`/`Recovered`/`Reattached`
arms of `apply_media_event`, `enter_reattach` and `schedule_next_attempt`, judged from those
issues' text.

| # | Slice | Files | Tests | Parallel with #172/#159 |
|---|---|---|---|---|
| 1 | C1 to C3: answered or silent | `control_http.rs`, `control/`, `player.rs` (`ControlFailure`, `map_api_error`) | http, pp mapping | yes |
| 2 | `launch_wait.rs`, pure: guards, ceilings, awake clock, wake; not wired | new `core/src/player/launch_wait.rs` | lw | yes |
| 3 | C9: one end problem; #126 Stop items | `player.rs` problem functions | pp | yes, small overlap in `set_problem` callers |
| 4 | G1 to G3: `end_launch`, abandoned launch kept, no `DELETE` on `stopping` | `player.rs` teardown, `apply_close_code`, `schedule_next_attempt`; `shell_rules.rs` | pp matrix, lt | **no**, after it |
| 5 | Q3 to Q9: heartbeat order, queue times, epochs, rungs from facts | `player.rs` (`synchronize`, `drain_media_events`, `launch_stage`, watchdog), `media_candidate.rs`, `media_gstreamer/`, `media_fake.rs`, `shells/photon-web/src/media.rs` | pp, lt, tx | **no**, strictly after it, rebased |
| 6 | D1 to D6: deferred attach, guards wired, grace deleted | `player.rs` (`attach_if_possible`, `apply_server_record`, watchdog), `session_view/loader.rs`, fake-quasar | pp, fq | **no**, after 5 |
| 7 | T23, T24: fallback through policy, both engines | `media_gstreamer/mod.rs`, `wt_media.rs`, `web/wt.js`, `web/media.js`, `player.rs` (`TransportFallback` arm) | pp, `core/tests/webtransport.rs`, web | after 6; web files are free |
| 8 | D7, G4, G5: rejoin, replace, late `running` | `player.rs` (`reattach_to`, `launch`), `session_view/launch.rs`, `lifecycle.rs`, action registry, `shells/photon` card, fake-quasar | pp, fq, snapshots | after 4 and 6 |
| 9 | T35, T36: backgrounding and wake | `session_view/lifecycle.rs`, `shells/photon/src/model/`, `player.rs` | pp per state, `life_tests` | after 6 |
| 10 | #138 and #130 item 1 | `legacy_lifecycle.rs`, `player.rs`, `media_gstreamer/mod.rs` | pp, unit, tx | yes |
| 11 | Docs: this ADR accepted, ADR-0006 decision 6 rewritten, CONTEXT.md gains "Held launch" and "Abandoned launch" | docs | none | yes |

Slices 1, 2, 3 and 10 can start now. Slice 6 is the first that changes what a player sees.

### 9. Contract needs

The design uses only routes the pinned contract (`8f35715`) defines. Each item is a question for
the protocol owner.

- **CN-1. Scope of the held attach.** `transport-webtransport.md` §Hello holds the attach only
  for the WebRTC fallback "during a fresh build after a declined adoption". `control-api.md` says
  the launch token is short-lived and the client "must connect promptly" at `assigned`.
  `schema.md` says the client "may connect" at `running`. Questions: may a client hold every first
  attach (signaling connect and `hello`) until `running`, on every launch? Does anything on the
  server or agent depend on a connect before `running`, such as `signaling_failed` or an attach
  deadline? Is an unredeemed launch token harmless? If the answer is that WebRTC must connect at
  `assigned`, S1 holds an open socket instead, T5 to T11 stand, and a close in S1 reopens without
  spending the ladder.
- **CN-2. No clock for `assigned`.** `budgets.start_timeout_s` runs "from `starting` to
  `running`". `schema.md` says `assigned` can fail when the "assign times out" and gives no
  number. What bounds `assigned`, the old runtime's exit after a declined adoption included
  (about 85 s seen)? A served value such as `budgets.assign_timeout_s` would replace D4's 300 s.
- **CN-3. A session nobody attaches to.** After a give-up the session carries on. Which clock
  ends a `running` session no client ever attached to, from when, and with which `end_reason`?
  G3's card copy and L7 need the number.
- **CN-4. Second launch of the same game.** `home_in_use` covers managed-home apps and Steam
  families. For any other app, does a second `POST /v1/sessions` create a second session? G4
  avoids the case by rejoining by id; the answer decides whether that is required or a nicety.
- **CN-5. WebRTC rejoin of a `webtransport` session.** Amendment 54 keeps a WebRTC tail as the
  client's fallback. May a client that never sent `hello` attach it, on a PyroWave session too,
  and which `transport.fallback` reason does it report? Until answered, D7's transport rule ships
  only for sessions this device launched.
- **CN-6.** Which `transport.fallback` reason does a spent `session_not_ready` budget report?
  Today Photon sends `internal`.
- **CN-7.** When does `GET /v1/sessions/{id}` answer `403` to the owner, and is that final? C5
  treats it as an answer without state.

### 10. Lab checklist

Rows that need a real host. None was run for this document.

- [ ] L1 Cold launch: the first signaling connect comes after `running`; time to first frame
      against 0.6.8 recorded.
- [ ] L2 Declined adoption with a fresh build (`assigned` about 85 s, `starting` about 45 s)
      reaches `Playing` with no card, on WebRTC and on WebTransport.
- [ ] L3 WebTransport launch with cross-transport adoption on: `hello` after `running`,
      `session_not_ready` retried, a forced fallback held and then played over WebRTC.
- [ ] L4 `running` arrives more than 60 s after the launch: the minted signaling and transport
      tokens both play.
- [ ] L5 Control plane stopped during `starting`: lost-contact card near 45 s naming the cause,
      no `DELETE` in the server log; after a restart the session is offered for rejoin.
- [ ] L6 Agent paused in `starting`: the server's `start_timed_out` arrives before the client's
      ceiling and the card carries it.
- [ ] L7 Give-up, then the same game rejoins and plays; give-up, then a different game replaces
      and plays, with exactly one `DELETE` logged.
- [ ] L8 User cancel in each of S0 to S4 gives one `DELETE` and `end_reason: user_stopped`.
- [ ] L9 macOS lid closed during `starting` for 30 s and for 10 min: no false lost-contact card.
- [ ] L10 iOS and tvOS: backgrounding in S1 and in S2 releases the session; the return shows no
      stale card.
- [ ] L11 `/play` in a browser: L3 again.
- [ ] L12 Control plane hung (process stopped, port open): give-up inside 60 s.
- [ ] L13 Takeover refusals during a rejoin: held, then played or ended locally with no `DELETE`.
- [ ] L14 Certificate changed mid-launch: the card names the certificate.

## Considered options

- **Keep attaching at `assigned` and pause the client's clocks (PR #108).** Rejected. The socket
  and engine are live during the boot, so each of their events needs a hold check (Why, 1).
- **A drain inside the watchdog, or timestamps alone.** The drain was tried for #126 and reverted
  for re-entering a relaunch mid-heartbeat. Timestamps alone leave the judge ahead of the poll.
- **`DELETE` on give-up, so the next launch starts clean.** Rejected by #113. The server owns the
  session's end (ADR-0006), and a client that lost contact is no evidence the launch failed.
- **Read the server's SSE stream for `state`.** The contract says the route is not served yet.

## Consequences

- A launch that the server is still working on is never failed by a client clock. The cost is at
  the other end: the attach starts up to one poll (500 ms) after `running`, plus a mint when the
  launch token is over 45 s old. L1 measures it.
- A given-up launch stays on the server, holding its GPU reservation and home, until the server's
  own clock ends it or the player ends, rejoins or replaces it. The card has to say so.
- Continue playing no longer relaunches by itself when the session cannot be reached. The player
  presses Launch again, which is the replace in G4.
- `LaunchStage::Admission` shrinks to S0 and `pending`. ADR-0006 decision 6 is rewritten when
  slice 11 lands, and until then its text describes 0.6.8.
