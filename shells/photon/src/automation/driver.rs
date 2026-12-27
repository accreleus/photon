//! The driver: applies requests to the [`AppModel`], answers them, and records the timing events.
//!
//! GPUI-free. The view calls it in three places: [`Driver::handle`] for each request line (on the
//! main thread, where the model lives), [`Driver::rendered`] from its `render` with the screen it
//! is about to draw, and [`Driver::poll`] often (every pump turn, ~16 ms) to follow the player's
//! phase, the waits and the act deadlines. What only the view can do (move focus, capture the
//! window) goes through [`PilotHost`]. The headless test drives it the same way with no window.

use quasar_client_core::timing::{Duration, Instant};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use quasar_client_core::input_capture::{CaptureState, Disposition};
use quasar_client_core::player::{ActiveSession, PlaybackPhase, PlayerProblem, PlayerState};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::protocol::{
    self, fields, same_name, snake_case, Act, Command, ConnId, ElementOp, NavigateTo, Predicate,
    WindowOp,
};
use crate::elements::{self, ElementKind, Target};
use crate::model::AppModel;
use crate::runtime::AudioHolds;
use crate::screens::Screen;

/// How long an act may go without the screen changing before `act_no_change`.
pub const ACT_NO_CHANGE: Duration = Duration::from_secs(2);
/// How many events are kept for replay and for `wait_for {"event"}`.
const HISTORY: usize = 4096;

/// What only the view can do.
pub trait PilotHost {
    /// Give keyboard focus to the element with this id.
    fn focus(&mut self, id: &str) -> Result<(), String>;
    /// Write a PNG of the app's window to `path`; its width and height in pixels.
    fn screenshot(&mut self, path: &Path) -> Result<(u32, u32), String>;
    /// Quit the app as Cmd-Q does (the session is ended first). Deferred: the answer to `quit` is
    /// queued before the app goes, though a client should not count on reading it.
    fn quit(&mut self);
    /// Bring the app to the front and make its window key (`activate`). A host with no window
    /// does nothing.
    fn activate(&mut self) {}
    /// The element of `screen`'s focus map that has keyboard focus now, if any (`state`'s
    /// `focused`). `None` where the host cannot tell.
    fn focused(&mut self, screen: &Screen) -> Option<String> {
        let _ = screen;
        None
    }
    /// Press and let go `keystroke` in the window, as AppKit hands GPUI a key (`key`). Refused by
    /// a host with no window.
    fn key(&mut self, keystroke: &str) -> Result<(), String> {
        let _ = keystroke;
        Err("this host has no window".into())
    }
    /// Click the element `id` with real mouse events at the centre of where it was laid out
    /// (`click`). Refused by a host with no window, or when `id` was not drawn.
    fn click(&mut self, id: &str) -> Result<(), String> {
        let _ = id;
        Err("this host has no window".into())
    }
    /// Where the frame drawn last laid `id` out, `[x, y, width, height]` in window points
    /// (`bounds`). `None` when it was not drawn or the host draws nothing.
    fn bounds(&mut self, id: &str) -> Option<[f32; 4]> {
        let _ = id;
        None
    }
    /// Choose the menu bar item named `item` as AppKit's menu does (`menu`). Refused by a host
    /// with no window, or when no enabled item has that name.
    fn menu(&mut self, item: &str) -> Result<(), String> {
        let _ = item;
        Err("this host has no menu bar".into())
    }
    /// Start a frame-interval trace (`frame_trace`); the view reports it with
    /// [`Driver::frame_trace_done`]. Refused by a host with no window.
    fn frame_trace(&mut self, spec: protocol::FrameTraceSpec) -> Result<(), String> {
        let _ = spec;
        Err("this host draws no frames".into())
    }
    /// Start a scroll trace (`scroll_trace`); the view reports it with
    /// [`Driver::scroll_trace_done`]. Refused by a host with no window.
    fn scroll_trace(
        &mut self,
        spec: crate::automation::scroll_trace::ScrollTraceSpec,
    ) -> Result<(), String> {
        let _ = spec;
        Err("this host has no window to scroll".into())
    }
    /// Minimise or restore the window, or post a system-defined event (`act` `minimize`,
    /// `deminiaturize`, `system_event`). Refused by a host with no window.
    fn window_op(&mut self, op: WindowOp) -> Result<(), String> {
        let _ = op;
        Err("this host has no window".into())
    }
}

/// A line for one connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub conn: ConnId,
    pub line: String,
}

struct Recorded {
    seq: u64,
    name: String,
    line: Value,
}

struct Wait {
    conn: ConnId,
    id: Value,
    predicate: Predicate,
    deadline: Instant,
    /// Events with a later sequence number count for `{"event": …}`.
    after: u64,
    /// Frames painted when it arrived, for `{"frame_painted": true}`.
    paints: u64,
}

struct PendingAct {
    target: String,
    received: Instant,
    /// The screen drawn last when the act arrived (`None`: nothing drawn yet).
    before: Option<Screen>,
    /// Frames rendered before the act arrived and not yet painted: they show the screen as it
    /// was, so their paints do not answer it.
    older: usize,
}

/// The session being followed: its phase and the loader steps it reached.
#[derive(Default)]
struct SessionTrack {
    app_id: Option<Uuid>,
    session_id: Option<Uuid>,
    phase: Option<PlaybackPhase>,
    /// `launch`, `signaling_open`, `pc_connected`, `first_frame`, `input_open`: ms since main.
    steps: BTreeMap<&'static str, u64>,
    /// How many of the loader's steps the player's published state has said are done
    /// (`signal.*` events).
    signaled: usize,
    /// When the launch was asked for (the loader's clock starts there): its reveal cap counts
    /// from it.
    launched: Option<Instant>,
}

/// The loader as last painted: how many steps its rail showed done, whether it stalled, and
/// whether a failure card or the revealed stream was painted.
#[derive(Default)]
struct PaintedLoader {
    done: usize,
    stall: Option<&'static str>,
    waiting: bool,
    up: bool,
    failure: bool,
}

fn terminal(phase: PlaybackPhase) -> bool {
    use PlaybackPhase::*;
    matches!(phase, Stopped | Failed | Rejected | TakenOver)
}

/// The kind of screen, as events and `wait_for {"screen"}` name it.
pub fn screen_kind(screen: &Screen) -> &'static str {
    screen.kind()
}

/// Frames presented in core's stream-health window (the present-interval samples). Core keeps no
/// running total of presented frames, so this is the best count `PlayerState` has.
fn frames_in_window(session: &ActiveSession) -> u64 {
    session
        .stream_health
        .present_interval_ms
        .map_or(0, |intervals| u64::from(intervals.samples))
}

pub struct Driver {
    origin: Instant,
    /// The last `frame_trace`'s report (`state`'s `frame_trace`).
    frame_trace: Option<Value>,
    /// The last `scroll_trace`'s report (`state`'s `scroll_trace`).
    scroll_trace: Option<Value>,
    history: VecDeque<Recorded>,
    next_seq: u64,
    subscribed: BTreeSet<ConnId>,
    waits: Vec<Wait>,
    acts: Vec<PendingAct>,
    /// The screen on the last frame painted.
    drawn: Option<Screen>,
    /// Frames rendered and not yet painted, oldest first, with when each was rendered
    /// ([`Driver::drawing`]).
    unpainted: Vec<(Screen, Instant, Option<&'static str>)>,
    /// `app_started`, `window_shown`, `home_visible`, `library_visible`: ms since main.
    timeline: BTreeMap<&'static str, u64>,
    session: SessionTrack,
    /// The loader on the last painted frame (`loader.*` events are stamped at paint).
    loader: PaintedLoader,
    /// Paint callbacks so far (`{"frame_painted": true}`).
    paints: u64,
    /// When the last launch act arrived: the loader's `launch` step of the next session.
    launch_requested: Option<Instant>,
    /// The `t_ms` of the last event sent: no event goes out with an earlier one.
    last_t_ms: u64,
    outbox: Vec<Outgoing>,
    /// The player's problem as last reported (`problem` events): its classification, so a new
    /// one is reported once.
    problem: Option<Value>,
    /// The lifecycle's named state as last reported (`lifecycle` events, U9).
    life: Option<Value>,
    /// The launch whose `audio_hold` events were said, and how many.
    audio_holds: (Option<u64>, usize),
    /// The window as AppKit last reported it: key (receives keys) and visible (some of it is on
    /// screen). `None` until reported.
    window_key: Option<bool>,
    window_visible: Option<bool>,
    /// The window's frame, full screen and display as the view last reported it (U11).
    window: Option<WindowInfo>,
    /// What of the HUD the last painted frame drew (level, open section), for `hud` events.
    hud_shown: Option<(&'static str, Option<&'static str>)>,
    /// When the last `hud` act arrived: the next painted bar's `summon_ms`.
    hud_asked: Option<Instant>,
    /// An act or a synthetic input was applied since [`Driver::take_acted`]: the view draws it at
    /// once. A query (`state`, `wait_for`, `events`, a screenshot) changes nothing on screen.
    acted: bool,
    /// The last request was a synthetic pad's state, or a reading that draws nothing
    /// ([`Driver::take_quiet`]).
    quiet: bool,
    /// The pump's quiet mode (`quiet`): it follows the model every `protocol::QUIET_TURN`.
    quiet_turns: bool,
    /// The frame log (`frames`): when each frame was rendered and when each paint was stamped,
    /// the last [`FRAME_LOG`] of each.
    rendered_at: VecDeque<Instant>,
    painted_at: VecDeque<Instant>,
    /// The pilot's turns on the main thread (at least every `PILOT_TURN`, 16 ms, while it is
    /// free): a gap between them is the main thread busy. The `frames` log's `turns_ms`.
    turns_at: VecDeque<Instant>,
    /// The frames that first drew a controller's focus move ([`Driver::pad_moved`]): the
    /// `frames` log's `pad_moved_ms`, when each was rendered.
    pad_moved_at: VecDeque<Instant>,
    /// A controller moved focus since the last frame rendered.
    pad_moved: bool,
}

/// How many frames the `frames` log keeps: over a minute at 60 fps.
const FRAME_LOG: usize = 8192;

/// The most a `frames` reply may weigh: well inside the socket's line limit
/// (`server::MAX_LINE`, 1 MiB), whatever the app's uptime makes each number's length.
const FRAMES_REPLY_MAX: usize = 512 * 1024;

/// The `frames` reply: both logs, the oldest entries dropped (and counted in `dropped`) until the
/// line fits [`FRAMES_REPLY_MAX`].
fn frames_reply(
    mut rendered: Vec<f64>,
    mut painted: Vec<f64>,
    mut turns: Vec<f64>,
    mut moved: Vec<f64>,
    t_ms: u64,
) -> Map<String, Value> {
    let mut dropped = 0;
    loop {
        let reply = fields([
            ("rendered_ms", json!(rendered)),
            ("painted_ms", json!(painted)),
            ("turns_ms", json!(turns)),
            ("pad_moved_ms", json!(moved)),
            ("dropped", json!(dropped)),
            ("t_ms", json!(t_ms)),
        ]);
        let size = Value::Object(reply.clone()).to_string().len();
        if size <= FRAMES_REPLY_MAX
            || (rendered.is_empty() && painted.is_empty() && turns.is_empty() && moved.is_empty())
        {
            return reply;
        }
        // Drop the oldest eighth of each, at least one entry.
        for log in [&mut rendered, &mut painted, &mut turns, &mut moved] {
            let cut = (log.len() / 8).max(1).min(log.len());
            log.drain(..cut);
            dropped += cut;
        }
    }
}

#[cfg(test)]
mod audio_hold_tests {
    use super::*;
    use crate::runtime::AudioHold;

