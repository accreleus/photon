//! The launch loader (U7): what the session screen shows from Play to the first frame, and what it
//! says when a launch stalls, waits for capacity or fails. Pure and GPUI-free: every rule takes the
//! time as an argument, so the budgets are tested without sleeping.
//!
//! The web client is the reference (`pages/app/loaderPhases.ts`, `launchStall.ts`,
//! `gettingReady.ts`, `launchProgress.ts`, `capacityRetry.ts`, `sessionFailure.ts`,
//! `libraryGrid.ts`'s `presentLaunchError`, `SessionLoader.tsx`). Its copy is kept word for word
//! except where it names the browser, which this app is not.
//!
//! Signals, not prose: the rail's four steps are the four things that have to happen (core's
//! [`LaunchProgress`]): the signaling socket opening, the video peer connection connecting, the
//! first decoded frame, and the input channel opening. One difference from the web client, on
//! purpose: a step is done only when its own signal and every earlier step's have arrived (the web
//! client also counts a step done when a later signal arrived first). No step is ever shown done
//! before its own signal, and the rail still never walks backwards, because core never clears a
//! signal.

use super::CardKind;
use crate::launch_outcome::{HomeInUseReason, LaunchOutcomeKind};
use crate::player::lifecycle::{self, Budgets};
use crate::player::{
    ActiveSession, LaunchProgress, LaunchWait, PlaybackPhase, PlayerProblem, ProblemKind,
    ServerSessionState, APP_PRESENT_REVEAL_MAX,
};

/// The rail's steps.
pub const STEP_COUNT: usize = 4;

/// The accent word under the verb, one per step; index 4 is the handoff (`PHASE_WORDS`).
pub const PHASE_WORDS: [&str; 5] = [
    "connection",
    "secure path",
    "video channel",
    "input capture",
    "your stream",
];

/// Each step's name, for VoiceOver and the pilot (`RAIL_STEPS`).
pub const RAIL_LABELS: [&str; STEP_COUNT] = [
    "Signalling",
    "Secure path",
    "Video channel",
    "Input capture",
];

/// The pilot's and the e2e timings' names for the steps, in order.
pub const STEP_NAMES: [&str; STEP_COUNT] = [
    "signaling_open",
    "pc_connected",
    "first_frame",
    "input_open",
];

/// How long the loader waits for an app that is booting before it reveals the stream anyway
/// (`QUASAR_APP_PRESENT_REVEAL_MAX_MS`: a stuck loader must be impossible). Core owns the app's
/// clock ([`APP_PRESENT_REVEAL_MAX`] from the first `running` record: past it,
/// [`LaunchProgress::app_presented`] is set). The loader uses the same figure, from Play, only to
/// stop waiting for an input channel that never reported once the app has presented.
pub const REVEAL_CAP_MS: u64 = APP_PRESENT_REVEAL_MAX.as_millis() as u64;

/// A running session with no media path past this is a transport problem (`TRANSPORT_STALL_MS`).
pub const TRANSPORT_STALL_MS: u64 = 12_000;

/// How often the getting-ready phrase changes while the app boots (`GETTING_READY_MS`).
pub const GETTING_READY_MS: u64 = 3_000;

/// Lines past which the app log tail starts collapsed (`LOG_COLLAPSE_LINE_THRESHOLD`).
pub const LOG_COLLAPSE_LINE_THRESHOLD: usize = 8;

/// The loader shows how long the launch has taken only from this far in (§3.2): a quick launch
/// is not given a clock to watch.
pub const ELAPSED_SHOWN_MS: u64 = 5_000;

/// The loader's one status line per step, in plain words with the web client's meaning (its
/// `PHASE_WORDS` said as what is happening); index 4 is the handoff.
pub const STEP_STATUS: [&str; STEP_COUNT + 1] = [
    "Connecting…",
    "Setting up a secure path…",
    "Waiting for video…",
    "Connecting your controls…",
    "Opening your stream…",
];

/// The loader's heading (§3.2): "Starting <game>".
pub fn loader_title(app_name: &str) -> String {
    format!("Starting {app_name}")
}

/// The elapsed time the loader shows, `m:ss`, from [`ELAPSED_SHOWN_MS`] on.
pub fn elapsed_label(elapsed_ms: u64) -> Option<String> {
    (elapsed_ms >= ELAPSED_SHOWN_MS).then(|| {
        let seconds = elapsed_ms / 1000;
        format!("{}:{:02}", seconds / 60, seconds % 60)
    })
}

/// The web client's `getting-ready-phrases.txt`, in its order.
pub const GETTING_READY_PHRASES: [&str; 20] = [
    "Blowing on the cartridge…",
    "Inserting coin…",
    "Warping to world 8…",
    "Pressing start…",
    "Saving the princess…",
    "Collecting rings…",
    "Rolling a barrel…",
    "Finding the secret level…",
    "Loading the next stage…",
    "Charging the buster…",
    "Stomping goombas…",
    "Eating power pellets…",
    "Dodging space invaders…",
    "Warming up the arcade…",
    "Rewinding the tape…",
    "Checking the high scores…",
    "Collecting 100 coins…",
    "Taking the warp pipe…",
    "Finding the last star…",
    "Stacking the falling blocks…",
];

// --- steps ---------------------------------------------------------------------------------------

/// One step of the rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Pending,
    Active,
    Done,
    /// The active step, past its budget: the stall copy names it.
    Stalled,
}

/// Where the handshake is: the step in flight (0-3; 4 = every step done) and the headline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Steps {
    pub step: usize,
    /// The first line. Never animates.
    pub verb: &'static str,
    /// The accent word on the second line.
    pub word: String,
    /// The app has launched and not presented: the rail holds one step short of the handoff
    /// (`app_launch_state: starting`).
    pub booting: bool,
}

/// The control-plane states that mean the session has not started running yet.
fn not_yet_running(state: Option<&ServerSessionState>) -> bool {
    matches!(
        state,
        Some(
            ServerSessionState::Pending
                | ServerSessionState::Assigned
                | ServerSessionState::Starting
        )
    )
}

/// The step and the headline from the signals (`derivePhase`).
pub fn derive_steps(
    progress: &LaunchProgress,
    server_state: Option<&ServerSessionState>,
    app_name: &str,
) -> Steps {
    // §D: the first step is still in flight while the control plane has not started the session,
    // however early the socket opens.
    let flags = [
        progress.signaling_open && !not_yet_running(server_state),
        progress.peer_connected,
        progress.first_frame,
        progress.input_open,
    ];
    let mut step = flags.iter().position(|done| !done).unwrap_or(STEP_COUNT);
    // The app arc: transport being up is not the app being up. Booting is the record's `app
    // booting`, or a running session whose app core has not seen present yet.
    let booting = progress.app_booting || (progress.server_running && !progress.app_presented);
    if booting && step > 3 {
        step = 3;
    }
    let app_arc = booting && step == 3;
    Steps {
        step,
        verb: if app_arc {
            "Starting"
        } else if step == STEP_COUNT {
            "Opening"
        } else {
            "Establishing"
        },
        word: if app_arc {
            app_name.to_owned()
        } else {
            PHASE_WORDS[step].to_owned()
        },
        booting: app_arc,
    }
}

