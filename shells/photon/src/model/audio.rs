//! The microphone and the sound output (U12): the rules, and the platform seam they read.
//!
//! **Microphone.** As in the web client (`SessionPage`'s `handleToggleMic`, `HudBar`'s mic
//! button): every launch negotiates a microphone channel when this Mac can capture, and every
//! session starts with it **off**; nothing is remembered between sessions. Turning it on asks
//! macOS for permission the first time (TCC, `AVCaptureDevice`): not determined asks, denied or
//! restricted says why and offers System Settings (Privacy & Security › Microphone), granted
//! toggles. The toggle is core's `SetMicrophone`; core opens the capture device only while it is
//! on (`media_gstreamer::microphone`), so the orange indicator follows the switch.
//!
//! **Sound output.** The web client has no output choice (a browser plays to the system's). Here
//! Account › Audio and the HUD's Controller & input section list this Mac's output devices
//! (CoreAudio, through core's device provider) and System default. The choice is kept on this
//! Mac, sent to the session as core's `SetAudioOutput`, and followed while it lasts: when the
//! chosen device disappears the stream plays through the system default and a toast says so; the
//! choice is kept, and used again when the device comes back.
//!
//! **Among other apps' sound.** On Android one app at a time has the audio focus
//! ([`has_sound_focus`]). While another one has it the stream is silent and goes on, and Controller &
//! input says so, with a button that asks for it. When it was taken for good a notice says so too
//! ([`SoundPlace`]).
//!
//! Nothing here is GPUI or a platform API: the platform supplies [`Audio`]; tests and the offline
//! stack supply [`FakeAudio`].

use quasar_client_core::sync::Mutex;
use std::sync::Arc;
use uuid::Uuid;

use crate::device::Form;

/// macOS's answer for the microphone (`AVAuthorizationStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum MicPermission {
    /// Never asked: the first enable shows the system's prompt.
    #[default]
    NotDetermined,
    Granted,
    /// The person said no (here or in System Settings).
    Denied,
    /// Not the person's to give (a configuration profile, Screen Time).
    Restricted,
}

impl MicPermission {
    pub fn name(self) -> &'static str {
        match self {
            MicPermission::NotDetermined => "not_determined",
            MicPermission::Granted => "granted",
            MicPermission::Denied => "denied",
            MicPermission::Restricted => "restricted",
        }
    }

    pub fn parse(name: &str) -> Option<MicPermission> {
        [
            MicPermission::NotDetermined,
            MicPermission::Granted,
            MicPermission::Denied,
            MicPermission::Restricted,
        ]
        .into_iter()
        .find(|permission| permission.name() == name.trim())
    }
}

/// One sound output this Mac offers.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct OutputDevice {
    /// The CoreAudio UID: what is kept and sent (`SetAudioOutput`); names collide.
    pub uid: String,
    pub name: String,
    /// The system routes to it now.
    pub is_default: bool,
}

/// Whether the host's sound is held silent (core's `HoldStreamAudio`): while the launch loader
/// covers the picture (`launching`: from Play until its handoff) and under the quick-switch
/// screen (`swapping`), so nothing the app plays there (Steam's startup sound) is heard. The web
/// client's `holdAudio` / `releaseAudio` (`SessionPage`, `sessionRuntime`). And while another app
/// has the sound (`place`). The only place that decides it, so core hears one answer: one reason
/// that ends does not end another's silence.
pub fn stream_audio_held(launching: bool, swapping: bool, place: SoundPlace) -> bool {
    launching || swapping || place != SoundPlace::Here
}

/// Where the stream's sound is, among the sounds of the system's other apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SoundPlace {
    /// Heard. Always so where the platform has no such rule ([`has_sound_focus`]).
    #[default]
    Here,
    /// Another app has it for a while (a call, an alarm, a voice chat). It comes back by itself.
    Away,
    /// Another app took it for good. It comes back when the person asks for it.
    Taken,
}

/// Whether the platform layer called `backend` (`platform::NAME`) hands the sound from app to app
/// and leaves the silence to the app that lost it. Nowhere else is a stream's sound ever away, so
/// nowhere else can its notice and its button show.
pub fn has_sound_focus(backend: &str) -> bool {
    backend == "android"
}

