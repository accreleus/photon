//! The loader's rules, with the web client's cases (`loaderPhases.test.ts`,
//! `launchStall.test.ts`, `capacityRetry.test.ts`, `sessionFailure.test.ts`), on a clock the
//! tests move by hand.

use crate::launch_outcome::{HomeInUseReason, LaunchOutcomeKind};
use crate::player::{
    ActiveSession, LaunchProgress, LaunchWait, PlaybackPhase, PlayerProblem, ProblemKind,
    ServerFailure, ServerSessionState,
};
use uuid::Uuid;

use super::*;

const T0: u64 = 1_000_000;

fn session(state: ServerSessionState, progress: LaunchProgress) -> ActiveSession {
    ActiveSession {
        id: Some(Uuid::from_u128(7)),
        app_id: Uuid::from_u128(1),
        phase: PlaybackPhase::Starting,
        server_state: Some(state),
        stream: None,
        state_detail: None,
        reconnect_attempt: 0,
        next_attempt_at_ms: None,
        recovery: Default::default(),
        microphone: false,
        stream_health: Default::default(),
        background_media_active: false,
        audio_output: None,
        microphone_available: true,
        progress,
        decoded_codec: None,
        transport_fallback: None,
        swap_target: None,
        started_at_unix_ms: None,
    }
}

fn running(signals: [bool; 4]) -> LaunchProgress {
    LaunchProgress {
        signaling_open: signals[0],
        peer_connected: signals[1],
        first_frame: signals[2],
        input_open: signals[3],
        host_assigned: true,
        server_running: true,
        app_presented: true,
        ..LaunchProgress::default()
    }
}

fn problem(kind: ProblemKind, message: &str) -> PlayerProblem {
    PlayerProblem {
        retryable: !matches!(kind, ProblemKind::TakenOver),
        kind,
        message: message.to_owned(),
        session_id: None,
        retry_after_secs: None,
        min_client_version: None,
        latest_client_version: None,
        launch_failure: None,
        launch_refusal: None,
        server_failure: None,
        home_in_use_reason: None,
        cause: Default::default(),
    }
}

// --- steps ---------------------------------------------------------------------------------

/// Every step counts as signalled when a paint would light it: the signals alone (before the
/// server's `running`), or a first frame past the reveal cap; not before.
#[test]
fn steps_count_as_signalled_when_the_handoff_or_the_cap_reveals() {
    let starting = ServerSessionState::Starting;
    assert_eq!(
        steps_signalled(&running([true; 4]), Some(&starting), None),
        STEP_COUNT
    );
    assert_eq!(
        derive_steps(&running([true; 4]), Some(&starting), "").step,
        0,
        "the rail waits for running"
    );
    let booting = LaunchProgress {
        app_booting: true,
        app_presented: false,
        ..running([true, true, true, false])
    };
    assert_eq!(steps_signalled(&booting, Some(&starting), None), 0);
    assert_eq!(
        steps_signalled(&booting, Some(&starting), Some(REVEAL_CAP_MS - 1)),
        0
    );
    assert_eq!(
        steps_signalled(&booting, Some(&starting), Some(REVEAL_CAP_MS)),
        0,
        "the loader's clock never reveals an app core has not seen present"
    );
    let capped_by_core = LaunchProgress {
        app_presented: true,
        ..booting.clone()
    };
    assert_eq!(
        steps_signalled(&capped_by_core, Some(&starting), Some(REVEAL_CAP_MS)),
        STEP_COUNT,
        "the cap with a first frame of a presented app"
    );
    let no_frame = running([true, true, false, false]);
    assert_eq!(
        steps_signalled(
            &no_frame,
            Some(&ServerSessionState::Running),
            Some(REVEAL_CAP_MS)
        ),
        2,
        "no frame, no cap"
    );
}

#[test]
fn each_step_waits_for_its_own_signal_in_order() {
    let state = ServerSessionState::Running;
    let at = |signals| derive_steps(&running(signals), Some(&state), "Rally").step;
    assert_eq!(at([false, false, false, false]), 0);
    assert_eq!(at([true, false, false, false]), 1);
    assert_eq!(at([true, true, false, false]), 2);
    assert_eq!(at([true, true, true, false]), 3);
    assert_eq!(at([true, true, true, true]), 4);
    // A later signal before an earlier one shows nothing done past the earlier step.
    assert_eq!(at([true, false, false, true]), 1);
    assert_eq!(at([false, true, true, true]), 0);
}

#[test]
fn the_socket_does_not_count_while_the_server_has_not_started_the_session() {
    let progress = running([true, false, false, false]);
    for state in [
        ServerSessionState::Pending,
        ServerSessionState::Assigned,
        ServerSessionState::Starting,
    ] {
        assert_eq!(
            derive_steps(&progress, Some(&state), "x").step,
            0,
            "{state:?}"
        );
    }
    assert_eq!(
        derive_steps(&progress, Some(&ServerSessionState::Running), "x").step,
        1
    );
}

