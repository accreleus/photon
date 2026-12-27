# photon-e2e — the Photon scenario runner

Runs a JSON plan against the real Photon.app through its automation driver ("pilot",
`shells/photon/README.md`, "Automation (pilot)"), always ends the session it started, and writes a
**run bundle** in quasar's format 1 (`scripts/validate/stream/bundle.mjs` in quasar; the guide is
quasar's `docs/testing-e2e-suite.md`). Plan of record: F2 in
`docs/spec/plan-2026-11-24-macos-gpui-client.md`.

A member of the `shells/photon` workspace (it shares the lock and runs `fake-quasar` in-process).

## Run

From `shells/photon`, the Metal toolchain and Rust 1.100.0 at hand, on the Mac's own screen (the
app opens a real window; screenshots need the window server):

```sh
cargo +1.100.0 build --locked -p photon-e2e
./target/debug/photon-e2e run smoke-offline              # a shipped plan, by name
./target/debug/photon-e2e run failures-offline --app ../../build/photon-e2e-app/offline/Photon.app
./target/debug/photon-e2e run path/to/plan.json --out /some/new/dir
./target/debug/photon-e2e validate <bundle-dir>          # the in-tree check alone
```

`run <plan> [--app <Photon.app|binary>] [--out <dir>] [--offline | --lab] [--quasar-validator <bundle.mjs>]`

- A plan is a path, or the name of one in `plans/`.
- `--offline` (the default, and what an offline plan says): the runner starts `fake-quasar`
  in-process, builds the app with `--features automation,fake-engine`
  (`scripts/build/photon-macos-app.sh`, into `build/photon-e2e-app/offline`) unless `--app` names
  one, and signs it in with `PHOTON_DEV_*` from the fake's announcement (or through the form as
  `player@fake-quasar.example`).