/// Whether the stream may be revealed on the signals alone: every transport signal is in and core
/// has the agent's reveal signal ([`LaunchProgress::app_presented`], not the first frame: that can
/// be the compositor's frame before the app draws). The handoff paints every step done, whether or
/// not the rail had shown them, so this is also when the last of them counts as signalled
/// ([`steps_signalled`]).
pub fn signals_reveal(progress: &LaunchProgress) -> bool {
    progress.signaling_open
        && progress.peer_connected
        && progress.first_frame
        && progress.input_open
        && progress.app_presented
}

/// How many loader steps the player's state says are done, as a paint of it would light them:
/// the rail's count ([`derive_steps`]), or all of them once the signals alone reveal the stream
/// ([`signals_reveal`]; the rail's first step also waits for the server's `running`, which the
/// handoff does not). The signal and the paint it answers then share one launch clock, and a
/// paint can never come before its signal (council round 1: a negative `signal_to_paint`).
/// `since_launch_ms`, when known (the time since Play): past [`REVEAL_CAP_MS`] a first frame of a
/// presented app reveals the stream without the input channel (the loader's cap), and every step
/// counts then too.
pub fn steps_signalled(
    progress: &LaunchProgress,
    server_state: Option<&ServerSessionState>,
    since_launch_ms: Option<u64>,
) -> usize {
    let capped = progress.app_presented
        && progress.first_frame
        && since_launch_ms.is_some_and(|ms| ms >= REVEAL_CAP_MS);
    if signals_reveal(progress) || capped {
        STEP_COUNT
    } else {
        derive_steps(progress, server_state, "").step
    }
}

// --- stalls --------------------------------------------------------------------------------------

/// The launch phase a stall is reported against (`LaunchPhase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchPhase {
    Host,
    Game,
    Stream,
    /// The stream is up and the app has not drawn (`app booting`).
    App,
}

impl LaunchPhase {
    /// The phase's stall budget for a session whose server runs `budgets` (amendment 108): two
    /// thirds of the server's own clock for the phase, so the copy says "still starting" well
    /// before the server gives up. The game's start is the server's start watchdog
    /// (`start_timeout_s`); the app's boot is the agent's reveal cap or boot budget, the shorter.
    /// The host's queue and the stream's transport have no server clock and keep [`Self::stall_ms`],
    /// as does every phase on an older server (`budgets` `None`).
    pub fn stall_budget_ms(self, budgets: Option<&Budgets>) -> u64 {
        let two_thirds = |seconds: u64| seconds.saturating_mul(1_000) / 3 * 2;
        let server_clock = budgets.and_then(|budgets| match self {
            LaunchPhase::Game => Some(budgets.start_timeout_s),
            LaunchPhase::App => budgets
                .reveal_cap_s
                .into_iter()
                .chain(budgets.app_boot_timeout_s)
                .min(),
            LaunchPhase::Host | LaunchPhase::Stream => None,
        });
        server_clock.map_or(self.stall_ms(), two_thirds)
    }

    /// The per-phase budget (`PHASE_STALL_MS`), on a server older than amendment 108 or for a
    /// phase without a server clock. Generous on purpose: a false "stuck" on a cold image pull
    /// would be the new defect.
    pub fn stall_ms(self) -> u64 {
        match self {
            LaunchPhase::Host => 30_000,
            LaunchPhase::Game => 120_000,
            LaunchPhase::Stream => 45_000,
            LaunchPhase::App => 120_000,
        }
    }

    /// What a stall in this phase means, in the person's terms (`PHASE_STALL_COPY`).
    fn copy(self) -> (&'static str, &'static str) {
        match self {
            LaunchPhase::Host => (
                "Still looking for a host",
                "No host has picked this session up yet. Every GPU may be busy with another \
                 session, or the host agent may be offline.",
            ),
            LaunchPhase::Game => (
                "Still starting the game",
                "The host has this session but the game hasn't finished starting. A first launch \
                 downloads and unpacks the game image, which can take a while.",
            ),
            LaunchPhase::Stream => (
                "Still opening the stream",
                "The game is running but the video connection hasn't completed. This is usually \
                 a network or firewall problem between this device and the host.",
            ),
            LaunchPhase::App => (
                "Still starting the game",
                "The stream is connected and the game is starting. A first launch has to set up \
                 its files, which can take a minute.",
            ),
        }
    }
}

/// The phase the live status names (`statusPhase`), for a server older than amendment 108 only:
/// its prose knows things no signal does (image pull, app boot); an unrecognised one is the
/// initial state. A newer server's phase is typed ([`stall_phase`]).
pub fn status_phase(status: &str) -> LaunchPhase {
    if status.contains("scheduling host") {
        return LaunchPhase::Host;
    }
    if [
        "preparing resources",
        "image",
        "container started",
        "first frame",
    ]
    .iter()
    .any(|needle| status.contains(needle))
    {
        return LaunchPhase::Game;
    }
    if [
        "media pipeline",
        "answer sent",
        "awaiting ICE",
        "connected",
        "ws open",
        "waiting for offer",
    ]
    .iter()
    .any(|needle| status.contains(needle))
    {
        return LaunchPhase::Stream;
    }
    LaunchPhase::Host
}

/// The step's phase (`stallPhaseForStep`): step 0 is scheduling and image preparation, steps 1-2
/// the media path, step 3 where a cold app boot waits.
pub fn stall_phase_for_step(step: usize) -> LaunchPhase {
    match step {
        0 => LaunchPhase::Host,
        1 | 2 => LaunchPhase::Stream,
        _ => LaunchPhase::App,
    }
}

/// The phase a stall is reported against: the server's `launch_phase` (queued and assigned are the
/// host's, preparing the game's, booting the app's), or on an older server the app's boot and the
/// live status's prose ([`status_phase`]). A host phase, and a phase the server does not name, is
/// re-pointed by the rail's step ([`stall_phase_for_step`]): once the transport is the rung that
/// waits, the stall is the stream's.
pub fn stall_phase(session: &ActiveSession, step: usize) -> LaunchPhase {
    let named = match &session.progress.lifecycle {
        Some(server) => match server.launch_phase {
            Some(lifecycle::LaunchPhase::Preparing) => LaunchPhase::Game,
            Some(lifecycle::LaunchPhase::Booting) => LaunchPhase::App,
            _ => LaunchPhase::Host,
        },
        None if session.progress.app_booting => LaunchPhase::App,
        None => status_phase(&status_line(session)),
    };
    if named == LaunchPhase::Host {
        stall_phase_for_step(step)
    } else {
        named
    }
}

