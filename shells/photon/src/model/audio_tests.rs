//! The microphone's and the sound output's rules (`model::audio`).

use super::*;

/// Review (PR #380): keyed on the runtime's own identity, and a release core still shows held
/// is said again.
#[test]
fn a_hold_is_said_once_per_change_and_runtime() {
    assert!(
        !hold_to_send(None, 1, false, false),
        "a new runtime holds nothing"
    );
    assert!(hold_to_send(None, 1, true, false));
    assert!(
        !hold_to_send(Some((1, true)), 1, true, true),
        "said already"
    );
    assert!(hold_to_send(Some((1, true)), 1, false, true));
    // Another runtime (even one at the old one's address) has been told nothing.
    assert!(hold_to_send(Some((1, true)), 2, true, false));
    assert!(!hold_to_send(Some((1, true)), 2, false, false));
    // Told to release, core still says held (it refused): said again.
    assert!(hold_to_send(Some((1, false)), 1, false, true));
    assert!(!hold_to_send(Some((1, false)), 1, false, false));
}

#[test]
fn the_stream_is_held_under_the_loader_the_switch_screen_and_another_apps_sound_only() {
    use SoundPlace::*;
    assert!(stream_audio_held(true, false, Here), "under the loader");
    assert!(
        stream_audio_held(false, true, Here),
        "under the quick-switch screen"
    );
    assert!(stream_audio_held(true, true, Here));
    assert!(
        !stream_audio_held(false, false, Here),
        "the picture is showing"
    );
    for away in [Away, Taken] {
        for (launching, swapping) in [(false, false), (true, false), (false, true), (true, true)] {
            assert!(stream_audio_held(launching, swapping, away));
        }
    }
}

#[test]
fn the_microphone_states_follow_core_and_macos() {
    use MicPermission::*;
    // No channel: whatever else is true.
    assert_eq!(
        MicState::of(false, true, false, Granted, false),
        MicState::NotLaunched
    );
    // On wins over a permission read later.
    assert_eq!(MicState::of(true, true, true, Denied, false), MicState::On);
    assert_eq!(
        MicState::of(true, false, false, Granted, false),
        MicState::NoDevice
    );
    assert_eq!(
        MicState::of(true, true, false, NotDetermined, true),
        MicState::Asking
    );
    assert_eq!(
        MicState::of(true, true, false, Denied, false),
        MicState::Denied
    );
    assert_eq!(
        MicState::of(true, true, false, Restricted, false),
        MicState::Restricted
    );
    // Never asked reads as off: the press asks.
    assert_eq!(
        MicState::of(true, true, false, NotDetermined, false),
        MicState::Off
    );
    assert_eq!(
        MicState::of(true, true, false, Granted, false),
        MicState::Off
    );
}

#[test]
fn a_press_asks_once_toggles_when_granted_and_offers_settings_when_denied() {
    use MicPermission::*;
    assert_eq!(
        mic_press(MicState::Off, NotDetermined, Form::Mac),
        MicPress::Ask
    );
    assert_eq!(
        mic_press(MicState::Off, Granted, Form::Mac),
        MicPress::Set(true)
    );
    assert_eq!(
        mic_press(MicState::On, Granted, Form::Mac),
        MicPress::Set(false)
    );
    // Turning it off never needs the permission.
    assert_eq!(
        mic_press(MicState::On, Denied, Form::Mac),
        MicPress::Set(false)
    );
    assert_eq!(
        mic_press(MicState::Denied, Denied, Form::Mac),
        MicPress::OpenSettings
    );
    // Denied in System Settings since the state was read: straight to the pane.
    assert_eq!(
        mic_press(MicState::Off, Denied, Form::Mac),
        MicPress::OpenSettings
    );
    assert_eq!(
        mic_press(MicState::Restricted, Restricted, Form::Mac),
        MicPress::Refuse(mic_restricted(Form::Mac))
    );
    assert_eq!(
        mic_press(MicState::NotLaunched, Granted, Form::Mac),
        MicPress::Refuse(mic_not_launched(Form::Mac))
    );
    assert_eq!(
        mic_press(MicState::Asking, NotDetermined, Form::Mac),
        MicPress::Refuse(MIC_ASKING)
    );
}

