//! The wire: one JSON object per line. A request is `{"id": <n>, "cmd": "<name>", ...args}`; its
//! one response is `{"id": <n>, "ok": true, ...}` or `{"id": <n>, "ok": false, "error": "..."}`;
//! an event is `{"event": "<name>", "t_ms": <ms since main>, ...}`. Parsing and serialization only:
//! nothing here touches the model.

use quasar_client_core::timing::Duration;
use std::path::PathBuf;

use quasar_client_core::input::{GamepadButton, GamepadSnapshot, InputPlatform, RawInput};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::model::platform::Synthetic;

/// A connection to the socket.
pub type ConnId = u64;

/// The longest `wait_for` may wait.
pub const MAX_WAIT: Duration = Duration::from_secs(600);
/// A `wait_for` without `timeout_ms`.
pub const DEFAULT_WAIT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    /// Echoed in the response; `null` when the request had none.
    pub id: Value,
    pub command: Command,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    State,
    Act(Act),
    Input(Synthetic),
    WaitFor {
        predicate: Predicate,
        timeout: Duration,
    },
    Screenshot {
        path: PathBuf,
    },
    Events {
        subscribe: bool,
        /// Send the events recorded so far first (default on), so a client that connects after
        /// the window opened still sees `app_started` and `window_shown`.
        replay: bool,
    },
    /// Bench mode (`quasar_client_core::bench`): `arm` turns the meter on (a fresh one) or off;
    /// `press` sends one key, down and up, through game input and waits for its echo in the
    /// marker (input-to-photon). Always answers the report.
    Bench {
        arm: Option<bool>,
        press: bool,
        /// The macOS virtual keycode `press` sends (`kVK_ANSI_B`, 11, by default).
        keycode: u32,
    },
    /// The frame log since the last reset: when each frame was rendered and each paint stamped
    /// (ms since `main`), for a smoothness measure (`photon-e2e`'s `catalogue-perf`). `reset`
    /// clears it after answering.
    Frames {
        reset: bool,
    },
    /// A frame-interval trace over a scripted sequence (owner review 2026-11-25: "scrolling
    /// feels rigid"): for `frames` frames the view scrolls the page `scroll` points a frame
    /// (turning at either end) and, with `hover`, moves the pointer across the page; every frame
    /// is asked for at once. Answers at once; the `frame_trace` event and `state`'s
    /// `frame_trace` carry the report when it ends.
    FrameTrace(FrameTraceSpec),
    /// A real scroll through the window (owner review 2026-11-26): the events a trackpad fling or
    /// a mouse wheel sends, posted to the app through the window server, and what the page did
    /// with them frame by frame (`scroll_trace`). Answers at once; the `scroll_trace` event and
    /// `state`'s `scroll_trace` carry the report when the page has stopped.
    ScrollTrace(crate::automation::scroll_trace::ScrollTraceSpec),
    /// A key pressed and let go as the window gets it from AppKit (`cmd-enter`, `p`, `down`: a
    /// GPUI keystroke), dispatched to the focused element: what a key binding or a control's own
    /// key handler does with it, unlike `input`, which is the game's.
    Key {
        keystroke: String,
    },
    /// A real click on an element: the mouse moved to the centre of where the frame drawn last
    /// laid it out, pressed and let go there, through GPUI's hit test as a person's click (unlike
    /// `act` `click`, which calls the model). Only the controls drawn inside the focus ring are
    /// placed (`theme::placed`).
    Click {
        target: String,
    },
    /// A menu bar item chosen by its name (`Account`, `Settings…`), dispatched to the window as
    /// AppKit's menu does: to the focused element's path, or the root's when nothing is focused.
    Menu {
        item: String,
    },
    /// Where the frame drawn last laid an element out (window points: `x`, `y`, `width`,
    /// `height`), for the controls drawn inside the focus ring (`theme::placed`): what `click`
    /// aims at, and how the e2e compares a library tile with a Home tile.
    Bounds {
        target: String,
    },
    /// Quit the app as Cmd-Q does.
    Quit,
    /// Bring the app and its window to the front, key (another app took the foreground). The
    /// e2e runner's recovery before it retries a scenario that the window being hidden spoiled.
    Activate,
    /// The privacy mode: while `mask_identity` is on, the screens draw the account, the e-mail and
    /// every server address masked (so screenshots of a lab run show none of them).
    Privacy {
        mask_identity: bool,
    },
    /// The offline stack's fake audio (U12, `fake-engine` builds only): macOS's microphone
    /// permission, what its prompt answers, and the output devices (one removed, or all back).
    FakeAudio {
        mic: Option<String>,
        prompt_grants: Option<bool>,
        remove: Option<String>,
        restore: bool,
    },
    /// The offline stack's fake link (`fake-engine` builds only): the loss the fake engine
    /// reports from now on (`excellent`, `good`, `fair`, `poor`), which the HUD's connection
    /// glyph reads.
    FakeLink {
        link: String,
    },
    /// What the process costs right now (`platform::resources`): footprint, resident size, CPU
    /// time (the process's and, with `threads`, each thread's, the main thread marked), wakeups,
    /// timer wakeups, GPU time and the kernel's energy estimate, all cumulative, plus what the
    /// reading itself took. Draws nothing.
    Resources {
        threads: bool,
    },
    /// The pump's quiet mode: while on, the pilot follows the model every [`QUIET_TURN`] instead
    /// of every 16 ms (a request still wakes it at once), so an idle measure sees the app's own
    /// wakeups, not the pilot's. Draws nothing.
    Quiet {
        on: bool,
    },
}

