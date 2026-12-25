---
title: "A static screen sends no RTP, so policy's Playing stall clock times VideoPeerHeard, not frames (#172)"
author: Salty2011
date: 2026-12-25
branch: fix/172-playing-stall-watchdog
cost: { minutes: 39, tokens: 552549 }
id: l-10cf4d42
scope: repo
status: active
src: agent
touches:
  - core/src/player/stall_watch.rs
  - core/tests/player_policy.rs
  - core/src/player.rs
  - core/src/media_silence.rs
  - core/src/media_gstreamer/telemetry.rs
  - core/src/stream_health.rs
  - core/tests/lifecycle_torture.rs
---

## Decided
- `core/src/player/stall_watch.rs` holds two clocks for a session that has played. `Playing` with the video peer unheard for 20 s returns to `Reconnecting` owing a frame. A session waiting for a frame for 20 s (attached, no video recovery in flight) gets a full drop, then a rebuild, then nothing.
- Neither clock ends a session by itself, and the ladder a rung starts is kept from doing it for them. Which budget bounds a re-attach is answered in one place, `core/src/player/recovery_budget.rs` (`RecoveryBudget::applies`): a pending rung, then an open in-place episode, then failures after a rung, then the attempt count.
  - Two forgiveness rules are written once in that type, over all its clocks (`Clock::ALL`), never at a call site. Hold: an attach that held 60 s before a failure or an exhaustion makes it a new outage, every clock restarts and the counts too. Gap: over 5 s *between* two heartbeats is charged to no clock, and is not a hold. Time a heartbeat spends blocked in its own requests is charged, each request up to its 30 s timeout (`Player::observe_gap`); the stall clocks use the same measure.
  - A rung's own re-attach spends no attempt budget. It is asked for 120 s from the rung; then it is parked: the session is left live and out of `Playing`, with no `DELETE`. A parked re-attach is started again if the picture comes back (2 s of frames) or the engine asks for signaling: once with a whole bound, then one attempt a minute.
  - A transport failure after a rung, in place or a full drop, is retried for 120 s from the first failure. A rung restarts that budget. Failures closer together than that share one budget, which is what still ends a dead path.
  - Host loss during any of it starts its failover with the attempt count at zero.
  - The cap of 12 in-place episodes has its own type (`core/src/player/signaling_episodes.rs`). The stable minute that forgives them is measured on a socket from `SignalingOpened`, not from the end of an episode: a rung ends one, and the socket it opened was then timed by nothing. A socket's own close starts the minute over; one policy replaced keeps its time.
  - The engine's `RecoveryExhausted` ends its run: nothing is attached after it (`engine_run_ended`). During a stall recovery it is answered with new peer connections each time, on a growing back-off, until 120 s after the first rung, then parked. An exhaustion with no rung before it is not: it takes the ordinary path and ends the session after five rebuilds (#232).
- A session still ends on a real failure past those bounds, on the 12-episode cap, and when the server says it is gone. On the signaling-token mint any `409` says so, whatever its code (released control planes answer `conflict`); a `404` and any other `4xx` end it at once too, and only a network error, an unreadable answer, a `5xx` or a `429` is retried (`ControlFailure::from_signaling_mint`, that route only). A `401` there keeps the sign-in problem and sends no `DELETE`.
- After a rung and before a frame, a re-attach's socket closing with `1000` or `4404` is a failed attach, not the session ending.
- The `Playing` clock reads `MetricName::VideoPeerHeard`, emitted where each engine's own stall watch counts media. GStreamer reports it only once a pong has been seen. It is off until the engine reports it, and again after any attach that may be on new peer connections.
- One settle rule in `Player::settle_on_frames`: fresh frames on the attachment that played return the session to `Playing`, whichever completion event is missing. While the engine still reports the recovery in flight they must keep flowing 2 s, timed by the frames' own timestamps (`FrameFlow`).
- A frame is evidence only if observed after video last stopped (`video_frame_fence_ns`), by more than the span of frames the engine's samples describe (`MediaCandidate::frame_sample_span_ns`: zero natively, the stats interval in the browser). Nothing is evidence on an attach that may be on new peer connections until its `FirstFrame`, or until the engine says it kept them (`CandidateEvent::AttachServed`, taken only until the attach has played). Policy cannot tell from the command: a re-attach asking for both offers keeps the peers in one engine and replaces them in another.
- A played session that falls back from WebTransport owes a frame like any video that stopped. A fresh `Attach` after a host-lost failover is not timed by the frame deadline until its first frame.
- `Seen::host_producing_video` is the input left for a served "host is producing video" fact. `None` everywhere today.

- What the alert says past the grace reads `ActiveSession::recovery` (`RecoveryStand`), not whether an attempt is scheduled: read from the schedule, it said "isn't coming back on its own" between two re-attaches a minute apart.

