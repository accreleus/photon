//! The `couch` scenario: Couch mode (`model::couch` in the app) as a person on the sofa meets
//! it, driven by a synthetic controller and nothing else once it is on.
//!
//! Enter Couch mode through View > Couch Mode's call (its chord's, the pilot's `couch` act): the
//! state says `couch` and the TV form, and the window goes full screen. Then a synthetic pad
//! (the pilot's `input` `gamepad`, which outside a session the UI's poll reads as a real pad):
//! RB from Home to the Library, Down into the grid and A on a tile to its game page, Down to Play
//! and X to play it, Start held to summon the HUD and the d-pad to End session and A, Y to Search
//! with the on-screen keyboard and the query typed on it key by key, Done. Leave Couch mode the
//! same way it was entered: the desktop form and the window back as they were. A screenshot of
//! each state. `observed.timings_ms`: each step from the pad press (or the act) to the painted
//! frame that answered it.

use super::macos::{frame_json, frame_of, same_frame};
use super::*;

/// The synthetic pad's id (any id no real controller has).
const PAD: u64 = 0xc0_c4;
/// A press is held this long, and let go this long, before the next: several UI pad polls
/// (16 ms with a pad connected).
const PRESS_MS: u64 = 70;
/// What the app's Start hold takes to summon the HUD (core's `MENU_HOLD`, 500 ms), and a margin.
const START_HOLD_MS: u64 = 800;

/// The letter rows of the on-screen keyboard (`model::keyboard`), to find a key by its label.
fn key_position(rows: &Value, label: &str) -> Option<(usize, usize)> {
    rows.as_array()?.iter().enumerate().find_map(|(r, row)| {
        row.as_array()?
            .iter()
            .position(|cap| {
                cap["label"]
                    .as_str()
                    .is_some_and(|l| l.eq_ignore_ascii_case(label))
            })
            .map(|c| (r, c))
    })
}

/// Where the keyboard's cursor is.
fn key_cursor(rows: &Value) -> Option<(usize, usize)> {
    rows.as_array()?.iter().enumerate().find_map(|(r, row)| {
        row.as_array()?
            .iter()
            .position(|cap| cap["cursor"] == json!(true))
            .map(|c| (r, c))
    })
}

/// The first painted `screen` event of `kind` from index `from`, its `t_ms`.
fn painted(events: &[Value], kind: &str) -> Option<i64> {
    events
        .iter()
        .find(|event| event["event"] == json!("screen") && event["kind"] == json!(kind))
        .and_then(|event| event["t_ms"].as_i64())
}

impl Worker {
    /// The synthetic pad's state now: `buttons` held, the rest at rest.
    fn couch_pad(&mut self, run: &mut Run, buttons: Value) -> Result<Value, String> {
        let answer = self
            .pilot
            .request(
                json!({"cmd": "input", "gamepad": {"id": PAD, "buttons": buttons}}),
                Duration::from_secs(5),
            )
            .map_err(|error| format!("pad input: {}", short(&error)));
        self.pump(run);
        answer
    }

    /// Wait `ms`, reading events meanwhile.
    fn couch_pause(&mut self, run: &mut Run, ms: u64) {
        let _ = self.wait_event(run, Duration::from_millis(ms), |_| None::<()>);
    }

    /// After a full screen change: AppKit hides the window for its Space move (about 0.5 s) and
    /// a capture then has nothing to grab; wait until it is shown again.
    fn couch_settle(&mut self, run: &mut Run) -> Result<(), String> {
        self.couch_pause(run, 800);
        self.poll_state(run, Duration::from_secs(5), |state| {
            state["window"]["visible"] == json!(true)
        })?;
        Ok(())
    }

    /// Press and let go of `button` (a W3C name: `south`, `dpad_down`, `right_shoulder`, …); the
    /// press's `t_ms`.
    fn couch_press(&mut self, run: &mut Run, button: &str) -> Result<Option<i64>, String> {
        let pressed = self.couch_pad(run, json!({ button: 1.0 }))?;
        self.couch_pause(run, PRESS_MS);
        self.couch_pad(run, json!({}))?;
        self.couch_pause(run, PRESS_MS);
        Ok(pressed["t_ms"].as_i64())
    }