    /// Every change is said once, with its own time; a launch that replaced another one between two
    /// looks starts over, also when it has as many changes.
    #[test]
    fn each_change_of_the_hold_is_said_once_for_its_launch() {
        let origin = Instant::now();
        let mut driver = Driver::new(origin);
        let holds = |launch: u64, changes: &[(u64, bool)]| AudioHolds {
            launch: Some(launch),
            changes: changes
                .iter()
                .map(|(ms, held)| AudioHold {
                    at: origin + Duration::from_millis(*ms),
                    held: *held,
                    attached: true,
                })
                .collect(),
        };
        driver.follow_audio_hold(&holds(1, &[(10, true)]));
        driver.follow_audio_hold(&holds(1, &[(10, true), (20, false), (30, true)]));
        driver.follow_audio_hold(&holds(1, &[(10, true), (20, false), (30, true)]));
        driver.follow_audio_hold(&holds(2, &[(40, true), (50, false), (60, true)]));
        let said: Vec<(u64, bool)> = driver
            .events()
            .filter(|event| event["event"] == json!("audio_hold"))
            .map(|event| {
                let (at, held) = (event["t_ms"].as_u64(), event["held"].as_bool());
                (at.unwrap(), held.unwrap())
            })
            .collect();
        let all = [
            (10, true),
            (20, false),
            (30, true),
            (40, true),
            (50, false),
            (60, true),
        ];
        assert_eq!(said, all);
    }
}

#[cfg(test)]
mod frames_reply_tests {
    use super::*;

    #[test]
    fn a_full_log_fits_the_line_limit() {
        // A full log after a day's uptime: every number at its longest.
        let long: Vec<f64> = (0..FRAME_LOG)
            .map(|i| 86_400_000.0 + i as f64 + 0.1)
            .collect();
        let reply = frames_reply(long.clone(), long.clone(), long.clone(), long, 86_400_000);
        let size = Value::Object(reply.clone()).to_string().len();
        assert!(size <= FRAMES_REPLY_MAX, "{size}");
        assert_eq!(reply["dropped"], 0, "8192 of each fit without dropping");
        // Ten times the log still answers within the limit, the oldest dropped.
        let huge: Vec<f64> = (0..FRAME_LOG * 10).map(|i| 1e9 + i as f64 + 0.1).collect();
        let reply = frames_reply(huge.clone(), huge.clone(), huge.clone(), huge, 0);
        assert!(Value::Object(reply.clone()).to_string().len() <= FRAMES_REPLY_MAX);
        assert!(reply["dropped"].as_u64().unwrap() > 0);
        assert_eq!(
            reply["rendered_ms"].as_array().unwrap().last().unwrap(),
            &json!(1e9 + (FRAME_LOG * 10 - 1) as f64 + 0.1)
        );
    }
}

/// The `resources` reply: one `platform::resources` reading, in bytes, nanoseconds and counts, with
/// what the reading took (`cost_us`).
fn resources_reply(
    threads: bool,
    t_ms: u64,
) -> Result<Map<String, Value>, (String, Map<String, Value>)> {
    let started = Instant::now();
    let reading = crate::platform::resources::read(threads).map_err(|error| (error, Map::new()))?;
    let cost_us = started.elapsed().as_secs_f64() * 1e6;
    let mut reply = fields([
        ("t_ms", json!(t_ms)),
        ("footprint_bytes", json!(reading.footprint_bytes)),
        (
            "lifetime_max_footprint_bytes",
            json!(reading.lifetime_max_footprint_bytes),
        ),
        ("resident_bytes", json!(reading.resident_bytes)),
        ("cpu_user_ns", json!(reading.cpu_user_ns)),
        ("cpu_system_ns", json!(reading.cpu_system_ns)),
        ("wakeups_idle", json!(reading.wakeups_idle)),
        ("wakeups_interrupt", json!(reading.wakeups_interrupt)),
        (
            "timer_wakeups",
            json!(reading.timer_wakeups.map(|(bin_1, bin_2)| [bin_1, bin_2])),
        ),
        ("gpu_ns", json!(reading.gpu_ns)),
        ("energy_nj", json!(reading.energy_nj)),
        ("cost_us", json!((cost_us * 10.0).round() / 10.0)),
    ]);
    if threads {
        reply.insert("thread_count".into(), json!(reading.threads.len()));
        reply.insert(
            "threads".into(),
            json!(reading
                .threads
                .iter()
                .map(|thread| json!({
                    "id": thread.id,
                    "name": thread.name,
                    "cpu_ns": thread.cpu_ns,
                    "main": thread.caller,
                }))
                .collect::<Vec<_>>()),
        );
    }
    Ok(reply)
}

impl Driver {
    /// A driver whose clock starts at `origin` (the `Instant` taken in `main`): `app_started`.
    pub fn new(origin: Instant) -> Self {
        let mut driver = Driver {
            origin,
            frame_trace: None,
            scroll_trace: None,
            history: VecDeque::new(),
            next_seq: 0,
            subscribed: BTreeSet::new(),
            waits: Vec::new(),
            acts: Vec::new(),
            drawn: None,
            unpainted: Vec::new(),
            rendered_at: VecDeque::new(),
            painted_at: VecDeque::new(),
            turns_at: VecDeque::new(),
            pad_moved_at: VecDeque::new(),
            pad_moved: false,
            timeline: BTreeMap::new(),
            session: SessionTrack::default(),
            audio_holds: (None, 0),
            loader: PaintedLoader::default(),
            paints: 0,
            launch_requested: None,
            last_t_ms: 0,
            outbox: Vec::new(),
            problem: None,
            life: None,
            window_key: None,
            window_visible: None,
            window: None,
            hud_shown: None,
            hud_asked: None,
            acted: false,
            quiet: false,
            quiet_turns: false,
        };
        driver.timeline.insert("app_started", 0);
        driver.emit("app_started", origin, Map::new());
        driver
    }

    fn ms(&self, at: Instant) -> u64 {
        u64::try_from(at.saturating_duration_since(self.origin).as_millis()).unwrap_or(u64::MAX)
    }

    /// The lines to send, in order.
    pub fn take_outbox(&mut self) -> Vec<Outgoing> {
        std::mem::take(&mut self.outbox)
    }

    fn send(&mut self, conn: ConnId, line: String) {
        self.outbox.push(Outgoing { conn, line });
    }

    /// Record and send an event that happened at `at`. Events go out in the order they are
    /// recorded, and `t_ms` never goes backwards in that order: an event whose own time is
    /// earlier than one already sent (an act stamped when the socket thread read it) carries
    /// the stream's time as `t_ms` and its own as `source_t_ms`.
    fn emit(&mut self, name: &str, at: Instant, mut fields: Map<String, Value>) {
        let source = self.ms(at);
        let t_ms = source.max(self.last_t_ms);
        self.last_t_ms = t_ms;
        if t_ms != source {
            fields.insert("source_t_ms".into(), json!(source));
        }
        let line = protocol::event(name, t_ms, fields);
        self.next_seq += 1;
        let text = line.to_string();
        for conn in self.subscribed.clone() {
            self.send(conn, text.clone());
        }
        self.history.push_back(Recorded {
            seq: self.next_seq,
            name: name.to_owned(),
            line,
        });
        if self.history.len() > HISTORY {
            self.history.pop_front();
        }
    }

    /// A frame trace ended: its report goes out as the `frame_trace` event and stays as
    /// `state`'s `frame_trace`.
    pub fn frame_trace_done(&mut self, report: Map<String, Value>, at: Instant) {
        self.frame_trace = Some(Value::Object(report.clone()));
        self.emit("frame_trace", at, report);
    }

    /// A scroll trace ended: its report goes out as the `scroll_trace` event and stays as
    /// `state`'s `scroll_trace`.
    pub fn scroll_trace_done(&mut self, report: Map<String, Value>, at: Instant) {
        self.scroll_trace = Some(Value::Object(report.clone()));
        self.emit("scroll_trace", at, report);
    }

    /// The events recorded so far (oldest first, at most the last 4096).
    pub fn events(&self) -> impl Iterator<Item = &Value> {
        self.history.iter().map(|recorded| &recorded.line)
    }

    /// Whether `conn` still has a `wait_for` to be answered.
    pub fn owes(&self, conn: ConnId) -> bool {
        self.waits.iter().any(|wait| wait.conn == conn)
    }

    /// A connection went away: its subscription and waits go with it.
    pub fn disconnected(&mut self, conn: ConnId) {
        self.subscribed.remove(&conn);
        self.waits.retain(|wait| wait.conn != conn);
        self.outbox.retain(|outgoing| outgoing.conn != conn);
    }

    // --- requests --------------------------------------------------------------------------------

    /// Whether an act or a synthetic input was applied since the last call.
    pub fn take_acted(&mut self) -> bool {
        std::mem::take(&mut self.acted)
    }

    /// Whether the request just handled was a synthetic pad's state: nothing for the view to
    /// draw. Outside a session the UI's poll reads the pad as a real one and redraws when it
    /// acts; a draw for the request itself put a frame just before the poll's, whose draw at
    /// once then waited out `PAINT_NOW_GAP` (the catalogue walk's press-to-paint).
    pub fn take_quiet(&mut self) -> bool {
        std::mem::take(&mut self.quiet)
    }

    /// Whether the pump is in quiet mode (`quiet`): it waits `protocol::QUIET_TURN` between
    /// turns instead of 16 ms.
    pub fn quiet_turns(&self) -> bool {
        self.quiet_turns
    }

    /// A synthetic input, routed through game input as a real one is. A pad's state draws
    /// nothing itself ([`Driver::take_quiet`]); a key or a mouse report is drawn at once.
    fn input(
        &mut self,
        model: &AppModel,
        input: crate::model::platform::Synthetic,
    ) -> Option<crate::model::platform::Injected> {
        use crate::model::platform::Synthetic;
        if matches!(input, Synthetic::Gamepad(_) | Synthetic::GamepadRemoved(_)) {
            self.quiet = true;
        } else {
            self.acted = true;
        }
        model.inject_input(input)
    }