/// A stream, as the platform's audio follows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamSound {
    pub session: Option<Uuid>,
    /// core's launch number (`LaunchProgress::launch`): a resume is another stream, a drop that core
    /// recovers from is not.
    pub launch: u64,
    /// It plays now.
    pub playing: bool,
}

impl StreamSound {
    /// Which stream it is.
    pub fn key(&self) -> (Option<Uuid>, u64) {
        (self.session, self.launch)
    }
}

/// The notice when another app took the sound for good ([`SoundPlace::Taken`]), and after a press on
/// the button that did not bring it.
pub const TAKEN_TITLE: &str = "Another app took the sound";
pub const TAKEN_BODY: &str =
    "The game goes on without sound. To hear it again, open the session's \
                              menu, then Controller & input.";
/// Why there is no sound, in Controller & input.
pub const SOUND_ELSEWHERE: &str = "Another app has the sound. The game goes on without it.";
/// What the button beside it says.
pub const SOUND_HERE: &str = "Play the sound here";

/// Whether to tell core's player `want` for the host's sound: when `told` (what runtime
/// `runtime` was last told, by its identity) differs, a runtime never told anything counting as
/// told "not held"; and whenever a release is wanted while core still says held
/// (`core_held`), so a release core did not take is said again.
pub fn hold_to_send(told: Option<(u64, bool)>, runtime: u64, want: bool, core_held: bool) -> bool {
    let told = match told {
        Some((id, held)) if id == runtime => held,
        _ => false,
    };
    told != want || (!want && core_held)
}

/// The platform's audio: the microphone's permission and the output devices.
pub trait Audio: Send + Sync {
    /// Whether this build can capture at all (a media engine with a capture path). A launch
    /// negotiates a microphone only when it can.
    fn can_capture(&self) -> bool;
    /// The microphone permission now. Cheap; called on the UI thread.
    fn mic_permission(&self) -> MicPermission;
    /// Ask for it: the system's prompt, shown once ever. `done(granted)` runs on any thread.
    fn request_mic(&self, done: Box<dyn FnOnce(bool) + Send>);
    /// Open System Settings at Privacy & Security › Microphone.
    fn open_mic_settings(&self);
    /// The output devices now. May take tens of milliseconds: called off the UI thread.
    fn output_devices(&self) -> Vec<OutputDevice>;
    /// Whether Photon picks the output device itself (Account › Audio's Output picker). Where
    /// the system routes the sound (iOS, tvOS: Control Center, AirPlay) there is nothing to pick.
    fn picks_output(&self) -> bool {
        true
    }
    /// The platform layer this is, for [`has_sound_focus`].
    fn backend(&self) -> &'static str {
        crate::platform::NAME
    }
    /// The stream on screen now (`None`: none, or the app is off screen), and whether the app is in
    /// front. Called on every refresh where [`has_sound_focus`]. Where its sound is.
    fn follow_stream(&self, _: Option<StreamSound>, _in_front: bool, _now_ms: u64) -> SoundPlace {
        SoundPlace::Here
    }
    /// The person wants the sound here, while another app has it. Where it is now.
    fn take_sound_back(&self, _now_ms: u64) -> SoundPlace {
        SoundPlace::Here
    }
}

/// No audio (iOS and tvOS for now): nothing to capture, no device to pick.
pub struct NoAudio;

impl Audio for NoAudio {
    fn can_capture(&self) -> bool {
        false
    }
    fn mic_permission(&self) -> MicPermission {
        MicPermission::Restricted
    }
    fn request_mic(&self, done: Box<dyn FnOnce(bool) + Send>) {
        done(false);
    }
    fn open_mic_settings(&self) {}
    fn output_devices(&self) -> Vec<OutputDevice> {
        Vec::new()
    }
    fn picks_output(&self) -> bool {
        false
    }
}

// --- the microphone ------------------------------------------------------------------------

/// Why the microphone cannot be toggled when the session was launched without one.
pub fn mic_not_launched(form: Form) -> &'static str {
    crate::form_text!(
        form,
        "This session was launched without a microphone. To talk, end it and launch the game \
         again from {this}."
    )
}
/// macOS refused it: the person turned it off for Photon.
pub const MIC_DENIED: &str = "Microphone access is off for Photon. Turn it on in System Settings \
                              › Privacy & Security › Microphone.";