    /// Press `button` until the focused element is one `wanted` accepts, at most `limit` times.
    fn couch_focus(
        &mut self,
        run: &mut Run,
        button: &str,
        limit: usize,
        wanted: impl Fn(&str) -> bool,
    ) -> Result<Option<String>, String> {
        for _ in 0..=limit {
            let state = self.state(run)?;
            if let Some(focused) = state["focused"].as_str().filter(|id| wanted(id)) {
                return Ok(Some(focused.to_owned()));
            }
            self.couch_press(run, button)?;
        }
        Ok(None)
    }

    /// Type `text` on the open on-screen keyboard, key by key with the d-pad and A.
    fn couch_type(&mut self, run: &mut Run, text: &str) -> Result<bool, String> {
        for letter in text.chars() {
            let label = letter.to_string();
            for _ in 0..24 {
                let state = self.state(run)?;
                let rows = &state["keyboard"]["rows"];
                let (Some((r, c)), Some((tr, tc))) = (key_cursor(rows), key_position(rows, &label))
                else {
                    return Ok(false);
                };
                let step = match (tr.cmp(&r), tc.cmp(&c)) {
                    (std::cmp::Ordering::Less, _) => "dpad_up",
                    (std::cmp::Ordering::Greater, _) => "dpad_down",
                    (_, std::cmp::Ordering::Less) => "dpad_left",
                    (_, std::cmp::Ordering::Greater) => "dpad_right",
                    _ => {
                        self.couch_press(run, "south")?;
                        break;
                    }
                };
                self.couch_press(run, step)?;
            }
        }
        Ok(true)
    }