#[test]
fn the_headline_names_the_step_and_a_booting_app_by_name() {
    let state = ServerSessionState::Running;
    let steps = derive_steps(&running([false; 4]), Some(&state), "Rally");
    assert_eq!(
        (steps.verb, steps.word.as_str()),
        ("Establishing", "connection")
    );
    let steps = derive_steps(&running([true, true, false, false]), Some(&state), "Rally");
    assert_eq!(steps.word, "video channel");
    let done = derive_steps(&running([true; 4]), Some(&state), "Rally");
    assert_eq!((done.verb, done.word.as_str()), ("Opening", "your stream"));
    let booting = LaunchProgress {
        app_booting: true,
        app_presented: false,
        ..running([true; 4])
    };
    let held = derive_steps(&booting, Some(&state), "Rally Forever");
    assert_eq!(held.step, 3, "transport up is not the app up");
    assert_eq!(
        (held.verb, held.word.as_str()),
        ("Starting", "Rally Forever")
    );
    assert!(held.booting);
}

// --- stalls --------------------------------------------------------------------------------

#[test]
fn the_status_names_the_phase_as_the_web_client_reads_it() {
    assert_eq!(status_phase("scheduling host"), LaunchPhase::Host);
    assert_eq!(status_phase("pulling image"), LaunchPhase::Game);
    assert_eq!(status_phase("preparing resources"), LaunchPhase::Game);
    assert_eq!(status_phase("media pipeline up"), LaunchPhase::Stream);
    assert_eq!(status_phase("something new"), LaunchPhase::Host);
    assert_eq!(stall_phase_for_step(0), LaunchPhase::Host);
    assert_eq!(stall_phase_for_step(2), LaunchPhase::Stream);
    assert_eq!(stall_phase_for_step(3), LaunchPhase::App);
    assert_eq!(
        [
            LaunchPhase::Host,
            LaunchPhase::Game,
            LaunchPhase::Stream,
            LaunchPhase::App
        ]
        .map(LaunchPhase::stall_ms),
        [30_000, 120_000, 45_000, 120_000]
    );
    assert_eq!(TRANSPORT_STALL_MS, 12_000);
}

fn inputs(phase: LaunchPhase, elapsed: u64) -> StallInputs {
    StallInputs {
        phase,
        ws_open: true,
        host_assigned: false,
        session_running: false,
        ice_up: false,
        phase_budget_ms: phase.stall_ms(),
        phase_elapsed_ms: elapsed,
        transport_elapsed_ms: 0,
    }
}

#[test]
fn each_phase_stalls_at_its_own_budget() {
    for phase in [
        LaunchPhase::Host,
        LaunchPhase::Game,
        LaunchPhase::Stream,
        LaunchPhase::App,
    ] {
        let budget = phase.stall_ms();
        assert_eq!(resolve_stall(&inputs(phase, budget - 1)), None, "{phase:?}");
        let verdict = resolve_stall(&inputs(phase, budget)).expect("a stall");
        assert_eq!(verdict.kind, StallKind::Phase);
    }
    assert_eq!(
        resolve_stall(&inputs(LaunchPhase::Host, 30_000))
            .unwrap()
            .title,
        "Still looking for a host"
    );
}

#[test]
fn a_placed_launch_is_never_told_nothing_picked_it_up() {
    let placed = StallInputs {
        host_assigned: true,
        ..inputs(LaunchPhase::Host, 30_000)
    };
    assert_eq!(
        resolve_stall(&placed).unwrap().title,
        "Still starting the game"
    );
    let running = StallInputs {
        session_running: true,
        ice_up: true,
        ..placed
    };
    assert_eq!(resolve_stall(&running).unwrap().kind, StallKind::Transport);
}

#[test]
fn a_running_session_without_a_media_path_is_a_transport_stall_after_12_s() {
    let running = StallInputs {
        session_running: true,
        host_assigned: true,
        transport_elapsed_ms: 11_999,
        ..inputs(LaunchPhase::Stream, 1_000)
    };
    assert_eq!(resolve_stall(&running), None);
    let late = StallInputs {
        transport_elapsed_ms: 12_000,
        ..running
    };
    assert_eq!(resolve_stall(&late).unwrap().kind, StallKind::Transport);
    // A socket that never opened is the signaling verdict instead.
    let no_socket = StallInputs {
        ws_open: false,
        ..late
    };
    let verdict = resolve_stall(&no_socket).unwrap();
    assert_eq!(verdict.kind, StallKind::Signaling);
    assert!(!verdict.message.contains("browser"), "{}", verdict.message);
}

// --- the loader on a clock -----------------------------------------------------------------

#[test]
fn a_launch_stuck_before_a_host_stalls_at_30_s_and_keep_waiting_rearms_it() {
    let mut loader = Loader::new(T0, 1);
    let pending = session(ServerSessionState::Pending, LaunchProgress::default());
    assert_eq!(loader.observe(&pending, "Rally", T0).stall, None);
    assert_eq!(loader.observe(&pending, "Rally", T0 + 29_999).stall, None);
    let stalled = loader.observe(&pending, "Rally", T0 + 30_000);
    assert_eq!(
        stalled.stall.as_ref().unwrap().title,
        "Still looking for a host"
    );
    assert_eq!(stalled.rail[0], StepState::Stalled);
    assert!(stalled.can_keep_waiting);
    assert_eq!(stalled.cancel_label(), "Cancel and go back");

    loader.keep_waiting();
    assert_eq!(loader.observe(&pending, "Rally", T0 + 30_001).stall, None);
    assert_eq!(loader.observe(&pending, "Rally", T0 + 60_000).stall, None);
    assert!(loader
        .observe(&pending, "Rally", T0 + 60_001)
        .stall
        .is_some());
}

