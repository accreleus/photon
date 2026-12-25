//! The switcher's rules, with the web client's cases (`useSwapTransition`, `swapOutcome`), on a
//! clock the tests move by hand.

use crate::player::lifecycle;
use crate::player::{ActiveSession, LaunchProgress, PlaybackPhase, ServerSessionState};
use uuid::Uuid;

use super::*;

const T0: u64 = 1_000_000;
const OLD: Uuid = Uuid::from_u128(1);
const NEW: Uuid = Uuid::from_u128(2);

fn session(phase: PlaybackPhase, app_id: Uuid, detail: Option<&str>) -> ActiveSession {
    ActiveSession {
        id: Some(Uuid::from_u128(7)),
        app_id,
        phase,
        server_state: Some(ServerSessionState::Running),
        stream: None,
        state_detail: detail.map(str::to_owned),
        reconnect_attempt: 0,
        next_attempt_at_ms: None,
        recovery: Default::default(),
        microphone: false,
        stream_health: Default::default(),
        background_media_active: false,
        audio_output: None,
        microphone_available: true,
        progress: LaunchProgress {
            app_presented: true,
            ..LaunchProgress::default()
        },
        decoded_codec: None,
        transport_fallback: None,
        swap_target: None,
        started_at_unix_ms: None,
    }
}

fn booting(app_id: Uuid, shader: Option<u8>) -> ActiveSession {
    let mut session = session(PlaybackPhase::Playing, app_id, Some("app booting"));
    session.progress.app_booting = true;
    session.progress.shader_percent = shader;
    session
}

fn accepted() -> Switch {
    let mut switch = Switch::new(NEW, "Rally Forever", T0);
    let taken = switch.answered(true, None, T0 + 50);
    assert_eq!(
        stage(&taken),
        Some(&SwitchStage::Switching),
        "the scene stays up"
    );
    assert_eq!(taken.note, None);
    switch
}

fn stage(update: &SwitchUpdate) -> Option<&SwitchStage> {
    update.view.as_ref().map(|view| &view.stage)
}

#[test]
fn the_scene_holds_from_the_press_until_core_has_the_new_app_then_says_now_playing() {
    let mut switch = Switch::new(NEW, "Rally Forever", T0);
    let pressed = switch.observe(Some(&session(PlaybackPhase::Playing, OLD, None)), T0 + 10);
    assert_eq!(stage(&pressed), Some(&SwitchStage::Switching));
    assert_eq!(pressed.view.unwrap().title(), "Switching to Rally Forever");
    switch.answered(true, None, T0 + 50);
    let swapping = switch.observe(
        Some(&session(PlaybackPhase::Swapping, OLD, Some("swapping"))),
        T0 + 1_000,
    );
    assert_eq!(stage(&swapping), Some(&SwitchStage::Switching));
    assert!(switch.in_flight());
    let done = switch.observe(
        Some(&session(PlaybackPhase::Playing, NEW, Some("swap complete"))),
        T0 + 7_200,
    );
    assert_eq!(done.view, None);
    assert_eq!(
        done.note.as_ref().map(SwitchNote::text).as_deref(),
        Some("Now playing Rally Forever. Stream quality unchanged.")
    );
    let note = done.note.unwrap();
    assert!(!note.is_problem());
    assert_eq!(
        (note.title().as_str(), note.body().as_str()),
        ("Now playing Rally Forever", "Stream quality unchanged.")
    );
    assert!(switch.is_done());
    assert_eq!(
        switch.observe(
            Some(&session(PlaybackPhase::Playing, NEW, None)),
            T0 + 7_300
        ),
        SwitchUpdate::default(),
        "the note is raised once"
    );
}

