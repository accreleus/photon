//! The microphone and the sound output on the app model (U12): the permission flow around core's
//! `SetMicrophone`, the device list, the output kept on this Mac and sent to each session as
//! core's `SetAudioOutput`, and the toast when the chosen device goes. The rules are
//! `model::audio`'s.

use std::sync::Arc;

use quasar_client_core::player::{ActiveSession, PlaybackPhase, PlayerAction, PlayerState};
use uuid::Uuid;

use super::audio::{
    self, Audio, Effective, MicPermission, MicPress, MicState, OutputDevice, OutputRow,
    SavedOutput, SoundPlace, StreamSound,
};
use super::hud::{HudTab, SWITCH_PROBLEM_MS};
use super::loader::{Toast, ToastVariant, TOAST_MS};
use super::{AppModel, Event, FocusTarget};
use crate::elements;
use crate::epoch::Tagged;

/// How often the output devices are read while anything shows or uses them.
pub const DEVICE_POLL_MS: u64 = 2_000;

/// The longest the microphone shows the state a press asked for before core says it is in
/// effect. Past it the control shows core's state again: the switch did not happen.
pub const MIC_SWITCH_MS: u64 = 3_000;

/// The audio state on the model.
#[derive(Default)]
pub(super) struct AudioUi {
    /// The devices last read.
    pub(super) devices: Vec<OutputDevice>,
    /// A read has come back at least once.
    devices_read: bool,
    /// A read is out.
    reading: bool,
    /// When the next read is due (model clock).
    due_ms: u64,
    /// The output kept on this Mac (`None`: System default).
    pub(super) chosen: Option<SavedOutput>,
    /// What was last sent to which engine (`SetAudioOutput`).
    applied: Option<Applied>,
    /// The chosen device's disappearance was said (its UID); said again only after it returns.
    gone_said: Option<String>,
    /// The chosen device was present in a list this run (its UID): only then is its going news.
    /// A device kept from an earlier run and not connected at launch falls back quietly.
    chosen_seen: Option<String>,
    /// The device-removed toast and when it goes (model clock).
    toast: Option<(Toast, u64)>,
    /// The system's prompt is up.
    asking: bool,
    /// A grant answering the prompt turns the microphone on (the press asked for it).
    enable_on_grant: bool,
    /// macOS's permission, as last read.
    permission: MicPermission,
    /// The session the microphone flow belongs to; another starts afresh.
    session: Option<Uuid>,
    /// A `SetMicrophone` sent and not yet in effect: the session, the state asked for and when
    /// (model clock). The control shows it at once (CF-3): core says the engine opened or
    /// closed the device only on its next heartbeat, up to half a second later. Only for a
    /// session with an id: one without could not be told from the next.
    switching: Option<(Uuid, bool, u64)>,
    /// Where the stream's sound is, among other apps' (Android).
    place: SoundPlace,
    /// The app is off screen: no sound is asked for.
    pub(super) off_screen: bool,
}

impl AppModel {
    pub(super) fn audio_platform(&self) -> &Arc<dyn Audio> {
        &self.audio_platform
    }

    /// The output kept on this Mac, as preferences read it.
    pub(super) fn set_saved_output(&mut self, saved: Option<SavedOutput>) {
        self.audio.chosen = saved;
    }

    // --- among other apps' sound --------------------------------------------------------------

    pub(super) fn sound_place(&self) -> SoundPlace {
        self.audio.place
    }

    /// The refresh: tell the platform which stream is on screen, and take in where its sound is.
    /// Before what holds the sound is followed (`follow_stream_audio`). Returns whether it moved.
    pub(super) fn follow_sound_place(&mut self, state: &PlayerState) -> bool {
        if !audio::has_sound_focus(self.audio_platform.backend()) {
            return false;
        }
        let session = state.session_on_screen();
        let stream = session
            .filter(|session| !self.audio.off_screen && session.phase != PlaybackPhase::Stopping)
            .map(|session| StreamSound {
                session: session.id,
                launch: session.progress.launch,
                playing: session.phase == PlaybackPhase::Playing,
            });
        let said = self
            .audio_platform
            .follow_stream(stream, self.window_key, self.now_ms());
        // On its way out, and given back already: what was silent stays so to its end.
        let ending = stream.is_none() && session.is_some();
        self.sound_is(if ending { self.audio.place } else { said })
    }

