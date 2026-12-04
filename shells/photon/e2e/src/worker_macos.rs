//! The `macos` scenario (U11): the window around the app, as a person meets it on a Mac.
//!
//! The run's preferences file is seeded by the supervisor ([`SEED_WINDOW`], Launch in full screen
//! off, so the other scenarios play windowed): the app's start is a relaunch whose last run kept
//! that frame. The scenario checks the window opened at it; reads the menu table on the frame;
//! turns Account > Stream quality's "Launch in full screen" on; plays the first app and waits for
//! the window to enter full screen (`window_fullscreen`), reads the menus in the session, ends it
//! and waits for the window to leave full screen at the frame it had before Play; checks that
//! frame is what the preferences keep; and turns the setting off again. A screenshot of each
//! state. `observed.timings_ms`: `play_to_fullscreen` (the Play act to the window in full screen,
//! its first frame at that size drawn), `play_to_fullscreen_shown` (to the window shown again on
//! its full screen Space: AppKit hides it during the move), and `end_to_windowed` /
//! `end_to_windowed_shown` the same for End session back to the window.

use super::account::switch_on;
use super::*;

/// The window frame the supervisor seeds in the run's preferences: x, y, width, height in points
/// from the main display's top-left. Not the app's default (so a restore is told from a fresh
/// window), and inside any display the gate's Mac has.
pub const SEED_WINDOW: (f64, f64, f64, f64) = (160.0, 100.0, 1100.0, 690.0);

/// The run's preferences file as the supervisor writes it before the app starts.
pub fn seeded_preferences() -> String {
    let (x, y, w, h) = SEED_WINDOW;
    format!("launch_fullscreen=false\nwindow={x},{y},{w},{h}\nwindow_fullscreen=false\n")
}

const FULLSCREEN_SWITCH: &str = "account.streaming.fullscreen";

/// The window's frame in `state` as (x, y, width, height).
pub(super) fn frame_of(state: &Value) -> Option<(f64, f64, f64, f64)> {
    let frame = &state["window"]["frame"];
    Some((
        frame["x"].as_f64()?,
        frame["y"].as_f64()?,
        frame["width"].as_f64()?,
        frame["height"].as_f64()?,
    ))
}

pub(super) fn same_frame(a: Option<(f64, f64, f64, f64)>, b: Option<(f64, f64, f64, f64)>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            (a.0 - b.0).abs() <= 1.0
                && (a.1 - b.1).abs() <= 1.0
                && (a.2 - b.2).abs() <= 1.0
                && (a.3 - b.3).abs() <= 1.0
        }
        _ => false,
    }
}

/// A menu item in `state`'s `menus`: (enabled, checked).
fn menu_item(state: &Value, menu: &str, item: &str) -> Option<(bool, bool)> {
    state["menus"]
        .as_array()?
        .iter()
        .find(|m| m["menu"] == json!(menu))?["items"]
        .as_array()?
        .iter()
        .find(|i| i["name"] == json!(item))
        .map(|i| (i["enabled"] == json!(true), i["checked"] == json!(true)))
}

/// The first item of `menu` (its note, when it leads with one).
fn first_item(state: &Value, menu: &str) -> Option<(String, bool)> {
    let items = state["menus"]
        .as_array()?
        .iter()
        .find(|m| m["menu"] == json!(menu))?["items"]
        .as_array()?
        .clone();
    let first = items.first()?;
    Some((
        first["name"].as_str()?.to_owned(),
        first["enabled"] == json!(true),
    ))
}

pub(super) fn frame_json(frame: Option<(f64, f64, f64, f64)>) -> Value {
    json!(frame.map(|(x, y, w, h)| json!({"x": x, "y": y, "width": w, "height": h})))
}

/// `b - a`, when both are known.
fn since(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    Some(b? - a?)
}

/// The `t_ms` of the first `window_visibility` true that follows a false in `events`.
fn shown_after(events: &[Value]) -> Option<i64> {
    let visibility = |event: &&Value| event["event"] == json!("window_visibility");
    let hidden = events
        .iter()
        .position(|event| visibility(&event) && event["visible"] == json!(false))?;
    events[hidden..]
        .iter()
        .filter(visibility)
        .find(|event| event["visible"] == json!(true))
        .and_then(|event| event["t_ms"].as_i64())
}