/// The live status the web client's loader reads (`launchDetail`, from the session poll):
/// "scheduling host" while assigned, the agent's detail while starting, "app booting" while the app
/// boots, else the agent's detail.
pub fn status_line(session: &ActiveSession) -> String {
    if session.progress.app_booting {
        return "app booting".to_owned();
    }
    match session.server_state.as_ref() {
        Some(ServerSessionState::Assigned) => "scheduling host".to_owned(),
        Some(ServerSessionState::Starting) => session
            .state_detail
            .clone()
            .unwrap_or_else(|| "building pipeline".to_owned()),
        _ => session.state_detail.clone().unwrap_or_default(),
    }
}

/// What kind of stall the verdict reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StallKind {
    Phase,
    /// About the media path, never about scheduling.
    Transport,
    Signaling,
}

/// A stall: the launch is still running, this names what has stopped moving.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct StallVerdict {
    pub kind: StallKind,
    pub title: &'static str,
    pub message: &'static str,
}

impl StallVerdict {
    /// Whether "Keep waiting" can help (`canKeepWaiting`). The web client hides it for an ICE
    /// path that failed (the verdict would come back at once) and for a refused takeover (the host
    /// sends nothing more). Here neither is a stall: core ends the session on both (a failed ICE
    /// path after its recovery, a takeover refusal as `TakeoverAbandoned`), and the failure card
    /// shows instead. A transport verdict is on a path that has not failed, only not connected.
    pub fn keep_waiting_helps(&self) -> bool {
        matches!(
            self.kind,
            StallKind::Phase | StallKind::Transport | StallKind::Signaling
        )
    }
}

/// `TRANSPORT_STALL_COPY`, with "your browser" as "this device".
const TRANSPORT_COPY: (&str, &str) = (
    "The host is ready, but the video path is not",
    "This session is running on the host, but this device and the host could not establish a \
     media connection. The usual causes are that this device and the host are on different \
     networks, that a firewall is blocking UDP, or that no STUN or TURN server is configured. \
     Without one, media only works on a shared LAN or VPN; see the deployment guide's networking \
     notes.",
);

/// The signaling verdict, with "the browser" as "this device" and the browser-origin hint left
/// out (no browser here). Every verdict's title is the one plain sentence the loader shows; its
/// explanation goes under the loader's Details.
const SIGNALING_COPY: (&str, &str) = (
    "This device couldn't open the session's connection",
    "This device could not open the session’s signaling connection to Quasar. Check the public \
     address and reverse proxy WebSocket support in instance settings. Media negotiation has not \
     started, so this does not establish a UDP, STUN or TURN problem.",
);

/// What the stall decision reads (`StallInputs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StallInputs {
    pub phase: LaunchPhase,
    pub ws_open: bool,
    pub host_assigned: bool,
    pub session_running: bool,
    /// The video peer connection is up (`iceState` connected); `false` is "no ICE state yet".
    pub ice_up: bool,
    /// The phase's stall budget ([`LaunchPhase::stall_budget_ms`]).
    pub phase_budget_ms: u64,
    pub phase_elapsed_ms: u64,
    /// 0 until the control plane reported the session running.
    pub transport_elapsed_ms: u64,
}

/// The stall verdict, or `None` inside budget (`resolveStall`, for a WebRTC session). Order
/// matters: signaling that never opened, then running without a media path past the transport
/// budget, then the per-phase budget, with a `host` verdict re-pointed once a host owns the
/// session.
pub fn resolve_stall(input: &StallInputs) -> Option<StallVerdict> {
    let verdict = |kind, (title, message): (&'static str, &'static str)| StallVerdict {
        kind,
        title,
        message,
    };
    let budget = input.phase_budget_ms;
    if !input.ws_open
        && !input.ice_up
        && (input.session_running || input.phase == LaunchPhase::Stream)
        && ((input.session_running && input.transport_elapsed_ms >= TRANSPORT_STALL_MS)
            || input.phase_elapsed_ms >= budget)
    {
        return Some(verdict(StallKind::Signaling, SIGNALING_COPY));
    }
    if input.session_running && !input.ice_up && input.transport_elapsed_ms >= TRANSPORT_STALL_MS {
        return Some(verdict(StallKind::Transport, TRANSPORT_COPY));
    }
    if input.phase_elapsed_ms < budget {
        return None;
    }
    if input.phase == LaunchPhase::Host && input.host_assigned {
        // A host owns it, so the scheduling copy would be a lie.
        return Some(if input.session_running {
            verdict(StallKind::Transport, TRANSPORT_COPY)
        } else {
            verdict(StallKind::Phase, LaunchPhase::Game.copy())
        });
    }
    Some(verdict(StallKind::Phase, input.phase.copy()))
}

// --- waiting for capacity ------------------------------------------------------------------------

/// A launch waiting out a refusal before core sends it again: the title and body of the web
/// client's waiting toast (`waitingToastCopy`, `closingToastCopy`), and the countdown.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Waiting {
    pub title: String,
    pub body: String,
    /// What it waits for, short, for the loader's one status line ("Waiting for a free slot").
    pub short: &'static str,
    /// Whole seconds to the next attempt, rounded up; 0 once it is due.
    pub seconds: u64,
    /// Attempts refused so far.
    pub attempt: u32,
}

/// The waiting copy for a refusal core retries, or `None` for one that shows nothing (Steam
/// restarting: the launch only takes a few seconds longer, #1163).
pub fn waiting_copy(kind: LaunchOutcomeKind, app_name: &str) -> Option<(String, String)> {
    match kind {
        LaunchOutcomeKind::SteamRestarting => None,
        LaunchOutcomeKind::PreviousSessionClosing => Some((
            "Closing your previous game…".to_owned(),
            format!("{app_name} will launch as soon as it has finished saving."),
        )),
        LaunchOutcomeKind::NoHostAvailable | LaunchOutcomeKind::HostNotReady => Some((
            "Waiting for a host to come online…".to_owned(),
            format!("{app_name} will launch as soon as a host is ready."),
        )),
        _ => Some((
            "Waiting for a slot to free up…".to_owned(),
            format!("{app_name} will launch as soon as one is free."),
        )),
    }
}

/// What a wait waits for, as the head of the loader's one status line.
pub fn waiting_short(kind: LaunchOutcomeKind) -> &'static str {
    match kind {
        LaunchOutcomeKind::PreviousSessionClosing => "Closing your previous game",
        LaunchOutcomeKind::NoHostAvailable | LaunchOutcomeKind::HostNotReady => {
            "Waiting for a host"
        }
        _ => "Waiting for a free slot",
    }
}