#[test]
fn a_phase_change_restarts_the_phase_clock() {
    let mut loader = Loader::new(T0, 1);
    let assigned = session(ServerSessionState::Assigned, LaunchProgress::default());
    loader.observe(&assigned, "Rally", T0 + 25_000);
    let mut starting = session(
        ServerSessionState::Starting,
        LaunchProgress {
            host_assigned: true,
            ..LaunchProgress::default()
        },
    );
    starting.state_detail = Some("pulling image".into());
    // Game phase from 25 s: its 120 s budget runs from there.
    assert_eq!(loader.observe(&starting, "Rally", T0 + 25_000).stall, None);
    assert_eq!(loader.observe(&starting, "Rally", T0 + 144_999).stall, None);
    let stalled = loader.observe(&starting, "Rally", T0 + 145_000);
    assert_eq!(stalled.stall.unwrap().title, "Still starting the game");
}

#[test]
fn a_socket_with_no_peer_stalls_on_the_transport_clock() {
    let mut loader = Loader::new(T0, 1);
    let up = session(
        ServerSessionState::Running,
        running([true, false, false, false]),
    );
    assert_eq!(loader.observe(&up, "Rally", T0).stall, None);
    assert_eq!(loader.observe(&up, "Rally", T0 + 11_999).stall, None);
    let stalled = loader.observe(&up, "Rally", T0 + 12_000);
    let verdict = stalled.stall.clone().unwrap();
    assert_eq!(verdict.kind, StallKind::Transport);
    assert_eq!(
        verdict.title,
        "The host is ready, but the video path is not"
    );
    assert_eq!(stalled.rail[..2], [StepState::Done, StepState::Stalled]);
}

#[test]
fn a_capacity_wait_counts_down_and_never_stalls() {
    let mut loader = Loader::new(T0, 1);
    let mut waiting = session(ServerSessionState::Pending, LaunchProgress::default());
    waiting.progress.retry = Some(LaunchWait {
        kind: LaunchOutcomeKind::CapacityExhausted,
        delay_ms: 2_000,
        due_at_ms: 9_000,
        remaining_ms: 2_000,
        attempt: 1,
    });
    let view = loader.observe(&waiting, "Rally Forever", T0);
    let wait = view.waiting.clone().unwrap();
    assert_eq!(wait.title, "Waiting for a slot to free up…");
    assert_eq!(
        wait.body,
        "Rally Forever will launch as soon as one is free."
    );
    assert_eq!(wait.seconds, 2);
    // One status line, the countdown its mono figure; the track stays, unlit.
    assert_eq!(
        (view.status.as_str(), view.status_figure.as_deref()),
        ("Waiting for a free slot · retry in", Some("0:02"))
    );
    assert_eq!(view.rail, [StepState::Pending; STEP_COUNT]);
    let seconds = |loader: &mut Loader, session: &ActiveSession, at| {
        loader
            .observe(session, "x", at)
            .waiting
            .map(|wait| wait.seconds)
    };
    assert_eq!(seconds(&mut loader, &waiting, T0 + 1_001), Some(1));
    assert_eq!(seconds(&mut loader, &waiting, T0 + 2_000), Some(0));
    assert_eq!(countdown_line(0), "Trying again…");
    assert_eq!(countdown_line(2), "Trying again in 2 seconds");
    // Waiting far past the host budget is not a stall.
    assert_eq!(loader.observe(&waiting, "x", T0 + 60_000).stall, None);
    // The next refusal starts its own countdown.
    waiting.progress.retry = Some(LaunchWait {
        kind: LaunchOutcomeKind::CapacityExhausted,
        delay_ms: 4_000,
        due_at_ms: 70_000,
        remaining_ms: 4_000,
        attempt: 2,
    });
    assert_eq!(seconds(&mut loader, &waiting, T0 + 61_000), Some(4));
    // Steam restarting shows no wait (#1163).
    waiting.progress.retry = Some(LaunchWait {
        kind: LaunchOutcomeKind::SteamRestarting,
        delay_ms: 2_000,
        due_at_ms: 80_000,
        remaining_ms: 2_000,
        attempt: 3,
    });
    assert_eq!(loader.observe(&waiting, "x", T0 + 62_000).waiting, None);
}

#[test]
fn a_booting_app_rotates_its_phrases_and_shows_shader_progress() {
    let mut loader = Loader::new(T0, 42);
    let booting = |shader| {
        session(
            ServerSessionState::Running,
            LaunchProgress {
                app_booting: true,
                app_presented: false,
                shader_percent: shader,
                ..running([true; 4])
            },
        )
    };
    let first = loader.observe(&booting(None), "Rally", T0);
    assert!(GETTING_READY_PHRASES.contains(&first.line.as_str()));
    assert!(first.line_decorative);
    assert!(!first.revealed, "a booting app holds the loader");
    let same = loader.observe(&booting(None), "Rally", T0 + 2_999);
    assert_eq!(same.line, first.line);
    let mut last = first.line.clone();
    for n in 1..=10 {
        let next = loader.observe(&booting(None), "Rally", T0 + 3_000 * n);
        assert_ne!(next.line, last, "never the same phrase twice in a row");
        last = next.line;
    }
    // Steam's 0 is not shown; a real figure is, with the bar.
    assert!(loader
        .observe(&booting(Some(0)), "Rally", T0 + 40_000)
        .shader_percent
        .is_none());
    let shaders = loader.observe(&booting(Some(42)), "Rally", T0 + 41_000);
    assert_eq!(shaders.line, "Processing shaders — 42%");
    assert_eq!(shaders.shader_percent, Some(42));
    assert!(!shaders.line_decorative);
}

