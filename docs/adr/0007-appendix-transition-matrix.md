# ADR-0007 appendix: the launch-wait transition matrix

Part of [ADR-0007](0007-launch-wait-follows-server.md) and the specification slice 1 implements as
`launch_wait::step`. Section letters (`D`, `G`, `C`, `Q`, `CN`) refer to the ADR.

## Shape

```text
start_launch(press, clock)             -> (P0, [Post])
start_rejoin(id, clock)                -> (H with no record, origin Rejoin, [Poll])
start_reconcile(press, repost, clock)  -> (P2, [Discover])
step(state, event, clock)              -> (state, actions)
keep_waiting(ended launch, clock)      -> (H on the state last read, [Poll])
check_again(ended launch, clock)       -> (C, [Poll])
```

Every entry point reads the clock: the admission deadline, the ceilings and C's window start
there. The last two continue an ended launch with its origin unchanged (G5); they are entries,
not rules, and E still absorbs every event.

`clock` is `{ awake_ms, wall_ms }`. Deadlines use `awake_ms` (Q1, Q2). `wall_ms` is the client's
own wall clock and is read for one thing, a token's age (D2). `step` does no IO.

`step` applies, in order: the `Stale` mapping (an engine event from a closed epoch, and a control
answer about another session than the launch's), the reading of a guessed match as `NotFound`
for a Press whose key the server honours, and the contact update; the global rule for this
event in this state, if any; else the state's rule; else the state's default; then `StopEngine`
if the launch has just entered C, or E other than Playing.

## The launch's data

Kept across states:

| Field | Meaning |
|---|---|
| `origin` | `Launch` (this Press created it), `Rejoin`, or `Adopted` (a guessed discovery match, G2) |
| `id`, `app` | the session, once known |
| `want` | `WebTransport` or `WebRTC`. Set by the answer that first names the session, and until the first attach by each record H reads, since the `200` to a repeated `POST` may carry a provisional `transport` (amendment 120); never for a rejoin, which wants the WebRTC tail. Becomes `WebRTC` for good at A.15, M.2, M.5 or M.16's 10 s, and no record brings WebTransport back |
| `tokens` | signaling and transport, each `{ value, received_wall_ms, used }`. Usable: unused and under 55 s old. A transport token must also have 5 s of that left (D6) |
| `wt_fresh_token_used` | set by A.14, once per launch |
| `attaches`, `closes_4409`, `refusals` | counters with limits 5, 3 and 5 retries (the sixth refusal ends) |
| `not_before` | awake time before which no attach goes out: the later of the attach backoff and a video hold |
| `admission` | the admission deadline, armed by `start_launch` and `start_reconcile`: 150 s plus the largest `Retry-After` seen, 10 min of grace at most. Re-armed by one thing only, Keep waiting on a `pending` session (G5) |
| `first_seen` | when each waiting state (`pending`, `assigned`, `starting`, unknown) was first read (D4). A return to a state does not re-arm its ceiling |
| `poll_after` | awake time before which no poll goes out: one is in flight (10 s at most), or a `Retry-After` deferred it (X9) |
| `media_deadline` | armed at the first `running` record; paused while a video hold waits; never re-armed |
| `epoch`, `peers` | the peer generation (Q7) and its video peer as the machine has seen it: none (nothing attached in this epoch, or the engine stopped), built (attached, nothing heard yet), alive (connected or decoding, not reported lost), dead (reported lost, or left with its transport). `peers_alive` is the third |
| `offer_seen` | this client has seen its first host video offer for the session (W.1). Kept until the launch ends (Q11) |
| `post_unanswered`, `reposts`, `repeat_refused` | a `POST` of this launch went unanswered and no session has been found since: set at P0.4, at K.5 and by `start_reconcile`; cleared where a session is found (P0.1, P2.1, K.1, K.6) and by a `409 idempotency_key_reused`. While it stands every end keeps the Press, the player's own included (G2). How often P2.2 has sent the `POST` again: once a launch at most, unless the server honours the key. Whether that one repeat was refused: then P1.1 ends the launch |
| `released_at` | when the session's one release was asked for from an ended launch's card (G6). Keep waiting and Check again do nothing after it, and an end after it starts released |
| `contact` | `{ unanswered, first_sent_awake_ms, last_cause, certificate_failures }` for C6 |
| `last_answer` | the latest `Stateless` read, for the card, until an applied record withdraws it (C7) |
| `mint_error` | the latest mint error, for the mint card, until a mint answers with a token |
| `last_refusal` | the latest retryable refusal of the `POST`, for P1.1. An unsent `POST` after it does not lose it |
| `assign_bound` | `budgets.assign_timeout_s` (D4): unserved; or served, with when the first read that carried an integer was received (awake) and that integer, which a later integer does not move; or withdrawn, with when the null after it was read. Withdrawn is for good: a later integer is not read |
| `start_bound` | the first `start_timeout_s` a `starting` read served. Set once |
| `press_list` | whether the Press saw a good session list, with its ids and its `Date` header. The Press also says whether it sends a key and whether the server is known to honour one (`key_honoured`: read before the launch from what the server says it supports, not from the `POST`'s answer) |

Per state: P1 `{ due }`. P2 `{ since, lists, next_list_at, repost }`. H `{ record_state,
ceiling_at, fresh_owed }`. M `{ kind, since, next_at, tries, in_flight }`, where `next_at` starts at
`max(now, not_before)`, `tries` drives the doubling and `in_flight` says a mint is out. R `{ token }`. W `{ attached_at,
opened_at }`, with the milestones W.11 and W.12 keep. A `{ transport, connected_at, decoded_at,
rung_elapsed, hold_until }`. C `{ why, since, reads, last_read }`. K `{ post_in_flight, since,
lists, next_list_at }`.

## Events

The driver maps IO to these and adds nothing. Every engine event (media, closes, takeover,
WebTransport) carries its epoch, and a media event also its queue time in awake time (Q4); one
from a closed epoch becomes `Stale` before any rule is tried. Every control answer about a
session carries that session's id (a record, `Gone`, `PollForbidden`, `Stateless`, `Unanswered`,
each mint answer, and a `401` for a request about one); one about another session than the
launch's becomes `Stale` the same way, and so does every one of them while the launch has no
session yet (Q6).

| Group | Events | Payload | Source |
|---|---|---|---|
| launch | `LaunchCreated`, `LaunchRetryable`, `LaunchFinal`, `LaunchUnknown`, `LaunchNotSent` | record and both tokens; `Retry-After`; the refusal; none; the cause | `POST /v1/sessions` (C3) |
| any route | `Unauthorized` (`401`), `UpdateRequired` (`426`) | versions, for `426`; for `401`, the session the request was about, if any | every control answer |
| session read | `RecordWaiting` (`pending`, `assigned`, `starting`, or a state this build does not know), `RecordRunning`, `RecordEnded` (`stopping`, `stopped`, `failed`), `Gone`, `PollForbidden`, `Stateless`, `Unanswered` | the session id on each; the record; `Retry-After` on `Stateless`; `Unanswered` carries which request it was (the session read, or a mint and its route), when it was sent (awake) and the cause (certificate, unreachable, timeout) | `GET /v1/sessions/{id}`; `Unanswered` also from a mint |
| mint | `MintToken`, `MintRetry`, `MintNotReconnectable`, `MintTransportUnavailable` | the session id the mint was for, on each; the token and its kind; the error, the route that answered and `Retry-After`. `MintRetry` is every error answer the row does not name otherwise: a `5xx`, a `429`, an answer that could not be read, a `403` or another `4xx`. `MintNotReconnectable` is any `409` from the signaling-token route that has a code, whatever it is, and `409 session_not_reconnectable` from the transport-token route, and says which route | the two token routes |
| discovery | `Found`, `NotFound`, `DiscoveryFailed` | `Found`: the record and `exact` (the session's `idempotency_key` equals this Press's key). A guess, for a Press whose key the server honours, is read as `NotFound` before any rule (amendment 120). A guess that fails G2's test is `NotFound`. `DiscoveryFailed`: when no status came, when the request was sent and the cause, as `Unanswered`; nothing when the server answered | `GET /v1/sessions`, in P2 and K only |
| driver | `Attached`, `AttachFailed` | whether a live video peer was kept, and whether a live audio peer was (D8 asks each `pc` that has none) | the engine accepted or refused the attach command |
| media | `SocketOpen`, `OfferSeen` (the first host video offer of an epoch), `VideoConnected` (video peer connected, or `hello_ack`), `Decoded`, `FirstFrame`, `PeersLost` (recovery spent, disconnected), `Unplayable` | epoch, queue time | the engine |
| closes | `SocketLost` (`1001`, `1006`, `1011`, `4400`, `4401`, a failed dial, any unknown code), `HostAway` (`4500`), `NotAssigned` (`4409`), `SessionClosed` (`4404`, WebTransport `session_ended` or a `bye` that is not a takeover), `HostBye` (`1000`), `TakenOver` (`4410`, `taken_over`) | the code; the epoch | signaling close or WebTransport close code |
| takeover | `VideoRefused` (`takeover_rate_limited` on video), `VideoAbandoned` (`takeover_abandoned` on video) | the epoch | signaling `error` |
| WebTransport | `WtRetryable` (`auth_failed`, stream lost), `WtFallback` (deadline passed, retry budget spent, connect failed, `unsupported_version`, `takeover_rate_limited`, decoder, unknown code) | the fallback reason; the epoch | the engine, after it closed the connection |
| other media | `Minor` (ICE blips and recoveries, every audio event, later offers, `session_not_ready` retries, trickle), `Stale` | none | the engine |
| legacy | `LegacyHostLost` | none | an older server's `host_lost` detail appearing on a live record |
| player and time | `Cancel` (Escape, loader Cancel, Leave, quit, window close, sign-out, backgrounding), `End` (End session, End-and-replace), `Resumed`, `Tick` | none | shell, clock |

## Global rules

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

## State rules

**P0.** Default: ignore, log.

| Rule | Event | Next | Action |
|---|---|---|---|
| P0.1 | `LaunchCreated` | H, R, M or E server end | origin `Launch`. Waiting record: H. `running`: arm the media deadline, R on the launch token, or M if the answer carried none for the wanted transport. Ended: E. A `transport` this build cannot play: want WebRTC (D7), no release. The `200` to a repeated `POST` (amendment 120) is this event with no token: H, then M mints. The Press is no longer kept: the session is known |
| P0.2 | `LaunchRetryable` | P1 | wait the server's `Retry-After` or the retry backoff. If this `POST` was the one repeat of a launch whose answer was lost, and the server does not honour the key, the refusal is noted: P1.1 ends on it |
| P0.3 | `LaunchFinal` | E rejected | server's words; `403` is final on this route (C3). `409 idempotency_key_reused`: the key names another launch, so the Press is dropped with it |
| P0.4 | `LaunchUnknown` | P2 or E gave up | the Press has a good list, or a key on a server known to honour it (CN-8): P2, discover; never resubmit blind (G2). P2 may send the `POST` again only if this launch has not yet, or the key is honoured. Neither a list nor a key the server honours: E on a card that offers only Back, since there is nothing to look for. A key the server may not honour is nothing to compare with |
| P0.5 | `LaunchNotSent` | P1 | retry; counts toward the silence guard |
| P0.6 | `Tick` | P0 | none. The `POST` is one request and the driver limits it to 30 s, so a launch event always arrives |

**P1.** Default: ignore, log.

| Rule | Event | Next | Action |
|---|---|---|---|
| P1.1 | `Tick` | P1, P0, E rejected or E gave up | in order: a refused repeat (E, unconfirmed: one repeat of a launch whose answer was lost, and a refusal buys no other), trust, silence guard (C6), admission deadline, wait over (P0, send the `POST`). The three ends: if a `POST` of this launch went unanswered earlier, unconfirmed, and the Press is kept (G2). Else at the admission deadline with a refusal, rejected with it. Else "not sent": no session exists, Try again |

**P2.** Default: ignore, log.

| Rule | Event | Next | Action |
|---|---|---|---|
| P2.1 | `Found` | H, M or E server end | exact match by key (the session's `idempotency_key` equals the Press's): origin `Launch`. Match by app and time (G2): origin `Adopted`. Waiting: H. `running`: arm the media deadline, M, there is no token. Ended: E |
| P2.2 | `NotFound` | P2 or P0 | after 10 s and 3 lists with no match, P0 and send the `POST` again: once a launch at most, unless the server honours the key (P0.4 decides it on the way in). Not past the admission deadline: then P2, and P2.4 ends it. Not on Check again (`repost` false), which only looks |
| P2.3 | `DiscoveryFailed` | P2 | an answer or a silence, counted as either (C1, C2) |
| P2.4 | `Tick` | P2 or E gave up | in order: trust, silence guard, admission deadline (E, unconfirmed), the 10 s and 3 lists of a look that may not send the `POST` again and found nothing (a Check again, or a launch whose one re-`POST` is spent: E, unconfirmed); else list every 2 s |

**H.** Default: ignore, log.

| Rule | Event | Next | Action |
|---|---|---|---|
| H.1 | `RecordWaiting` | H | the first record ends the no-record ceiling. A new state starts that state's ceiling (D4); a state this build does not know gets the `assigned` ceiling. On an `assigned` or unknown read, the first integer `assign_timeout_s` starts the bound's clock and a null after it withdraws the bound. The first `start_timeout_s` a `starting` read serves is kept and never replaced. A fresh record is now held. Until the first attach, and never for a rejoin, the record's `transport` is the one wanted |
| H.2 | `RecordRunning` | R or M | arm the media deadline if it is not armed (D5). Token for the wanted transport unused and usable (D2): R. Else M. The record's `transport` is the one wanted, as H.1 |
| H.3 | `Unanswered` | H | silence run (C6) |
| H.4 | `LegacyHostLost` | H | copy only; no attach goes out and the record decides |
| H.5 | `FirstFrame` | H or Playing | Playing, as A.3 and W.10, whether or not a connection or a decode was reported first (H holds kept peers when it was entered from R by X12, R.14 or a `4409`). Ignored when the epoch's peers were reported dead, or it has none |
| H.6 | `PeersLost` | H | kept peers are dead |
| H.7 | `Tick` | H or E gave up | in order: trust, silence guard, no-record ceiling (30 s with no record at all), state ceiling (D4), media deadline if armed; else poll |
| H.8 | `VideoConnected` | H | a kept video peer connected after its socket was lost (A.5 keeps it and its epoch): peers alive |
| H.9 | `Decoded` | H | as H.8: a decode sample implies the connection |

**M.** Default: ignore, log (the socket is already gone).

| Rule | Event | Next | Action |
|---|---|---|---|
| M.1 | `MintToken` | R |  |
| M.2 | `MintRetry` | M, R or E gave up | a `5xx`, a `429` or an answer that could not be read (a `4xx` with no `error.code` is one, C3): keep the error; next try after 0.5 s doubling to 8 s, or `Retry-After`, 0.5 s at least and 60 s at most. Any other `4xx`: that mint ends at once. Signaling token: E with the error. Transport token: report the fallback (`connect_failed`), want WebRTC; signaling token usable: R, else mint signaling. From the route M is not minting on: ignored, a mint the launch left |
| M.3 | `Unanswered` | M | the silence of the mint M waits on: as M.2, and the silence run. A read's, or that of a mint on the route M has left: the silence run only; M's mint is still out |
| M.4 | `MintNotReconnectable` | C or M | the session has ended; read the record (C says which end). From the transport-token route when M has turned to the signaling mint: ignored, a mint the launch left |
| M.5 | `MintTransportUnavailable` | M or R | at `running` this means use WebRTC (CN-1): report the fallback (`connect_failed`), want WebRTC; signaling token usable: R, else mint signaling. M is never entered earlier, where the same `409` can be temporary. When WebRTC is already wanted: ignored. A WebTransport connection kept through a lost socket is left with it: peers dead |
| M.6 | `RecordWaiting` | H | D1: no attach while the server is not `running`; the media deadline is kept. The record's `transport` is the one wanted, as H.1 |
| M.7 | `RecordRunning` | M |  |
| M.8 | `FirstFrame` | M or Playing | as H.5 |
| M.9 | `PeersLost` | M | kept peers are dead |
| M.10 | `HostAway` | M | peers dead; host-lost copy |
| M.11 | `LegacyHostLost` | M | as M.10 |
| M.12 | `SessionClosed` | C | read the record |
| M.13 | `VideoRefused` | M or E gave up | as A.10; no attach before the hold is due |
| M.14 | `VideoAbandoned` | E gave up | as A.11 |
| M.15 | `Unplayable` | E gave up | unplayable here |
| M.16 | `Tick` | M, R or E gave up | in order: trust, silence guard, attach count is 5 (ladder spent), mint wait of 150 s (E with the last mint error), media deadline; a transport mint 10 s old (want WebRTC, report `connect_timeout`; signaling token usable: R, else mint signaling); due (mint); else poll on the other beat |
| M.17 | `VideoConnected` | M | as H.8 |
| M.18 | `Decoded` | M | as H.9 |

**R.** Default: ignore, log.

| Rule | Event | Next | Action |
|---|---|---|---|
| R.1 | `Attached` | W or A | attach count + 1. A kept video peer that is connected and alive: A, same epoch, rung Decode (Q8); video is not asked, and audio is asked if no live audio peer was kept (D8). WebTransport: a new epoch (Q7: it builds a new connection), rung Signaling, A. Otherwise a new epoch, rung Signaling, ask for offers for each `pc` with no live peer, W |
| R.2 | `AttachFailed` | M | attach count + 1; backoff before the next attach (D5) |
| R.3 | `Unplayable` | E gave up | no engine, or it refused the attach for good |
| R.4 | `RecordWaiting` | H | D1. The record's `transport` is the one wanted, as H.1 |
| R.5 | `RecordRunning` | R |  |
| R.6 | `Unanswered` | R | silence run |
| R.7 | `FirstFrame` | R or Playing | as H.5: a frame the fence drain found (Q3) |
| R.8 | `PeersLost` | R | kept peers are dead |
| R.9 | `HostAway` | R | peers dead; host-lost copy |
| R.10 | `LegacyHostLost` | R | as R.9 |
| R.11 | `SessionClosed` | C | read the record |
| R.12 | `VideoRefused` | R or E gave up | as A.10 |
| R.13 | `VideoAbandoned` | E gave up | as A.11 |
| R.14 | `Tick` | R, H, M or E gave up | in order: media deadline, attach count is 5 (ladder spent), the last record read is not `running` (D1: H, a fresh record is owed), token no longer usable (M), backoff or hold not due (wait, and poll); else fence-drain and attach (Q3) |
| R.15 | `VideoConnected` | R | as H.8: the attach that follows keeps the peer and asks it for nothing |
| R.16 | `Decoded` | R | as H.9 |

**W.** Default: ignore, log.

| Rule | Event | Next | Action |
|---|---|---|---|
| W.1 | `OfferSeen` | A | the first host offer of this epoch. The launch keeps that it has seen one (Q11) |
| W.2 | `SocketOpen` | W | start the 10 s no-offer timer |
| W.3 | `SocketLost` | M | a failed dial included; backoff before the next attach |
| W.4 | `HostAway` | M | as A.6 |
| W.5 | `LegacyHostLost` | M | as A.6 |
| W.6 | `NotAssigned` | H or E gave up | as A.8 |
| W.7 | `SessionClosed` | C | as A.9 |
| W.8 | `HostBye` | C | as A.13 |
| W.9 | `Unplayable` | E gave up | as A.12 |
| W.10 | `FirstFrame` | Playing | a frame from a peer the engine still has |
| W.11 | `VideoConnected` | W | first time only: the milestone is kept for A |
| W.12 | `Decoded` | W | first time only: the milestone is kept for A |
| W.13 | `PeersLost` | W | noted; the offers already asked for replace them |
| W.14 | `RecordRunning` | W |  |
| W.15 | `RecordWaiting` | W | as A.17 |
| W.16 | `Unanswered` | W | silence run |
| W.17 | `Tick` | W, M or E gave up | in order: media deadline, Signaling rung; 10 s since `SocketOpen` with no offer (M, reattach with backoff); else poll |

**A.** Default: ignore, log.

| Rule | Event | Next | Action |
|---|---|---|---|
| A.1 | `VideoConnected` | A | first time only: rung Decode, clock from its queue time |
| A.2 | `Decoded` | A | first time only: rung Presentation |
| A.3 | `FirstFrame` | Playing | leaves the machine |
| A.4 | `PeersLost` | M | reattach; peers dead; backoff before the next attach |
| A.5 | `SocketLost` | M | reattach; peers kept and the epoch stays open (Q7); backoff |
| A.6 | `HostAway` | M | as A.4 with host-lost copy |
| A.7 | `LegacyHostLost` | M | as A.6 |
| A.8 | `NotAssigned` | H or E gave up | H needs a fresh record, and the next attach waits its backoff. The third `4409` of a launch is E |
| A.9 | `SessionClosed` | C | read the record |
| A.10 | `VideoRefused` | A or E gave up | video hold 60 s, rung clock paused. The sixth refusal of a launch is E; the session keeps running |
| A.11 | `VideoAbandoned` | E gave up | this device's answer was not usable; not retried |
| A.12 | `Unplayable` | E gave up | engine failed, codec not decodable, no engine |
| A.13 | `HostBye` | C | wait up to 2 s for the record's end |
| A.14 | `WtRetryable` | M, R or A | `auth_failed` (also what an expired token gets) or a lost stream: mint a transport token once per launch. Already used: as A.15. On a WebRTC attach: ignored |
| A.15 | `WtFallback` | R, M or A | the engine closed WebTransport first. Report the fallback (`connect_timeout` for a passed deadline or a spent retry budget, CN-6), want WebRTC; signaling token usable: R, else M. On a WebRTC attach: ignored, a late report must not drop the attach that replaced it |
| A.16 | `RecordRunning` | A |  |
| A.17 | `RecordWaiting` | A | logged; the contract has no way back from `running` |
| A.18 | `Unanswered` | A | silence run; the media deadlines bound this state |
| A.19 | `Tick` | A or E gave up | in order: hold due (ask the video offer once, clock resumes), rung budget, media deadline; else poll |

**C.** Default: ignore, log (the engine is stopped).

| Rule | Event | Next | Action |
|---|---|---|---|
| C.1 | `RecordRunning` | C or E gave up | a live read: kept as the last read, and C keeps reading. A lagging record is not "live" on its first read. On Check again, which is one read: E, still running, Rejoin offered |
| C.2 | `RecordWaiting` | C or E gave up | as C.1. On Check again: E, the stalled card again |
| C.3 | `Stateless` | C | a failed read |
| C.4 | `Unanswered` | C | a failed read. A mint's late silence is not a read and is not counted |
| C.5 | `Tick` | C or E gave up | 2 s or 4 reads spent: E. After a signaling-token `409`: ended, Try again, whatever a lagging read said. On Check again with no record read: unknown, as before it. Otherwise as the last read said (G5): live, or unknown when no read returned a record; else poll |

**K.** Default: ignore, log.

| Rule | Event | Next | Action |
|---|---|---|---|
| K.1 | `LaunchCreated` | E user cancel | one release: the `POST`'s own answer names the session. None when the answer says the session has ended |
| K.2 | `LaunchRetryable` | K or E user cancel | no session, no release. After an unanswered `POST` of this launch: as K.5, its session may be running |
| K.3 | `LaunchFinal` | K or E user cancel | as K.2. `409 idempotency_key_reused` drops the Press and ends |
| K.4 | `LaunchNotSent` | K or E user cancel | as K.2 |
| K.5 | `LaunchUnknown` | K | start reconciling: discover. Only while the `POST` is in flight: a second one re-arms nothing. With something to find the session by, the Press is kept from here |
| K.6 | `Found` | E user cancel or E gave up | exact match by key: one release, unless the session has ended. Match by app and time: no release; E, unconfirmed, and the card offers End session for that id (G2). The Press is not kept beside a session in hand |
| K.7 | `NotFound` | K | counted |
| K.8 | `DiscoveryFailed` | K | not counted as a list |
| K.9 | `Unauthorized` | E user cancel | cannot confirm or release; sign-in problem shown |
| K.10 | `UpdateRequired` | E user cancel | cannot confirm or release; update required shown |
| K.11 | `Tick` | K or E user cancel | while the `POST` is in flight: none, its 30 s limit ends that. Reconciling: 10 s and 3 lists with no match, or 30 s whatever the lists said: E, no release, a note that it could not be confirmed; else list every 2 s |

**E.** Default: ignore. An ended launch absorbs everything.

In a row with more than one next state, the Action says which condition picks each. `Tick` rows
list their checks in order and the first that holds wins.

## What bounds each state

| State | What ends it at the latest |
|---|---|
| P0 | the driver's 30 s limit on the `POST` |
| P1 | admission deadline: 150 s plus the `Retry-After` grace, 10 min at most; silence guard |
| P2 | admission deadline; silence guard |
| H | with no record: 30 s. With a waiting record: that state's ceiling (D4). After `running`: the media deadline. Always: silence guard |
| M | mint wait 150 s; media deadline; silence guard; attach count |
| R | media deadline; a token ages out in 55 s and returns to M |
| W | engine dial limit 10 s, then 10 s for an offer, both leaving to M; Signaling rung 30 s; media deadline |
| A | rung budget; media deadline. A video hold pauses both for 60 s, six refusals at most |
| C | 2 s or 4 reads |
| K | the `POST`'s 30 s limit, then 30 s of reconciling |

## Cycle edges

Every edge that lies on a cycle of states costs a counted attempt, can happen once per launch, or
takes a stated time. Cycles paced only by time run under a deadline that is never re-armed: the
admission deadline for P0, P1 and P2, the media deadline for H, M and R.

| Edge | Rules | What a lap costs |
|---|---|---|
| P0 to P1 | P0.2, P0.5 | time: `Retry-After` or 0.5 s at least |
| P0 to P2 | P0.4 | time: a request ran to its limit or lost its answer |
| P1 to P0 | P1.1 | time: the wait |
| P2 to P0 | P2.2 | time: 10 s |
| H to M | H.2 | time: a poll |
| H to R | H.2 | time: a poll |
| M to H | M.6 | time: a poll |
| M to R | M.1, M.2, M.5, M.16 | time: a mint request; once: WebTransport is left once per launch |
| R to H | X12, R.4, R.14 | time: a fresh record needs a poll; the floor is capped; time: a poll |
| R to M | R.2, R.14 | count: attach; time: 55 s, the token aged out |
| R to W | R.1 | count: attach |
| R to A | R.1 | count: attach |
| W to H | W.6 | count: `4409` |
| W to M | W.3, W.4, W.5, W.17 | count: attach, spent at R.1 |
| W to A | W.1 | count: attach, spent at R.1 |
| A to H | A.8 | count: `4409` |
| A to M | A.4, A.5, A.6, A.7, A.14, A.15 | count: attach, spent at R.1; once: WebTransport is left once per launch; once: one fresh transport token per launch |
| A to R | A.14, A.15 | once: WebTransport is left once per launch |

## Constants

| Constant | Value | Basis | At half | At double |
|---|---|---|---|---|
| `assigned` ceiling, no served bound | 300 s | parts sum to 110 s (amendment 117); 85 s seen | still covers 110 s | a wedged assign shows a loader for 10 min |
| margin over a served clock | 60 s | none; covers poll lag | fine unless polls lag 30 s | the stalled card comes 1 min later |
| no-record ceiling | 30 s | none; three request limits | a slow first answer ends a rejoin | a proxy that answers `503` holds a rejoin 1 min |
| silence guard | 3 requests, 45 s | inherited from #108 | a 25 s control-plane restart gives up | a dead link shows a loader for 90 s |
| request limit before the first frame | 10 s | today's connect timeout | slow links read as silence | the guard needs 60 s; Q2's 3 s must grow |
| token usable | 55 s after receipt | TTL 60 s; the agent allows 15 s of skew | tokens are re-minted that would have worked | the server refuses it, costing one attach |
| media deadline | 180 s | above the 150 s mint wait | below the 90 s agent grace | a launch that never connects holds 6 min |
| mint wait | 150 s | contract: outlast 90 s; the server's 120 s idle reap ends first | 75 s breaks the contract's advice | no effect, the media deadline is shorter |
| transport mint before fallback | 10 s | none; one request limit | one slow answer costs WebTransport | a failing mint delays WebRTC by 20 s |
| WebTransport connect | 15 s | adoption deadline 5 s; signaling rung 30 s | healthy slow handshakes fall back | equals the rung it must leave room for |
| no offer after socket open (W) | 10 s | none; an asked offer takes one round trip | a loaded control plane costs an attach | a silent host takes 100 s to spend 5 attaches |
| `4409` closes | 3 | none | one race ends a launch | more laps, each paced by the backoff |
| reconcile window | 10 s and 3 lists; K caps at 30 s | none | a slow commit is missed and duplicated | an uncommitted launch waits 20 s |
| replacement wait | 45 s | today's `CLOSING_WAIT` | slow teardowns answer `home_in_use` | a stuck teardown holds the Play 90 s |
| discontinuity | 3 s gap, 2 s wall step, 5 s floor, 30 s cap | none | scheduler stalls read as sleeps, harmless | sleeps under 6 s spend budget on some clocks |

Stated in the ADR and the rules above, and kept beside these in code: the admission deadline
(150 s, grace 10 min at most), the rungs (30 s, 20 s, 5 s), 5 attaches, 5 retried refusals, the
60 s video hold, the 0.5 s to 8 s backoff, the 60 s cap on one `Retry-After`, C's 2 s and 4 reads,
2 certificate failures, a list every 2 s, the 30 s `POST` limit, one re-`POST` a launch, the clamp on a served clock
(`start_timeout_s`, 90 s when absent, and `assign_timeout_s`: 30 s through 900 s), the 5 s a
transport token must have left, and the follow's 5 s and 30 s.

## Readings

Points the tables above left open, as slice 1 implements them.

| Rule | Reading |
|---|---|
| step order | a `Poll` or a `Mint` the machine asked for is not asked again until its answer arrives or the 10 s request limit passes. `Attach` is answered by `Attached` or `AttachFailed` before the next `Tick` (Q3), and R.14 asks again on every due `Tick`. The attach count is checked where an attach is asked (M.16, R.14), so it holds for a driver that sends those two events only as answers |
| step order 1 | `LaunchUnknown` is neither contact nor silence. `LaunchNotSent` is silence sent at the step's awake time |
| step order 5 | `StopEngine` closes the epoch (Q7) |
| X5, P0.1, P2.1 | an ended record is one end whatever its `state`: `stopping`, `stopped` and `failed` take the same rule and show the same card, which is keyed on `end_reason`. `failed` with `idle_timeout` is `stopped` with `idle_timeout` (CN-12); a failure code this build does not know is carried and decides nothing |
| X12 | M's mint goes out from the `Resumed` step itself. The certificate count is not part of the silence run and is kept |
| P0.2, P0.5 | "the retry backoff" is 0.5 s doubling to 8 s, per retry of this launch. A `Retry-After` waits 0.5 s at least and 60 s at most; the grace it adds to the admission deadline is the hint itself, 10 min at most |
| H.1, D4 | a ceiling runs from the first record that read its state and is not re-armed when a later record returns to it. `assigned` and an unknown state share one served bound: its clock starts when the client receives the first read that carries an integer, and while it stands the ceiling is that time plus the integer plus the margin, in either state. A null after it withdraws it; the ceiling is then 300 s from the state's first read, and not before one silence window (45 s) after the read that withdrew it. `starting` keeps the first `start_timeout_s` it was served and runs from its first `starting` read. An `assign_timeout_s` on a `pending` or `starting` read is not read. Decided: `pending` is under the admission deadline when the launch has one, and a rejoin, which has none, gets 150 s from its first `pending` record; a served `assign_timeout_s` is clamped like `start_timeout_s`, 30 s through 900 s |
| H.7 | the no-record ceiling ends as G5's lost-contact row (Check again, Back; state unknown) with the last answer, since G5 has no row for it |
| M.1 | the token is kept under its own kind and R reads the wanted one, so a token for a transport no longer wanted leaves R for M at R.14 |
| M.3 | `Unanswered` says which request it answers, and for a mint which route. Only the silence of the mint M waits on counts as a mint try and lets M ask again; only a read's lets H, M and the others poll again and counts as a read in C |
| amendment 120 | `key_honoured` is "`GET /v1/me` advertised `launch_idempotency_v1`", false until read. The machine makes no key and stores no body: the driver does. With an honoured key the `POST` may repeat freely inside the admission deadline (P2.2, P1.1), a guess is never adopted (step order 1), and only the session that carries the key is this Press's. Without one: one repeat of a launch whose answer was lost, and a refused repeat ends it |
| G2, K | every end before a session is found keeps the Press, the player's own included: K.11, K.9 and K.10 as well as the give-ups. A guess taken (K.6, P2.1) is a session in hand: it is followed or offered for End session, and the Press is not kept beside it |
| M.4, X13 | M.4 takes the answer of the mint M waits on: from the signaling-token route, or from the transport-token route while M mints a transport token. X13 takes a late one in every other state that has a session, from the signaling-token route only. K never holds a session id (a session it learns of ends it in the same step), and P0, P1 and P2 have none yet, so there the event falls to the default |
| C.1 to C.5 | every reason reads for the whole window. A read that fails after a live one does not undo it: "the last read" is the last that returned a record. X5 still ends C at once with the server's reason |
| D6, R.14 | a transport token with under 5 s of its 55 s left is not usable: a fresh one is minted, so no attach goes out with less than 5 s to connect |
| W.17 | the Signaling rung in W runs from the attach, whatever milestones W.11 and W.12 kept. W.1 enters A on the rung those milestones name |
| K.11 | K's 30 s run from where K starts to look: K.5; the Cancel when it arrived in P2, or in P1 after an unanswered `POST`; K.2 to K.4 when they act as K.5 |
| G6 | a give-up that leaves a session behind emits a fourteenth action, `Follow` with its id, after the card |
| entries | `keep_waiting`: on the stalled card only. H on the state last read, with a fresh window for it: 300 s for `assigned` or unknown (a served assign bound that has passed is not restarted, and a later integer is not read), the `starting` ceiling again, the admission budget again for `pending`. `check_again`: on a card that offers it for a session; C with the reason "check again", one read. A guessed match K.6 left behind becomes the launch's session with origin `Adopted`. Both leave the origin as it was, so a later Cancel releases a session this Press created and detaches a rejoin. Both do nothing once the session's release has been asked for from the card (G6). `start_reconcile`: a Play (`repost` true) or a Check again (`repost` false) that meets an unconfirmed launch starts at P2 |
| Q6, Q7 | the machine fences, not the driver: a control answer about another session, and an engine event from a closed epoch, both become `Stale`. A launch with no session yet (P0, P1, P2, K) has asked for no read and no mint, so every answer about a session is `Stale` there; a `401` to the `POST` or to discovery names none and is its own. Within one epoch the engine still must queue nothing from a socket it retired, since an epoch is a peer generation |
| H.8 to R.16 | `peers_alive` is the video peer of the open epoch, connected and not reported lost, in every state that can hold a kept peer, not only where it first connects. R.1 keeps a video peer only when the machine has it alive, whatever `Attached` reports |
| M.2 | the driver maps a mint's answer to an event (C3) and the machine decides what is retried, from the status and the code on `MintRetry`. `401`, and `404`, `409` and `426` where C3 names an event for them, arrive as their own events and never reach M.2. A `4xx` without a code does, and is retried |
| P2.2, G2 | a `POST` that was never written (P0.5) or was refused with a typed retryable answer (P0.2) made no session: P1.1 sending it again is not a re-`POST` and does not spend the one. Each Play is its own launch: a Play that starts at `start_reconcile` may send one |
| X12 | in M a wake mints at once only when no mint is in flight. One that is out keeps its 10 s request limit, after which M.16 asks again |

As slice 2 implements C3 to C5, G5's `409` and D9 (`core/src/control_answer.rs`,
`core/src/control/exchange.rs`).

