---
status: proposed
---

# Before the first frame, a launch waits on the server's session state

Before its first frame, a launch attaches nothing while the server reports the session `pending`,
`assigned` or `starting`. It attaches at `running` and ends at `stopping` or a terminal state. The
client runs no clock against the server's progress, only a guard for a dead connection and a
ceiling for a wedged server. A launch sends at most one release (`DELETE`) per session, and only
when the player cancels a session this Press created or chooses End session. Every automatic
give-up ends on this device, shows why, and leaves the session to the server. 0.6.8's one
automatic release (ACC-41) goes when this ships.

Proposed 2026-12-25 for Photon 0.6.9 (#113), revised after two reviews of this text and
three reviews of slice 1 (§7). It amends ADR-0006 decision 6 and is a separate
ADR because ADR-0006 records who owns what. The rules and the state by event grid are in
[the appendix](0007-appendix-transition-matrix.md), which is part of this decision and is what
slice 1 implements as `core/src/launch_wait.rs`.

Contract basis: seven texts. Three are in the protocol revision this branch's base pins
(`597b704`). Amendment 117 is a clarification that changes no shape, status code or server
behaviour. Amendment 118 adds `budgets.assign_timeout_s`. The amendment 111 erratum settles
what a `409` from the signaling-token mint means (its rule C14b). Four more are merged and not
yet pinned, three at protocol `ab8c4f39` and the last at `48045201`. The second erratum to
amendment 111 draws the line between this machine's attach retries and recovery (Q11). The
third says which mint failures are retried (C3) and that no recovery episode runs between the
first offer and the first media unless a trigger occurs (Q11). The erratum to amendment 117
says how a session nobody connected to ends (CN-12). Amendment 120 gives a launch an
idempotency key and says when its `POST` may be repeated (G2, CN-8); its server code has not
landed, so no server advertises it yet. §10 says which fact comes from which.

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
  The attach rule checks it itself: a waiting record read in W or A is only logged (W.15,
  A.17), so R.14 looks at the last record read and, when it is not `running`, goes to H for a
  fresh one instead of attaching.
- **D2.** At `running` the client attaches. A token is usable if it is unused and was received
  less than 55 s ago. The age is the difference of two readings of the client's own wall clock,
  so sleep counts. The server's `expires_at` is never compared with the client's clock: a client
  running 55 s fast would otherwise mint for ever and never attach. A token the server refuses
  anyway (`4401`, `auth_failed`) is replaced by a mint (A.5, A.14). The transport token is
  minted only at `running`.
- **D3.** At `stopping`, `stopped`, `failed` or a `404`, the launch ends with the server's reason
  and no release.
- **D4. Ceilings, one per state, none shared, all in awake time from the first record that
  reads that state.** `pending` keeps the admission budget. `starting` gets `start_timeout_s`
  (clamped to 30 s through 900 s, 90 s when absent) plus 60 s; the first value a `starting` read
  serves is kept. A launch with no record at all (a rejoin that has not been answered yet) gets
  30 s. So 85 s in `assigned` and 45 s in `starting` are both waited out. The server's start
  watchdog runs from the agent's start ack, so its `start_timed_out` end can arrive while the
  record still reads `assigned`, and X5 takes it in any state.

  `assigned` has two clocks, and a state this build does not know is held the same way.
  `budgets.assign_timeout_s` (amendment 118) is the sum of the three
  waits on the way out of `assigned`: assign ack, start ack and start watchdog, 110 today. It is
  an integer only while the session is `assigned` and the control plane has reached the first of
  those waits, and it is the same integer on every read. It is null before the assign is sent
  (the launch response may carry null, and it stays null while the host builds or pulls its
  image, up to 15 min today), after the session leaves `assigned`, and after a control-plane
  restart. It is absent on older control planes, which is the same as null throughout.

  Null is no bound. While it is null or absent the local ceiling applies: 300 s from the
  client's first `assigned` read. The first read that carries an integer starts one clock, and
  from then on the ceiling is that read's receipt time plus the integer plus 60 s. The 60 s is
  the client's own margin, because the control plane's work between its waits is not in the
  bound. The clock is never restarted, and a different integer later does not move it. So null
  for 200 s and then 110 is held until 370 s.

  An integer that turns null withdraws the bound, and no integer returns for that session. If
  the record still reads `assigned`, or an unknown state, the local 300 s ceiling from the first
  `assigned` read is the backstop again. That moment may already be past, and the read that
  withdrew the bound must not be the one that gives up: the ceiling cannot fire before one
  silence window, 45 s, after that read. After a control-plane restart the usual sequence is
  the integer, then null while still `assigned`, then `starting`, which has its own ceiling.

  A session still `assigned` when the bound and the client's margin have both passed is not
  failed by the server, and the contract lets the client end it with `DELETE`. Lead decision:
  the automatic give-up still does not. The launch ends locally, the card says the server is
  still preparing and offers Keep waiting and End session, and G6 turns that into Rejoin when
  the record reads `running`. The cost is stated on the card: an abandoned `assigned` session
  holds the player's quota until the player ends it or a server reap applies; the 2 min idle
  reap starts only at `running`.

  Decided in the first review of slice 1: a rejoin has no admission deadline, so a rejoin
  that reads `pending` gets 150 s from its first such read; and a served `assign_timeout_s` is
  clamped like `start_timeout_s`, to 30 s through 900 s.
- **D5. After `running`.** One media deadline of 180 s is armed by the first `running` record,
  wherever it arrives (P0.1, P2.1, H.2). It survives every return to a held state and is paused
  only by a video takeover hold. The rungs keep their sizes (signaling 30 s, decode 20 s,
  presentation 5 s). A launch gets 5 attaches and 3 closes with `4409`. After a failed attach
  the next one waits 0.5 s, doubling to 8 s. A mint wait gets 150 s. The contract tells a client
  to outlast the agent's 90 s grace on `503 agent_not_connected`, and the server's own 120 s
  idle reap then ends an unattached session first, so the player normally sees the server's
  end and this bound is the backstop. A transport-token mint that has not answered with a token
  in 10 s falls back to WebRTC.
- **D6. WebTransport** gets 15 s, or what is left of its token's 55 s if that is less, to reach
  `hello_ack`. A transport token with under 5 s of its 55 s left is not attached with at all: a
  fresh one is minted, because a handshake that cannot finish would cost the launch WebTransport
  for good. Retries of `session_not_ready` are inside the 15 s and are not counted. Past it the
  engine closes WebTransport and the launch falls back to WebRTC with a fresh Signaling rung,
  under the same media deadline.
- **D7. A rejoin** (Continue playing, the return from the background, Rejoin on a card) runs
  the same machine from `start_rejoin(id)`: state H, no record, origin `Rejoin`, one poll asked.
  It attaches the WebRTC tail to any session, `webtransport` and PyroWave included, and reports
  no fallback (amendment 117). `reattach_relaunch` goes. Keep waiting and Check again are not
  rejoins: they continue the launch that ended (G5). A rejoin wants the WebRTC tail whatever
  the record's `transport` says; a launch follows the record's until its first attach (G2).
- **D8. Asking for offers.** The kept offers live in the control plane's memory, so a restart
  loses them, and the host re-offers only when asked. An attach therefore sends `restart_ice`
  at once for each `pc` that has no live peer, as the machine's `AskForOffer` action. Amendment
  117 makes that safe on a first attach. A `pc` whose kept peer still carries media is never
  asked, because `signaling.md` says a client MUST NOT send `restart_ice` on that attach; a
  reattach that keeps a connected video peer goes straight to A, asking for audio alone if its
  audio peer did not survive. Otherwise the launch waits in W.
  W's 10 s start when the socket opens, since the engine's own dial limit is also 10 s, and
  their expiry is a counted reattach, not an end. One gap is written into the contract: an offer
  made for `restart_ice` carries none of the host's earlier candidates, so after a control-plane
  restart the connection completes only if the host can reach one of the client's candidates.
  If it cannot, the Signaling rung or the media deadline ends the launch locally with no
  release (L7). A server fix is planned for 0.6.9.
- **D9. One gate.** `server_driven_wait` is off by default. It lives in `LaunchPolicy`, is
  copied into `CandidateConfig` for both engines and into the control transport's
  configuration, and is published in `PlayerState` for the session presentation model, so every
  gated slice can read it. With it off the product behaves as 0.6.8 does. A test turns it on
  for itself. Slice 12 turns it on for everyone and deletes `BOOT_GRACE`, `boot_grace_ms`, the
  old watchdog path and ACC-41's release. The one exception is slice 11, two bug fixes for
  other issues that ship ungated (§9).

### 2. The machine

`core/src/launch_wait.rs` is sans-IO, like `core/src/webtransport/machine.rs`:
`step(state, event, clock) -> (state, actions)`, where `clock` carries awake time (Q1) and the
client's wall time (D2 only). `player.rs` turns IO into events and performs the actions. It
holds no policy. A launch enters at `start_launch(press, clock)` (P0, `Post`),
`start_rejoin(id, clock)` (D7) or `start_reconcile(press, repost, clock)` (P2, `Discover`: a
Press that meets an unconfirmed launch, G2). Two more entries continue an ended launch with its
origin unchanged, `keep_waiting` and `check_again` (G5); they are not rules, and E still absorbs
every event. (Slice 1 put the module beside `player.rs` instead of under it;
slice 7 may move it when it wires it.)

| State | Meaning |
|---|---|
| P0 Posting | `POST /v1/sessions` in flight |
| P1 Refusal wait | a retryable refusal, or a `POST` that was never sent, is being waited out |
| P2 Reconciling | a `POST` may have committed without an answer; discovery is looking for it |
| H Held | has an id; no attach may go out: no record yet, a record that is not `running`, or a fresh record owed |
| M Minting | `running`; waiting for a signaling or transport token, with backoff |
| R Ready | holds a usable token; the attach goes out on a `Tick` |
| W No offer yet | WebRTC attached and offers asked for; no host offer seen |
| A Attaching | attached; rung Signaling, Decode or Presentation; may carry a video hold |
| C Confirming | a close said the session ended; reading the record to learn which end |
| K Closing | the player cancelled while the `POST` was unresolved |
| E Ended | rejected, gave up, server end, taken over, user cancel, detached, or Playing |

`step` works in this order. Slice 1's generated matrix test fails on any pair that is missing
or matches twice, on a live state with no bounded exit, and on a cycle edge that costs nothing:

1. It updates the contact record (C1, C2) and maps to `Stale` what is not this launch's: an
   engine event from a closed epoch (Q7), and a control answer about another session than the
   launch's (Q6).
2. If a global rule names this event for this state, that rule applies. Global rules are keyed by
   event, so two never compete.
3. Otherwise the state's own rule for the event applies. A state has at most one.
4. Otherwise the state's default applies: ignore and log.
5. If the new state is C, or E other than Playing, and the old one was neither, `StopEngine` is
   added. A peer left connected would keep the server's idle reap from firing.

| Rule | Event | In | Next | Action |
|---|---|---|---|---|
| X1 | `Stale` | every live state | same | ignore; log the epoch |
| X2 | `Minor` | every live state | same | none. Audio never gates a launch (Q8) |
| X3 | `UpdateRequired` | live except K | E gave up | update required; no release (the same gate would refuse it). A session the launch has is kept as unknown and followed (G6); a Press whose `POST` went unanswered is kept to reconcile (G2) |
| X4 | `Unauthorized` | live except K | E gave up | sign in; no release. A session the launch has is kept as unknown and followed, so the Play after the sign-in rejoins it (G6); a Press whose `POST` went unanswered is kept to reconcile (G2) |
| X5 | `RecordEnded` | H, M, R, W, A, C | E server end | the server's `end_reason`, `failure_code`, message |
| X6 | `Gone` | H, M, R, W, A, C | E server end | "no longer exists on the server" |
| X7 | `TakenOver` | H, M, R, W, A, C | E taken over | no reconnect, no release (as today) |
| X8 | `PollForbidden` | H, M, R, W, A, C | E gave up | access refused, final for this account, no Rejoin (CN-7) |
| X9 | `Stateless` | H, M, R, W, A | same | contact; kept as the last answer; `Retry-After` defers the next poll, 60 s at most |
| X10 | `Cancel` | every live state | K or E | P0, P2: K. P1: E, nothing to release; after an unanswered `POST`, K, reconciling, since its session may be running. K: none. With an id: origin `Launch` gets one release; origin `Rejoin` or `Adopted` detaches with no release (G4) |
| X11 | `End` | every live state | K or E | as X10, but with an id it always releases: End session is explicit |
| X12 | `Resumed` | every live state | same; R to H | clear the silence run. Every armed deadline is at least 5 s away, and a deadline is pushed back by wakes 30 s in total at most (Q2). H needs a fresh record before any attach. R goes to H and keeps its peers. M mints now, unless a mint is in flight |
| X13 | `MintNotReconnectable` | H, R, W, A, C | C or same | a signaling-token `409` means the session has ended, whichever mint it answers, a late answer of a mint the launch has left included. H, R, W, A: C, as M.4. C: the reason becomes this one. From the transport-token route: ignored. (M has M.4 for the mint it waits on) |

The events with their payloads, the launch's data, the state rules (P0.1 through K.11), the
bound on each state, the cycle edges and the full grid are in the appendix. Actions are `Post`,
`Poll`, `Mint`, `Discover`, `Attach`, `AskForOffer`, `StopEngine`, `HoldVideoRestarts`,
`RequestVideoOffer`, `ReportFallback`, `Release`, `Detach`, `Publish` and `Follow` (G6: keep
reading the session a give-up left behind).

The path of a healthy launch is P0.1, H.1 (repeated), H.2, R.14, R.1, W.2, W.1, A.1, A.2, A.3.

### 3. Who ends a launch

- **G1. Releases.** The machine emits `Release(id)` from X10 and X11 (with an id), K.1 and
  K.6's exact branch, and from nowhere else. The matrix test asserts it. The release executor
  (today's `attempt_server_release`) owns the network retries, reports confirmed, gone, gave up
  or gated, and keeps the ids it has released for the life of the process, so one session gets
  one logical release whoever asks. End session on the card of an ended launch does not go
  through the machine, where E ignores it. It goes to the executor through the abandoned launch
  (G6, `Abandoned::end_session`): one release, asked at most once for a session id, after which
  every Play queues behind it and the card offers neither Rejoin nor End session
  (`Abandoned::released`). The launch keeps that too: Keep waiting and Check again do nothing
  once the release is out, and an end after it starts released. No session created
  means no release: P1, a refused `POST`, a `POST` never sent.
- **G2. An unanswered `POST`** (sent, then a timeout, a reset, or an unreadable `2xx`) is never
  resubmitted blind, because amendment 117 confirms a second `POST` makes a second session.
  Amendment 120 says when it may be repeated. A control plane that honours an idempotency key
  advertises `"launch_idempotency_v1": true` on `GET /v1/me`. Only where that was read before
  the launch may the client repeat `POST /v1/sessions` freely, with the same key and the same
  body. Without it, or before it has been read, a launch whose answer was lost gets one repeat
  at most. The Press carries that fact as `key_honoured`, false until the capability is read;
  it never comes from the `POST`'s own answer, since the answer is what gets lost.

  *With an honoured key.* P2 looks, and after 10 s and 3 lists with no match the `POST` goes
  again, as often as the admission deadline allows, through refusals and `Retry-After` waits
  (a refusal that made no record leaves the key free). The repeat answers `200` with the
  session as a read serves it and no tokens: P0.1 takes it, H follows it, and M mints its own
  tokens. Its `transport` may still be provisional, so until the first attach the records H
  reads say which transport the launch wants (never for a rejoin). The server echoes the key
  as `idempotency_key` on the session: a listed session is this Press's only when that equals
  the Press's key (origin `Launch`; K may release it). A same-game session without it may be
  another device's, so a guess is never adopted here: it is read as no match. If the repeat
  reads a session that already failed (an error after the insert leaves the record bound to
  the key), that is the server's end with Try again, the Press is dropped, and the driver
  makes a new key. `409 idempotency_key_reused` means the key names a different launch: the
  launch ends with that refusal and the Press is dropped with its burned key, or every later
  Play would meet the same `409`.

  *Without one* (an older control plane, which ignores the header and advertises nothing, or
  a capability not read yet). The match is a guess: same app, not in the list the Press saw,
  and `created_at` later than that list's `Date` header, so both times are the server's. A
  guess is adopted with origin `Adopted`: Cancel detaches it, End session releases it, and
  nothing releases it automatically, since another device may have launched the same game.
  K.6 on a guess ends unconfirmed and offers End session. With no match after 10 s and 3
  lists the `POST` goes again, once. That one repeat is all: if it is refused, the wait in P1
  ends the launch unconfirmed on its next `Tick`, whatever `Retry-After` said, because a
  refused repeat does not buy another. If its answer is lost too, P2 looks once more and ends
  unconfirmed. A repeat that was never written was no repeat and is sent. A launch whose
  answer was never lost is refused and retried as before, inside its admission deadline.
  If the Press has neither a good list nor a key the server honours, there is nothing to
  compare with, and the launch ends at P0.4 on a card that offers only Back: no second `POST`,
  and nothing a Check again could look for (G5).

  *What is kept.* Once a `POST` of a launch has gone unanswered, every end before a session
  is found keeps the Press (`Ended.unconfirmed`), the player's own included: P2.4, a `401` or
  `426`, a refusal of the repeat, an end in P1, and Cancel. Cancel in P1 goes to K and looks,
  and in K a refusal of the repeat, or a repeat that could not be sent, starts the same look
  instead of ending as if no session could exist (K.2 to K.4 as K.5); K.11 says it could not
  confirm and keeps the Press. A session found clears it: P0.1, P2.1, K.1 and K.6, the guess
  included. So an end leaves a Press to reconcile or a session to follow (G6), never both, and
  the session comes first. The next Play on that game, and Check again on its card, start at
  P2 (`start_reconcile`) and look before anything is sent: a Play posts once when discovery
  finds nothing, Check again never posts. An end at P0.4 keeps none, since discovery would
  have nothing to match by; that is the leftover risk on a server without amendment 120.

  *What the driver owes* (slice 7). The machine makes no key and stores no body.
  1. One key a Press, and the request body stored with it. Every repeat of that Press sends
     the same key and the stored body, after `start_reconcile` too. A new key after a `failed`
     record.
  2. A kept Press can outlive its session. Play, Cancel while the `POST` is in flight, and the
     answer is lost: K.5 keeps the Press, the lists fail, K.11 gives up at 30 s. The server
     finishes the keyed launch all the same; later that session ends and is reaped. The next
     Play reconciles, three lists find nothing, the `POST` goes with the kept key, and the
     `200` names the ended session. The machine ends as the answer says: server end, at P0.1
     (or at P2.1 when discovery still lists it). When a launch started by `start_reconcile`
     with `repost` true ends by one of those two rules on an ended record, the driver does not
     show that end: it starts a new Press with a new key at once. `Ended.rule` identifies the
     case. The machine was not changed for it, because the remedy is a new key, which only
     the driver can make.
  3. Because the stored body is identical on every repeat, `409 idempotency_key_reused` means a
     driver fault. The key then names one of the caller's sessions, untouched: the driver
     looks that session up by the key before it drops the Press, so it is followed or
     offered, not lost.
  4. A kept Press keeps the `key_honoured` value it was posted under. The driver never flips
     it for an existing Press after a control-plane upgrade: the `POST`s already sent were
     sent under the old answer.
- **G3. Automatic give-ups release nothing.** 0.6.8 has one automatic release, for a launch
  response whose `transport` this build cannot play (ACC-41). The lead decided to drop it in
  slice 12: amendment 117 lets such a build attach the WebRTC tail, which is P0.1's last branch.
- **G4. Cancel keeps today's boundary** (lead decisions). On a session this Press created,
  Cancel, Leave, quit, window close, sign-out and iOS/tvOS backgrounding release it. On a rejoin
  they detach, in every state before the first frame, as
  `cancelling_a_resume_detaches_and_never_ends_the_session` pins today for Cancel through
  `CancelPlan::detach_only`. Today a rejoin that is backgrounded or quit in `Launching` or
  `Connecting` is stopped; that becomes a detach too. Only End session releases a rejoined
  session. Leave after a takeover dismisses the card.

- **G5. Every end that is not the player's own publishes a problem**, because
  `session_view::launch::ending` shows nothing without one. Update required and sign in come
  before any Rejoin. A refusal keeps today's toast and gets no card: the toast stays until it is
  dismissed and carries the one action the refusal allows, and there is no session to rejoin or
  end.

| End | The card says | Actions | Session claimed live? |
|---|---|---|---|
| update required; sign in | as today | Update; Sign in | no claim; a session the launch had is followed as unknown (G6) |
| rejected | the server's refusal (toast, as today) | as today | none exists |
| server end with `end_reason` | keyed on `end_reason`, never on `state` and never on `failure_code`. `idle_timeout` and `client_disconnected` in the app's words: nobody connected, so the server closed it. That holds whether the record reads `stopped` or `failed` (CN-12): it is not a host fault and nothing retries it. A failure code this build does not know is ignored for classification | Try again | ended |
| server end with no reason, or `404` | "The server stopped this session before it started", or "no longer exists" | Try again | ended |
| lost contact; certificate (a launch that has a session, or P2) | the cause; "it may still be starting" | Check again, Back | unknown |
| server stalled (D4 ceiling) | still preparing on the server; while it is `assigned` it holds your quota until you end it | Keep waiting, End session | live at last read |
| could not connect (rung, media deadline, mint, ladder, no offer, `4409`) | the stage and the last error | Rejoin, End session | live at last read |
| unplayable here | the codec or engine | End session, Back | live at last read |
| takeover refused or abandoned | the host would not hand it over | Rejoin, Back | live |
| host closed (from C: a `bye`, `4404`, `session_ended`) | what the last read said | Rejoin if live, else Check again | as read |
| reconnect refused (from C: a `409` on the signaling-token mint) | the session has ended | Try again | ended, whatever a lagging read said |
| access refused (`403`) | this account cannot open this session | Back | no claim |
| launch unconfirmed (P2, or P1 after an unanswered `POST`) | could not confirm that the launch started | Check again, Back | unknown |
| launch unanswered, nothing to compare (P0.4) | could not confirm that the launch started, and there is no way to look for it from here | Back | unknown |
| not sent (P1: no `POST` was written, or each was refused) | the cause (the certificate, or no answer); nothing was started | Try again, Back | none exists |
| still running (from Check again) | the session is running on the server | Rejoin, End session | live |
| taken over | as today | Take back, Leave | on another device |

The server ends a session nobody connects to about 120 s after `running`, or 120 s after the
last failed transport (amendment 117). The card states that and shows no countdown. The rejoin
window is whatever the follow in G6 reads. That reap does not cover a session still `assigned`:
one abandoned there stays, and holds quota, until the player ends it or a reap for it applies
(D4). Its card says so.

Try again on a card of an ended session is a new launch. While the agent tears down a session
nobody connected to, its row still reads `running`, so that launch can be refused
`409 home_in_use` for some seconds (erratum to amendment 117, known edge). It is not a hard
refusal: mapped as `LaunchRetryable` (C3) it is waited out by P0.2 and P1.1, the `POST` going
again after 0.5 s doubling to 8 s, and only the admission deadline's 150 s turns it into the
server's own refusal on the toast.

Keep waiting and Check again continue the same launch. Its origin does not change, so Cancel
afterwards still releases a session this Press created and still detaches a rejoin.

- **Keep waiting** (`keep_waiting`, the stalled card only) re-enters H and follows the session
  by id, with a fresh ceiling window for the state last read: 300 s when no integer is served,
  the admission budget for `pending`. A served assign bound is not restarted. It has passed, so
  the local 300 s window applies from then on. During a long image build the server serves null,
  the stalled card recurs every 300 s, and each time it says the server is still preparing the
  session because the record last read says `assigned`, not because the client guesses. Two
  Keep waitings carry a 14 min build to `running`.
- **Check again** (`check_again`, on a card that offers it for a session) is one read by id, in
  C. `running` ends as "still running" with Rejoin offered. An end shows that end's card (X5,
  X6). A waiting state shows the stalled card again. With no record read the session stays
  unknown: the lost-contact card, quoting the last answer when there was one.
  On an unconfirmed launch with no session, Check again is `start_reconcile` with no re-`POST`.

No card offers an action that does nothing: Check again has a session to read or a Press to
reconcile, Keep waiting has a session to follow, and the invariant walks assert both on every
end. The one exception is G6's: once a session's release is out, neither goes on.

- **G6. The abandoned launch.** After a give-up core keeps the session id, app, cause and last
  known state, and follows it by id with `GET /v1/sessions/{id}`: every 5 s while its card is up
  or a Play waits on it, every 30 s otherwise. A failed read marks it unknown, never gone. The
  app is the record's: a rejoin starts with an id alone and learns its game from every record it
  reads, and the follow does the same, or "same game" below could not be told. A launch ended by
  a `401` or a `426` keeps its session too, as unknown, and it is followed once the player has
  signed in or updated; otherwise the next Play would make a second session.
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
standing. Once that release is out the session is leaving: every Play queues behind it, nothing
rejoins it or asks about it again, and its card offers no Rejoin, even if a late read still says
`running`. Before that, Rejoin becomes the card's primary action only when the follow itself
has read `running`, never on the state the launch ended with, and never for "unplayable here",
where a rejoin would fail the same way. The follow keeps what a later record lacks (the app, CN-9's
field). The release is remembered by the launch as well as by the card: `keep_waiting` and
`check_again` return nothing once it is out, so a stalled card cannot End session and then go
on to attach, and a Check again after End-and-play cannot bring Rejoin and a second End
session back. An end never leaves both this session and a Press to reconcile (G2): a session
in hand, a guess included, is what the next Play meets. Amendment 121 adds a field that says
whether a device is attached and whether it is this one. When a record carries it, the prompt
names the other device. The prompt is shown either way.

### 4. What a control answer means

- **C1. Contact** is an HTTP status line for a request about this launch, whatever the status
  and whether or not the body could be read. **C2. Silence** is a request with none: DNS,
  connect, TLS, pin, timeout, reset.
- **C3. The meaning depends on the route.** The mapping below is the only place a status
  becomes an event.

| Route | readable `2xx` | unreadable `2xx` | `403` | `404` | `409` | `429`, `5xx`, other | no status |
|---|---|---|---|---|---|---|---|
| `POST /v1/sessions` | `LaunchCreated`, for the `201` and for the `200` a repeat with the same key gets (amendment 120; no tokens) | `LaunchUnknown` | `LaunchFinal` (the contract makes it terminal here) | `LaunchFinal` | `home_in_use` whose holder is closing, or is a session this client has just seen end or left to the idle reap (its row reads `running` until the reap's `failed` report), and `home_conflict` with `reason: teardown_pending` (amendment 124): `LaunchRetryable`; `idempotency_key_reused`: `LaunchFinal`, and P0.3 drops the Press; else `LaunchFinal` | `429`: `LaunchRetryable`; a `503` that `launch_outcome` knows: as it says, `LaunchRetryable` or `LaunchFinal`; any other `5xx`: `LaunchUnknown`; any other status: `LaunchFinal`; no code: a `5xx` is `LaunchUnknown`, the rest as with one | request written: `LaunchUnknown`; else `LaunchNotSent` |
| `GET /v1/sessions/{id}` | a `Record…` event | `Stateless` | `PollForbidden`; no code: `Stateless` | `Gone`; no code: `Stateless` | `Stateless` | `Stateless` | `Unanswered` |
| signaling token | `MintToken` | `MintRetry` (the lost token is unused and expires) | `MintRetry`; M.2 ends on it; no code: `MintRetry`, and M.2 retries it | `Gone`; no code: `MintRetry` | `MintNotReconnectable`, whatever the code; no code: `MintRetry` | `MintRetry`, `503 agent_not_connected` included; M.2 retries a `429`, a `5xx` and an error with no code, and ends on any other `4xx` | `Unanswered` |
| transport token | `MintToken` | `MintRetry` | `MintRetry`; M.2 leaves WebTransport on it; no code: `MintRetry`, and M.2 retries it | `Gone`; no code: `MintRetry` | `session_not_reconnectable`: `MintNotReconnectable`; `transport_unavailable`: `MintTransportUnavailable`; any other: `MintRetry`; no code: `MintRetry` | `MintRetry` | `Unanswered` |
| `GET /v1/sessions` (P2, K) | `Found` or `NotFound` | `DiscoveryFailed` | `DiscoveryFailed` | `DiscoveryFailed` | `DiscoveryFailed` | `DiscoveryFailed` | `DiscoveryFailed` |

  Amended in the review of slice 2 (lead ruling): **an error with no readable, non-empty
  `error.code` is not the control plane's word about a session.** The contract puts a code in
  every error body, so one without is somebody else's: a proxy's `404 page not found` while the
  control plane restarts, a captive portal's page. Taken for `Gone`, one such poll would end a
  live launch as "no longer exists", and Try again would make a second session or wait 150 s on
  the first one's home. So `Gone`, `PollForbidden` and the signaling route's
  `MintNotReconnectable` each need a code; which code it is stays open. Without one the answer is
  contact and nothing more: `Stateless` on a read, and on a mint a `MintRetry` that M.2 retries,
  as the unreadable answer it is, inside the mint wait's 150 s.

  On every route `401` is `Unauthorized`. `426` is `UpdateRequired` with the code
  `client_too_old`, or with no code, since that gate can answer any request. Another code
  (amendment 125's `media_engine_too_old`, which only the `POST` gets) is a refusal of that one
  request, handled as any other `4xx` of its route. A malformed
  `Idempotency-Key` is the client's fault, `400 validation_failed`, and `LaunchFinal`.
  `Unanswered` says which request got no status line, the session read or a mint, and for a
  mint which route, so neither a read's silence in M nor that of a mint M has left lets a
  second mint out, and C counts only reads. The release route is the
  executor's and keeps today's handling, where a `426` on a release replaces a standing sign-in
  problem. Any `409` with a code from the signaling-token mint means the session has ended,
  whatever that code is (older control planes send `conflict`) and whichever mint it answers, a
  late answer of an abandoned mint included (amendment 111 erratum, C14b). M.4 takes the answer M waits on to C,
  and X13 takes a late one there from H, R, W and A, so no state's default swallows it. C reads
  for its 2 s and, with no end read, ends as "ended, Try again": one lagging `running` read must
  not offer Rejoin. The event carries its route and the session the mint was for; one for
  another session is `Stale`. The transport-token route keeps its own codes: `409
  transport_unavailable` is temporary while `assigned` and means "use WebRTC" at or after
  `running` (M.5), and a late `409` from that route is ignored: by X13 outside M, and by M.4 once
  M has turned to the signaling mint. M.2 waits `Retry-After` clamped to 0.5 s through 60 s, so
  a `Retry-After: 0` cannot spin.

  Which mint failures are retried is the machine's to decide, in M.2, from the status the
  driver passes on (third erratum to amendment 111, C17c; merged at `ab8c4f39`, not yet
  pinned). A mint is retried only on a network error, an empty or unreadable answer, a `5xx`
  or a `429`; a `4xx` with no `error.code` is an unreadable answer. A `409` means the session has
  ended. Any other failure ends that mint at once
  with no retry, and whether the client shows the session as ended or as failed is its own
  choice: on the signaling-token route the launch ends on the could-not-connect card with the
  error; on the transport-token route the launch leaves WebTransport and goes on over WebRTC,
  as M.5 does; a `404` shows the "ended" card (X6). A `401` that the client's own credential
  refresh cures is not a failure of the mint. That refresh belongs to the layer that sends
  the request (`core/src/control_http.rs`), below the mapping to events: it repeats the
  request and the machine never hears of the first answer, so it counts no mint try and no
  silence for it. Only a `401` that stands is `Unauthorized` (X4). Today's server has no
  refresh endpoint, so today every `401` stands. `MintRetry` says which route answered, and an
  answer from the route M is no longer minting on is ignored.

  On the `POST`, the driver's `launch_outcome` still says which typed refusals are retryable,
  but the waits are the machine's: P0.2's 0.5 s doubling to 8 s (or `Retry-After`) replaces
  `launch_outcome`'s 2 s to 30 s, and the admission deadline replaces the 45 s
  `CLOSING_WAIT` as what bounds a refusal that says the holder is closing. A `5xx` on the
  `POST` that is not one of the refusals `launch_outcome` knows is not a refusal: an untyped one
  is a proxy's, and the request may have reached the server; a typed one (`500 internal`) may
  have come after the session was made. It is `LaunchUnknown`, never `LaunchRetryable` and
  never `LaunchFinal`.
- **C4.** The native transport reports a body lost after the status as an answer. The browser
  transport is a synchronous XHR that reports status 0 for every send failure, so for a `POST`
  it cannot tell "never sent" from "sent" and maps both to `LaunchUnknown`. Slice 2 covers both
  transports.
- **C5.** `Stateless` changes no state, is not silence, publishes nothing while the launch
  waits, and is never non-retryable, after the first frame too.
- **C6. Silence guard.** Three unanswered requests in a row and 45 s awake since the first was
  sent. Two certificate or pin failures in a row end the launch as the trust problem. A
  control-plane restart shorter than the guard is ridden out: polls resume, a mint answering
  `503` is retried under D5, and nothing is released. H, M, P1 and P2 check both on every
  `Tick`, so a hung control plane ends a mint wait at the guard and the card names the link,
  not the mint. W and A are bounded by the media deadlines.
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
  for a sleep. Requests are limited to 10 s before the first frame, except the `POST`, which
  keeps 30 s. After any `Resumed` every armed deadline is at least 5 s away, so a rung with 1 s
  left does not expire on wake. Wakes push one deadline back by 30 s in total at most, so
  repeated stalls cannot postpone it for ever.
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
- **Q6. Id fence.** A record is an event only if its id is the launch's id. The machine holds
  the fence, not the driver: every answer about a session (the read's `404`, `403`, `401` and
  unreadable answers, a mint's token, error and `409`) carries the id it was asked for, and one
  for another session is `Stale`. Before the launch has an id (P0, P1, P2, K) it has asked for
  no session read and no mint, so every such answer is another launch's and is `Stale`: two
  late certificate failures cannot end it as the trust problem, and a late status cannot clear
  its silence run. A `401` to the `POST` or to discovery names no session and is its own.
- **Q7. Epochs count peer generations, not sockets.** Building new peers or stopping the engine
  closes the epoch. A reattach that keeps its peers (A.5) stays in it, so a first frame or a
  loss from a kept peer is current in M, R, H, W and A, never `Stale`. The engine re-arms its
  one-shot first-frame flag only when the video peer is not kept. Engines tag every event with the
  epoch, closes, takeover refusals and WebTransport retries and fallbacks included, and queue
  nothing from a pipeline they have retired. A kept video peer that connects or decodes after
  its socket dropped is alive in H, M and R as well (H.8, H.9, M.17, M.18, R.15, R.16), so R.1
  sends it straight to A. A first frame of the open epoch plays in H, M and R as it does in W
  and A, whether or not a connection or a decode was reported before it (H.5, M.8, R.7); it is
  ignored only when that epoch's peers were reported dead or it has none. A WebTransport
  connection is left with its transport: when the launch leaves WebTransport (A.14, A.15, M.2,
  M.5, M.16) its peers are dead, so the WebRTC attach keeps nothing whatever the engine says.
- **Q8. Rungs** are monotonic and come from first observations in the open epoch: Signaling
  until the video peer connects (WebRTC) or `hello_ack` arrives (WebTransport), Decode until the
  first decode sample, then Presentation. A decode sample implies the connection. Repeats change
  nothing. Audio never gates a rung and its events are `Minor` to this machine. The existing
  audio path keeps handling them. A video hold stops the rung clock and the elapsed time is
  kept.
- **Q9.** A token's age is wall time since it was received, on the client's own clock (D2).
- **Q10.** `check_invariants` gains: a live launch that has not played is in one machine state
  with a deadline armed.

- **Q11. The seam with recovery** (second and third errata to amendment 111, merged at
  `ab8c4f39`, not yet pinned).
  An attach retried before this client's first `offer` for the session is not a rebuild and
  starts no recovery episode. Those retries are this machine's alone (W.3 to W.6, W.17, the
  attach count, the media deadline); bound E never applies. `OfferSeen` (W.1) is the boundary
  and the launch keeps it until it ends (`Launch::offer_seen`). From first offer to first
  frame the machine still decides the retry (A.4 to A.8): counted, with a back-off of 0.5 s or
  more that a socket `open` does not reset, and `restart_ice` asked at once for each `pc` with
  no live peer. Recovery owns every retry after the first frame.
  Bound E does not cap the span from the first offer to the first media of a first attach
  (third erratum to amendment 111, §0 Episode, Starts; merged at `ab8c4f39`, not yet pinned).
  In that span no recovery episode runs unless a trigger occurs on that peer connection: a
  sign of media loss (amendment 110) or an actionable report (the erratum's C7, C8); then the
  episode and E start at that trigger. "No media yet" is not a sign of media loss. Otherwise
  the client's own deadline bounds the wait, here the rung budgets and the media deadline,
  not E. The machine does not contradict this and has no event for
  the trigger: before the first frame it hears of a peer's trouble only as `Minor` (a blip, or
  a recovery under way) or as `PeersLost` once the engine's recovery is spent, which A.4 counts
  as a reattach. Starting the episode and E at the trigger is the engine's recovery, and
  slice 9, which drives W and A in both engines, hands that case to it.

### 6. Constants

Every number is in the appendix with its basis and what breaks at half and at double. Only the
rung sizes, the attach count, the 60 s hold, the 0.5 s to 8 s backoff and the 85 s `assigned`
case have evidence. The rest are design values, and L1 to L19 are where they get measured.

### 7. Findings

Tests: `mx` the generated matrix test and `lw` the tests in `core/src/launch_wait/tests/`, `pp`
`player_policy.rs`, `fq` a fake-quasar scenario with its offline test, `tx` a transcript in
`fixtures/transcripts/`, `http` the transport tests, `ca` `core/src/control_answer/tests.rs`, `lg`
`core/tests/launch_gate.rs`, `web` `shells/photon-web/web/*.test.mjs`.

| Finding | Closed by | Test |
|---|---|---|
| R1 reattach exhaustion (`4409`) during a fallback DELETEs | A.8, A.4, G1 | mx; pp `no_automatic_give_up_releases` |
| R1 silence guard fires on the first failed poll after a resume | X12, C6 | lw `a_wake_clears_the_silence_run` |
| R1 `Retry-After` counted as silence | C1, X9 | lw `a_retry_after_and_any_status_are_contact_not_silence` |
| R1 hold guards bypass takeover's local-only teardown | G1, A.10 | mx |
| R1 stale poll error hides `entitlement_revoked` | C7, X5 | pp `a_server_end_outranks_a_stale_poll_error` |
| R2 hung control plane resets silence and skips the ceiling | Q2, C6 | lw `a_hung_control_plane_ends_every_state_and_releases_nothing`; fq `HungControlPlane` |
| R2 watchdog judges before the poll is applied | Q3 | pp `running_on_the_deadline_heartbeat_wins` |
| R2 `running` on the last reattach inherits a spent ladder | H.2, D5 | lw `running_arms_one_media_deadline_wherever_it_arrives_and_it_survives_a_hold` |
| R2 close `4500`/HostLost bypasses the hold | D1, A.6, G1 | mx; tx `launch-wait-host-lost.json` |
| R2 HTTP errors without `Retry-After` counted as silence | C1 | lw `a_retry_after_and_any_status_are_contact_not_silence` |
| R2 end-reason override replaces a mint error | M.16, C7 | pp `the_last_mint_error_is_kept` |
| R3 pre-first-frame ICE recovery escapes the ceiling | Q8, A.19 | lw `a_blip_keeps_rung_and_clock_and_a_closed_epoch_cannot_advance_the_rung` |
| R3 `4500` on the deadline heartbeat after a takeover refusal DELETEs | A.6, G1 | mx; tx case in `signaling-takeover.json` |
| R3 silence counted across a suspend | Q1, Q2 | lw `a_20_s_and_a_10_min_sleep_in_each_state_on_both_clocks` |
| R3 body truncated after the status counted as silence | C1, C4 | http `a_status_with_a_lost_body_is_an_answer` |
| R3 `start_timeout_s` of `u64::MAX` disables the ceiling | D4 | lw `each_waiting_state_has_its_own_ceiling_and_an_unknown_state_gets_assigneds` |
| R4 normal signaling close DELETEs a held launch | A.13, C.5 | pp `a_host_bye_before_the_first_frame_releases_nothing` |
| R4 iOS/tvOS background release DELETEs a held launch | decided, not removed: G4 | pp `backgrounding_an_owned_launch_releases_in_every_state` |
| R4 decode and presentation rungs fire while the record reads `starting` | D1, H.2 | mx |
| R4 `Reconnecting` loses its deadline after `running` | Q8, Q10 | lw `the_walks_keep_every_invariant` (Q10 on every step); torture invariant |
| R4 a `401` is overridden | X4, Q3, C7 | pp `a_401_outranks_a_first_frame_on_its_heartbeat` |
| R4 WebTransport fallback attaches before `running` | A.15, D1 | pp `a_fallback_goes_through_policy`; web |
| R4 macOS `Instant` excludes sleep | Q1, Q2 | lw `a_20_s_and_a_10_min_sleep_in_each_state_on_both_clocks` |
| R4 lingering WebTransport session cannot be resumed | D7 | pp `a_webtransport_session_is_rejoined_over_webrtc` |
| R4 truncated `200` after first play leaves a non-retryable problem | C5 | lg `a_lost_body_while_playing_is_not_a_dead_end` |
| R4 server-`stopping` fixture does not assert zero DELETEs | X5 | fq `StoppingWhileStarting` asserts none |
| #113 comment: 85 s `assigned` then 45 s `starting` | D4 | lw `each_waiting_state_has_its_own_ceiling_and_an_unknown_state_gets_assigneds`; fq `SlowAssignedThenStarting` |
| #126 item 1: an event queued in budget is discarded | Q3, Q4 | pp `a_first_frame_queued_in_budget_wins`, `a_frame_found_by_the_fence_drain_wins` |
| #126: old decode metrics re-arm the stage; fallback skips the reset | Q7, A.15 | pp `a_closed_epoch_cannot_advance_the_rung` |
| #126: pre-play `Reconnecting` with both peers stays on Signaling | Q8 | lw `a_blip_keeps_rung_and_clock_and_a_closed_epoch_cannot_advance_the_rung` |
| #126: failed engine `Stop` replaces the `401`, hiding a `426` | C7 | pp `a_stop_failure_never_replaces_the_cause` |
| #126: repeated-Stop test does not check the second failure | slice 7 | that test asserts both injected failures were taken |
| #130 item 1: queued `1011` hides a buffered `4410` | the rebuild drain reads both the queued close and the socket inside its window, then ranks `4410`, `4404`, the rest | unit beside `drain_before_rebuild`; tx |
| #130 items 2 and 3 | **open**: after the first frame and engine timing; they stay on #130 | none |
| #147 item 1: rejoin ended by the idle deadline shows raw server text | G5 row 3, D7 | pp; fq `RejoinIdleEnd` |
| #147 items 2 and 3 | **open**: test gaps in `adopt_end_reason`; they stay on #147 | none |
| #138: lingering `host_lost` detail restarts recovery | the legacy path raises `LegacyHostLost` only when the previous record did not carry the detail; H.4 keeps it D1-safe | pp `a_lingering_host_lost_detail_is_not_a_new_loss` |

**First review of this ADR.** All 22 findings were checked against the code and the contract. None
is rejected.

| # | Finding | Closed by |
|---|---|---|
| 1 | no state for the first mint | M, with an outcome for every answer (M.1 to M.5, M.16) |
| 2 | five fast `503`s spend the ladder in 15.5 s | mints are bounded by time, 150 s; M.2 keeps the error |
| 3 | unbounded `4409` cycle | A.8: fresh record required, three per launch, one media deadline (D5) |
| 4 | takeover is not a complete state | a video hold is an overlay on A (A.10, A.11, A.19); audio is `Minor` (Q8) |
| 5 | slow `session_not_ready` loses to the Signaling rung | D6; stale events are X1 |
| 6 | universal DELETE is unprovable | G1, G2, K |
| 7 | Cancel on a rejoin would end a game | G4, X10 |
| 8 | replacement can destroy another device's game | G6: nothing released without the player's answer |
| 9 | discovery cannot implement the wait | G6: follow by id, unknown is not gone, bounded |
| 10 | suspend still consumes deadlines | Q1, Q2 |
| 11 | an in-budget frame can disappear | Q3 fence, M.8, R.7 |
| 12 | #161 audit overstated | §8 corrected; D6 bounds retries by the token's age |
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

**Second review of this ADR.** All findings were checked and none is rejected. Its mechanical check
passed and was run again on this revision (appendix, last section).

| # | Finding | Closed by |
|---|---|---|
| H1 | a client clock 55 s fast can never launch | D2, Q9, R.14: token age on the client's clock; `expires_at` is not compared |
| H2 | a first frame from kept peers is lost in W, or in H after a wake | Q7; W.10 to W.13, H.5, H.6; R.1 sends a kept live peer straight to A |
| H3 | H can be entered with no deadline | D4 no-record and unknown-state ceilings; D5 arms on every first `running`; `start_rejoin` (D7) |
| H4 | discovery guesses, then releases | G2: a guess is `Adopted` and never released automatically; K.6; P0.4 |
| H5 | W's limit starts before the socket is open and ends the launch | W.2, W.17: timed from `SocketOpen`; expiry is a counted reattach |
| M1 | `restart_ice` on kept peers breaks `signaling.md` | D8, R.1 |
| M2 | entries to E or C leave the engine running | step order 5 |
| M3 | M checks neither trust nor silence | M.16, C6 |
| M4 | a failing transport mint never falls back | M.16, D5 |
| M5 | the `4409` cap has no backoff | D5, A.8, R.14 |
| M6 | `End` in E is ignored but cards offer it | G1 |
| M7 | K.7 and K.11 disagree | K.11 |
| M8 | the gate does not reach every slice | D9, §9 |
| M9 | `assign_timeout_s` mixed wall and awake time | D4 |
| also | the 120 s mint bound ties the server's idle reap | D5: 150 s, the server's end comes first |
| also | "rejected" has no card | G5: the toast is justified there |
| L | `step` needs two clocks; payloads unspecified | §2; appendix, Events |
| L | attach count could pass 5 | checked in M.16 and R.14 only |
| L | X12's floor has no cap | Q2, X12 |
| L | gate wording differed between D9 and §9 | D9, §9 |
| L | slice 7 too big | §9: split into 7 and 8 |
| L | P0 has no `Tick` rule | P0.6 |

**First review of slice 1.** The gate seat confirmed the structure with its own parser
(12 and 100 rules, 517 pairs, 197 explicit, no double, no grid mismatch) and 60,000 random walks
with no invariant broken, and found these. None is rejected. Tests are in
`core/src/launch_wait/tests/`.

| # | Finding | Closed by | Test |
|---|---|---|---|
| H1 | a null `assign_timeout_s` for 200 s then 110 gave up at 200 s; a later integer replaced the bound | D4, H.1: one bound, set at the first integer, clocked from its receipt, withdrawn by a null after it (amendment 118) | `an_assign_bound_runs_from_the_first_read_that_serves_it_and_is_never_replaced` |
| H2 | a kept video peer with a dead audio peer was asked for nothing | D8, R.1 | `a_kept_video_peer_with_dead_audio_asks_for_audio_only` |
| H3 | a rejoin never learned its app, so Play on the same game asked to end it | G6, H.1, H.2 | `a_rejoin_learns_its_game_from_the_record` |
| M1 | a signaling-mint `409 conflict` was retried; one lagging `running` read in C offered Rejoin | C3, M.4, C.1, C.2, C.5 | `a_signaling_mint_409_means_the_session_ended_whatever_a_lagging_read_says` |
| M2 | "the server ends it in about 2 min" is false for `assigned` | D4, G5, Consequences | text |
| M3 | after End-and-replace a late `running` still rejoined or asked again | G6 | `end_and_replace_asks_first` |
| M4 | a `401` or `426` kept no session, so the next Play made a second one | X3, X4, G6 | `a_401_or_a_426_keeps_the_session_to_follow_after_sign_in` |
| M5 | after a host `bye`, four `running` reads ended as unknown | C.5: as the last read | `a_close_that_said_ended_is_confirmed_by_the_record_and_releases_nothing` |
| M6 | slice dependencies were incomplete and some rules had no owner slice | §9 | text |
| L | a refusal was lost behind an unsent `POST` | P1.1, `last_refusal` | `a_refusal_survives_a_post_that_could_not_be_sent` |
| L | P2.2 could send a `POST` after the admission deadline | P2.2 | `no_post_goes_out_after_the_admission_deadline` |
| L | M.16 quoted a poll's `502`; an old `502` reached a Decode card | C7: `mint_error`, and a record withdraws `last_answer` | `a_card_quotes_the_last_mint_error_and_no_withdrawn_poll_error` |
| L | M.5 and M.16 minted although a launch token was usable; M.5 reported no fallback | M.5, M.16 | `a_usable_launch_token_is_used_when_the_transport_mint_is_given_up` |
| L | a 54.5 s old transport token attached with 500 ms to connect | D6 | `a_transport_token_with_under_5_s_left_is_not_attached` |
| L | agent-side `session_ended` with a lagging record read "live" at once | C.1 | as M5 |
| L | stale text: the module path, the missing `Follow`, "120 s" | §2, §7 | text |
| decided | a late signaling-mint `409` outside M fell to a state's default | X13, a thirteenth global rule (C14b) | `a_late_signaling_mint_409_ends_the_wait_in_every_state_that_has_a_session` |
| also | nine mutants survived the 54 tests | pinned, one test each | H.7 order, X12 certificate count, W.1 milestone, D2 at 55 s, P1.1 with no refusal, W.3 backoff, A.10 across a hold, W.13, the follow's last read |

**Second review of slice 1.** One High, three Medium, eight Low and ten surviving mutants. None
is rejected. The structure after it: 13 global and 106 state rules, 517 pairs, 208 explicit, 309
default, no double.

| # | Finding | Closed by | Test |
|---|---|---|---|
| H1 | a kept video peer's connection or first decode had no rule in H, M or R, so R.1 rebuilt a live peer | Q7; H.8, H.9, M.17, M.18, R.15, R.16 | `a_kept_peer_that_connects_after_its_socket_dropped_is_alive_in_h_m_and_r` |
| M1 | a key the server does not echo let P2 send a blind second `POST` | G2, P0.4: a key counts only on a server known to honour it | `a_key_the_server_may_not_honour_is_not_a_reason_to_post_again` |
| M2 | Keep waiting and Check again had no entry | G5; `keep_waiting`, `check_again`, C.1, C.2, C.5 | `keep_waiting_goes_on_with_the_same_launch_and_a_fresh_window`, `check_again_reads_once_and_shows_the_card_for_what_it_read` |
| M3 | Rejoin was primary on the state the launch ended with, and for "unplayable here" | G6 | `rejoin_is_primary_only_once_the_follow_has_read_running` |
| L1 | M.4 took a late transport-route `409` for the signaling mint's | C3, M.4 | `a_late_transport_409_after_m_turned_to_the_signaling_mint_is_ignored` |
| L2 | a late `404`, `401`, mint token or mint error from another session was the launch's | Q6 | `an_answer_about_another_session_is_not_this_launchs` |
| L3 | closes, takeover refusals and WebTransport events carried no epoch | Q7 | `a_close_a_refusal_or_a_fallback_from_a_closed_epoch_is_stale` |
| L4 | `Retry-After: 0` on a mint retried at once | C3, M.2 | `a_mint_retry_after_waits_half_a_second_at_least_and_a_minute_at_most` |
| L5 | End session on an ended launch's card had no single release | G1, G6 | `end_session_on_an_ended_launchs_card_releases_once` |
| L6 | no slice created the gate | §9: slice 2 | text |
| L7 | this text cited commits of its own branch | removed | text |
| L8 | a `401` in P2 kept nothing, so the next Play could post twice | G2, X3, X4, `start_reconcile` | `an_unconfirmed_launch_is_reconciled_before_any_new_post` |
| also | ten mutants survived | pinned | X12's floor in admission, M's fallback, W's no-offer wait and K's cap (`a_wake_floors_every_deadline_it_can_reach`); W.17 backoff; M.2's cap; P1.1's order; R.2's spent token; the assign bound on `pending`; `attached` kept by the follow |

**Third review of slice 1.** No Critical and no High; five Medium, eight Low and the seam with
recovery. Its parser found no mismatch between the appendix and the code over 517 pairs. None
is rejected.

| # | Finding | Closed by | Test |
|---|---|---|---|
| M1 | three ends showed Check again with nothing to check: P0.4 with nothing to compare, and both ends of P1 | G5: P0.4's card offers Back; P1's says nothing was sent and offers Try again | `a_card_never_offers_an_action_that_does_nothing` |
| M2 | Keep waiting and Check again forgot that the session's release was out | G1, G6 | `a_released_session_is_not_followed_or_rejoined_again` |
| M3 | nothing pinned P2.1's origin: a keyed Press with a guessed match could release another device's session | G2, P2.1 | `only_an_exact_match_of_a_keyed_press_is_this_presss_session` |
| M4 | four mutants survived: H.8 and R.16 as no-ops, P2.2 without `repost`, `nobody_connected` read from the failure code | pinned | `a_kept_peer_that_connects_after_its_socket_dropped_is_alive_in_h_m_and_r`, `an_unconfirmed_launch_is_reconciled_before_any_new_post`, `nobody_connected_is_read_from_the_end_reason_never_from_the_failure_code` |
| M5 | the re-`POST` count was bounded only by the admission deadline: up to 14 | G2: one a launch unless the server honours the key | `an_unanswered_post_goes_again_once_a_launch_at_most` |
| L1 | the Press was kept only for ends in P2 | G2 | `a_press_is_kept_until_its_session_is_found` |
| L2 | R could attach while the last record read was waiting | D1, R.14 | `no_attach_goes_out_while_the_last_record_read_is_not_running` |
| L3 | `assign_timeout_s: 0` was a 30 s bound | D4: zero is no bound | `an_assign_bound_of_zero_is_no_bound` |
| L4 | with no session yet, a late answer about one could end the launch or clear its silence run | Q6 | `before_a_launch_has_a_session_no_answer_about_one_is_its_own` |
| L5 | every `Resumed` in M sent a mint, one in flight or not | X12 | `a_wake_does_not_add_a_second_mint_to_the_one_in_flight` |
| L6 | H.5, M.8 and R.7 dropped a current-epoch frame that no connection or decode preceded | Q7 | `a_frame_of_the_open_epoch_plays_without_a_connection_reported_first` |
| L7 | the card could not ask whether the release was out | G1: `Abandoned::released` | `a_released_session_is_not_followed_or_rejoined_again` |
| L8 | this section named ten tests under names they do not have; §9's needs and its last column were wrong for slices 2 to 5 and 11; the appendix said the admission deadline is never re-armed; two replaced waits and the proxy `502` were unsaid | §7, §9, C3, the appendix | text |
| seam | the first offer was not remembered, so a launch after A.5 equalled one that never saw an offer | Q11, W.1 | `the_first_offer_is_remembered_until_the_launch_ends` |
| ruling | which mint failures are retried | C3, M.2 | `a_signaling_mint_is_retried_only_where_a_retry_can_help` |

**After the third review: three texts signed the same day.** The erratum to amendment 117 and
the second and third errata to amendment 111 are applied as contract facts (CN-12, CN-13, Q11,
C3). The machine already read both forms of the idle reap's end as one; what was added is the
erratum's sequence and its known edge, `try_again_during_the_reaps_teardown_waits_out_home_in_use`
and the last part of `failed_idle_timeout_is_the_same_end_as_stopped_idle_timeout`. The Press's
`key_echoed` became `key_honoured`, for what amendment 120 makes it mean.

**Final review of slice 1.** Merge, with two Medium and five Low, and amendment 120 signed the
same day. The matrix is unchanged: 13 global and 106 state rules, 517 pairs, 208 explicit.

| # | Finding | Closed by | Test |
|---|---|---|---|
| M1 | a lost `POST`, its repeat refused, and the wait in P1 sent it again: 21 repeats in 140 s | G2, P0.2, P1.1: one repeat, and a refusal buys no other | `a_refused_repeat_does_not_buy_another` |
| M2 | Cancel in P1, or a refusal in K, after an unanswered `POST` ended with no look, no note and no Press | G2; X10, K.2 to K.5, K.11 | `leaving_after_an_unanswered_post_looks_for_its_session` |
| L3 | a poll's silence in M let a second mint out | C3, M.3: `Unanswered` says which request | `a_reads_silence_does_not_free_the_mint` |
| L4 | a guess taken left both a Press and a session | G2, G6, K.6 | `a_guess_taken_leaves_no_press_beside_it` |
| L5, L6 | peers stayed alive after WebTransport was left in M; three mutants on the same lines survived | Q7 | `leaving_webtransport_leaves_its_peers` |
| L7 | this text's X3 and X4 rows lagged the appendix | §2 | text |
| 120 | the `200` of a repeat may carry a provisional `transport` | G2, D7, H.1, H.2 | `the_record_says_which_transport_until_the_first_attach` |
| 120 | a repeat's `200`, with a live session or a failed one | G2, P0.1, K.1 | `a_repeat_answered_200_follows_the_session_and_mints_its_own_tokens` |
| 120 | `409 idempotency_key_reused` | G2, P0.3, K.3 | `a_reused_key_is_burned_and_the_press_is_not_kept` |
| 120 | a guess must not be adopted where the key is honoured | G2, step order 1 | `a_guess_is_no_match_where_the_server_honours_the_key` |
| re-check | the silence of a mint the launch had left freed the mint in flight; C.4 counted a mint's silence as a read | C3, M.3, C.4: the silence names its route | `the_silence_of_a_mint_the_launch_left_does_not_free_the_mint_in_flight`, `confirming_counts_reads_of_the_record_only` |
| re-check | a kept Press whose keyed session has ended and been reaped | G2, driver's duty 2 | `a_kept_press_whose_session_has_ended_ends_at_p0_1_for_the_driver_to_start_afresh` |

### 8. Amendment 106 audit (#161)

Pinned text: `transport-webtransport.md` §Hello. Native is `core/src/webtransport/session.rs`
with `media_gstreamer/mod.rs`. `/play` is `shells/photon-web/web/wt.js` with `media.js`.

| Rule | Native today | `/play` today | After |
|---|---|---|---|
| retry `hello` with the same token after 250 ms | met | met | unchanged |
| inside the token's TTL | **gap**: the handshake has no expiry input; 40 retries, bounded by 60 s | **gap**: 40 attempts (39 retries); the 60 s is checked only when a retry is scheduled, so the last attempt can pass it | D6: the token's receipt time and one deadline in both |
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

Every slice that changes behaviour reads D9's gate, except slice 11. Tests turn the gate on for
themselves; from slice 10 the torture and offline suites run both ways. Slice 12 flips the
default and deletes. "Needs" is a semantic dependency. The last column is the file conflict
with the `Playing` stall watchdog (#172/#159), judged from those issues' text: `synchronize`,
`drain_media_events`, the frame and recovery arms of `apply_media_event`, `enter_reattach`,
`schedule_next_attempt`.

| # | Slice | Gate read from | Needs | Before #172/#159 merges? |
|---|---|---|---|---|
| 1 | `launch_wait.rs` from the appendix: `step`, clocks, constants, the generated matrix test. Not wired | none | none | yes |
| 2 | Creates D9's gate, `server_driven_wait`, off by default, and copies it into `CandidateConfig` and `PlayerState`, so slices 3 to 6 have something to read. C3, C4, C5: route answers, lost bodies, sent or not sent, the response's `Date`, both transports, each answer carrying the session id it was asked for (Q6). Parses `budgets.assign_timeout_s` (int or null) and the CN-8 and CN-9 fields when a server sends them, and reads `launch_idempotency_v1` from `GET /v1/me` (amendment 120; until it is read the answer is no), says on `Unanswered` whether a read or a mint was silent and on which route, and maps the `409 home_in_use` of a holder the client knows is ending to `LaunchRetryable` (G5) | transport configuration; the new fields are data | none | transport side yes; it also edits `core/src/player.rs` (the gate's field in `LaunchPolicy` and `PlayerState`), additive lines that are rebased over the watchdog's |
| 3 | Plumbing, no policy: event queue times (Q4), epochs as peer generations (Q7), clock mapping | `CandidateConfig` | 2 | engine side yes; `drain_media_events` after |
| 4 | WebTransport inputs: transport-token route, token receipt time and one deadline in both handshakes, native close codes, `connect_timeout` | `CandidateConfig` | 2 | yes |
| 5 | Suspend evidence from the shells into core (Q1), and Q2's detection of a discontinuity in the driver's clock | `PlayerState` | 1, 2 | shell side yes |
| 6 | G5, G6 in the session presentation model: outcome cards, follow by id, Rejoin, End session, End-and-replace, Queued Play rules, and the Keep waiting and Check again buttons (wired to the machine's entries in slice 7); C7's one problem at the end; CN-9's device in the prompt | `PlayerState` | 1, 2 | `session_view` and shell yes |
| 7 | Driver, part 1: Q3 heartbeat order; P0, P1, P2, K and H; G1 to G4; `start_reconcile`, `keep_waiting` and `check_again`; amendment 120 on the `POST`: one key a Press (16 to 64 characters of `A-Za-z0-9_-`), the same key and the stored body on every repeat, a new key after a failed record, `key_honoured` set on the Press from slice 2's capability, and `exact` set when a session's `idempotency_key` equals the Press's; G2's four driver duties, the new Press after a reconcile that reads an ended session (duty 2) among them; Q10 in `check_invariants` | `LaunchPolicy` | 1, 2, 3, 5, 6 | **no** |
| 8 | Driver, part 2: M, R and C | `LaunchPolicy` | 3, 4, 7 | **no** |
| 9 | Driver, part 3: W and A, holds, reattach, fallback through policy in both engines, D7 | `LaunchPolicy`, `CandidateConfig` | 3, 4, 8 | **no** |
| 10 | Backgrounding and quit per state and origin; `kept_through_background` needs the first frame | `LaunchPolicy` | 7, 9 | **no** |
| 11 | #138 and #130 item 1. Not gated: two fixes for other issues | none | none | **no**: both edit `core/src/player.rs` (`apply_server_record`, the rebuild drain) |
| 12 | Flip the gate; delete the old path and ACC-41's release; ADR accepted; ADR-0006 decision 6 and CONTEXT.md | all | all | **no** |

Slices 3, 4 and 5 need 2 because each reads the gate that slice 2 creates.
Slice 7 needs 3 because Q3's fence, Q4's queue times and H.5's kept-peer frame all read epochs.
Slice 8 needs 3 for the same fence in R and 4 for the transport-token route M mints on. Slice 10
covers every state, so it needs 9.

Between slices 7 and 9 the driver does not drive every state: with the gate on, R can reach a W
or an A that nothing steps. Decided: until slice 9 the gate is switched on in tests only. A
driver that meets a state it does not drive yet ends the launch locally, with a visible failure
and no `DELETE`, and a test pins that in each of slices 7 and 8.

Slice 6 comes before 7 so that a give-up always has somewhere to land. Slice 4 comes before 9
so that neither engine still attaches a fallback itself when the grace goes. Slice 6 is the
first whose code a player could see, and only with the gate on.

### 10. Contract needs

Answered by seven texts, all merged. The base pins amendment 117, amendment 118 and the
amendment 111 erratum. The second and third errata to amendment 111 and the erratum to
amendment 117 are merged at `ab8c4f39`, and amendment 120 at `48045201`; none of those four is
pinned yet. The From column says which.

| # | From | Answer | Rule it sets |
|---|---|---|---|
| CN-1 | 117 | Hold every first attach (signaling connect and `hello`) until `running`, on every launch. Nothing waits for a client. The control plane keeps the host's offers for the first attach. An unredeemed token is harmless. `409 transport_unavailable` from the transport-token route is temporary while `assigned`; ask again at `starting` or `running` before giving up on WebTransport | D1, D2, M.5. The open-socket alternative is dropped |
| CN-10 | 117 | A late attach asks for offers with `restart_ice` for each `pc`, at once. After a control-plane restart that offer lacks the host's earlier candidates (known gap, fix planned for 0.6.9) | D8, R.1, W.17 |
| CN-2 | 117; `assign_timeout_s`: 118 | No single clock for `assigned`: assign ack 10 s, start ack 10 s, then the 90 s start watchdog, which is armed at the start ack. Before those, an image build or pull of up to 15 min. `start_timeout_s` runs from the start ack. `budgets.assign_timeout_s` (integer or null; absent on older control planes, the same as null) is the sum of those three waits, 110 today, and the control plane's own work between them is not counted. It is an integer only while the session is `assigned` and the first wait has been reached, the same on every read; null before the assign is sent, after the session leaves `assigned`, and after a control-plane restart. Null is no bound: an integer that turns null withdraws it, and no integer returns for that session. Zero is read as null (the decode on this base does the same, and the machine does it again by itself). The server runs no fourth clock: a session still `assigned` past the bound is not failed by it, and the client may stop waiting and `DELETE` | D4. One clock from the first read that carries an integer, never restarted or moved, plus the client's 60 s margin. While null or absent, and again after a withdrawal, the local 300 s ceiling from the first `assigned` read; after a withdrawal not before 45 s from the read that withdrew it. The automatic give-up does not `DELETE` (lead decision) |
| CN-11 | 111 erratum, C14b | Any `409` from the signaling-token mint means the session has ended, whatever its code (older control planes send `conflict`), whichever mint it answers, a late answer of an abandoned mint included. The transport-token route keeps its own codes | C3, M.4, C.5 |
| CN-3 | 117 | The agent's idle reap ends an unattached `running` session after 120 s, from `running` or from the last failed transport: `stopped`, `end_reason: idle_timeout`, no message. It may later be served as `failed` | G5 keys on `end_reason` |
| CN-12 | erratum to 117 (merged at `ab8c4f39`, not yet pinned) | A session that no client's media transport ever connected to, ended by the agent's idle reap, ends `failed` with `end_reason: idle_timeout`, `failure_code: client_never_connected` and the error text `idle: transport never established` in `error_message`. The agent sends no `stopping`; the row reads `running` during the teardown. An older agent still stores `stopped`, with its text in `state_detail`. Known edge: a launch during that teardown is refused `409 home_in_use` until the `failed` report | X5, G5, G6: the two forms are one end. The machine, the follow and the cards key on `end_reason`, never on `state`; `failed` with `idle_timeout` is not retried and is not a host fault; an unknown failure code is tolerated on every path. A Try again that meets the `409` waits it out (P0.2, P1.1), mapped by slice 2 |
| CN-13 | third erratum to 111 (merged at `ab8c4f39`, not yet pinned) | A mint is retried only on a network error, an empty or unreadable answer, a `5xx` or a `429`; any other failure that is not a `409` ends at once; a `401` the client's credential refresh cures is not a failure of the mint. From the first `offer` until the first media no recovery episode runs unless a trigger occurs; "no media yet" is not a sign of media loss, and the client's own launch or first-frame deadline bounds that wait, not E | C3, M.2, Q11 |
| CN-4 | 117 | A second `POST` creates a second session. Only quota and capacity limit it | G2, G6: rejoin by id is required |
| CN-5 | 117 | Any client may attach the WebRTC tail without a `hello`, PyroWave included. A client that cannot use WebTransport asks for `webrtc` and reports nothing | D7, G3 |
| CN-6 | 117 | A passed connect deadline or a spent `session_not_ready` budget reports `connect_timeout` | A.15, slice 4 |
| CN-7 | 117 | The session read never answers `403` to the owner. It is final for that account | X8 |
| also | 117 | An early `hello` gets `session_not_ready` only while its token is valid, then `auth_failed` | D6, A.14 |

The amendment 111 erratum also has C17d: a rebuild not attached within 26 s is abandoned and a
fresh one chosen, until 118 s. It is after the first frame and not part of this unit.

Amendment 117 also states what this ADR already leaned on: tokens live 60 s and are minted at
`running`, and the idle clock of a never-attached session is the same 120 s as the one from a
failed transport (CN-3).

Decided as an additive amendment and not merged: a host signal that video is being produced,
which no rule here reads. The defaults below hold
until a server sends the field, and the served field replaces them when present.

- **CN-8. Idempotency key on `POST /v1/sessions`** (amendment 120, merged at `48045201`, not
  yet pinned; the server code has not landed). `GET /v1/me` advertises
  `"launch_idempotency_v1": true`. The header is `Idempotency-Key`, 16 to 64 characters of
  `A-Za-z0-9_-`; a malformed one is `400 validation_failed`. One key a Press, the same for
  every repeat of that Press, a new one after a `failed` record. The same key and body answer
  `200` with the session and no `signaling`; a different body answers
  `409 idempotency_key_reused`; two overlapping requests with one key make one session, one
  answered `201` and the other `200`. A keyed launch finishes on the server even if the client
  disconnects after the insert. The key is echoed as `idempotency_key` on session bodies and
  lives as long as the session record. An older control plane ignores the header and
  advertises nothing. Slice 2 reads the capability and the echoed key. The machine's part is
  built (G2): free repeats and no adopted guess
  where the key is honoured, one repeat where it is not, the burned key, the wanted transport
  read from the record. The driver's part is slice 2 (the capability) and slice 7 (the key,
  the stored body, `exact`).
- **CN-9. An "attached" and "this device" field on the record** (amendment 121, signed after
  this section was written, not yet pinned). Every session read may carry
  `attachment: { attached, this_device }`, each a boolean or null; null or absent is unknown. It
  is for display only and never a reason to stop or reap a session. With it, the
  End-and-replace prompt names the other device. Without it, the prompt asks all the same.

Three more amendments were signed after this section and are not yet pinned. None changes a
rule of the machine. Amendment 123: where the host and the control plane both have
`idle_reap_stopping_v1`, the session of CN-12 reads `stopping` with `idle_timeout` during its
teardown and `failed` with the code after it, so CN-12's known edge is closed there; and a
`409 home_in_use` whose holder is `stopping` carries `Retry-After`. Amendment 124: a session
reads `stopping` for at most 125 s, then `stopped`; a home its host has not let go of after that
answers `409 home_conflict` with `reason: teardown_pending`, which clears by itself. Amendment 125:
`426 media_engine_too_old` refuses one launch and is not `client_too_old`.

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
- A given-up launch stays on the server until the server ends it or the player ends, rejoins
  or replaces it. A `running` session nobody attaches to is reaped in about 2 min. A session
  abandoned while still `assigned` is not: it holds the player's quota until the player ends it
  or a reap for it applies. The card says which.
- Continue playing no longer relaunches by itself when the session cannot be reached, and a
  different game never ends an abandoned session without asking.
- Nothing changes for a player until slice 12, apart from slice 11's two fixes. Until then
  ADR-0006 decision 6 describes the product.