    pub(super) fn couch(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 20.0));
        let search = entry.text("search").unwrap_or("rally").to_owned();
        self.wait_frame(run, timeout)?;
        // Independent of what ran before (a retry included): Couch mode off, no synthetic pad,
        // Home on screen.
        self.act(run, json!({"kind": "couch", "on": false}))?;
        let _ = self.pilot.request(
            json!({"cmd": "input", "gamepad_removed": {"id": PAD}}),
            Duration::from_secs(5),
        );
        if self.state(run)?["route"]["name"] != json!("home") {
            self.act(run, json!({"kind": "navigate", "to": "home"}))?;
        }
        self.wait_for(run, json!({"screen": "home"}), timeout)?;
        // The window settles before its frame is kept to compare with.
        let _ = self.poll_state(run, Duration::from_secs(5), |state| {
            state["window"]["fullscreen"] == json!(false)
        });
        let before = self.state(run)?;
        let frame_before = frame_of(&before);
        let fullscreen_before = before["window"]["fullscreen"] == json!(true);
        let mut timings = Map::new();

        // 1. In, through View > Couch Mode's call (⌃⌘C).
        run.cursor = run.seen.len();
        let entered = self.act(run, json!({"kind": "couch"}))?;
        let enter_t = entered["t_ms"].as_i64();
        let fullscreen_t = if fullscreen_before {
            enter_t
        } else {
            self.wait_event(run, timeout, |event| {
                (event["event"] == json!("window_fullscreen") && event["fullscreen"] == json!(true))
                    .then(|| event["t_ms"].as_i64())
            })
            .flatten()
        };
        let on = self.poll_state(run, Duration::from_secs(5), |state| {
            state["couch"] == json!(true)
                && state["form"] == json!("tv")
                && state["window"]["fullscreen"] == json!(true)
        })?;
        let state = self.state(run)?;
        run.criterion(
            "couch_entered",
            Some(on),
            json!({"couch": state["couch"], "form": state["form"], "fullscreen": state["window"]["fullscreen"]}),
            json!({"couch": true, "form": "tv", "fullscreen": true}),
        );
        timings.insert(
            "enter_to_fullscreen".into(),
            json!(fullscreen_t.zip(enter_t).map(|(a, b)| a - b)),
        );
        let checked = state["menus"]
            .as_array()
            .and_then(|menus| menus.iter().find(|m| m["menu"] == json!("View")))
            .and_then(|view| view["items"].as_array())
            .and_then(|items| items.iter().find(|i| i["name"] == json!("Couch Mode")))
            .map(|item| item["checked"] == json!(true));
        run.criterion(
            "view_menu_checks_couch_mode",
            Some(checked == Some(true)),
            json!(checked),
            json!(true),
        );
        self.couch_settle(run)?;
        self.settled_shot(run, "01-couch-home");

        // 2. The pad: seen at rest first (a pad held when first seen is ignored until let go),
        // then the UI's poll picks it up (500 ms while it saw none).
        self.couch_pad(run, json!({}))?;
        self.couch_pause(run, 700);

        // Home → Library: RB.
        let from = run.seen.len();
        let pressed = self.couch_press(run, "right_shoulder")?;
        let library = self.wait_for(run, json!({"screen": "library"}), timeout)?;
        let painted_at = self.wait_seen(run, from, Duration::from_secs(2), |event| {
            painted(std::slice::from_ref(event), "library")
        });
        timings.insert(
            "rb_to_library".into(),
            json!(painted_at.zip(pressed).map(|(a, b)| a - b)),
        );
        run.criterion("rb_to_library", Some(library), json!(library), json!(true));
        let state = self.state(run)?;
        let six = state["screen"]["props"]["columns"].as_u64();
        run.criterion(
            "library_has_six_columns",
            Some(six == Some(6)),
            json!(six),
            json!(6),
        );
        self.settled_shot(run, "02-couch-library");

        // Down into the grid, A on the tile: its game page.
        let tile = self.couch_focus(run, "dpad_down", 4, |id| {
            id.starts_with("library.app.") && id.ends_with(".open")
        })?;
        let from = run.seen.len();
        let pressed = self.couch_press(run, "south")?;
        let game = tile.is_some() && self.wait_for(run, json!({"screen": "game"}), timeout)?;
        let painted_at = self.wait_seen(run, from, Duration::from_secs(2), |event| {
            painted(std::slice::from_ref(event), "game")
        });
        timings.insert(
            "a_to_game".into(),
            json!(painted_at.zip(pressed).map(|(a, b)| a - b)),
        );
        run.criterion(
            "a_opens_the_game",
            Some(game),
            json!({"tile": tile, "game": game}),
            json!("a library tile focused, then its game page"),
        );
        self.settled_shot(run, "03-couch-game");

        // Down to Play, X plays it.
        let play = self.couch_focus(run, "dpad_down", 4, |id| id == "game.launch")?;
        // The pad press sends no `act`: the reveal counts from here (#73 review).
        let since = run.seen.len();
        let pressed = self.couch_press(run, "west")?;
        let playing =
            play.is_some() && self.wait_playing_since(run, Duration::from_secs(60), since)?;
        let playing_at = run
            .seen
            .iter()
            .rev()
            .find(|event| event["event"] == json!("loader.revealed"))
            .and_then(|event| event["t_ms"].as_i64());
        timings.insert(
            "x_to_playing".into(),
            json!(playing_at.zip(pressed).map(|(a, b)| a - b)),
        );
        run.criterion(
            "x_plays",
            Some(playing),
            json!({"focused": play, "playing": playing}),
            json!("Play focused, then playing"),
        );
        self.settled_shot(run, "04-couch-playing");

        // Stop: Start held summons the HUD, the d-pad walks to End session, A ends it.
        let mut stopped = false;
        let mut end = None;
        if playing {
            self.couch_pad(run, json!({"start": 1.0}))?;
            self.couch_pause(run, START_HOLD_MS);
            self.couch_pad(run, json!({}))?;
            self.couch_pause(run, 300);
            for button in ["dpad_right", "dpad_down", "dpad_left"] {
                end = self.couch_focus(run, button, 10, |id| id == "session.end")?;
                if end.is_some() {
                    break;
                }
            }
            if end.is_some() {
                let from = run.seen.len();
                let pressed = self.couch_press(run, "south")?;
                // Ended: the frame is back (the session's phase reads `stopped`, then none).
                stopped = self.poll_state(run, timeout, |state| !state["route"].is_null())?;
                let back = self.wait_seen(run, from, Duration::from_secs(2), |event| {
                    (event["event"] == json!("screen") && event["kind"] != json!("session"))
                        .then(|| event["t_ms"].as_i64())
                        .flatten()
                });
                timings.insert(
                    "end_session_to_frame".into(),
                    json!(back.zip(pressed).map(|(a, b)| a - b)),
                );
            }
        }
        run.criterion(
            "stopped_by_the_pad",
            Some(stopped),
            json!({"end_session_focused": end, "stopped": stopped}),
            json!("Start held, End session reached with the d-pad, A: no session"),
        );
        if !stopped {
            // Clean up for the rest of the plan, and say so.
            run.notes
                .push("the pad did not stop the session; ended by the pilot".into());
            let _ = self.act(run, json!({"kind": "end_session"}));
            let _ = self.poll_state(run, timeout, |state| !state["route"].is_null());
        }
        self.wait_frame(run, timeout)?;

        // Search: Y opens it with the on-screen keyboard; the query typed key by key.
        self.couch_pause(run, 300);
        self.couch_press(run, "north")?;
        let open = self.poll_state(run, Duration::from_secs(5), |state| {
            state["keyboard"]["field"] == json!("palette.search")
        })?;
        let typed = open && self.couch_type(run, &search)?;
        let state = self.state(run)?;
        let query = state["screen"]["props"]["palette"]["query"].clone();
        run.criterion(
            "search_typed_on_the_keyboard",
            Some(typed && query == json!(search)),
            json!({"keyboard_open": open, "query": query}),
            json!(search),
        );
        self.settled_shot(run, "05-couch-search-keyboard");
        // Y is Done; B closes the palette.
        self.couch_press(run, "north")?;
        let closed = self.poll_state(run, Duration::from_secs(3), |state| {
            state["keyboard"].is_null()
        })?;
        run.criterion("y_is_done", Some(closed), json!(closed), json!(true));
        self.couch_press(run, "east")?;

        // 3. Out, the same way: the desktop form and the window as they were.
        run.cursor = run.seen.len();
        let left = self.act(run, json!({"kind": "couch"}))?;
        let leave_t = left["t_ms"].as_i64();
        let windowed_t = if fullscreen_before {
            leave_t
        } else {
            self.wait_event(run, timeout, |event| {
                (event["event"] == json!("window_fullscreen")
                    && event["fullscreen"] == json!(false))
                .then(|| event["t_ms"].as_i64())
            })
            .flatten()
        };
        timings.insert(
            "leave_to_windowed".into(),
            json!(windowed_t.zip(leave_t).map(|(a, b)| a - b)),
        );
        let restored = self.poll_state(run, Duration::from_secs(5), |state| {
            state["couch"] == json!(false)
                && state["form"] == json!("mac")
                && state["window"]["fullscreen"] == json!(fullscreen_before)
                && (fullscreen_before || same_frame(frame_of(state), frame_before))
        })?;
        let state = self.state(run)?;
        run.criterion(
            "couch_left_layout_restored",
            Some(restored),
            json!({"couch": state["couch"], "form": state["form"], "fullscreen": state["window"]["fullscreen"], "frame": frame_json(frame_of(&state))}),
            json!({"couch": false, "form": "mac", "fullscreen": fullscreen_before, "frame": frame_json(frame_before)}),
        );
        self.couch_settle(run)?;
        self.settled_shot(run, "06-desktop-again");
        let _ = self.pilot.request(
            json!({"cmd": "input", "gamepad_removed": {"id": PAD}}),
            Duration::from_secs(5),
        );
        self.pump(run);
        run.observed
            .insert("timings_ms".into(), Value::Object(timings));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_found_by_label_and_the_cursor_by_its_flag() {
        let rows = json!([
            [{"label": "1", "cursor": false}, {"label": "2", "cursor": false}],
            [{"label": "q", "cursor": true}, {"label": "W", "cursor": false}],
        ]);
        assert_eq!(key_position(&rows, "w"), Some((1, 1)));
        assert_eq!(key_position(&rows, "2"), Some((0, 1)));
        assert_eq!(key_position(&rows, "z"), None);
        assert_eq!(key_cursor(&rows), Some((1, 0)));
    }

    #[test]
    fn a_painted_screen_is_found_by_kind() {
        let events = [
            json!({"event": "screen", "kind": "home", "t_ms": 5}),
            json!({"event": "screen", "kind": "library", "t_ms": 9}),
        ];
        assert_eq!(painted(&events, "library"), Some(9));
        assert_eq!(painted(&events, "game"), None);
    }
}