| Rule | Reading |
|---|---|
| D9 | the gate is set in `LaunchPolicy` alone and copied when the player is built. "The control transport's configuration" is the control client (the adapter over a transport), because the transports read no gate: they gained a second way to ask, `exchange`, beside `execute`, and nothing calls it while the gate is off |
| C1, C4 | "not sent" is claimed only when the connection never came up (TCP, TLS, certificate, pin) or the request could not be built, and never after a followed redirect, whose first server had the request. In the browser a connection lost inside the body also reads as status 0, so there it is silence: a page cannot see the status that had arrived |
| C3, `POST`, `2xx` | the session is all that is required. A missing or unreadable token or transport block is `LaunchCreated` with no token, and M mints; `LaunchUnknown` is for a `2xx` whose session cannot be read |
| C3, `POST`, `429` | `LaunchRetryable`. `launch_outcome` has no opinion on it, and the contract lists `rate_limited` as retryable |
| C3, `POST`, `5xx` | a refusal only when the status and the code are one of `launch_outcome`'s. Anything else, with a code or without, is `LaunchUnknown`, whatever the number: P2 looks for the session before anything is sent again |
| C3, `POST`, other statuses | a `4xx` with no code stays `LaunchFinal`: a proxy that answers one has not passed the launch on, and there is no session to lose. A `401` needs no code either, as today: the launch ends at sign in and keeps its session (X4) |
| G5, `409 home_in_use` | retryable when this client knows that the named holder is ending, whatever `reason` says, since the row may still read `running`; or when the server sends `Retry-After` and no `reason` this build knows (amendment 123: only a `stopping` holder gets one). What the client knows runs out: 125 s after it saw its session end, released it, or read it as ending, and 245 s after it left one to the idle reap (120 s, then the teardown), on the wall clock. It is dropped sooner when a read shows a client attached or this device rejoins. The words are "The previous session is still shutting down." only when the holder was this device's own; otherwise the server's |
| G5, `409 home_conflict` | with `reason: teardown_pending` (amendment 124) the home's last session is over and its host is still closing it: it clears by itself, so `LaunchRetryable`, in the server's words. Without a reason, or with an unknown one, it is final as before |
| G5, G6, amendment 124 | a session reads `stopping` for 125 s at most. No wait of the machine conflicts with it: a refused Try again has the admission deadline's 150 s. The 45 s replacement wait is shorter, and only decides when the Play is sent: the refusal it then meets is retryable and is waited out by that same deadline. What a host still holds after the 125 s has no bound, so there the deadline ends the launch with the server's refusal |
| C3, `426` | `client_too_old`, or no code that can be read, is `UpdateRequired`. Any other code (amendment 125's `media_engine_too_old`, or an unknown one) is a refusal of that request alone: `LaunchFinal`, `Stateless`, `MintRetry` (which M.2 ends, a `4xx`) or `DiscoveryFailed` |
| Q6 | a record whose id is not the one asked for is an unreadable answer about the one asked for: `Stateless`, so the poll beat goes on. It is not `Stale`, which would leave the poll waiting for its limit |
| C5 | "after the first frame too" is the control client's while the old driver polls: with the gate on, a read that says nothing about the session is retryable, and the next good read withdraws its problem |
| G2, amendment 120 | the capability is held with the token and the server it was read under, and every `GET /v1/me` reads it again. A login's answer does not carry it, so with the gate on one `GET /v1/me` follows a login. Limit: a control plane rolled back to one from before amendment 120 under the same token is not noticed until the next `/v1/me` (a restored sign-in, a login, the account page), because no other answer names the server's version or its capabilities. Until then a launch whose answers keep getting lost may be repeated more than once to a server that ignores the key. A request before each launch would close it and is not worth its round trip. Slice 7, which sends the key, can close it for nothing: a session made by a keyed `POST` that comes back without `idempotency_key` says that the server does not honour keys |
| D4, amendment 118 | the parsed record keeps "absent" apart from null; the machine gets one "no bound" for both |
| CN-9, amendment 121 | absent: a server that does not say, and the follow keeps what it had. Present replaces it: `attachment: null`, an `attached` that is null or missing, and anything malformed all read as "the server cannot tell now", so no older "on another device" stands. `this_device` counts only while `attached` is true |

## Grid

Each cell names the one rule that matches the pair. A dot is the state's default.

| Event | P0 | P1 | P2 | H | M | R | W | A | C | K | E |
|---|---|---|---|---|---|---|---|---|---|---|---|
| `LaunchCreated` | P0.1 | · | · | · | · | · | · | · | · | K.1 | · |
| `LaunchRetryable` | P0.2 | · | · | · | · | · | · | · | · | K.2 | · |
| `LaunchFinal` | P0.3 | · | · | · | · | · | · | · | · | K.3 | · |
| `LaunchUnknown` | P0.4 | · | · | · | · | · | · | · | · | K.5 | · |
| `LaunchNotSent` | P0.5 | · | · | · | · | · | · | · | · | K.4 | · |
| `Unauthorized` | X4 | X4 | X4 | X4 | X4 | X4 | X4 | X4 | X4 | K.9 | · |
| `UpdateRequired` | X3 | X3 | X3 | X3 | X3 | X3 | X3 | X3 | X3 | K.10 | · |
| `RecordWaiting` | · | · | · | H.1 | M.6 | R.4 | W.15 | A.17 | C.2 | · | · |
| `RecordRunning` | · | · | · | H.2 | M.7 | R.5 | W.14 | A.16 | C.1 | · | · |
| `RecordEnded` | · | · | · | X5 | X5 | X5 | X5 | X5 | X5 | · | · |
| `Gone` | · | · | · | X6 | X6 | X6 | X6 | X6 | X6 | · | · |
| `PollForbidden` | · | · | · | X8 | X8 | X8 | X8 | X8 | X8 | · | · |
| `Stateless` | · | · | · | X9 | X9 | X9 | X9 | X9 | C.3 | · | · |
| `Unanswered` | · | · | · | H.3 | M.3 | R.6 | W.16 | A.18 | C.4 | · | · |
| `MintToken` | · | · | · | · | M.1 | · | · | · | · | · | · |
| `MintRetry` | · | · | · | · | M.2 | · | · | · | · | · | · |
| `MintNotReconnectable` | · | · | · | X13 | M.4 | X13 | X13 | X13 | X13 | · | · |
| `MintTransportUnavailable` | · | · | · | · | M.5 | · | · | · | · | · | · |
| `Found` | · | · | P2.1 | · | · | · | · | · | · | K.6 | · |
| `NotFound` | · | · | P2.2 | · | · | · | · | · | · | K.7 | · |
| `DiscoveryFailed` | · | · | P2.3 | · | · | · | · | · | · | K.8 | · |
| `Attached` | · | · | · | · | · | R.1 | · | · | · | · | · |
| `AttachFailed` | · | · | · | · | · | R.2 | · | · | · | · | · |
| `SocketOpen` | · | · | · | · | · | · | W.2 | · | · | · | · |
| `OfferSeen` | · | · | · | · | · | · | W.1 | · | · | · | · |
| `VideoConnected` | · | · | · | H.8 | M.17 | R.15 | W.11 | A.1 | · | · | · |
| `Decoded` | · | · | · | H.9 | M.18 | R.16 | W.12 | A.2 | · | · | · |
| `FirstFrame` | · | · | · | H.5 | M.8 | R.7 | W.10 | A.3 | · | · | · |
| `Minor` | X2 | X2 | X2 | X2 | X2 | X2 | X2 | X2 | X2 | X2 | · |
| `PeersLost` | · | · | · | H.6 | M.9 | R.8 | W.13 | A.4 | · | · | · |
| `SocketLost` | · | · | · | · | · | · | W.3 | A.5 | · | · | · |
| `HostAway` | · | · | · | · | M.10 | R.9 | W.4 | A.6 | · | · | · |
| `NotAssigned` | · | · | · | · | · | · | W.6 | A.8 | · | · | · |
| `SessionClosed` | · | · | · | · | M.12 | R.11 | W.7 | A.9 | · | · | · |
| `HostBye` | · | · | · | · | · | · | W.8 | A.13 | · | · | · |
| `TakenOver` | · | · | · | X7 | X7 | X7 | X7 | X7 | X7 | · | · |
| `VideoRefused` | · | · | · | · | M.13 | R.12 | · | A.10 | · | · | · |
| `VideoAbandoned` | · | · | · | · | M.14 | R.13 | · | A.11 | · | · | · |
| `Unplayable` | · | · | · | · | M.15 | R.3 | W.9 | A.12 | · | · | · |
| `WtRetryable` | · | · | · | · | · | · | · | A.14 | · | · | · |
| `WtFallback` | · | · | · | · | · | · | · | A.15 | · | · | · |
| `LegacyHostLost` | · | · | · | H.4 | M.11 | R.10 | W.5 | A.7 | · | · | · |
| `Stale` | X1 | X1 | X1 | X1 | X1 | X1 | X1 | X1 | X1 | X1 | · |
| `Cancel` | X10 | X10 | X10 | X10 | X10 | X10 | X10 | X10 | X10 | X10 | · |
| `End` | X11 | X11 | X11 | X11 | X11 | X11 | X11 | X11 | X11 | X11 | · |
| `Resumed` | X12 | X12 | X12 | X12 | X12 | X12 | X12 | X12 | X12 | X12 | · |
| `Tick` | P0.6 | P1.1 | P2.4 | H.7 | M.16 | R.14 | W.17 | A.19 | C.5 | K.11 | · |

## Mechanical check

Checked on every test run since slice 1, by the matrix and structure tests in
`core/src/launch_wait/tests/`, which parse this file. They read the first bullet's numbers.

- 11 states by 47 events is 517 pairs. 208 explicit, 309 default, 0 double.
  13 global rules, 106 state rules. 18 cycle edges, 0 unpaced.
- Every live state has a `Tick` rule, and every one except P0 can leave its state from it. P0 is
  bounded by the driver's request limit (P0.6).
- No edge on a cycle is free, and cycles paced only by time stay inside P0, P1, P2 or H, M, R.