/// How often the pump follows the model while the pilot is quiet ([`Command::Quiet`]).
pub const QUIET_TURN: Duration = Duration::from_secs(10);

/// What a `frame_trace` does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameTraceSpec {
    pub frames: u32,
    /// Points the page scrolls each frame (0: it stays).
    pub scroll: f32,
    /// Move the pointer across the page, one step a frame.
    pub hover: bool,
}

/// The longest trace: 30 s at 120 Hz.
pub const MAX_TRACE_FRAMES: u64 = 3_600;

#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    /// Something done to an element, by its stable id (`photon::elements`).
    Element { target: String, op: ElementOp },
    /// Launch an app from the library (the same call as its Launch button).
    Play { app_id: Uuid },
    /// End the session on screen (the same call as End session).
    EndSession,
    /// Summon the in-stream HUD (the summon chord's call).
    Hud,
    /// A real Escape key through the window, as `key` sends it: on the HUD its `Cancel` binding
    /// steps back, shelf to bar, bar to rest. It never ends the session.
    Escape,
    /// Move inside the signed-in frame (the call a nav item or ⌘[ / ⌘] makes).
    Navigate(NavigateTo),
    /// The ⌘K palette: what ⌘K, its arrows, Return, ⌘Return and Escape do.
    Palette(crate::model::library::PaletteCommand),
    /// Couch mode: View > Couch Mode's call (⌃⌘C) with no `on`; on or off with one.
    Couch(Option<bool>),
    /// Something done to the window itself, not to an element (OF2-M).
    Window(WindowOp),
}

/// What a window act does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowOp {
    /// Window > Minimize's call (⌘M): the window goes to the Dock.
    Minimize,
    /// A click on the window's Dock tile: the window comes back and the app is brought forward.
    Deminiaturize,
    /// One `NSEventTypeSystemDefined` event posted to the app's queue, so it goes through
    /// `-[NSApplication sendEvent:]` as AppKit's own do (a mouse button's aux report, subtype 7,
    /// no buttons). The event the minimised window crashed on (OF2-M).
    SystemEvent,
}

impl WindowOp {
    pub fn name(self) -> &'static str {
        match self {
            WindowOp::Minimize => "minimize",
            WindowOp::Deminiaturize => "deminiaturize",
            WindowOp::SystemEvent => "system_event",
        }
    }
}

/// Where a `navigate` act goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavigateTo {
    Route(crate::model::nav::Route),
    Back,
    Forward,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ElementOp {
    Click,
    Focus,
    /// Set a text field's text, as the field reports a change.
    Type(String),
    /// Set a checkbox.
    Toggle(bool),
}