#[test]
fn the_handoff_waits_for_every_signal_and_the_app_then_latches() {
    let mut loader = Loader::new(T0, 1);
    let three = session(
        ServerSessionState::Running,
        running([true, true, true, false]),
    );
    assert!(!loader.observe(&three, "x", T0 + 500).revealed);
    let all = session(ServerSessionState::Running, running([true; 4]));
    let view = loader.observe(&all, "x", T0 + 750);
    assert!(view.revealed);
    assert_eq!(
        loader.step_times(),
        [Some(500), Some(500), Some(500), Some(750)]
    );
    // Latched: a late record saying the app boots does not bring the loader back.
    let late = session(
        ServerSessionState::Running,
        LaunchProgress {
            app_booting: true,
            app_presented: false,
            ..running([true; 4])
        },
    );
    assert!(loader.observe(&late, "x", T0 + 800).revealed);
}

/// Every transport signal, but core has not had the agent's reveal signal yet (no `running` read
/// since the first frame, which may be the compositor's): the loader stays.
#[test]
fn the_first_frame_alone_does_not_reveal_before_core_says_presented() {
    let mut loader = Loader::new(T0, 1);
    let unpresented = session(
        ServerSessionState::Running,
        LaunchProgress {
            app_presented: false,
            ..running([true; 4])
        },
    );
    assert!(!signals_reveal(&unpresented.progress));
    assert!(!loader.observe(&unpresented, "x", T0 + 500).revealed);
    let presented = session(ServerSessionState::Running, running([true; 4]));
    assert!(loader.observe(&presented, "x", T0 + 600).revealed);
}

/// The app's 180 s cap is core's (it sets `app_presented`); the loader's own clock never reveals
/// a booting app, and past it waits no longer for an input channel that never reported.
#[test]
fn a_booting_app_is_revealed_when_core_caps_it() {
    let mut loader = Loader::new(T0, 1);
    let booting = session(
        ServerSessionState::Running,
        LaunchProgress {
            app_booting: true,
            app_presented: false,
            ..running([true; 4])
        },
    );
    assert!(!loader.observe(&booting, "x", T0 + REVEAL_CAP_MS).revealed);
    let capped_by_core = session(
        ServerSessionState::Running,
        LaunchProgress {
            app_booting: true,
            ..running([true, true, true, false])
        },
    );
    assert!(
        loader
            .observe(&capped_by_core, "x", T0 + REVEAL_CAP_MS + 1)
            .revealed,
        "presented, a picture, past the cap: the missing input channel no longer holds it"
    );
}

// --- toasts and cards ----------------------------------------------------------------------

/// §3.2 Toast: a refusal is never timed; Try again only where the words say to try again; the
/// server's own words are Details only when they are not the body already.
#[test]
fn a_refusal_toast_offers_try_again_and_details_where_they_apply() {
    let refused = |refusal, message: &str| PlayerProblem {
        launch_refusal: Some(refusal),
        ..problem(ProblemKind::NoHost, message)
    };
    let toast = |p: &PlayerProblem| launch_toast(p, "Rally Forever");
    let none = toast(&refused(
        LaunchOutcomeKind::NoHostAvailable,
        "0 of 2 hosts free",
    ));
    assert_eq!(none.variant, ToastVariant::Danger);
    assert_eq!(none.action, Some(ToastAction::TryAgain));
    assert_eq!(none.detail.as_deref(), Some("0 of 2 hosts free"));
    let closing = toast(&refused(LaunchOutcomeKind::PreviousSessionClosing, ""));
    assert_eq!(closing.action, Some(ToastAction::TryAgain));
    assert_eq!(closing.detail, None, "no server words, no Details");
    let running = toast(&PlayerProblem {
        launch_refusal: Some(LaunchOutcomeKind::HomeInUse),
        ..problem(ProblemKind::SessionInUse, "in use")
    });
    assert_eq!(
        running.action,
        Some(ToastAction::OpenSession),
        "already running: the way back to it"
    );
    let not_ready = toast(&refused(LaunchOutcomeKind::HostNotReady, ""));
    assert_eq!(not_ready.variant, ToastVariant::Info);
    assert_eq!(
        not_ready.action,
        Some(ToastAction::TryAgain),
        "retryable per the contract"
    );
    // A compatibility tool nobody can install from here: no action, and no "try again" words.
    let tool = toast(&refused(LaunchOutcomeKind::CompatToolMissing, ""));
    assert_eq!(tool.action, None);
    assert!(
        !tool.body.to_lowercase().contains("try again"),
        "{}",
        tool.body
    );
    // The quota: Go to your session, the server's words under Details.
    let quota = toast(&refused(
        LaunchOutcomeKind::SessionQuotaExceeded,
        "You already have 2 sessions.",
    ));
    assert_eq!(quota.action, Some(ToastAction::OpenSession));
    assert_eq!(
        quota.detail.as_deref(),
        Some("You already have 2 sessions.")
    );
    // The generic refusal says the server's words as its body: not again under Details.
    let other = toast(&refused(LaunchOutcomeKind::CapacityExhausted, "Full up."));
    assert_eq!(other.body, "Full up.");
    assert_eq!(other.detail, None);
    // An incompatible client: Update Photon, no action, the versions under Details.
    let old = toast(&PlayerProblem {
        min_client_version: Some("0.7.0".into()),
        latest_client_version: Some("0.7.2".into()),
        ..problem(ProblemKind::Compatibility, "client_too_old")
    });
    assert_eq!(old.title, "Update Photon to play");
    assert_eq!(old.action, None);
    assert_eq!(
        old.detail.as_deref(),
        Some("client_too_old\nMinimum version: 0.7.0\nLatest version: 0.7.2")
    );
    assert!(is_code("app_never_presented") && !is_code("The host said no."));
}

