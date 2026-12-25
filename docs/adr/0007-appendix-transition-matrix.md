# ADR-0007 appendix: the launch-wait transition matrix

Part of [ADR-0007](0007-launch-wait-follows-server.md). It maps one to one onto
`launch_wait::step`. Section numbers (`D`, `G`, `C`, `Q`, `CN`) refer to the ADR.

## Events

The driver maps IO to these and adds nothing. A media event carries its epoch; one from a closed
epoch becomes `Stale` before any rule is tried.

| Group | Events | Source |
|---|---|---|
| launch | `LaunchCreated`, `LaunchRetryable`, `LaunchFinal`, `LaunchUnknown`, `LaunchNotSent` | `POST /v1/sessions` (C3) |
| any route | `Unauthorized` (`401`), `UpdateRequired` (`426`) | every control answer |
| session read | `RecordWaiting` (`pending`, `assigned`, `starting`, or a state this build does not know), `RecordRunning`, `RecordEnded` (`stopping`, `stopped`, `failed`), `Gone`, `PollForbidden`, `Stateless`, `Unanswered` | `GET /v1/sessions/{id}`; `Unanswered` also from a mint |
| mint | `MintToken`, `MintRetry`, `MintNotReconnectable`, `MintTransportUnavailable` | the two token routes |
| discovery | `Found`, `NotFound`, `DiscoveryFailed` | `GET /v1/sessions`, in P2 and K only |
| driver | `Attached`, `AttachFailed` | the engine accepted or refused the attach command |
| media | `OfferSeen` (the first host offer of an epoch), `VideoConnected` (video peer connected, or `hello_ack`), `Decoded`, `FirstFrame`, `PeersLost` (recovery spent, disconnected), `Unplayable` | the engine |
| closes | `SocketLost` (`1001`, `1006`, `1011`, `4400`, `4401`, any unknown code), `HostAway` (`4500`), `NotAssigned` (`4409`), `SessionClosed` (`4404`, WebTransport `session_ended` or a `bye` that is not a takeover), `HostBye` (`1000`), `TakenOver` (`4410`, `taken_over`) | signaling close or WebTransport close code |
| takeover | `VideoRefused` (`takeover_rate_limited` on video), `VideoAbandoned` (`takeover_abandoned` on video) | signaling `error` |
| WebTransport | `WtRetryable` (`auth_failed`, stream lost), `WtFallback` (deadline passed, connect failed, `unsupported_version`, `takeover_rate_limited`, decoder, unknown code) | the engine, after it closed the connection |
| other media | `Minor` (ICE blips and recoveries, every audio event, later offers, `session_not_ready` retries, trickle), `Stale` | the engine |
| legacy | `LegacyHostLost` | an older server's `host_lost` detail appearing on a live record |
| player and time | `Cancel` (Escape, loader Cancel, Leave, quit, window close, sign-out, backgrounding), `End` (End session, End-and-replace), `Resumed`, `Tick` | shell, clock |

## Global rules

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

## State rules

**P0.** Default: ignore, log.

| Rule | Event | Next | Action |
|---|---|---|---|
| P0.1 | `LaunchCreated` | H, R or E | waiting record: H. `running`: R on the launch token. Ended: E server end. Transport this build cannot play: E gave up with one release (ACC-41, G3) |
| P0.2 | `LaunchRetryable` | P1 | wait the server's `Retry-After` or the retry backoff |
| P0.3 | `LaunchFinal` | E rejected | server's words; `403` is final on this route (C3) |
| P0.4 | `LaunchUnknown` | P2 | discover; never resubmit blind (G2) |
| P0.5 | `LaunchNotSent` | P1 | retry; counts toward the silence guard |

**P1.** Default: ignore, log.

| Rule | Event | Next | Action |
|---|---|---|---|
| P1.1 | `Tick` | P0, or E | in order: trust, silence guard (C6), admission deadline (E rejected with the last refusal), wait over (P0, send the `POST`) |

**P2.** Default: ignore, log.

| Rule | Event | Next | Action |
|---|---|---|---|
| P2.1 | `Found` | H, M or E | the match is this Press's session (G2). Waiting: H. `running`: M, there is no token. Ended: E server end |
| P2.2 | `NotFound` | P2, or P0 | after 10 s and 3 lists with no match, P0 and send the `POST` again |
| P2.3 | `DiscoveryFailed` | P2 | an answer or a silence, counted as either (C1, C2) |
| P2.4 | `Tick` | P2, or E | in order: trust, silence guard, admission deadline (E gave up, unconfirmed), list again every 2 s |