#[test]
fn core_still_following_the_swap_holds_the_scene_though_the_phase_reads_playing() {
    // #32: the status poll moves the phase back to `Playing` while the old app plays on and core
    // still follows the swap; that is not a switch that did not happen.
    let mut switch = accepted();
    let mut following = session(PlaybackPhase::Playing, OLD, None);
    following.swap_target = Some(NEW);
    for at in [1_000, 3_000, 4_500] {
        let held = switch.observe(Some(&following), T0 + at);
        assert_eq!(stage(&held), Some(&SwitchStage::Switching), "at {at} ms");
        assert_eq!(held.note, None);
    }
    assert!(switch.in_flight());
    let done = switch.observe(
        Some(&session(PlaybackPhase::Playing, NEW, None)),
        T0 + 5_000,
    );
    assert_eq!(done.view, None);
    assert!(done.note.is_some_and(|note| !note.is_problem()));
}

#[test]
fn a_swap_core_follows_past_the_switch_timeout_times_the_switch_out() {
    let mut switch = accepted();
    let mut following = session(PlaybackPhase::Playing, OLD, None);
    following.swap_target = Some(NEW);
    let timeout = switch_timeout_ms(&following);
    let held = switch.observe(Some(&following), T0 + timeout - 1);
    assert_eq!(stage(&held), Some(&SwitchStage::Switching));
    let late = switch.observe(Some(&following), T0 + timeout);
    assert_eq!(stage(&late), Some(&SwitchStage::TimedOut));
    assert!(!switch.in_flight());
}

#[test]
fn a_swap_core_dropped_with_the_old_app_on_is_still_a_switch_that_did_not_happen() {
    let mut switch = accepted();
    let mut following = session(PlaybackPhase::Playing, OLD, None);
    following.swap_target = Some(NEW);
    switch.observe(Some(&following), T0 + 1_000);
    let ended = switch.observe(
        Some(&session(PlaybackPhase::Playing, OLD, None)),
        T0 + 2_000,
    );
    assert!(matches!(stage(&ended), Some(SwitchStage::Failed { .. })));
}

#[test]
fn a_new_app_that_boots_holds_the_scene_with_its_shader_figure_until_it_presents() {
    let mut switch = accepted();
    let held = switch.observe(Some(&booting(NEW, Some(42))), T0 + 8_000);
    let view = held.view.expect("held");
    assert_eq!(
        view.stage,
        SwitchStage::Booting {
            shader_percent: Some(42)
        }
    );
    assert_eq!(view.line(), "Processing shaders — 42%");
    assert_eq!(held.note, None, "no news while it boots");
    assert!(switch.in_flight());
    let presented = switch.observe(
        Some(&session(PlaybackPhase::Playing, NEW, Some("app presented"))),
        T0 + 20_000,
    );
    assert_eq!(presented.view, None);
    assert!(matches!(
        presented.note,
        Some(SwitchNote::NowPlaying { .. })
    ));
}

#[test]
fn a_boot_that_never_presents_lets_the_stream_show_at_the_hold_cap_without_news() {
    let mut switch = accepted();
    switch.observe(Some(&booting(NEW, None)), T0 + 8_000);
    let before = switch.observe(
        Some(&booting(NEW, None)),
        T0 + 8_000 + SWITCH_BOOT_HOLD_MAX_MS - 1,
    );
    assert_eq!(
        stage(&before),
        Some(&SwitchStage::Booting {
            shader_percent: None
        })
    );
    assert_eq!(before.view.unwrap().line(), "Starting…");
    let capped = switch.observe(
        Some(&booting(NEW, None)),
        T0 + 8_000 + SWITCH_BOOT_HOLD_MAX_MS,
    );
    assert_eq!(capped, SwitchUpdate::default());
    assert!(switch.is_done());
}

#[test]
fn a_rollback_says_why_on_the_scene_and_in_a_note_then_clears() {
    let mut switch = accepted();
    switch.observe(
        Some(&session(PlaybackPhase::Swapping, OLD, Some("swapping"))),
        T0 + 1_000,
    );
    let failed = switch.observe(
        Some(&session(
            PlaybackPhase::Playing,
            OLD,
            Some("swap failed; rolled back: the app crashed"),
        )),
        T0 + 9_000,
    );
    let view = failed.view.clone().expect("the result on the scene");
    assert_eq!(view.title(), "Couldn't switch to Rally Forever");
    assert_eq!(view.line(), "the app crashed");
    let note = failed.note.expect("a note that outlives the scene");
    assert_eq!(note.text(), "the app crashed");
    assert_eq!(note.title(), "Couldn't switch to Rally Forever");
    assert_eq!(note.body(), "the app crashed");
    assert!(note.is_problem());
    assert!(!switch.in_flight());
    let still = switch.observe(
        Some(&session(PlaybackPhase::Playing, OLD, None)),
        T0 + 9_000 + SWITCH_RESULT_MS - 1,
    );
    assert!(still.view.is_some() && still.note.is_none());
    let gone = switch.observe(
        Some(&session(PlaybackPhase::Playing, OLD, None)),
        T0 + 9_000 + SWITCH_RESULT_MS,
    );
    assert_eq!(gone, SwitchUpdate::default());
    assert!(switch.is_done());
}

