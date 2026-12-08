//! The automation driver ("pilot", feature `automation`, debug builds only).
//!
//! `photon --automation <unix-socket-path>` starts the app as usual and also serves
//! newline-delimited JSON on that socket: `state`, `act`, `input`, `wait_for`, `screenshot`,
//! `events`, `bench` (README, "Automation (pilot)"). The socket is served on its own threads
//! ([`server`]); every request is handed to the main thread over a channel and applied there by
//! the [`Driver`], against the same `AppModel` methods the screens' actions call, and answered
//! only once applied. The driver also records the timing events the UX council reads (cold start
//! to library, act-to-frame latency, the loader's steps), with monotonic milliseconds since the
//! `Instant` `main` took.
//!
//! Nothing here is GPUI: the view (`src/app.rs`) owns a [`Pilot`], feeds it request batches and
//! its frames, and supplies what only it can do through [`PilotHost`] (focus, the window capture
//! in [`screenshot`]).

pub mod driver;
pub mod frame_trace;
pub mod protocol;
#[cfg(photon_macos)]
pub mod screenshot;
pub mod scroll_trace;
pub mod server;

#[cfg(test)]
mod tests;

use quasar_client_core::timing::Instant;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};

pub use driver::{Driver, Outgoing, PilotHost, WindowInfo};
pub use protocol::{ConnId, FrameTraceSpec};
pub use server::{Connection, Incoming, Listener, SocketFile};

use crate::model::AppModel;
use crate::screens::Screen;

/// The socket path given with `--automation`, if any.
pub fn socket_arg(mut args: impl Iterator<Item = String>) -> Option<PathBuf> {
    while let Some(arg) = args.next() {
        if arg == "--automation" {
            return args.next().map(PathBuf::from);
        }
        if let Some(path) = arg.strip_prefix("--automation=") {
            return Some(PathBuf::from(path));
        }
    }
    None
}

/// The driver and the connections. Main thread only.
pub struct Pilot {
    driver: Driver,
    connections: HashMap<ConnId, Connection>,
    /// Connections whose client stopped sending: closed once nothing more is owed to them.
    half_closed: BTreeSet<ConnId>,
    listener: Listener,
}

impl Pilot {
    /// Bind `path` and start serving. The receiver is the pump's: the view's task waits on it off
    /// the main thread and hands each batch to [`Pilot::step`].
    pub fn start(
        path: &Path,
        origin: Instant,
    ) -> std::io::Result<(Pilot, mpsc::Receiver<Incoming>)> {
        Self::start_waking(path, origin, crate::wake::Wake::default())
    }

    /// [`Pilot::start`], raising `wake` after each message it puts on the receiver: the pump
    /// awaits it and takes a request as it arrives.
    pub fn start_waking(
        path: &Path,
        origin: Instant,
        wake: crate::wake::Wake,
    ) -> std::io::Result<(Pilot, mpsc::Receiver<Incoming>)> {
        let (listener, incoming) = server::listen(path, wake)?;
        Ok((
            Pilot {
                driver: Driver::new(origin),
                connections: HashMap::new(),
                half_closed: BTreeSet::new(),
                listener,
            },
            incoming,
        ))
    }

    /// What the quit path holds to remove the socket file.
    pub fn socket_file(&self) -> Arc<SocketFile> {
        self.listener.file()
    }

    /// Apply a batch from the socket, follow the model, and send what is due. Returns whether a
    /// request was applied (the view redraws then).
    pub fn step(
        &mut self,
        model: &mut AppModel,
        host: &mut dyn PilotHost,
        batch: Vec<Incoming>,
    ) -> bool {
        self.driver.turn(Instant::now());
        let mut applied = false;
        for incoming in batch {
            match incoming {
                Incoming::Connected { conn, connection } => {
                    self.connections.insert(conn, connection);
                }
                Incoming::Line { conn, line, at } => {
                    self.driver.handle(model, host, conn, &line, at);
                    // A synthetic pad's state draws nothing itself, as a real pad's does not.
                    applied |= !self.driver.take_quiet();
                }
                Incoming::ReadClosed { conn } => {
                    self.half_closed.insert(conn);
                }
            }
        }
        self.driver.poll(model, Instant::now());
        self.flush();
        applied
    }