/// The countdown's words and its figure (set in mono, `m:ss` as the elapsed time is): "Trying
/// again in" and "0:03", or "Trying again…" alone once it is due.
pub fn countdown_parts(seconds: u64) -> (&'static str, Option<String>) {
    match seconds {
        0 => ("Trying again…", None),
        n => ("Trying again in", Some(format!("{}:{:02}", n / 60, n % 60))),
    }
}

/// The countdown line under a wait (what VoiceOver hears).
pub fn countdown_line(seconds: u64) -> String {
    match seconds {
        0 => "Trying again…".to_owned(),
        1 => "Trying again in 1 second".to_owned(),
        n => format!("Trying again in {n} seconds"),
    }
}

// --- toasts --------------------------------------------------------------------------------------

/// A toast's tone (`ToastVariant`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToastVariant {
    Danger,
    /// Something blocks the launch that the player cannot fix here (an admin can): it stays until
    /// dismissed, as an error does, in the warning tone.
    Warning,
    Info,
}

/// What a toast's one action does (§3.2: at most one).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToastAction {
    /// Launch the same game again, the same way: offered where the refusal says to try again.
    TryAgain,
    /// The session already running (Home, where its live card is): offered where the refusal is
    /// that one is running (`home_in_use`, `session_quota_exceeded`).
    OpenSession,
}

impl ToastAction {
    pub fn label(self) -> &'static str {
        match self {
            ToastAction::TryAgain => "Try again",
            ToastAction::OpenSession => "Go to your session",
        }
    }
}

/// A refused launch, said the way the web client's toast says it (`presentLaunchError`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Toast {
    pub variant: ToastVariant,
    pub title: String,
    pub body: String,
    /// The one action, when one applies.
    pub action: Option<ToastAction>,
    /// The server's own words, under Details, when they are not already the body.
    pub detail: Option<String>,
}

/// How long a timed info toast stays: 4 s (`Toast.tsx`'s default). A refused launch's toast is
/// never timed: it is an error, a warning, or has an action to reach (§3.2).
pub const TOAST_MS: u64 = 4_000;

/// How long Copy details says "Copied" after a press.
pub const COPIED_MS: u64 = 2_000;

/// Text set in mono under Details: a code or an identifier (one word, no spaces), not prose.
/// Logs are set in mono by their own block.
pub fn is_code(text: &str) -> bool {
    let text = text.trim();
    !text.is_empty() && !text.contains(char::is_whitespace)
}

/// Details' text as the code it leads with and the prose after it: the server's
/// `no_host_available: every host is busy` is the code `no_host_available` (set in mono) and the
/// words `every host is busy` (council round 1: a raw code is never body text). A whole code is
/// all code; prose with no code ahead of a colon is all words.
pub fn split_code(text: &str) -> (Option<&str>, Option<&str>) {
    let text = text.trim();
    if text.is_empty() {
        return (None, None);
    }
    if is_code(text) || machine_code(text) {
        return (Some(text), None);
    }
    if let Some((head, rest)) = text.split_once(':') {
        let head = head.trim();
        if machine_code(head) {
            let rest = rest.trim();
            return (Some(head), Some(rest).filter(|rest| !rest.is_empty()));
        }
    }
    (None, Some(text))
}

/// Whether `text` reads as a machine's code rather than words: `no_host_available`,
/// `client.too_old`, `ERR-1234`, `E42`, or a protocol and its status (`HTTP 503`). A word of
/// prose (`Error`, `Minimum version`) is not.
fn machine_code(text: &str) -> bool {
    let token = |word: &str| {
        !word.is_empty()
            && word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
            && (word.contains(['_', '.', '-'])
                || (word.chars().any(|c| c.is_ascii_digit())
                    && !word.chars().any(|c| c.is_ascii_lowercase())))
    };
    match text.split_once(' ') {
        // `HTTP 503`: an upper-case protocol and a number.
        Some((name, status)) => {
            !name.is_empty()
                && name.chars().all(|c| c.is_ascii_uppercase())
                && !status.is_empty()
                && status.chars().all(|c| c.is_ascii_digit())
        }
        None => token(text),
    }
}