#[test]
fn each_way_a_switch_can_end_without_the_new_app_has_its_words() {
    for (detail, words) in [
        (
            Some("swap failed; rolled back"),
            "The switch failed and the previous app was restored.",
        ),
        (Some("swap rejected"), "The switch could not be started."),
        (
            None,
            "The switch did not happen; the game you were playing is still on.",
        ),
    ] {
        let mut switch = accepted();
        let failed = switch.observe(
            Some(&session(PlaybackPhase::Playing, OLD, detail)),
            T0 + 2_000,
        );
        assert_eq!(failed.note.unwrap().text(), words, "{detail:?}");
    }
}

#[test]
fn a_refused_press_ends_at_once_in_cores_words() {
    let mut switch = Switch::new(NEW, "Rally Forever", T0);
    let refused = switch.answered(false, Some("You don't have access to that app."), T0 + 80);
    assert_eq!(
        refused.note.unwrap().text(),
        "You don't have access to that app."
    );
    let mut silent = Switch::new(NEW, "Rally Forever", T0);
    assert_eq!(
        silent.answered(false, None, T0 + 80).note.unwrap().text(),
        "Could not switch apps."
    );
}

#[test]
fn a_switch_the_server_never_finishes_is_given_up_on_screen_at_110_s() {
    let mut switch = accepted();
    let swapping = session(PlaybackPhase::Swapping, OLD, Some("swapping"));
    assert_eq!(
        stage(&switch.observe(Some(&swapping), T0 + SWITCH_TIMEOUT_MS - 1)),
        Some(&SwitchStage::Switching)
    );
    let late = switch.observe(Some(&swapping), T0 + SWITCH_TIMEOUT_MS);
    assert_eq!(stage(&late), Some(&SwitchStage::TimedOut));
    let view = late.view.clone().unwrap();
    assert_eq!(view.title(), "Still switching to Rally Forever");
    assert_eq!(
        view.line(),
        "Still waiting on a confirmation from the host. The switch may still finish. If the host \
         never picked it up, the session will end shortly."
    );
    assert!(view.is_problem() && !view.covers_switch());
    assert_eq!(
        late.note.unwrap().text(),
        "Switching to Rally Forever is taking longer than expected. It may still finish. If the \
         host never picked it up, the session will end shortly."
    );
}

#[test]
fn a_session_that_ends_mid_switch_leaves_it_to_the_lifecycle() {
    let mut ended = accepted();
    assert_eq!(ended.observe(None, T0 + 2_000), SwitchUpdate::default());
    assert!(ended.is_done());
    let mut stopped = accepted();
    let failed = session(PlaybackPhase::Failed, OLD, None);
    assert_eq!(
        stopped.observe(Some(&failed), T0 + 2_000),
        SwitchUpdate::default()
    );
    assert!(stopped.is_done());
}

/// A blip mid-switch: the scene steps aside for the recovery's alert, the switch keeps its place,
/// and core finishing it afterwards still says "Now playing".
#[test]
fn a_blip_mid_switch_steps_the_scene_aside_and_the_switch_carries_on() {
    let mut switch = accepted();
    let reattaching = session(PlaybackPhase::Reattaching, OLD, Some("swapping"));
    assert_eq!(
        switch.observe(Some(&reattaching), T0 + 2_000),
        SwitchUpdate::default()
    );
    assert!(switch.in_flight(), "the switch keeps its place");
    let back = switch.observe(
        Some(&session(PlaybackPhase::Swapping, OLD, Some("swapping"))),
        T0 + 4_000,
    );
    assert_eq!(stage(&back), Some(&SwitchStage::Switching));
    let done = switch.observe(
        Some(&session(PlaybackPhase::Playing, NEW, Some("swap complete"))),
        T0 + 6_000,
    );
    assert!(matches!(done.note, Some(SwitchNote::NowPlaying { .. })));
}

