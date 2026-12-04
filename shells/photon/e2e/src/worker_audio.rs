//! The microphone and sound output scenarios (U12, offline only: they drive the app's fake audio
//! through the pilot's `fake_audio`, so no real TCC prompt is ever shown).
//!
//! - `audio`: Account › Audio lists the fake's three outputs; Fake Headphones is picked from the
//!   Output list and kept (`state.audio.chosen`). Then a session of the first app: the launch
//!   asked for a microphone (`mic: true` in the fake's log), the microphone starts off, the first
//!   press asks the (fake) prompt once and turns it on, the next turns it off. Ends the session.
//! - `audio-failures` `case`: `denied` (macOS has the microphone denied: the HUD says why, the
//!   button and Controller & input's Open System Settings open the pane, Stream › Microphone
//!   names it; nothing reaches core) and `device_removed` (the chosen output disappears: the
//!   sound falls back to the system default with a toast, the choice is kept, and it is used
//!   again when the device returns).

use super::*;

/// The fake's output the scenarios pick (`model::audio::fake_devices`).
const HEADPHONES_UID: &str = "fake-headphones";
const HEADPHONES: &str = "Fake Headphones";

impl Worker {
    /// The pilot's `fake_audio` with `args`.
    fn fake_audio(&mut self, run: &mut Run, args: Value) -> Result<Value, String> {
        let mut request = args;
        request["cmd"] = json!("fake_audio");
        let answer = self
            .pilot
            .request(request, Duration::from_secs(5))
            .map_err(|error| format!("fake_audio: {}", short(&error)));
        self.pump(run);
        answer
    }