impl ElementOp {
    pub fn name(&self) -> &'static str {
        match self {
            ElementOp::Click => "click",
            ElementOp::Focus => "focus",
            ElementOp::Type(_) => "type",
            ElementOp::Toggle(_) => "toggle",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Predicate {
    /// The screen drawn last is of this kind (`servers`, `add-server`, `sign-in`, `library`,
    /// `session`).
    Screen(String),
    /// The session's playback phase (`playing`, `waiting_for_first_frame`, …; `none` without a
    /// session).
    Phase(String),
    /// An element with this id is on the screen drawn last.
    Element(String),
    /// At least this many frames presented in core's stream-health window.
    FramesAtLeast(u64),
    /// An event with this name was recorded after the request arrived.
    Event(String),
    /// The player has a problem of this kind (core's `ProblemKind` in snake case, `no_host`), or
    /// any problem (`"any"`).
    Problem(String),
    /// The library drawn last has rows and every tile shows its art or its placeholder, none a
    /// skeleton (`true`); or some tile is still loading (`false`).
    ArtSettled(bool),
    /// A frame was painted after the request arrived (`{"frame_painted": true}`): what was on
    /// screen when it was asked for has been handed on, so the window server composites it.
    FramePainted,
    /// The picture's room is at rest (`{"room_settled": true}`: no HUD transition in flight,
    /// `state`'s `video.moving` false) or moving (`false`).
    RoomSettled(bool),
}

/// A request that could not be read: the id when one was found, and why.
#[derive(Debug, Clone, PartialEq)]
pub struct Refused {
    pub id: Value,
    pub error: String,
}

fn refused(id: &Value, error: impl Into<String>) -> Refused {
    Refused {
        id: id.clone(),
        error: error.into(),
    }
}

/// Read one request line.
pub fn parse(line: &str) -> Result<Request, Refused> {
    let value: Value = serde_json::from_str(line)
        .map_err(|error| refused(&Value::Null, format!("not JSON: {error}")))?;
    let Value::Object(object) = value else {
        return Err(refused(&Value::Null, "a request is a JSON object"));
    };
    let id = object.get("id").cloned().unwrap_or(Value::Null);
    let cmd = object
        .get("cmd")
        .and_then(Value::as_str)
        .ok_or_else(|| refused(&id, "missing \"cmd\""))?;
    let command = match cmd {
        "state" => Command::State,
        "act" => Command::Act(parse_act(&object).map_err(|error| refused(&id, error))?),
        "input" => Command::Input(parse_input(&object).map_err(|error| refused(&id, error))?),
        "wait_for" => {
            let predicate =
                parse_predicate(object.get("predicate")).map_err(|error| refused(&id, error))?;
            let timeout = match object.get("timeout_ms") {
                None | Some(Value::Null) => DEFAULT_WAIT,
                Some(value) => value
                    .as_u64()
                    .map(Duration::from_millis)
                    .ok_or_else(|| refused(&id, "\"timeout_ms\" is a whole number"))?,
            };
            if timeout > MAX_WAIT {
                return Err(refused(&id, "\"timeout_ms\" is at most 600000"));
            }
            Command::WaitFor { predicate, timeout }
        }
        "screenshot" => {
            let path = object
                .get("path")
                .and_then(Value::as_str)
                .filter(|path| !path.is_empty())
                .ok_or_else(|| refused(&id, "missing \"path\""))?;
            Command::Screenshot {
                path: PathBuf::from(path),
            }
        }
        "events" => Command::Events {
            subscribe: flag(&object, "subscribe", true).map_err(|error| refused(&id, error))?,
            replay: flag(&object, "replay", true).map_err(|error| refused(&id, error))?,
        },
        "bench" => Command::Bench {
            arm: match object.get("arm") {
                None => None,
                Some(Value::Bool(arm)) => Some(*arm),
                Some(_) => return Err(refused(&id, "\"arm\" is true or false")),
            },
            press: flag(&object, "press", false).map_err(|error| refused(&id, error))?,
            keycode: u32::try_from(
                whole(&object, "keycode", Some(BENCH_KEYCODE))
                    .map_err(|error| refused(&id, error))?,
            )
            .map_err(|_| refused(&id, "\"keycode\" is too big"))?,
        },
        "frames" => Command::Frames {
            reset: flag(&object, "reset", false).map_err(|error| refused(&id, error))?,
        },
        "key" => Command::Key {
            keystroke: object
                .get("keystroke")
                .and_then(Value::as_str)
                .filter(|keystroke| !keystroke.is_empty())
                .ok_or_else(|| refused(&id, "missing \"keystroke\" (e.g. \"cmd-enter\")"))?
                .to_owned(),
        },
        "click" => Command::Click {
            target: object
                .get("target")
                .and_then(Value::as_str)
                .filter(|target| !target.is_empty())
                .ok_or_else(|| refused(&id, "missing \"target\" (an element id)"))?
                .to_owned(),
        },
        "bounds" => Command::Bounds {
            target: object
                .get("target")
                .and_then(Value::as_str)
                .filter(|target| !target.is_empty())
                .ok_or_else(|| refused(&id, "missing \"target\" (an element id)"))?
                .to_owned(),
        },
        "menu" => Command::Menu {
            item: object
                .get("item")
                .and_then(Value::as_str)
                .filter(|item| !item.is_empty())
                .ok_or_else(|| refused(&id, "missing \"item\" (a menu item's name)"))?
                .to_owned(),
        },
        "frame_trace" => {
            let frames =
                whole(&object, "frames", Some(240)).map_err(|error| refused(&id, error))?;
            if frames == 0 || frames > MAX_TRACE_FRAMES {
                return Err(refused(
                    &id,
                    format!("\"frames\" is 1 to {MAX_TRACE_FRAMES}"),
                ));
            }
            let scroll = match object.get("scroll") {
                None | Some(Value::Null) => 0.0,
                Some(value) => value
                    .as_f64()
                    .filter(|points| points.is_finite() && *points >= 0.0)
                    .ok_or_else(|| refused(&id, "\"scroll\" is points, 0 or more"))?
                    as f32,
            };
            Command::FrameTrace(FrameTraceSpec {
                frames: frames as u32,
                scroll,
                hover: flag(&object, "hover", false).map_err(|error| refused(&id, error))?,
            })
        }
        "scroll_trace" => {
            Command::ScrollTrace(parse_scroll_trace(&object).map_err(|error| refused(&id, error))?)
        }
        "quit" => Command::Quit,
        "activate" => Command::Activate,
        "privacy" => Command::Privacy {
            mask_identity: object
                .get("mask_identity")
                .and_then(Value::as_bool)
                .ok_or_else(|| refused(&id, "missing \"mask_identity\" (true or false)"))?,
        },
        "fake_audio" => Command::FakeAudio {
            mic: object.get("mic").and_then(Value::as_str).map(str::to_owned),
            prompt_grants: object.get("prompt_grants").and_then(Value::as_bool),
            remove: object
                .get("remove")
                .and_then(Value::as_str)
                .map(str::to_owned),
            restore: flag(&object, "restore", false).map_err(|error| refused(&id, error))?,
        },
        "fake_link" => Command::FakeLink {
            link: object
                .get("link")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| refused(&id, "missing \"link\" (excellent, good, fair, poor)"))?,
        },
        "resources" => Command::Resources {
            threads: flag(&object, "threads", false).map_err(|error| refused(&id, error))?,
        },
        "quiet" => Command::Quiet {
            on: object
                .get("on")
                .and_then(Value::as_bool)
                .ok_or_else(|| refused(&id, "missing \"on\" (true or false)"))?,
        },
        other => return Err(refused(&id, format!("unknown command \"{other}\""))),
    };
    Ok(Request { id, command })
}

/// The key a bench `press` sends by default: `kVK_ANSI_B`.
const BENCH_KEYCODE: u64 = 11;

fn flag(object: &Map<String, Value>, key: &str, default: bool) -> Result<bool, String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("\"{key}\" is true or false")),
    }
}

