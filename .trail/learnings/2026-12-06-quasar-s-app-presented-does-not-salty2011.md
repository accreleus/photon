---
title: "Quasar's 'app presented' does not mean the game is running, and host loss is never a failure code"
author: Salty2011
date: 2026-12-06
branch: docs/adr-0006-session-lifecycle
id: l-d6e523f9
scope: repo
status: active
src: agent
touches:
  - core/src/player/legacy_lifecycle.rs
  - core/src/player/lifecycle.rs
---

## Decided
A server with the typed lifecycle fields (amendment 108, a record with `revision`) is read typed: `ready_to_reveal`, `end_reason`, `launch_phase`. For an older server, core's lifecycle decisions match Quasar's free-text session detail only in `legacy_lifecycle`; the loader's older-server status line (`session_view::loader::status_phase`) also matches it, for the stall phase's copy only. Nothing in client code may treat "app presented" as "the game is running".

## Watch out
- The agent emits "app presented" when the game draws, but also when Steam needs the user (sign-in, Steam Guard, EULA), when its reveal cap fires, and when there is no launch helper.
- Host loss is written only as session detail text by the control plane's reaper. failure_code is set only on a failed row, so checking failure_code == "host_lost" never fires against a real server. A fixture that sets it hides this.
- On a swap or reboot, a later generation reports "running" before "app booting". A "running and not booting means presented" fail-open must be evaluated per generation.
- Audit a fresh worktree off origin/develop: an old local checkout can predate the public history and give wrong facts.

In the code: core/src/player/legacy_lifecycle.rs (the only `state_detail` reader, host loss, the per-generation reveal fail-open); core/src/player/lifecycle.rs (the typed fields). See docs/adr/0006.
