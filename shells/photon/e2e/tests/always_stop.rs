//! The supervisor always ends the session: a worker killed mid-hold leaves a live session on the
//! fake control plane, and the supervisor's cleanup ends it, through the app's pilot when the app
//! can, else with `DELETE /v1/sessions/{id}`. The fake's request log is the proof.

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use fake_quasar::{FakeQuasar, Options};
use photon_e2e::http::Api;
use photon_e2e::supervisor::{
    end_sessions, recorded_sessions, sessions_to_end, wait_worker, Cleanup, WorkerEnd,
};
use serde_json::{json, Value};

fn fake() -> FakeQuasar {
    FakeQuasar::start(Options::default()).expect("the fake starts")
}

fn api(fake: &FakeQuasar) -> Api {
    Api::new(fake.api(), Some(fake.tls_sha256()))
        .unwrap()
        .with_token(fake.token().to_owned())
}

/// A session launched on the fake, as the app would have.
fn launch(fake: &FakeQuasar) -> String {
    let client = reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap();
    let answer: Value = client
        .post(format!("{}/v1/sessions", fake.api()))
        .bearer_auth(fake.token())
        .body(json!({"app_id": fake.app_ids()[0]}).to_string())
        .send()
        .unwrap()
        .json()
        .unwrap();
    answer["session"]["id"].as_str().unwrap().to_owned()
}

fn deletes(fake: &FakeQuasar, id: &str) -> usize {
    fake.requests()
        .iter()
        .filter(|request| {
            request.method == "DELETE" && request.path == format!("/v1/sessions/{id}")
        })
        .count()
}

fn private() -> PathBuf {
    photon_e2e::private_dir("photon-e2e-test").unwrap()
}

/// The worker is killed (SIGKILL: no handler, no unwind) while it holds a session; the supervisor
/// sees the signal, reads the session it recorded, and deletes it through the API, the app being
/// gone.
#[test]
fn a_worker_killed_mid_hold_has_its_session_deleted() {
    let fake = fake();
    let api = api(&fake);
    let id = launch(&fake);
    assert_eq!(api.session_state(&id).unwrap().as_deref(), Some("pending"));
    let dir = private();
    let sessions = dir.join("sessions");
    // A worker that records its session, then holds.
    let child = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "printf '%s\\n' {id} > '{}'; exec sleep 600",
            sessions.display()
        ))
        .spawn()
        .unwrap();
    let pid = child.id();
    let started = Instant::now();
    while recorded_sessions(&sessions).is_empty() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the worker never recorded"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // Mid-hold: killed outright.
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
    let end = wait_worker(child, Duration::from_secs(60));
    assert_eq!(end, WorkerEnd::Signalled(libc::SIGKILL));

    let records = end_sessions(&recorded_sessions(&sessions), None, Some(&api));
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["path"], json!("api"), "{records:?}");
    assert_eq!(deletes(&fake, &id), 1, "the fake saw the DELETE");
    assert_eq!(records[0]["server_state"], json!("stopping"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A pilot that answers as the app does for one session on screen: `end_session` ends it on the
/// fake (as the app's End session does), and the screen goes back to the library.
fn serve_pilot(socket: &Path, fake_api: String, token: String, session: String) {
    let listener = UnixListener::bind(socket).unwrap();
    std::thread::spawn(move || {
        let client = reqwest::blocking::Client::builder()
            .danger_accept_invalid_certs(true)
            .build()
            .unwrap();
        let mut ended = false;
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let mut writer = stream.try_clone().unwrap();
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                let request: Value = serde_json::from_str(&line).unwrap();
                let id = request["id"].clone();
                let answer = match request["cmd"].as_str() {
                    Some("state") => json!({
                        "id": id, "ok": true, "t_ms": 1,
                        "session_id": if ended { Value::Null } else { json!(session) },
                        "screen": {"kind": if ended { "library" } else { "session" }},
                    }),
                    Some("act") if request["kind"] == json!("end_session") => {
                        client
                            .delete(format!("{fake_api}/v1/sessions/{session}"))
                            .bearer_auth(&token)
                            .send()
                            .unwrap();
                        ended = true;
                        json!({"id": id, "ok": true})
                    }
                    _ => json!({"id": id, "ok": true}),
                };
                writeln!(writer, "{answer}").unwrap();
            }
        }
    });
}