    /// The sound is at `place`: the notice comes with a loss for good, and goes when the sound is here.
    fn sound_is(&mut self, place: SoundPlace) -> bool {
        let before = std::mem::replace(&mut self.audio.place, place);
        if before == place {
            return false;
        }
        if place == SoundPlace::Taken {
            self.say_sound_taken();
        } else if place == SoundPlace::Here
            && matches!(&self.audio.toast, Some((toast, _)) if toast.title == audio::TAKEN_TITLE)
        {
            self.audio.toast = None;
        }
        true
    }

    fn say_sound_taken(&mut self) {
        self.audio.toast = Some((
            Toast {
                variant: ToastVariant::Info,
                title: audio::TAKEN_TITLE.to_owned(),
                body: audio::TAKEN_BODY.to_owned(),
                action: None,
                detail: None,
            },
            self.now_ms() + SWITCH_PROBLEM_MS,
        ));
    }

    /// The runtime goes, and its stream with it.
    pub(super) fn forget_sound_place(&mut self) {
        if audio::has_sound_focus(self.audio_platform.backend()) {
            self.audio_platform
                .follow_stream(None, self.window_key, self.now_ms());
            self.sound_is(SoundPlace::Here);
        }
    }

    /// Play the sound here. If it did not come, the notice says so again; if it did, the next refresh
    /// lets it out. The button goes then, so the focus moves to its section's.
    pub(super) fn take_sound_back(&mut self) {
        if self.audio_platform.take_sound_back(self.now_ms()) != SoundPlace::Here {
            self.say_sound_taken();
        }
        self.want_focus = Some(FocusTarget::Element(elements::hud_tab(HudTab::Input)));
    }

    // --- the microphone ----------------------------------------------------------------------

    /// The microphone's state for `session`, macOS's permission read now.
    pub(super) fn mic_state(&self, session: &ActiveSession) -> MicState {
        let negotiated = session
            .stream
            .as_ref()
            .is_some_and(|stream| stream.microphone_granted);
        MicState::of(
            negotiated,
            session.microphone_available,
            session.microphone,
            self.audio_platform.mic_permission(),
            self.audio.asking && self.audio.session == session.id,
        )
    }

    /// macOS's microphone permission now.
    pub fn mic_permission(&self) -> MicPermission {
        self.audio_platform.mic_permission()
    }

    /// The state a press asked for and core has not reached yet, for `session`; `None` when
    /// nothing is switching (or the switch timed out, [`MIC_SWITCH_MS`]).
    pub(super) fn mic_pending(&self, session: &ActiveSession) -> Option<bool> {
        let (id, on, since) = self.audio.switching?;
        (session.id == Some(id)
            && on != session.microphone
            && self.now_ms().saturating_sub(since) < MIC_SWITCH_MS)
            .then_some(on)
    }

    /// The microphone's state for the session on screen, if any.
    pub fn mic_on_screen(&self) -> Option<MicState> {
        let runtime = self.runtime()?;
        let state = runtime.snapshot().state;
        let session = state.session_on_screen()?;
        Some(self.mic_state(session))
    }

    /// A press on the microphone (the HUD's button, the Stream menu's item, the pilot): toggle,
    /// ask macOS first, or open System Settings when the person refused it.
    pub(super) fn mic_press(&mut self, session: &ActiveSession) -> Result<(), String> {
        // A press while a switch is on its way acts on the state the control shows.
        let state = match self.mic_pending(session) {
            Some(true) => MicState::On,
            Some(false) => MicState::Off,
            None => self.mic_state(session),
        };
        let permission = self.audio_platform.mic_permission();
        self.audio.permission = permission;
        match audio::mic_press(state, permission, self.form()) {
            MicPress::Set(on) => self.send_mic(on),
            MicPress::Ask => {
                self.audio.asking = true;
                self.audio.enable_on_grant = true;
                self.audio.session = session.id;
                let sender = self.event_sender.clone();
                self.audio_platform.request_mic(Box::new(move |granted| {
                    let _ = sender.send(Tagged::Local(Event::MicAnswered(granted)));
                }));
                Ok(())
            }
            MicPress::OpenSettings => {
                self.audio_platform.open_mic_settings();
                Ok(())
            }
            MicPress::Refuse(why) => Err(why.to_owned()),
        }
    }