/// The toast for a launch the server refused for good, by its code (`presentLaunchError`). Codes
/// core does not tell apart (`home_not_provisioned`, `home_conflict`, `capacity_unavailable`) come
/// as the generic refusal with the server's own words, as an unknown code does on the web. Where
/// the words say to try again (and nothing else has to happen first but what they name), the
/// toast offers Try again; the server's message, when it is not the body, is its Details.
pub fn launch_toast(problem: &PlayerProblem, app_name: &str) -> Toast {
    let mut toast = refusal_toast(problem, app_name);
    toast.action = match problem.launch_refusal {
        // A session already running: the way back to it is the recovery.
        Some(LaunchOutcomeKind::HomeInUse) if problem.home_in_use_reason.is_none() => {
            Some(ToastAction::OpenSession)
        }
        Some(LaunchOutcomeKind::SessionQuotaExceeded) => Some(ToastAction::OpenSession),
        Some(
            LaunchOutcomeKind::HomeInUse
            | LaunchOutcomeKind::NoHostAvailable
            | LaunchOutcomeKind::PreviousSessionClosing
            // Retryable per the contract: the host may be fixed meanwhile.
            | LaunchOutcomeKind::HostNotReady,
        ) => Some(ToastAction::TryAgain),
        Some(LaunchOutcomeKind::HomeHostUnavailable | LaunchOutcomeKind::CompatToolMissing) => None,
        // An incompatible client: nothing here helps but an update (the body says so).
        _ if problem.kind == ProblemKind::Compatibility => None,
        _ => problem.retryable.then_some(ToastAction::TryAgain),
    };
    let mut detail = Some(problem.message.trim())
        .filter(|message| !message.is_empty() && *message != toast.body)
        .map(str::to_owned);
    // A missing compatibility tool or a saves host that is offline: its code first, in mono
    // under Details, then the server's words.
    let code = match problem.launch_refusal {
        Some(LaunchOutcomeKind::CompatToolMissing) => Some(COMPAT_TOOL_MISSING_CODE),
        Some(LaunchOutcomeKind::HomeHostUnavailable) => Some(HOME_HOST_UNAVAILABLE_CODE),
        _ => None,
    };
    if let Some(code) = code {
        detail = Some(
            std::iter::once(code.to_owned())
                .chain(detail)
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    // An incompatible client: the versions the server named, with its words.
    if problem.kind == ProblemKind::Compatibility {
        let versions = [
            ("Minimum version", problem.min_client_version.as_deref()),
            ("Latest version", problem.latest_client_version.as_deref()),
        ]
        .into_iter()
        .filter_map(|(what, version)| version.map(|version| format!("{what}: {version}")));
        let lines: Vec<String> = detail.into_iter().chain(versions).collect();
        detail = (!lines.is_empty()).then(|| lines.join("\n"));
    }
    toast.detail = detail;
    toast
}

fn refusal_toast(problem: &PlayerProblem, app_name: &str) -> Toast {
    let danger = |title: &str, body: &str| Toast {
        variant: ToastVariant::Danger,
        title: title.to_owned(),
        body: body.to_owned(),
        action: None,
        detail: None,
    };
    let warning = |title: &str, body: &str| Toast {
        variant: ToastVariant::Warning,
        title: title.to_owned(),
        body: body.to_owned(),
        action: None,
        detail: None,
    };
    let info = |title: &str, body: &str| Toast {
        variant: ToastVariant::Info,
        title: title.to_owned(),
        body: body.to_owned(),
        action: None,
        detail: None,
    };
    let server_words = || {
        Some(problem.message.trim())
            .filter(|message| !message.is_empty())
            .unwrap_or("The server refused this launch.")
            .to_owned()
    };
    match problem.launch_refusal {
        Some(LaunchOutcomeKind::HomeInUse) => match problem.home_in_use_reason {
            Some(HomeInUseReason::SteamLibraryOpenInDesktop) => danger(
                "Your Steam library is open in the desktop",
                "Close the desktop first.",
            ),
            Some(HomeInUseReason::SteamGameRunning) => danger(
                "Close your Steam game first",
                "This desktop shares your Steam library, and a Steam game is using it.",
            ),
            None => danger(
                &format!("{app_name} is already running"),
                "Go to your session to continue playing.",
            ),
        },
        // Nothing to press and nothing the player can do here (council round 3: as info it went
        // after 4 s, before anyone could read whom to ask): a warning that stays until dismissed,
        // its code and the server's words under Details.
        Some(LaunchOutcomeKind::HomeHostUnavailable) => warning(
            "Your saves are on an offline host",
            "The host that holds your saves for this game is offline or no longer in the fleet. \
             Ask your admin to bring it back, then try again.",
        ),
        // A failure with its next step (council round 2: an info toast said what was wrong and
        // nothing to do); the server's own words, naming the tool, go under Details with the
        // code.
        Some(LaunchOutcomeKind::CompatToolMissing) => danger(
            "This game's compatibility tool isn't installed",
            "No online host has the compatibility tool this game needs. Ask your server admin to \
             install it on a host, then launch again.",
        ),
        Some(LaunchOutcomeKind::NoHostAvailable) => danger(
            "Launch failed",
            "No host is available right now. Try again shortly; if it persists, ask your admin \
             to check the host.",
        ),
        Some(LaunchOutcomeKind::HostNotReady) => info(
            "This host isn't ready",
            "The host that would run this needs its administrator's attention. Ask your admin to \
             check the host's readiness, then try again.",
        ),
        Some(LaunchOutcomeKind::PreviousSessionClosing) => danger(
            "Your previous game is taking too long to close",
            "It is still shutting down. Try again in a moment, or ask an operator if this keeps \
             happening.",
        ),
        // The recovery is the session already running; the server's words go under Details.
        Some(LaunchOutcomeKind::SessionQuotaExceeded) => danger(
            "You already have a session running",
            "Go back to it, or end it before you start another.",
        ),
        // A build the server will not serve: an update is the only way on; the versions and
        // the server's words go under Details.
        _ if problem.kind == ProblemKind::Compatibility => danger(
            "Update Photon to play",
            "This server needs a newer version of Photon than this one.",
        ),
        // A capacity wait that ran out, and every other refusal: the server's own message.
        _ => danger("Launch failed", &server_words()),
    }
}

/// Whether a problem is a refusal that ends as a toast (the session never started).
pub fn is_refusal(problem: &PlayerProblem, phase: Option<PlaybackPhase>) -> bool {
    problem.launch_refusal.is_some()
        || phase == Some(PlaybackPhase::Rejected)
        || matches!(
            problem.kind,
            ProblemKind::NoHost | ProblemKind::QuotaExceeded | ProblemKind::SessionInUse
        )
}

// --- failure cards -------------------------------------------------------------------------------

/// A terminal failure (`LaunchFailure`): what happened, what to do, the server's detail as small
/// print, and the app container's log tail when the server sent one.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Failure {
    pub title: String,
    pub message: String,
    pub detail: Option<String>,
    pub log_tail: Option<String>,
    /// A launch again could land differently (not a takeover, a revoked access or an update).
    pub retryable: bool,
    /// Which card it is, and with it the card's actions (U9: a takeover, a lost host, a rejoin
    /// that ran out have their own).
    pub kind: super::CardKind,
}

impl Failure {
    /// The text "Copy details" puts on the clipboard.
    pub fn details_text(&self, app_name: &str, session_id: Option<&str>) -> String {
        let mut out = format!("{}\n{}\n\nApp: {app_name}\n", self.title, self.message);
        if let Some(id) = session_id {
            out.push_str(&format!("Session: {id}\n"));
        }
        if let Some(detail) = &self.detail {
            out.push_str(&format!("Detail: {detail}\n"));
        }
        if let Some(tail) = &self.log_tail {
            out.push_str("\n--- app log tail ---\n");
            out.push_str(tail);
            out.push('\n');
        }
        out
    }

    /// The log tail's line count.
    pub fn log_lines(&self) -> usize {
        self.log_tail
            .as_deref()
            .map_or(0, |tail| tail.lines().count())
    }
}

const FAILURE_CODE_HEADLINE: [(&str, &str); 2] = [
    (
        "app_exited_early",
        "The app exited before producing any video",
    ),
    ("app_never_presented", "The game never started"),
];

const APP_NEVER_PRESENTED_GENERIC: &str = "The app produced no video within the boot time limit. \
     Nothing is running, so it is safe to launch again.";
const APP_NEVER_PRESENTED_MARKER: &str = "(app_never_presented)";
const VIDEO_REFUSED_MARKER: &str = "cannot decode the negotiated codec";
/// The `failure_code` of a session whose host rejected this device's answer (amendment 108).
const ANSWER_REJECTED_CODE: &str = "answer_rejected";
const APP_LOG_TAIL_DELIMITER: &str = "--- app log tail ---\n";

/// The failure card for a session that ended with `problem`, or `None` when the end is not a
/// failure card's (a refusal is a toast; a plain stop shows nothing).
pub fn failure_card(problem: &PlayerProblem) -> Option<Failure> {
    let card = |title: &str, message: &str, detail: Option<String>, retryable: bool| Failure {
        title: title.to_owned(),
        message: message.to_owned(),
        detail,
        log_tail: None,
        retryable,
        kind: Default::default(),
    };
    match problem.kind {
        ProblemKind::NoHost
        | ProblemKind::QuotaExceeded
        | ProblemKind::SessionInUse
        | ProblemKind::Compatibility
        | ProblemKind::Authentication
        | ProblemKind::HttpsRequired
        | ProblemKind::InvalidAction => None,
        ProblemKind::TakenOver => Some(Failure {
            kind: CardKind::TakenOver,
            ..card(
                "This session moved to another device",
                "You opened this session somewhere else, and that device has the stream now. \
                 Take it back to play here, or leave it running there.",
                None,
                false,
            )
        }),
        ProblemKind::SessionEnded => Some(card(
            "Your access to this app was removed",
            "This session ended because you no longer have access to the app.",
            None,
            false,
        )),
        // Core's own host-lost recovery giving up, or the offline reaper failing the session
        // (`end_reason: host_lost`): the same card, with the server's words as the
        // detail when it was the server that said so.
        ProblemKind::HostLost => Some(host_lost(
            problem
                .server_failure
                .is_some()
                .then(|| problem.message.clone())
                .filter(|m| !m.trim().is_empty()),
        )),
        ProblemKind::Control if problem.server_failure.is_some() => {
            Some(server_failure_card(problem))
        }
        ProblemKind::Control if problem.launch_refusal.is_some() => None,
        _ if codec_cause(problem).is_some() => {
            let cause = codec_cause(problem).unwrap_or_default();
            let retry = if !problem.retryable {
                ""
            } else if cause.contains(crate::advertised_codecs::UNREADABLE) {
                " Try again."
            } else {
                " Try again: the host may choose another codec."
            };
            Some(card(
                CANNOT_PLAY_TITLE,
                &format!("{cause}{retry}"),
                Some(problem.message.clone()).filter(|m| !m.trim().is_empty()),
                problem.retryable,
            ))
        }
        _ if decoder_failed(problem) => {
            let next = if problem.retryable {
                "Try again. If it keeps failing, restart Photon."
            } else {
                "If it keeps failing, restart Photon."
            };
            Some(card(
                CANNOT_PLAY_TITLE,
                &format!("{DECODER_FAILED} {next}"),
                Some(problem.message.clone()).filter(|m| !m.trim().is_empty()),
                problem.retryable,
            ))
        }
        // The device's own guess: the transport never came up, or the engine gave out.
        _ => Some(card(
            "Could not reach the stream",
            "The connection to the host could not be established from this device. Check your \
             network, then launch again.",
            Some(problem.message.clone()).filter(|m| !m.trim().is_empty()),
            problem.retryable,
        )),
    }
}

const CANNOT_PLAY_TITLE: &str = "This device cannot play the stream";
const DECODER_FAILED: &str = "The video decoder on this device failed.";

/// Whether this device's video decoder, and not the network, is why `problem` ended the session.
fn decoder_failed(problem: &PlayerProblem) -> bool {
    use crate::failure_cause::{ProblemCause, StreamCause};
    problem.cause == ProblemCause::Stream(StreamCause::DecoderFailed)
}

/// Why this device cannot play the stream, in a sentence, when that and not the network ended the
/// session: the codec ([`codec_cause`]) or the decoder.
pub fn device_cause(problem: &PlayerProblem) -> Option<String> {
    codec_cause(problem).or_else(|| decoder_failed(problem).then(|| DECODER_FAILED.to_owned()))
}

/// The sentence that says so when the stream's form, and not the network, is why `problem` ended
/// the session: the host's offer named no codec this device offered, or could not be read, or this
/// device cannot decode the codec it sent.
pub fn codec_cause(problem: &PlayerProblem) -> Option<String> {
    if let Some(crate::media_candidate::FailureKind::DecodeUnsupported { codec }) = problem
        .launch_failure
        .as_ref()
        .and_then(|failure| failure.failure_kind.as_ref())
    {
        return Some(format!(
            "The host sent video as {}, which this device cannot decode.",
            codec.to_ascii_uppercase()
        ));
    }
    if problem.kind != ProblemKind::Media {
        return None;
    }
    // `OfferRefused`'s own words, wherever the problem quotes them: a launch, a rejoin, or a
    // session that had played. A note about the release may follow in brackets.
    let refusal = &problem.message[problem.message.find("the host offered video ")?..];
    let refusal = refusal.split(" (").next().unwrap_or(refusal);
    Some(format!("T{}.", &refusal[1..]))
}

/// The refusal code of a launch no host can run for want of its compatibility tool.
pub const COMPAT_TOOL_MISSING_CODE: &str = "compat_tool_missing";

/// The refusal code of a launch whose saves are on a host that is offline or gone.
pub const HOME_HOST_UNAVAILABLE_CODE: &str = "home_host_unavailable";

/// The web client's host-lost screen (`SessionPage`, "Host went offline"), with the server's own
/// words, when it gave some, as the detail. It promises nothing about the game's data (council
/// round 2): the host went, so what the game had not saved may have gone with it.
fn host_lost(detail: Option<String>) -> Failure {
    Failure {
        title: "Host went offline".to_owned(),
        message: "The game host lost its connection, so your session ended. Progress the game \
                  had not saved may be lost. Launch again to start on another host."
            .to_owned(),
        detail,
        log_tail: None,
        retryable: true,
        kind: CardKind::HostLost,
    }
}

/// `launchFailureFromSession` for a `failed` record.
fn server_failure_card(problem: &PlayerProblem) -> Failure {
    let server = problem.server_failure.clone().unwrap_or_default();
    let message = Some(problem.message.as_str()).filter(|m| !m.trim().is_empty());
    let headline = server.failure_code.as_deref().and_then(|code| {
        FAILURE_CODE_HEADLINE
            .iter()
            .find(|(known, _)| *known == code)
            .map(|(_, headline)| *headline)
    });
    if let Some(title) = headline {
        let generic = if server.failure_code.as_deref() == Some("app_never_presented") {
            APP_NEVER_PRESENTED_GENERIC
        } else {
            "The app container exited before the stream could start. Check the log below for \
             what happened."
        };
        return Failure {
            title: title.to_owned(),
            message: message.unwrap_or(generic).to_owned(),
            detail: server.state_detail,
            log_tail: server.app_log_tail,
            retryable: true,
            kind: Default::default(),
        };
    }
    if let Some(text) = message.filter(|m| m.contains(APP_NEVER_PRESENTED_MARKER)) {
        let (head, tail) = match text.find(APP_LOG_TAIL_DELIMITER) {
            Some(at) => (
                &text[..at],
                Some(&text[at + APP_LOG_TAIL_DELIMITER.len()..]).filter(|t| !t.is_empty()),
            ),
            None => (text, None),
        };
        let head = head.replace(APP_NEVER_PRESENTED_MARKER, "");
        let head = head.trim();
        return Failure {
            title: "The game never started".to_owned(),
            message: if head.is_empty() {
                APP_NEVER_PRESENTED_GENERIC.to_owned()
            } else {
                head.to_owned()
            },
            detail: server.state_detail,
            log_tail: tail.map(str::to_owned).or(server.app_log_tail),
            retryable: true,
            kind: Default::default(),
        };
    }
    // `failure_code: answer_rejected` (amendment 108): the host could not use this device's
    // answer, most often a codec it cannot decode. An older server says so only in its message.
    let answer_rejected = server.failure_code.as_deref() == Some(ANSWER_REJECTED_CODE);
    if answer_rejected || message.is_some_and(|m| m.contains(VIDEO_REFUSED_MARKER)) {
        return Failure {
            title: CANNOT_PLAY_TITLE.to_owned(),
            message: "This device refused the host's video, most likely because it cannot decode \
                      it."
            .to_owned(),
            detail: message.map(str::to_owned),
            log_tail: None,
            retryable: false,
            kind: Default::default(),
        };
    }
    Failure {
        title: "The launch failed".to_owned(),
        message: "The host could not start this session. Nothing is running, so it is safe to \
                  launch again."
            .to_owned(),
        detail: message.map(str::to_owned).or(server.state_detail),
        log_tail: server.app_log_tail,
        retryable: true,
        kind: Default::default(),
    }
}

// --- the loader ----------------------------------------------------------------------------------

/// What the loader shows now: [`Loader::observe`]'s answer.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LoaderView {
    /// The step in flight, 0-4 (4: every step done).
    pub step: usize,
    /// "Starting <game>" (§3.2), the loader's heading.
    pub title: String,
    /// The one status line under it, in plain words: the step's ([`STEP_STATUS`]), the
    /// getting-ready phrase or "Processing shaders" while the app boots, or the stall's sentence.
    pub status: String,
    /// The figure after the status line (the shader percentage), set in mono.
    pub status_figure: Option<String>,
    /// The elapsed time, `m:ss`, from [`ELAPSED_SHOWN_MS`] on.
    pub elapsed: Option<String>,
    /// The stall's Details (its explanation) are open.
    pub details_open: bool,
    /// The web client's two-line headline, kept for the pilot: a verb and the step's word.
    pub verb: &'static str,
    pub word: String,
    pub rail: [StepState; STEP_COUNT],
    /// The line under the headline: the shader figure, a getting-ready phrase, or empty.
    pub line: String,
    /// The line is a decorative phrase (not announced).
    pub line_decorative: bool,
    /// Steam's shader progress while the app boots, when above 0.
    pub shader_percent: Option<u8>,
    pub stall: Option<StallVerdict>,
    /// "Keep waiting" is offered with the stall.
    pub can_keep_waiting: bool,
    pub waiting: Option<Waiting>,
    /// The handoff: every step is done and the app has presented (or the reveal cap passed). The
    /// loader is gone from then on.
    pub revealed: bool,
    /// Milliseconds since Play.
    pub elapsed_ms: u64,
}