    /// Apply one request line from `conn`, received at `received`, and answer it (a `wait_for`
    /// that does not hold yet is answered later, by [`Driver::poll`] or [`Driver::rendered`]).
    pub fn handle(
        &mut self,
        model: &mut AppModel,
        host: &mut dyn PilotHost,
        conn: ConnId,
        line: &str,
        received: Instant,
    ) {
        let request = match protocol::parse(line) {
            Ok(request) => request,
            Err(refused) => {
                let line = protocol::error(&refused.id, &refused.error, Map::new());
                return self.send(conn, line);
            }
        };
        let id = request.id;
        let answer = match request.command {
            Command::State => {
                let mut state = self.state(model, received);
                state.insert("focused".into(), json!(host.focused(&model.screen())));
                Ok(state)
            }
            Command::Act(act) => {
                self.acted = true;
                self.act(model, host, act, received)
            }
            Command::Input(input) => match self.input(model, input) {
                Some(injected) => Ok(fields([
                    (
                        "disposition",
                        match injected.disposition {
                            Some(Disposition::Swallow) => json!("swallow"),
                            Some(Disposition::PassToUi) => json!("pass_to_ui"),
                            None => Value::Null,
                        },
                    ),
                    ("capture", json!(capture_name(injected.capture))),
                    ("t_ms", json!(self.ms(received))),
                ])),
                None => Err((
                    "no game input: there is no session view to route it to".to_owned(),
                    Map::new(),
                )),
            },
            Command::WaitFor { predicate, timeout } => {
                let wait = Wait {
                    conn,
                    id: id.clone(),
                    predicate,
                    deadline: received + timeout,
                    after: self.next_seq,
                    paints: self.paints,
                };
                if self.holds(&wait, Some(model)) {
                    Ok(fields([("t_ms", json!(self.ms(Instant::now())))]))
                } else {
                    self.waits.push(wait);
                    return;
                }
            }
            Command::Screenshot { path } => match host.screenshot(&path) {
                Ok((width, height)) => Ok(fields([
                    ("path", json!(path.display().to_string())),
                    ("width", json!(width)),
                    ("height", json!(height)),
                ])),
                Err(error) => Err((error, Map::new())),
            },
            Command::Events { subscribe, replay } => {
                let line = protocol::ok(&id, fields([("subscribed", json!(subscribe))]));
                self.send(conn, line);
                if subscribe {
                    if replay && !self.subscribed.contains(&conn) {
                        let lines: Vec<String> =
                            self.history.iter().map(|r| r.line.to_string()).collect();
                        for line in lines {
                            self.send(conn, line);
                        }
                    }
                    self.subscribed.insert(conn);
                } else {
                    self.subscribed.remove(&conn);
                }
                return;
            }
            Command::Bench {
                arm,
                press,
                keycode,
            } => self.bench(model, arm, press, keycode, received),
            Command::Frames { reset } => {
                let ms = |at: &Instant| {
                    (at.saturating_duration_since(self.origin).as_secs_f64() * 10_000.0).round()
                        / 10.0
                };
                let rendered: Vec<f64> = self.rendered_at.iter().map(ms).collect();
                let painted: Vec<f64> = self.painted_at.iter().map(ms).collect();
                let turns: Vec<f64> = self.turns_at.iter().map(ms).collect();
                let moved: Vec<f64> = self.pad_moved_at.iter().map(ms).collect();
                if reset {
                    self.rendered_at.clear();
                    self.painted_at.clear();
                    self.turns_at.clear();
                    self.pad_moved_at.clear();
                }
                Ok(frames_reply(
                    rendered,
                    painted,
                    turns,
                    moved,
                    self.ms(Instant::now()),
                ))
            }
            Command::Key { keystroke } => {
                // Which key is not said while a secure field has focus.
                let screen = model.screen();
                let secure = host.focused(&screen).is_some_and(|id| {
                    elements::text_fields(&screen)
                        .iter()
                        .any(|field| field.id == id && field.kind == ElementKind::SecureField)
                });
                let target = if secure { "key" } else { keystroke.as_str() };
                self.record_act(target, "key", received);
                match host.key(&keystroke) {
                    Ok(()) => Ok(self.acted(received)),
                    Err(error) => Err((error, Map::new())),
                }
            }
            Command::Click { target } => {
                self.record_act(&target, "pointer", received);
                match host.click(&target) {
                    Ok(()) => Ok(self.acted(received)),
                    Err(error) => Err((error, Map::new())),
                }
            }
            Command::Bounds { target } => match host.bounds(&target) {
                Some([x, y, width, height]) => Ok(fields([
                    ("x", json!(x)),
                    ("y", json!(y)),
                    ("width", json!(width)),
                    ("height", json!(height)),
                ])),
                None => Err((
                    format!("\"{target}\" was not drawn in the last frame"),
                    Map::new(),
                )),
            },
            Command::Menu { item } => {
                self.record_act(&item, "menu", received);
                match host.menu(&item) {
                    Ok(()) => Ok(self.acted(received)),
                    Err(error) => Err((error, Map::new())),
                }
            }
            Command::FrameTrace(spec) => host
                .frame_trace(spec)
                .map(|()| fields([("started", json!(true))]))
                .map_err(|error| (error, Map::new())),
            Command::ScrollTrace(spec) => host
                .scroll_trace(spec)
                .map(|()| fields([("started", json!(true))]))
                .map_err(|error| (error, Map::new())),
            Command::Quit => {
                host.quit();
                Ok(Map::new())
            }
            Command::Activate => {
                host.activate();
                // What AppKit said last; the `window_key` event says when it took effect.
                Ok(fields([(
                    "window",
                    json!({"key": self.window_key, "visible": self.window_visible}),
                )]))
            }
            Command::Privacy { mask_identity } => {
                model.set_mask_identity(mask_identity);
                Ok(fields([("mask_identity", json!(mask_identity))]))
            }
            Command::FakeAudio {
                mic,
                prompt_grants,
                remove,
                restore,
            } => fake_audio(mic, prompt_grants, remove, restore),
            Command::FakeLink { link } => fake_link(&link),
            Command::Resources { threads } => {
                // A reading draws nothing, so it never puts a frame into what it measures.
                self.quiet = true;
                resources_reply(threads, self.ms(Instant::now()))
            }
            Command::Quiet { on } => {
                self.quiet = true;
                self.quiet_turns = on;
                Ok(fields([("quiet", json!(on))]))
            }
        };
        let line = match answer {
            Ok(fields) => protocol::ok(&id, fields),
            Err((error, fields)) => protocol::error(&id, &error, fields),
        };
        self.send(conn, line);
    }

    /// `bench`: arm or disarm the meter, send a key for input-to-photon, answer the report.
    fn bench(
        &mut self,
        model: &mut AppModel,
        arm: Option<bool>,
        press: bool,
        keycode: u32,
        received: Instant,
    ) -> Result<Map<String, Value>, (String, Map<String, Value>)> {
        use quasar_client_core::bench::BenchTap;
        use quasar_client_core::input::{InputPlatform, RawInput};
        match arm {
            Some(true) => model.set_bench_tap(Some(BenchTap::new())),
            Some(false) => model.set_bench_tap(None),
            None => {}
        }
        let tap = model.bench_tap();
        if press {
            let Some(tap) = tap.as_ref() else {
                return Err(("bench is not armed".to_owned(), Map::new()));
            };
            let key = |pressed| {
                crate::model::platform::Synthetic::Raw(RawInput::Key {
                    platform: InputPlatform::Macos,
                    keycode,
                    pressed,
                    repeat: false,
                    flags: 0,
                })
            };
            // Stamped before it goes, as the web client stamps `pressKey`.
            let sent_ms = unix_ms_now();
            let down = self.input(model, key(true));
            let routed =
                down.is_some_and(|injected| injected.disposition == Some(Disposition::Swallow));
            let _ = self.input(model, key(false));
            if !routed {
                return Err((
                    "the key did not reach the game: capture the input first (act click session.video)"
                        .to_owned(),
                    Map::new(),
                ));
            }
            tap.with(|meter| meter.note_input_sent(sent_ms));
        }
        let mut answer = fields([
            ("armed", json!(tap.is_some())),
            ("t_ms", json!(self.ms(received))),
        ]);
        if let Some(tap) = tap {
            if let Value::Object(report) = tap.report_json() {
                answer.extend(report);
            }
        }
        Ok(answer)
    }

