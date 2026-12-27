//! The stream's sound among other apps' on the model: what holds it, the button while it is away, and
//! the notice of a loss for good. The platform's own rules are `platform::android_audio_focus`'s.

use super::*;
use crate::elements;
use crate::model::audio::{SoundPlace, SOUND_HERE, TAKEN_TITLE};
use crate::model::hud::{HudTab, SWITCH_PROBLEM_MS};
use crate::model::FocusTarget;
use quasar_client_core::player::PlaybackPhase;

/// Every platform layer's `NAME`. The web's shell is built over the stub.
const BACKENDS: [&str; 5] = ["android", "apple-mobile", "linux", "macos", "stub"];

/// A session that plays, over the platform layer `backend`.
fn sound_rig(store: &Store, backend: &'static str) -> (Rig, Rc<ScriptedRuntime>) {
    let (mut rig, runtime) = hud_rig(store);
    rig.audio.edit(|state| state.backend = backend);
    rig.model.tick();
    (rig, runtime)
}

fn sound_at(rig: &mut Rig, place: SoundPlace) {
    rig.audio.edit(|state| state.place = place);
    rig.model.tick();
}

/// The last word core heard about the sound.
fn held(runtime: &ScriptedRuntime) -> Option<bool> {
    dispatched_with(runtime, "HoldStreamAudio")
        .last()
        .map(|said| said.contains("true"))
}

fn notice(rig: &Rig) -> bool {
    hud_of(rig)
        .alerts
        .iter()
        .any(|alert| alert.title == TAKEN_TITLE)
}

/// The button is among the elements of the open section, as a controller and TalkBack find it.
fn button(rig: &Rig) -> bool {
    let listed = elements::elements(&rig.screen())
        .into_iter()
        .find(|element| element.id == elements::HUD_SOUND_HERE);
    let hud = hud_of(rig);
    assert_eq!(listed.is_some(), hud.sound_elsewhere);
    assert_eq!(
        listed.is_some(),
        hud.shelf_rows()
            .iter()
            .flatten()
            .any(|id| id == elements::HUD_SOUND_HERE)
    );
    if let Some(element) = &listed {
        assert_eq!(element.label, SOUND_HERE);
        assert!(element.enabled);
    }
    listed.is_some()
}

fn open_input_section(rig: &mut Rig) {
    rig.model.hud_summon().expect("summoned");
    rig.model
        .activate(&elements::hud_tab(HudTab::Input))
        .expect("the section");
}

#[test]
fn a_loss_for_a_while_is_silent_and_shows_the_button_without_a_notice() {
    let store = Store::new();
    let (mut rig, runtime) = sound_rig(&store, "android");
    open_input_section(&mut rig);
    sound_at(&mut rig, SoundPlace::Away);
    assert_eq!(held(&runtime), Some(true));
    assert!(!notice(&rig) && button(&rig));
    assert!(rig.model.stream_playing(), "the stream goes on");
    sound_at(&mut rig, SoundPlace::Here);
    assert_eq!(held(&runtime), Some(false));
    assert!(!notice(&rig) && !button(&rig));
}

/// A press during a call that did not bring the sound says so; the call's end still brings it, and the
/// notice goes then.
#[test]
fn a_press_that_fails_during_a_call_says_so_and_the_sound_still_comes_by_itself() {
    let store = Store::new();
    let (mut rig, runtime) = sound_rig(&store, "android");
    open_input_section(&mut rig);
    sound_at(&mut rig, SoundPlace::Away);
    rig.model
        .activate(elements::HUD_SOUND_HERE)
        .expect("the press");
    rig.model.tick();
    assert_eq!(rig.audio.read().taken_back, 1);
    assert_eq!(held(&runtime), Some(true));
    assert!(notice(&rig) && button(&rig));
    sound_at(&mut rig, SoundPlace::Here);
    assert_eq!(held(&runtime), Some(false));
    assert!(!notice(&rig) && !button(&rig));
}

#[test]
fn a_loss_for_good_says_so_and_the_button_brings_the_sound_back() {
    let store = Store::new();
    let (mut rig, runtime) = sound_rig(&store, "android");
    open_input_section(&mut rig);
    assert!(!notice(&rig) && !button(&rig));
    sound_at(&mut rig, SoundPlace::Taken);
    assert_eq!(held(&runtime), Some(true));
    assert!(notice(&rig) && button(&rig));
    // The notice goes by itself, the button stays.
    rig.clock.advance(Duration::from_millis(SWITCH_PROBLEM_MS));
    rig.model.tick();
    assert!(!notice(&rig) && button(&rig));

    let _ = rig.model.take_focus();
    rig.model
        .activate(elements::HUD_SOUND_HERE)
        .expect("the press");
    assert_eq!(rig.audio.read().taken_back, 1);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(elements::hud_tab(HudTab::Input))),
        "the button may be gone in the next frame"
    );
    // This press failed: still silent, and said again for as long as the first time.
    rig.model.tick();
    assert_eq!(held(&runtime), Some(true));
    assert!(notice(&rig) && button(&rig), "a failed press says so");
    rig.clock.advance(Duration::from_millis(SWITCH_PROBLEM_MS));
    rig.model.tick();
    assert!(!notice(&rig) && button(&rig));

    // The next one brings it, and says nothing.
    rig.audio.edit(|state| state.place = SoundPlace::Here);
    rig.model
        .activate(elements::HUD_SOUND_HERE)
        .expect("the press");
    assert!(!notice(&rig));
    rig.model.tick();
    assert_eq!(held(&runtime), Some(false));
    assert!(!notice(&rig) && !button(&rig));
}

