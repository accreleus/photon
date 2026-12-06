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
  - shells/photon/src/model/loader.rs
  - core/src/player.rs
---

## Decided
Until the typed lifecycle fields from the protocol proposal exist, client code matches Quasar's free-text session detail in exactly one place in core. Nothing in client code may treat "app presented" as "the game is running".

## Watch out
- The agent emits "app presented" when the game draws, but also when Steam needs the user (sign-in, Steam Guard, EULA), when its reveal cap fires, and when there is no launch helper.
- Host loss is written only as session detail text by the control plane's reaper. failure_code is set only on a failed row, so checking failure_code == "host_lost" never fires against a real server. A fixture that sets it hides this.
- On a swap or reboot, a later generation reports "running" before "app booting". A "running and not booting means presented" fail-open must be evaluated per generation.
- Audit a fresh worktree off origin/develop: an old local checkout can predate the public history and give wrong facts.

In the code: shells/photon/src/model/loader.rs (failure_code host_lost branch, 180 s reveal cap), core/src/player.rs (app_booting from state_detail/app_launch_state); server: quasar node-agent launch_helper.rs / runner.rs (reveal paths), control-plane session/store.go (host_lost), agent_state.go (failure_code). See docs/adr/0006 and quasar-protocol PROPOSAL P-SESSION-LIFECYCLE (#84).