fn string(object: &Map<String, Value>, key: &str) -> Result<String, String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("missing \"{key}\""))
}

fn parse_act(object: &Map<String, Value>) -> Result<Act, String> {
    let kind = string(object, "kind")?;
    let element = |op: ElementOp| -> Result<Act, String> {
        Ok(Act::Element {
            target: string(object, "target")?,
            op,
        })
    };
    match kind.as_str() {
        "click" => element(ElementOp::Click),
        "focus" => element(ElementOp::Focus),
        "type" => element(ElementOp::Type(string(object, "text")?)),
        "toggle" => {
            let value = object
                .get("value")
                .and_then(Value::as_bool)
                .ok_or("missing \"value\" (true or false)")?;
            element(ElementOp::Toggle(value))
        }
        "play" => {
            let app_id = string(object, "app_id")?;
            let app_id =
                Uuid::parse_str(&app_id).map_err(|_| "\"app_id\" is not a UUID".to_owned())?;
            Ok(Act::Play { app_id })
        }
        "end_session" => Ok(Act::EndSession),
        "hud" => Ok(Act::Hud),
        "escape" => Ok(Act::Escape),
        "couch" => Ok(Act::Couch(object.get("on").and_then(Value::as_bool))),
        "minimize" => Ok(Act::Window(WindowOp::Minimize)),
        "deminiaturize" => Ok(Act::Window(WindowOp::Deminiaturize)),
        "system_event" => Ok(Act::Window(WindowOp::SystemEvent)),
        "navigate" => parse_navigate(object).map(Act::Navigate),
        "palette" => {
            use crate::screens::PaletteCommand;
            let command = string(object, "command")?;
            Ok(Act::Palette(match command.as_str() {
                "toggle" => PaletteCommand::Toggle,
                "up" => PaletteCommand::Up,
                "down" => PaletteCommand::Down,
                "run" => PaletteCommand::Run,
                "play" => PaletteCommand::Play,
                "close" => PaletteCommand::Close,
                other => {
                    return Err(format!(
                        "unknown palette command \"{other}\" (toggle, up, down, run, play, close)"
                    ))
                }
            }))
        }
        other => Err(format!(
            "unknown act kind \"{other}\" (click, focus, type, toggle, play, end_session, hud, \
             couch, navigate, palette, minimize, deminiaturize, system_event)"
        )),
    }
}

/// `{"kind": "navigate", "to": "home" | "library" | "search" | "account" | "back" | "forward"}`, or
/// `"to": "game"` with `"app_id"`.
fn parse_navigate(object: &Map<String, Value>) -> Result<NavigateTo, String> {
    use crate::model::nav::Route;
    let to = string(object, "to")?;
    Ok(match to.as_str() {
        "home" => NavigateTo::Route(Route::Home),
        "library" => NavigateTo::Route(Route::Library),
        "search" => NavigateTo::Route(Route::Search),
        "account" => NavigateTo::Route(Route::Account),
        "game" => {
            let app_id = string(object, "app_id")?;
            let app_id =
                Uuid::parse_str(&app_id).map_err(|_| "\"app_id\" is not a UUID".to_owned())?;
            NavigateTo::Route(Route::Game(app_id))
        }
        "back" => NavigateTo::Back,
        "forward" => NavigateTo::Forward,
        other => {
            return Err(format!(
                "unknown \"to\" \"{other}\" (home, library, search, account, game, back, forward)"
            ))
        }
    })
}

fn parse_predicate(value: Option<&Value>) -> Result<Predicate, String> {
    let Some(Value::Object(object)) = value else {
        return Err("missing \"predicate\" (an object)".into());
    };
    if object.len() != 1 {
        return Err("a predicate has exactly one key".into());
    }
    let (key, value) = object.iter().next().ok_or("an empty predicate")?;
    let text = || {
        value
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("\"{key}\" takes a string"))
    };
    match key.as_str() {
        "screen" => Ok(Predicate::Screen(text()?)),
        "phase" => Ok(Predicate::Phase(text()?)),
        "element" => Ok(Predicate::Element(text()?)),
        "event" => Ok(Predicate::Event(text()?)),
        "problem" => Ok(Predicate::Problem(text()?)),
        "frames_at_least" => value
            .as_u64()
            .map(Predicate::FramesAtLeast)
            .ok_or_else(|| "\"frames_at_least\" takes a whole number".into()),
        "art_settled" => value
            .as_bool()
            .map(Predicate::ArtSettled)
            .ok_or_else(|| "\"art_settled\" takes true or false".into()),
        "frame_painted" if value == &Value::Bool(true) => Ok(Predicate::FramePainted),
        "frame_painted" => Err("\"frame_painted\" takes true".into()),
        "room_settled" => value
            .as_bool()
            .map(Predicate::RoomSettled)
            .ok_or_else(|| "\"room_settled\" takes true or false".into()),
        other => Err(format!(
            "unknown predicate \"{other}\" (screen, phase, element, frames_at_least, event, \
             problem, art_settled, frame_painted, room_settled)"
        )),
    }
}