/// A raw code leading the server's words is set apart (mono) from the prose after it.
#[test]
fn details_split_a_leading_code_from_the_words() {
    assert_eq!(
        split_code("no_host_available: every host is busy (0 of 2 free)"),
        (
            Some("no_host_available"),
            Some("every host is busy (0 of 2 free)")
        )
    );
    assert_eq!(split_code("client_too_old"), (Some("client_too_old"), None));
    assert_eq!(
        split_code("Minimum version: 0.7.0"),
        (None, Some("Minimum version: 0.7.0"))
    );
    assert_eq!(
        split_code("The host said no."),
        (None, Some("The host said no."))
    );
    assert_eq!(split_code("  "), (None, None));
    // Upper-case and hyphenated codes, and a protocol's status.
    assert_eq!(
        split_code("ERR-1234: the host refused the stream"),
        (Some("ERR-1234"), Some("the host refused the stream"))
    );
    assert_eq!(
        split_code("HTTP 503: Service Unavailable"),
        (Some("HTTP 503"), Some("Service Unavailable"))
    );
    assert_eq!(split_code("HTTP 503"), (Some("HTTP 503"), None));
    assert_eq!(
        split_code("E42: no decoder"),
        (Some("E42"), Some("no decoder"))
    );
    // A word of prose before a colon is not a code.
    assert_eq!(
        split_code("Error: the host said no"),
        (None, Some("Error: the host said no"))
    );
    assert_eq!(split_code("Note: 2 hosts"), (None, Some("Note: 2 hosts")));
}

#[test]
fn each_refusal_gets_the_web_clients_toast() {
    let refused = |kind, refusal, message: &str| PlayerProblem {
        launch_refusal: Some(refusal),
        ..problem(kind, message)
    };
    let toast = |p: &PlayerProblem| launch_toast(p, "Rally Forever");
    let home = refused(ProblemKind::SessionInUse, LaunchOutcomeKind::HomeInUse, "x");
    assert_eq!(toast(&home).title, "Rally Forever is already running");
    let steam = PlayerProblem {
        home_in_use_reason: Some(HomeInUseReason::SteamGameRunning),
        ..home.clone()
    };
    assert_eq!(toast(&steam).title, "Close your Steam game first");
    let desktop = PlayerProblem {
        home_in_use_reason: Some(HomeInUseReason::SteamLibraryOpenInDesktop),
        ..home
    };
    assert_eq!(
        toast(&desktop).title,
        "Your Steam library is open in the desktop"
    );
    let offline = refused(
        ProblemKind::NoHost,
        LaunchOutcomeKind::HomeHostUnavailable,
        "x",
    );
    assert_eq!(toast(&offline).title, "Your saves are on an offline host");
    // Council round 3: a warning that stays until dismissed, its code under Details.
    assert_eq!(toast(&offline).variant, ToastVariant::Warning);
    assert_eq!(toast(&offline).action, None);
    assert_eq!(
        toast(&offline).detail.as_deref(),
        Some("home_host_unavailable\nx")
    );
    let tool = refused(
        ProblemKind::NoHost,
        LaunchOutcomeKind::CompatToolMissing,
        "GE-Proton9 is not installed on any host yet.",
    );
    // A failure with its next step; the code and the server's words under Details (council
    // round 2).
    assert_eq!(toast(&tool).variant, ToastVariant::Danger);
    assert!(toast(&tool)
        .body
        .contains("Ask your server admin to install it"));
    assert_eq!(
        toast(&tool).detail.as_deref(),
        Some("compat_tool_missing\nGE-Proton9 is not installed on any host yet.")
    );
    let none = refused(ProblemKind::NoHost, LaunchOutcomeKind::NoHostAvailable, "x");
    assert_eq!(toast(&none).title, "Launch failed");
    assert!(toast(&none)
        .body
        .starts_with("No host is available right now."));
    let ready = refused(ProblemKind::NoHost, LaunchOutcomeKind::HostNotReady, "x");
    assert_eq!(toast(&ready).title, "This host isn't ready");
    let quota = refused(
        ProblemKind::QuotaExceeded,
        LaunchOutcomeKind::SessionQuotaExceeded,
        "You already have the most sessions your account allows.",
    );
    assert_eq!(toast(&quota).title, "You already have a session running");
    assert_eq!(
        toast(&quota).detail.as_deref(),
        Some("You already have the most sessions your account allows."),
        "the server's words under Details"
    );
    // #525: never a titled toast that says nothing.
    let blank = refused(
        ProblemKind::Control,
        LaunchOutcomeKind::CapacityExhausted,
        " ",
    );
    assert_eq!(toast(&blank).body, "The server refused this launch.");
}