impl LoaderView {
    /// Cancel's words: "Cancel and go back" beside a stall (`SessionLoader`), else "Cancel".
    pub fn cancel_label(&self) -> &'static str {
        crate::ui::ActionId::LaunchCancel
            .spec()
            .label_in(self.cancel_words())
    }

    /// Which of `launch.cancel`'s labels the loader shows.
    pub fn cancel_words(&self) -> crate::ui::LabelContext {
        if self.stall.is_some() {
            crate::ui::LabelContext::Stalled
        } else {
            crate::ui::LabelContext::Default
        }
    }

    /// What VoiceOver hears for the loader: the heading and the status line.
    pub fn summary(&self) -> String {
        match &self.status_figure {
            Some(figure) => format!("{}. {} {figure}", self.title, self.status),
            None => format!("{}. {}", self.title, self.status),
        }
    }

    /// The stall's Details toggle's words.
    pub fn details_label(&self) -> &'static str {
        if self.details_open {
            "Hide details"
        } else {
            "Details"
        }
    }
}

/// One launch's loader: its clocks and what it has latched. Built at Play, fed every refresh.
#[derive(Debug, Clone)]
pub struct Loader {
    started_ms: u64,
    phase_key: Option<(LaunchPhase, u32)>,
    phase_started_ms: u64,
    transport_started_ms: Option<u64>,
    wait_again: u32,
    /// The Keep waiting the transport clock was last re-armed for.
    transport_wait_again: u32,
    phrase: usize,
    phrase_at_ms: Option<u64>,
    seed: u64,
    revealed: bool,
    /// The wait being counted down: core's key for it, the remaining time core last published,
    /// and this clock's deadline from it.
    retry: Option<((u32, u64), u64, u64)>,
    /// When each step was first seen done, on this loader's clock.
    done_at: [Option<u64>; STEP_COUNT],
    /// The stall's Details are open.
    details_open: bool,
}