/// macOS refused it, and not on the person's say.
pub fn mic_restricted(form: Form) -> &'static str {
    crate::form_text!(
        form,
        "Microphone access is restricted on {this} (by a profile or Screen Time)."
    )
}
/// The capture device went away mid-session (core's `microphone_available`).
pub const MIC_NO_DEVICE: &str = "No microphone is connected.";
/// The prompt could not be shown: macOS left the permission undecided (an unbundled binary has
/// no usage description, so it never asks).
pub const MIC_CANNOT_ASK: &str = "macOS did not ask for the microphone. Run Photon from its app \
                                  bundle (Photon.app) to turn it on.";
/// The system's prompt is up.
pub const MIC_ASKING: &str = "Answer macOS's prompt to use the microphone.";
/// What the settings button says.
pub const OPEN_SETTINGS: &str = "Open System Settings";

/// What the microphone control is now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum MicState {
    Off,
    On,
    /// The system's prompt is up.
    Asking,
    Denied,
    Restricted,
    /// The session has no microphone channel.
    NotLaunched,
    /// The device went away.
    NoDevice,
}

impl MicState {
    /// The state from core's session and macOS's permission. `on` wins over a permission read
    /// later (a capture that is running is running); a denial is said only while it is off.
    pub fn of(
        negotiated: bool,
        available: bool,
        on: bool,
        permission: MicPermission,
        asking: bool,
    ) -> MicState {
        if !negotiated {
            return MicState::NotLaunched;
        }
        if on {
            return MicState::On;
        }
        if !available {
            return MicState::NoDevice;
        }
        if asking {
            return MicState::Asking;
        }
        match permission {
            MicPermission::Denied => MicState::Denied,
            MicPermission::Restricted => MicState::Restricted,
            MicPermission::NotDetermined | MicPermission::Granted => MicState::Off,
        }
    }

    /// Why it cannot simply be toggled, in `form`'s words; `None` when a press toggles it.
    pub fn reason(self, form: Form) -> Option<&'static str> {
        match self {
            MicState::Off | MicState::On => None,
            MicState::Asking => Some(MIC_ASKING),
            MicState::Denied => Some(MIC_DENIED),
            MicState::Restricted => Some(mic_restricted(form)),
            MicState::NotLaunched => Some(mic_not_launched(form)),
            MicState::NoDevice => Some(MIC_NO_DEVICE),
        }
    }

    /// The control takes a press: it toggles, or (denied) opens System Settings.
    pub fn pressable(self) -> bool {
        matches!(self, MicState::Off | MicState::On | MicState::Denied)
    }

    /// System Settings is offered: only the person's own refusal is theirs to undo there.
    pub fn offers_settings(self) -> bool {
        self == MicState::Denied
    }

    /// The control's label (its tooltip and accessibility label).
    pub fn label(self) -> &'static str {
        match self {
            MicState::On => "Microphone on — click to mute",
            MicState::Off => "Microphone off — click to talk",
            MicState::Asking => "Microphone: waiting for permission",
            MicState::Denied => "Microphone blocked — open System Settings",
            MicState::Restricted => "Microphone restricted",
            MicState::NotLaunched => "Microphone not available in this session",
            MicState::NoDevice => "No microphone connected",
        }
    }
}

/// What a press on the microphone does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicPress {
    /// Show the system's prompt; turn it on if the answer is yes.
    Ask,
    /// core's `SetMicrophone`.
    Set(bool),
    OpenSettings,
    /// Nothing can happen; say why.
    Refuse(&'static str),
}

/// A press on the microphone in `state`, with macOS's permission read now; refusals in `form`'s
/// words.
pub fn mic_press(state: MicState, permission: MicPermission, form: Form) -> MicPress {
    match state {
        MicState::On => MicPress::Set(false),
        MicState::Off => match permission {
            MicPermission::Granted => MicPress::Set(true),
            MicPermission::NotDetermined => MicPress::Ask,
            MicPermission::Denied => MicPress::OpenSettings,
            MicPermission::Restricted => MicPress::Refuse(mic_restricted(form)),
        },
        MicState::Denied => MicPress::OpenSettings,
        other => MicPress::Refuse(other.reason(form).unwrap_or_else(|| mic_not_launched(form))),
    }
}