/// A `scroll_trace`'s spec: `device` (`trackpad`, the default, or `wheel`), `distance`
/// (points), `gesture_ms`, `momentum`, `event_hz`, `notches`, `lines`, `notch_ms`, `down`.
fn parse_scroll_trace(
    object: &Map<String, Value>,
) -> Result<crate::automation::scroll_trace::ScrollTraceSpec, String> {
    use crate::automation::scroll_trace::{ScrollDevice, ScrollTraceSpec};
    let default = ScrollTraceSpec::default();
    let device = match object.get("device").and_then(Value::as_str) {
        None | Some("trackpad") => ScrollDevice::Trackpad,
        Some("wheel") => ScrollDevice::Wheel,
        Some(other) => return Err(format!("\"device\" is trackpad or wheel, not \"{other}\"")),
    };
    let positive = |key: &str, default: f64, max: f64| -> Result<f64, String> {
        match object.get(key) {
            None | Some(Value::Null) => Ok(default),
            Some(value) => value
                .as_f64()
                .filter(|v| v.is_finite() && *v > 0.0 && *v <= max)
                .ok_or_else(|| format!("\"{key}\" is a number above 0, at most {max}")),
        }
    };
    let notches = whole(object, "notches", Some(u64::from(default.notches)))?;
    if notches == 0 || notches > 200 {
        return Err("\"notches\" is 1 to 200".into());
    }
    Ok(ScrollTraceSpec {
        device,
        distance: positive("distance", default.distance, 20_000.0)?,
        gesture_ms: positive("gesture_ms", default.gesture_ms, 5_000.0)?,
        momentum: boolean(object, "momentum", Some(default.momentum))?,
        event_hz: positive("event_hz", default.event_hz, 500.0)?,
        notches: notches as u32,
        lines: positive("lines", default.lines, 100.0)?,
        notch_ms: positive("notch_ms", default.notch_ms, 2_000.0)?,
        down: boolean(object, "down", Some(default.down))?,
    })
}

fn number(object: &Map<String, Value>, key: &str) -> Result<f64, String> {
    object
        .get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| format!("missing \"{key}\" (a number)"))
}

fn optional_number(object: &Map<String, Value>, key: &str) -> Result<f64, String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(0.0),
        Some(value) => value
            .as_f64()
            .ok_or_else(|| format!("\"{key}\" is a number")),
    }
}

fn whole(object: &Map<String, Value>, key: &str, default: Option<u64>) -> Result<u64, String> {
    match (object.get(key), default) {
        (None | Some(Value::Null), Some(default)) => Ok(default),
        (Some(value), _) => value
            .as_u64()
            .ok_or_else(|| format!("\"{key}\" is a whole number")),
        (None, None) => Err(format!("missing \"{key}\"")),
    }
}

fn boolean(object: &Map<String, Value>, key: &str, default: Option<bool>) -> Result<bool, String> {
    match (object.get(key), default) {
        (None | Some(Value::Null), Some(default)) => Ok(default),
        (Some(Value::Bool(value)), _) => Ok(*value),
        (Some(_), _) => Err(format!("\"{key}\" is true or false")),
        (None, None) => Err(format!("missing \"{key}\"")),
    }
}

/// The gamepad button names `input`'s `gamepad.buttons` takes (W3C standard order).
pub const GAMEPAD_BUTTONS: [(&str, GamepadButton); 17] = [
    ("south", GamepadButton::South),
    ("east", GamepadButton::East),
    ("west", GamepadButton::West),
    ("north", GamepadButton::North),
    ("left_shoulder", GamepadButton::LeftShoulder),
    ("right_shoulder", GamepadButton::RightShoulder),
    ("left_trigger", GamepadButton::LeftTrigger),
    ("right_trigger", GamepadButton::RightTrigger),
    ("back", GamepadButton::Back),
    ("start", GamepadButton::Start),
    ("left_stick", GamepadButton::LeftStick),
    ("right_stick", GamepadButton::RightStick),
    ("dpad_up", GamepadButton::DpadUp),
    ("dpad_down", GamepadButton::DpadDown),
    ("dpad_left", GamepadButton::DpadLeft),
    ("dpad_right", GamepadButton::DpadRight),
    ("guide", GamepadButton::Guide),
];