#[test]
fn a_failed_record_gets_its_headline_message_and_log_tail() {
    let failed = |code: Option<&str>, message: &str, tail: Option<&str>| PlayerProblem {
        server_failure: Some(Box::new(ServerFailure {
            failure_code: code.map(str::to_owned),
            app_log_tail: tail.map(str::to_owned),
            state_detail: Some("app_exited_early".into()),
        })),
        ..problem(ProblemKind::Control, message)
    };
    let early = failure_card(&failed(
        Some("app_exited_early"),
        "The game closed (exit code 1).",
        Some("a\nb\nc"),
    ))
    .unwrap();
    assert_eq!(early.title, "The app exited before producing any video");
    assert_eq!(early.message, "The game closed (exit code 1).");
    assert_eq!(early.log_tail.as_deref(), Some("a\nb\nc"));
    assert_eq!(early.log_lines(), 3);
    assert!(early.retryable);
    let never = failure_card(&failed(Some("app_never_presented"), "", None)).unwrap();
    assert_eq!(never.title, "The game never started");
    assert!(never.message.starts_with("The app produced no video"));
    // The defensive marker fallback splits the tail out of the message.
    let marked = failure_card(&failed(
        Some("brand_new"),
        "boot timed out (app_never_presented)\n--- app log tail ---\nline 1\nline 2",
        None,
    ))
    .unwrap();
    assert_eq!(marked.title, "The game never started");
    assert_eq!(marked.message, "boot timed out");
    assert_eq!(marked.log_tail.as_deref(), Some("line 1\nline 2"));
    let generic = failure_card(&failed(None, "host fault", None)).unwrap();
    assert_eq!(generic.title, "The launch failed");
    assert_eq!(generic.detail.as_deref(), Some("host fault"));
    let details = early.details_text("Rally Forever", Some("s-1"));
    assert!(details.contains("App: Rally Forever"), "{details}");
    assert!(details.contains("--- app log tail ---\na"), "{details}");
}

#[test]
fn refusals_are_toasts_and_other_ends_their_own_cards() {
    assert_eq!(failure_card(&problem(ProblemKind::NoHost, "x")), None);
    assert_eq!(
        failure_card(&problem(ProblemKind::QuotaExceeded, "x")),
        None
    );
    assert_eq!(
        failure_card(&problem(ProblemKind::HostLost, "x"))
            .unwrap()
            .title,
        "Host went offline"
    );
    // The reaper's failed `host_lost` row: the same card, the server's words as its detail.
    let reaped = failure_card(&PlayerProblem {
        server_failure: Some(Box::new(ServerFailure {
            state_detail: Some("host_lost".into()),
            ..ServerFailure::default()
        })),
        ..problem(ProblemKind::HostLost, "host stopped sending heartbeats")
    })
    .unwrap();
    assert_eq!(reaped.title, "Host went offline");
    assert_eq!(
        reaped.detail.as_deref(),
        Some("host stopped sending heartbeats")
    );
    let taken = failure_card(&problem(ProblemKind::TakenOver, "x")).unwrap();
    assert!(!taken.retryable);
    let media = failure_card(&problem(ProblemKind::Media, "ICE failed")).unwrap();
    assert_eq!(media.title, "Could not reach the stream");
    assert_eq!(media.detail.as_deref(), Some("ICE failed"));
    assert!(is_refusal(
        &problem(ProblemKind::SessionInUse, "x"),
        Some(PlaybackPhase::Rejected)
    ));
    assert!(!is_refusal(
        &problem(ProblemKind::Control, "x"),
        Some(PlaybackPhase::Failed)
    ));
}

#[test]
fn keep_waiting_rearms_the_transport_clock_too() {
    let mut loader = Loader::new(T0, 1);
    let up = session(
        ServerSessionState::Running,
        running([true, false, false, false]),
    );
    loader.observe(&up, "Rally", T0);
    let stalled = loader.observe(&up, "Rally", T0 + 12_000);
    assert_eq!(stalled.stall.unwrap().kind, StallKind::Transport);
    assert!(stalled.can_keep_waiting);
    loader.keep_waiting();
    // A full 12 s more on the transport clock, from the Keep waiting.
    assert_eq!(loader.observe(&up, "Rally", T0 + 12_001).stall, None);
    assert_eq!(loader.observe(&up, "Rally", T0 + 24_000).stall, None);
    let again = loader.observe(&up, "Rally", T0 + 24_001);
    assert_eq!(again.stall.unwrap().kind, StallKind::Transport);
}

#[test]
fn the_reveal_cap_does_not_wait_for_an_input_channel_that_never_opened() {
    let mut loader = Loader::new(T0, 1);
    let framed = session(
        ServerSessionState::Running,
        running([true, true, true, false]),
    );
    assert!(
        !loader
            .observe(&framed, "x", T0 + REVEAL_CAP_MS - 1)
            .revealed
    );
    assert!(loader.observe(&framed, "x", T0 + REVEAL_CAP_MS).revealed);
    // No picture at all: still the loader (and its stall), never a black stream.
    let mut empty = Loader::new(T0, 1);
    let none = session(
        ServerSessionState::Running,
        running([true, true, false, false]),
    );
    assert!(!empty.observe(&none, "x", T0 + REVEAL_CAP_MS + 1).revealed);
}

