//! The `hud` scenario's Escape steps against a stand-in for the app: a pilot socket with a session's
//! menu behind it and no window. What a step is worth is judged by the scenario's own code.

use std::io::{BufRead as _, BufReader, ErrorKind};
use std::os::unix::net::{UnixListener, UnixStream};
use std::thread::JoinHandle;

use super::*;

/// What the stand-in does with an Escape that has the menu around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Escape {
    StepsBack,
    DoesNothing,
    EndsTheSession,
}

/// A session with its menu closed. An act changes the menu at once and the next frame shows it. A
/// key counts once a frame has shown the menu open, as in the app (#511).
struct App {
    stream: UnixStream,
    escape: Escape,
    level: &'static str,
    painted: &'static str,
    session: &'static str,
}

impl App {
    fn send(&mut self, line: &Value) {
        // The worker may have gone already.
        let _ = writeln!(self.stream, "{line}");
    }

    fn paint(&mut self) {
        if self.painted != self.level {
            self.painted = self.level;
            self.send(&json!({"event": "hud", "level": self.level, "t_ms": 0}));
        }
    }

    fn escape(&mut self) {
        if !matches!(self.painted, "bar" | "shelf") {
            return;
        }
        match self.escape {
            Escape::DoesNothing => {}
            Escape::StepsBack | Escape::EndsTheSession => {
                self.level = if self.level == "shelf" { "bar" } else { "pill" };
                if self.escape == Escape::EndsTheSession {
                    self.session = "none";
                }
            }
        }
    }

    fn answer(&mut self, request: &Value) {
        let mut answer = json!({"id": request["id"], "ok": true, "t_ms": 0});
        match (request["cmd"].as_str(), request["kind"].as_str()) {
            (Some("act"), Some("hud")) => self.level = "bar",
            (Some("act"), Some("click")) => {
                assert_eq!(request["target"], "hud.tab.stats");
                self.level = "shelf";
            }
            (Some("act"), Some("escape")) => self.escape(),
            (Some("wait_for"), _) => {
                assert_eq!(request["predicate"], json!({"frame_painted": true}));
                self.paint();
            }
            (Some("state"), _) => {
                answer["session_id"] = json!(self.session);
                answer["phase"] = json!("playing");
                answer["screen"] = json!({"props": {"hud": {"level": self.level}}});
            }
            other => panic!("not a request of these steps: {other:?}"),
        }
        self.send(&answer);
    }

    /// Answers until the worker goes. With nothing asked for a while, the next frame is painted.
    fn run(mut self) {
        const NEXT_FRAME: Duration = Duration::from_millis(100);
        self.stream.set_read_timeout(Some(NEXT_FRAME)).unwrap();
        let mut reader = BufReader::new(self.stream.try_clone().unwrap());
        let mut line = Vec::new();
        loop {
            match reader.read_until(b'\n', &mut line) {
                Ok(0) => return,
                Ok(_) => {
                    let request = serde_json::from_slice(&line).unwrap();
                    line.clear();
                    self.answer(&request);
                }
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    self.paint();
                }
                Err(_) => return,
            }
        }
    }
}

/// The scenario's Escape steps against an app whose Escape does `escape`: its criterion.
fn criterion_with(escape: Escape) -> Value {
    let dir = crate::private_dir("photon-e2e-escape").unwrap();
    let socket = dir.join("pilot");
    let listener = UnixListener::bind(&socket).unwrap();
    let app: JoinHandle<()> = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        App {
            stream,
            escape,
            level: "pill",
            painted: "pill",
            session: "one",
        }
        .run();
    });
    let mut run = run_in(&dir);
    let mut worker = Worker {
        pilot: Pilot::connect(&socket, Duration::from_secs(5)).unwrap(),
        api: None,
        creds: Creds {
            api: String::new(),
            tls_sha256: None,
            token: None,
            email: None,
            password: None,
        },
        args: Args {
            plan: Plan {
                name: "escape".into(),
                mode: None,
                entries: Vec::new(),
            },
            socket,
            stage: dir.clone(),
            session_file: dir.join("sessions"),
            mode: Mode::Offline,
            via: "dev".into(),
            app_pid: None,
        },
        offset_ms: 0,
        sessions: BTreeSet::new(),
        early: Vec::new(),
        gone: None,
        window_visible: true,
        window_key: true,
        continue_seen_ms: None,
        history: Vec::new(),
        sampler: None,
        boundaries: Vec::new(),
        pilot_costs: Vec::new(),
        soak: Map::new(),
        host_load_samples: Vec::new(),
    };
    worker.hud_escape(&mut run).unwrap();
    drop(worker);
    app.join().expect("the stand-in had no unknown request");
    assert!(run.notes.is_empty(), "{:?}", run.notes);
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(run.criteria.len(), 1);
    assert_eq!(run.criteria[0]["id"], "hud_escape_steps_back");
    run.criteria.remove(0)
}

/// Escape comes after the frame that shows the section, so it counts, and the step is green.
#[test]
fn escape_steps_back_once_the_section_is_painted() {
    let step = criterion_with(Escape::StepsBack);
    assert_eq!(step["observed"]["steps"], json!(["bar", "pill"]));
    assert_eq!(step["pass"], json!(true));
}

/// The wait hides no fault of Escape itself.
#[test]
fn an_escape_that_does_not_step_back_is_red() {
    let step = criterion_with(Escape::DoesNothing);
    assert_eq!(step["observed"]["steps"], json!(["shelf", "shelf"]));
    assert_eq!(step["pass"], json!(false));

    // It steps back as it should, and only the session is gone.
    let step = criterion_with(Escape::EndsTheSession);
    assert_eq!(step["observed"]["steps"], json!(["bar", "pill"]));
    assert_eq!(step["pass"], json!(false), "{step}");
}
