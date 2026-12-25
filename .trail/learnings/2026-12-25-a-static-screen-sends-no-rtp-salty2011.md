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
  - AGENTS.md
  - CONTEXT.md
  - core/src/player.rs
  - core/src/media_silence.rs
  - core/src/media_gstreamer/telemetry.rs
  - core/src/stream_health.rs
  - core/tests/lifecycle_torture.rs
---

## Decided
- `core/src/player/stall_watch.rs` holds two clocks for a session that has played. `Playing` with the video peer unheard for 20 s returns to `Reconnecting` owing a frame. A session waiting for a frame for 20 s (attached, no video recovery in flight) gets a full drop, then a rebuild, then nothing. Neither clock ends a session, directly or through the re-attach ladder (`stall_reattach_pending` keeps the deadline's re-attaches off the attempt budget).
- The `Playing` clock reads `MetricName::VideoPeerHeard`, emitted where each engine's own stall watch counts media. GStreamer reports it only once a pong has been seen. It is off until the engine reports it, and again after a rebuild (`peer_replaced`).
- One settle rule in `Player::settle_on_frames`: fresh frames on the attachment that played return the session to `Playing`, whichever completion event is missing. While the engine still reports the recovery in flight they must keep flowing 2 s (`FrameFlow`).
- A frame is evidence only if observed after video last stopped (`video_frame_fence_ns`), and nothing is evidence between a rebuild and its `FirstFrame` (`attach_unproven`).
- `Seen::host_producing_video` is the input left for a served "host is producing video" fact. `None` everywhere today.

## Tried and ruled out
- Timing decoded frames while `Playing`: a static screen sends no RTP (`protocol/signaling.md` amendment 110).
- `InputRttMs` as the liveness signal: in the browser `media.js` falls back to the candidate pair's `currentRoundTripTime`, which stays readable on a dead path.
- A `RestartIce` from policy on a stall: `IceRecoveryLadder::on_policy_restart` resets the engine ladder's attempts.
- A rung that fails the stream: it ended healthy sessions (review of #213 found two `DELETE` paths even without it, through the ladder's budget and an in-place episode's 120 s budget left running under playback).
- `Reattached` clearing the video in-flight bit: it let the frame deadline re-attach over a restart the engine was still making.
- Bounds under 15 s: the GStreamer silence rung is 15 s for a lab reason; policy must speak after it.

## Watch out
- `rig.tick(ms)` in `core/tests/player_policy.rs` is the absolute clock, and the stall clocks restart across any gap over 5 s between ticks.
- The `stall_clocks` test module runs on a manual measurement clock set by `beat`: a sample fed with a stop is as old as the stop. Tests outside it run on the system clock, where a sample stamped with tick time is always newer than any stop.
- `cargo test --lib <filter> --test x` applies the filter to every target: a mutation run through it tested nothing.
- `core/src/media_gstreamer` only compiles with `--features gstreamer-macos`; the root workspace gates do not build it.
- `Reattached` is not proof the video stayed in place, and a `Reattached` or `SdpObserved` arriving while the engine is detached with a retry pending is the replaced socket's.