    /// One act, applied through the same `AppModel` call the element's action makes.
    fn act(
        &mut self,
        model: &mut AppModel,
        host: &mut dyn PilotHost,
        act: Act,
        received: Instant,
    ) -> Result<Map<String, Value>, (String, Map<String, Value>)> {
        let fail = |error: String| (error, Map::new());
        let screen = model.screen();
        let (target, kind) = match act {
            Act::Couch(on) => {
                // View > Couch Mode's call (its chord's), or a set state.
                self.record_act("couch", "couch", received);
                match on {
                    Some(on) => {
                        model.set_couch(on);
                    }
                    None => {
                        model.toggle_couch();
                    }
                }
                let mut out = self.acted(received);
                out.insert("couch".into(), json!(model.couch_on()));
                return Ok(out);
            }
            Act::Window(op) => {
                // The window, not the screen: nothing on it changes, so no `act_no_change` is
                // waited for. AppKit says when it took effect (`window_visibility`, `window_key`).
                self.emit(
                    "act",
                    received,
                    fields([("target", json!("window")), ("kind", json!(op.name()))]),
                );
                host.window_op(op).map_err(fail)?;
                let mut out = self.acted(received);
                out.insert(
                    "window".into(),
                    json!({"key": self.window_key, "visible": self.window_visible}),
                );
                return Ok(out);
            }
            Act::Escape => {
                // A real Escape key through the window (the pilot's `key`): the HUD's `Cancel`
                // binding steps back; it never ends the session. The key lands after this turn,
                // so the answer cannot say the level; the next painted frame shows it.
                self.record_act("escape", "escape", received);
                host.key("escape").map_err(fail)?;
                return Ok(self.acted(received));
            }
            Act::Hud => {
                // The summon chord's call (U8): open the HUD at rest, close it open; captured, it
                // releases first. The paint that shows it answers `screen_changed_after_act`
                // and a `hud` event (summon to visible).
                self.record_act("hud", "hud", received);
                self.hud_asked = Some(received);
                model.hud_summon().map_err(fail)?;
                let mut out = self.acted(received);
                if let Screen::Session(crate::screens::Session { hud: Some(hud), .. }) =
                    model.screen()
                {
                    out.insert("hud".into(), json!(hud.level.name()));
                    // A summon that closed the HUD has no bar to time.
                    if !matches!(
                        hud.level,
                        crate::model::hud::Level::Bar | crate::model::hud::Level::Shelf
                    ) {
                        self.hud_asked = None;
                    }
                }
                return Ok(out);
            }
            Act::Navigate(to) => {
                if !matches!(screen, Screen::Frame(_)) {
                    return Err(fail(format!(
                        "no frame on screen (the {} screen)",
                        screen_kind(&screen)
                    )));
                }
                let target = match to {
                    NavigateTo::Route(route) => route.name(),
                    NavigateTo::Back => "back",
                    NavigateTo::Forward => "forward",
                };
                let palette_was_open = model.palette_open();
                let moved = match to {
                    NavigateTo::Route(route) => model.navigate(route),
                    NavigateTo::Back => model.go_back(),
                    NavigateTo::Forward => model.go_forward(),
                };
                let palette_closed = palette_was_open && !model.palette_open();
                if !moved && !palette_closed {
                    return Err(fail(format!(
                        "navigate {target}: nothing to do (already there, or no route that way)"
                    )));
                }
                self.record_act(&format!("nav.{target}"), "navigate", received);
                return Ok(self.acted(received));
            }
            Act::Palette(command) => {
                use crate::screens::PaletteCommand;
                let Screen::Frame(frame) = &screen else {
                    return Err(fail(format!(
                        "no frame on screen (the {} screen)",
                        screen_kind(&screen)
                    )));
                };
                let open = frame.palette.is_some();
                if !open && !matches!(command, PaletteCommand::Toggle | PaletteCommand::Open) {
                    return Err(fail("the palette is not open".into()));
                }
                let name = match command {
                    PaletteCommand::Toggle => "toggle",
                    PaletteCommand::Open => "open",
                    PaletteCommand::Up => "up",
                    PaletteCommand::Down => "down",
                    PaletteCommand::Run => "run",
                    PaletteCommand::Play => "play",
                    PaletteCommand::Close => "close",
                };
                self.record_act(&format!("palette.{name}"), "palette", received);
                model.palette_command(command);
                return Ok(self.acted(received));
            }
            Act::EndSession => {
                if !matches!(screen, Screen::Session(_)) {
                    return Err(fail("no session on screen".into()));
                }
                self.record_act("end_session", "end_session", received);
                // What the screen offers: the loader's Cancel, the failure card's Back to game,
                // else End session.
                if model.failure_held() {
                    model.failure_back();
                } else if !model.cancel_launch() && !model.end_session() {
                    return Err(fail("no runtime".into()));
                }
                return Ok(self.acted(received));
            }
            Act::Play { app_id } => {
                let Some(library) = screen.library() else {
                    return Err(fail("the library is not on screen".into()));
                };
                if !library.can_launch {
                    return Err(fail("this build cannot play".into()));
                }
                if !library.items.iter().any(|item| item.id == app_id) {
                    return Err(fail(format!("app {app_id} is not in the library")));
                }
                // As the tile's Play: the model's call, through the launch guard.
                let target = elements::app_launch(app_id);
                self.record_act(&target, "play", received);
                model.activate(&target).map_err(fail)?;
                self.launch_requested = Some(received);
                return Ok(self.acted(received));
            }
            Act::Element { target, op } => (target, op),
        };
        let element = actionable(&screen, &target).map_err(fail)?;
        let element = &element;
        // A pilot drives this app unattended: a press that would put up macOS's real microphone
        // prompt (TCC never asked yet) is refused, so an automated run can never show one. The
        // offline stack's fake audio has no real prompt (`fake-engine`); with the real one, a
        // person grants or denies Photon in System Settings first.
        if !cfg!(feature = "fake-engine")
            && target == elements::HUD_MIC
            && model.mic_permission() == crate::model::audio::MicPermission::NotDetermined
        {
            return Err(fail(
                "hud.mic would show macOS's microphone prompt: grant or deny Photon in System \
                 Settings first (pilot runs never show a real prompt)"
                    .into(),
            ));
        }
        let decoded = Target::parse(&target).ok_or_else(|| fail("unknown element id".into()))?;
        let (op_name, element_kind) = (kind.name(), element.kind.as_str());
        let refuse = || {
            fail(format!(
                "\"{op_name}\" cannot be applied to a {element_kind} (\"{target}\")"
            ))
        };
        if let ElementOp::Focus = kind {
            host.focus(&target).map_err(fail)?;
            self.record_act(&target, "focus", received);
            return Ok(self.acted(received));
        }
        match (&kind, element.kind) {
            (ElementOp::Type(_), ElementKind::TextField | ElementKind::SecureField) => {}
            (ElementOp::Toggle(_), ElementKind::Checkbox) => {}
            (ElementOp::Click, ElementKind::Button | ElementKind::Checkbox) => {}
            (ElementOp::Click, ElementKind::Surface) => {}
            _ => return Err(refuse()),
        }
        self.record_act(&target, kind.name(), received);
        match (decoded, kind) {
            (Target::Fixed(fixed), ElementOp::Type(text)) => match fixed {
                elements::ADD_SERVER_ADDRESS => model.address_changed(&text),
                elements::SIGN_IN_EMAIL => model.email_changed(&text),
                elements::SIGN_IN_PASSWORD => model.password_changed(&text),
                elements::LIBRARY_SEARCH => model.library_query_changed(&text),
                elements::PALETTE_SEARCH => model.palette_query_changed(&text),
                _ => return Err(refuse()),
            },
            // The Account page's fields (its passwords, the rename field).
            (Target::Account(id), ElementOp::Type(text)) => model.account_field_changed(&id, &text),
            (Target::Fixed(elements::SIGN_IN_REMEMBER), ElementOp::Toggle(value)) => {
                model.remember_changed(value);
            }
            (Target::Fixed(elements::SIGN_IN_REMEMBER), ElementOp::Click) => {
                let Screen::SignIn(sign_in) = &screen else {
                    return Err(refuse());
                };
                model.remember_changed(!sign_in.remember_password);
            }
            // Home's Play, a game page's Play, the launch options' Play now and a takeover's Take
            // back: a launch (or a resume), as a tile's Play (its loader steps start here).
            (
                Target::Fixed(
                    fixed @ (elements::HOME_HERO_LAUNCH
                    | elements::GAME_LAUNCH
                    | elements::LOADER_FAILURE_TAKE_BACK
                    | elements::GAME_OPTIONS_LAUNCH),
                ),
                ElementOp::Click,
            ) => {
                model.activate(fixed).map_err(fail)?;
                self.launch_requested = Some(received);
            }
            (Target::Fixed(fixed), ElementOp::Click) => click(model, fixed)?,
            (Target::ServerOpen(id), ElementOp::Click) => model.open_server(id),
            (Target::ServerRemove(id), ElementOp::Click) => model.ask_remove(id),
            // A tile's Play (the library's, a rail's): the model call its click makes, a launch.
            (Target::Launch(_) | Target::HomeTileLaunch(..), ElementOp::Click) => {
                model.activate(&target).map_err(fail)?;
                self.launch_requested = Some(received);
            }
            // The library's tiles, hearts, segments, chips, letters and the palette's rows: the
            // model call their click makes.
            (
                Target::Open(_)
                | Target::Favourite(_)
                | Target::Kind(_)
                | Target::Sort(_)
                | Target::Genre(_)
                | Target::Letter(_)
                | Target::PaletteItem(_)
                | Target::HomeTile(..)
                | Target::LaunchOption(_)
                | Target::Hud(_)
                | Target::Account(_),
                ElementOp::Click,
            ) => model.activate(&target).map_err(fail)?,
            _ => return Err(refuse()),
        }
        Ok(self.acted(received))
    }

    fn record_act(&mut self, target: &str, kind: &str, received: Instant) {
        self.acts.push(PendingAct {
            target: target.to_owned(),
            received,
            before: self
                .unpainted
                .last()
                .map(|(screen, _, _)| screen)
                .or(self.drawn.as_ref())
                .cloned(),
            older: self.unpainted.len(),
        });
        self.emit(
            "act",
            received,
            fields([("target", json!(target)), ("kind", json!(kind))]),
        );
    }

    fn acted(&self, received: Instant) -> Map<String, Value> {
        fields([("t_ms", json!(self.ms(received)))])
    }

    // --- the view's frames and the pump's turns -----------------------------------------------

    /// The view is rendering `screen` (from its `render`). Nothing is stamped yet: the frame has
    /// not been painted. Returns whether this is the first frame waiting for its paint, so the
    /// view arms one paint hook ([`Driver::painted`]) per batch of frames.
    /// A controller's d-pad moved focus (`view::apply_ui_commands`): the next frame rendered is
    /// the first to draw it (the `frames` log's `pad_moved_ms`), what a press's latency is
    /// measured to. The first frame painted after a press may be one that does not show it yet.
    pub fn pad_moved(&mut self) {
        self.pad_moved = true;
    }

    /// The pilot took a turn on the main thread now (the `frames` log's `turns_ms`).
    pub fn turn(&mut self, at: Instant) {
        if self.turns_at.len() == FRAME_LOG {
            self.turns_at.pop_front();
        }
        self.turns_at.push_back(at);
    }

    pub fn drawing(&mut self, screen: &Screen) -> bool {
        let now = Instant::now();
        if self.rendered_at.len() == FRAME_LOG {
            self.rendered_at.pop_front();
        }
        self.rendered_at.push_back(now);
        if std::mem::take(&mut self.pad_moved) {
            if self.pad_moved_at.len() == FRAME_LOG {
                self.pad_moved_at.pop_front();
            }
            self.pad_moved_at.push_back(now);
        }
        self.unpainted.push((screen.clone(), now, None));
        self.unpainted.len() == 1
    }

    /// The window became key, or stopped being key: a `window_key` event when it changed.
    pub fn window_key(&mut self, key: bool, at: Instant) {
        if self.window_key.replace(key) != Some(key) {
            self.emit("window_key", at, fields([("key", json!(key))]));
        }
    }

    /// The window's frame, full screen and display (U11): a `window_fullscreen` event when its
    /// full screen changed (`fullscreen`, and the frame), stamped when the view saw it.
    pub fn window_state(&mut self, info: WindowInfo, at: Instant) {
        let before = self.window.as_ref().map(|window| window.fullscreen);
        if before.is_some_and(|was| was != info.fullscreen) {
            self.emit(
                "window_fullscreen",
                at,
                fields([
                    ("fullscreen", json!(info.fullscreen)),
                    ("frame", json!(info.frame)),
                ]),
            );
        }
        self.window = Some(info);
    }

    /// The window became visible, or hidden (covered by another app's window, minimized, on
    /// another Space, the display asleep): a `window_visibility` event when it changed. While it
    /// is hidden GPUI stops drawing it (its display link is stopped), so nothing is painted and a
    /// `screen` or `element` wait cannot be answered until it shows again.
    pub fn window_visible(&mut self, visible: bool, at: Instant) {
        if self.window_visible.replace(visible) != Some(visible) {
            self.emit(
                "window_visibility",
                at,
                fields([("visible", json!(visible))]),
            );
        }
    }