// --- the sound output ------------------------------------------------------------------------

/// The output kept on this Mac: the device's UID, and its name for when it is not connected.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct SavedOutput {
    pub uid: String,
    pub name: String,
}

/// Where the sound goes now, from the choice and the devices present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effective {
    /// The system default: chosen, or nothing was listed to judge the choice by.
    SystemDefault,
    /// The chosen device, present.
    Device(String),
    /// The chosen device is not connected: the system default plays.
    Gone(SavedOutput),
}

impl Effective {
    /// The UID to send (`SetAudioOutput`): `None` is the system default.
    pub fn uid(&self) -> Option<String> {
        match self {
            Effective::Device(uid) => Some(uid.clone()),
            Effective::SystemDefault | Effective::Gone(_) => None,
        }
    }
}

/// Where the sound goes for `chosen` with `devices` listed. An empty list is no evidence (the
/// device provider answered nothing): the choice stands.
pub fn effective(chosen: Option<&SavedOutput>, devices: &[OutputDevice]) -> Effective {
    let Some(chosen) = chosen else {
        return Effective::SystemDefault;
    };
    if devices.is_empty() || devices.iter().any(|device| device.uid == chosen.uid) {
        return Effective::Device(chosen.uid.clone());
    }
    Effective::Gone(chosen.clone())
}

/// The toast's words when the chosen device goes.
pub fn gone_toast_title(name: &str) -> String {
    format!("{name} disconnected")
}

pub const GONE_TOAST_BODY: &str = "Sound is playing through the system default. Photon goes back \
                                   to it when it is connected again.";

/// An element id's slug for a device UID: lower case, anything but a letter or digit `-`.
/// `default` is System default's, so a device never takes it.
pub fn output_slug(uid: &str) -> String {
    let slug: String = uid
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    if slug == "default" {
        "device-default".to_owned()
    } else {
        slug
    }
}

/// One row of the output list: `None` is System default.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct OutputRow {
    pub uid: Option<String>,
    pub label: String,
    pub selected: bool,
    /// The chosen device, not connected now (listed so the choice reads as itself).
    pub missing: bool,
}

/// The output list: System default (naming the device it is now), each device present, and a
/// chosen device that is not connected, marked.
pub fn output_rows(chosen: Option<&SavedOutput>, devices: &[OutputDevice]) -> Vec<OutputRow> {
    let default_name = devices.iter().find(|device| device.is_default);
    let mut rows = vec![OutputRow {
        uid: None,
        label: match default_name {
            Some(device) => format!("System default ({})", device.name),
            None => "System default".to_owned(),
        },
        selected: chosen.is_none(),
        missing: false,
    }];
    rows.extend(devices.iter().map(|device| OutputRow {
        uid: Some(device.uid.clone()),
        label: device.name.clone(),
        selected: chosen.is_some_and(|c| c.uid == device.uid),
        missing: false,
    }));
    if let Effective::Gone(saved) = effective(chosen, devices) {
        rows.push(OutputRow {
            uid: Some(saved.uid),
            label: format!("{} (not connected)", saved.name),
            selected: true,
            missing: true,
        });
    }
    rows
}

/// A row's label in the HUD, where room is short: System default without the device it names.
pub fn short_label(row: &OutputRow) -> String {
    match row.uid {
        None => "System default".to_owned(),
        Some(_) => row.label.clone(),
    }
}

/// What the sound output says under its list, in `form`'s words.
pub fn output_note(chosen: Option<&SavedOutput>, devices: &[OutputDevice], form: Form) -> String {
    match effective(chosen, devices) {
        Effective::Gone(saved) => format!(
            "{} is not connected, so sound plays through the system default until it is.",
            saved.name
        ),
        _ => form.words(
            "Where a stream's sound plays. Kept on {this}; System default follows {os}'s own \
             choice.",
        ),
    }
}

// --- the fake ---------------------------------------------------------------------------------