**H.** Default: ignore, log (nothing is attached).

| Rule | Event | Next | Action |
|---|---|---|---|
| H.1 | `RecordWaiting` | H | a new state starts that state's ceiling (D4); a fresh record is now held |
| H.2 | `RecordRunning` | R, or M | arm the media deadline once (D5). Token for the wanted transport unused and unexpired: R. Else M |
| H.3 | `Unanswered` | H | silence run (C6) |
| H.4 | `LegacyHostLost` | H | copy only; nothing is attached and the record decides |
| H.5 | `Tick` | H, or E | in order: trust, silence guard, state ceiling (D4), media deadline if armed; else poll |

**M.** Default: ignore, log (the socket is already gone).

| Rule | Event | Next | Action |
|---|---|---|---|
| M.1 | `MintToken` | R |  |
| M.2 | `MintRetry` | M | keep the error; next try after 0.5 s doubling to 8 s, or `Retry-After` |
| M.3 | `Unanswered` | M | as M.2, and the silence run |
| M.4 | `MintNotReconnectable` | C | read the record (C says which end) |
| M.5 | `MintTransportUnavailable` | M | at or after `running` this means use WebRTC: mint signaling (CN-1). M is never entered earlier, where the same `409` is temporary |
| M.6 | `RecordWaiting` | H | D1: no attach while the server is not `running`; deadline kept |
| M.7 | `RecordRunning` | M |  |
| M.8 | `FirstFrame` | Playing, or M | Playing if the open epoch's peers are alive; else ignored |
| M.9 | `PeersLost` | M | the open epoch's peers are dead |
| M.10 | `HostAway` | M | peers dead; host-lost copy |
| M.11 | `LegacyHostLost` | M | as M.10 |
| M.12 | `SessionClosed` | C | read the record |
| M.13 | `VideoRefused` | M, or E | as A.10; no attach before the hold is due |
| M.14 | `VideoAbandoned` | E gave up | as A.11 |
| M.15 | `Unplayable` | E gave up | unplayable here |
| M.16 | `Tick` | M, or E | in order: mint budget (E gave up with the last mint error), media deadline, due and no hold (mint); else poll on the other beat |

**R.** Default: ignore, log.

| Rule | Event | Next | Action |
|---|---|---|---|
| R.1 | `Attached` | W, or A | new epoch, rung Signaling, attach count + 1. WebRTC: W. WebTransport has no offer: A |
| R.2 | `AttachFailed` | M, or E | counts as an attach; the sixth is E gave up, ladder spent |
| R.3 | `Unplayable` | E gave up | no engine, or it refused the attach for good |
| R.4 | `RecordWaiting` | H | D1 |
| R.5 | `RecordRunning` | R |  |
| R.6 | `Unanswered` | R | silence run |
| R.7 | `FirstFrame` | Playing, or R | as M.8: a frame the fence drain found (Q3) |
| R.8 | `PeersLost` | R | peers dead |
| R.9 | `HostAway` | R | peers dead; host-lost copy |
| R.10 | `LegacyHostLost` | R | as R.9 |
| R.11 | `SessionClosed` | C | read the record |
| R.12 | `VideoRefused` | R, or E | as A.10 |
| R.13 | `VideoAbandoned` | E gave up | as A.11 |
| R.14 | `Tick` | A-bound, M, or E | in order: media deadline, token expired (M), hold not due (wait); else fence-drain and attach (Q3) |

**W.** Default: ignore, log (no offer yet, so no peer event is possible).

| Rule | Event | Next | Action |
|---|---|---|---|
| W.1 | `OfferSeen` | A | the first host offer of this epoch |
| W.2 | `SocketLost` | M, or E | as A.5 |
| W.3 | `HostAway` | M, or E | as A.6 |
| W.4 | `LegacyHostLost` | M, or E | as A.6 |
| W.5 | `NotAssigned` | H, or E | as A.8 |
| W.6 | `SessionClosed` | C | as A.9 |
| W.7 | `HostBye` | C | as A.13 |
| W.8 | `Unplayable` | E gave up | as A.12 |
| W.9 | `RecordRunning` | W |  |
| W.10 | `RecordWaiting` | W | as A.17 |
| W.11 | `Unanswered` | W | silence run |
| W.12 | `Tick` | W, or E | in order: media deadline; 10 s with no offer and an ask exists and none was sent (ask once, D8); 10 s with no ask, or 10 s after the ask: E gave up, no offer; else poll |