- `--lab`: a real stack, from the environment only. `PHOTON_E2E_API` (`https://…`),
  `PHOTON_E2E_TLS_SHA256` (the leaf's SHA-256, for a self-signed stack, from your own
  `openssl s_client`), and either `PHOTON_E2E_TOKEN` (the app's dev sign-in takes it) or
  `PHOTON_E2E_EMAIL` + `PHOTON_E2E_PASSWORD` (the app signs in through its form, driven by pilot
  acts; the runner signs in once itself for its DELETE and the verdict). `PHOTON_E2E_APP` names the
  app `"default"` means (an id or the exact name; else the first). The app is built with
  `--features automation` (the real GStreamer engine) into `build/photon-e2e-app/lab`. None of
  these is written to disk, printed, or left in the bundle: each literal is replaced (`<token>`,
  `<credential>`, `<user>`, `<stack>`), as written and JSON-escaped, before the secret scan, and
  in every line the runner prints (transport errors included: a TLS error names the host);
  secrets shorter than 8 characters are refused at start (they could not be removed without
  damaging other text), a host is replaced however short. They are kept out of the app's
  environment. **Pixels**: before its first screenshot the worker turns on the pilot's privacy mode
  (`privacy {mask_identity: true}`), so every screen draws the account, the e-mail being typed and
  every server address masked; a run that cannot turn it on does not run.
- `--out` must not exist; the default is `build/photon-e2e/<plan>-<UTC time>`. The bundle is built
  in a staging directory beside it, scrubbed, checked, and only then renamed into place. A bundle
  that fails the check is deleted and the run exits 2; a staging directory a dead run left is
  removed by the next run.
- The app starts in an empty home folder of the run's own (`PHOTON_DATA`, `HOME`), with its secrets in
  memory, so it neither reads nor changes this Mac's saved servers and sign-ins. macOS ends it at a
  time limit (`PHOTON_TIME_LIMIT_S`: the plan's budget and five minutes), should the supervisor be
  killed. GStreamer's plugin cache is in that folder too, so every run builds it anew.
- The app's preferences file (`PHOTON_PREFERENCES_FILE`: Account > Appearance's theme, the A/B
  swap, Launch in full screen, the window) is the run's own, removed with it: every run starts from
  the defaults (Dark) and the Mac's own file is never touched. The supervisor seeds it before the
  app starts (`worker_macos.rs`, `seeded_preferences`): Launch in full screen off, so every
  scenario plays windowed unless it turns it on, and a window frame as a last run would have kept
  it, which `macos` checks the window opened at.
- The app's artwork cache (`PHOTON_ART_CACHE_DIR`) is a directory of the run's own, removed with
  it, so the first library visit fetches every image. `PHOTON_E2E_ART_CACHE_DIR` names a lasting
  one instead: a second run with it measures disk hits (`timings.json` `art_visits`).
- `--quasar-validator` (or `PHOTON_E2E_QUASAR_VALIDATOR`): quasar's `bundle.mjs`, run with `node`
  after the in-tree check; its failure fails the run.

The run ends with `RESULT status=ok|failed target=photon-e2e bundle=<dir> pass=N fail=N error=N
skipped=N` on stderr and the bundle's path on stdout. Exit 0 when at least one scenario passed and
none failed or errored; 1 otherwise; 2 for a usage error or an invalid bundle.

The gate, `scripts/check/check-photon-macos.sh`, runs `smoke-offline` and `failures-offline`
(step 7), and `soak-offline-short` too with `PHOTON_SOAK=1`, and prints each bundle's path. With no GUI session it reports SKIPPED and fails, unless
`PHOTON_E2E_ALLOW_SKIP=1`.

## Plans

`{"name", "mode"?, "scenarios": [{"scenario", "params"?}]}`, quasar's plan shape plus an
optional `mode`. Strict: an unknown top-level key is a usage error; an unknown scenario or
parameter, or one of the wrong type or out of bounds (`hold_s` and `screenshot_every_s` at most
3600, every timeout at most 600), is that scenario's `error` and the rest still run. The
supervisor's budget for the whole plan is fixed from these before anything starts.

| Scenario | Params (default) | Does | Criteria |
|---|---|---|---|
| `sign-in` | `via` (`dev` with a token, `form` with an e-mail and password), `timeout_s` (45) | `dev`: the app was started with `PHOTON_DEV_*`; waits for Home, where a sign-in lands. `form`: types the address, checks the offered certificate is the pinned leaf, trusts it, types e-mail and password, signs in | `home_reached`, `certificate_is_the_pinned_leaf` (form) |
| `home` | `expect_hero` (`Rally Forever`), `expect_highlights`, `expect_recent`, `expect_favourites` (comma-separated names; the defaults are fake-quasar's fixtures), `timeout_s` (30), `step_timeout_s` (30) | Waits for Home with every section answered (`props.settled`, the `home_visible` event), checks the hero is the first highlight and each rail's titles in order, screenshot; that focus landed on the stage's Play (a build that can play); that the strip's account avatar opens its menu and Back closes it on Home; then the hero's Play (`home.hero.launch`, the featured app's default profile), waits for `playing`, ends the session and waits for Home again | `home_settled`, `hero_is_the_first_highlight`, `rail_highlights_matches`, `rail_recent_matches`, `rail_favourites_matches`, `focus_on_stage_play` (a build that can play), `account_menu_opens_and_closes`, `hero_play_launches` (`null` on a build that cannot play), `back_to_home` |
| `library` | `min_apps` (1), `timeout_s` (30) | Goes to the library from wherever the frame is (a sign-in lands on Home), waits for a painted library with rows; records the apps; screenshot | `library_on_screen`, `apps_listed`, `can_launch` |
| `library-browse` | `search` (`frost`), `expect_search` (`Frostline`), `palette` (`glass`), `timeout_s` (20) | Browses the library as a person does (built for fake-quasar's library): sorts by Recently played (once the play history offers it), filters to Favourites, types a search, toggles a favourite on and off, opens the ⌘K palette on its recent games, opens a game's page from it, back to the library, then plays the first tile from its Play (the cover's, owner review 2026-11-25) and the second with a real ⌘Return on the focused tile (the pilot's `key`), each through the loader, ending each session. Each act waits for its painted frame; screenshots of each step. Its acts' latencies are in `timings.json` like any act | `sorts_offered`, `sorted_by_recently_played` (Rally Forever, played last, leads), `filtered_to_favourites`, `search_narrows` (exactly `expect_search`), `favourite_shown_at_once` (the heart in the next frame, before the server's answer is published), `favourite_put_logged` and `unfavourite_delete_logged` (`PUT`/`DELETE /v1/me/favourites/<id>` in the fake's request log; `null` without the fake), `palette_lists_recent_games` (the first group is Recent, Rally Forever first, with its cover's app id), `palette_opens_the_game`, `back_to_library`, `tile_play_launches` (session, then playing; `loader` in `observed`), `tile_play_back_to_library`, `tile_cmd_return_launches`, `tile_cmd_return_back_to_library`, `every_act_answered` (no `act_no_change`) |
| `game-page` | `app` (`Rally Forever`), `expect_related` (`Frostline`), `timeout_s` (20), `step_timeout_s` (30) | Opens the app's page from its library tile (focused first), waits for its data, checks the sections, screenshot; Play from the page to `playing`, ends the session, back on the page; the page's Back to the library | `opened_from_library`, `hero_named`, `facts_line_shown`, `settings_line_answered`, `history_shown`, `about_shown`, `related_shown`, `play_focused_on_arrival` (`state`'s `focused`), `play_from_page_plays` (`null` on a build that cannot play), `back_on_the_page_after_the_session`, `back_to_library`, `focus_restored_on_the_tile` |
| `launch-options` | `app` (`Rally Forever`), `timeout_s` (20), `step_timeout_s` (30) | Offline (built for fake-quasar's menu). Opens the app's page, then its launch options (Change), walks the cascade (HEVC, then 1440p), switches to H.264 to see an ineligible row's reason, sets H.264 720p (Lite) as the default, then picks HEVC 1440p (Crisp) and plays it to `playing`, ends the session back on the page, and puts the game's own settings back (Use recommended). Screenshots of each step; the acts' latencies go to `observed.act_latency_ms` | `panel_opened`, `focus_in_the_panel`, `cascade_walked`, `ineligible_reason_shown`, `default_shown_at_once` (the label in the next frame), `default_patch_logged` (`PATCH /v1/me/profile-preferences` with `default_profile_id: lite-720p60` in the fake's log; `null` without the fake), `chosen_profile_plays`, `launch_sent_profile` (the fake's log has `POST /v1/sessions` with `profile_id: crisp-1440p60` and `stream.codec: h265`), `settings_line_names_the_pick`, `pyrowave_off_when_not_offered` (the fake's default profiles offer no PyroWave: Ultra-low latency listed, disabled, with the reason) |
| `launch-matrix` | `app` (`default`), `hold_s` (10), `frames_at_least` (30), `step_timeout_s` (60) | Lab. Opens the app's launch options and lists every enabled codec × frame rate × resolution (each codec, each rate it reaches, each size selectable there); then for each: opens the panel, picks it, Play now, waits for `playing` and frames, holds `hold_s` watching for a stall, screenshot, ends the session back on the page | `matrix.<codec>.<fps>.<height>` per combination: playing, frames flowing, the negotiated codec (any for Auto) and height as picked, no phase change during the hold |
| `artwork` | `settle_s` (2), `hit_budget_ms` (300) | Offline and lab. On the library: waits until no tile is a skeleton (pilot `{"art_settled": true}`), counts what the tiles show, screenshot; then Home and back (the app keeps running, so the art is in memory), and reads that visit's `art_paint` events | `art_or_placeholder_in_time`, `art_drawn` (at least one image), `second_visit_settled`, `second_visit_cache_hit` (every image painted on that visit, at least one, is a `hit`; only rows on screen report a paint), `art_visible_on_hit_in_budget` (the last paint at most `hit_budget_ms` after the library's painted `screen` event) |
| `launch-hold` | `app` (`first`; an id, a name, or `default`), `hold_s` (60), `screenshot_every_s` (10), `frames_at_least` (30), `step_timeout_s` (60), `verdict` (false), `fake_launch` (offline only: the fake's launch scenario for this Play, e.g. `paced_steps`; back to `ok` once the session is created), `codec` (none: the plain Play; `hevc`, `av1`, `h264` or `auto`: launched from the game's launch options with that codec row picked, an error if the row is not offered and enabled), `expect_fallback` (false; offline: the launch is planned onto WebTransport and its handshake fails, `pyrowave_pin_mismatch`), `capture_stream_mb` (none: off; lab: the app writes each H.265 session's elementary stream, up to that many MB, to the bundle's `stream-capture/` for `scripts/dev/hevc-stream-check.sh`) | Plays the app, waits for each of the loader's four steps as painted (a screenshot at each), checks frames flow, holds with a screenshot every `screenshot_every_s` and a stats sample every 2 s. Leaves the session running (`stop` ends it) | `loader.signaling_open`, `loader.pc_connected`, `loader.first_frame`, `loader.input_open`, `loader_steps_in_order`, `frames_flowing`, `codec_as_picked` (with `codec`: `stats.codec` is the pick), `hud_stats_pyrowave` and `stayed_on_webtransport` (with `codec` `pyrowave`: the Stats' codec PyroWave, a decoded frame rate and a bitrate, no fallback), `fell_back_to_webrtc`, `fallback_note_shown` and `fallback_note_cleared` (with `expect_fallback`, in place of `codec_as_picked`: a fallback reason, a warning over the picture, gone by itself with the stream playing), `held_playing`, `verdict_recorded` |
| `launch-failure` | `scenario` (a fake-quasar launch scenario), `expect`, `app`, `timeout_s` (20), `fail_after_ms`, `retry_after_secs` | Offline only (skipped in a lab). Sets the fake's scenario, plays, waits for what `expect` says, records what the screen shows (`result.json` `observed.shown`), screenshot, back to the library, fake back to `ok` | `problem_classified` (`expect.problem`: core's `ProblemKind`, plus `launch_refusal`, `retryable`), `problem_shown` (the problem's words are on screen), `reached_<phase>` (`expect.phase`), `played_first`, `launches_retried` and `waiting_shown` (`expect.launches_at_least`: a refusal core retries, read from the fake's request log) |
| `loader` | `case` (`stall`, `capacity`, `failure`, `cancel`), `app`, `timeout_s` (30), `fail_after_ms`, `retry_after_secs`, `step_ms` | Offline only (skipped in a lab). The launch loader (U7) against fake-quasar's loader scenarios. `stall`: `stall_after_signaling`, the transport stall at 12 s with its two actions, then Cancel. `capacity`: `capacity_exhausted_then_ok` (`Retry-After: 3`), the wait and its countdown, then the stream. `failure`: `app_never_presented`, the failure card (Try again, Back to game), its Details opened (the app log tail, Copy details), Back to game. `cancel`: `slow_steps`, Cancel after the first step. A screenshot at each stage; back to the library, fake back to `ok` | `stall_shown`, `stall_actions`, `countdown_shown`, `played_after_retry`, `launches_retried`, `failure_card`, `card_actions`, `card_details`, `back_to_game`, `first_step_shown`, `mid_load`, and for a cancel `cancel_to_library`, `tile_focused` (back where Play was pressed, on its tile: #106), `session_released` (always-stop: the fake says `stopping` or `stopped`), and in every case `acts_painted_within_100ms` (Play, Cancel, Back to game and Library, each act to paint: the real latencies; acts answered while the window was hidden are listed apart and left out, and a miss among only those makes the criterion inconclusive) |
| `hud` | `app` (`first`; launched only when nothing plays), `summon_budget_ms` (100), `swap_timeout_s` (20), `signal_levels` (true; false where the session runs on the real engine, which the fake link does not move) | The in-stream HUD (U8) over a playing session: the pill at rest; the HUD's capture (nothing of the HUD listed or drawn while captured) and the release chord through core's router; the summon (`act hud`) to the painted bar; each shelf section; the second render size (the fake logs `PATCH /v1/sessions/{id}/display`); a switch to the next game (`POST .../swap`: the loader's scene, then the new app); close. A screenshot of each state. Leaves the session running | `hud_zero_chrome_captured`, `hud_release_chord`, `hud_summon_ms` (the pilot's `hud` event `summon_ms`, act read to painted bar), `hud_shelf_<games|input|stats|display>`, `hud_display_patched` (`null` without the fake), `hud_swap_landed` (`observed.swap_ms`: the act to the state with the new app and the scene gone), `hud_closed` |
| `continue-playing` | `timeout_s` (30), `step_timeout_s` (30) | Offline only (skipped in a lab). The session lifecycle's resume (U9): a plan with this entry has the fake hold a session of its first app that the account left running (24 minutes, `POST /__fake/live`) before the app starts, so the cold start finds it. Waits for Home's stage to offer it (`state.life.state` `continue_playing`), screenshot; presses it (one act), waits for the stream, screenshot; ends it (End session, no confirmation) and checks the summary over the frame, screenshot, then its Dismiss. `observed.timings_ms`: `cold_start_to_continue_playing` (the app's start to its first `lifecycle` `continue_playing` event), `continue_playing_to_first_frame` (the act to the painted `loader.first_frame`), `cold_start_to_first_frame` | `continue_playing_offered` (the stage features it, its Play reads Continue playing), `focus_on_continue_playing` (`state.focused`), `resumed_in_one_act`, `same_session_resumed`, `fresh_token_no_launch` (a `signaling-token` mint and no `POST /v1/sessions` in the fake's log), `summary_shown`, `session_released`, `summary_dismissed` |
| `lifecycle` | `case` (`takeover`, `host_lost`, `rejoin`, `rejoin_expired`), `app`, `timeout_s` (30), `fail_after_ms` (2500), `rejoin_after_ms` (5000) | Offline only (skipped in a lab). Plays the app under the fake's lifecycle scenario and checks the named state (`state.life`) and its card. `takeover` (`taken_over`): the card, Take back focused, Take back plays again on a fresh token. `host_lost`: the card, Launch again focused, Back to library taking it there. `rejoin` (`rejoin_in_grace`): the rejoin alert with its time left, then the stream again. `rejoin_expired` (`rejoin_grace_expired`): rejoining, then the card that says the session could not be rejoined. A screenshot of each state; back to the library, fake back to `ok` | `played_first`, `<state>_shown`, `focus_on_primary` (`state.life.focus`), `card_actions` (ids and labels, in order), `taken_back`, `back_to_library`, `rejoining_shown` (focus on the picture, time left within the 120 s grace), `rejoined` |
| `account` | `timeout_s` (20) | Offline only (skipped in a lab). The Account page (U10) against fake-quasar: opens it by a person's inputs, never a model act (owner review 2026-11-26): the strip's avatar and its Account settings by real clicks (`click`), leaves it (Back), adds a live session (`POST /__fake/live`), opens it by Go > Account (`menu`) and by ⌘, (`key`), each followed by Back, then by ⌘4 (`key`); flips Input > Flip scroll direction and back; Appearance (Dark by default) to Light, then Dark again; revokes the fake's `…0002` device through its confirmation; ends the live session from My sessions through its confirmation; ends on the library. A screenshot per step; `observed.act_latency_ms.by_kind`: every act's `screen_changed_after_act` latency by act kind (`n`, `min`, `median`, `max`, `all`) | `opened_from_the_avatar_menu_by_a_click`, `focus_on_profile`, `left_account`, `opened_by_go_menu`, `opened_by_cmd_comma`, `opened_by_cmd_4` (focus on Profile again), `preference_shown_at_once`, `preference_patch_logged` (`PATCH /v1/me/region-input` with `input.flip_scroll`), `theme_default_dark`, `theme_light_shown`, `theme_back_to_dark`, `revoke_confirm_focus_on_cancel`, `revoke_delete_logged`, `revoked_row_gone`, `live_session_listed`, `end_confirm_focus_on_cancel`, `end_delete_logged` (`DELETE /v1/sessions/<id>`), `ended_row_gone`, `session_released`, `left_on_a_frame_page` (the library, no dialog, the lifecycle idle) |
| `account-failures` | `case` (`wrong_password`, `save_rolled_back`), `timeout_s` (20) | Offline only (skipped in a lab). `wrong_password`: types a made-up current password and a new one into Account > Password and submits (the fake answers `401 invalid_credentials`). `save_rolled_back`: the fake's `{"account": "preferences_fail"}`, then Input > Flip scroll direction; then the refusal is cleared and Retry pressed; the account scenario is cleared after. A screenshot of each state; back to the library; act latencies as `account` | `fields_redacted` (no text, `{redacted, length}` only, no typed word anywhere in `state`), `wrong_password_said` ("Current password is incorrect."), `fields_emptied`, `password_refused_logged` (401), `not_signed_out`; `status_line_shown` ("Could not save your input settings. …"), `choice_kept` (the attempted value stays shown), `retry_and_details_offered`, `no_raw_code_on_the_line`, `retry_saved` ("Saved. …", the value kept), `patch_refused_logged` (500) |
| `audio` | `timeout_s` (30) | Offline only (skipped in a lab; it drives the app's fake audio through the pilot's `fake_audio`, never a real TCC prompt). U12: Account > Audio lists the fake's outputs and Fake Headphones is picked from Output and kept; then a session of the first app with the HUD's bar summoned: the microphone starts off, the first press asks the fake prompt (macOS's permission not determined, the prompt grants) and turns it on, the next turns it off without asking; back on the library, Output back to System default. A screenshot of each state | `outputs_listed`, `output_chosen_in_account`, `launch_asked_for_a_microphone` (`mic: true` in the fake's `POST /v1/sessions`), `mic_off_at_start`, `output_sent_to_the_session` (`state.audio.effective`), `mic_on_after_the_prompt`, `prompted_once`, `mic_off_again_without_asking`, `output_back_to_system_default` |
| `audio-failures` | `case` (`denied`, `device_removed`), `timeout_s` (30) | Offline only. `denied`: the fake's permission denied; in a session the HUD says why, the microphone button and Controller & input's Open System Settings each open the pane (the fake counts it), Stream > Microphone names it, and no prompt is shown. `device_removed`: Fake Headphones picked in Account > Audio, then removed (`fake_audio {remove}`): the toast over the frame, the system default playing, the choice kept; restored: used again. Screenshots of each state | `denied_reason_shown`, `menu_names_the_reason`, `button_opens_system_settings`, `settings_offered_in_input`, `input_button_opens_system_settings`, `nothing_sent_to_core`; `output_chosen`, `toast_shown`, `falls_back_to_system_default`, `choice_kept`, `used_again_when_back` |
| `macos` | `app` (`first`), `timeout_s` (30) | The window around the app (U11). The app's start is a relaunch whose last run kept the seeded frame: checks the window opened at it. Reads the menu table (`state.menus`) on the frame; turns Account > Stream quality's Launch in full screen on; plays and waits for the window to enter full screen (`window_fullscreen`); reads the menus in the session; ends it and waits for the window to leave full screen at the frame it had before Play, and for the preferences to keep that frame; turns the setting off again. A screenshot of each state; `observed.timings_ms`: `play_to_fullscreen` (Play to the first frame drawn at full screen size), `play_to_fullscreen_shown` (to the window shown again on its Space: AppKit hides it during the move), `end_to_windowed`, `end_to_windowed_shown` | `frame_restored_at_launch`, `menus_follow_the_frame`, `menu_bar_is_the_specs`, `launch_fullscreen_turned_on` (the switch and View's checked item), `fullscreen_entered_on_play`, `menus_follow_the_session`, `fullscreen_while_playing`, `fullscreen_left_on_end`, `windowed_frame_restored`, `frame_kept_for_the_next_launch`, `launch_fullscreen_turned_off` |
| `minimize` | `app` (`first`), `timeout_s` (30) | The window minimised and restored (OF2-M: the dev bundle aborted on a system event with the window minimised). On Home, then in a session of `app`: the pilot's `activate` (the window key first), `minimize` (Window > Minimize), wait for AppKit to take the key status away or hide the window (its events or `state`), three `system_event`s (each a `NSEventTypeSystemDefined` event through `-[NSApplication sendEvent:]`), `state` must still answer; `deminiaturize` (the Dock tile's click; always, whatever failed while minimised), the window key and visible within 5 s. In the session the stream must still be playing while minimised and presenting again (`present_fps` > 0) within 5 s of the restore; ends the session, on the library. A screenshot after each restore | `home_minimised`, `home_alive_while_minimised`, `home_restored`, `home_after_restore`, `session_playing`, `session_minimised`, `session_alive_while_minimised`, `session_kept_while_minimised`, `session_restored`, `stream_resumed` |
| `couch` | `search` (`rally`), `timeout_s` (20) | Couch mode (`worker_couch.rs`), driven by a synthetic pad once it is on. Starts from Couch mode off, Home, the window windowed. Enters through View > Couch Mode's call (the pilot's `couch` act, the ⌃⌘C chord's): `state.couch`, the TV form and full screen; View's item checked. Then the pad only (the pilot's `input` `gamepad`, which outside a session the UI's poll reads as a real pad): RB to the Library (six columns), Down into the grid and A to a game page, Down to Play and X to play, Start held to summon the HUD and the d-pad to End session and A, Y to Search with the on-screen keyboard and `search` typed on it key by key (the palette's query must read it), Y for Done and B to close. Leaves the same way it entered: the desktop form and the window's frame as before. A screenshot of each state; `observed.timings_ms`: `enter_to_fullscreen`, `rb_to_library`, `a_to_game`, `x_to_playing` (to `loader.revealed`), `end_session_to_frame`, `leave_to_windowed` (each from the pad press or the act to the paint that answered it) | `couch_entered`, `view_menu_checks_couch_mode`, `rb_to_library`, `library_has_six_columns`, `a_opens_the_game`, `x_plays`, `stopped_by_the_pad`, `search_typed_on_the_keyboard`, `y_is_done`, `couch_left_layout_restored` |
| `bench` | `app` (`first`; launched only when nothing plays), `warmup_s` (2), `presses` (5), `press_every_ms` (700), `keycode` (11, B), `hold_s` (5), `min_decoded` (30), `step_timeout_s` (60) | Bench mode (the pilot's `bench`): arms the meter, plays (or keeps the session playing), captures the input (`session.video`) so a key reaches the game, waits `warmup_s`, sends `presses` keys `press_every_ms` apart, holds `hold_s`, screenshot, reads the report into `bench.json` (`source`: `fake-engine` offline, `lab` otherwise; the report and every one-second window) and `observed.bench`; releases the capture it took and disarms. Offline the fake engine paints the bench app's marker; in a lab `app` must be `quasar-benchapp` | `bench_armed`, `marker_decoded`, `g2g_measured`, `i2p_measured`, `every_press_answered` |
| `telemetry` | `min_posts` (2), `cadence_s` (5), `tolerance_s` (0.5) | Offline only (skipped in a lab). What fake-quasar recorded of the app's telemetry over the whole run (`GET /__fake/telemetry`, each post checked against the pinned contract) into `telemetry.json`. Put it after `stop`, so the stop's last flush is in | `stats_posted`, `display_refresh_hz_from_the_first_post`, `stats_every_5s` (every gap between one session's posts, its stop's flush aside, within `cadence_s` ± `tolerance_s`, at least one), `samples_every_second`, `client_health_every_sample`, `trace_events_posted` (`webrtc.state_changed` among them), `telemetry_contract_shaped` (no violation) |
| `act-latency` | `budget_refreshes` (2.4), `min_acts` (30), `high_load_per_cpu` (0.75; 0.5–100) | Judges the run's cheap acts so far (the palette, a HUD tab, the microphone, a page of the frame), act to its first painted frame; left out: acts answered while the window was hidden, with no change, or sent while an earlier act of the same target was unanswered. Every act's p95 and the host load average observed during the measured acts window are reported beside it. Put it last | `cheap_act_latency_p95_in_budget` (at least `min_acts` judged, none unanswered, p95 within `budget_refreshes` display refreshes: 40 ms at 60 Hz; if only p95 misses while p95 <= 1.5× budget (60 ms at 60 Hz) and peak host 1-min load per logical CPU during the measured acts window >= `high_load_per_cpu`, reported as a `skipped` warning with the load recorded) |
| `catalogue-perf` | `apps` (500; the supervisor starts fake-quasar's catalogue mode with that many), `seed` (1), `stride` (6, the expected row width, for the criterion only), `step_ms` (100), `search` (`lantern`), `timeout_s` (60), `scroll` (true), `walk` (true; false ends after the scrolls) | Offline only (skipped in a lab). A baseline for smoothness work on a large library: from Home opens the library (act to painted rows, to art settled, the first visit's art paints by `hit`/`miss` after the painted library); with `scroll`, real scrolls through the pilot's `scroll_trace` (`SCROLL_VARIANTS`: an unjudged wheel lead-in down, then trackpad flings at 120 and 60 events a second, a slow trackpad drag, a wheel's notches, each down then up, and an unjudged wheel lead-out back to the top; each report under `scroll`), the trackpad ones judged by `trackpad_scroll_smooth`; walks the whole grid with the pilot's pad, d-pad down a row a press every `step_ms`, and reads the pilot's `frames` log over the walk (each press to its first painted frame, which need not show the press while the page is drawing frame after frame, and `press_to_motion_ms`, each press to the paint of the first frame that drew its focus move (the pilot's `pad_moved_ms`), with `presses_with_motion` and `presses_without_motion`; rendered and painted frame intervals `p50`/`p95`/`p99`/`max`, `fps`, intervals over 1.5 and 3 refresh periods; frames are drawn on demand, so an interval includes idle time between presses; `painted_drawing` leaves those idle waits out: an interval over 1.5 refreshes is counted in `idle_gaps` only when no frame was rendered inside it before its last refresh, the main thread was provably free through it (the pilot's main-thread turns, `frames`' `turns_ms`, no more than 25 ms apart), it is no longer than a press interval and two refreshes, and fewer than two a press were idle before it; any other is kept, so its `hitches_over_3_periods` and `over_2_periods` are drops and stalls while drawing; `raw_max` is the longest painted interval; council round 2); the art painted on the way (ms since the walk's first press); types `search` into the palette a letter at a time (each letter's act to its painted results); samples the app's RSS (`ps`) at each stage and measures the run's art cache. Everything in `catalogue_perf.json` and `observed.perf`; cold start to Home and to the library are in `timings.json` | `library_opened`, `trackpad_scroll_smooth` (every trackpad scroll: the page moves on at least 0.8 of the refreshes, judder at most 0.8, no frame over 2 refreshes (`over_2x`, idle waits left out, at most 1 of those a scroll; council round 3, it was 2 % of the frames), the momentum carried within 2 %; owner review 2026-11-26), `wheel_scroll_smooth` (`wheel_down` and `wheel_up`: coverage at least 0.9, judder at most 0.6, at most 1 frame over 2 refreshes, `event_to_drawn_ms` p95 at most 33 ms; council rounds 2 and 3). When either misses by one trackpad frame over 2 refreshes and nothing else, the scrolls run once more and that run must be clean (a shared display can put a frame over 2 refreshes in one run; two across the runs fail); any other miss fails at once. What the first missed, and whether it earned the rerun (`allowed`), is in the notes and in `catalogue_perf.json` `scroll_retry`, `walked_the_whole_grid`, `frames_recorded`, `palette_answered`, `memory_sampled` (the other numbers are not judged) |
| `stop` | `timeout_s` (20), `verdict` (true), `back_to` (`library`; `game` after a `launch-hold` with `codec`, which plays from the game page) | Ends the session on screen (End session), waits for that screen, asks the server whether the session is over, fetches the verdict | `back_to_library` (or `back_to_game`), `session_released`, `verdict_recorded` |
| `idle` | `where` (`home`, `library`, `minimized`, `background`), `hold_s` (60), `settle_s` (10), `quiet` (true), `sample_s` (0), `timeout_s` (30) | PF-1. From the window in front, goes to Home (or the library), then leaves it: minimised (`minimize`), or with another app in front (`open -a Finder`, Launch Services, so no Automation prompt), or as it is; lets it settle `settle_s` (its samples are `<id>:settle`), turns the pilot quiet (`quiet`: no 16 ms turns, no paint-stamp link) and sends the app nothing for `hold_s`, reading the events it sends meanwhile; then brings it back. With `sample_s`, a `sample` of the app's stacks over the hold's first seconds (`sample.txt`). `observed.resources`: the phase's summary, the in-app split across the hold (each thread group's CPU, the busiest threads, timer wakeups, energy) and `events_while_idle` | `on_the_page`, `placed` (the window minimised, or no longer key), `measured` (at least half the hold's one-second samples) |
| `launch-cycles` | `app` (`first`), `cycles` (20), `hold_s` (20), `settle_s` (3), `warmup_cycles` (2), `step_timeout_s` (60) | PF-1. `cycles` times: Play, wait for `playing`, hold, End session back to the library, settle; then the footprint (outside) and the thread count (in-app). `observed.resources`: each cycle's numbers, `footprint_growth_mb` (past `warmup_cycles`, end to end: the median of the last three cycles less the first three), `footprint_growth_mb_per_cycle` (the median pairwise slope; `_least_squares` with its r², `_all` over every cycle) and `thread_growth_per_cycle` | `every_cycle_played` |
| `stream-hold` | `app` (`first`), `hold_s` (600), `hud_every_s` (120), `warmup_s` (10), `sample_s` (3), `step_timeout_s` (60) | PF-1. One session held `hold_s`, the HUD's bar summoned and put away (two Escapes) every `hud_every_s`. `observed.resources`: the hold's summary, the in-app split across it (main thread, media, audio, runtime, display link, unnamed GCD workers; the busiest threads), and with `sample_s` a `sample` of the app at the end (`sample.txt`). Offline the engine is the fake one: no decode, no GStreamer | `playing`, `held_playing`, `back_to_library` |
| `resource-budget` | `max_growth_mb` (24), `idle_cpu_pct` (1), `idle_wakeups_per_s`, `minimized_cpu_pct` (0.5), `minimized_wakeups_per_s`, `background_cpu_pct`, `background_wakeups_per_s`, `leaks` (false) | PF-1. The run's resource record so far against the budgets: the launch cycles' total footprint growth past the warm-up, and each `idle` place's worst phase CPU and wakeups (each phase's p95 over its one-second samples, nothing left out, the max reported beside it; a budget with no value and no default is reported, not judged; nothing measured, nothing judged). With `leaks`, `/usr/bin/leaks` on the app (it suspends the app while it scans): `observed.leaks` and `leaks.txt`, not judged. Put it last. `observed.soak`: every resource scenario's record | `footprint_growth`, `idle_<place>_cpu`, `idle_<place>_wakeups` |

Shipped: `smoke-offline` (sign-in, continue-playing (a session left running at cold start), home, library, artwork, library-browse, game-page,
launch-options, account, audio, macos, minimize (the window minimised and restored on Home and in a session), couch, a 10 s hold
of the first app, hud, bench (five presses), stop, then telemetry over the whole run and act-latency (the cheap acts' p95 within 2.4 refreshes, 40 ms at 60 Hz)), `bench` (lab: sign-in, library,
`quasar-benchapp` with 30 presses a second apart and a 60 s hold, stop with the verdict; prepared,
not run), `hud` (lab: sign-in, library, a hold of `default`, the `hud`
scenario, stop with the verdict; prepared, not run),
`soak-offline` (PF-1, about 40 min, run by hand: sign-in, 5 min idle on Home, a 500-title browse
(`catalogue-perf` without the scrolls: the grid walk, palette searches, the art), 20 launch, 20 s
hold, end cycles, a 12 min stream hold with the HUD opened and closed every 2 min, 3 min minimised,
3 min with Finder in front, 2 min idle on Home again, then `resource-budget`) and
`soak-offline-short` (about 6 min, in the gate with `PHOTON_SOAK=1`: the same shape, shorter, without the browse),
`catalogue-perf-500` and `catalogue-perf-2000` (sign-in, then `catalogue-perf` against a generated library of 500 or 2000 titles; a debug build of the runner draws the fake's art slowly, so warm fake-quasar's art cache with its release build first, as `fake-quasar/README.md` says), `failures-offline` (the Account page's wrong password and rolled-back save; the microphone denied and the chosen output removed (U12); every fake refusal and failure: classification and the problem on screen, as
the frame's banner, a refused launch's toast or the failure card; then the `lifecycle` cases: takeover,
host lost, rejoin within the grace and past it; then the `loader` cases: capacity, stall, failure
card, cancel), `loader` (lab: two Play-to-stream launches of `default`, each step's
time and their order recorded; prepared, not run), `smoke` (lab: sign-in, library, 60 s hold of `default`, stop with the
verdict), `launch-matrix` (lab: sign-in, library, every eligible codec × frame rate × resolution of
`default` from its launch options, 10 s each, a stop between; prepared, not yet run: there is no
lab), `hevc-check` (lab: `default` launched with HEVC picked, held 120 s with a screenshot and a stats
sample every 2 s, the first 64 MB of the host's H.265 stream captured (`capture_stream_mb`),
stopped with the verdict; then the same on AV1 as the control). It is for the HEVC colour-patch
report (#370). `pyrowave-offline` (OF2-P, `docs/spec/photon-pyrowave-webtransport.md`): sign-in,
library, then `first` launched with Ultra-low latency (PyroWave) picked against fake-quasar's
`pyrowave` scenario, which starts a real WebTransport agent on loopback. The shell's `fake-engine`
build attaches core's real engine for it, which connects, decodes the golden fixtures on Metal and
presents them. The run checks frames, `codec_as_picked` (`pyrowave`, from what the engine decodes),
`hud_stats_pyrowave` and the HUD, then stops; launches PyroWave again (end and relaunch); then
launches it against `pyrowave_pin_mismatch`, whose launch pins a certificate hash the agent does not
have, and checks the fallback (`expect_fallback`: WebRTC on the fake engine, the note over the
picture, gone by itself), then stops. `pyrowave-check` (lab, for the owner's production host on the LAN):
`default` launched with PyroWave picked, held 120 s with a screenshot every 2 s, the first 64 MB of
the received stream captured as `pyrowave-*.pwv1` (`capture_stream_mb`; the configuration's
header, then each frame's received blocks), stopped with the verdict. The capture feeds the
decoder bench and a replay test. Run it twice, the patched plugin and then the stock one; each run rebuilds the app
with that plugin staged (`scripts/build/build-gstreamer-patched-macos.sh` once first, or the
"patched" run quietly stages the stock plugin):

```
QUASAR_MEDIA_DEBUG=1 GST_DEBUG=vtdec:5 ./target/debug/photon-e2e run hevc-check --lab
PHOTON_PATCHED_APPLEMEDIA=0 PHOTON_ALLOW_STOCK_HEVC=1 QUASAR_MEDIA_DEBUG=1 GST_DEBUG=vtdec:5 \
  ./target/debug/photon-e2e run hevc-check --lab
scripts/dev/hevc-stream-check.sh build/photon-e2e/hevc-check-<UTC time>/stream-capture/h265-*.h265
```

What a run leaves, in its bundle (`build/photon-e2e/hevc-check-<UTC time>/`, or `--out`):
about 120 screenshots, about 60 per hold, in `03-launch-hold/screenshots/` and
`05-launch-hold/screenshots/` (`hold-002s.png` … `hold-118s.png`, then `hold-end.png`); the
2-second stats samples in each scenario's `stats.json`; the app's log, vtdec's `BadDataErr`,
`ReferenceMissingErr` and `Calculated DPB size` lines included, in `app.log`; and the captured
stream in `stream-capture/` (one file per H.265 session; an AV1 session writes none).
`hevc-stream-check.sh` reads that file and reports the slices per picture,
`sps_max_num_reorder_pics`, the IRAP spacing, recovery-point SEIs and I slices outside IRAPs,
which together show whether the host uses multi-slice pictures and intra refresh.

Expected errors:
- **The stock run's AV1 entry (`05-launch-hold`) is an `error`, by design.** A stock plugin
  crashes on WebRTC AV1, so the app does not offer AV1 and the panel has no enabled AV1 row.
  This is not a finding. `PHOTON_ALLOW_STOCK_HEVC` takes effect because the e2e build uses the
  `dev-app` profile, which keeps debug assertions.
- **A `launch-hold` that errors after Play** (no enabled row of the asked codec is checked
  before Play; a loader step, a frame wait or the hold failing comes after) leaves its session
  playing. The next `stop` ends it. If the plan has no `stop` left, the end-of-run cleanup
  (*Always stop*) ends it. The server's reaper is the backstop when neither can.)

A scenario is `pass` when no criterion failed and at least one passed; `fail` when one failed;
`error` with a reason when it could not be judged (the app went away, a pilot request was refused,
a plan entry was invalid); `skipped` with a reason.

## Always stop

The supervisor owns the app, the fake and the worker; the worker (this binary with `--worker`)
drives the app and records every session id it sees in a file in the run's private directory as
soon as it sees it. Whatever the worker does (finishes, fails an assertion, panics, is killed,
outruns the plan's budget), on `SIGINT`, `SIGTERM` or `SIGHUP` to the runner, and if the supervisor
itself panics (the cleanup is a guard that runs on the unwind), the supervisor then:

1. signs in again when the run holds an e-mail and password (the token minted at the start may
   have expired; any request refused with 401 also signs in again and is retried once);
2. reads the recorded sessions, adds the one the app's pilot says it has (a session the worker
   never recorded), and asks the server about each: one already over is `already_ended`;
3. ends a live one through the app's pilot (`act end_session` on the session screen, as a
   person would): `pilot`;
4. if the app cannot (it died, its pilot is gone, that session is not on screen) or the server
   still says live: `DELETE /v1/sessions/{id}` with the run's credentials: `api`;
   `unconfirmed` if the server still says live after that;
5. quits the app: the pilot's `quit` (as Cmd-Q), else `SIGTERM`, else `SIGKILL`.

Which path each session took is in `manifest.json` `cleanup` (and, offline, the DELETEs the fake
saw). The app and the worker run in their own process groups, so a Ctrl-C reaches only the
supervisor. A `SIGKILL` to the supervisor itself leaves the app running: nothing can run then, and
the server's reaper is the backstop. `tests/always_stop.rs` kills a worker mid-hold and sees the
fake take the DELETE, and checks the pilot path, the fallback and the already-ended case.

## The bundle

Format 1, as quasar's `bundle.mjs` validates it (`photon-e2e validate` is the same check in Rust,
so the gate needs no quasar checkout). Sample source: `app` (quasar-bench's source for a native
client).

```
<bundle>/
  manifest.json      format 1, the plan as run, runner commit, halves {client: true, host: false},
                     not_recorded, redacted, cleanup (worker end, each session's path, app quit)
  client.json        kind native, macOS, CPU, GPU
  builds.json        photon (commit, dirty, profile, features, bundle id), core (version, contract),
                     protocol (pin), macos, gpu, gstreamer (version, applemedia_patched, used),
                     control_plane (fake-quasar offline; null with the reason in a lab), web (null)
  network.json       loopback (offline) or lab; shaping null
  timings.json       the council timings (below)
  resources.json     PF-1: the app's resources, sampled from outside once a second all run long
                     (footprint, resident, CPU %, wakeups/s, threads, energy), each sample with its
                     phase; readings at each scenario's edges; each phase's summary; what the
                     sampling cost (`shells/photon/README.md`, "Resources")
  app.log            the app's stdout and stderr, scrubbed
  NN-<scenario>/
    scenario.json    id, params, status, reason, sessions, clock_offset_ms (null), criteria
    result.json      status, reasons, criteria, what was observed (with `resource_summary`, the
                     resource sampler's summary of the scenario), screenshots
    events.jsonl     the pilot's event stream for this scenario, verbatim (app t_ms)
    timeline.jsonl   the same events on the wall clock: ts_unix_ms, clock "client", ev
    stats.json       state stats samples (every 2 s during a hold)
    metrics.jsonl    the numeric stats as `app` samples
    screenshots/*.png  window captures, video layer included
    verdict.json     GET /v1/sessions/{id}/verdict, when the server has one (fake: canned)
    bench.json       the bench scenario's report and one-second windows (pilot `bench`)
    telemetry.json   the telemetry scenario's record of every post (fake-quasar, offline)
```

The first scenario's `events.jsonl` starts with the pilot's replay (`app_started`,
`window_shown`, …). Before the check, every text file goes through the scrub: the run's known
secrets, then quasar's patterns (IPv4 outside RFC 5737, IPv6, JWTs, bearer tokens, credential
assignments, credential-named JSON keys); a bundle that still fails the scan is an error.

## Timings (`timings.json`)

All on the app's clock (`t_ms`, ms since its `main`); acts at their own time (`source_t_ms`).
Not measured is `null`, never 0.

| Field | Means |
|---|---|
| `cold_start.window_shown_ms` | `app_started` to the first painted frame |
| `cold_start.first_screen`, `first_screen_ms` | the first screen painted, and when |
| `cold_start.landing`, `landing_visible_ms` | the page a sign-in lands on (`home` since U3; `library` before it) and `app_started` to its first painted frame with content: Home with every section answered (`home_visible`), or a library with rows. Comparable across builds; with `landing_includes_runner_typing: true` (`sign_in_via: form`) it includes the runner's typing, and `sign_in_submit_to_landing_ms` is the part after Sign in (what `sign_in_submit_to_library_ms` measured while the library was the landing page) |
| `cold_start.home_visible_ms` | `app_started` to the first painted Home with every section answered |
| `cold_start.library_visible_ms` | `app_started` to the first painted library with rows (the council's "cold start to library"; since U3 it includes going there from Home) |
| `acts[]` | every act: `target`, `kind`, `t_ms`, `latency_ms` (to the first painted frame whose screen differs: the pilot's `screen_changed_after_act`), `screen_changed` (false: `act_no_change` after 2 s; null: unknown), `stage_art` (a launch whose first frame was the loader over its game's art: `image`, `skeleton` or `placeholder`) |
| `act_latency` | `n`, `no_change`, `p50_ms`, `p95_ms`, `max_ms` of those latencies ("every click answers within one frame"), over the acts answered while the window was visible; `window_hidden` counts the others (each act has `window_hidden`: the window was covered, minimized or asleep before its paint, so it waited for the window, not the app) |
| `palette_toggle` | the ⌘K palette's open and close acts (`palette.toggle`): `n`, `latencies_ms`, `max_ms` |
| `launches[]` | per Play: `play_t_ms`, `session_id`, `app_id`, `steps_ms` (`signaling_open`, `pc_connected`, `first_frame`, `input_open`: ms after Play; `inferred` lists steps stamped with a later one), `step_flags` (the pilot's own `inferred` and `proxy` per step), `play_to_first_frame_ms`, `signals_ms` (when the player's published state first said each step was done: the pilot's `signal.*`, ms after Play), `signal_to_paint_ms` (per step, that signal to the paint that lit it), and the `problem` (kind, refusal, ms after Play) when it failed |
| `loader_signal_to_paint` | over every launch's steps: `n`, `p50_ms`, `p95_ms`, `max_ms` of `signal_to_paint_ms`, and the spec's `budget_ms` (100). Distinct per step only when the signals are (`fake_launch: paced_steps` offline) |
| `art_first_paint[]` | per tile, its art's first paint after the library was visible, and `cache` (hit or miss) |
| `art_visits[]` | per painted library screen (each `screen` event of kind `library` begins a visit), the art painted during it: `paints`, `hits`, `misses`, `p50_after_library_ms` and `max_after_library_ms` (from that screen's paint). A visit that painted no art is left out |
| `bench[]` | per `bench` scenario: `source` (`fake-engine` or `lab`), `frames`, `decoded`, `glass_to_glass_ms` and `input_to_photon_ms` (`{n, p50_ms, p95_ms, max_ms}`, `null` when not measured), `i2p_sent`, `i2p_missed`, `missing_indices`, `offset_ms`, `offset_unknown` (no clock offset: the glass-to-glass is a raw clock difference), `windows`. A run with no bench measurement lists `glass_to_glass_ms` / `input_to_photon_ms` in `manifest.json` `not_recorded` |
| `retries[]` | the scenarios run a second time: `scenario`, `retried: true`, `reason` (below) |

**Retries.** Another app taking the foreground (the window hidden, or no longer key) spoils what a
scenario measures: its paints wait for the window manager. A scenario that fails with that seen
during it (or that began that way) is run once more: the runner sends the pilot's `activate`
(automation builds only), polls `state` up to 5 s until the app reports its window key (and not
hidden), and reruns it, appending to the same event files. If the window never becomes key within
the timeout, the retry is skipped. The scenario is marked as an environment `error` (`window not
key`) only when `lsappinfo` shows another app frontmost; otherwise it is recorded as a `fail`. Otherwise the second attempt's verdict is the scenario's; a
second failure is a real one. The retry and its reason are in the scenario's `result.json`
(`retried`, and a note in `reasons` with the first attempt's outcome) and in `timings.json`
`retries`. Acts answered while the window was hidden stay out of `act_latency` in both attempts. A
pass is never rerun.

What the timings cannot say, from the pilot's own gaps: a paint stamp is the next display refresh
after the frame was handed to Metal, not the light; a `signal.*` is the worker's publish, not the engine's event (core drains the engine on its 500 ms
heartbeat);
`input_open` is the first input round trip (a proxy).

## What it does not do yet

- Bench mode's "present" is the decoded frame's hand-off to the present pacer, not scan-out; the
  `bench` lab plan against `quasar-benchapp` (and the web client on the same host) is prepared,
  not run.
- No host half: `e2e-collect` (quasar) adds it from the stack; `clock_offset_ms` is `null`.
- No posting to quasar-bench (`e2e-post`).
- The `launch-matrix`, `loader`, `reconnect`, `quick-switch`, `takeover`, `input`,
  `failures` (lab) lab plans of §8.
