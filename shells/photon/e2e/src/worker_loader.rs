//! The `loader` scenario (U7, offline only): the launch loader against fake-quasar's loader
//! scenarios. Each case sets the fake's scenario, plays, and checks what the loader shows:
//!
//! - `stall`: the socket opens and no peer connects (`stall_after_signaling`): the transport
//!   stall after 12 s, with Cancel and Keep waiting; Cancel goes back to the library, where Play
//!   was pressed (#106), and the session is released (always-stop).
//! - `capacity`: one `503 capacity_exhausted` with `Retry-After` (`capacity_exhausted_then_ok`):
//!   the wait and its countdown, then the launch plays.
//! - `failure`: a boot that never presents (`app_never_presented`): the failure card with the app
//!   log tail, its actions, and Back to game.
//! - `cancel`: a slow launch (`slow_steps`) cancelled after the first step: back to the library on
//!   the tile, the session released.

use std::collections::{BTreeMap, VecDeque};

use super::*;

/// The most a person waits, act to paint, for Play, Cancel, Back to game and Library after a
/// launch ends (spec §6: within a frame; this bar catches a wait on the server or a teardown).
const ACT_BUDGET_MS: f64 = 100.0;

impl Worker {
    pub(super) fn loader(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let Some(api) = self.api.clone() else {
            return Err("no API token for the fake's control API".into());
        };
        let case = entry.text("case").unwrap_or("stall").to_owned();
        let mut body = match case.as_str() {
            "stall" => json!({"launch": "stall_after_signaling"}),
            "capacity" => json!({"launch": "capacity_exhausted_then_ok", "retry_after_secs": 3}),
            "failure" => json!({"launch": "app_never_presented", "fail_after_ms": 2000}),
            _ => json!({"launch": "slow_steps", "step_ms": 1500}),
        };
        for key in ["fail_after_ms", "retry_after_secs", "step_ms"] {
            if let Some(value) = entry.params.get(key) {
                body[key] = value.clone();
            }
        }
        run.observed.insert("fake_scenario".into(), body.clone());
        self.back_to_library(run)?;
        api.fake_scenario(&body)?;
        let outcome = self.loader_case(entry, run, &api, &case);
        let reset = api.fake_scenario(&json!({"launch": "ok"}));
        let back = self.back_to_library(run);
        outcome?;
        reset?;
        back?;
        self.acts_painted_at_once(run);
        Ok(())
    }

    /// Play, the loader's Cancel, the failure card's Back and the strip's Library, in this case
    /// (the acts that follow a launch failure or a cancel): each paints its screen change within
    /// [`ACT_BUDGET_MS`]. The real latencies are recorded; one answered while the window was
    /// hidden is named so (GPUI draws nothing then: run it again).
    fn acts_painted_at_once(&mut self, run: &mut Run) {
        let timed = |target: &str| {
            matches!(
                target,
                "nav.library" | "loader.cancel" | "loader.failure.back"
            ) || target.ends_with(".launch")
        };
        // The last act's paint stamp follows the screen it waited for by a refresh at most.
        let _ = self.wait_event(run, Duration::from_millis(150), |_| None::<()>);
        let (pass, observed) = acts_verdict(&run.seen, run.visible_at_start, timed);
        if pass.is_none() && observed["hidden_misses"].as_u64().unwrap_or(0) > 0 {
            run.notes.push(
                "an act missed the budget while the window was hidden: it waited for the window, \
                 not the app; run it again"
                    .into(),
            );
        }
        run.criterion(
            "acts_painted_within_100ms",
            pass,
            observed,
            json!(format!(
                "Play, Cancel, Back to game and Library each paint within {ACT_BUDGET_MS} ms \
                 (acts answered while the window was hidden are left out)"
            )),
        );
    }