**A.** Default: ignore, log.

| Rule | Event | Next | Action |
|---|---|---|---|
| A.1 | `VideoConnected` | A | first time only: rung Decode, clock from its queue time |
| A.2 | `Decoded` | A | first time only: rung Presentation |
| A.3 | `FirstFrame` | Playing | leaves the machine |
| A.4 | `PeersLost` | M, or E | reattach, peers dead. Attach count already 5: E gave up, ladder spent |
| A.5 | `SocketLost` | M, or E | reattach asking both offers, peers kept; same count rule |
| A.6 | `HostAway` | M, or E | as A.4 with host-lost copy |
| A.7 | `LegacyHostLost` | M, or E | as A.6 |
| A.8 | `NotAssigned` | H, or E | stop the engine; H needs a fresh record. The third `4409` of a launch is E gave up |
| A.9 | `SessionClosed` | C | stop the engine; read the record |
| A.10 | `VideoRefused` | A, or E | video hold 60 s, rung clock paused. The sixth refusal of a launch is E gave up; the session keeps running |
| A.11 | `VideoAbandoned` | E gave up | this device's answer was not usable; not retried |
| A.12 | `Unplayable` | E gave up | engine failed, codec not decodable, no engine |
| A.13 | `HostBye` | C | stop the engine; wait up to 2 s for the record's end |
| A.14 | `WtRetryable` | M, or as A.15 | `auth_failed` (also what an expired token gets) or a lost stream: one fresh transport token per launch, then fall back |
| A.15 | `WtFallback` | R, or M | WebTransport is closed first. Report the fallback (`connect_timeout` for a passed deadline, CN-6), want WebRTC; signaling token usable: R, else M |
| A.16 | `RecordRunning` | A |  |
| A.17 | `RecordWaiting` | A | logged; the contract has no way back from `running` |
| A.18 | `Unanswered` | A | silence run; the media deadlines bound this state |
| A.19 | `Tick` | A, or E | in order: hold due (ask the video offer once, clock resumes), rung budget, media deadline; else poll |

**C.** Default: ignore, log (the engine is stopped).

| Rule | Event | Next | Action |
|---|---|---|---|
| C.1 | `RecordRunning` | C, or E | after a host `bye`, keep reading until the 2 s are up; any other reason ends now: E gave up, session live |
| C.2 | `RecordWaiting` | C, or E | as C.1 |
| C.3 | `Stateless` | C | a failed read |
| C.4 | `Unanswered` | C | a failed read |
| C.5 | `Tick` | C, or E | 2 s or 4 reads spent: E gave up, session state unknown; else poll |

**K.** Default: ignore, log.

| Rule | Event | Next | Action |
|---|---|---|---|
| K.1 | `LaunchCreated` | E user cancel | one release of the session the `POST` created |
| K.2 | `LaunchRetryable` | E user cancel | no session, no release |
| K.3 | `LaunchFinal` | E user cancel | no session, no release |
| K.4 | `LaunchNotSent` | E user cancel | no session, no release |
| K.5 | `LaunchUnknown` | K | discover |
| K.6 | `Found` | E user cancel | one release of the match |
| K.7 | `NotFound` | K, or E | after 10 s and 3 lists with no match: E, no release |
| K.8 | `DiscoveryFailed` | K |  |
| K.9 | `Unauthorized` | E user cancel | cannot confirm or release; sign-in problem shown |
| K.10 | `UpdateRequired` | E user cancel | cannot confirm or release; update required shown |
| K.11 | `Tick` | K, or E | the 10 s are up: E, no release, a note that it could not be confirmed; else list every 2 s |

**E.** Default: ignore. An ended launch absorbs everything.