#[test]
fn the_countdown_follows_cores_due_time() {
    let mut loader = Loader::new(T0, 1);
    let mut waiting = session(ServerSessionState::Pending, LaunchProgress::default());
    let wait = |remaining_ms| LaunchWait {
        kind: LaunchOutcomeKind::CapacityExhausted,
        delay_ms: 5_000,
        due_at_ms: 9_000,
        remaining_ms,
        attempt: 1,
    };
    let left = |loader: &mut Loader, s: &ActiveSession, at| {
        loader.observe(s, "x", at).waiting.map(|w| w.seconds)
    };
    // Seen late: core says 2 s are left, not the 5 s the refusal asked for.
    waiting.progress.retry = Some(wait(2_000));
    assert_eq!(left(&mut loader, &waiting, T0), Some(2));
    assert_eq!(left(&mut loader, &waiting, T0 + 1_500), Some(1));
    // The next publish re-anchors on core's figure.
    waiting.progress.retry = Some(wait(200));
    assert_eq!(left(&mut loader, &waiting, T0 + 1_600), Some(1));
    assert_eq!(left(&mut loader, &waiting, T0 + 1_800), Some(0));
}

#[test]
fn the_loader_says_starting_the_game_and_one_plain_status_line_per_step() {
    let mut loader = Loader::new(T0, 1);
    let at = |signals| session(ServerSessionState::Running, running(signals));
    let first = loader.observe(&at([false; 4]), "Rally", T0);
    assert_eq!(first.title, "Starting Rally");
    assert_eq!(first.status, "Connecting…");
    assert_eq!(first.status_figure, None);
    let cases = [
        ([true, false, false, false], "Setting up a secure path…"),
        ([true, true, false, false], "Waiting for video…"),
        ([true, true, true, false], "Connecting your controls…"),
    ];
    for (signals, status) in cases {
        assert_eq!(
            loader.observe(&at(signals), "Rally", T0 + 100).status,
            status
        );
    }
    // No jargon in what the person reads.
    for status in STEP_STATUS {
        assert!(!status.to_lowercase().contains("signal"), "{status}");
    }
    // The app booting: the getting-ready phrase, else "Processing shaders" and its figure.
    let booting = |shader| {
        session(
            ServerSessionState::Running,
            LaunchProgress {
                app_booting: true,
                app_presented: false,
                shader_percent: shader,
                ..running([true; 4])
            },
        )
    };
    let phrase = loader.observe(&booting(None), "Rally", T0 + 200);
    assert!(GETTING_READY_PHRASES.contains(&phrase.status.as_str()));
    let shaders = loader.observe(&booting(Some(42)), "Rally", T0 + 300);
    assert_eq!(
        (shaders.status.as_str(), shaders.status_figure.as_deref()),
        ("Processing shaders", Some("42%"))
    );
    assert_eq!(shaders.summary(), "Starting Rally. Processing shaders 42%");
}

#[test]
fn the_elapsed_time_shows_only_from_five_seconds() {
    assert_eq!(elapsed_label(4_999), None);
    assert_eq!(elapsed_label(5_000).as_deref(), Some("0:05"));
    assert_eq!(elapsed_label(65_000).as_deref(), Some("1:05"));
    let mut loader = Loader::new(T0, 1);
    let waiting = session(ServerSessionState::Starting, LaunchProgress::default());
    assert_eq!(loader.observe(&waiting, "Rally", T0 + 4_000).elapsed, None);
    assert_eq!(
        loader
            .observe(&waiting, "Rally", T0 + 7_200)
            .elapsed
            .as_deref(),
        Some("0:07")
    );
}

#[test]
fn a_stall_is_one_sentence_with_its_explanation_under_details() {
    let mut loader = Loader::new(T0, 1);
    let up = session(
        ServerSessionState::Running,
        running([true, false, false, false]),
    );
    loader.observe(&up, "Rally", T0);
    let stalled = loader.observe(&up, "Rally", T0 + 12_000);
    let verdict = stalled.stall.clone().expect("a stall");
    assert_eq!(
        stalled.status, verdict.title,
        "the status line is the sentence"
    );
    assert!(!stalled.details_open, "Details start closed");
    assert_eq!(stalled.details_label(), "Details");
    assert!(
        verdict.message.contains("UDP"),
        "the networking is in the Details"
    );
    assert!(loader.toggle_details());
    let open = loader.observe(&up, "Rally", T0 + 12_100);
    assert!(open.details_open);
    assert_eq!(open.details_label(), "Hide details");
    // Keep waiting closes them with the stall.
    loader.keep_waiting();
    let rearmed = loader.observe(&up, "Rally", T0 + 12_200);
    assert_eq!(rearmed.stall, None);
    assert!(!rearmed.details_open);
    // The signaling verdict's sentence carries no jargon.
    let signaling = resolve_stall(&StallInputs {
        phase: LaunchPhase::Stream,
        ws_open: false,
        host_assigned: true,
        session_running: true,
        ice_up: false,
        phase_budget_ms: LaunchPhase::Stream.stall_ms(),
        phase_elapsed_ms: 0,
        transport_elapsed_ms: TRANSPORT_STALL_MS,
    })
    .expect("a stall");
    assert_eq!(signaling.kind, StallKind::Signaling);
    assert!(!signaling.title.to_lowercase().contains("signal"));
}

