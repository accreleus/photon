//! A client for Photon's automation driver ("pilot"): newline-delimited JSON over a Unix socket
//! (`shells/photon/README.md`, "Automation (pilot)"). A reader thread splits the stream into
//! answers (by `id`) and events; the caller sends one request at a time and reads the events it
//! wants, in order, as they arrive.

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// Why a request did not get an answer.
#[derive(Debug, Clone, PartialEq)]
pub enum PilotError {
    /// The connection is gone (the app quit or died).
    Gone(String),
    /// No answer within the time allowed.
    NoAnswer(String),
    /// The pilot answered `ok: false`.
    Refused { error: String, answer: Value },
}

impl std::fmt::Display for PilotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PilotError::Gone(what) => write!(f, "the pilot connection is gone ({what})"),
            PilotError::NoAnswer(what) => write!(f, "no answer from the pilot to {what}"),
            PilotError::Refused { error, .. } => write!(f, "the pilot refused: {error}"),
        }
    }
}

enum Line {
    Answer(Value),
    Event(Value),
}

pub struct Pilot {
    writer: UnixStream,
    lines: Receiver<Line>,
    /// Events read while waiting for an answer, not yet taken.
    queued: Vec<Value>,
    next_id: u64,
    closed: bool,
}

impl Pilot {
    /// Connect to the socket, retrying while the app starts (the socket appears once its window
    /// opens), up to `within`.
    pub fn connect(socket: &Path, within: Duration) -> Result<Pilot, String> {
        let deadline = Instant::now() + within;
        let stream = loop {
            match UnixStream::connect(socket) {
                Ok(stream) => break stream,
                Err(error) => {
                    if Instant::now() >= deadline {
                        return Err(format!(
                            "could not connect to the pilot within {} s: {error}",
                            within.as_secs()
                        ));
                    }
                    // The app is still starting: a short, bounded wait between connection tries.
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        };
        let reader = stream
            .try_clone()
            .map_err(|error| format!("the pilot socket: {error}"))?;
        let (sender, lines) = mpsc::channel();
        std::thread::Builder::new()
            .name("pilot-reader".into())
            .spawn(move || {
                for line in BufReader::new(reader).lines() {
                    let Ok(line) = line else { break };
                    let Ok(value) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    let line = if value.get("event").is_some() {
                        Line::Event(value)
                    } else {
                        Line::Answer(value)
                    };
                    if sender.send(line).is_err() {
                        break;
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Pilot {
            writer: stream,
            lines,
            queued: Vec::new(),
            next_id: 0,
            closed: false,
        })
    }

    /// Send `request` (an object without `id`) and wait up to `within` for its answer. Events that
    /// arrive meanwhile are kept for [`Pilot::take_events`].
    pub fn request(&mut self, mut request: Value, within: Duration) -> Result<Value, PilotError> {
        let what = request["cmd"].as_str().unwrap_or("?").to_owned();
        if self.closed {
            return Err(PilotError::Gone(what));
        }
        self.next_id += 1;
        let id = self.next_id;
        request["id"] = json!(id);
        let mut line = request.to_string();
        line.push('\n');
        if let Err(error) = self.writer.write_all(line.as_bytes()) {
            self.closed = true;
            return Err(PilotError::Gone(format!("{what}: {error}")));
        }
        let deadline = Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(Line::Event(event)) => self.queued.push(event),
                Ok(Line::Answer(answer)) if answer["id"] == json!(id) => {
                    return if answer["ok"] == json!(true) {
                        Ok(answer)
                    } else {
                        Err(PilotError::Refused {
                            error: answer["error"].as_str().unwrap_or("refused").to_owned(),
                            answer,
                        })
                    };
                }
                Ok(Line::Answer(_)) => {}
                Err(RecvTimeoutError::Timeout) => return Err(PilotError::NoAnswer(what)),
                Err(RecvTimeoutError::Disconnected) => {
                    self.closed = true;
                    return Err(PilotError::Gone(what));
                }
            }
        }
    }

    /// `wait_for` with `timeout_ms`; the answer may come that late, so the request waits longer.
    pub fn wait_for(&mut self, predicate: Value, timeout: Duration) -> Result<Value, PilotError> {
        self.request(
            json!({"cmd": "wait_for", "predicate": predicate, "timeout_ms": timeout.as_millis() as u64}),
            timeout + Duration::from_secs(10),
        )
    }

    pub fn state(&mut self) -> Result<Value, PilotError> {
        self.state_within(Duration::from_secs(15))
    }

    pub fn state_within(&mut self, within: Duration) -> Result<Value, PilotError> {
        self.request(json!({"cmd": "state"}), within)
    }

    /// Every event received so far and not yet taken, in order.
    pub fn take_events(&mut self) -> Vec<Value> {
        loop {
            match self.lines.try_recv() {
                Ok(Line::Event(event)) => self.queued.push(event),
                Ok(Line::Answer(_)) => {}
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.closed = true;
                    break;
                }
            }
        }
        std::mem::take(&mut self.queued)
    }

    /// Wait up to `within` for the next event (one already queued is returned at once).
    pub fn next_event(&mut self, within: Duration) -> Option<Value> {
        if !self.queued.is_empty() {
            return Some(self.queued.remove(0));
        }
        if self.closed {
            return None;
        }
        match self.lines.recv_timeout(within) {
            Ok(Line::Event(event)) => Some(event),
            Ok(Line::Answer(_)) | Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => {
                self.closed = true;
                None
            }
        }
    }

    /// Whether the connection has gone.
    ///
    /// (Dropping a `Pilot` shuts the socket down: the reader thread holds a clone of it, which
    /// would otherwise keep the connection open for the app.)
    pub fn is_closed(&self) -> bool {
        self.closed
    }
}

impl Drop for Pilot {
    fn drop(&mut self) {
        let _ = self.writer.shutdown(std::net::Shutdown::Both);
    }
}