impl Loader {
    /// A loader for a launch pressed at `now_ms`. `seed` picks the phrases (any value; fixed in
    /// tests and snapshots).
    pub fn new(now_ms: u64, seed: u64) -> Self {
        let seed = seed | 1;
        Loader {
            started_ms: now_ms,
            phase_key: None,
            phase_started_ms: now_ms,
            transport_started_ms: None,
            wait_again: 0,
            transport_wait_again: 0,
            phrase: (splitmix(seed) % GETTING_READY_PHRASES.len() as u64) as usize,
            phrase_at_ms: None,
            seed,
            revealed: false,
            retry: None,
            done_at: [None; STEP_COUNT],
            details_open: false,
        }
    }

    /// When Play was pressed.
    pub fn started_ms(&self) -> u64 {
        self.started_ms
    }

    /// When each step was first seen done, as milliseconds after Play.
    pub fn step_times(&self) -> [Option<u64>; STEP_COUNT] {
        self.done_at
            .map(|at| at.map(|at| at.saturating_sub(self.started_ms)))
    }

    pub fn revealed(&self) -> bool {
        self.revealed
    }

    /// "Keep waiting": one more full budget on both clocks (`waitAgain`: the phase clock and the
    /// transport clock re-arm at the next observation).
    pub fn keep_waiting(&mut self) {
        self.wait_again += 1;
        self.details_open = false;
    }

    /// Open or close the stall's Details; whether they are open now.
    pub fn toggle_details(&mut self) -> bool {
        self.details_open = !self.details_open;
        self.details_open
    }