    /// Open System Settings at the microphone's privacy pane (the HUD's and Account's button).
    pub(super) fn open_mic_settings(&mut self) {
        self.audio_platform.open_mic_settings();
    }

    fn send_mic(&mut self, on: bool) -> Result<(), String> {
        let runtime = self.runtime().ok_or("no runtime")?;
        runtime.dispatch(PlayerAction::SetMicrophone {
            enabled: on,
            device_id: None,
        });
        let session = runtime
            .snapshot()
            .state
            .session_on_screen()
            .and_then(|session| session.id);
        self.audio.switching = session.map(|id| (id, on, self.now_ms()));
        if self.audio.switching.is_some() {
            // Cleared at the deadline even when nothing else wakes the model.
            let sender = self.event_sender.clone();
            self.host.after(
                quasar_client_core::timing::Duration::from_millis(MIC_SWITCH_MS),
                Box::new(move || {
                    let _ = sender.send(Tagged::Local(Event::MicSwitchDue));
                }),
            );
        }
        Ok(())
    }

    /// The system's prompt was answered. A grant turns the microphone on for the session the
    /// press was made in, if it is still the one playing; a refusal leaves it off and the HUD
    /// says why.
    pub(super) fn mic_answered(&mut self, granted: bool) -> bool {
        self.audio.asking = false;
        self.audio.permission = self.audio_platform.mic_permission();
        let enable = std::mem::take(&mut self.audio.enable_on_grant);
        if !granted && self.audio.permission == MicPermission::NotDetermined {
            // No answer at all: the prompt was never shown. Say so rather than stay off silently.
            self.hud.notice = Some(audio::MIC_CANNOT_ASK.to_owned());
        }
        if !(granted && enable) {
            return true;
        }
        let Some(runtime) = self.runtime() else {
            return true;
        };
        let state = runtime.snapshot().state;
        let same = state
            .session_on_screen()
            .is_some_and(|session| session.id == self.audio.session && !session.microphone);
        if same {
            let _ = self.send_mic(true);
        }
        true
    }

    // --- the sound output --------------------------------------------------------------------

    /// Where the sound goes now.
    pub fn audio_effective(&self) -> Effective {
        audio::effective(self.audio.chosen.as_ref(), &self.audio.devices)
    }

    /// The output list (Account › Audio, the HUD).
    pub fn output_rows(&self) -> Vec<OutputRow> {
        audio::output_rows(self.audio.chosen.as_ref(), &self.audio.devices)
    }

    /// The words under the output list.
    pub fn output_note(&self) -> String {
        audio::output_note(self.audio.chosen.as_ref(), &self.audio.devices, self.form())
    }

    /// The output kept on this Mac.
    pub fn chosen_output(&self) -> Option<&SavedOutput> {
        self.audio.chosen.as_ref()
    }

    /// The devices last read.
    pub fn output_devices(&self) -> &[OutputDevice] {
        &self.audio.devices
    }

    /// Choose where the sound goes: a device by its UID, or `None` for System default. Kept on
    /// this Mac and sent to the session now, if one plays.
    pub(super) fn choose_output(&mut self, uid: Option<&str>) -> Result<(), String> {
        let chosen = match uid {
            None => None,
            Some(uid) => {
                let name = self
                    .audio
                    .devices
                    .iter()
                    .find(|device| device.uid == uid)
                    .map(|device| device.name.clone())
                    .or_else(|| {
                        self.audio
                            .chosen
                            .as_ref()
                            .filter(|saved| saved.uid == uid)
                            .map(|saved| saved.name.clone())
                    })
                    .ok_or_else(|| format!("no output device \"{uid}\""))?;
                Some(SavedOutput {
                    uid: uid.to_owned(),
                    name,
                })
            }
        };
        self.audio.chosen = chosen;
        self.audio.gone_said = None;
        // Picked from the list, so present now.
        self.audio.chosen_seen = self.audio.chosen.as_ref().map(|chosen| chosen.uid.clone());
        self.save_local_prefs();
        self.apply_output();
        Ok(())
    }