/// `input`'s one report: exactly one of `key`, `modifier`, `mouse_delta`, `mouse_position`,
/// `mouse_button`, `scroll`, `gamepad`, `gamepad_removed`. Keyboard and mouse values are the
/// macOS event's own (`NSEvent.keyCode`, `modifierFlags.rawValue`, `buttonNumber`, points).
fn parse_input(object: &Map<String, Value>) -> Result<Synthetic, String> {
    const KINDS: [&str; 8] = [
        "key",
        "modifier",
        "mouse_delta",
        "mouse_position",
        "mouse_button",
        "scroll",
        "gamepad",
        "gamepad_removed",
    ];
    let present: Vec<&str> = KINDS
        .into_iter()
        .filter(|kind| object.contains_key(*kind))
        .collect();
    let [kind] = present.as_slice() else {
        return Err(format!("input takes exactly one of {}", KINDS.join(", ")));
    };
    let Some(Value::Object(args)) = object.get(*kind) else {
        return Err(format!("\"{kind}\" is an object"));
    };
    let platform = InputPlatform::Macos;
    let keycode = |args: &Map<String, Value>| -> Result<u32, String> {
        u32::try_from(whole(args, "keycode", None)?).map_err(|_| "\"keycode\" is too big".into())
    };
    Ok(match *kind {
        "key" => Synthetic::Raw(RawInput::Key {
            platform,
            keycode: keycode(args)?,
            pressed: boolean(args, "pressed", None)?,
            repeat: boolean(args, "repeat", Some(false))?,
            flags: whole(args, "flags", Some(0))?,
        }),
        "modifier" => Synthetic::Raw(RawInput::ModifierKey {
            platform,
            keycode: keycode(args)?,
            flags: whole(args, "flags", None)?,
        }),
        "mouse_delta" => Synthetic::Raw(RawInput::PointerDelta {
            dx: number(args, "dx")?,
            dy: number(args, "dy")?,
        }),
        "mouse_position" => Synthetic::Raw(RawInput::PointerPosition {
            x: number(args, "x")?,
            y: number(args, "y")?,
        }),
        "mouse_button" => Synthetic::Raw(RawInput::Button {
            platform,
            button: i64::try_from(whole(args, "button", None)?)
                .map_err(|_| "\"button\" is too big".to_owned())?,
            pressed: boolean(args, "pressed", None)?,
        }),
        "scroll" => Synthetic::Raw(RawInput::Scroll {
            platform,
            dx: optional_number(args, "dx")?,
            dy: optional_number(args, "dy")?,
            precise: boolean(args, "precise", Some(false))?,
        }),
        "gamepad" => {
            let mut pad = GamepadSnapshot::new(whole(args, "id", None)?);
            if let Some(buttons) = args.get("buttons") {
                let Value::Object(buttons) = buttons else {
                    return Err("\"buttons\" is an object of name: value".into());
                };
                for (name, value) in buttons {
                    let (_, button) = GAMEPAD_BUTTONS
                        .iter()
                        .find(|(known, _)| known == name)
                        .ok_or_else(|| format!("unknown gamepad button \"{name}\""))?;
                    let value = match value {
                        Value::Bool(pressed) => f64::from(u8::from(*pressed)),
                        other => other
                            .as_f64()
                            .ok_or_else(|| format!("\"{name}\" is a number or a bool"))?,
                    };
                    pad.set(*button, value.clamp(0.0, 1.0));
                }
            }
            pad.left_x = optional_number(args, "left_x")?.clamp(-1.0, 1.0);
            pad.left_y = optional_number(args, "left_y")?.clamp(-1.0, 1.0);
            pad.right_x = optional_number(args, "right_x")?.clamp(-1.0, 1.0);
            pad.right_y = optional_number(args, "right_y")?.clamp(-1.0, 1.0);
            Synthetic::Gamepad(pad)
        }
        _ => Synthetic::GamepadRemoved(whole(args, "id", None)?),
    })
}

// --- what goes out ---------------------------------------------------------------------------

/// A success line: `{"id", "ok": true}` plus `fields`.
pub fn ok(id: &Value, fields: Map<String, Value>) -> String {
    let mut line = Map::new();
    line.insert("id".into(), id.clone());
    line.insert("ok".into(), Value::Bool(true));
    line.extend(fields);
    Value::Object(line).to_string()
}

/// A failure line: `{"id", "ok": false, "error"}` plus `fields`.
pub fn error(id: &Value, error: &str, fields: Map<String, Value>) -> String {
    let mut line = Map::new();
    line.insert("id".into(), id.clone());
    line.insert("ok".into(), Value::Bool(false));
    line.insert("error".into(), Value::String(error.to_owned()));
    line.extend(fields);
    Value::Object(line).to_string()
}

/// An event line: `{"event", "t_ms"}` plus `fields`.
pub fn event(name: &str, t_ms: u64, fields: Map<String, Value>) -> Value {
    let mut line = Map::new();
    line.insert("event".into(), Value::String(name.to_owned()));
    line.insert("t_ms".into(), json!(t_ms));
    line.extend(fields);
    Value::Object(line)
}

