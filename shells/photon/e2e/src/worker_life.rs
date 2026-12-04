//! The session lifecycle scenarios (U9, offline only).
//!
//! - `continue-playing`: the fake holds a session the account left running before the app
//!   started (the supervisor adds it, `Plan::seeds_live_session`). The app lands on Home with
//!   Continue playing on the stage and focused; one act resumes it (a fresh signaling token, no
//!   second launch) to a playing stream; End session releases it and leaves the summary, which
//!   Dismiss takes away. Timed: cold start to Continue playing, and Continue playing to the first
//!   frame.
//! - `lifecycle` `case`: `takeover` (another device takes the session: the named card, Take back
//!   resumes it here), `host_lost` (the host goes away: the card, Launch again focused, and its
//!   Back to library), `rejoin` (the socket drops, the host agent reconnects within the grace:
//!   the rejoin alert's countdown, then the stream again), `rejoin_expired` (the grace runs out:
//!   the card that says the session could not be rejoined). A screenshot per state.

use super::*;

impl Worker {
    pub(super) fn continue_playing(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 30.0));
        let step_timeout = Duration::from_secs_f64(entry.number("step_timeout_s", 30.0));
        let offered = self.wait_for(
            run,
            json!({"element": "home.hero.launch"}),
            Duration::from_secs(20),
        )?;
        // The live session's stage, once Home has settled (no skeleton in the screenshot).
        let _ = self.wait_for(
            run,
            json!({"event": "home_visible"}),
            Duration::from_secs(5),
        );
        let deadline = Instant::now() + timeout;
        let mut state = self.state(run)?;
        while state["life"]["state"] != json!("continue_playing") && Instant::now() < deadline {
            let _ = self.wait_event(run, Duration::from_millis(250), |event| {
                (event["event"] == json!("lifecycle")).then_some(())
            });
            state = self.state(run)?;
        }
        self.settled_shot(run, "00-continue-playing");
        let hero = &state["screen"]["props"]["hero"]["props"];
        let launch_label = state["elements"].as_array().and_then(|elements| {
            elements
                .iter()
                .find(|e| e["id"] == json!("home.hero.launch"))
                .and_then(|e| e["label"].as_str())
        });
        run.criterion(
            "continue_playing_offered",
            Some(
                offered
                    && state["life"]["state"] == json!("continue_playing")
                    && hero["resume"] == json!(true)
                    && launch_label.is_some_and(|label| label.starts_with("Continue playing")),
            ),
            json!({"life": state["life"]["state"], "hero": hero, "play": launch_label}),
            json!("Home's stage features the session left running, Play reads Continue playing"),
        );
        // §3.3 Resume: one press from a cold start, so focus is on it already.
        run.criterion(
            "focus_on_continue_playing",
            Some(state["focused"] == json!("home.hero.launch")),
            state["focused"].clone(),
            json!("home.hero.launch"),
        );
        let session_id = state["life"]["session_id"].as_str().map(str::to_owned);
        if let Some(id) = &session_id {
            self.note_session(run, id);
        }
        let mints_before = self.mints();
        let launches_before = self.api.as_ref().map(Self::launch_posts);
        let acts_before = run
            .seen
            .iter()
            .filter(|event| event["event"] == json!("act"))
            .count();
        let pressed = self.act(run, json!({"kind": "click", "target": "home.hero.launch"}))?;
        let pressed_t = pressed["t_ms"].as_i64();
        let playing = self.wait_playing(run, step_timeout)?;
        let first_frame_t = run
            .seen
            .iter()
            .find(|event| event["event"] == json!("loader.first_frame"))
            .and_then(|event| event["t_ms"].as_i64());
        self.settled_shot(run, "01-resumed");
        let state = self.state(run)?;
        let acts = run
            .seen
            .iter()
            .filter(|event| event["event"] == json!("act"))
            .count()
            - acts_before;
        run.criterion(
            "resumed_in_one_act",
            Some(playing && acts == 1),
            json!({"acts": acts, "playing": playing, "session_id": state["session_id"]}),
            json!("one act from cold start to a playing stream"),
        );
        run.criterion(
            "same_session_resumed",
            Some(session_id.is_some() && state["session_id"].as_str() == session_id.as_deref()),
            state["session_id"].clone(),
            json!(session_id),
        );
        let mints = self.mints().saturating_sub(mints_before);
        let launches = match (self.api.as_ref().map(Self::launch_posts), launches_before) {
            (Some(after), Some(before)) => Some(after.saturating_sub(before)),
            _ => None,
        };
        run.criterion(
            "fresh_token_no_launch",
            launches.map(|launches| mints >= 1 && launches == 0),
            json!({"mints": mints, "launches": launches}),
            json!("a signaling-token mint, no POST /v1/sessions"),
        );
        let cold_to_continue = self.continue_seen_ms;
        let continue_to_frame = match (pressed_t, first_frame_t) {
            (Some(pressed), Some(frame)) => Some(frame - pressed),
            _ => None,
        };
        run.observed.insert(
            "timings_ms".into(),
            json!({
                "cold_start_to_continue_playing": cold_to_continue,
                "continue_playing_to_first_frame": continue_to_frame,
                "cold_start_to_first_frame": first_frame_t,
            }),
        );

        // End session: released at once, the summary over the frame, Dismiss takes it away.
        self.act(run, json!({"kind": "end_session"}))?;
        let left = self.wait_for(
            run,
            json!({"element": "summary.dismiss"}),
            Duration::from_secs(10),
        )?;
        let state = self.state(run)?;
        self.settled_shot(run, "02-summary");
        let summary = state["life"]["summary"].clone();
        run.criterion(
            "summary_shown",
            Some(left && state["life"]["state"] == json!("ended") && summary.is_object()),
            summary.clone(),
            json!("the end summary: play time, frame rate and latency"),
        );
        if let (Some(api), Some(id)) = (self.api.clone(), session_id.as_deref()) {
            let server = api.session_state(id).ok().flatten();
            run.criterion(
                "session_released",
                Some(
                    server
                        .as_deref()
                        .is_none_or(|s| matches!(s, "stopping" | "stopped")),
                ),
                json!(server),
                json!("stopping or stopped"),
            );
        }
        self.act(run, json!({"kind": "click", "target": "summary.dismiss"}))?;
        let state = self.state(run)?;
        run.criterion(
            "summary_dismissed",
            Some(state["life"]["summary"].is_null()),
            state["life"]["state"].clone(),
            json!("no summary"),
        );
        Ok(())
    }

    pub(super) fn lifecycle(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let Some(api) = self.api.clone() else {
            return Err("no API token for the fake's control API".into());
        };
        let case = entry.text("case").unwrap_or("takeover").to_owned();
        let mut body = match case.as_str() {
            "takeover" => json!({"launch": "taken_over", "fail_after_ms": 2500}),
            "host_lost" => json!({"launch": "host_lost", "fail_after_ms": 2500}),
            "rejoin" => json!({
                "launch": "rejoin_in_grace", "fail_after_ms": 2500, "rejoin_after_ms": 5000
            }),
            _ => json!({
                "launch": "rejoin_grace_expired", "fail_after_ms": 2500, "rejoin_after_ms": 5000
            }),
        };
        for key in ["fail_after_ms", "rejoin_after_ms"] {
            if let Some(value) = entry.params.get(key) {
                body[key] = value.clone();
            }
        }
        run.observed.insert("fake_scenario".into(), body.clone());
        self.back_to_library(run)?;
        api.fake_scenario(&body)?;
        let outcome = self.lifecycle_case(entry, run, &case);
        let reset = api.fake_scenario(&json!({"launch": "ok"}));
        let back = self.back_to_library(run);
        outcome?;
        reset?;
        back?;
        Ok(())
    }

    fn lifecycle_case(&mut self, entry: &Entry, run: &mut Run, case: &str) -> Result<(), String> {
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 30.0));
        let (app_id, _) = self.launchable(run, entry.text("app").unwrap_or("first"))?;
        self.act(run, json!({"kind": "play", "app_id": app_id}))?;
        let played = self.wait_playing(run, Duration::from_secs(20))?;
        run.criterion("played_first", Some(played), json!(played), json!(true));
        match case {
            "takeover" => {
                let state = self.wait_life(run, "taken_over", timeout)?;
                self.settled_shot(run, "01-taken-over");
                self.card_criteria(
                    run,
                    &state,
                    "taken_over",
                    &[
                        ("loader.failure.take-back", "Take back"),
                        ("loader.failure.back", "Leave"),
                    ],
                );
                let mints_before = self.mints();
                self.act(
                    run,
                    json!({"kind": "click", "target": "loader.failure.take-back"}),
                )?;
                let back = self.wait_playing(run, Duration::from_secs(20))?;
                self.settled_shot(run, "02-taken-back");
                let state = self.state(run)?;
                run.criterion(
                    "taken_back",
                    Some(back && self.mints() > mints_before),
                    json!({"phase": state["phase"], "life": state["life"]["state"]}),
                    json!("playing again here, on a fresh token"),
                );
            }
            "host_lost" => {
                let state = self.wait_life(run, "host_lost", timeout)?;
                self.settled_shot(run, "01-host-lost");
                self.card_criteria(
                    run,
                    &state,
                    "host_lost",
                    &[
                        ("loader.failure.retry", "Launch again"),
                        ("loader.failure.back", "Back to library"),
                    ],
                );
                self.act(
                    run,
                    json!({"kind": "click", "target": "loader.failure.back"}),
                )?;
                let library =
                    self.wait_for(run, json!({"screen": "library"}), Duration::from_secs(10))?;
                run.criterion(
                    "back_to_library",
                    Some(library),
                    json!(library),
                    json!("the library"),
                );
            }
            "rejoin" => {
                let state = self.wait_life(run, "rejoining", timeout)?;
                self.settled_shot(run, "01-rejoining");
                self.rejoin_criteria(run, &state);
                let back = self.wait_life(run, "playing", timeout)?;
                self.settled_shot(run, "02-rejoined");
                run.criterion(
                    "rejoined",
                    Some(back["life"]["state"] == json!("playing")),
                    back["life"]["state"].clone(),
                    json!("playing"),
                );
            }
            _ => {
                let state = self.wait_life(run, "rejoining", timeout)?;
                self.settled_shot(run, "01-rejoining");
                self.rejoin_criteria(run, &state);
                let state = self.wait_life(run, "rejoin_expired", timeout)?;
                self.settled_shot(run, "02-rejoin-expired");
                self.card_criteria(
                    run,
                    &state,
                    "rejoin_expired",
                    &[
                        ("loader.failure.retry", "Launch again"),
                        ("loader.failure.back", "Back to game"),
                    ],
                );
            }
        }
        Ok(())
    }

    /// The state once the lifecycle's named state is `want`, or the last one at `within`.
    fn wait_life(&mut self, run: &mut Run, want: &str, within: Duration) -> Result<Value, String> {
        let deadline = Instant::now() + within;
        loop {
            let state = self.state(run)?;
            if state["life"]["state"] == json!(want) || Instant::now() >= deadline {
                return Ok(state);
            }
            let _ = self.wait_event(run, Duration::from_millis(250), |event| {
                (event["event"] == json!("lifecycle")).then_some(())
            });
        }
    }

    /// The named card: its state, its focus on the primary, and its actions in order.
    fn card_criteria(
        &mut self,
        run: &mut Run,
        state: &Value,
        want: &str,
        actions: &[(&str, &str)],
    ) {
        run.criterion(
            &format!("{want}_shown"),
            Some(state["life"]["state"] == json!(want)),
            json!({"life": state["life"]["state"], "card": state["loader"]["failure"]}),
            json!(want),
        );
        run.criterion(
            "focus_on_primary",
            Some(state["life"]["focus"] == json!(actions[0].0)),
            state["life"]["focus"].clone(),
            json!(actions[0].0),
        );
        let listed: Vec<(String, String)> = state["elements"]
            .as_array()
            .map(|elements| {
                elements
                    .iter()
                    .filter(|e| {
                        e["id"]
                            .as_str()
                            .is_some_and(|id| actions.iter().any(|(want, _)| *want == id))
                    })
                    .map(|e| {
                        (
                            e["id"].as_str().unwrap_or_default().to_owned(),
                            e["label"].as_str().unwrap_or_default().to_owned(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let expected: Vec<(String, String)> = actions
            .iter()
            .map(|(id, label)| ((*id).to_owned(), (*label).to_owned()))
            .collect();
        run.criterion(
            "card_actions",
            Some(listed == expected),
            json!(listed),
            json!(expected),
        );
    }

    /// The rejoin: named, focus on the picture, and its time left counting down from the grace.
    fn rejoin_criteria(&mut self, run: &mut Run, state: &Value) {
        let left = state["life"]["rejoin_left_ms"].as_u64();
        run.criterion(
            "rejoining_shown",
            Some(
                state["life"]["state"] == json!("rejoining")
                    && state["life"]["focus"] == json!("session.video")
                    && left.is_some_and(|ms| ms > 0 && ms <= 120_000),
            ),
            json!({"life": state["life"]}),
            json!("rejoining, focus on the picture, time left within the 120 s grace"),
        );
    }

    /// Signaling-token mints the fake has logged.
    fn mints(&self) -> usize {
        self.api
            .as_ref()
            .and_then(|api| api.fake_requests().ok())
            .unwrap_or_default()
            .iter()
            .filter(|request| {
                request["method"] == json!("POST")
                    && request["path"]
                        .as_str()
                        .is_some_and(|path| path.ends_with("/signaling-token"))
            })
            .count()
    }
}