    /// The output row whose element slug is `slug` (`default` is System default).
    pub(super) fn output_by_slug(&self, slug: &str) -> Option<Option<String>> {
        if slug == "default" {
            return Some(None);
        }
        self.output_rows()
            .into_iter()
            .filter_map(|row| row.uid)
            .find(|uid| audio::output_slug(uid) == slug)
            .map(Some)
    }

    /// The device list came back: keep it, and act on the chosen device going or coming back.
    pub(super) fn audio_devices_read(&mut self, devices: Vec<OutputDevice>) -> bool {
        self.audio.reading = false;
        let changed = !self.audio.devices_read || devices != self.audio.devices;
        self.audio.devices = devices;
        self.audio.devices_read = true;
        match self.audio_effective() {
            Effective::Gone(saved) => {
                let was_here = self.audio.chosen_seen.as_deref() == Some(saved.uid.as_str());
                if !was_here {
                    // Never connected this run: the system default plays, and nothing went.
                    self.audio.gone_said = Some(saved.uid.clone());
                } else if self.audio.gone_said.as_deref() != Some(saved.uid.as_str()) {
                    self.audio.gone_said = Some(saved.uid.clone());
                    crate::log_line!(
                        "photon: audio output {} is gone; playing through the system default",
                        saved.uid
                    );
                    self.audio.toast = Some((
                        Toast {
                            variant: ToastVariant::Info,
                            title: audio::gone_toast_title(&saved.name),
                            body: audio::GONE_TOAST_BODY.to_owned(),
                            action: None,
                            detail: None,
                        },
                        self.now_ms() + TOAST_MS,
                    ));
                }
            }
            Effective::Device(uid) => {
                self.audio.gone_said = None;
                if self.audio.devices.iter().any(|device| device.uid == uid) {
                    self.audio.chosen_seen = Some(uid);
                }
            }
            Effective::SystemDefault => self.audio.gone_said = None,
        }
        self.apply_output();
        changed || self.audio.toast.is_some()
    }

    /// The device-removed toast, while it shows.
    pub(super) fn audio_toast(&self) -> Option<&Toast> {
        self.audio
            .toast
            .as_ref()
            .filter(|(_, until)| self.now_ms() < *until)
            .map(|(toast, _)| toast)
    }

    /// The toast's close.
    pub(super) fn dismiss_audio_toast(&mut self) -> bool {
        self.audio.toast.take().is_some()
    }

    /// The system's media services were reset (iOS, tvOS: `AVAudioSession`'s
    /// `mediaServicesWereResetNotification`, after the host has set its audio session up again).
    /// Every audio object made before it is dead, the live stream's sink included: the output is
    /// sent again, which makes the engine build a new sink on the current audio session (core's
    /// `SetAudioOutput` replaces the sink whatever it names). Nothing without a live session.
    /// Returns whether it was sent.
    pub fn audio_services_reset(&mut self) -> bool {
        let Some(runtime) = self.runtime() else {
            return false;
        };
        let live = runtime
            .snapshot()
            .state
            .session_on_screen()
            .is_some_and(|session| !session.phase.is_terminal());
        if live {
            runtime.dispatch(PlayerAction::SetAudioOutput {
                device_uid: self.audio_effective().uid(),
            });
        }
        live
    }

