---
title: "e2e wait_playing must read the reveal after the launching act, not core's phase (#73)"
author: Salty2011
date: 2026-12-13
branch: fix/cmd-return-no-game-page
cost: { minutes: 29, tokens: 334980 }
id: l-892f8a09
scope: repo
status: active
src: agent
touches:
  - shells/photon/e2e/src/worker.rs
---

## Decided
- #73 (offline e2e `library-browse`: ⌘Return lands on `game` after End session) was a harness misread, not a Return/⌘Return double dispatch. `shells/photon/e2e/src/worker.rs` `wait_playing` now accepts only a `loader.revealed` after the scenario's last act (`launch_reveal`).

## Tried and ruled out
- Key dispatch: `library_view.rs` `control()` returns early for a modified Return and `tile_keys` handles ⌘Return; GPUI keymap matching is exact. No path opens the page.
- The model's queued launch (Play pressed while the previous session stops) is correct: see `loading_tests.rs` `a_tile_play_queued_behind_a_stopping_session_ends_back_on_the_library`.

## Watch out
- While a press waits behind a stopping session, the pilot's `phase` is still the OLD session's `playing`. The shared `run.cursor` may sit before that session's `loader.revealed`. `wait_event` from the cursor will match stale events.
- The pilot's `end_session` act on a screen still showing a loader is the loader's Cancel, and Cancel goes to the game page (U7).
- To reproduce: delay the fake's `DELETE /v1/sessions/{id}` by 300 ms (`fake-quasar/src/routes.rs` `stop_session`, local only). The old harness then fails `tile_cmd_return_back_to_library` almost every run.