    /// Poll `state` until `holds` or `within` passes; the last state either way.
    fn state_until(
        &mut self,
        run: &mut Run,
        within: Duration,
        holds: impl Fn(&Value) -> bool,
    ) -> Result<(bool, Value), String> {
        let deadline = Instant::now() + within;
        loop {
            let state = self.state(run)?;
            if holds(&state) {
                return Ok((true, state));
            }
            if Instant::now() >= deadline {
                return Ok((false, state));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The element listed with `label`, among ids starting with `prefix`.
    fn element_labelled(state: &Value, prefix: &str, label: &str) -> Option<String> {
        state["elements"].as_array()?.iter().find_map(|element| {
            let id = element["id"].as_str()?;
            (id.starts_with(prefix) && element["label"] == json!(label)).then(|| id.to_owned())
        })
    }

    /// Account › Audio, from wherever the frame is, with the fake's devices read.
    fn open_audio_section(&mut self, run: &mut Run, timeout: Duration) -> Result<Value, String> {
        self.wait_frame(run, timeout)?;
        let state = self.state(run)?;
        if state["screen"]["kind"] != json!("account") {
            self.library_act(run, json!({"kind": "navigate", "to": "account"}))?;
        }
        self.library_act(
            run,
            json!({"kind": "click", "target": "account.section.audio"}),
        )?;
        let (_, state) = self.state_until(run, Duration::from_secs(5), |state| {
            state["audio"]["devices"]
                .as_array()
                .is_some_and(|devices| devices.len() >= 3)
        })?;
        Ok(state)
    }

    /// Pick `label` from Account › Audio's Output list.
    fn pick_output(&mut self, run: &mut Run, label: &str) -> Result<Value, String> {
        let state = self.library_act(
            run,
            json!({"kind": "click", "target": "account.audio.output"}),
        )?;
        let row = Self::element_labelled(&state, "account.pick.", label)
            .ok_or_else(|| format!("the Output list has no \"{label}\""))?;
        self.library_act(run, json!({"kind": "click", "target": row}))
    }

    /// A session of the first app, playing, with its HUD's bar summoned (input released).
    fn play_with_hud(&mut self, run: &mut Run) -> Result<Value, String> {
        let state = self.state(run)?;
        if state["phase"] != json!("playing") {
            let (app_id, _) = self.launchable(run, "first")?;
            self.act(run, json!({"kind": "play", "app_id": app_id}))?;
            if !self.wait_playing(run, Duration::from_secs(60))? {
                return Err("the session never played".into());
            }
        }
        let state = self.state(run)?;
        let level = state["screen"]["props"]["hud"]["level"]
            .as_str()
            .unwrap_or("hidden");
        if level != "bar" && level != "shelf" {
            self.act(run, json!({"kind": "hud"}))?;
        }
        let (_, state) = self.state_until(run, Duration::from_secs(3), |state| {
            matches!(
                state["screen"]["props"]["hud"]["level"].as_str(),
                Some("bar" | "shelf")
            )
        })?;
        Ok(state)
    }

    fn mic_state(state: &Value) -> String {
        state["screen"]["props"]["hud"]["mic"]["state"]
            .as_str()
            .unwrap_or("")
            .to_owned()
    }

    fn fake_count(state: &Value, key: &str) -> u64 {
        state["audio"]["fake"][key].as_u64().unwrap_or(0)
    }

    pub(super) fn audio(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 30.0));
        self.fake_audio(
            run,
            json!({"mic": "not_determined", "prompt_grants": true, "restore": true}),
        )?;

        // 1. Account › Audio: the outputs, and Fake Headphones picked and kept.
        let state = self.open_audio_section(run, timeout)?;
        let devices = state["audio"]["devices"].clone();
        run.criterion(
            "outputs_listed",
            Some(devices.as_array().is_some_and(|list| list.len() == 3)),
            devices,
            json!("the fake's three outputs"),
        );
        self.settled_shot(run, "01-account-audio");
        let state = self.pick_output(run, HEADPHONES)?;
        run.criterion(
            "output_chosen_in_account",
            Some(state["audio"]["chosen"]["uid"] == json!(HEADPHONES_UID)),
            state["audio"]["chosen"].clone(),
            json!({"uid": HEADPHONES_UID}),
        );
        self.settled_shot(run, "02-output-chosen");

        // 2. A session: negotiated, off at the start.
        let state = self.play_with_hud(run)?;
        let posts = self
            .logged_bodies("POST", "/v1/sessions")
            .unwrap_or_default();
        run.criterion(
            "launch_asked_for_a_microphone",
            Some(posts.last().is_some_and(|body| body["mic"] == json!(true))),
            json!(posts.last()),
            json!({"mic": true}),
        );
        run.criterion(
            "mic_off_at_start",
            Some(Self::mic_state(&state) == "off"),
            json!(Self::mic_state(&state)),
            json!("off"),
        );
        run.criterion(
            "output_sent_to_the_session",
            Some(state["audio"]["effective"]["uid"] == json!(HEADPHONES_UID)),
            state["audio"]["effective"].clone(),
            json!({"kind": "device", "uid": HEADPHONES_UID}),
        );
        self.settled_shot(run, "03-hud-mic-off");

        // 3. The first press asks (the fake grants) and turns it on; the next turns it off.
        self.act(run, json!({"kind": "click", "target": "hud.mic"}))?;
        let (on, state) = self.state_until(run, Duration::from_secs(5), |state| {
            Self::mic_state(state) == "on"
        })?;
        run.criterion(
            "mic_on_after_the_prompt",
            Some(on),
            json!(Self::mic_state(&state)),
            json!("on"),
        );
        run.criterion(
            "prompted_once",
            Some(Self::fake_count(&state, "prompts") == 1),
            state["audio"]["fake"].clone(),
            json!({"prompts": 1}),
        );
        self.settled_shot(run, "04-hud-mic-on");
        self.act(run, json!({"kind": "click", "target": "hud.mic"}))?;
        let (off, state) = self.state_until(run, Duration::from_secs(5), |state| {
            Self::mic_state(state) == "off"
        })?;
        run.criterion(
            "mic_off_again_without_asking",
            Some(off && Self::fake_count(&state, "prompts") == 1),
            json!({"mic": Self::mic_state(&state), "fake": state["audio"]["fake"]}),
            json!({"mic": "off", "prompts": 1}),
        );

        // 4. Back to the library; the output back to System default for the scenarios after.
        self.back_to_library(run)?;
        self.open_audio_section(run, timeout)?;
        let state = self.pick_output(run, "System default (Fake Speakers)")?;
        run.criterion(
            "output_back_to_system_default",
            Some(state["audio"]["chosen"].is_null()),
            state["audio"]["chosen"].clone(),
            Value::Null,
        );
        self.back_to_library(run)?;
        Ok(())
    }

    pub(super) fn audio_failures(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 30.0));
        match entry.text("case").unwrap_or("") {
            "denied" => self.audio_denied(run),
            "device_removed" => self.audio_device_removed(run, timeout),
            other => Err(format!("unknown audio-failures case \"{other}\"")),
        }
    }

    fn audio_denied(&mut self, run: &mut Run) -> Result<(), String> {
        self.fake_audio(run, json!({"mic": "denied", "restore": true}))?;
        let state = self.play_with_hud(run)?;
        let mic = state["screen"]["props"]["hud"]["mic"].clone();
        run.criterion(
            "denied_reason_shown",
            Some(
                mic["state"] == json!("denied")
                    && mic["unavailable"]
                        .as_str()
                        .is_some_and(|why| why.contains("System Settings")),
            ),
            mic,
            json!({"state": "denied", "unavailable": "… System Settings …"}),
        );
        let menu = state["menus"]
            .as_array()
            .and_then(|menus| menus.iter().find(|menu| menu["menu"] == json!("Stream")))
            .and_then(|menu| menu["items"].as_array())
            .and_then(|items| {
                items.iter().find(|item| {
                    item["name"]
                        .as_str()
                        .is_some_and(|name| name.starts_with("Microphone"))
                })
            })
            .cloned();
        run.criterion(
            "menu_names_the_reason",
            Some(menu.as_ref().is_some_and(|item| {
                item["name"]
                    .as_str()
                    .is_some_and(|name| name.contains("System Settings"))
                    && item["enabled"] == json!(true)
            })),
            json!(menu),
            json!("Stream › Microphone Blocked: Open System Settings…, enabled"),
        );
        self.settled_shot(run, "01-hud-mic-denied");

        let before = Self::fake_count(&state, "settings_opened");
        self.act(run, json!({"kind": "click", "target": "hud.mic"}))?;
        let state = self.state(run)?;
        run.criterion(
            "button_opens_system_settings",
            Some(Self::fake_count(&state, "settings_opened") == before + 1),
            state["audio"]["fake"].clone(),
            json!({"settings_opened": before + 1}),
        );
        let state = self.library_act(run, json!({"kind": "click", "target": "hud.tab.input"}))?;
        let offered = state["elements"].as_array().is_some_and(|elements| {
            elements
                .iter()
                .any(|e| e["id"] == json!("hud.mic.settings") && e["enabled"] == json!(true))
        });
        run.criterion(
            "settings_offered_in_input",
            Some(offered),
            json!(offered),
            json!("hud.mic.settings listed, enabled"),
        );
        self.settled_shot(run, "02-hud-input-denied");
        if offered {
            self.act(run, json!({"kind": "click", "target": "hud.mic.settings"}))?;
            let state = self.state(run)?;
            run.criterion(
                "input_button_opens_system_settings",
                Some(Self::fake_count(&state, "settings_opened") == before + 2),
                state["audio"]["fake"].clone(),
                json!({"settings_opened": before + 2}),
            );
        }
        let posts = self
            .logged_bodies("POST", "/v1/sessions")
            .unwrap_or_default();
        let state = self.state(run)?;
        run.criterion(
            "nothing_sent_to_core",
            Some(Self::mic_state(&state) == "denied" && Self::fake_count(&state, "prompts") == 0),
            json!({"mic": Self::mic_state(&state), "fake": state["audio"]["fake"], "launches": posts.len()}),
            json!({"mic": "denied", "prompts": 0}),
        );
        self.back_to_library(run)?;
        self.fake_audio(run, json!({"mic": "granted"}))?;
        Ok(())
    }

    fn audio_device_removed(&mut self, run: &mut Run, timeout: Duration) -> Result<(), String> {
        self.fake_audio(run, json!({"restore": true}))?;
        self.open_audio_section(run, timeout)?;
        let state = self.pick_output(run, HEADPHONES)?;
        run.criterion(
            "output_chosen",
            Some(state["audio"]["chosen"]["uid"] == json!(HEADPHONES_UID)),
            state["audio"]["chosen"].clone(),
            json!({"uid": HEADPHONES_UID}),
        );

        // Unplugged: the next device read (every 2 s on this page) falls back, with a toast.
        self.fake_audio(run, json!({"remove": HEADPHONES_UID}))?;
        let title = format!("{HEADPHONES} disconnected");
        let (toast, state) = self.state_until(run, Duration::from_secs(6), |state| {
            state["screen"]["props"]["toast"]["title"] == json!(title)
        })?;
        run.criterion(
            "toast_shown",
            Some(toast),
            state["screen"]["props"]["toast"].clone(),
            json!({"title": title}),
        );
        self.shot(run, "01-device-removed-toast");
        run.criterion(
            "falls_back_to_system_default",
            Some(state["audio"]["effective"]["kind"] == json!("gone")),
            state["audio"]["effective"].clone(),
            json!({"kind": "gone"}),
        );
        run.criterion(
            "choice_kept",
            Some(state["audio"]["chosen"]["uid"] == json!(HEADPHONES_UID)),
            state["audio"]["chosen"].clone(),
            json!({"uid": HEADPHONES_UID}),
        );

        // Plugged back in: used again.
        self.fake_audio(run, json!({"restore": true}))?;
        let (back, state) = self.state_until(run, Duration::from_secs(6), |state| {
            state["audio"]["effective"]["kind"] == json!("device")
        })?;
        run.criterion(
            "used_again_when_back",
            Some(back && state["audio"]["effective"]["uid"] == json!(HEADPHONES_UID)),
            state["audio"]["effective"].clone(),
            json!({"kind": "device", "uid": HEADPHONES_UID}),
        );
        self.pick_output(run, "System default (Fake Speakers)")?;
        self.back_to_library(run)?;
        Ok(())
    }
}
