//! The Account page scenarios (U10, offline only: they change fake-quasar's account and read its
//! request log).
//!
//! - `account`: the page as a person reaches and works it, by every entry a person has, each as a
//!   person's input (owner review 2026-11-26: the model-level act passed while a real click on the
//!   avatar menu's Account settings did nothing): the avatar and Account settings by real clicks,
//!   Go > Account by the menu bar, ⌘, and ⌘4 by keys; focus lands on the Profile row. A preference (Input > Flip scroll direction) shows at once and the fake
//!   logs its `PATCH /v1/me/region-input`; Appearance (Dark by default) to Light and back to Dark; a device
//!   revoked through its confirmation (focus on Cancel when it opens; the fake logs the `DELETE`
//!   and the row goes); a live session (added with `POST /__fake/live` before the second visit)
//!   ended from My sessions through its confirmation. A screenshot per step; every act's latency
//!   to its painted frame in `observed.act_latency_ms`, by act kind. Ends on the library.
//! - `account-failures` `case`: `wrong_password` (a wrong current password: the error said, the
//!   fields redacted in `state`, still signed in) and `save_rolled_back` (the fake's
//!   `preferences_fail`: the section's status line and the switch's old value back).

use super::*;

/// The fake's device revoked by `account` (not the current one, and with no session on it).
pub const FAKE_OTHER_DEVICE: &str = "d0000000-0000-4000-8000-000000000002";

/// What `account-failures` types into the password fields: made up, never the fake's password.
const WRONG_CURRENT: &str = "not-the-password-0451";
const MADE_UP_NEW: &str = "made-up-new-pass-7781";