/// The fake's devices at start: three outputs, the first the default.
pub fn fake_devices() -> Vec<OutputDevice> {
    vec![
        OutputDevice {
            uid: "fake-speakers".into(),
            name: "Fake Speakers".into(),
            is_default: true,
        },
        OutputDevice {
            uid: "fake-headphones".into(),
            name: "Fake Headphones".into(),
            is_default: false,
        },
        OutputDevice {
            uid: "fake-display-audio".into(),
            name: "Fake Display Audio".into(),
            is_default: false,
        },
    ]
}

/// What the fake answers, and what it was asked.
#[derive(Debug, Clone)]
pub struct FakeAudioState {
    pub can_capture: bool,
    pub permission: MicPermission,
    /// What the fake's prompt answers when asked.
    pub prompt_grants: bool,
    /// The prompt cannot be shown (an unbundled binary): asking answers no and decides nothing.
    pub prompt_unavailable: bool,
    pub devices: Vec<OutputDevice>,
    pub prompts: u32,
    pub settings_opened: u32,
    /// The platform layer it stands for.
    pub backend: &'static str,
    /// Where it says a stream's sound is.
    pub place: SoundPlace,
    /// What it was last told of the stream.
    pub followed: Option<StreamSound>,
    pub taken_back: u32,
}

impl Default for FakeAudioState {
    fn default() -> Self {
        FakeAudioState {
            can_capture: true,
            permission: MicPermission::NotDetermined,
            prompt_grants: true,
            prompt_unavailable: false,
            devices: fake_devices(),
            prompts: 0,
            settings_opened: 0,
            backend: crate::platform::NAME,
            place: SoundPlace::Here,
            followed: None,
            taken_back: 0,
        }
    }
}

/// A fake [`Audio`]: the model's tests, the snapshot fixtures and the offline stack
/// (`fake-engine`, where the pilot's `fake_audio` drives it). Never shows a real prompt.
#[derive(Clone, Default)]
pub struct FakeAudio {
    pub state: Arc<Mutex<FakeAudioState>>,
}

impl FakeAudio {
    pub fn with(state: FakeAudioState) -> FakeAudio {
        FakeAudio {
            state: Arc::new(Mutex::new(state)),
        }
    }

    pub fn edit(&self, edit: impl FnOnce(&mut FakeAudioState)) {
        if let Ok(mut state) = self.state.lock() {
            edit(&mut state);
        }
    }

    pub fn read(&self) -> FakeAudioState {
        self.state
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default()
    }
}

impl Audio for FakeAudio {
    fn can_capture(&self) -> bool {
        self.read().can_capture
    }
    fn mic_permission(&self) -> MicPermission {
        self.read().permission
    }
    fn request_mic(&self, done: Box<dyn FnOnce(bool) + Send>) {
        let mut granted = false;
        self.edit(|state| {
            state.prompts += 1;
            if state.permission == MicPermission::NotDetermined && !state.prompt_unavailable {
                state.permission = if state.prompt_grants {
                    MicPermission::Granted
                } else {
                    MicPermission::Denied
                };
            }
            granted = state.permission == MicPermission::Granted;
        });
        done(granted);
    }
    fn open_mic_settings(&self) {
        self.edit(|state| state.settings_opened += 1);
    }
    fn output_devices(&self) -> Vec<OutputDevice> {
        self.read().devices
    }
    fn backend(&self) -> &'static str {
        self.read().backend
    }
    fn follow_stream(&self, stream: Option<StreamSound>, _: bool, _: u64) -> SoundPlace {
        self.edit(|state| state.followed = stream);
        stream.map_or(SoundPlace::Here, |_| self.read().place)
    }
    fn take_sound_back(&self, _: u64) -> SoundPlace {
        self.edit(|state| state.taken_back += 1);
        self.read().place
    }
}

/// The offline stack's fake, once the app installed it, for the pilot's `fake_audio`.
#[cfg(feature = "fake-engine")]
pub fn installed_fake() -> &'static Mutex<Option<FakeAudio>> {
    static FAKE: Mutex<Option<FakeAudio>> = Mutex::new(None);
    &FAKE
}

#[cfg(test)]
#[path = "audio_tests.rs"]
mod tests;