    /// The frames rendered by `at` were painted, `at` being when the view knew it (the first
    /// display refresh after they were presented, README "Events and timings"). Each frame in
    /// turn: the first is `window_shown`; a new kind of screen is `screen`; the first library with
    /// rows is `library_visible`; and every act whose screen the frame changed gets its latency.
    /// Returns whether frames rendered after `at` are still waiting for their paint.
    pub fn painted(&mut self, at: Instant) -> bool {
        self.paints += 1;
        if self.painted_at.len() == FRAME_LOG {
            self.painted_at.pop_front();
        }
        self.painted_at.push_back(at);
        let waiting = self.unpainted.iter().position(|(_, drawn, _)| *drawn > at);
        let later = waiting.map_or_else(Vec::new, |first| self.unpainted.split_off(first));
        for (screen, _, stage_art) in std::mem::replace(&mut self.unpainted, later) {
            self.frame_painted(&screen, at, stage_art);
        }
        self.settle_waits(None, at);
        !self.unpainted.is_empty()
    }

    /// What the frame [`Driver::drawing`] last took showed on the session's stage
    /// (`AppModel::stage_art_shown`), known once the view has asked for its art.
    pub fn stage_art(&mut self, shown: Option<&'static str>) {
        if let Some(last) = self.unpainted.last_mut() {
            last.2 = shown;
        }
    }

    /// [`Driver::drawing`] and [`Driver::painted`] at once (a host with no paint to wait for).
    pub fn rendered(&mut self, screen: &Screen, at: Instant) {
        self.unpainted.push((screen.clone(), at, None));
        self.painted(at);
    }

    fn frame_painted(&mut self, screen: &Screen, at: Instant, stage_art: Option<&'static str>) {
        if !self.timeline.contains_key("window_shown") {
            let t = self.ms(at);
            self.timeline.insert("window_shown", t);
            self.emit("window_shown", at, Map::new());
        }
        let kind = screen_kind(screen);
        if self.drawn.as_ref().map(screen_kind) != Some(kind) {
            self.emit("screen", at, fields([("kind", json!(kind))]));
        }
        if let Some(library) = screen.library() {
            if !library.items.is_empty() && !self.timeline.contains_key("library_visible") {
                let t = self.ms(at);
                self.timeline.insert("library_visible", t);
                self.emit(
                    "library_visible",
                    at,
                    fields([("apps", json!(library.items.len()))]),
                );
            }
        }
        if let Screen::Frame(crate::screens::Frame {
            page: crate::screens::Page::Home(home),
            ..
        }) = screen
        {
            // Home with every section answered (no skeleton): cold start to Home.
            if home.settled && home.status.is_none() && !self.timeline.contains_key("home_visible")
            {
                let t = self.ms(at);
                self.timeline.insert("home_visible", t);
                let hero = match &home.hero {
                    crate::screens::HeroPanel::Featured(_) => "featured",
                    crate::screens::HeroPanel::Welcome => "welcome",
                    crate::screens::HeroPanel::Loading => "loading",
                    crate::screens::HeroPanel::None => "none",
                };
                let rails: Vec<Value> = home
                    .rails
                    .iter()
                    .map(|rail| json!({"kind": rail.kind, "tiles": rail.tiles.len()}))
                    .collect();
                self.emit(
                    "home_visible",
                    at,
                    fields([("hero", json!(hero)), ("rails", json!(rails))]),
                );
            }
        }
        self.loader_painted(screen, at);
        self.hud_painted(screen, at);
        let mut changed = Vec::new();
        for mut act in std::mem::take(&mut self.acts) {
            if act.older > 0 {
                act.older -= 1;
                self.acts.push(act);
            } else if act.before.as_ref() != Some(screen) {
                changed.push(act);
            } else {
                self.acts.push(act);
            }
        }
        // A loader (or a switch) on screen: what its stage showed in this frame, so a launch's
        // act says whether its art was there at once (council round 2).
        let stage = match screen {
            Screen::Session(session) if session.loader.is_some() => stage_art,
            _ => None,
        };
        for act in changed {
            let latency = at.saturating_duration_since(act.received);
            let mut event = fields([
                ("target", json!(act.target)),
                ("latency_ms", json!(latency.as_secs_f64() * 1000.0)),
                ("kind", json!(kind)),
            ]);
            if let Some(stage) = stage {
                event.insert("stage_art".into(), json!(stage));
            }
            self.emit("screen_changed_after_act", at, event);
        }
        self.drawn = Some(screen.clone());
    }

    /// The HUD's events (U8), from what this painted frame shows: `hud` when what is drawn of it
    /// changes (`level`: hidden, pill, bar, shelf; `tab` with the shelf), with `summon_ms` from
    /// the latest summon act to this paint when it is the summon showing.
    fn hud_painted(&mut self, screen: &Screen, at: Instant) {
        // A summon no paint answered within 5 s is not timed later by an unrelated one.
        if self
            .hud_asked
            .is_some_and(|asked| at.saturating_duration_since(asked) > Duration::from_secs(5))
        {
            self.hud_asked = None;
        }
        let shown = match screen {
            Screen::Session(crate::screens::Session { hud: Some(hud), .. }) => {
                Some((hud.level.name(), hud.tab.map(|tab| tab.name())))
            }
            _ => None,
        };
        if shown == self.hud_shown {
            return;
        }
        self.hud_shown = shown;
        let Some((level, tab)) = shown else {
            return;
        };
        let mut out = fields([("level", json!(level)), ("tab", json!(tab))]);
        // Only the frame that shows the summoned bar answers it (a pill painted on the way, as
        // capture is released first, does not).
        if matches!(level, "bar" | "shelf") {
            if let Some(asked) = self.hud_asked.take() {
                out.insert(
                    "summon_ms".into(),
                    json!(at.saturating_duration_since(asked).as_secs_f64() * 1000.0),
                );
            }
        }
        self.emit("hud", at, out);
    }

    /// The loader's events, from what this painted frame shows (U7): each rail step the frame
    /// shows done for the first time (`loader.<step>`), a stall appearing (`loader.stall`), a
    /// capacity wait (`loader.waiting`), the handoff to the stream (`loader.revealed`), and a
    /// failure card (`loader.failure`). Stamped at paint, so a step's time is when the person
    /// could see it.
    fn loader_painted(&mut self, screen: &Screen, at: Instant) {
        use crate::model::loader::{StepState, STEP_NAMES};
        let Screen::Session(session) = screen else {
            if self.loader.up {
                self.loader = PaintedLoader::default();
            }
            return;
        };
        let session_id = json!(self.session.session_id.map(|id| id.to_string()));
        if let Some(card) = &session.failure {
            if !self.loader.failure {
                self.loader.failure = true;
                self.emit(
                    "loader.failure",
                    at,
                    fields([
                        ("session_id", session_id),
                        ("title", json!(card.failure.title)),
                        ("log_tail", json!(card.failure.log_tail.is_some())),
                    ]),
                );
            }
            return;
        }
        let Some(view) = &session.loader else {
            if self.loader.up {
                self.loader.up = false;
                // Every step the stream was revealed on is done, including any the last frame
                // with the loader had not shown yet.
                for (index, step) in STEP_NAMES.iter().enumerate().skip(self.loader.done) {
                    self.stamp_step(index, step, at, &session_id);
                }
                self.loader.done = STEP_NAMES.len();
                self.emit("loader.revealed", at, fields([("session_id", session_id)]));
            }
            return;
        };
        if !self.loader.up {
            self.loader = PaintedLoader {
                up: true,
                ..PaintedLoader::default()
            };
        }
        let done = view
            .rail
            .iter()
            .take_while(|state| **state == StepState::Done)
            .count();
        for (index, step) in STEP_NAMES
            .iter()
            .enumerate()
            .take(done)
            .skip(self.loader.done)
        {
            self.stamp_step(index, step, at, &session_id);
        }
        self.loader.done = self.loader.done.max(done);
        let stall = view.stall.as_ref().map(|stall| stall.title);
        if stall != self.loader.stall {
            if let Some(verdict) = &view.stall {
                self.emit(
                    "loader.stall",
                    at,
                    fields([
                        ("session_id", session_id.clone()),
                        ("kind", json!(verdict.kind)),
                        ("title", json!(verdict.title)),
                        ("step", json!(view.step)),
                        ("elapsed_ms", json!(view.elapsed_ms)),
                    ]),
                );
            }
            self.loader.stall = stall;
        }
        let waiting = view.waiting.is_some();
        if waiting && !self.loader.waiting {
            if let Some(wait) = &view.waiting {
                self.emit(
                    "loader.waiting",
                    at,
                    fields([
                        ("title", json!(wait.title)),
                        ("seconds", json!(wait.seconds)),
                        ("attempt", json!(wait.attempt)),
                    ]),
                );
            }
        }
        self.loader.waiting = waiting;
    }

    fn stamp_step(&mut self, index: usize, step: &'static str, at: Instant, session_id: &Value) {
        if self.session.steps.contains_key(step) {
            return;
        }
        let t = self.ms(at);
        self.session.steps.insert(step, t);
        self.emit(
            &format!("loader.{step}"),
            at,
            fields([
                ("session_id", session_id.clone()),
                ("index", json!(index)),
                ("inferred", json!(false)),
            ]),
        );
    }

    /// Follow the player (phase and loader events), report artwork paints, expire acts that
    /// changed nothing, and answer the waits that now hold or have timed out.
    pub fn poll(&mut self, model: &AppModel, now: Instant) {
        // Only with a driver running does the model keep artwork paints for it.
        model.watch_art_paints();
        for paint in model.take_art_paints() {
            self.emit(
                "art_paint",
                paint.at,
                fields([
                    ("app_id", json!(paint.app_id.to_string())),
                    ("cache", json!(paint.cache.as_str())),
                ]),
            );
        }
        let snapshot = model.player_snapshot();
        let state = snapshot.as_ref().map(|published| &*published.state);
        self.follow_session(state, now);
        if let Some(published) = &snapshot {
            self.follow_audio_hold(&published.audio_holds);
            self.follow_signals(&published.state, published.at, &published.steps_at);
        }
        self.follow_problem(model, state, now);
        self.follow_life(model, now);
        let (stale, live): (Vec<PendingAct>, Vec<PendingAct>) = std::mem::take(&mut self.acts)
            .into_iter()
            .partition(|act| now.saturating_duration_since(act.received) >= ACT_NO_CHANGE);
        self.acts = live;
        for act in stale {
            self.emit(
                "act_no_change",
                now,
                fields([
                    ("target", json!(act.target)),
                    ("waited_ms", json!(ACT_NO_CHANGE.as_millis() as u64)),
                ]),
            );
        }
        self.settle_waits(Some(model), now);
    }

