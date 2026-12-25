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
- Neither clock ends a session by itself, and the ladder a rung starts is kept from doing it for them:
  - A rung's own re-attach (`stall_reattach_pending`) spends no attempt budget. Its mints are asked for 120 s from the rung; then they stop and the session is left as it is, live and out of `Playing` (`stall_parked`): no `DELETE`, no end.
  - A transport failure after a rung is retried for 120 s from the first failure (`stall_failure_started_ms`). A rung restarts that budget; so does an attach that then held for 60 s. Failures closer together than that share one budget, which is what still ends a dead path.
  - Host loss during any of it starts its failover with the attempt count at zero. The ordinary five attempts then end a host that stays lost.
  - The engine's `RecoveryExhausted` after a rung is the ladder's next step (new peer connections once, then nothing), not a failure on the ordinary budget.
- A session still ends on a real failure past those bounds, on the 12-episode cap, and when the server says it is gone. On the signaling-token mint any `409` says so, whatever its code: released control planes answer `conflict`, not the contract's `session_not_reconnectable` (`ControlFailure::from_signaling_mint`, that route only).
- The `Playing` clock reads `MetricName::VideoPeerHeard`, emitted where each engine's own stall watch counts media. GStreamer reports it only once a pong has been seen. It is off until the engine reports it, and again after any attach that may be on new peer connections.
- One settle rule in `Player::settle_on_frames`: fresh frames on the attachment that played return the session to `Playing`, whichever completion event is missing. While the engine still reports the recovery in flight they must keep flowing 2 s, timed by the frames' own timestamps (`FrameFlow`).
- A frame is evidence only if observed after video last stopped (`video_frame_fence_ns`), by more than the span of frames the engine's samples describe (`MediaCandidate::frame_sample_span_ns`: zero natively, the stats interval in the browser). Nothing is evidence on an attach that may be on new peer connections until its `FirstFrame`, or until the engine says it kept them (`CandidateEvent::AttachServed`, taken only until the attach has played). Policy cannot tell from the command: a re-attach asking for both offers keeps the peers in one engine and replaces them in another.
- A played session that falls back from WebTransport owes a frame like any video that stopped. A fresh `Attach` after a host-lost failover is not timed by the frame deadline until its first frame.
- `Seen::host_producing_video` is the input left for a served "host is producing video" fact. `None` everywhere today.

## Tried and ruled out
- Timing decoded frames while `Playing`: a static screen sends no RTP (`protocol/signaling.md` amendment 110).
- `InputRttMs` as the liveness signal: in the browser `media.js` falls back to the candidate pair's `currentRoundTripTime`, which stays readable on a dead path.
- A `RestartIce` from policy on a stall: `IceRecoveryLadder::on_policy_restart` resets the engine ladder's attempts.
- A rung that fails the stream. Three reviews of #213 then found the ladder doing it anyway: an in-place episode's 120 s budget left running under playback; the deadline's refused mints counted against the next real failure; a failure clock started after one rung and still running at the next rung, at a blip minutes later, and at host loss.
- Clearing the post-rung failure clock at every successful attach: a path whose socket never opens after the attach then retries for ever.
- Retrying a rung's refused mints without a bound: a real `Disconnected` inside it was absorbed and the mint loop never stopped.
- Treating only `Rebuild` as new peer connections: the GStreamer engine also starts a new run on `REQUEST_ALL` with changed ICE URLs and on leaving WebTransport.
- Setting the attachment ready-and-awaiting at `Recovered`, `PeerConnected` or `Reattached`: redundant once frames settle a waiting session, and deleted.
- Policy tests that feed only `VideoPeerHeard` after a rung: the GStreamer engine sends `RecoveryAttempt` and `RecoveryExhausted` there instead, about 37 s apart, which is the stream that found the ordinary budget ending the session.
- Bounds under 15 s: the GStreamer silence rung is 15 s for a lab reason; policy must speak after it.

## Watch out
- `rig.tick(ms)` in `core/tests/player_policy.rs` is the absolute clock, and the stall clocks restart across any gap over 5 s between ticks.
- The `stall_clocks` test module runs on a manual measurement clock set by `beat`: a sample fed with a stop is as old as the stop. Tests outside it run on the system clock, where a sample stamped with tick time is always newer than any stop.
- The policy rig's candidate is silent: it answers no command. A test that models an engine emits that engine's own order (`gstreamer_attach`, `KEPT`, `REPLACED`). No engine sends `Interrupted` for video.
- `cargo test --lib <filter> --test x` applies the filter to every target: a mutation run through it tested nothing.
- `core/src/media_gstreamer` only compiles with `--features gstreamer-macos`, and its WebTransport tests only with `webtransport-agent` as well; the root workspace gates build neither.
- A `Reattached` or `SdpObserved` arriving while the engine is detached with a retry pending, or parked, is the replaced socket's.
- The frame fence is the drain's time, not the event's: a blip, its recovery and its only frame in one drain, then a static picture, costs 20 s and a full drop.