#[test]
fn the_countdown_figure_is_apart_from_its_words() {
    assert_eq!(countdown_parts(0), ("Trying again…", None));
    assert_eq!(
        countdown_parts(3),
        ("Trying again in", Some("0:03".to_owned()))
    );
    assert_eq!(
        countdown_parts(75),
        ("Trying again in", Some("1:15".to_owned()))
    );
}

// --- a server with typed lifecycle fields (amendment 108) ----------------------------------------

#[test]
fn the_stall_phase_is_the_servers_launch_phase_not_the_prose() {
    use crate::player::lifecycle::{at_phase, LaunchPhase as Server};
    let at = |phase, signals: [bool; 4], prose: &str| {
        let mut session = session(ServerSessionState::Running, running(signals));
        session.state_detail = Some(prose.to_owned());
        session.progress.lifecycle = Some(at_phase(Some(phase)));
        let steps = derive_steps(&session.progress, session.server_state.as_ref(), "x");
        stall_phase(&session, steps.step)
    };
    // The prose names a phase the typed field does not: the field wins.
    assert_eq!(
        at(Server::Preparing, [false; 4], "media pipeline up"),
        LaunchPhase::Game
    );
    assert_eq!(
        at(Server::Booting, [true; 4], "scheduling host"),
        LaunchPhase::App
    );
    assert_eq!(
        at(Server::Queued, [false; 4], "pulling image"),
        LaunchPhase::Host
    );
    // Ready with the media path not up: the transport is what waits.
    assert_eq!(
        at(Server::Ready, [true, false, false, false], "pulling image"),
        LaunchPhase::Stream
    );
}

#[test]
fn stall_copy_is_timed_from_the_servers_budgets() {
    use crate::player::lifecycle::Budgets;
    let budgets = Budgets {
        start_timeout_s: 90,
        swap_ready_timeout_s: 120,
        app_boot_timeout_s: Some(300),
        reveal_cap_s: Some(180),
    };
    assert_eq!(LaunchPhase::Game.stall_budget_ms(Some(&budgets)), 60_000);
    assert_eq!(LaunchPhase::App.stall_budget_ms(Some(&budgets)), 120_000);
    let no_agent = Budgets {
        app_boot_timeout_s: None,
        reveal_cap_s: None,
        ..budgets
    };
    assert_eq!(
        LaunchPhase::App.stall_budget_ms(Some(&no_agent)),
        LaunchPhase::App.stall_ms(),
        "no agent clock: the client's budget"
    );
    for phase in [LaunchPhase::Host, LaunchPhase::Stream] {
        assert_eq!(phase.stall_budget_ms(Some(&budgets)), phase.stall_ms());
    }
    for phase in [
        LaunchPhase::Host,
        LaunchPhase::Game,
        LaunchPhase::Stream,
        LaunchPhase::App,
    ] {
        assert_eq!(
            phase.stall_budget_ms(None),
            phase.stall_ms(),
            "older server"
        );
    }
}

#[test]
fn a_typed_game_start_stalls_at_two_thirds_of_the_start_watchdog() {
    use crate::player::lifecycle::{at_phase, LaunchPhase as Server};
    let mut preparing = session(
        ServerSessionState::Starting,
        LaunchProgress {
            host_assigned: true,
            ..LaunchProgress::default()
        },
    );
    preparing.progress.lifecycle = Some(at_phase(Some(Server::Preparing)));
    let mut loader = Loader::new(T0, 1);
    assert_eq!(loader.observe(&preparing, "x", T0).stall, None);
    assert_eq!(loader.observe(&preparing, "x", T0 + 59_999).stall, None);
    let stalled = loader
        .observe(&preparing, "x", T0 + 60_000)
        .stall
        .expect("a stall");
    assert_eq!(stalled.title, "Still starting the game");
}

/// The words offer a new try only where the card has the button for it.
#[test]
fn a_failed_decoders_card_offers_what_it_can_do() {
    use crate::failure_cause::{ProblemCause, StreamCause};
    for retryable in [true, false] {
        let failed = PlayerProblem {
            retryable,
            cause: ProblemCause::Stream(StreamCause::DecoderFailed),
            ..problem(ProblemKind::Media, "the decoder gave an error")
        };
        let card = failure_card(&failed).expect("a card");
        assert_eq!(card.title, "This device cannot play the stream");
        assert_eq!(card.retryable, retryable);
        assert_eq!(card.message.contains("Try again"), retryable);
        assert!(card.message.ends_with("restart Photon."));
    }
}

#[test]
fn an_answer_rejected_failure_is_the_cannot_play_card() {
    let mut failed = problem(ProblemKind::Control, "the host refused the answer");
    failed.server_failure = Some(Box::new(ServerFailure {
        failure_code: Some("answer_rejected".into()),
        app_log_tail: None,
        state_detail: None,
    }));
    let card = failure_card(&failed).expect("a card");
    assert_eq!(card.title, "This device cannot play the stream");
    assert!(!card.retryable);
    assert_eq!(card.detail.as_deref(), Some("the host refused the answer"));
}