    fn follow_session(&mut self, state: Option<&PlayerState>, now: Instant) {
        let Some(session) = state.and_then(|state| state.session.as_ref()) else {
            if self.session.phase.take().is_some() {
                let id = self.session.session_id.map(|id| id.to_string());
                self.emit(
                    "phase",
                    now,
                    fields([("phase", json!("none")), ("session_id", json!(id))]),
                );
            }
            return;
        };
        let previous = self.session.phase;
        let replaced = match previous {
            None => true,
            Some(previous) => {
                self.session.app_id != Some(session.app_id)
                    || matches!(
                        (self.session.session_id, session.id),
                        (Some(old), Some(new)) if old != new
                    )
                    || (terminal(previous) && !terminal(session.phase))
            }
        };
        if replaced {
            self.session = SessionTrack {
                app_id: Some(session.app_id),
                session_id: session.id,
                phase: None,
                steps: BTreeMap::new(),
                signaled: 0,
                launched: None,
            };
            // The launch is when the person asked for it, if they did through the driver.
            let asked = self.launch_requested.take().unwrap_or(now);
            self.session.launched = Some(asked);
            let t = self.ms(asked);
            self.session.steps.insert("launch", t);
        }
        if session.id.is_some() {
            self.session.session_id = session.id;
        }
        let session_id = json!(self.session.session_id.map(|id| id.to_string()));
        if self.session.phase != Some(session.phase) {
            self.session.phase = Some(session.phase);
            self.emit(
                "phase",
                now,
                fields([
                    ("phase", json!(snake_case(session.phase.name()))),
                    ("session_id", session_id.clone()),
                    ("app_id", json!(session.app_id.to_string())),
                ]),
            );
        }
    }

    /// An `audio_hold` event for each publish that changed the hold of the host's sound, or whether an
    /// engine is attached to play it, stamped when the worker published it: also for those that came
    /// and went between two polls.
    fn follow_audio_hold(&mut self, holds: &AudioHolds) {
        if self.audio_holds.0 != holds.launch {
            self.audio_holds = (holds.launch, 0);
        }
        let session_id = json!(self.session.session_id.map(|id| id.to_string()));
        let seen = std::mem::replace(&mut self.audio_holds.1, holds.changes.len());
        for (index, change) in holds.changes.iter().enumerate().skip(seen) {
            // The fake says what it does now, which is the latest change.
            let latest = index + 1 == holds.changes.len();
            let engine = (latest && change.attached)
                .then(engine_audio_held)
                .flatten();
            self.emit(
                "audio_hold",
                change.at,
                fields([
                    ("held", json!(change.held)),
                    ("attached", json!(change.attached)),
                    ("engine", json!(engine)),
                    ("session_id", session_id.clone()),
                ]),
            );
        }
    }

    /// A `signal.<step>` event for each loader step the player's published state says is done for
    /// the first time, stamped when the worker published the snapshot that first showed it done
    /// (`steps_at`; `at`, the latest publish, if it has none): the signal a painted
    /// `loader.<step>` answers. Done as a paint lights it (`steps_signalled`): the rail's count,
    /// or every step once the signals alone reveal the stream, as the handoff paints them.
    fn follow_signals(
        &mut self,
        state: &PlayerState,
        at: Instant,
        steps_at: &[Option<Instant>; crate::model::loader::STEP_COUNT],
    ) {
        use crate::model::loader::{steps_signalled, REVEAL_CAP_MS, STEP_NAMES};
        let Some(session) = state.session.as_ref() else {
            return;
        };
        if terminal(session.phase) || self.session.session_id.is_none() {
            return;
        }
        let since = self
            .session
            .launched
            .map(|launched| at.saturating_duration_since(launched).as_millis() as u64);
        let done = steps_signalled(&session.progress, session.server_state.as_ref(), since);
        // A step the reveal cap lit (no publish stamped it): signalled when the cap ran out, or
        // at this publish if that is sooner, never after the paint the cap allowed.
        let capped_at = self
            .session
            .launched
            .map(|launched| (launched + Duration::from_millis(REVEAL_CAP_MS)).min(at));
        let session_id = json!(self.session.session_id.map(|id| id.to_string()));
        for (index, step) in STEP_NAMES
            .iter()
            .enumerate()
            .take(done)
            .skip(self.session.signaled)
        {
            self.emit(
                &format!("signal.{step}"),
                steps_at[index].or(capped_at).unwrap_or(at),
                fields([("session_id", session_id.clone()), ("index", json!(index))]),
            );
        }
        self.session.signaled = self.session.signaled.max(done);
    }

    /// A `problem` event when the player's problem appears or its classification changes, and
    /// `{"kind": "none"}` when it goes.
    fn follow_problem(&mut self, model: &AppModel, state: Option<&PlayerState>, now: Instant) {
        let current = state
            .and_then(|state| state.problem.as_ref())
            .map(classification);
        if current == self.problem {
            return;
        }
        let mut event = match &current {
            Some(Value::Object(classified)) => classified.clone(),
            _ => fields([("kind", json!("none"))]),
        };
        if let Some(problem) = state.and_then(|state| state.problem.as_ref()) {
            event.insert("message".into(), json!(model.masked(&problem.message)));
        }
        self.problem = current;
        self.emit("problem", now, event);
    }

    /// A `lifecycle` event when the session's named state (U9: `continue_playing`, `rejoining`,
    /// `taken_over`, `host_lost`, `rejoin_expired`, `ended`, …), its focus or its session
    /// changes. The rejoin's countdown is in `state`, not an event per second.
    fn follow_life(&mut self, model: &AppModel, now: Instant) {
        let life = model.life();
        let current = json!({
            "state": life.state,
            "focus": life.focus,
            "session_id": life.session_id.map(|id| id.to_string()),
            "app_id": life.app_id.map(|id| id.to_string()),
        });
        if self.life.as_ref() == Some(&current) {
            return;
        }
        let Value::Object(event) = current.clone() else {
            return;
        };
        self.life = Some(current);
        self.emit("lifecycle", now, event);
    }

    // --- waits -------------------------------------------------------------------------------------

    fn holds(&self, wait: &Wait, model: Option<&AppModel>) -> bool {
        match &wait.predicate {
            Predicate::Screen(kind) => self
                .drawn
                .as_ref()
                .is_some_and(|screen| same_name(screen_kind(screen), kind)),
            Predicate::Element(id) => self
                .drawn
                .as_ref()
                .is_some_and(|screen| elements::elements(screen).iter().any(|e| e.id == *id)),
            Predicate::Event(name) => self
                .history
                .iter()
                .any(|recorded| recorded.seq > wait.after && recorded.name == *name),
            Predicate::Phase(name) => model.is_some_and(|model| {
                let state = model.player_state();
                match state.as_ref().and_then(|state| state.session.as_ref()) {
                    Some(session) => same_name(session.phase.name(), name),
                    None => same_name("none", name),
                }
            }),
            Predicate::Problem(kind) => model.is_some_and(|model| {
                model
                    .player_state()
                    .and_then(|state| state.problem)
                    .is_some_and(|problem| {
                        same_name(kind, "any")
                            || same_name(&snake_case(&format!("{:?}", problem.kind)), kind)
                    })
            }),
            Predicate::FramesAtLeast(frames) => model.is_some_and(|model| {
                model
                    .player_state()
                    .and_then(|state| state.session)
                    .is_some_and(|session| frames_in_window(&session) >= *frames)
            }),
            Predicate::ArtSettled(settled) => {
                model.is_some_and(|model| self.art_settled(model) == Some(*settled))
            }
            Predicate::FramePainted => self.paints > wait.paints,
            Predicate::RoomSettled(settled) => {
                model.is_some_and(|model| model.room_frame().moving != *settled)
            }
        }
    }

    /// Whether every tile the library drew last shows its art or its placeholder (`None`: no
    /// library with rows was drawn last). The grid draws only the rows near its viewport
    /// (`model::grid`), so the tiles it did not draw show nothing and are not counted; at least
    /// one tile must have been drawn.
    fn art_settled(&self, model: &AppModel) -> Option<bool> {
        let library = self.drawn.as_ref()?.library()?;
        if library.items.is_empty() {
            return None;
        }
        let shown = model.art_shown();
        let drawn: Vec<&&str> = library
            .items
            .iter()
            .filter_map(|item| shown.get(&item.id))
            .collect();
        Some(!drawn.is_empty() && drawn.iter().all(|kind| **kind != "skeleton"))
    }

    /// Answer every wait that holds; with the model, also every wait that has timed out.
    fn settle_waits(&mut self, model: Option<&AppModel>, now: Instant) {
        let waits = std::mem::take(&mut self.waits);
        let mut kept = Vec::new();
        for wait in waits {
            if self.holds(&wait, model) {
                let line = protocol::ok(&wait.id, fields([("t_ms", json!(self.ms(now)))]));
                self.send(wait.conn, line);
            } else if let (Some(model), true) = (model, now >= wait.deadline) {
                let state = Value::Object(self.state(model, now));
                let line = protocol::error(&wait.id, "timeout", fields([("state", state)]));
                self.send(wait.conn, line);
            } else {
                kept.push(wait);
            }
        }
        self.waits = kept;
    }

    // --- state ---------------------------------------------------------------------------------