    /// Send the effective output to the engine playing, once per change. Keyed on the session
    /// *and* its launch number: a resume or a takeover taken back is a new engine with no output
    /// set. And an engine that confirmed the output (core's published `audio_output`) and then
    /// reports something else while the device is still there was rebuilt under the same launch
    /// (a rejoin): sent again. An engine never told anything plays the system default already.
    fn apply_output(&mut self) {
        let Some(runtime) = self.runtime() else {
            return;
        };
        let state = runtime.snapshot().state;
        let Some((session, launch, published)) = state
            .session_on_screen()
            .filter(|session| session.phase == PlaybackPhase::Playing)
            .and_then(|session| {
                Some((
                    session.id?,
                    session.progress.launch,
                    session.audio_output.clone(),
                ))
            })
        else {
            return;
        };
        let want = self.audio_effective().uid();
        if want.is_some() && !self.audio.devices_read {
            // Not yet known to be connected: a kept device that is gone would only cost the
            // engine a failed open. The first read (moments away) decides.
            return;
        }
        let resend = match &mut self.audio.applied {
            Some(applied) if applied.session == session && applied.launch == launch => {
                if applied.uid != want {
                    true
                } else if published == want {
                    applied.confirmed = true;
                    false
                } else {
                    // Confirmed once, lost since: the engine was rebuilt without it.
                    applied.confirmed
                }
            }
            // A new engine: only a device needs saying.
            _ => want.is_some(),
        };
        if resend {
            runtime.dispatch(PlayerAction::SetAudioOutput {
                device_uid: want.clone(),
            });
        }
        let confirmed = !resend && published == want;
        if resend
            || self
                .audio
                .applied
                .as_ref()
                .is_none_or(|applied| applied.session != session || applied.launch != launch)
        {
            self.audio.applied = Some(Applied {
                session,
                launch,
                uid: want,
                confirmed,
            });
        }
    }

    /// A switch core has reached, one for a session no longer on screen, or one that timed out:
    /// the control shows core's state again. Returns whether that changed what it shows.
    fn settle_mic_switch(&mut self, state: &PlayerState) -> bool {
        let Some((id, on, since)) = self.audio.switching else {
            return false;
        };
        let reached = state
            .session_on_screen()
            .is_none_or(|session| session.id != Some(id) || session.microphone == on);
        if reached || self.now_ms().saturating_sub(since) >= MIC_SWITCH_MS {
            self.audio.switching = None;
            return true;
        }
        false
    }

    /// [`Event::MicSwitchDue`]: a switch's deadline (an earlier switch's, if a later one is still
    /// within its own time: it stays).
    pub(super) fn mic_switch_due(&mut self) -> bool {
        let Some(runtime) = self.runtime() else {
            return std::mem::take(&mut self.audio.switching).is_some();
        };
        let state = runtime.snapshot().state;
        self.settle_mic_switch(&state)
    }

    /// The refresh: read the devices every [`DEVICE_POLL_MS`] while anything shows or uses them,
    /// send the output to a session that has just started playing, and let the toast go.
    pub(super) fn audio_tick(&mut self, state: &PlayerState) -> bool {
        let now = self.now_ms();
        let mut changed = false;
        if self
            .audio
            .toast
            .as_ref()
            .is_some_and(|(_, until)| now >= *until)
        {
            self.audio.toast = None;
            changed = true;
        }
        changed |= self.settle_mic_switch(state);
        let playing = playing_session(state);
        if playing != self.audio.session && !self.audio.asking {
            // Another session: the microphone flow starts again (every session starts off).
            self.audio.session = playing;
            self.audio.enable_on_grant = false;
        }
        if playing.is_some() {
            self.apply_output();
        }
        let wanted = playing.is_some() || self.audio_section_shown() || self.hud_input_shown();
        if (wanted || !self.audio.devices_read) && !self.audio.reading && now >= self.audio.due_ms {
            self.audio.reading = true;
            self.audio.due_ms = now + DEVICE_POLL_MS;
            let platform = Arc::clone(&self.audio_platform);
            let sender = self.event_sender.clone();
            self.host.background(Box::new(move || {
                // The first permission read loads AVFoundation and asks TCC (about 10 ms on a
                // Mac mini, CF-3): made here, off the UI thread, so the reads the HUD and a
                // press make on it later answer from the process's cache (microseconds).
                let _ = platform.mic_permission();
                let devices = platform.output_devices();
                let _ = sender.send(Tagged::Local(Event::AudioDevices(devices)));
            }));
        }
        changed
    }
}

/// What was sent to which engine, and whether core has said it is in effect.
#[derive(Debug, Clone)]
struct Applied {
    session: Uuid,
    /// core's launch number (`LaunchProgress::launch`): a resume is a new engine.
    launch: u64,
    uid: Option<String>,
    /// core's published `audio_output` has matched `uid` since it was sent.
    confirmed: bool,
}

/// The session playing now, by id.
fn playing_session(state: &PlayerState) -> Option<Uuid> {
    state
        .session_on_screen()
        .filter(|session| session.phase == PlaybackPhase::Playing)
        .and_then(|session| session.id)
}