impl Worker {
    pub(super) fn account(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let Some(api) = self.api.clone() else {
            return Err("no API token for the fake's control API".into());
        };
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 20.0));
        let first_act = run.seen.len();

        // 1. The avatar menu's Account settings, by real clicks.
        self.wait_frame(run, timeout)?;
        self.real_input(run, json!({"cmd": "click", "target": "frame.account"}))?;
        let state = self.real_input(
            run,
            json!({"cmd": "click", "target": "frame.account-settings"}),
        )?;
        let opened = state["screen"]["kind"] == json!("account");
        run.criterion(
            "opened_from_the_avatar_menu_by_a_click",
            Some(opened),
            state["screen"]["kind"].clone(),
            json!("account"),
        );
        if !opened {
            return Ok(());
        }
        let focused =
            self.focused_within(run, "account.section.profile", Duration::from_secs(1))?;
        run.criterion(
            "focus_on_profile",
            Some(focused.as_deref() == Some("account.section.profile")),
            json!(focused),
            json!("account.section.profile"),
        );
        self.settled_shot(run, "01-account-profile");

        // 2. Leave (Back), with a session left running for the next visit to list.
        let state = self.library_act(run, json!({"kind": "navigate", "to": "back"}))?;
        let left = state["screen"]["kind"] != json!("account") && !state["route"].is_null();
        run.criterion(
            "left_account",
            Some(left),
            state["screen"]["kind"].clone(),
            json!("the page before Account"),
        );
        let live = api.fake_live(&json!({}))?;
        self.note_session(run, &live);
        run.observed.insert("live_session".into(), json!(live));

        // 3. Go > Account and ⌘, (Settings…), each back out again; then ⌘4, which stays.
        for (input, name) in [
            (
                json!({"cmd": "menu", "item": "Account"}),
                "opened_by_go_menu",
            ),
            (
                json!({"cmd": "key", "keystroke": "cmd-,"}),
                "opened_by_cmd_comma",
            ),
        ] {
            let state = self.real_input(run, input)?;
            let opened = state["screen"]["kind"] == json!("account");
            run.criterion(
                name,
                Some(opened),
                state["screen"]["kind"].clone(),
                json!("account"),
            );
            if opened {
                self.library_act(run, json!({"kind": "navigate", "to": "back"}))?;
            }
        }
        let state = self.real_input(run, json!({"cmd": "key", "keystroke": "cmd-4"}))?;
        let opened = state["screen"]["kind"] == json!("account");
        let focused =
            self.focused_within(run, "account.section.profile", Duration::from_secs(1))?;
        run.criterion(
            "opened_by_cmd_4",
            Some(opened && focused.as_deref() == Some("account.section.profile")),
            json!({"screen": state["screen"]["kind"], "focused": focused}),
            json!({"screen": "account", "focused": "account.section.profile"}),
        );
        if !opened {
            return Ok(());
        }
        self.settled_shot(run, "02-account-navigate");

        // 4. A preference: Input > Flip scroll direction, shown at once, the PATCH logged.
        self.account_section(run, "input", timeout)?;
        let flip = "account.described.region_input.input.flip_scroll";
        let before = switch_on(&self.state(run)?, flip);
        let state = self.library_act(run, json!({"kind": "click", "target": flip}))?;
        let after = switch_on(&state, flip);
        run.criterion(
            "preference_shown_at_once",
            Some(before.is_some() && after == before.map(|on| !on)),
            json!({"before": before, "after": after}),
            json!("the switch flipped in the next frame"),
        );
        let want = !before.unwrap_or(false);
        let patched = self
            .logged_bodies("PATCH", "/v1/me/region-input")
            .map(|bodies| {
                bodies
                    .iter()
                    .any(|body| body["input"]["flip_scroll"] == json!(want))
            });
        run.criterion(
            "preference_patch_logged",
            patched,
            json!("PATCH /v1/me/region-input"),
            json!({"input": {"flip_scroll": want}}),
        );
        self.settled_shot(run, "03-input-flip-scroll");
        // Back as it was, once the first save's answer is in (one change at a time).
        if self.enabled_within(run, flip, timeout)? {
            self.library_act(run, json!({"kind": "click", "target": flip}))?;
        }

        // 5. Appearance: Dark by default, then Light, then Dark again.
        self.account_section(run, "appearance", timeout)?;
        let light = "account.appearance.theme.light";
        let dark = "account.appearance.theme.dark";
        let state = self.state(run)?;
        let selected = option_selected(&state, dark);
        run.criterion(
            "theme_default_dark",
            Some(selected == Some(true)),
            json!(selected),
            json!("Dark selected"),
        );
        let state = self.library_act(run, json!({"kind": "click", "target": light}))?;
        let selected = option_selected(&state, light);
        run.criterion(
            "theme_light_shown",
            Some(selected == Some(true)),
            json!(selected),
            json!("Light selected"),
        );
        self.settled_shot(run, "04-appearance-light");
        let state = self.library_act(run, json!({"kind": "click", "target": dark}))?;
        let selected = option_selected(&state, dark);
        run.criterion(
            "theme_back_to_dark",
            Some(selected == Some(true)),
            json!(selected),
            json!("Dark selected"),
        );
        self.settled_shot(run, "05-appearance-dark");

        // 6. Devices: revoke another device, confirmed (the dialog opens on Cancel).
        self.account_section(run, "devices", timeout)?;
        let revoke = format!("account.devices.{FAKE_OTHER_DEVICE}.revoke");
        self.settled_shot(run, "06-devices");
        let state = self.library_act(run, json!({"kind": "click", "target": revoke}))?;
        let dialog = state["screen"]["props"]["dialog"].clone();
        let focused = self.focused_within(run, "account.confirm.cancel", Duration::from_secs(1))?;
        run.criterion(
            "revoke_confirm_focus_on_cancel",
            Some(dialog.is_object() && focused.as_deref() == Some("account.confirm.cancel")),
            json!({"dialog": dialog["title"], "focused": focused}),
            json!({"dialog": "open", "focused": "account.confirm.cancel"}),
        );
        self.settled_shot(run, "07-revoke-confirm");
        self.library_act(
            run,
            json!({"kind": "click", "target": "account.confirm.ok"}),
        )?;
        let deleted = self
            .logged_bodies("DELETE", &format!("/v1/me/devices/{FAKE_OTHER_DEVICE}"))
            .map(|logged| !logged.is_empty());
        run.criterion(
            "revoke_delete_logged",
            deleted,
            json!(format!("DELETE /v1/me/devices/{FAKE_OTHER_DEVICE}")),
            json!("logged"),
        );
        let gone = self.element_gone_within(run, &revoke, timeout)?;
        run.criterion(
            "revoked_row_gone",
            Some(gone),
            json!(gone),
            json!("the device's row is no longer listed"),
        );
        self.settled_shot(run, "08-device-revoked");

        // 7. My sessions: end the live one, confirmed.
        self.account_section(run, "sessions", timeout)?;
        let end = format!("account.sessions.{live}.end");
        let listed = self.element_within(run, &end, timeout)?;
        self.settled_shot(run, "09-sessions");
        run.criterion(
            "live_session_listed",
            Some(listed),
            json!(listed),
            json!(format!("{end} listed")),
        );
        if listed {
            let state = self.library_act(run, json!({"kind": "click", "target": end}))?;
            let dialog = state["screen"]["props"]["dialog"].clone();
            let focused =
                self.focused_within(run, "account.confirm.cancel", Duration::from_secs(1))?;
            run.criterion(
                "end_confirm_focus_on_cancel",
                Some(dialog.is_object() && focused.as_deref() == Some("account.confirm.cancel")),
                json!({"dialog": dialog["title"], "focused": focused}),
                json!({"dialog": "open", "focused": "account.confirm.cancel"}),
            );
            self.settled_shot(run, "10-end-confirm");
            self.library_act(
                run,
                json!({"kind": "click", "target": "account.confirm.ok"}),
            )?;
            let deleted = self
                .logged_bodies("DELETE", &format!("/v1/sessions/{live}"))
                .map(|logged| !logged.is_empty());
            run.criterion(
                "end_delete_logged",
                deleted,
                json!(format!("DELETE /v1/sessions/{live}")),
                json!("logged"),
            );
            let gone = self.element_gone_within(run, &end, timeout)?;
            run.criterion(
                "ended_row_gone",
                Some(gone),
                json!(gone),
                json!("the session's row is no longer listed"),
            );
            self.settled_shot(run, "11-session-ended");
        }
        let server = api.session_state(&live).ok().flatten();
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

        // 8. Leave on the library: a frame page, no dialog, no session (`state.session_id` keeps
        // the last session after it ended: the lifecycle's state says whether one is live).
        let state = self.library_act(run, json!({"kind": "navigate", "to": "library"}))?;
        let life = state["life"]["state"].clone();
        run.criterion(
            "left_on_a_frame_page",
            Some(
                state["screen"]["kind"] == json!("library")
                    && state["screen"]["props"]["dialog"].is_null()
                    && (life.is_null() || life == json!("idle") || life == json!("ended")),
            ),
            json!({"screen": state["screen"]["kind"], "life": life, "phase": state["phase"]}),
            json!({"screen": "library", "life": "idle"}),
        );
        run.observed.insert(
            "act_latency_ms".into(),
            act_latency_by_kind(&run.seen[first_act..]),
        );
        Ok(())
    }

    pub(super) fn account_failures(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let Some(api) = self.api.clone() else {
            return Err("no API token for the fake's control API".into());
        };
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 20.0));
        let case = entry.text("case").unwrap_or("wrong_password").to_owned();
        let first_act = run.seen.len();
        self.wait_frame(run, timeout)?;
        let outcome = match case.as_str() {
            "save_rolled_back" => {
                api.fake_scenario(&json!({"launch": "ok", "account": "preferences_fail"}))?;
                let outcome = self.save_refused(run, &api, timeout);
                let reset = api.fake_scenario(&json!({"launch": "ok", "account": null}));
                outcome.and(reset)
            }
            _ => self.wrong_password(run, timeout),
        };
        let back = self.back_to_library(run);
        run.observed.insert(
            "act_latency_ms".into(),
            act_latency_by_kind(&run.seen[first_act..]),
        );
        outcome?;
        back?;
        Ok(())
    }

    fn wrong_password(&mut self, run: &mut Run, timeout: Duration) -> Result<(), String> {
        self.open_account(run, timeout)?;
        self.account_section(run, "password", timeout)?;
        let fields = [
            ("account.password.current", WRONG_CURRENT),
            ("account.password.new", MADE_UP_NEW),
            ("account.password.confirm", MADE_UP_NEW),
        ];
        for (id, text) in fields {
            self.library_act(run, json!({"kind": "type", "target": id, "text": text}))?;
        }
        let state = self.state(run)?;
        let shown: Vec<Value> = fields.iter().map(|(id, _)| field_of(&state, id)).collect();
        let text = state.to_string();
        let redacted = fields.iter().zip(&shown).all(|((_, typed), field)| {
            field["text"] == json!("")
                && field["secret"]["redacted"] == json!(true)
                && field["secret"]["length"] == json!(typed.chars().count())
        }) && fields.iter().all(|(_, typed)| !text.contains(typed));
        run.criterion(
            "fields_redacted",
            Some(redacted),
            json!(shown
                .iter()
                // Not under a credential-named key: the bundle's scrub would blank it.
                .map(|field| json!({
                    "id": field["id"],
                    "text": field["text"],
                    "masked": field["secret"]["redacted"],
                    "length": field["secret"]["length"],
                }))
                .collect::<Vec<_>>()),
            json!("no text; {redacted: true, length: n} only; no typed word anywhere in state"),
        );
        self.settled_shot(run, "01-password-typed");
        self.library_act(
            run,
            json!({"kind": "click", "target": "account.password.submit"}),
        )?;
        let said = self.note_within(run, "Current password is incorrect.", timeout)?;
        run.criterion(
            "wrong_password_said",
            Some(said.is_some()),
            json!(said),
            json!("Current password is incorrect."),
        );
        self.settled_shot(run, "02-password-incorrect");
        let state = self.state(run)?;
        let emptied = fields.iter().all(|(id, _)| {
            let field = field_of(&state, id);
            field["text"] == json!("") && field["secret"]["length"] == json!(0)
        });
        run.criterion(
            "fields_emptied",
            Some(emptied),
            json!(emptied),
            json!("every password field empty once the answer is in"),
        );
        let refused = self
            .logged_requests("POST", "/v1/me/password")
            .map(|logged| logged.iter().any(|r| r["status"] == json!(401)));
        run.criterion(
            "password_refused_logged",
            refused,
            json!("POST /v1/me/password"),
            json!({"status": 401}),
        );
        let kind = state["screen"]["kind"].clone();
        run.criterion(
            "not_signed_out",
            Some(kind == json!("account")),
            kind,
            json!("account"),
        );
        Ok(())
    }

    /// A refused save (council round 1): the attempted choice stays shown, the line says what
    /// failed with no raw code, Retry and Details are offered; once the fake takes changes again,
    /// Retry saves the same change.
    fn save_refused(
        &mut self,
        run: &mut Run,
        api: &crate::http::Api,
        timeout: Duration,
    ) -> Result<(), String> {
        self.open_account(run, timeout)?;
        self.account_section(run, "input", timeout)?;
        let flip = "account.described.region_input.input.flip_scroll";
        let before = switch_on(&self.state(run)?, flip);
        let state = self.library_act(run, json!({"kind": "click", "target": flip}))?;
        let shown = switch_on(&state, flip);
        let said = self.note_within(run, "Could not save your input settings.", timeout)?;
        self.settled_shot(run, "01-save-refused");
        let state = self.state(run)?;
        let after = switch_on(&state, flip);
        run.criterion(
            "status_line_shown",
            Some(said.is_some()),
            json!(said),
            json!("Could not save your input settings. …"),
        );
        run.criterion(
            "choice_kept",
            Some(before.is_some() && shown != before && after == shown),
            json!({"before": before, "shown_at_once": shown, "after": after}),
            json!({"after": shown}),
        );
        let retry = "account.save.input.retry";
        let offered = element_of(&state, retry).is_some()
            && element_of(&state, "account.save.input.details").is_some();
        run.criterion(
            "retry_and_details_offered",
            Some(offered),
            json!(offered),
            json!([retry, "account.save.input.details"]),
        );
        let raw = said.as_deref().is_some_and(|text| text.contains("500"));
        run.criterion(
            "no_raw_code_on_the_line",
            Some(said.is_some() && !raw),
            json!(said),
            json!("no status code in the status line"),
        );
        api.fake_scenario(&json!({"launch": "ok", "account": null}))?;
        self.library_act(run, json!({"kind": "click", "target": retry}))?;
        let saved = self.note_within(run, "Saved.", timeout)?;
        let kept = switch_on(&self.state(run)?, flip);
        run.criterion(
            "retry_saved",
            Some(saved.is_some() && kept == shown),
            json!({"said": saved, "shown": kept}),
            json!({"said": "Saved. …", "shown": shown}),
        );
        let refused = self
            .logged_requests("PATCH", "/v1/me/region-input")
            .map(|logged| logged.iter().any(|r| r["status"] == json!(500)));
        run.criterion(
            "patch_refused_logged",
            refused,
            json!("PATCH /v1/me/region-input"),
            json!({"status": 500}),
        );
        Ok(())
    }

    // --- helpers -------------------------------------------------------------------------------

    /// Wait for the signed-in frame (any route).
    pub(super) fn wait_frame(&mut self, run: &mut Run, within: Duration) -> Result<(), String> {
        let deadline = Instant::now() + within;
        loop {
            let state = self.state(run)?;
            if !state["route"].is_null() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err("the signed-in frame is not on screen".into());
            }
            let _ = self.wait_event(run, Duration::from_millis(250), |event| {
                (event["event"] == json!("screen")).then_some(())
            });
        }
    }

    /// Account on screen, by ⌘4's navigate.
    pub(super) fn open_account(&mut self, run: &mut Run, within: Duration) -> Result<(), String> {
        if self.state(run)?["screen"]["kind"] != json!("account") {
            self.library_act(run, json!({"kind": "navigate", "to": "account"}))?;
        }
        if !self.wait_for(run, json!({"screen": "account"}), within)? {
            return Err("Account did not open".into());
        }
        Ok(())
    }

    /// Select an Account section and wait for its card.
    pub(super) fn account_section(
        &mut self,
        run: &mut Run,
        name: &str,
        within: Duration,
    ) -> Result<(), String> {
        let id = format!("account.section.{name}");
        self.library_act(run, json!({"kind": "click", "target": id}))?;
        let deadline = Instant::now() + within;
        loop {
            let state = self.state(run)?;
            if state["screen"]["props"]["selected"] == json!(name) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(format!("the {name} section did not open"));
            }
            let _ = self.wait_event(run, Duration::from_millis(100), |_| None::<()>);
        }
    }

    /// Whether element `id` is listed (and enabled) within `within`.
    fn enabled_within(
        &mut self,
        run: &mut Run,
        id: &str,
        within: Duration,
    ) -> Result<bool, String> {
        self.poll_state(run, within, |state| {
            element_of(state, id).is_some_and(|e| e["enabled"] == json!(true))
        })
    }

    fn element_within(
        &mut self,
        run: &mut Run,
        id: &str,
        within: Duration,
    ) -> Result<bool, String> {
        self.poll_state(run, within, |state| element_of(state, id).is_some())
    }

    fn element_gone_within(
        &mut self,
        run: &mut Run,
        id: &str,
        within: Duration,
    ) -> Result<bool, String> {
        self.poll_state(run, within, |state| element_of(state, id).is_none())
    }

    /// The card's note starting with `prefix`, within `within`.
    fn note_within(
        &mut self,
        run: &mut Run,
        prefix: &str,
        within: Duration,
    ) -> Result<Option<String>, String> {
        let mut found = None;
        self.poll_state(run, within, |state| {
            found = notes(state)
                .into_iter()
                .find(|text| text.starts_with(prefix));
            found.is_some()
        })?;
        Ok(found)
    }

    /// `state` until `holds`, or `within` passes: whether it held.
    pub(super) fn poll_state(
        &mut self,
        run: &mut Run,
        within: Duration,
        mut holds: impl FnMut(&Value) -> bool,
    ) -> Result<bool, String> {
        let deadline = Instant::now() + within;
        loop {
            let state = self.state(run)?;
            if holds(&state) {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            let _ = self.wait_event(run, Duration::from_millis(100), |_| None::<()>);
        }
    }

    /// The fake's logged requests (method, path, status) matching, waited for up to 5 s.
    fn logged_requests(&self, method: &str, path: &str) -> Option<Vec<Value>> {
        let api = self.api.clone()?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let logged: Vec<Value> = api
                .fake_requests()
                .unwrap_or_default()
                .into_iter()
                .filter(|r| r["method"] == json!(method) && r["path"] == json!(path))
                .collect();
            if !logged.is_empty() || Instant::now() >= deadline {
                return Some(logged);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// The card's blocks in `state` (the Account page's props).
fn blocks(state: &Value) -> Vec<Value> {
    state["screen"]["props"]["card"]["blocks"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// Whether the card's switch `id` is on (`None`: not shown).
pub fn switch_on(state: &Value, id: &str) -> Option<bool> {
    blocks(state)
        .iter()
        .find(|b| b["block"] == json!("switch") && b["switch"]["id"] == json!(id))
        .and_then(|b| b["switch"]["on"].as_bool())
}

/// Whether the card's segmented option `id` is selected (`None`: not shown).
pub fn option_selected(state: &Value, id: &str) -> Option<bool> {
    blocks(state)
        .iter()
        .filter(|b| b["block"] == json!("choice"))
        .flat_map(|b| b["options"].as_array().cloned().unwrap_or_default())
        .find(|o| o["id"] == json!(id))
        .and_then(|o| o["selected"].as_bool())
}

/// The card's notes, in order.
pub fn notes(state: &Value) -> Vec<String> {
    blocks(state)
        .iter()
        .filter(|b| b["block"] == json!("note"))
        .filter_map(|b| b["text"].as_str().map(str::to_owned))
        .collect()
}

/// The card's field `id` (`Null`: not shown).
fn field_of(state: &Value, id: &str) -> Value {
    blocks(state)
        .iter()
        .find(|b| b["block"] == json!("field") && b["field"]["id"] == json!(id))
        .map(|b| b["field"].clone())
        .unwrap_or(Value::Null)
}

fn element_of<'a>(state: &'a Value, id: &str) -> Option<&'a Value> {
    state["elements"]
        .as_array()
        .and_then(|elements| elements.iter().find(|e| e["id"] == json!(id)))
}

/// Every act's latency to its painted frame (`screen_changed_after_act`), by the act's kind
/// (`click`, `type`, `navigate`, …, from the `act` event with the same target before it):
/// `{kind: {n, min, median, max, all}}`, and `no_change` (acts answered `act_no_change`).
pub fn act_latency_by_kind(events: &[Value]) -> Value {
    let mut pending: Vec<(String, String)> = Vec::new();
    let mut by_kind: std::collections::BTreeMap<String, Vec<f64>> = Default::default();
    let mut no_change = 0;
    for event in events {
        let target = event["target"].as_str().unwrap_or_default().to_owned();
        match event["event"].as_str() {
            Some("act") => {
                let kind = event["kind"].as_str().unwrap_or("?").to_owned();
                pending.push((target, kind));
            }
            Some("screen_changed_after_act") => {
                let kind = pending
                    .iter()
                    .position(|(t, _)| *t == target)
                    .map(|at| pending.remove(at).1)
                    .unwrap_or_else(|| "?".into());
                if let Some(ms) = event["latency_ms"].as_f64() {
                    by_kind.entry(kind).or_default().push(ms);
                }
            }
            Some("act_no_change") => {
                if let Some(at) = pending.iter().position(|(t, _)| *t == target) {
                    pending.remove(at);
                }
                no_change += 1;
            }
            _ => {}
        }
    }
    let mut out = Map::new();
    for (kind, all) in by_kind {
        let mut sorted = all.clone();
        sorted.sort_by(f64::total_cmp);
        let median = if sorted.len() % 2 == 1 {
            sorted[sorted.len() / 2]
        } else {
            (sorted[sorted.len() / 2 - 1] + sorted[sorted.len() / 2]) / 2.0
        };
        out.insert(
            kind,
            json!({
                "n": sorted.len(),
                "min": sorted[0],
                "median": median,
                "max": sorted[sorted.len() - 1],
                "all": all,
            }),
        );
    }
    json!({"by_kind": out, "no_change": no_change})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latencies_are_grouped_by_the_acts_kind() {
        let events = [
            json!({"event": "act", "target": "frame.account", "kind": "click"}),
            json!({"event": "screen_changed_after_act", "target": "frame.account", "latency_ms": 10.0, "kind": "home"}),
            json!({"event": "act", "target": "nav.account", "kind": "navigate"}),
            json!({"event": "screen_changed_after_act", "target": "nav.account", "latency_ms": 30.0, "kind": "account"}),
            json!({"event": "act", "target": "account.section.input", "kind": "click"}),
            json!({"event": "screen_changed_after_act", "target": "account.section.input", "latency_ms": 20.0, "kind": "account"}),
            json!({"event": "act", "target": "account.described.region_input.input.flip_scroll", "kind": "click"}),
            json!({"event": "screen_changed_after_act", "target": "account.described.region_input.input.flip_scroll", "latency_ms": 40.0, "kind": "account"}),
            json!({"event": "act", "target": "account.password.new", "kind": "type"}),
            json!({"event": "act_no_change", "target": "account.password.new", "waited_ms": 2000}),
        ];
        let out = act_latency_by_kind(&events);
        assert_eq!(out["by_kind"]["click"]["n"], 3);
        assert_eq!(out["by_kind"]["click"]["min"], 10.0);
        assert_eq!(out["by_kind"]["click"]["median"], 20.0);
        assert_eq!(out["by_kind"]["click"]["max"], 40.0);
        assert_eq!(out["by_kind"]["navigate"]["median"], 30.0);
        assert!(out["by_kind"]["type"].is_null());
        assert_eq!(out["no_change"], 1);
    }

    #[test]
    fn the_card_is_read_by_block() {
        let state = json!({"screen": {"props": {"card": {"blocks": [
            {"block": "switch", "switch": {"id": "account.described.region_input.input.flip_scroll", "on": true}},
            {"block": "choice", "label": "Theme", "options": [
                {"id": "account.appearance.theme.system", "selected": false},
                {"id": "account.appearance.theme.light", "selected": true}
            ]},
            {"block": "note", "text": "Could not save your input settings. Try again.", "tone": "error"}
        ]}}}});
        assert_eq!(
            switch_on(&state, "account.described.region_input.input.flip_scroll"),
            Some(true)
        );
        assert_eq!(
            switch_on(&state, "account.described.region_input.input.raw_mouse"),
            None
        );
        assert_eq!(
            option_selected(&state, "account.appearance.theme.light"),
            Some(true)
        );
        assert_eq!(
            option_selected(&state, "account.appearance.theme.system"),
            Some(false)
        );
        assert_eq!(
            notes(&state)[0],
            "Could not save your input settings. Try again."
        );
    }
}