    fn loader_case(
        &mut self,
        entry: &Entry,
        run: &mut Run,
        api: &Api,
        case: &str,
    ) -> Result<(), String> {
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 30.0));
        let posts_before = Self::launch_posts(api);
        let (app_id, _) = self.launchable(run, entry.text("app").unwrap_or("first"))?;
        let played = self.act(run, json!({"kind": "play", "app_id": app_id}))?;
        let play_t = played["t_ms"].as_i64().unwrap_or(0);
        if self.wait_for(
            run,
            json!({"element": "loader.cancel"}),
            Duration::from_secs(10),
        )? {
            self.settled_shot(run, "00-loader");
        }
        match case {
            "stall" => {
                let stall = self.wait_event(run, timeout, |event| {
                    (event["event"] == json!("loader.stall")).then(|| event.clone())
                });
                let elapsed = stall
                    .as_ref()
                    .and_then(|event| event["t_ms"].as_i64())
                    .map(|t| t - play_t);
                run.criterion(
                    "stall_shown",
                    Some(stall.as_ref().is_some_and(|event| {
                        event["kind"] == json!("transport")
                            && elapsed.is_some_and(|ms| ms >= 12_000)
                    })),
                    json!({"event": stall, "ms_after_play": elapsed}),
                    json!("the transport stall, 12 s or more after Play"),
                );
                self.settled_shot(run, "01-stall");
                let state = self.state(run)?;
                let ids = element_ids(&state);
                run.criterion(
                    "stall_actions",
                    Some(
                        ids.contains(&"loader.cancel".to_owned())
                            && ids.contains(&"loader.keep-waiting".to_owned()),
                    ),
                    json!(ids),
                    json!(["loader.cancel", "loader.keep-waiting"]),
                );
                self.cancel_and_check(run, api, &state, &app_id)?;
            }
            "cancel" => {
                let opened = self.wait_event(run, timeout, |event| {
                    (event["event"] == json!("loader.signaling_open")).then_some(())
                });
                run.criterion(
                    "first_step_shown",
                    Some(opened.is_some()),
                    json!(opened.is_some()),
                    json!("loader.signaling_open painted"),
                );
                self.settled_shot(run, "01-first-step");
                let state = self.state(run)?;
                run.criterion(
                    "mid_load",
                    Some(
                        state["loader"]["step"]
                            .as_u64()
                            .is_some_and(|step| step < 4),
                    ),
                    state["loader"]["step"].clone(),
                    json!("a step before the handoff"),
                );
                self.cancel_and_check(run, api, &state, &app_id)?;
            }
            "capacity" => {
                let waiting = self.wait_event(run, Duration::from_secs(10), |event| {
                    (event["event"] == json!("loader.waiting")).then(|| event.clone())
                });
                let state = self.state(run)?;
                self.settled_shot(run, "01-countdown");
                let seconds = waiting
                    .as_ref()
                    .and_then(|event| event["seconds"].as_u64())
                    .or_else(|| state["loader"]["waiting"]["seconds"].as_u64());
                run.criterion(
                    "countdown_shown",
                    Some(seconds.is_some_and(|s| s > 0)),
                    json!({"event": waiting, "seconds": seconds}),
                    json!("a wait with seconds left (Retry-After honoured)"),
                );
                // Playing and handed off (`wait_playing` waits for `loader.revealed`).
                let playing = self.wait_playing(run, timeout)?;
                let revealed = playing;
                self.settled_shot(run, "02-playing");
                run.criterion(
                    "played_after_retry",
                    Some(playing && revealed),
                    json!({"playing": playing, "revealed": revealed}),
                    json!("playing, the loader handed off"),
                );
                let posts = Self::launch_posts(api).saturating_sub(posts_before);
                run.criterion(
                    "launches_retried",
                    Some(posts >= 2),
                    json!(posts),
                    json!(">= 2 launch requests"),
                );
            }
            _ => {
                let card = self.wait_event(run, timeout, |event| {
                    (event["event"] == json!("loader.failure")).then(|| event.clone())
                });
                let state = self.state(run)?;
                self.settled_shot(run, "01-card");
                run.criterion(
                    "failure_card",
                    Some(
                        state["loader"]["failure"] == json!("The game never started")
                            && state["loader"]["log_tail"] == json!(true),
                    ),
                    json!({"event": card, "loader": state["loader"]}),
                    json!({"failure": "The game never started", "log_tail": true}),
                );
                // Try again (the primary: safe to retry), Back to game, and the Details row;
                // Copy details is under the Details, so it shows once they are open.
                let ids = element_ids(&state);
                let wanted = [
                    "loader.failure.retry",
                    "loader.failure.back",
                    "loader.failure.details",
                ];
                run.criterion(
                    "card_actions",
                    Some(wanted.iter().all(|id| ids.contains(&(*id).to_owned()))),
                    json!(ids),
                    json!(wanted),
                );
                self.act(
                    run,
                    json!({"kind": "click", "target": "loader.failure.details"}),
                )?;
                self.settled_shot(run, "02-log");
                let opened = element_ids(&self.state(run)?);
                run.criterion(
                    "card_details",
                    Some(opened.contains(&"loader.failure.copy".to_owned())),
                    json!(opened),
                    json!("loader.failure.copy under the open Details"),
                );
                self.act(
                    run,
                    json!({"kind": "click", "target": "loader.failure.back"}),
                )?;
                let back = self.wait_for(run, json!({"screen": "game"}), Duration::from_secs(5))?;
                run.criterion(
                    "back_to_game",
                    Some(back),
                    json!(back),
                    json!("the game's page"),
                );
            }
        }
        Ok(())
    }

    /// Cancel from the loader: the library, where the tile's Play was pressed, comes back with that
    /// tile focused (#106), and the session the launch made is released on the fake.
    fn cancel_and_check(
        &mut self,
        run: &mut Run,
        api: &Api,
        before: &Value,
        app_id: &str,
    ) -> Result<(), String> {
        let session = before["session_id"].as_str().map(str::to_owned);
        let acted = self.act(run, json!({"kind": "click", "target": "loader.cancel"}))?;
        let cancel_t = acted["t_ms"].as_i64().unwrap_or(0);
        let back = self.wait_for(run, json!({"screen": "library"}), Duration::from_secs(5))?;
        let painted = run
            .seen
            .iter()
            .rev()
            .find(|event| {
                event["event"] == json!("screen_changed_after_act")
                    && event["target"] == json!("loader.cancel")
            })
            .and_then(|event| event["latency_ms"].as_f64());
        run.criterion(
            "cancel_to_library",
            Some(back),
            json!({"screen_changed_ms": painted, "cancel_t_ms": cancel_t}),
            json!("the library, where Play was pressed"),
        );
        self.settled_shot(run, "02-cancelled");
        // Focus lands on the tile whose Play was pressed.
        let tile = format!("library.app.{app_id}.open");
        let focused = self.focused_within(run, &tile, Duration::from_secs(1))?;
        run.criterion(
            "tile_focused",
            Some(focused.as_deref() == Some(tile.as_str())),
            json!(focused),
            json!(tile),
        );
        let Some(id) = session else {
            run.notes
                .push("no session id before the cancel: the release is not checked".into());
            return Ok(());
        };
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut last = None;
        while Instant::now() < deadline {
            last = api.session_state(&id)?;
            if last
                .as_deref()
                .is_none_or(|s| matches!(s, "stopping" | "stopped" | "failed"))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        run.criterion(
            "session_released",
            Some(
                last.as_deref()
                    .is_none_or(|s| matches!(s, "stopping" | "stopped" | "failed")),
            ),
            json!(last),
            json!("stopping or stopped (always-stop)"),
        );
        Ok(())
    }
}