## Tried and ruled out
- Taking the gap from the start of one heartbeat to the start of the next. Against an unreachable server nearly all the time is spent inside heartbeats, blocked in requests of 10 to 30 s, so every second was forgiven and no budget ever ended. It was hidden by a test moved from 10 s beats to 1 s ones: a test that jumps the clock says nothing about where the time went.
- One cap on a whole heartbeat's own time: a heartbeat makes up to four requests (poll, mint, stats, trace events), so the cap forgave real time again. The bound is per request.
- Applying the hold and gap rules where a clock is started or read: five rounds each found the next clock one of them had missed (the last: the in-place episode's, by both).
- Timing decoded frames while `Playing`: a static screen sends no RTP (`protocol/signaling.md` amendment 110).
- `InputRttMs` as the liveness signal: in the browser `media.js` falls back to the candidate pair's `currentRoundTripTime`, which stays readable on a dead path.
- A `RestartIce` from policy on a stall: `IceRecoveryLadder::on_policy_restart` resets the engine ladder's attempts.
- A rung that fails the stream. Three reviews of #213 then found the ladder doing it anyway: an in-place episode's 120 s budget left running under playback; the deadline's refused mints counted against the next real failure; a failure clock started after one rung and still running at the next rung, at a blip minutes later, and at host loss.
- Clearing the post-rung failure clock at every successful attach: a path whose socket never opens after the attach then retries for ever.
- Retrying a rung's refused mints without a bound: a real `Disconnected` inside it was absorbed and the mint loop never stopped.
- Three clocks as three `Option` fields with the winner picked by branch order in `schedule_next_attempt`: each of three review rounds found a sequence in which one clock went on running under a state another branch owned (the last: an in-place entry that did not apply the hold rule).
- Waiting, attached, for a frame after the engine's exhaustion: the GStreamer run has ended by then (`RecoveryExhaustedStop`), so a host that came back was never asked and the session never played.
- Treating only `Rebuild` as new peer connections: the GStreamer engine also starts a new run on `REQUEST_ALL` with changed ICE URLs and on leaving WebTransport.
- Setting the attachment ready-and-awaiting at `Recovered`, `PeerConnected` or `Reattached`: redundant once frames settle a waiting session, and deleted.
- Policy tests that feed only `VideoPeerHeard` after a rung: the GStreamer engine sends `RecoveryAttempt` and `RecoveryExhausted` there instead, at about 4, 12, 25 and 43 s after a re-attach (up to 12 s later while its answer is outstanding), which is the stream that found the ordinary budget ending the session.
- Bounds under 15 s: the GStreamer silence rung is 15 s for a lab reason; policy must speak after it.

## Watch out
- On macOS a sleep leaves no heartbeat gap: `Instant` stands still while the machine sleeps, so the gap rule sees nothing there. It acts on suspended processes, and on systems whose monotonic clock counts sleep.
- `Player::now_monotonic_ms` is when the heartbeat *started*. What must not be dated before it happened (an attach made after a slow mint, evidence drained after a slow poll, a refusal that took 30 s) uses `Player::policy_now_ms`.
- `rig.tick(ms)` in `core/tests/player_policy.rs` is the absolute clock, and the stall clocks restart across any gap over 5 s between ticks. The recovery budgets do not run across one either: a test that jumps ten seconds at a time never spends a budget.
- The `stall_clocks` test module runs on a manual measurement clock set by `beat`: a sample fed with a stop is as old as the stop. Tests outside it run on the system clock, where a sample stamped with tick time is always newer than any stop.
- The policy rig's candidate is silent: it answers no command. A test of an outage uses the engine doubles in the `stall_clocks` module (`Engine`, `stalled_on`), which report as the real engines do: GStreamer sends `Reattached` with the first frame when video was asked for (at socket open only when it was kept), and reports nothing after `RecoveryExhausted` until the next `Reattach`. A hand-written event list that had it exhaust eight times and then show a frame hid a High for three rounds. No engine sends `Interrupted` for video. The browser double runs the real `StallRecovery` and `IceRecoveryLadder`; a hand-written one that said nothing after a re-attach hid the in-place path a real page takes 6 s after every attach.
- Every loop in a test is bounded: a mutant turned an unbounded `while mints(..) < n` into a hang that cost two mutation batches.
- `cargo test --lib <filter> --test x` applies the filter to every target: a mutation run through it tested nothing.
- `core/src/media_gstreamer` only compiles with `--features gstreamer-macos`, and its WebTransport tests only with `webtransport-agent` as well; the root workspace gates build neither.
- A `Reattached` or `SdpObserved` arriving while the engine is detached with a retry pending, or parked, is the replaced socket's.
- The frame fence is the drain's time, not the event's: a blip, its recovery and its only frame in one drain, then a static picture, costs 20 s and a full drop.