impl Worker {
    /// When the window showed again after a full screen change hid it: the first
    /// `window_visibility` true after a false, among the events since `from` (the act's index in
    /// `run.seen`, read independently of the `window_fullscreen` wait, so a visibility event
    /// that came first is not skipped), within 3 s; `None` if it was never hidden and shown.
    fn shown_again(&mut self, run: &mut Run, from: usize) -> Option<i64> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(shown) = shown_after(&run.seen[from.min(run.seen.len())..]) {
                return Some(shown);
            }
            if Instant::now() >= deadline {
                return None;
            }
            let _ = self.wait_event(run, Duration::from_millis(100), |_| None::<()>);
        }
    }

    pub(super) fn macos(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 30.0));
        self.wait_frame(run, timeout)?;

        // 1. The relaunch: the window opened at the frame the last run kept.
        let state = self.state(run)?;
        let opened = frame_of(&state);
        let (x, y, w, h) = SEED_WINDOW;
        run.criterion(
            "frame_restored_at_launch",
            Some(
                same_frame(opened, Some((x, y, w, h)))
                    && state["window"]["fullscreen"] == json!(false),
            ),
            json!({"frame": frame_json(opened), "fullscreen": state["window"]["fullscreen"]}),
            json!({"frame": frame_json(Some(SEED_WINDOW)), "fullscreen": false}),
        );

        // 2. The menus on the frame: Go and Settings… live, Stream greyed with its reason.
        self.go_to_library(run, timeout)?;
        let state = self.state(run)?;
        let go_home = menu_item(&state, "Go", "Home");
        let settings = menu_item(&state, "Photon", "Settings…");
        let stream_note = first_item(&state, "Stream");
        let session_menu = menu_item(&state, "Stream", "Show Session Menu");
        run.criterion(
            "menus_follow_the_frame",
            Some(
                go_home.is_some_and(|(on, _)| on)
                    && settings.is_some_and(|(on, _)| on)
                    && stream_note
                        .as_ref()
                        .is_some_and(|(name, on)| name.starts_with("No session") && !on)
                    && session_menu.is_some_and(|(on, _)| !on),
            ),
            json!({"go_home": go_home, "settings": settings, "stream_first": stream_note, "show_session_menu": session_menu}),
            json!("Go and Settings… enabled; Stream leads with its reason, its items disabled"),
        );
        let names: Vec<Value> = state["menus"]
            .as_array()
            .map(|menus| menus.iter().map(|m| m["menu"].clone()).collect())
            .unwrap_or_default();
        run.criterion(
            "menu_bar_is_the_specs",
            Some(
                names
                    == [
                        "Photon", "File", "Edit", "View", "Go", "Stream", "Window", "Help",
                    ],
            ),
            json!(names),
            json!(["Photon", "File", "Edit", "View", "Go", "Stream", "Window", "Help"]),
        );

        // 3. Launch in full screen, on (the run's preferences seed it off).
        self.open_account(run, timeout)?;
        self.account_section(run, "streaming", timeout)?;
        let before = switch_on(&self.state(run)?, FULLSCREEN_SWITCH);
        if before != Some(true) {
            self.library_act(run, json!({"kind": "click", "target": FULLSCREEN_SWITCH}))?;
        }
        let state = self.state(run)?;
        let on = switch_on(&state, FULLSCREEN_SWITCH);
        let checked = menu_item(&state, "View", "Launch Games in Full Screen");
        run.criterion(
            "launch_fullscreen_turned_on",
            Some(on == Some(true) && checked.is_some_and(|(_, c)| c)),
            json!({"before": before, "switch": on, "view_item": checked}),
            json!("the switch on and View's item checked"),
        );
        self.settled_shot(run, "01-launch-fullscreen-on");

        // 4. Play: the window goes full screen.
        let (app_id, _) = self.launchable(run, entry.text("app").unwrap_or("first"))?;
        let windowed = frame_of(&self.state(run)?);
        run.observed
            .insert("windowed_before_play".into(), frame_json(windowed));
        run.cursor = run.seen.len();
        let from = run.cursor;
        let played = self.act(run, json!({"kind": "play", "app_id": app_id}))?;
        let play_t = played["t_ms"].as_i64();
        let entered = self.wait_event(run, timeout, |event| {
            (event["event"] == json!("window_fullscreen") && event["fullscreen"] == json!(true))
                .then(|| event["t_ms"].as_i64())
        });
        let play_to_fullscreen = since(play_t, entered.flatten());
        // AppKit hides the window while it moves to its full screen Space: shown again is the
        // first full screen frame on the panel.
        let shown = self.shown_again(run, from);
        let play_to_fullscreen_shown = since(play_t, shown);
        run.criterion(
            "fullscreen_entered_on_play",
            Some(entered.is_some()),
            json!({"play_to_fullscreen_ms": play_to_fullscreen, "play_to_fullscreen_shown_ms": play_to_fullscreen_shown}),
            json!("a window_fullscreen event (true) after Play"),
        );
        let playing = self.wait_playing(run, timeout)?;
        let state = self.state(run)?;
        let summon = menu_item(&state, "Stream", "Show Session Menu");
        let go_first = first_item(&state, "Go");
        run.criterion(
            "menus_follow_the_session",
            Some(
                playing
                    && summon.is_some_and(|(on, _)| on)
                    && go_first
                        .as_ref()
                        .is_some_and(|(name, on)| name.ends_with("not during a session") && !on),
            ),
            json!({"playing": playing, "show_session_menu": summon, "go_first": go_first}),
            json!("Stream's items enabled; Go leads with \"not during a session\""),
        );
        run.criterion(
            "fullscreen_while_playing",
            Some(state["window"]["fullscreen"] == json!(true)),
            state["window"]["fullscreen"].clone(),
            json!(true),
        );
        self.settled_shot(run, "02-playing-fullscreen");

        // 5. End: the window leaves full screen, at the frame it had.
        run.cursor = run.seen.len();
        let from = run.cursor;
        let ended = self.act(run, json!({"kind": "end_session"}))?;
        let end_t = ended["t_ms"].as_i64();
        let left = self.wait_event(run, timeout, |event| {
            (event["event"] == json!("window_fullscreen") && event["fullscreen"] == json!(false))
                .then(|| event["t_ms"].as_i64())
        });
        let end_to_windowed = since(end_t, left.flatten());
        let shown = self.shown_again(run, from);
        let end_to_windowed_shown = since(end_t, shown);
        run.criterion(
            "fullscreen_left_on_end",
            Some(left.is_some()),
            json!({"end_to_windowed_ms": end_to_windowed, "end_to_windowed_shown_ms": end_to_windowed_shown}),
            json!("a window_fullscreen event (false) after End session"),
        );
        // The frame settles once the animation is over; the keep is written 500 ms after.
        let restored = self.poll_state(run, Duration::from_secs(5), |state| {
            same_frame(frame_of(state), windowed)
        })?;
        let state = self.state(run)?;
        run.criterion(
            "windowed_frame_restored",
            Some(restored),
            frame_json(frame_of(&state)),
            frame_json(windowed),
        );
        let kept = self.poll_state(run, Duration::from_secs(3), |state| {
            let saved = &state["window"]["saved"];
            let saved = (|| {
                Some((
                    saved["x"].as_f64()?,
                    saved["y"].as_f64()?,
                    saved["width"].as_f64()?,
                    saved["height"].as_f64()?,
                ))
            })();
            same_frame(saved, windowed) && state["window"]["saved"]["fullscreen"] == json!(false)
        })?;
        let saved = self.state(run)?["window"]["saved"].clone();
        run.criterion(
            "frame_kept_for_the_next_launch",
            Some(kept),
            saved,
            json!({"frame": frame_json(windowed), "fullscreen": false}),
        );
        self.settled_shot(run, "03-windowed-again");
        run.observed.insert(
            "timings_ms".into(),
            json!({
                "play_to_fullscreen": play_to_fullscreen,
                "play_to_fullscreen_shown": play_to_fullscreen_shown,
                "end_to_windowed": end_to_windowed,
                "end_to_windowed_shown": end_to_windowed_shown,
            }),
        );

        // 6. The setting back off, so later scenarios play windowed.
        self.open_account(run, timeout)?;
        self.account_section(run, "streaming", timeout)?;
        if switch_on(&self.state(run)?, FULLSCREEN_SWITCH) == Some(true) {
            self.library_act(run, json!({"kind": "click", "target": FULLSCREEN_SWITCH}))?;
        }
        let off = switch_on(&self.state(run)?, FULLSCREEN_SWITCH);
        run.criterion(
            "launch_fullscreen_turned_off",
            Some(off == Some(false)),
            json!(off),
            json!(false),
        );
        self.go_to_library(run, timeout)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_seed_is_a_preferences_file_the_app_reads() {
        let seed = seeded_preferences();
        assert!(seed.contains("launch_fullscreen=false\n"));
        assert!(seed.contains("window=160,100,1100,690\n"));
    }

    #[test]
    fn menus_are_read_by_name() {
        let state = json!({"menus": [
            {"menu": "Go", "items": [
                {"name": "Unavailable: not during a session", "enabled": false, "checked": false},
                {"name": "Home", "enabled": false, "checked": false}
            ]}
        ]});
        assert_eq!(menu_item(&state, "Go", "Home"), Some((false, false)));
        assert_eq!(
            first_item(&state, "Go"),
            Some(("Unavailable: not during a session".into(), false))
        );
        assert_eq!(menu_item(&state, "Stream", "Home"), None);
        assert!(same_frame(
            Some((1.0, 2.0, 3.0, 4.0)),
            Some((1.5, 2.0, 3.0, 4.9))
        ));
        assert!(!same_frame(Some((1.0, 2.0, 3.0, 4.0)), None));
    }

    /// The hidden-then-shown pair is found wherever it falls around the full screen event,
    /// including before it.
    #[test]
    fn shown_again_is_the_first_show_after_a_hide() {
        let vis = |t: i64, visible: bool| json!({"event": "window_visibility", "t_ms": t, "visible": visible});
        let full = json!({"event": "window_fullscreen", "t_ms": 30, "fullscreen": true});
        assert_eq!(
            shown_after(&[vis(10, false), vis(20, true), full.clone()]),
            Some(20)
        );
        assert_eq!(
            shown_after(&[vis(5, true), full.clone(), vis(40, false), vis(600, true)]),
            Some(600)
        );
        assert_eq!(shown_after(&[full.clone(), vis(40, false)]), None);
        assert_eq!(shown_after(&[full]), None);
    }
}