    /// What `state` answers: the screen (passwords as their length), its elements, the player's
    /// phase and session, the loader steps, the timeline and a stats snapshot.
    pub fn state(&self, model: &AppModel, now: Instant) -> Map<String, Value> {
        let screen = model.screen();
        let player = model.player_state();
        let session = player.as_ref().and_then(|state| state.session.as_ref());
        let elements: Vec<Value> = elements::elements(&screen)
            .into_iter()
            .map(|element| {
                let mut value = json!({
                    "id": element.id,
                    "kind": element.kind.as_str(),
                    "label": element.label,
                    "enabled": element.enabled,
                });
                // A kit control says, as drawn, which registry action it is and its role
                // (#13): read from the frame drawn last, not from a second table.
                if let Some((action, label)) = crate::theme::drawn_action(&element.id) {
                    value["action"] = json!(action.as_str());
                    value["role"] = json!(match action.spec().role() {
                        quasar_client_core::ui::Role::Destructive => "destructive",
                        quasar_client_core::ui::Role::Neutral => "neutral",
                    });
                    value["drawn_label"] = json!(label);
                }
                value
            })
            .collect();
        let stats = match (player.as_ref(), session) {
            (Some(state), Some(session)) => stats(state, session),
            _ => Value::Null,
        };
        fields([
            ("t_ms", json!(self.ms(now))),
            (
                "screen",
                redacted(
                    serde_json::to_value(&screen).unwrap_or_else(|error| json!(error.to_string())),
                ),
            ),
            ("elements", Value::Array(elements)),
            ("drawn", json!(self.drawn.as_ref().map(screen_kind))),
            ("route", route_value(&screen)),
            (
                "phase",
                json!(session.map(|session| snake_case(session.phase.name()))),
            ),
            (
                "session_id",
                json!(session
                    .and_then(|session| session.id)
                    .map(|id| id.to_string())),
            ),
            (
                "app_id",
                json!(session.map(|session| session.app_id.to_string())),
            ),
            ("loader_steps_ms", json!(self.session.steps)),
            ("loader", loader_value(&screen)),
            ("timeline_ms", json!(self.timeline)),
            ("can_play", json!(model.can_play())),
            (
                "frame_trace",
                self.frame_trace.clone().unwrap_or(Value::Null),
            ),
            (
                "scroll_trace",
                self.scroll_trace.clone().unwrap_or(Value::Null),
            ),
            (
                "art",
                json!(model
                    .art_shown()
                    .iter()
                    .map(|(id, kind)| (id.to_string(), json!(kind)))
                    .collect::<serde_json::Map<String, Value>>()),
            ),
            ("stats", stats),
            (
                "problem",
                player
                    .as_ref()
                    .and_then(|state| state.problem.as_ref())
                    .map_or(Value::Null, |problem| {
                        let mut value = classification(problem);
                        value["message"] = json!(model.masked(&problem.message));
                        value
                    }),
            ),
            (
                "life",
                serde_json::to_value(model.life()).unwrap_or(Value::Null),
            ),
            ("build", build()),
            ("mask_identity", json!(model.masks_identity())),
            (
                "audio_hold",
                json!({
                    "held": player.as_ref().is_some_and(|state| state.stream_audio_held),
                    "engine": engine_audio_held(),
                }),
            ),
            (
                "hud_art",
                json!(model
                    .hud_art_shown()
                    .iter()
                    .map(|(id, kind)| (id.to_string(), json!(kind)))
                    .collect::<serde_json::Map<String, Value>>()),
            ),
            ("window", self.window_value()),
            ("video", video_value(model)),
            ("menus", menus_value(model)),
            ("audio", audio_value(model)),
            // Couch mode (`model::couch`): whether it is on, the form the screens are laid out
            // in, and its on-screen keyboard (a secure field's text as its length only).
            ("couch", json!(model.couch_on())),
            ("form", json!(form_name(model.layout_form()))),
            (
                "keyboard",
                model
                    .keyboard_view()
                    .and_then(|keyboard| serde_json::to_value(keyboard).ok())
                    .unwrap_or(Value::Null),
            ),
        ])
    }

    /// `state`'s `window`: key and visible as AppKit said, and (U11) full screen, the frame from
    /// the display's top-left, the backing scale and refresh rate, what the preferences keep and
    /// Launch in full screen.
    fn window_value(&self) -> Value {
        let mut value = json!({"key": self.window_key, "visible": self.window_visible});
        if let Some(info) = &self.window {
            value["fullscreen"] = json!(info.fullscreen);
            value["frame"] = json!(info.frame.map(|(x, y, w, h)| json!({
                "x": x, "y": y, "width": w, "height": h
            })));
            value["scale"] = json!(info.scale);
            value["refresh_hz"] = json!(info.refresh_hz);
            value["saved"] = json!(info.saved.map(|(x, y, w, h, fullscreen)| json!({
                "x": x, "y": y, "width": w, "height": h, "fullscreen": fullscreen
            })));
            value["launch_fullscreen"] = json!(info.launch_fullscreen);
        }
        value
    }
}

/// The window as the view reports it to the driver (U11).
#[derive(Debug, Clone, PartialEq)]
pub struct WindowInfo {
    pub fullscreen: bool,
    /// Points from the top-left of the window's display: x, y, width, height.
    pub frame: Option<(f32, f32, f32, f32)>,
    pub scale: f32,
    pub refresh_hz: Option<isize>,
    /// The frame and full screen this Mac's preferences keep.
    pub saved: Option<(f32, f32, f32, f32, bool)>,
    pub launch_fullscreen: bool,
}

/// `state`'s `audio` (U12): macOS's microphone permission and the session's microphone, the
/// output devices, the output kept on this Mac and where the sound goes now; in the offline
/// stack the fake's prompt and System Settings counts too.
fn audio_value(model: &AppModel) -> Value {
    use crate::model::audio::Effective;
    let effective = match model.audio_effective() {
        Effective::SystemDefault => json!({"kind": "system_default"}),
        Effective::Device(uid) => json!({"kind": "device", "uid": uid}),
        Effective::Gone(saved) => json!({"kind": "gone", "uid": saved.uid, "name": saved.name}),
    };
    #[allow(unused_mut)]
    let mut value = json!({
        "mic_permission": model.mic_permission().name(),
        "mic": model.mic_on_screen(),
        "devices": model.output_devices(),
        "chosen": model.chosen_output(),
        "effective": effective,
    });
    #[cfg(feature = "fake-engine")]
    if let Some(fake) = crate::model::audio::installed_fake()
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
    {
        let state = fake.read();
        value["fake"] = json!({
            "prompts": state.prompts,
            "settings_opened": state.settings_opened,
        });
    }
    value
}

/// The pilot's `fake_link`: set the loss the offline stack's fake engine reports.
#[cfg_attr(not(feature = "fake-engine"), allow(unused_variables))]
fn fake_link(link: &str) -> Result<Map<String, Value>, (String, Map<String, Value>)> {
    #[cfg(feature = "fake-engine")]
    {
        use quasar_client_core::media_fake::{fake_link, set_fake_link, FakeLink};
        let wanted = FakeLink::parse(link).ok_or_else(|| {
            (
                format!("unknown link \"{link}\" (excellent, good, fair, poor)"),
                Map::new(),
            )
        })?;
        set_fake_link(wanted);
        Ok(fields([("link", json!(fake_link().name()))]))
    }
    #[cfg(not(feature = "fake-engine"))]
    Err(("fake_link needs a fake-engine build".to_owned(), Map::new()))
}

/// Whether the fake engine holds the host's sound (`fake-engine` builds; `None` otherwise).
fn engine_audio_held() -> Option<bool> {
    #[cfg(feature = "fake-engine")]
    {
        Some(quasar_client_core::media_fake::fake_audio_held())
    }
    #[cfg(not(feature = "fake-engine"))]
    {
        None
    }
}

/// The pilot's `fake_audio`: change the offline stack's fake (`fake-engine` builds only).
#[cfg_attr(not(feature = "fake-engine"), allow(unused_variables))]
fn fake_audio(
    mic: Option<String>,
    prompt_grants: Option<bool>,
    remove: Option<String>,
    restore: bool,
) -> Result<Map<String, Value>, (String, Map<String, Value>)> {
    #[cfg(feature = "fake-engine")]
    {
        use crate::model::audio::{fake_devices, MicPermission};
        let fake = crate::model::audio::installed_fake()
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .ok_or_else(|| ("no fake audio installed".to_owned(), Map::new()))?;
        let permission = match mic.as_deref() {
            None => None,
            Some(name) => Some(MicPermission::parse(name).ok_or_else(|| {
                (
                    format!("unknown permission \"{name}\" (not_determined, granted, denied, restricted)"),
                    Map::new(),
                )
            })?),
        };
        fake.edit(|state| {
            if let Some(permission) = permission {
                state.permission = permission;
            }
            if let Some(grants) = prompt_grants {
                state.prompt_grants = grants;
            }
            if restore {
                state.devices = fake_devices();
            }
            if let Some(uid) = &remove {
                state.devices.retain(|device| &device.uid != uid);
            }
        });
        let state = fake.read();
        Ok(fields([
            ("mic", json!(state.permission.name())),
            ("prompt_grants", json!(state.prompt_grants)),
            ("devices", json!(state.devices)),
        ]))
    }
    #[cfg(not(feature = "fake-engine"))]
    Err((
        "fake_audio needs a fake-engine build".to_owned(),
        Map::new(),
    ))
}

/// `state`'s `menus` (U11): the menu bar as it is set for this screen, menu by menu, each item's
/// name and whether it is enabled and checked (menus cannot be read offscreen; this is the table
/// the app hands AppKit, `screens::menus`).
/// `state`'s `form`: the form the screens are laid out in.
fn form_name(form: crate::device::Form) -> &'static str {
    match form {
        crate::device::Form::Mac => "mac",
        crate::device::Form::Desktop => "desktop",
        crate::device::Form::Phone => "phone",
        crate::device::Form::Pad => "pad",
        crate::device::Form::Tv => "tv",
    }
}

/// `state`'s `video` (owner review, 2026-11-25): where the last frame laid out the video region
/// (`region`), the box the picture's layer was scaled into (`fitted`), the picture inside it
/// (`picture`), the stage layer as Core Animation holds it (`applied`), the HUD's own rectangle
/// (`hud`, `null` when not drawn), whether the picture meets the HUD (`overlaps_hud`), the room's
/// motion (`moving`, `insets`, `duration_ms`), all in window points.
/// `null` before a session's picture was laid out.
fn video_value(model: &AppModel) -> Value {
    let Some(placed) = model.video_placed() else {
        return Value::Null;
    };
    let rect =
        |r: crate::model::Rect| json!({"x": r.x, "y": r.y, "width": r.width, "height": r.height});
    let hud = model.hud_rect();
    let overlaps = hud.is_some_and(|h| {
        let p = placed.picture;
        // A shared edge (to a hundredth of a point) is not an overlap.
        const E: f64 = 0.01;
        p.x + E < h.x + h.width
            && h.x + E < p.x + p.width
            && p.y + E < h.y + h.height
            && h.y + E < p.y + p.height
    });
    let room = model.room_frame();
    json!({
        "region": rect(placed.region),
        "fitted": rect(placed.fitted),
        // The stage layer as Core Animation holds it (its bounds, position and transform read
        // back): `fitted` once the frame that staged it has presented.
        "applied": model.applied_picture().map_or(Value::Null, rect),
        "duration_ms": crate::model::room::RoomMotion::DURATION_MS,
        // Motions started so far (an instant one under Reduce Motion counts): a transition ran.
        "motions": model.room_motions(),
        // Reduce Motion: every motion is instant (one frame).
        "reduce_motion": model.reduces_motion(),
        "picture": rect(placed.picture),
        "hud": hud.map_or(Value::Null, rect),
        "overlaps_hud": overlaps,
        "moving": room.moving,
        "insets": serde_json::to_value(room.insets).unwrap_or(Value::Null),
    })
}

fn menus_value(model: &AppModel) -> Value {
    let state = crate::screens::MenuState {
        launch_fullscreen: model.launch_fullscreen(),
        couch: model.couch_on(),
        ..crate::screens::MenuState::of(&model.screen(), model.form())
    };
    Value::Array(
        crate::screens::menus(state)
            .into_iter()
            .map(|menu| {
                let items: Vec<Value> = menu
                    .items
                    .into_iter()
                    .filter_map(|item| match item {
                        gpui::MenuItem::Action {
                            name,
                            disabled,
                            checked,
                            ..
                        } => Some(json!({
                            "name": name.to_string(),
                            "enabled": !disabled,
                            "checked": checked,
                        })),
                        _ => None,
                    })
                    .collect();
                json!({"menu": menu.name.to_string(), "items": items})
            })
            .collect(),
    )
}

