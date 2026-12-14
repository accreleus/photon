//! The `minimize` scenario (OF2-M): the window minimised and restored, on Home and during a
//! session.
//!
//! The owner's dev bundle aborted when the window was minimised: gpui_macos's `sendEvent:`
//! override dereferenced the nil key window for a system-defined event. Each case brings the
//! window to the front (the pilot's `activate`), minimises it (`minimize`, Window > Minimize's
//! call), waits for AppKit to take its key status away, posts system-defined events through
//! `-[NSApplication sendEvent:]` (the pilot's `system_event`), checks the app still answers, then
//! restores it (`deminiaturize`, the Dock tile's click; always, whatever failed before) and waits
//! for it to be key and visible. During a session the stream must still be playing while
//! minimised and be presenting frames again once restored.

use super::*;

/// System-defined events posted while minimised: one was enough to abort the app.
const SYSTEM_EVENTS: usize = 3;

impl Worker {
    pub(super) fn minimize(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 30.0));
        self.wait_frame(run, timeout)?;

        // 1. Home.
        if self.state(run)?["route"]["name"] != json!("home") {
            self.act(run, json!({"kind": "navigate", "to": "home"}))?;
            self.wait_for(run, json!({"screen": "home"}), timeout)?;
        }
        self.minimize_and_restore(run, "home")?;
        let state = self.state(run)?;
        run.criterion(
            "home_after_restore",
            Some(state["route"]["name"] == json!("home")),
            state["route"]["name"].clone(),
            json!("home"),
        );
        self.settled_shot(run, "01-home-restored");

        // 2. A session.
        let (app_id, _) = self.launchable(run, entry.text("app").unwrap_or("first"))?;
        self.act(run, json!({"kind": "play", "app_id": app_id}))?;
        let playing = self.wait_playing(run, timeout)?;
        run.criterion(
            "session_playing",
            Some(playing),
            json!(playing),
            json!("playing before the window is minimised"),
        );
        if !playing {
            return Ok(());
        }
        self.minimize_and_restore(run, "session")?;
        // Presenting again: still playing, and the present rate above zero (core's stream
        // health, a one-second window).
        let resumed = self.poll_state(run, Duration::from_secs(5), |state| {
            state["phase"] == json!("playing")
                && state["stats"]["present_fps"]
                    .as_f64()
                    .is_some_and(|fps| fps > 0.0)
        })?;
        let state = self.sample(run)?;
        run.criterion(
            "stream_resumed",
            Some(resumed),
            json!({"phase": state["phase"], "present_fps": state["stats"]["present_fps"]}),
            json!("playing, present_fps > 0 within 5 s of the restore"),
        );
        self.settled_shot(run, "02-session-restored");
        self.act(run, json!({"kind": "end_session"}))?;
        self.wait_for(run, json!({"phase": "none"}), timeout)?;
        self.go_to_library(run, timeout)?;
        Ok(())
    }

    /// Bring the window to the front, minimise it and post the system events (`minimized_part`),
    /// then restore it whatever happened there, and wait for it to be key and visible again.
    /// Criteria `<case>_minimised`, `<case>_alive_while_minimised`, `<case>_restored` (and
    /// `session_kept_while_minimised`).
    fn minimize_and_restore(&mut self, run: &mut Run, case: &str) -> Result<(), String> {
        // Start from a key window: a runner that lost the foreground would otherwise read the
        // key status already gone as the minimise.
        let key_before = self.bring_back(run).is_key();
        run.observed
            .insert(format!("{case}_key_before_minimize"), json!(key_before));
        let minimised = self.minimized_part(run, case);
        // Never left in the Dock for the scenarios after this one, whatever failed above.
        run.cursor = run.seen.len();
        let restored = self.act(run, json!({"kind": "deminiaturize"}));
        minimised?;
        restored?;
        let shown = self
            .wait_event(run, Duration::from_secs(5), |event| {
                (event["event"] == json!("window_visibility") && event["visible"] == json!(true))
                    .then_some(())
            })
            .is_some();
        // A still screen paints nothing more, so no frame is waited for: key and visible is the
        // window back.
        let back = self.poll_state(run, Duration::from_secs(5), |state| {
            state["window"]["key"] == json!(true) && state["window"]["visible"] == json!(true)
        })?;
        run.criterion(
            &format!("{case}_restored"),
            Some(back),
            json!({"shown_event": shown, "key_and_visible": back}),
            json!("the window key and visible again within 5 s"),
        );
        Ok(())
    }

    /// The minimised half: minimise, see it take, post the system events, check the app answers
    /// (and, in a session, still plays). The caller restores the window either way.
    fn minimized_part(&mut self, run: &mut Run, case: &str) -> Result<(), String> {
        run.cursor = run.seen.len();
        self.act(run, json!({"kind": "minimize"}))?;
        // AppKit takes the key status away and hides the window: its events say so, or `state`
        // read after them does.
        let event = self.wait_event(run, Duration::from_secs(2), |event| {
            let window_key = event["event"] == json!("window_key") && event["key"] == json!(false);
            let hidden =
                event["event"] == json!("window_visibility") && event["visible"] == json!(false);
            (window_key || hidden).then(|| event["event"].clone())
        });
        let gone = event.is_some()
            || self.poll_state(run, Duration::from_secs(3), |state| {
                state["window"]["key"] == json!(false) || state["window"]["visible"] == json!(false)
            })?;
        run.criterion(
            &format!("{case}_minimised"),
            Some(gone),
            json!({"event": event, "gone": gone}),
            json!("the window not key, or hidden, within 5 s"),
        );
        // The minimise animation is over well within this; then the events that aborted it.
        let _ = self.wait_event(run, Duration::from_millis(800), |_| None::<()>);
        let mut posted = 0;
        for _ in 0..SYSTEM_EVENTS {
            if self.act(run, json!({"kind": "system_event"})).is_ok() {
                posted += 1;
            }
            let _ = self.wait_event(run, Duration::from_millis(200), |_| None::<()>);
        }
        // The app answers after them: an abort closes the socket and this errs.
        let alive = self.state(run);
        run.criterion(
            &format!("{case}_alive_while_minimised"),
            Some(posted == SYSTEM_EVENTS && alive.is_ok()),
            json!({"system_events": posted, "answered": alive.is_ok()}),
            json!(format!(
                "{SYSTEM_EVENTS} system events posted, state answered after"
            )),
        );
        let state = alive?;
        if case == "session" {
            run.criterion(
                "session_kept_while_minimised",
                Some(state["phase"] == json!("playing")),
                state["phase"].clone(),
                json!("playing"),
            );
        }
        Ok(())
    }
}