#[test]
fn the_notice_goes_with_the_loss() {
    let store = Store::new();
    let (mut rig, _runtime) = sound_rig(&store, "android");
    sound_at(&mut rig, SoundPlace::Taken);
    assert!(notice(&rig));
    sound_at(&mut rig, SoundPlace::Here);
    assert!(!notice(&rig));
}

/// Whatever a platform's audio says: only Android's sound is ever away.
#[test]
fn nothing_of_it_shows_on_any_other_platform() {
    assert!(BACKENDS.contains(&crate::platform::NAME));
    for backend in BACKENDS {
        let store = Store::new();
        let (mut rig, runtime) = sound_rig(&store, backend);
        open_input_section(&mut rig);
        for place in [SoundPlace::Away, SoundPlace::Taken] {
            sound_at(&mut rig, place);
            let android = backend == "android";
            let lost = android && place == SoundPlace::Taken;
            assert_eq!(notice(&rig), lost, "{backend} {place:?}");
            assert_eq!(button(&rig), android, "{backend} {place:?}");
            assert_eq!(held(&runtime) == Some(true), android, "{backend} {place:?}");
            assert_eq!(rig.audio.read().followed.is_some(), android, "{backend}");
        }
    }
}

/// The focus is lost under the loader, then the loader ends: the sound stays held.
#[test]
fn a_loader_that_ends_does_not_end_another_apps_hold() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, signed_in());
    rig.audio.edit(|state| state.backend = "android");
    let mut state = signed_in();
    state.library = library_of_names(&["Rally Forever", "Orbital Garden"]);
    runtime.publish(state.clone());
    rig.model.tick();
    rig.model.navigate(crate::model::nav::Route::Library);
    rig.model
        .activate(&elements::app_launch(uuid::Uuid::from_u128(1)))
        .expect("Play");
    let mut session = crate::model::fixture::active_session(uuid::Uuid::from_u128(1));
    let done = std::mem::replace(&mut session.phase, PlaybackPhase::Connecting);
    let progress = std::mem::take(&mut session.progress);
    state.session = Some(session.clone());
    runtime.publish(state.clone());
    rig.model.tick();
    assert!(rig.model.loader_up());
    sound_at(&mut rig, SoundPlace::Taken);
    assert!(rig.model.loader_up());

    session.phase = done;
    session.progress = progress;
    state.session = Some(session);
    runtime.publish(state);
    rig.model.tick();
    assert!(!rig.model.loader_up(), "the picture shows");
    let said = |runtime: &ScriptedRuntime| dispatched_with(runtime, "HoldStreamAudio");
    assert_eq!(said(&runtime), ["HoldStreamAudio { held: true }"]);
    sound_at(&mut rig, SoundPlace::Here);
    assert_eq!(held(&runtime), Some(false));
}

/// The focus is lost under the quick-switch screen, then the switch ends: the sound stays held.
#[test]
fn a_game_switch_that_ends_does_not_end_another_apps_hold() {
    let store = Store::new();
    let (mut rig, runtime) = sound_rig(&store, "android");
    let before = dispatched_with(&runtime, "HoldStreamAudio").len();
    let phase = |rig: &mut Rig, phase: PlaybackPhase| {
        let mut state = Arc::unwrap_or_clone(runtime.snapshot().state);
        state.session.as_mut().expect("a session").phase = phase;
        runtime.publish(state);
        rig.model.tick();
    };
    phase(&mut rig, PlaybackPhase::Swapping);
    assert_eq!(held(&runtime), Some(true));
    sound_at(&mut rig, SoundPlace::Taken);
    phase(&mut rig, PlaybackPhase::Playing);
    assert_eq!(
        dispatched_with(&runtime, "HoldStreamAudio")[before..],
        ["HoldStreamAudio { held: true }"]
    );
    sound_at(&mut rig, SoundPlace::Here);
    assert_eq!(held(&runtime), Some(false));
}

/// A silent session that is ending is silent to its end, and the platform follows it no longer.
#[test]
fn a_session_on_its_way_out_is_not_heard_again() {
    let store = Store::new();
    let (mut rig, runtime) = sound_rig(&store, "android");
    sound_at(&mut rig, SoundPlace::Taken);
    let mut state = Arc::unwrap_or_clone(runtime.snapshot().state);
    state.session.as_mut().expect("a session").phase = PlaybackPhase::Stopping;
    runtime.publish(state.clone());
    rig.model.tick();
    assert_eq!(rig.audio.read().followed, None);
    assert_eq!(held(&runtime), Some(true));
    state.session = None;
    runtime.publish(state);
    rig.model.tick();
    assert_eq!(held(&runtime), Some(false), "nothing is left for the next");
}
