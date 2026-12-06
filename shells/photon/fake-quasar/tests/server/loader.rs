//! The loader's scenarios (U7), through core's real player and client (so every answer is decoded
//! by the contract's types): each loader signal in order, a stall at each step, Steam's shader
//! progress, and a boot that never presents with the app's log tail.

use super::*;

fn progress(state: &PlayerState) -> quasar_client_core::player::LaunchProgress {
    state
        .session
        .as_ref()
        .map(|session| session.progress.clone())
        .unwrap_or_default()
}

#[test]
fn ok_reports_the_four_loader_signals_in_order() {
    let mut run = Run::launch(json!({"launch": "ok"}));
    let mut seen: Vec<usize> = Vec::new();
    // The engine may finish while the server still says `starting`; the loader's first step
    // waits for `running` (`derive_steps`).
    run.until(Duration::from_secs(10), "every signal", |_, state| {
        let p = progress(state);
        p.signaling_open && p.peer_connected && p.first_frame && p.input_open && p.server_running
    });
    // Ordered by the fake engine: socket, peer, frame, input.
    let p = progress(run.player.state());
    for (index, flag) in [
        p.signaling_open,
        p.peer_connected,
        p.first_frame,
        p.input_open,
    ]
    .into_iter()
    .enumerate()
    {
        if flag {
            seen.push(index);
        }
    }
    assert_eq!(seen, [0, 1, 2, 3]);
    assert!(p.host_assigned && p.server_running, "{p:?}");
    // No app booting at all (fail-open rule 1): the first running read presents it.
    run.until(Duration::from_secs(5), "presented", |_, state| {
        progress(state).app_presented
    });
    run.stop();
}

#[test]
fn slow_steps_space_the_signals_out() {
    let mut run = Run::launch(json!({"launch": "slow_steps", "step_ms": 600}));
    run.until(Duration::from_secs(10), "the socket", |_, state| {
        progress(state).signaling_open
    });
    let opened = Instant::now();
    assert!(!progress(run.player.state()).peer_connected);
    run.until(Duration::from_secs(10), "the frame", |_, state| {
        progress(state).first_frame
    });
    // Four steps of 600 ms between the socket and the frame (the 40 ms default would be 160).
    assert!(
        opened.elapsed() >= Duration::from_millis(1500),
        "{:?}",
        opened.elapsed()
    );
    run.until(Duration::from_secs(5), "the input channel", |_, state| {
        progress(state).input_open
    });
    run.stop();
}

#[test]
fn paced_steps_bring_each_signal_on_its_own() {
    let mut run = Run::launch(json!({"launch": "paced_steps"}));
    run.until(Duration::from_secs(10), "the socket", |_, state| {
        progress(state).signaling_open
    });
    // The socket opens after the server says running, and on its own.
    let p = progress(run.player.state());
    assert!(p.server_running && !p.peer_connected, "{p:?}");
    run.until(Duration::from_secs(10), "the peer", |_, state| {
        progress(state).peer_connected
    });
    assert!(!progress(run.player.state()).first_frame);
    run.until(Duration::from_secs(10), "the frame", |_, state| {
        progress(state).first_frame
    });
    assert!(!progress(run.player.state()).input_open);
    run.until(Duration::from_secs(10), "the input channel", |_, state| {
        progress(state).input_open
    });
    run.stop();
}

#[test]
fn a_stall_after_the_socket_never_connects_a_peer() {
    let mut run = Run::launch(json!({"launch": "stall_after_signaling"}));
    run.until(Duration::from_secs(10), "the socket", |_, state| {
        progress(state).signaling_open
    });
    run.until(Duration::from_secs(8), "a while", |run, _| {
        run.started.elapsed() > Duration::from_secs(4)
    });
    let p = progress(run.player.state());
    assert!(p.server_running && !p.peer_connected, "{p:?}");
    run.stop();
}

#[test]
fn a_stall_after_the_peers_never_presents() {
    let mut run = Run::launch(json!({"launch": "stall_after_pc"}));
    run.until(Duration::from_secs(10), "the peer", |_, state| {
        progress(state).peer_connected
    });
    run.until(Duration::from_secs(8), "a while", |run, _| {
        run.started.elapsed() > Duration::from_secs(4)
    });
    let p = progress(run.player.state());
    assert!(!p.first_frame && !p.input_open, "{p:?}");
    run.stop();
}

#[test]
fn a_booting_app_reports_shader_progress_then_presents() {
    let mut run = Run::launch(json!({"launch": "app_booting", "fail_after_ms": 3000}));
    run.until(Duration::from_secs(10), "booting", |_, state| {
        progress(state).app_booting
    });
    run.until(Duration::from_secs(5), "a shader figure", |_, state| {
        progress(state).shader_percent.is_some_and(|p| p > 0)
    });
    // The engine's first frame came while the app booted: that is not the reveal (#484 §3.2).
    let booting = progress(run.player.state());
    assert!(booting.app_booting && !booting.app_presented, "{booting:?}");
    run.until(Duration::from_secs(10), "presented", |_, state| {
        let p = progress(state);
        !p.app_booting && p.shader_percent.is_none() && p.first_frame && p.app_presented
    });
    assert!(run.problems.is_empty(), "{:?}", run.problems);
    run.stop();
}

#[test]
fn a_boot_that_never_presents_fails_with_the_code_and_the_log_tail() {
    let mut run = Run::launch(json!({"launch": "app_never_presented", "fail_after_ms": 1000}));
    run.until(Duration::from_secs(12), "a failure", |_, state| {
        state.problem.is_some()
    });
    let problem = run.player.state().problem.clone().unwrap();
    assert_eq!(problem.kind, ProblemKind::Control);
    let server = problem.server_failure.expect("the record's failure fields");
    assert_eq!(server.failure_code.as_deref(), Some("app_never_presented"));
    let tail = server.app_log_tail.expect("a log tail");
    assert_eq!(tail.lines().count(), 10, "{tail}");
    assert!(tail.contains("VK_ERROR_DEVICE_LOST"), "{tail}");
}

#[test]
fn an_app_that_quits_early_carries_its_log_tail() {
    let mut run = Run::launch(json!({"launch": "app_quit_early", "fail_after_ms": 500}));
    run.until(Duration::from_secs(12), "a failure", |_, state| {
        state.problem.is_some()
    });
    let server = run
        .player
        .state()
        .problem
        .clone()
        .and_then(|problem| problem.server_failure)
        .expect("the record's failure fields");
    assert_eq!(server.failure_code.as_deref(), Some("app_exited_early"));
    assert!(server.app_log_tail.is_some());
}