    /// Whether an act or a synthetic input was applied since the last call: what the view draws
    /// at once ([`Driver::take_acted`]). A query changes nothing on screen.
    pub fn take_acted(&mut self) -> bool {
        self.driver.take_acted()
    }

    /// How long the pump waits for a request before its next turn: 16 ms (`turn`), or
    /// [`protocol::QUIET_TURN`] while the pilot is quiet (an idle measure, `quiet`).
    pub fn turn_interval(
        &self,
        turn: quasar_client_core::timing::Duration,
    ) -> quasar_client_core::timing::Duration {
        if self.driver.quiet_turns() {
            protocol::QUIET_TURN
        } else {
            turn
        }
    }

    /// A controller's d-pad moved focus ([`driver::Driver::pad_moved`]).
    pub fn pad_moved(&mut self) {
        self.driver.pad_moved();
    }

    /// The view is rendering `screen` (from its `render`). Returns whether the view should arm
    /// its paint hook, which calls [`Pilot::painted`].
    pub fn drawing(&mut self, screen: &Screen) -> bool {
        self.driver.drawing(screen)
    }

    /// What that frame's session stage showed (`AppModel::stage_art_shown`).
    pub fn stage_art(&mut self, shown: Option<&'static str>) {
        self.driver.stage_art(shown);
    }

    /// The window became key, or stopped being key.
    pub fn window_key(&mut self, key: bool) {
        self.driver.window_key(key, Instant::now());
        self.flush();
    }

    /// The window's frame, full screen and display (U11).
    pub fn window_state(&mut self, info: WindowInfo) {
        self.driver.window_state(info, Instant::now());
        self.flush();
    }

    /// The window became visible, or hidden (nothing is painted while it is hidden).
    pub fn window_visible(&mut self, visible: bool) {
        self.driver.window_visible(visible, Instant::now());
        self.flush();
    }

    /// The frames rendered since the last call were painted.
    pub fn painted(&mut self) {
        self.painted_at(Instant::now());
    }

    /// The frames rendered by `at` were painted, known at `at`. Returns whether frames rendered
    /// since are still waiting for their paint.
    pub fn painted_at(&mut self, at: Instant) -> bool {
        let waiting = self.driver.painted(at);
        self.flush();
        waiting
    }

    /// A frame trace ended (`frame_trace`): its report, now.
    pub fn frame_trace_done(&mut self, report: serde_json::Map<String, serde_json::Value>) {
        self.driver.frame_trace_done(report, Instant::now());
    }

    /// A `scroll_trace` ended (`Driver::scroll_trace_done`).
    pub fn scroll_trace_done(&mut self, report: serde_json::Map<String, serde_json::Value>) {
        self.driver.scroll_trace_done(report, Instant::now());
        self.flush();
    }

    fn flush(&mut self) {
        for Outgoing { conn, line } in self.driver.take_outbox() {
            let Some(connection) = self.connections.get(&conn) else {
                continue;
            };
            // Full: the client is a whole queue behind; it is cut rather than let the app's
            // memory grow. Gone: the client went away.
            if connection.send(line).is_err() {
                if let Some(connection) = self.connections.remove(&conn) {
                    connection.cut();
                }
                self.half_closed.remove(&conn);
                self.driver.disconnected(conn);
            }
        }
        // A client that stopped sending still gets every reply it is owed; its connection closes
        // once the last one is queued (the writer sends what is queued, then lets go).
        let done: Vec<ConnId> = self
            .half_closed
            .iter()
            .copied()
            .filter(|conn| !self.driver.owes(*conn))
            .collect();
        for conn in done {
            self.half_closed.remove(&conn);
            self.driver.disconnected(conn);
            if let Some(connection) = self.connections.remove(&conn) {
                connection.finish();
            }
        }
    }
}