/// The app is alive: the session is ended through its pilot, as a person would, and the
/// supervisor sends no DELETE of its own.
#[test]
fn a_live_app_ends_the_session_through_its_pilot() {
    let fake = fake();
    let api = api(&fake);
    let id = launch(&fake);
    let dir = private();
    let socket = dir.join("pilot.sock");
    serve_pilot(
        &socket,
        fake.api().to_owned(),
        fake.token().to_owned(),
        id.clone(),
    );
    let records = end_sessions(std::slice::from_ref(&id), Some(&socket), Some(&api));
    assert_eq!(records[0]["path"], json!("pilot"), "{records:?}");
    assert_eq!(deletes(&fake, &id), 1, "one DELETE: the app's");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A pilot that is not there (the app died): the DELETE path.
#[test]
fn a_dead_pilot_falls_back_to_the_api() {
    let fake = fake();
    let api = api(&fake);
    let id = launch(&fake);
    let dir = private();
    let records = end_sessions(
        std::slice::from_ref(&id),
        Some(&dir.join("pilot.sock")),
        Some(&api),
    );
    assert_eq!(records[0]["path"], json!("api"), "{records:?}");
    assert!(records[0]["notes"][0]
        .as_str()
        .unwrap()
        .starts_with("pilot:"));
    assert_eq!(deletes(&fake, &id), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A session the worker already ended is left alone.
#[test]
fn an_ended_session_is_left_alone() {
    let fake = fake();
    let api = api(&fake);
    let id = launch(&fake);
    assert_eq!(api.delete_session(&id).unwrap(), 202);
    let records = end_sessions(std::slice::from_ref(&id), None, Some(&api));
    assert_eq!(records[0]["path"], json!("already_ended"), "{records:?}");
    assert_eq!(deletes(&fake, &id), 1, "no second DELETE");
}

/// A worker that outruns its budget is killed.
#[test]
fn a_hung_worker_is_killed_at_its_budget() {
    let child = Command::new("sleep").arg("600").spawn().unwrap();
    let started = Instant::now();
    assert_eq!(
        wait_worker(child, Duration::from_millis(300)),
        WorkerEnd::TimedOut
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// A token that has expired (here: one the server never issued) is refused with 401; with the
/// e-mail and password kept, the request signs in again and is retried once, and the DELETE goes
/// through. Without them it is not.
#[test]
fn an_expired_token_is_replaced_by_signing_in_again() {
    let fake = fake();
    let id = launch(&fake);
    let base = || Api::new(fake.api(), Some(fake.tls_sha256())).unwrap();
    let stale = base().with_token("fake-expired-token-0000".into());
    assert!(
        stale.session_state(&id).is_err(),
        "401 without a way to sign in"
    );
    let logins = |fake: &FakeQuasar| {
        fake.requests()
            .iter()
            .filter(|request| request.path == "/v1/auth/login")
            .count()
    };
    assert_eq!(logins(&fake), 0);
    let renewing = base()
        .with_token("fake-expired-token-0000".into())
        .with_login(fake_quasar::EMAIL.into(), fake_quasar::PASSWORD.into());
    let records = end_sessions(std::slice::from_ref(&id), None, Some(&renewing));
    assert_eq!(records[0]["path"], json!("api"), "{records:?}");
    assert_eq!(logins(&fake), 1, "one sign-in, then the token was kept");
    assert_eq!(deletes(&fake, &id), 1);
    // `refresh` signs in on demand (the supervisor does before cleanup).
    assert!(renewing.refresh().unwrap());
    assert!(!stale.refresh().unwrap(), "nothing to sign in with");
}

/// The worker died before it recorded the session (between the launch and its first event): the
/// app's pilot still says which session it has, and that one is ended.
#[test]
fn an_unrecorded_session_is_found_through_the_pilot() {
    let fake = fake();
    let api = api(&fake);
    let id = launch(&fake);
    let dir = private();
    let socket = dir.join("pilot.sock");
    serve_pilot(
        &socket,
        fake.api().to_owned(),
        fake.token().to_owned(),
        id.clone(),
    );
    let empty = dir.join("sessions");
    assert!(recorded_sessions(&empty).is_empty());
    let sessions = sessions_to_end(&empty, Some(&socket));
    assert_eq!(sessions, std::slice::from_ref(&id));
    let records = end_sessions(&sessions, Some(&socket), Some(&api));
    assert_eq!(records[0]["path"], json!("pilot"), "{records:?}");
    assert_eq!(deletes(&fake, &id), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The cleanup guard runs when it is dropped without having run (the supervisor unwinding from a
/// panic): the session is deleted and the app is stopped.
#[test]
fn the_cleanup_guard_runs_when_dropped() {
    let fake = fake();
    let id = launch(&fake);
    let dir = private();
    let sessions = dir.join("sessions");
    std::fs::write(&sessions, format!("{id}\n")).unwrap();
    // The "app": no pilot, so it is stopped with a signal.
    let app = Command::new("sleep").arg("600").spawn().unwrap();
    let pid = app.id() as libc::pid_t;
    let guard = Cleanup::new(app, dir.join("pilot.sock"), sessions, Some(api(&fake)));
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _guard = guard;
        panic!("the supervisor panics mid-run");
    }));
    assert!(unwound.is_err());
    assert_eq!(
        deletes(&fake, &id),
        1,
        "the session was deleted on the unwind"
    );
    // The app was reaped: no such process.
    assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
    std::fs::remove_dir_all(dir).unwrap();
}