/// The verdict on the timed acts among `events` (those `timed` accepts), the window visible at
/// the start or not: `Some(false)` when one answered with the window visible missed
/// [`ACT_BUDGET_MS`]; `None` (inconclusive) when the only misses were answered while the window was
/// hidden (an act is hidden when the window was hidden at it or before its paint, as
/// `timings.json` marks it), or when nothing was measured; else `Some(true)`. The observed value
/// lists every latency, hidden ones apart.
fn acts_verdict(
    events: &[Value],
    visible_at_start: bool,
    timed: impl Fn(&str) -> bool,
) -> (Option<bool>, Value) {
    let mut visible = visible_at_start;
    // Per target, the hidden mark of each act not yet answered, oldest first.
    let mut pending: BTreeMap<String, VecDeque<bool>> = BTreeMap::new();
    let mut shown = Map::new();
    let mut hidden = Map::new();
    let (mut misses, mut hidden_misses) = (0u64, 0u64);
    for event in events {
        match event["event"].as_str() {
            Some("window_visibility") => {
                visible = event["visible"] != json!(false);
                if !visible {
                    for mark in pending.values_mut().flatten() {
                        *mark = true;
                    }
                }
            }
            Some("act") => {
                let target = event["target"].as_str().unwrap_or("").to_owned();
                pending.entry(target).or_default().push_back(!visible);
            }
            Some("screen_changed_after_act" | "act_no_change") => {
                let target = event["target"].as_str().unwrap_or("");
                let was_hidden = pending
                    .get_mut(target)
                    .and_then(VecDeque::pop_front)
                    .unwrap_or(!visible);
                let Some(ms) = event["latency_ms"].as_f64().filter(|_| timed(target)) else {
                    continue;
                };
                let missed = ms > ACT_BUDGET_MS;
                let (list, count) = if was_hidden {
                    (&mut hidden, &mut hidden_misses)
                } else {
                    (&mut shown, &mut misses)
                };
                *count += u64::from(missed);
                list.insert(
                    format!("{}#{}", target, list.len()),
                    json!((ms * 10.0).round() / 10.0),
                );
            }
            _ => {}
        }
    }
    let pass = if misses > 0 {
        Some(false)
    } else if hidden_misses > 0 || shown.is_empty() {
        None
    } else {
        Some(true)
    };
    let observed = json!({
        "latency_ms": shown,
        "window_hidden_latency_ms": hidden,
        "misses": misses,
        "hidden_misses": hidden_misses,
    });
    (pass, observed)
}