#[test]
fn only_a_denial_offers_system_settings_and_every_blocked_state_says_why() {
    for state in [
        MicState::Asking,
        MicState::Denied,
        MicState::Restricted,
        MicState::NotLaunched,
        MicState::NoDevice,
    ] {
        assert!(state.reason(Form::Mac).is_some(), "{state:?} says why");
        assert_eq!(state.offers_settings(), state == MicState::Denied);
    }
    assert!(MicState::Off.reason(Form::Mac).is_none() && MicState::On.reason(Form::Mac).is_none());
    assert!(MicState::Denied.pressable());
    assert!(!MicState::Restricted.pressable());
}

fn device(uid: &str, name: &str, is_default: bool) -> OutputDevice {
    OutputDevice {
        uid: uid.into(),
        name: name.into(),
        is_default,
    }
}

fn saved(uid: &str, name: &str) -> SavedOutput {
    SavedOutput {
        uid: uid.into(),
        name: name.into(),
    }
}

#[test]
fn the_sound_goes_to_the_chosen_device_while_it_is_there() {
    let devices = vec![
        device("spk", "Speakers", true),
        device("hp", "Headphones", false),
    ];
    assert_eq!(effective(None, &devices), Effective::SystemDefault);
    assert_eq!(
        effective(Some(&saved("hp", "Headphones")), &devices),
        Effective::Device("hp".into())
    );
    // Gone: the system default plays, the choice is kept.
    let gone = effective(Some(&saved("usb", "USB DAC")), &devices);
    assert_eq!(gone, Effective::Gone(saved("usb", "USB DAC")));
    assert_eq!(gone.uid(), None);
    // An empty list is no evidence: the choice stands.
    assert_eq!(
        effective(Some(&saved("usb", "USB DAC")), &[]),
        Effective::Device("usb".into())
    );
}

#[test]
fn the_list_names_the_default_marks_the_choice_and_keeps_a_missing_one() {
    let devices = vec![
        device("spk", "Speakers", true),
        device("hp", "Headphones", false),
    ];
    let rows = output_rows(None, &devices);
    assert_eq!(rows[0].label, "System default (Speakers)");
    assert!(rows[0].selected);
    assert_eq!(rows.len(), 3);
    let rows = output_rows(Some(&saved("hp", "Headphones")), &devices);
    assert!(!rows[0].selected && rows[2].selected);
    let rows = output_rows(Some(&saved("usb", "USB DAC")), &devices);
    let last = rows.last().unwrap();
    assert_eq!(last.label, "USB DAC (not connected)");
    assert!(last.selected && last.missing);
    assert!(output_note(Some(&saved("usb", "USB DAC")), &devices, Form::Mac).contains("USB DAC"));
}

#[test]
fn slugs_are_element_safe_and_never_system_defaults() {
    assert_eq!(
        output_slug("AppleUSBAudioEngine:Foo:1"),
        "appleusbaudioengine-foo-1"
    );
    assert_eq!(output_slug("default"), "device-default");
    assert_eq!(
        crate::elements::hud_output(Some("fake-headphones")),
        "hud.output.fake-headphones"
    );
    assert_eq!(crate::elements::hud_output(None), "hud.output.default");
}

#[test]
fn the_fake_prompt_answers_once_and_counts() {
    let fake = FakeAudio::default();
    let (tx, rx) = std::sync::mpsc::channel();
    fake.request_mic(Box::new(move |granted| tx.send(granted).unwrap()));
    assert!(rx.recv().unwrap());
    assert_eq!(fake.mic_permission(), MicPermission::Granted);
    let denying = FakeAudio::with(FakeAudioState {
        prompt_grants: false,
        ..FakeAudioState::default()
    });
    let (tx, rx) = std::sync::mpsc::channel();
    denying.request_mic(Box::new(move |granted| tx.send(granted).unwrap()));
    assert!(!rx.recv().unwrap());
    assert_eq!(denying.mic_permission(), MicPermission::Denied);
    denying.open_mic_settings();
    assert_eq!(denying.read().settings_opened, 1);
    assert_eq!(denying.read().prompts, 1);
}

#[test]
fn the_output_is_kept_on_this_mac() {
    use crate::model::account::LocalPrefs;
    let prefs = LocalPrefs {
        audio_output: Some(saved("hp-1", "Headphones\nPro")),
        ..LocalPrefs::default()
    };
    let back = LocalPrefs::decode(&prefs.encode());
    assert_eq!(back.audio_output, Some(saved("hp-1", "Headphones Pro")));
    assert_eq!(
        LocalPrefs::decode(b"audio_output=x\n").audio_output,
        Some(saved("x", "x"))
    );
    assert_eq!(LocalPrefs::default().audio_output, None);
}