    /// Follow `session` at `now_ms`, and say what to show.
    pub fn observe(&mut self, session: &ActiveSession, app_name: &str, now_ms: u64) -> LoaderView {
        let progress = &session.progress;
        let steps = derive_steps(progress, session.server_state.as_ref(), app_name);
        for at in self.done_at.iter_mut().take(steps.step) {
            at.get_or_insert(now_ms);
        }
        let elapsed = now_ms.saturating_sub(self.started_ms);
        // The handoff is latched: a late record cannot bring the loader back. The app's hold is
        // core's (`app_presented`, with its own cap); past the same figure from Play an input
        // channel that never reported no longer holds it: a picture is enough.
        let capped = elapsed >= REVEAL_CAP_MS && progress.first_frame && progress.app_presented;
        if !self.revealed && (signals_reveal(progress) || capped) {
            self.revealed = true;
        }

        let waiting = self.waiting(progress.retry, app_name, now_ms);

        // The two clocks. The phase clock restarts on every phase change (and on Keep waiting),
        // so a stall is reported against the phase that actually stopped; the transport clock
        // starts when the control plane first says running and does not follow the phase. The
        // phase is the server's (`stall_phase`), and so is the budget when it runs a clock for it.
        let phase = stall_phase(session, steps.step);
        let budgets = progress.lifecycle.as_ref().map(|server| &server.budgets);
        let key = (phase, self.wait_again);
        if waiting.is_some() || self.phase_key != Some(key) {
            self.phase_key = (waiting.is_none()).then_some(key);
            self.phase_started_ms = now_ms;
        }
        // Keep waiting re-arms the transport clock too: from now if running, else from when it is.
        if self.transport_wait_again != self.wait_again {
            self.transport_wait_again = self.wait_again;
            self.transport_started_ms = progress.server_running.then_some(now_ms);
        }
        match (progress.server_running, self.transport_started_ms) {
            (true, None) => self.transport_started_ms = Some(now_ms),
            (false, _) => self.transport_started_ms = None,
            _ => {}
        }
        let stall = if self.revealed || waiting.is_some() {
            None
        } else {
            resolve_stall(&StallInputs {
                phase,
                ws_open: progress.signaling_open,
                host_assigned: progress.host_assigned,
                session_running: progress.server_running,
                ice_up: progress.peer_connected,
                phase_budget_ms: phase.stall_budget_ms(budgets),
                phase_elapsed_ms: now_ms.saturating_sub(self.phase_started_ms),
                transport_elapsed_ms: self
                    .transport_started_ms
                    .map_or(0, |since| now_ms.saturating_sub(since)),
            })
        };

        // The getting-ready line: the shader figure when above 0, else a phrase that changes
        // every 3 s while the app boots.
        let (line, line_decorative, shader_percent) = if !steps.booting {
            self.phrase_at_ms = None;
            (String::new(), false, None)
        } else {
            match progress.shader_percent.filter(|percent| *percent > 0) {
                Some(percent) => (
                    format!("Processing shaders — {percent}%"),
                    false,
                    Some(percent),
                ),
                None => {
                    let since = *self.phrase_at_ms.get_or_insert(now_ms);
                    if now_ms.saturating_sub(since) >= GETTING_READY_MS {
                        self.phrase_at_ms = Some(now_ms);
                        self.next_phrase();
                    }
                    (GETTING_READY_PHRASES[self.phrase].to_owned(), true, None)
                }
            }
        };

        let mut rail = [StepState::Pending; STEP_COUNT];
        for (index, state) in rail.iter_mut().enumerate() {
            *state = if waiting.is_some() {
                // A wait has not started connecting: the track stays, unlit, no glint.
                StepState::Pending
            } else if index < steps.step {
                StepState::Done
            } else if index == steps.step {
                if stall.is_some() {
                    StepState::Stalled
                } else {
                    StepState::Active
                }
            } else {
                StepState::Pending
            };
        }
        let (status, status_figure) = match (&stall, shader_percent) {
            // A capacity wait: one line, its countdown the figure ("Waiting for a free slot ·
            // retry in 0:03").
            _ if waiting.is_some() => {
                let wait = waiting.as_ref().expect("checked");
                match countdown_parts(wait.seconds) {
                    (_, Some(figure)) => (format!("{} · retry in", wait.short), Some(figure)),
                    (_, None) => (format!("{} · retrying…", wait.short), None),
                }
            }
            (Some(stall), _) => (stall.title.to_owned(), None),
            (None, Some(percent)) => ("Processing shaders".to_owned(), Some(format!("{percent}%"))),
            (None, None) if steps.booting => (line.clone(), None),
            (None, None) => (STEP_STATUS[steps.step.min(STEP_COUNT)].to_owned(), None),
        };
        // Details belong to a stall: closed whenever there is none.
        if stall.is_none() {
            self.details_open = false;
        }
        LoaderView {
            step: steps.step,
            title: loader_title(app_name),
            status,
            status_figure,
            elapsed: elapsed_label(elapsed),
            details_open: self.details_open,
            verb: steps.verb,
            word: steps.word,
            rail,
            line,
            line_decorative,
            shader_percent,
            can_keep_waiting: stall.as_ref().is_some_and(StallVerdict::keep_waiting_helps),
            stall,
            waiting,
            revealed: self.revealed,
            elapsed_ms: elapsed,
        }
    }

    fn waiting(
        &mut self,
        wait: Option<LaunchWait>,
        app_name: &str,
        now_ms: u64,
    ) -> Option<Waiting> {
        let Some(wait) = wait else {
            self.retry = None;
            return None;
        };
        let (title, body) = waiting_copy(wait.kind, app_name)?;
        // Core's due time, carried over to this clock: each publish says how long is left
        // (`remaining_ms`, from `due_at_ms` on core's clock); between publishes this clock counts
        // it down.
        let key = (wait.attempt, wait.due_at_ms);
        let deadline = match self.retry {
            Some((seen, remaining, deadline)) if seen == key && remaining == wait.remaining_ms => {
                deadline
            }
            _ => {
                let deadline = now_ms.saturating_add(wait.remaining_ms);
                self.retry = Some((key, wait.remaining_ms, deadline));
                deadline
            }
        };
        let left = deadline.saturating_sub(now_ms);
        Some(Waiting {
            title,
            body,
            short: waiting_short(wait.kind),
            seconds: left.div_ceil(1000),
            attempt: wait.attempt,
        })
    }

    /// A different phrase from the last (`pick(not)`), from this loader's seed.
    fn next_phrase(&mut self) {
        self.seed = splitmix(self.seed);
        let others = GETTING_READY_PHRASES.len() as u64 - 1;
        let pick = (self.seed % others) as usize;
        self.phrase = if pick >= self.phrase { pick + 1 } else { pick };
    }
}

fn splitmix(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[cfg(test)]
#[path = "loader_tests.rs"]
mod tests;
