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
- `core/src/player/stall_watch.rs` holds the two post-first-frame clocks: `Playing` with the video peer unheard for 20 s returns to `Reconnecting` owing a frame; a played session waiting for a frame for 20 s (attached, no video recovery in flight) gets a full drop, then a rebuild, and nothing after that. Neither clock ever ends a session.
- The `Playing` clock reads a new engine metric, `MetricName::VideoPeerHeard`, emitted where each engine's own stall watch counts media: `MediaHeard::observe` (GStreamer: RTP or input pongs, reported only once a pong has been seen, since a host that answers no ping is silent on a static screen), the browser candidate's `media` count (RTP, RTCP sender reports, pongs), the WebTransport pong. It is off until the engine has reported the metric once.
- The frame debt (`video_owes_frame`) is set wherever the picture is not back when video stops, and an in-place `Reattached` or `Recovered` that cannot count the video as kept leaves the attachment `media_ready` + `awaiting_video_after_recovery`, so a frame metric pays it (#172 item 1).

## Tried and ruled out
- Timing decoded frames while `Playing`: a static screen sends no RTP (`protocol/signaling.md` amendment 110), so a healthy session decodes nothing for minutes.
- `InputRttMs` as the liveness signal: in the browser `media.js` falls back to the candidate pair's `currentRoundTripTime` when no pong came for 3 s, which stays readable on a dead path.
- A `RestartIce` from policy on a stall: `IceRecoveryLadder::on_policy_restart` resets the engine ladder's attempts.
- A third rung that fails the stream: the web shell does not send `SetPresentationContext`, so a hidden tab that presents nothing (or has its page timers throttled) would be ended. Real engines already fail a dead path through `RecoveryExhausted` and the re-attach attempt budget.
- Bounds under 15 s: the GStreamer engine's silence rung is 15 s for a lab reason (restarts asked for at 5 s ended sessions libnice would have recovered); policy must speak after it.

## Watch out
- `rig.tick(ms)` in `core/tests/player_policy.rs` is the absolute clock, and the stall clocks restart across any gap over 5 s between ticks: a test that wants one to run out must tick in steps of 5 s or less.
- `core/src/media_gstreamer` only compiles with `--features gstreamer-macos`; `cargo test --workspace` at the root does not build it.
- `Reattached` is not proof the video stayed in place: GStreamer sends `Reattached` then `FirstFrame` when the video was asked for, and the browser candidate withholds `Reattached` while its video ladder is recovering.
