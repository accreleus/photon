//! This machine's audio for the model (`photon::model::audio`), the twin of `macos::mac_audio`:
//! the output and input devices through core's device provider (GStreamer's `DeviceMonitor`,
//! `Audio/Sink` and `Audio/Source`, answered by PipeWire's provider or PulseAudio's), so the ids
//! listed are the ones core's sink takes (`SetAudioOutput`: `pulsesink`'s `device`, or
//! `pipewiresink`'s `target-object`).
//!
//! **No microphone permission.** A Linux desktop has no per-app capture prompt like macOS's TCC:
//! an unsandboxed process may open any PipeWire or PulseAudio source, so the permission is always
//! granted and nothing is ever asked. (A Flatpak build would need the `--socket=pulseaudio`
//! permission, or the camera portal's PipeWire equivalent, decided at install time, not here.)
//! Muting or blocking the microphone is the desktop's mixer's business, and core says when no
//! capture device is present (`microphone_available`).
//!
//! **The microphone device.** Core captures from the system's default source (its
//! `microphone-source`), as on macOS; [`LinuxAudio::input_devices`] lists the others for the log
//! and the tests. The model offers no input picker on any platform yet.
//!
//! The offline stack (`fake-engine`) never builds this: it uses `model::audio::FakeAudio`.

use crate::model::audio::{Audio, MicPermission, OutputDevice};
use quasar_client_core::ffi_media::FfiAudioDevice;

pub struct LinuxAudio;

impl LinuxAudio {
    /// The capture devices now (core's `Audio/Source` list, the monitors of outputs left out:
    /// a sink's monitor is not a microphone). May take tens of milliseconds.
    pub fn input_devices(&self) -> Vec<OutputDevice> {
        devices(quasar_client_core::ffi_media::list_audio_input_devices())
            .into_iter()
            .filter(|device| !device.uid.ends_with(".monitor"))
            .collect()
    }
}

/// Core's records as the model's, each id once: with both PipeWire's and PulseAudio's providers
/// installed one device can be listed twice under the same id, and the first is kept.
fn devices(listed: Vec<FfiAudioDevice>) -> Vec<OutputDevice> {
    let mut seen = std::collections::HashSet::new();
    listed
        .into_iter()
        .filter(|device| seen.insert(device.uid.clone()))
        .map(|device| OutputDevice {
            uid: device.uid,
            name: device.name,
            is_default: device.is_default,
        })
        .collect()
}

impl Audio for LinuxAudio {
    /// Core's GStreamer engine has a capture branch (`pulsesrc` or `pipewiresrc`).
    fn can_capture(&self) -> bool {
        true
    }

    /// Always granted: Linux has no capture permission to ask for (the module's note).
    fn mic_permission(&self) -> MicPermission {
        MicPermission::Granted
    }

    /// Nothing to ask: granted at once.
    fn request_mic(&self, done: Box<dyn FnOnce(bool) + Send>) {
        done(true);
    }

    /// Never offered (the permission is never denied); logged if it ever is reached.
    fn open_mic_settings(&self) {
        crate::log_line!(
            "photon: no microphone permission to change on Linux; the desktop's sound settings \
             choose and mute the input"
        );
    }

    fn output_devices(&self) -> Vec<OutputDevice> {
        devices(quasar_client_core::ffi_media::list_audio_output_devices())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(uid: &str, name: &str, is_default: bool) -> FfiAudioDevice {
        FfiAudioDevice {
            uid: uid.into(),
            name: name.into(),
            is_default,
        }
    }

    #[test]
    fn a_device_two_providers_list_is_offered_once() {
        let listed = devices(vec![
            record("alsa_output.pci.analog-stereo", "Speakers", true),
            record("alsa_output.usb.headset", "Headset", false),
            record("alsa_output.pci.analog-stereo", "Speakers (Pulse)", false),
        ]);
        assert_eq!(
            listed
                .iter()
                .map(|device| (device.uid.as_str(), device.name.as_str(), device.is_default))
                .collect::<Vec<_>>(),
            [
                ("alsa_output.pci.analog-stereo", "Speakers", true),
                ("alsa_output.usb.headset", "Headset", false),
            ]
        );
    }

    #[test]
    fn the_microphone_is_never_asked_for() {
        let audio = LinuxAudio;
        assert_eq!(audio.mic_permission(), MicPermission::Granted);
        let (send, receive) = std::sync::mpsc::channel();
        audio.request_mic(Box::new(move |granted| send.send(granted).unwrap()));
        assert!(receive.recv().unwrap());
        assert!(audio.can_capture() && audio.picks_output());
    }

    /// The session's real devices, through core's provider (PipeWire or PulseAudio must be
    /// running): `cargo test --lib -- --ignored --nocapture linux_lists`.
    #[test]
    #[ignore = "needs the desktop's sound server"]
    fn linux_lists_the_sound_servers_devices() {
        let audio = LinuxAudio;
        let outputs = audio.output_devices();
        let inputs = audio.input_devices();
        for device in &outputs {
            crate::log_line!("output: {device:?}");
        }
        for device in &inputs {
            crate::log_line!("input: {device:?}");
        }
        assert!(!outputs.is_empty(), "no output device listed");
        assert!(
            outputs.iter().filter(|device| device.is_default).count() <= 1,
            "at most one default output"
        );
        assert!(outputs
            .iter()
            .all(|d| !d.uid.is_empty() && !d.name.is_empty()));
    }
}