/// The loader on `screen` (`state`'s `loader`): the step, the rail, a stall, a wait, a failure
/// card; `null` without one.
fn loader_value(screen: &Screen) -> Value {
    let Screen::Session(session) = screen else {
        return Value::Null;
    };
    if let Some(card) = &session.failure {
        return json!({
            "failure": card.failure.title,
            "log_tail": card.failure.log_tail.is_some(),
            "retryable": card.failure.retryable,
        });
    }
    let Some(view) = &session.loader else {
        return Value::Null;
    };
    json!({
        "step": view.step,
        "step_name": crate::model::loader::STEP_NAMES.get(view.step),
        "rail": view.rail,
        "headline": format!("{} {}", view.verb, view.word),
        "title": view.title,
        "status": view.status,
        "status_figure": view.status_figure,
        "elapsed": view.elapsed,
        "details_open": view.details_open,
        "line": view.line,
        "shader_percent": view.shader_percent,
        "stalled": view.stall.is_some(),
        "stall": view.stall,
        "waiting": view.waiting,
        "elapsed_ms": view.elapsed_ms,
    })
}

/// The frame's route (`state`'s `route`): `{"name", "app_id"}` (`app_id` for a game page only),
/// `null` outside the frame.
fn route_value(screen: &Screen) -> Value {
    let Screen::Frame(frame) = screen else {
        return Value::Null;
    };
    let app_id = match frame.route {
        crate::model::nav::Route::Game(id) => Some(id.to_string()),
        _ => None,
    };
    json!({
        "name": frame.route.name(),
        "app_id": app_id,
        "can_go_back": frame.can_go_back,
        "can_go_forward": frame.can_go_forward,
    })
}

/// The element `target` on `screen`, if an act may reach it: it is drawn, and enabled. As the UI
/// does, a disabled control takes no click, no text and no toggle.
pub fn actionable(screen: &Screen, target: &str) -> Result<elements::Element, String> {
    let element = elements::elements(screen)
        .into_iter()
        .find(|element| element.id == target)
        .ok_or_else(|| {
            format!(
                "no element \"{target}\" on the {} screen",
                screen_kind(screen)
            )
        })?;
    if !element.enabled {
        return Err(format!("\"{target}\" is disabled"));
    }
    Ok(element)
}

/// A button's click: the model method its action calls (`view::actions`).
fn click(model: &mut AppModel, id: &'static str) -> Result<(), (String, Map<String, Value>)> {
    match id {
        elements::ADD_SERVER_SUBMIT => model.submit_address(),
        elements::ADD_SERVER_SAVED_SERVERS | elements::SIGN_IN_CHANGE_SERVER => {
            model.change_server()
        }
        elements::CERTIFICATE_TRUST => model.trust_certificate(),
        elements::CERTIFICATE_BACK | elements::LAN_BACK => model.back(),
        elements::LAN_ACCEPT => model.accept_lan(),
        elements::SIGN_IN_SUBMIT => model.sign_in(),
        elements::SERVERS_ADD => model.add_server(),
        elements::REMOVE_CONFIRM => model.confirm_remove(),
        elements::REMOVE_CANCEL => model.cancel_remove(),
        elements::ALERT_NOT_REMEMBERED_DISMISS => model.dismiss_not_remembered(),
        // The frame's bar and pages: the call a controller's A makes on them.
        elements::NAV_BACK
        | elements::NAV_HOME
        | elements::NAV_LIBRARY
        | elements::FRAME_ACCOUNT_SETTINGS
        | elements::FRAME_CHANGE_SERVER
        | elements::FRAME_SIGN_OUT
        | elements::FRAME_SEARCH
        | elements::FRAME_ACCOUNT
        | elements::COUCH_LEAVE
        | elements::COUCH_STAY
        | elements::HOME_OPEN_LIBRARY
        | elements::HOME_HERO_OPEN
        | elements::HOME_RETRY
        | elements::LIBRARY_EMPTY_ACTION
        | elements::LIBRARY_GENRE_ALL
        | elements::GAME_LAUNCH
        | elements::GAME_FAVOURITE
        | elements::GAME_SETTINGS_CHANGE
        | elements::GAME_SETTINGS_RETRY
        | elements::GAME_SETTINGS_RECOMMENDED
        | elements::GAME_OPTIONS_CLOSE
        | elements::GAME_OPTIONS_CANCEL
        | elements::GAME_OPTIONS_DEFAULT
        | elements::GAME_RETRY
        | elements::GAME_MISSING
        | elements::LOADER_CANCEL
        | elements::LOADER_KEEP_WAITING
        | elements::LOADER_DETAILS
        | elements::TOAST_ACTION
        | elements::TOAST_DETAILS
        | elements::TOAST_DISMISS
        | elements::ADD_SERVER_DETAILS
        | elements::ADD_SERVER_CANCEL_LAUNCH
        | elements::ADD_SERVER_SWITCH
        | elements::LOADER_FAILURE_BACK
        | elements::LOADER_FAILURE_RETRY
        | elements::LOADER_FAILURE_COPY
        | elements::LOADER_FAILURE_DETAILS
        | elements::SUMMARY_DISMISS
        | elements::HUD_CAPTURE
        | elements::HUD_MIC
        | elements::HUD_MIC_SETTINGS
        | elements::HUD_SOUND_HERE
        | elements::HUD_FULLSCREEN
        | elements::HUD_CLOSE
        | elements::HUD_MENU
        | elements::HUD_STATS_SIMPLE
        | elements::HUD_STATS_DETAILED
        | elements::HUD_STATS_DETAILS
        | elements::HUD_INPUT_CAPTURE
        | elements::HUD_INPUT_SWAP_AB => model
            .activate(id)
            .map_err(|refused| (refused, Map::new()))?,
        elements::SESSION_END => {
            if !model.end_session() {
                return Err(("no runtime".to_owned(), Map::new()));
            }
        }
        elements::SESSION_VIDEO => (model.engage_hook())(),
        other => return Err((format!("\"{other}\" cannot be clicked"), Map::new())),
    }
    Ok(())
}

/// The screen as `state` sends it: whatever was typed as `user:password@` in an address is
/// replaced (the address field, the LAN warning's input, the address being checked). Passwords
/// are already only their length (`Masked`).
fn redacted(mut screen: Value) -> Value {
    fn scrub(value: Option<&mut Value>) {
        if let Some(Value::String(text)) = value {
            *text = without_userinfo(text);
        }
    }
    if let Some(props) = screen.get_mut("props") {
        scrub(props.get_mut("address"));
        if let Some(step) = props.get_mut("step").and_then(|step| step.get_mut("props")) {
            scrub(step.get_mut("input"));
            scrub(step.get_mut("base"));
        }
    }
    screen
}

/// `scheme://user:pass@host/…` (or the same without a scheme) with the userinfo replaced by
/// `<redacted>`. Text with no `@` in its authority (before the first `/`, `?` or `#`) is
/// unchanged.
pub fn without_userinfo(text: &str) -> String {
    let (scheme, rest) = match text.find("://") {
        Some(index) => text.split_at(index + 3),
        None => ("", text),
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    match rest[..authority_end].rfind('@') {
        Some(at) => format!("{scheme}<redacted>{}", &rest[at..]),
        None => text.to_owned(),
    }
}

fn capture_name(state: CaptureState) -> &'static str {
    match state {
        CaptureState::Released => "released",
        CaptureState::Captured => "captured",
        CaptureState::PointerLocked => "pointer_locked",
    }
}

/// A problem's classification, without its words: `kind` (core's `ProblemKind`), `retryable`,
/// `launch_refusal` (`LaunchOutcomeKind`), `launch_failure` (the stage and the engine's verdict)
/// and `retry_after_secs`, names in snake case.
fn classification(problem: &PlayerProblem) -> Value {
    let name = |debug: String| snake_case(debug.split(['(', ' ', '{']).next().unwrap_or(""));
    json!({
        "kind": name(format!("{:?}", problem.kind)),
        "retryable": problem.retryable,
        "launch_refusal": problem.launch_refusal.map(|refusal| name(format!("{refusal:?}"))),
        "launch_failure": problem.launch_failure.as_ref().map(|failure| json!({
            "stage": name(format!("{:?}", failure.stage)),
            "failure_kind": failure.failure_kind.as_ref().map(|kind| name(format!("{kind:?}"))),
        })),
        "retry_after_secs": problem.retry_after_secs,
    })
}

/// What this build of the app is: core's version and contract, the dev features compiled in, and
/// whether debug assertions are on (always, with the driver: a release build cannot have it).
fn build() -> Value {
    let features: Vec<&str> = [
        ("automation", cfg!(feature = "automation")),
        ("fake-engine", cfg!(feature = "fake-engine")),
        ("fixtures", cfg!(feature = "fixtures")),
        ("snapshots", cfg!(feature = "snapshots")),
    ]
    .into_iter()
    .filter_map(|(name, on)| on.then_some(name))
    .collect();
    json!({
        "core_version": quasar_client_core::CLIENT_BUILD_VERSION,
        "contract_version": quasar_client_core::CONTRACT_VERSION,
        "features": features,
        "debug_assertions": cfg!(debug_assertions),
    })
}

/// The stats snapshot: what `PlayerState` has about the stream.
fn stats(state: &PlayerState, session: &ActiveSession) -> Value {
    let health = &session.stream_health;
    let stream = session.stream.as_ref();
    json!({
        // PyroWave is an overlay on the session's standard codec (amendment 55): what the engine
        // decodes says which one is streaming.
        "codec": if session.decoded_codec.as_deref() == Some("video/pyrowave") {
            Some("pyrowave".to_owned())
        } else {
            stream.and_then(|stream| stream.codec.as_ref()).map(|codec| format!("{codec:?}").to_lowercase())
        },
        "decoded_codec": session.decoded_codec,
        // The engine left WebTransport for WebRTC in this session (OF2-P): the contract's reason.
        "transport_fallback": session.transport_fallback,
        "width": stream.map(|stream| stream.width),
        "height": stream.map(|stream| stream.height),
        "fps": stream.map(|stream| stream.fps),
        "bitrate_kbps": stream.map(|stream| stream.bitrate_kbps),
        "present_fps": health.present_fps,
        "decoded_fps": health.decoded_fps,
        "presented_decoded_ratio": health.presented_decoded_ratio,
        "bitrate_now_kbps": health.bitrate_now_kbps,
        "frames_in_window": frames_in_window(session),
        "frames_dropped_total": health.frames_dropped_total,
        "round_trip_ms": state.round_trip_ms,
        "stream_health": serde_json::to_value(health).unwrap_or(Value::Null),
    })
}

/// The wall clock in unix milliseconds: the clock bench mode's present times are on.
fn unix_ms_now() -> f64 {
    quasar_client_core::timing::SystemTime::now()
        .duration_since(quasar_client_core::timing::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}