/// `{key: value, …}` from pairs, for the fields above.
pub fn fields<const N: usize>(pairs: [(&str, Value); N]) -> Map<String, Value> {
    pairs
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

/// `WaitingForFirstFrame` → `waiting_for_first_frame`: how phases are written on the wire.
pub fn snake_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (index, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if index > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// How a client's name for a screen or phase is compared: case, `-` and `_` do not matter.
pub fn same_name(a: &str, b: &str) -> bool {
    let squash = |text: &str| -> String {
        text.chars()
            .filter(|c| *c != '-' && *c != '_')
            .map(|c| c.to_ascii_lowercase())
            .collect()
    };
    squash(a) == squash(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_parse() {
        assert_eq!(
            parse(r#"{"id":1,"cmd":"state"}"#),
            Ok(Request {
                id: json!(1),
                command: Command::State
            })
        );
        assert_eq!(
            parse(r#"{"id":2,"cmd":"act","target":"sign-in.email","kind":"type","text":"a@b"}"#)
                .unwrap()
                .command,
            Command::Act(Act::Element {
                target: "sign-in.email".into(),
                op: ElementOp::Type("a@b".into())
            })
        );
        assert_eq!(
            parse(
                r#"{"id":3,"cmd":"act","target":"sign-in.remember","kind":"toggle","value":true}"#
            )
            .unwrap()
            .command,
            Command::Act(Act::Element {
                target: "sign-in.remember".into(),
                op: ElementOp::Toggle(true)
            })
        );
        let app = Uuid::from_u128(9);
        assert_eq!(
            parse(r#"{"id":7,"cmd":"act","kind":"navigate","to":"home"}"#)
                .unwrap()
                .command,
            Command::Act(Act::Navigate(NavigateTo::Route(
                crate::model::nav::Route::Home
            )))
        );
        assert_eq!(
            parse(&format!(
                r#"{{"id":8,"cmd":"act","kind":"navigate","to":"game","app_id":"{app}"}}"#
            ))
            .unwrap()
            .command,
            Command::Act(Act::Navigate(NavigateTo::Route(
                crate::model::nav::Route::Game(app)
            )))
        );
        assert!(parse(r#"{"id":9,"cmd":"act","kind":"navigate","to":"game"}"#).is_err());
        assert_eq!(
            parse(r#"{"id":10,"cmd":"act","kind":"navigate","to":"back"}"#)
                .unwrap()
                .command,
            Command::Act(Act::Navigate(NavigateTo::Back))
        );
        assert_eq!(
            parse(&format!(
                r#"{{"id":4,"cmd":"act","kind":"play","app_id":"{app}"}}"#
            ))
            .unwrap()
            .command,
            Command::Act(Act::Play { app_id: app })
        );
        assert_eq!(
            parse(r#"{"id":5,"cmd":"act","kind":"end_session"}"#)
                .unwrap()
                .command,
            Command::Act(Act::EndSession)
        );
        assert_eq!(
            parse(r#"{"id":6,"cmd":"wait_for","predicate":{"screen":"library"},"timeout_ms":250}"#)
                .unwrap()
                .command,
            Command::WaitFor {
                predicate: Predicate::Screen("library".into()),
                timeout: Duration::from_millis(250)
            }
        );
        assert_eq!(
            parse(r#"{"id":7,"cmd":"wait_for","predicate":{"frames_at_least":30}}"#)
                .unwrap()
                .command,
            Command::WaitFor {
                predicate: Predicate::FramesAtLeast(30),
                timeout: DEFAULT_WAIT
            }
        );
        assert_eq!(
            parse(r#"{"id":8,"cmd":"events"}"#).unwrap().command,
            Command::Events {
                subscribe: true,
                replay: true
            }
        );
        assert_eq!(
            parse(r#"{"id":9,"cmd":"events","subscribe":false}"#)
                .unwrap()
                .command,
            Command::Events {
                subscribe: false,
                replay: true
            }
        );
        assert_eq!(
            parse(r#"{"id":10,"cmd":"screenshot","path":"/tmp/x.png"}"#)
                .unwrap()
                .command,
            Command::Screenshot {
                path: PathBuf::from("/tmp/x.png")
            }
        );
        assert_eq!(
            parse(r#"{"id":11,"cmd":"bench"}"#).unwrap().command,
            Command::Bench {
                arm: None,
                press: false,
                keycode: 11
            }
        );
        assert_eq!(
            parse(r#"{"id":12,"cmd":"bench","arm":true,"press":true,"keycode":49}"#)
                .unwrap()
                .command,
            Command::Bench {
                arm: Some(true),
                press: true,
                keycode: 49
            }
        );
        assert!(parse(r#"{"id":13,"cmd":"bench","arm":1}"#).is_err());
    }

    #[test]
    fn key_takes_a_keystroke() {
        assert_eq!(
            parse(r#"{"id":1,"cmd":"key","keystroke":"cmd-enter"}"#)
                .unwrap()
                .command,
            Command::Key {
                keystroke: "cmd-enter".into()
            }
        );
        assert!(parse(r#"{"id":2,"cmd":"key"}"#).is_err());
    }

    #[test]
    fn scroll_trace_takes_a_device_and_its_knobs() {
        use crate::automation::scroll_trace::{ScrollDevice, ScrollTraceSpec};
        assert_eq!(
            parse(r#"{"id":1,"cmd":"scroll_trace"}"#).unwrap().command,
            Command::ScrollTrace(ScrollTraceSpec::default())
        );
        let Command::ScrollTrace(spec) = parse(
            r#"{"id":2,"cmd":"scroll_trace","device":"wheel","notches":5,"lines":1,"down":false}"#,
        )
        .unwrap()
        .command
        else {
            panic!("not a scroll trace");
        };
        assert_eq!(spec.device, ScrollDevice::Wheel);
        assert_eq!((spec.notches, spec.lines, spec.down), (5, 1.0, false));
        assert!(parse(r#"{"id":3,"cmd":"scroll_trace","device":"pen"}"#).is_err());
        assert!(parse(r#"{"id":4,"cmd":"scroll_trace","event_hz":0}"#).is_err());
        assert!(parse(r#"{"id":5,"cmd":"scroll_trace","notches":0}"#).is_err());
    }

    #[test]
    fn click_and_menu_take_their_names() {
        assert_eq!(
            parse(r#"{"id":1,"cmd":"click","target":"frame.account"}"#)
                .unwrap()
                .command,
            Command::Click {
                target: "frame.account".into()
            }
        );
        assert!(parse(r#"{"id":2,"cmd":"click"}"#).is_err());
        assert_eq!(
            parse(r#"{"id":3,"cmd":"menu","item":"Account"}"#)
                .unwrap()
                .command,
            Command::Menu {
                item: "Account".into()
            }
        );
        assert!(parse(r#"{"id":4,"cmd":"menu","item":""}"#).is_err());
        assert_eq!(
            parse(r#"{"id":5,"cmd":"bounds","target":"nav.home"}"#)
                .unwrap()
                .command,
            Command::Bounds {
                target: "nav.home".into()
            }
        );
    }

    #[test]
    fn frame_trace_takes_frames_scroll_and_hover() {
        assert_eq!(
            parse(r#"{"id":1,"cmd":"frame_trace"}"#).unwrap().command,
            Command::FrameTrace(FrameTraceSpec {
                frames: 240,
                scroll: 0.0,
                hover: false
            })
        );
        assert_eq!(
            parse(r#"{"id":2,"cmd":"frame_trace","frames":600,"scroll":24,"hover":true}"#)
                .unwrap()
                .command,
            Command::FrameTrace(FrameTraceSpec {
                frames: 600,
                scroll: 24.0,
                hover: true
            })
        );
        assert!(parse(r#"{"id":3,"cmd":"frame_trace","frames":0}"#).is_err());
        assert!(parse(r#"{"id":4,"cmd":"frame_trace","scroll":-1}"#).is_err());
    }

    #[test]
    fn input_parses_to_the_routers_raw_reports() {
        let input = |line: &str| match parse(line).unwrap().command {
            Command::Input(input) => input,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            input(r#"{"id":1,"cmd":"input","key":{"keycode":13,"pressed":true}}"#),
            Synthetic::Raw(RawInput::Key {
                platform: InputPlatform::Macos,
                keycode: 13,
                pressed: true,
                repeat: false,
                flags: 0
            })
        );
        assert_eq!(
            input(r#"{"id":1,"cmd":"input","mouse_delta":{"dx":4,"dy":-2.5}}"#),
            Synthetic::Raw(RawInput::PointerDelta { dx: 4.0, dy: -2.5 })
        );
        assert_eq!(
            input(r#"{"id":1,"cmd":"input","mouse_button":{"button":0,"pressed":false}}"#),
            Synthetic::Raw(RawInput::Button {
                platform: InputPlatform::Macos,
                button: 0,
                pressed: false
            })
        );
        let Synthetic::Gamepad(pad) = input(
            r#"{"id":1,"cmd":"input","gamepad":{"id":7,"buttons":{"south":true,"right_trigger":0.5},"left_y":2}}"#,
        ) else {
            panic!("not a pad");
        };
        assert_eq!(pad.id, 7);
        assert_eq!(pad.buttons[GamepadButton::South as usize], 1.0);
        assert_eq!(pad.buttons[GamepadButton::RightTrigger as usize], 0.5);
        assert_eq!(pad.left_y, 1.0, "clamped");
        assert_eq!(
            input(r#"{"id":1,"cmd":"input","gamepad_removed":{"id":7}}"#),
            Synthetic::GamepadRemoved(7)
        );
    }

    #[test]
    fn resources_and_quiet_parse() {
        assert_eq!(
            parse(r#"{"id":1,"cmd":"resources"}"#).unwrap().command,
            Command::Resources { threads: false }
        );
        assert_eq!(
            parse(r#"{"id":1,"cmd":"resources","threads":true}"#)
                .unwrap()
                .command,
            Command::Resources { threads: true }
        );
        assert!(parse(r#"{"id":1,"cmd":"resources","threads":1}"#).is_err());
        assert_eq!(
            parse(r#"{"id":2,"cmd":"quiet","on":true}"#)
                .unwrap()
                .command,
            Command::Quiet { on: true }
        );
        assert!(parse(r#"{"id":3,"cmd":"quiet"}"#).is_err());
    }

    #[test]
    fn bad_requests_say_why_and_keep_the_id() {
        assert_eq!(parse("nope").unwrap_err().id, Value::Null);
        assert_eq!(
            parse(r#"{"id":3}"#).unwrap_err(),
            Refused {
                id: json!(3),
                error: "missing \"cmd\"".into()
            }
        );
        assert!(parse(r#"{"id":4,"cmd":"fly"}"#)
            .unwrap_err()
            .error
            .contains("unknown command"));
        assert!(parse(r#"{"id":5,"cmd":"act","kind":"type","target":"x"}"#)
            .unwrap_err()
            .error
            .contains("text"));
        assert!(
            parse(r#"{"id":6,"cmd":"wait_for","predicate":{"screen":"a","phase":"b"}}"#).is_err()
        );
        assert!(
            parse(r#"{"id":7,"cmd":"input","key":{"keycode":1,"pressed":true},"scroll":{}}"#)
                .is_err()
        );
        assert!(parse(
            r#"{"id":8,"cmd":"wait_for","predicate":{"screen":"a"},"timeout_ms":600001}"#
        )
        .is_err());
    }

    #[test]
    fn responses_and_events_serialize() {
        let line = ok(&json!(4), fields([("width", json!(2240))]));
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            json!({"id": 4, "ok": true, "width": 2240})
        );
        assert!(!line.contains('\n'));
        let line = error(&json!(5), "timeout", fields([("state", json!({}))]));
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            json!({"id": 5, "ok": false, "error": "timeout", "state": {}})
        );
        assert_eq!(
            event("screen", 12, fields([("kind", json!("library"))])),
            json!({"event": "screen", "t_ms": 12, "kind": "library"})
        );
    }

    #[test]
    fn names_compare_loosely_and_phases_are_snake_case() {
        assert_eq!(
            snake_case("WaitingForFirstFrame"),
            "waiting_for_first_frame"
        );
        assert_eq!(snake_case("Playing"), "playing");
        assert!(same_name("add_server", "add-server"));
        assert!(same_name("WaitingForFirstFrame", "waiting_for_first_frame"));
        assert!(!same_name("library", "session"));
    }
}