Where a row says "or E", the first condition in its Action that holds decides. `Tick` rows list
their checks in order and the first that holds wins.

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
| `RecordWaiting` | · | · | · | H.1 | M.6 | R.4 | W.10 | A.17 | C.2 | · | · |
| `RecordRunning` | · | · | · | H.2 | M.7 | R.5 | W.9 | A.16 | C.1 | · | · |
| `RecordEnded` | · | · | · | X5 | X5 | X5 | X5 | X5 | X5 | · | · |
| `Gone` | · | · | · | X6 | X6 | X6 | X6 | X6 | X6 | · | · |
| `PollForbidden` | · | · | · | X8 | X8 | X8 | X8 | X8 | X8 | · | · |
| `Stateless` | · | · | · | X9 | X9 | X9 | X9 | X9 | C.3 | · | · |
| `Unanswered` | · | · | · | H.3 | M.3 | R.6 | W.11 | A.18 | C.4 | · | · |
| `MintToken` | · | · | · | · | M.1 | · | · | · | · | · | · |
| `MintRetry` | · | · | · | · | M.2 | · | · | · | · | · | · |
| `MintNotReconnectable` | · | · | · | · | M.4 | · | · | · | · | · | · |
| `MintTransportUnavailable` | · | · | · | · | M.5 | · | · | · | · | · | · |
| `Found` | · | · | P2.1 | · | · | · | · | · | · | K.6 | · |
| `NotFound` | · | · | P2.2 | · | · | · | · | · | · | K.7 | · |
| `DiscoveryFailed` | · | · | P2.3 | · | · | · | · | · | · | K.8 | · |
| `Attached` | · | · | · | · | · | R.1 | · | · | · | · | · |
| `AttachFailed` | · | · | · | · | · | R.2 | · | · | · | · | · |
| `OfferSeen` | · | · | · | · | · | · | W.1 | · | · | · | · |
| `VideoConnected` | · | · | · | · | · | · | · | A.1 | · | · | · |
| `Decoded` | · | · | · | · | · | · | · | A.2 | · | · | · |
| `FirstFrame` | · | · | · | · | M.8 | R.7 | · | A.3 | · | · | · |
| `Minor` | X2 | X2 | X2 | X2 | X2 | X2 | X2 | X2 | X2 | X2 | · |
| `PeersLost` | · | · | · | · | M.9 | R.8 | · | A.4 | · | · | · |
| `SocketLost` | · | · | · | · | · | · | W.2 | A.5 | · | · | · |
| `HostAway` | · | · | · | · | M.10 | R.9 | W.3 | A.6 | · | · | · |
| `NotAssigned` | · | · | · | · | · | · | W.5 | A.8 | · | · | · |
| `SessionClosed` | · | · | · | · | M.12 | R.11 | W.6 | A.9 | · | · | · |
| `HostBye` | · | · | · | · | · | · | W.7 | A.13 | · | · | · |
| `TakenOver` | · | · | · | · | X7 | X7 | X7 | X7 | X7 | · | · |
| `VideoRefused` | · | · | · | · | M.13 | R.12 | · | A.10 | · | · | · |
| `VideoAbandoned` | · | · | · | · | M.14 | R.13 | · | A.11 | · | · | · |
| `Unplayable` | · | · | · | · | M.15 | R.3 | W.8 | A.12 | · | · | · |
| `WtRetryable` | · | · | · | · | · | · | · | A.14 | · | · | · |
| `WtFallback` | · | · | · | · | · | · | · | A.15 | · | · | · |
| `LegacyHostLost` | · | · | · | H.4 | M.11 | R.10 | W.4 | A.7 | · | · | · |
| `Stale` | X1 | X1 | X1 | X1 | X1 | X1 | X1 | X1 | X1 | X1 | · |
| `Cancel` | X10 | X10 | X10 | X10 | X10 | X10 | X10 | X10 | X10 | X10 | · |
| `End` | X11 | X11 | X11 | X11 | X11 | X11 | X11 | X11 | X11 | X11 | · |
| `Resumed` | X12 | X12 | X12 | X12 | X12 | X12 | X12 | X12 | X12 | X12 | · |
| `Tick` | · | P1.1 | P2.4 | H.5 | M.16 | R.14 | W.12 | A.19 | C.5 | K.11 | · |

11 states by 46 events is 506 pairs. 188 match one explicit rule, 318 take their
state's default, and none matches two. The script that produced this grid checked that.