fn element_ids(state: &Value) -> Vec<String> {
    state["elements"]
        .as_array()
        .map(|elements| {
            elements
                .iter()
                .filter_map(|element| element["id"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timed(target: &str) -> bool {
        matches!(target, "nav.library" | "loader.cancel") || target.ends_with(".launch")
    }

    fn act(t: u64, target: &str) -> Value {
        json!({"event": "act", "t_ms": t, "target": target, "kind": "click"})
    }

    fn painted(t: u64, target: &str, ms: f64) -> Value {
        json!({"event": "screen_changed_after_act", "t_ms": t, "target": target, "latency_ms": ms})
    }

    fn visibility(t: u64, visible: bool) -> Value {
        json!({"event": "window_visibility", "t_ms": t, "visible": visible})
    }

    #[test]
    fn acts_within_the_budget_pass_and_a_visible_miss_fails() {
        let fast = [act(0, "a.launch"), painted(10, "a.launch", 10.0)];
        assert_eq!(acts_verdict(&fast, true, timed).0, Some(true));
        let slow = [act(0, "nav.library"), painted(150, "nav.library", 150.0)];
        let (pass, observed) = acts_verdict(&slow, true, timed);
        assert_eq!(pass, Some(false));
        assert_eq!(observed["misses"], json!(1));
    }

    #[test]
    fn a_miss_while_the_window_was_hidden_is_inconclusive_and_kept_apart() {
        // Hidden before the paint of an act made while visible.
        let events = [
            act(0, "a.launch"),
            painted(10, "a.launch", 10.0),
            act(20, "loader.cancel"),
            visibility(25, false),
            painted(220, "loader.cancel", 200.0),
        ];
        let (pass, observed) = acts_verdict(&events, true, timed);
        assert_eq!(pass, None);
        assert_eq!(observed["hidden_misses"], json!(1));
        assert_eq!(observed["latency_ms"], json!({"a.launch#0": 10.0}));
        assert_eq!(
            observed["window_hidden_latency_ms"],
            json!({"loader.cancel#0": 200.0})
        );
        // Hidden since before the scenario began.
        let events = [act(0, "nav.library"), painted(120, "nav.library", 120.0)];
        assert_eq!(acts_verdict(&events, false, timed).0, None);
        // Visible again: a later miss counts.
        let events = [
            visibility(0, true),
            act(10, "nav.library"),
            painted(130, "nav.library", 120.0),
        ];
        assert_eq!(acts_verdict(&events, false, timed).0, Some(false));
    }

    #[test]
    fn nothing_measured_is_inconclusive() {
        let events = [act(0, "game.settings"), painted(5, "game.settings", 5.0)];
        assert_eq!(acts_verdict(&events, true, timed).0, None);
    }
}