#[test]
fn the_timeout_runs_through_a_blip() {
    let mut switch = accepted();
    let reattaching = session(PlaybackPhase::Reattaching, OLD, Some("swapping"));
    let late = switch.observe(Some(&reattaching), T0 + SWITCH_TIMEOUT_MS);
    assert_eq!(stage(&late), Some(&SwitchStage::TimedOut));
    assert!(matches!(late.note, Some(SwitchNote::TakingLonger { .. })));
}

// --- a server with typed lifecycle fields (amendment 108) ----------------------------------------

fn typed(mut session: ActiveSession, phase: lifecycle::LaunchPhase) -> ActiveSession {
    session.progress.app_booting = phase == lifecycle::LaunchPhase::Booting;
    session.progress.lifecycle = Some(lifecycle::at_phase(Some(phase)));
    session
}

#[test]
fn a_typed_boot_holds_the_scene_until_the_server_reveals_with_no_client_cap() {
    let mut switch = accepted();
    let boot = typed(booting(NEW, None), lifecycle::LaunchPhase::Booting);
    switch.observe(Some(&boot), T0 + 8_000);
    let held = switch.observe(Some(&boot), T0 + 8_000 + SWITCH_BOOT_HOLD_MAX_MS * 2);
    assert_eq!(
        stage(&held),
        Some(&SwitchStage::Booting {
            shader_percent: None
        }),
        "the server's reveal deadline ends the boot, not a client clock"
    );
    let ready = typed(
        session(PlaybackPhase::Playing, NEW, Some("app booting")),
        lifecycle::LaunchPhase::Ready,
    );
    let done = switch.observe(Some(&ready), T0 + 8_000 + SWITCH_BOOT_HOLD_MAX_MS * 2 + 500);
    assert!(matches!(done.note, Some(SwitchNote::NowPlaying { .. })));
}

#[test]
fn the_switch_is_given_up_inside_the_servers_swap_budget() {
    let mut swapping = typed(
        session(PlaybackPhase::Swapping, OLD, None),
        lifecycle::LaunchPhase::Ready,
    );
    assert_eq!(
        switch_timeout_ms(&swapping),
        SWITCH_TIMEOUT_MS,
        "120 s budget: 110 s"
    );
    swapping
        .progress
        .lifecycle
        .as_mut()
        .unwrap()
        .budgets
        .swap_ready_timeout_s = 60;
    assert_eq!(switch_timeout_ms(&swapping), 50_000);
    let mut switch = accepted();
    assert_eq!(
        stage(&switch.observe(Some(&swapping), T0 + 49_999)),
        Some(&SwitchStage::Switching)
    );
    assert_eq!(
        stage(&switch.observe(Some(&swapping), T0 + 50_000)),
        Some(&SwitchStage::TimedOut)
    );
}

#[test]
fn a_typed_rollback_is_worded_from_last_swap_not_the_prose() {
    let mut switch = accepted();
    let mut back = typed(
        session(
            PlaybackPhase::Playing,
            OLD,
            Some("swap failed; rolled back: some prose"),
        ),
        lifecycle::LaunchPhase::Ready,
    );
    back.progress.lifecycle.as_mut().unwrap().last_swap = Some(lifecycle::LastSwap {
        swap_id: Uuid::from_u128(9),
        target_app_id: NEW,
        outcome: lifecycle::SwapOutcome::RolledBack,
        generation: 1,
    });
    let ended = switch.observe(Some(&back), T0 + 5_000);
    assert_eq!(
        stage(&ended),
        Some(&SwitchStage::Failed {
            message: "The switch failed and the previous app was restored.".to_owned()
        })
    );
}
