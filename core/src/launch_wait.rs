//! The launch-wait machine (ADR-0007, slice 1): what a launch does between the Press and its first
//! frame, as one sans-IO function.
//!
//! The specification is `docs/adr/0007-appendix-transition-matrix.md`. Every rule here carries its
//! appendix id ([`Rule::id`]: `H.2`, `X10`, `W.12`), [`step`] returns the id of the one rule it
//! applied, and the tests in this module read the appendix's grid and rule tables and fail when
//! the code and the document disagree.
//!
//! ```text
//! start_launch(press, clock)             -> (P0, [Post])
//! start_rejoin(id, clock)                -> (H with no record, origin Rejoin, [Poll])
//! start_reconcile(press, repost, clock)  -> (P2, [Discover])
//! step(launch, event, clock)             -> actions, and the rule that produced them
//! launch.keep_waiting(clock)             -> the ended launch goes on in H, [Poll]
//! launch.check_again(clock)              -> the ended launch reads once in C, [Poll]
//! ```
//!
//! `step` reads no clock and performs no IO. Time comes in as [`Clock`]: awake time for every
//! deadline (Q1, Q2) and the client's own wall time for one thing, a token's age (D2). The driver
//! turns IO into [`Event`]s, performs the [`Action`]s and holds no policy.
//!
//! What the driver owes the machine:
//! - Every request action (`Post`, `Poll`, `Mint`, `Discover`) is answered by one event. A `Poll`
//!   or a `Mint` is not asked again until its answer arrives or the request limit
//!   ([`REQUEST_LIMIT_MS`]) has passed, so a driver that ticks while one is in flight gets no
//!   duplicate.
//! - `Attach` is performed in the heartbeat's last step, behind the fence drain (Q3), and answered
//!   by `Attached` or `AttachFailed` before the next `Tick`: `R.14` asks again on every due `Tick`.
//!   Those two events are sent only as such answers. The attach count is checked where an attach
//!   is asked (`M.16`, `R.14`), so an answer nobody asked for would pass it.
//! - When it performs `Attach`, after the fence drain, the driver reads [`Launch::peers_alive`]:
//!   the engine may keep the video peer only if that is true, and `Attached` must not report a
//!   kept video peer the machine saw die. `R.1` checks both.
//! - Every answer about a session says which: a record, `Gone`, `PollForbidden`, `Stateless`,
//!   `Unanswered`, each mint answer, and a `401` that answered a request about one. The machine
//!   fences them (Q6): one about another session than the launch's becomes `Stale`, and so does
//!   every one of them while the launch has no session yet.
//! - The follow of a session a give-up left behind, and its card's End session and
//!   End-and-replace, go through the launch's own [`Abandoned`] ([`Launch::abandoned_mut`]), not
//!   through a copy: once its release is out the launch refuses Keep waiting and Check again.
//! - A `401` that the client's own credential refresh cures is not an event: the layer that
//!   sends the request repeats it, and the machine never hears of it. Only a `401` that stands
//!   is `Unauthorized`.
//! - `Unanswered` says which request got no status line, the session read or a mint, and for a
//!   mint which route: only the silence of the mint `M` waits on lets it ask for the next.
//! - Amendment 120: [`Press::key_honoured`] is true only when `GET /v1/me` advertised
//!   `launch_idempotency_v1` before the launch. The driver makes one key a Press, sends it and
//!   the same body with every repeat, and sets `Found::exact` when a listed session's
//!   `idempotency_key` equals it. A `200` to a repeat is `LaunchCreated` with no tokens.
//! - It maps a mint answer as C3 says. The machine then decides what is retried (`M.2`): a
//!   mint is retried on a `5xx`, a `429`, an answer it could not read (a `4xx` without an
//!   `error.code` is one) and no answer at all. Any other `4xx` ends that mint at once: the launch, for the signaling token; WebTransport,
//!   for the transport token.
//! - Every engine event carries the epoch the engine tagged it with: media, closes, takeover
//!   and WebTransport. [`Launch::epoch`] is the open one, and an event of a closed epoch becomes
//!   `Stale`, so a stale `4410` cannot end the launch as taken over. An epoch is a peer
//!   generation, not a socket: within one epoch the engine must queue nothing from a socket it
//!   has retired.
//!
//! A signaling-token `409` means the session has ended whichever mint it answers, so it is a
//! global rule (`X13`), not only `M.4`: a late answer of a mint the launch has left still takes
//! it to C. The event names its route and its session; one for another session is `Stale`.
//!
//! Not wired: nothing in `player.rs` calls this module until slice 7.

mod abandoned;

pub use abandoned::{Abandoned, FollowRead, Followed, NextPress, PressPlan};

/// Milliseconds, on whichever clock the field names.
pub type Ms = u64;

// ---- Constants: the appendix's table, in its order -------------------------------------------

/// `assigned` ceiling, no served bound.
pub const ASSIGNED_CEILING_MS: Ms = 300_000;
/// Margin over a served clock (`start_timeout_s`, `budgets.assign_timeout_s`).
pub const SERVED_CLOCK_MARGIN_MS: Ms = 60_000;
/// No-record ceiling: a rejoin that has not been answered with a record.
pub const NO_RECORD_CEILING_MS: Ms = 30_000;
/// Silence guard: this many unanswered requests in a row…
pub const SILENCE_GUARD_REQUESTS: u32 = 3;
/// …and this long awake since the first of them was sent.
pub const SILENCE_GUARD_MS: Ms = 45_000;
/// Request limit before the first frame (every request but the `POST`).
pub const REQUEST_LIMIT_MS: Ms = 10_000;
/// Token usable: this long after receipt, on the client's own wall clock.
pub const TOKEN_USABLE_MS: Ms = 55_000;
/// Media deadline, armed by the first `running` record and never re-armed.
pub const MEDIA_DEADLINE_MS: Ms = 180_000;
/// Mint wait.
pub const MINT_WAIT_MS: Ms = 150_000;
/// Transport mint before fallback to WebRTC.
pub const TRANSPORT_MINT_FALLBACK_MS: Ms = 10_000;
/// WebTransport connect: `hello` to `hello_ack`, or what is left of the token if that is less.
pub const WEBTRANSPORT_CONNECT_MS: Ms = 15_000;
/// No offer after socket open (W).
pub const NO_OFFER_MS: Ms = 10_000;
/// `4409` closes: the third of a launch ends it.
pub const NOT_ASSIGNED_CLOSES: u32 = 3;
/// Reconcile window: this long…
pub const RECONCILE_WINDOW_MS: Ms = 10_000;
/// …and this many lists with no match.
pub const RECONCILE_LISTS: u32 = 3;
/// K caps its reconciling at this, whatever the lists said.
pub const CLOSING_RECONCILE_CAP_MS: Ms = 30_000;
/// Replacement wait: End-and-replace sends its Play after this at most (G6).
pub const REPLACEMENT_WAIT_MS: Ms = 45_000;
/// Discontinuity: a heartbeat gap this much longer than the driver's own blocking calls (Q2).
/// The driver's constant; kept here so every number of the ADR is in one place.
pub const DISCONTINUITY_GAP_MS: Ms = 3_000;
/// Discontinuity: a wall-clock step this much longer than the monotonic step (Q2). The driver's.
pub const DISCONTINUITY_WALL_STEP_MS: Ms = 2_000;
/// Discontinuity: after `Resumed` every armed deadline is at least this far away.
pub const WAKE_FLOOR_MS: Ms = 5_000;
/// Discontinuity: wakes push one deadline back by this much in total at most.
pub const WAKE_PUSH_CAP_MS: Ms = 30_000;

// ---- Constants the ADR and the rules state outside that table --------------------------------

/// Admission deadline: from the Press (D4, P1.1, P2.4).
pub const ADMISSION_MS: Ms = 150_000;
/// The code of the `409` a `POST` gets when its idempotency key names a different launch
/// (amendment 120).
pub const KEY_REUSED: &str = "idempotency_key_reused";
/// The most a server's `Retry-After` adds to the admission deadline.
pub const ADMISSION_GRACE_CAP_MS: Ms = 600_000;
/// An unanswered `POST` goes again this many times a launch when discovery finds nothing, unless
/// the server is known to honour this Press's key, which makes a second `POST` safe (G2).
pub const REPOSTS: u32 = 1;
/// `start_timeout_s` when the record has none (D4).
pub const START_TIMEOUT_DEFAULT_S: u64 = 90;
/// A served clock is clamped to this range before the margin is added (D4).
pub const SERVED_CLOCK_MIN_S: u64 = 30;
/// See [`SERVED_CLOCK_MIN_S`].
pub const SERVED_CLOCK_MAX_S: u64 = 900;
/// Rung Signaling: attach to video peer connected, or `hello_ack` (D5, Q8).
pub const RUNG_SIGNALING_MS: Ms = 30_000;
/// Rung Decode: connected to the first decode sample.
pub const RUNG_DECODE_MS: Ms = 20_000;
/// Rung Presentation: decoded to the first frame.
pub const RUNG_PRESENTATION_MS: Ms = 5_000;
/// Attaches a launch gets (D5).
pub const ATTACHES: u32 = 5;
/// Video takeover refusals that are retried; the next one ends the launch (A.10).
pub const REFUSAL_RETRIES: u32 = 5;
/// Video hold after a takeover refusal (A.10).
pub const VIDEO_HOLD_MS: Ms = 60_000;
/// Backoff after a failed attach, a mint error or a launch retry: this, doubling…
pub const BACKOFF_BASE_MS: Ms = 500;
/// …to this.
pub const BACKOFF_MAX_MS: Ms = 8_000;
/// A transport token must have this much of its 55 s left to be attached with (D6): less, and
/// the handshake could not finish before WebTransport is left for good, so a fresh one is minted.
pub const WEBTRANSPORT_TOKEN_MIN_LEFT_MS: Ms = 5_000;
/// The most a `Retry-After` defers one request (X9).
pub const RETRY_AFTER_CAP_MS: Ms = 60_000;
/// C reads the record for this long…
pub const CONFIRM_MS: Ms = 2_000;
/// …or this many reads.
pub const CONFIRM_READS: u32 = 4;
/// Certificate or pin failures in a row that end the launch as the trust problem (C6).
pub const CERTIFICATE_FAILURES: u32 = 2;
/// P2 and K list this often.
pub const LIST_EVERY_MS: Ms = 2_000;
/// The driver's limit on the `POST` (P0.6, K.11). The driver's; P0 and K lean on it.
pub const POST_LIMIT_MS: Ms = 30_000;
/// The abandoned launch is read this often while its card is up or a Play waits on it (G6)…
pub const FOLLOW_SHOWN_MS: Ms = 5_000;
/// …and this often otherwise.
pub const FOLLOW_IDLE_MS: Ms = 30_000;

/// The time of one step: awake time for deadlines, the client's wall clock for a token's age.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock {
    pub awake_ms: Ms,
    pub wall_ms: Ms,
}

// ---- States ---------------------------------------------------------------------------------

macro_rules! kinds {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $text:literal,)+ }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name { $($variant,)+ }

        impl $name {
            /// Every value, in the appendix's order.
            pub const ALL: &'static [$name] = &[$($name::$variant,)+];

            /// The appendix's name for it.
            pub fn name(self) -> &'static str {
                match self { $($name::$variant => $text,)+ }
            }
        }
    };
}

kinds! {
    /// The eleven states, by the appendix's letters.
    StateKind {
        P0 = "P0", P1 = "P1", P2 = "P2", H = "H", M = "M", R = "R", W = "W", A = "A", C = "C",
        K = "K", E = "E",
    }
}

kinds! {
    /// The 47 events, in the grid's row order.
    EventKind {
        LaunchCreated = "LaunchCreated", LaunchRetryable = "LaunchRetryable",
        LaunchFinal = "LaunchFinal", LaunchUnknown = "LaunchUnknown",
        LaunchNotSent = "LaunchNotSent", Unauthorized = "Unauthorized",
        UpdateRequired = "UpdateRequired", RecordWaiting = "RecordWaiting",
        RecordRunning = "RecordRunning", RecordEnded = "RecordEnded", Gone = "Gone",
        PollForbidden = "PollForbidden", Stateless = "Stateless", Unanswered = "Unanswered",
        MintToken = "MintToken", MintRetry = "MintRetry",
        MintNotReconnectable = "MintNotReconnectable",
        MintTransportUnavailable = "MintTransportUnavailable", Found = "Found",
        NotFound = "NotFound", DiscoveryFailed = "DiscoveryFailed", Attached = "Attached",
        AttachFailed = "AttachFailed", SocketOpen = "SocketOpen", OfferSeen = "OfferSeen",
        VideoConnected = "VideoConnected", Decoded = "Decoded", FirstFrame = "FirstFrame",
        Minor = "Minor", PeersLost = "PeersLost", SocketLost = "SocketLost",
        HostAway = "HostAway", NotAssigned = "NotAssigned", SessionClosed = "SessionClosed",
        HostBye = "HostBye", TakenOver = "TakenOver", VideoRefused = "VideoRefused",
        VideoAbandoned = "VideoAbandoned", Unplayable = "Unplayable",
        WtRetryable = "WtRetryable", WtFallback = "WtFallback",
        LegacyHostLost = "LegacyHostLost", Stale = "Stale", Cancel = "Cancel", End = "End",
        Resumed = "Resumed", Tick = "Tick",
    }
}

macro_rules! rules {
    ($($variant:ident = $id:literal,)+) => {
        /// One rule of the appendix, or a state's default (ignore and log).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Rule {
            $($variant,)+
            /// No rule names the pair: the state's default.
            Default(StateKind),
        }

        impl Rule {
            /// The 13 global and 106 state rules.
            pub const EXPLICIT: &'static [Rule] = &[$(Rule::$variant,)+];

            /// The appendix's id (`H.2`, `X10`), or `·` for a default, as the grid writes it.
            pub fn id(self) -> &'static str {
                match self {
                    $(Rule::$variant => $id,)+
                    Rule::Default(_) => "·",
                }
            }
        }
    };
}

rules! {
    X1 = "X1", X2 = "X2", X3 = "X3", X4 = "X4", X5 = "X5", X6 = "X6", X7 = "X7", X8 = "X8",
    X9 = "X9", X10 = "X10", X11 = "X11", X12 = "X12", X13 = "X13",
    P0_1 = "P0.1", P0_2 = "P0.2", P0_3 = "P0.3", P0_4 = "P0.4", P0_5 = "P0.5", P0_6 = "P0.6",
    P1_1 = "P1.1",
    P2_1 = "P2.1", P2_2 = "P2.2", P2_3 = "P2.3", P2_4 = "P2.4",
    H1 = "H.1", H2 = "H.2", H3 = "H.3", H4 = "H.4", H5 = "H.5", H6 = "H.6", H7 = "H.7",
    H8 = "H.8", H9 = "H.9",
    M1 = "M.1", M2 = "M.2", M3 = "M.3", M4 = "M.4", M5 = "M.5", M6 = "M.6", M7 = "M.7",
    M8 = "M.8", M9 = "M.9", M10 = "M.10", M11 = "M.11", M12 = "M.12", M13 = "M.13",
    M14 = "M.14", M15 = "M.15", M16 = "M.16", M17 = "M.17", M18 = "M.18",
    R1 = "R.1", R2 = "R.2", R3 = "R.3", R4 = "R.4", R5 = "R.5", R6 = "R.6", R7 = "R.7",
    R8 = "R.8", R9 = "R.9", R10 = "R.10", R11 = "R.11", R12 = "R.12", R13 = "R.13",
    R14 = "R.14", R15 = "R.15", R16 = "R.16",
    W1 = "W.1", W2 = "W.2", W3 = "W.3", W4 = "W.4", W5 = "W.5", W6 = "W.6", W7 = "W.7",
    W8 = "W.8", W9 = "W.9", W10 = "W.10", W11 = "W.11", W12 = "W.12", W13 = "W.13",
    W14 = "W.14", W15 = "W.15", W16 = "W.16", W17 = "W.17",
    A1 = "A.1", A2 = "A.2", A3 = "A.3", A4 = "A.4", A5 = "A.5", A6 = "A.6", A7 = "A.7",
    A8 = "A.8", A9 = "A.9", A10 = "A.10", A11 = "A.11", A12 = "A.12", A13 = "A.13",
    A14 = "A.14", A15 = "A.15", A16 = "A.16", A17 = "A.17", A18 = "A.18", A19 = "A.19",
    C1 = "C.1", C2 = "C.2", C3 = "C.3", C4 = "C.4", C5 = "C.5",
    K1 = "K.1", K2 = "K.2", K3 = "K.3", K4 = "K.4", K5 = "K.5", K6 = "K.6", K7 = "K.7",
    K8 = "K.8", K9 = "K.9", K10 = "K.10", K11 = "K.11",
}

/// The global rule for this pair, if one names it. Global rules are keyed by event, so two never
/// compete.
fn global_rule(state: StateKind, event: EventKind) -> Option<Rule> {
    use EventKind as Ev;
    use StateKind as S;
    let live = state != S::E;
    let has_id = matches!(state, S::H | S::M | S::R | S::W | S::A | S::C);
    match event {
        Ev::Stale if live => Some(Rule::X1),
        Ev::Minor if live => Some(Rule::X2),
        Ev::UpdateRequired if live && state != S::K => Some(Rule::X3),
        Ev::Unauthorized if live && state != S::K => Some(Rule::X4),
        Ev::RecordEnded if has_id => Some(Rule::X5),
        Ev::Gone if has_id => Some(Rule::X6),
        Ev::TakenOver if has_id => Some(Rule::X7),
        Ev::PollForbidden if has_id => Some(Rule::X8),
        Ev::Stateless if has_id && state != S::C => Some(Rule::X9),
        Ev::Cancel if live => Some(Rule::X10),
        Ev::End if live => Some(Rule::X11),
        Ev::Resumed if live => Some(Rule::X12),
        // M has its own rule for the answer of the mint it is waiting on (M.4).
        Ev::MintNotReconnectable if has_id && state != S::M => Some(Rule::X13),
        _ => None,
    }
}

/// The state's own rule for this event, if it has one. A state has at most one.
fn state_rule(state: StateKind, event: EventKind) -> Option<Rule> {
    use EventKind as Ev;
    use Rule::*;
    use StateKind as S;
    Some(match (state, event) {
        (S::P0, Ev::LaunchCreated) => P0_1,
        (S::P0, Ev::LaunchRetryable) => P0_2,
        (S::P0, Ev::LaunchFinal) => P0_3,
        (S::P0, Ev::LaunchUnknown) => P0_4,
        (S::P0, Ev::LaunchNotSent) => P0_5,
        (S::P0, Ev::Tick) => P0_6,

        (S::P1, Ev::Tick) => P1_1,

        (S::P2, Ev::Found) => P2_1,
        (S::P2, Ev::NotFound) => P2_2,
        (S::P2, Ev::DiscoveryFailed) => P2_3,
        (S::P2, Ev::Tick) => P2_4,

        (S::H, Ev::RecordWaiting) => H1,
        (S::H, Ev::RecordRunning) => H2,
        (S::H, Ev::Unanswered) => H3,
        (S::H, Ev::LegacyHostLost) => H4,
        (S::H, Ev::FirstFrame) => H5,
        (S::H, Ev::PeersLost) => H6,
        (S::H, Ev::Tick) => H7,
        (S::H, Ev::VideoConnected) => H8,
        (S::H, Ev::Decoded) => H9,

        (S::M, Ev::MintToken) => M1,
        (S::M, Ev::MintRetry) => M2,
        (S::M, Ev::Unanswered) => M3,
        (S::M, Ev::MintNotReconnectable) => M4,
        (S::M, Ev::MintTransportUnavailable) => M5,
        (S::M, Ev::RecordWaiting) => M6,
        (S::M, Ev::RecordRunning) => M7,
        (S::M, Ev::FirstFrame) => M8,
        (S::M, Ev::PeersLost) => M9,
        (S::M, Ev::HostAway) => M10,
        (S::M, Ev::LegacyHostLost) => M11,
        (S::M, Ev::SessionClosed) => M12,
        (S::M, Ev::VideoRefused) => M13,
        (S::M, Ev::VideoAbandoned) => M14,
        (S::M, Ev::Unplayable) => M15,
        (S::M, Ev::Tick) => M16,
        (S::M, Ev::VideoConnected) => M17,
        (S::M, Ev::Decoded) => M18,

        (S::R, Ev::Attached) => R1,
        (S::R, Ev::AttachFailed) => R2,
        (S::R, Ev::Unplayable) => R3,
        (S::R, Ev::RecordWaiting) => R4,
        (S::R, Ev::RecordRunning) => R5,
        (S::R, Ev::Unanswered) => R6,
        (S::R, Ev::FirstFrame) => R7,
        (S::R, Ev::PeersLost) => R8,
        (S::R, Ev::HostAway) => R9,
        (S::R, Ev::LegacyHostLost) => R10,
        (S::R, Ev::SessionClosed) => R11,
        (S::R, Ev::VideoRefused) => R12,
        (S::R, Ev::VideoAbandoned) => R13,
        (S::R, Ev::Tick) => R14,
        (S::R, Ev::VideoConnected) => R15,
        (S::R, Ev::Decoded) => R16,

        (S::W, Ev::OfferSeen) => W1,
        (S::W, Ev::SocketOpen) => W2,
        (S::W, Ev::SocketLost) => W3,
        (S::W, Ev::HostAway) => W4,
        (S::W, Ev::LegacyHostLost) => W5,
        (S::W, Ev::NotAssigned) => W6,
        (S::W, Ev::SessionClosed) => W7,
        (S::W, Ev::HostBye) => W8,
        (S::W, Ev::Unplayable) => W9,
        (S::W, Ev::FirstFrame) => W10,
        (S::W, Ev::VideoConnected) => W11,
        (S::W, Ev::Decoded) => W12,
        (S::W, Ev::PeersLost) => W13,
        (S::W, Ev::RecordRunning) => W14,
        (S::W, Ev::RecordWaiting) => W15,
        (S::W, Ev::Unanswered) => W16,
        (S::W, Ev::Tick) => W17,

        (S::A, Ev::VideoConnected) => A1,
        (S::A, Ev::Decoded) => A2,
        (S::A, Ev::FirstFrame) => A3,
        (S::A, Ev::PeersLost) => A4,
        (S::A, Ev::SocketLost) => A5,
        (S::A, Ev::HostAway) => A6,
        (S::A, Ev::LegacyHostLost) => A7,
        (S::A, Ev::NotAssigned) => A8,
        (S::A, Ev::SessionClosed) => A9,
        (S::A, Ev::VideoRefused) => A10,
        (S::A, Ev::VideoAbandoned) => A11,
        (S::A, Ev::Unplayable) => A12,
        (S::A, Ev::HostBye) => A13,
        (S::A, Ev::WtRetryable) => A14,
        (S::A, Ev::WtFallback) => A15,
        (S::A, Ev::RecordRunning) => A16,
        (S::A, Ev::RecordWaiting) => A17,
        (S::A, Ev::Unanswered) => A18,
        (S::A, Ev::Tick) => A19,

        (S::C, Ev::RecordRunning) => C1,
        (S::C, Ev::RecordWaiting) => C2,
        (S::C, Ev::Stateless) => C3,
        (S::C, Ev::Unanswered) => C4,
        (S::C, Ev::Tick) => C5,

        (S::K, Ev::LaunchCreated) => K1,
        (S::K, Ev::LaunchRetryable) => K2,
        (S::K, Ev::LaunchFinal) => K3,
        (S::K, Ev::LaunchNotSent) => K4,
        (S::K, Ev::LaunchUnknown) => K5,
        (S::K, Ev::Found) => K6,
        (S::K, Ev::NotFound) => K7,
        (S::K, Ev::DiscoveryFailed) => K8,
        (S::K, Ev::Unauthorized) => K9,
        (S::K, Ev::UpdateRequired) => K10,
        (S::K, Ev::Tick) => K11,

        _ => return None,
    })
}

/// The one rule for a state and an event: the global rule if one names the pair, else the state's
/// own rule, else the state's default.
pub fn rule_for(state: StateKind, event: EventKind) -> Rule {
    global_rule(state, event)
        .or_else(|| state_rule(state, event))
        .unwrap_or(Rule::Default(state))
}

// ---- The launch's data ----------------------------------------------------------------------

/// Whose session this is, which decides what Cancel does (G4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Origin {
    /// This Press created it. Cancel releases it.
    Launch,
    /// Continue playing, the return from the background, Rejoin on a card. Cancel detaches.
    Rejoin,
    /// A discovery match by app and time (G2): a guess. Cancel detaches.
    Adopted,
}

/// The transport an attach goes out on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    WebTransport,
    WebRtc,
}

impl Transport {
    /// The token an attach on this transport spends.
    pub fn token(self) -> TokenKind {
        match self {
            Transport::WebTransport => TokenKind::Transport,
            Transport::WebRtc => TokenKind::Signaling,
        }
    }
}

/// The two tokens: signaling attaches WebRTC, transport attaches WebTransport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Signaling,
    Transport,
}

impl TokenKind {
    fn transport(self) -> Transport {
        match self {
            TokenKind::Signaling => Transport::WebRtc,
            TokenKind::Transport => Transport::WebTransport,
        }
    }
}

/// A token as the driver received it. Its age is the difference of two readings of the client's
/// own wall clock (D2); the server's `expires_at` is never an input.
#[derive(Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub value: String,
    /// The client's wall clock when the answer carrying it was read.
    pub received_wall_ms: Ms,
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Token")
            .field("kind", &self.kind)
            .field("value", &"<redacted>")
            .field("received_wall_ms", &self.received_wall_ms)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HeldToken {
    token: Token,
    used: bool,
}

/// The session `state` as this build reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecordState {
    Pending,
    Assigned,
    Starting,
    /// A state this build does not know. It waits under the `assigned` ceiling.
    Unknown,
    Running,
    Stopping,
    Stopped,
    Failed,
}

impl RecordState {
    /// `pending`, `assigned`, `starting`, or unknown: no attach may go out (D1).
    pub fn is_waiting(self) -> bool {
        matches!(
            self,
            RecordState::Pending
                | RecordState::Assigned
                | RecordState::Starting
                | RecordState::Unknown
        )
    }

    /// `stopping`, `stopped` or `failed` (D3).
    pub fn is_ended(self) -> bool {
        matches!(
            self,
            RecordState::Stopping | RecordState::Stopped | RecordState::Failed
        )
    }
}

/// The record's `transport`, as this build can use it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Served {
    WebRtc,
    WebTransport,
    /// A transport this build cannot play: the launch attaches the WebRTC tail (P0.1, D7).
    Unplayable,
}

/// Why the server says a session ended (X5). The card is keyed on `end_reason`, never on the
/// record's `state` and never on `failure_code`: a code this build does not know is carried for
/// the card's detail and decides nothing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerEnd {
    pub end_reason: Option<String>,
    pub failure_code: Option<String>,
    pub message: Option<String>,
}

impl ServerEnd {
    /// The session ended because nothing connected to it (`idle_timeout`, `client_disconnected`):
    /// not a host fault and not something to retry by itself. A session no client's media
    /// transport ever connected to ends `failed`, with the failure code `client_never_connected`
    /// and an error text (erratum to amendment 117). Before that it reads `stopping` while the
    /// host tears it down, where the host and the control plane both have
    /// `idle_reap_stopping_v1` (amendment 123), and `running` where one of them does not. An
    /// older agent's is stored `stopped`. Every form carries `idle_timeout` from its first ended
    /// read, and the code only once it is `failed`: this reads the reason, never the code.
    pub fn nobody_connected(&self) -> bool {
        matches!(
            self.end_reason.as_deref(),
            Some("idle_timeout" | "client_disconnected")
        )
    }
}

/// CN-9, when a server sends it (amendment 121): whether a client is attached, and whether it is
/// this device. `None` in either is "the server cannot tell". For display only: a client that
/// streams can read `false` for a moment, so nothing stops or reaps a session on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attachment {
    pub attached: Option<bool>,
    pub this_device: Option<bool>,
}

impl Attachment {
    /// The session is on another device. `None` when nobody is attached or nothing says who.
    pub fn elsewhere(self) -> Option<bool> {
        match self.attached {
            Some(true) => self.this_device.map(|this| !this),
            Some(false) | None => None,
        }
    }
}

/// The fields of a session record the machine reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub id: String,
    pub app: String,
    pub state: RecordState,
    pub transport: Served,
    /// `start_timeout_s`: the `starting` ceiling is this, clamped, plus the margin (D4).
    pub start_timeout_s: Option<u64>,
    /// `budgets.assign_timeout_s` (CN-2), once a server sends it: it replaces the 300 s.
    pub assign_timeout_s: Option<u64>,
    /// The end's reason, on an ended record.
    pub end: Option<ServerEnd>,
    /// CN-9. `None` when the record does not carry it.
    pub attached: Option<Attachment>,
}

/// A control answer the card may quote: a refusal, a `Stateless` read, a mint error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub code: Option<String>,
    pub message: Option<String>,
}

/// The versions a `426` names.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Versions {
    pub min_client_version: Option<String>,
    pub latest_client_version: Option<String>,
}

/// Why a request got no status line (C2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SilenceCause {
    /// A certificate or pin failure. Two in a row are the trust problem (C6).
    Certificate,
    Unreachable,
    Timeout,
}

/// Which request a silence answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    /// `GET /v1/sessions/{id}`.
    Read,
    /// A token route, and which.
    Mint(TokenKind),
}

/// A request with no status line: when it was sent, in awake time, and why it failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Silence {
    pub sent_awake_ms: Ms,
    pub cause: SilenceCause,
}

/// What every media event carries: the peer generation it came from and when the engine queued
/// it, in awake time (Q4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub epoch: u64,
    pub queued_awake_ms: Ms,
}

/// What an accepted attach kept alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kept {
    /// A live video peer was kept: connected and carrying media.
    pub video: bool,
    /// A live audio peer was kept. Only decides whether its `pc` is asked for an offer (D8).
    pub audio: bool,
}

/// A peer connection of the WebRTC tail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pc {
    Video,
    Audio,
}

/// Why WebTransport may be retried once with a fresh token (A.14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WtRetry {
    AuthFailed,
    StreamLost,
}

/// Why WebTransport was left, as the engine saw it. [`FallbackReason::wire`] is what is reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackReason {
    /// The connect deadline passed (D6).
    DeadlinePassed,
    /// The `session_not_ready` retry budget was spent.
    RetryBudgetSpent,
    ConnectFailed,
    /// The transport-token route answered `409 transport_unavailable` at `running` (M.5).
    TransportUnavailable,
    AuthFailed,
    UnsupportedVersion,
    TakeoverRateLimited,
    DecoderUnsupported,
    DecodeError,
    StreamLost,
    /// An unknown close code, or anything else.
    Internal,
}

impl FallbackReason {
    /// The `transport.fallback` reason (`control-api.md` §Transport fallback). A passed deadline
    /// and a spent retry budget both report `connect_timeout` (CN-6).
    pub fn wire(self) -> &'static str {
        match self {
            FallbackReason::DeadlinePassed | FallbackReason::RetryBudgetSpent => "connect_timeout",
            FallbackReason::ConnectFailed | FallbackReason::TransportUnavailable => {
                "connect_failed"
            }
            FallbackReason::AuthFailed => "auth_failed",
            FallbackReason::UnsupportedVersion => "unsupported_version",
            FallbackReason::TakeoverRateLimited => "takeover_rate_limited",
            FallbackReason::DecoderUnsupported => "decoder_unsupported",
            FallbackReason::DecodeError => "decode_error",
            FallbackReason::StreamLost => "stream_lost",
            FallbackReason::Internal => "internal",
        }
    }
}

/// The session list the Press saw, for G2's guess: its ids and its `Date` header (the server's
/// clock, Unix ms). The machine keeps it for the driver's comparison and reads only its presence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PressList {
    pub ids: Vec<String>,
    pub date_unix_ms: Ms,
}

/// A Play the player made (CONTEXT.md), as far as the machine needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Press {
    pub app: String,
    /// CN-8's idempotency key, when this build sends one. The driver makes it (16 to 64
    /// characters in the draft contract); the machine only carries it. With it a discovery match
    /// is exact.
    pub key: Option<String>,
    /// The server is known to honour the key: `GET /v1/me` advertised `launch_idempotency_v1`
    /// (amendment 120). False until that has been read. It is known before the launch, not
    /// from the `POST`'s own answer: the answer is what gets lost.
    /// Only then can this Press's session be found by its key alone, and only then is a second
    /// `POST` with the same key safe (G2). While it is false the launch sends one more `POST`
    /// at most ([`REPOSTS`]).
    pub key_honoured: bool,
    /// The good session list the Press saw, if it saw one.
    pub list: Option<PressList>,
}

// ---- Events ---------------------------------------------------------------------------------

/// What the driver tells the machine. It maps IO to these and adds nothing (appendix, Events).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    // `POST /v1/sessions` (C3)
    LaunchCreated {
        record: Record,
        signaling: Option<Token>,
        transport: Option<Token>,
    },
    LaunchRetryable {
        refusal: Answer,
        retry_after_ms: Option<Ms>,
    },
    LaunchFinal {
        refusal: Answer,
    },
    /// The request was written and no readable answer came back.
    LaunchUnknown,
    LaunchNotSent {
        cause: SilenceCause,
    },
    // every control answer
    Unauthorized {
        /// The session the refused request was about, when it was about one. A `401` that
        /// answers another session's request is not this launch's.
        session: Option<String>,
    },
    UpdateRequired {
        versions: Versions,
    },
    // `GET /v1/sessions/{id}`
    RecordWaiting {
        record: Record,
    },
    RecordRunning {
        record: Record,
    },
    RecordEnded {
        record: Record,
    },
    Gone {
        id: String,
    },
    PollForbidden {
        id: String,
    },
    Stateless {
        id: String,
        answer: Answer,
        retry_after_ms: Option<Ms>,
    },
    /// No status line, from a session read or from a mint.
    Unanswered {
        id: String,
        /// Which of the two it was. A read's silence is not a mint's: only the mint's lets M
        /// ask for the next one.
        of: Asked,
        silence: Silence,
    },
    // the two token routes
    MintToken {
        id: String,
        token: Token,
    },
    /// An error answer of a mint that is not one of the answers below: a `5xx`, a `429`, an
    /// answer that could not be read, a `403` or another `4xx`. `M.2` says which are retried.
    MintRetry {
        id: String,
        error: Answer,
        /// The route that answered.
        route: TokenKind,
        retry_after_ms: Option<Ms>,
    },
    /// Any `409` from the signaling-token route that has an `error.code`, whatever it is, and
    /// `409 session_not_reconnectable` from the transport-token route.
    MintNotReconnectable {
        error: Answer,
        /// The route that answered.
        route: TokenKind,
        /// The session the mint was for. An answer for another session is not this launch's.
        id: String,
    },
    MintTransportUnavailable {
        id: String,
        error: Answer,
    },
    // `GET /v1/sessions`, in P2 and K only
    Found {
        record: Record,
        /// Matched by this Press's key (CN-8). Otherwise a guess by app and time (G2).
        exact: bool,
    },
    NotFound,
    DiscoveryFailed {
        /// `None` when the server answered (contact); the silence when it did not.
        silence: Option<Silence>,
    },
    // the engine accepted or refused the attach command
    Attached {
        kept: Kept,
    },
    AttachFailed,
    // media
    SocketOpen {
        stamp: Stamp,
    },
    /// The first host video offer of an epoch.
    OfferSeen {
        stamp: Stamp,
    },
    /// The video peer connected, or `hello_ack`.
    VideoConnected {
        stamp: Stamp,
    },
    Decoded {
        stamp: Stamp,
    },
    FirstFrame {
        stamp: Stamp,
    },
    /// Recovery spent, disconnected.
    PeersLost {
        stamp: Stamp,
    },
    Unplayable {
        stamp: Stamp,
    },
    // closes: a signaling close or a WebTransport close code
    /// `1001`, `1006`, `1011`, `4400`, `4401`, a failed dial (no code), any unknown code.
    SocketLost {
        code: Option<u16>,
        stamp: Stamp,
    },
    /// `4500`.
    HostAway {
        code: Option<u16>,
        stamp: Stamp,
    },
    /// `4409`.
    NotAssigned {
        code: Option<u16>,
        stamp: Stamp,
    },
    /// `4404`, WebTransport `session_ended`, or a `bye` that is not a takeover.
    SessionClosed {
        code: Option<u16>,
        stamp: Stamp,
    },
    /// `1000`.
    HostBye {
        code: Option<u16>,
        stamp: Stamp,
    },
    /// `4410`, `taken_over`.
    TakenOver {
        code: Option<u16>,
        stamp: Stamp,
    },
    // takeover, on video
    VideoRefused {
        stamp: Stamp,
    },
    VideoAbandoned {
        stamp: Stamp,
    },
    // WebTransport, after the engine closed the connection
    WtRetryable {
        cause: WtRetry,
        stamp: Stamp,
    },
    WtFallback {
        reason: FallbackReason,
        stamp: Stamp,
    },
    // other media
    /// ICE blips and recoveries, every audio event, later offers, `session_not_ready` retries,
    /// trickle.
    Minor,
    Stale,
    /// An older server's `host_lost` detail appearing on a live record.
    LegacyHostLost,
    // player and time
    /// Escape, loader Cancel, Leave, quit, window close, sign-out, backgrounding.
    Cancel,
    /// End session, End-and-replace.
    End,
    Resumed,
    Tick,
}

impl Event {
    pub fn kind(&self) -> EventKind {
        use EventKind as K;
        match self {
            Event::LaunchCreated { .. } => K::LaunchCreated,
            Event::LaunchRetryable { .. } => K::LaunchRetryable,
            Event::LaunchFinal { .. } => K::LaunchFinal,
            Event::LaunchUnknown => K::LaunchUnknown,
            Event::LaunchNotSent { .. } => K::LaunchNotSent,
            Event::Unauthorized { .. } => K::Unauthorized,
            Event::UpdateRequired { .. } => K::UpdateRequired,
            Event::RecordWaiting { .. } => K::RecordWaiting,
            Event::RecordRunning { .. } => K::RecordRunning,
            Event::RecordEnded { .. } => K::RecordEnded,
            Event::Gone { .. } => K::Gone,
            Event::PollForbidden { .. } => K::PollForbidden,
            Event::Stateless { .. } => K::Stateless,
            Event::Unanswered { .. } => K::Unanswered,
            Event::MintToken { .. } => K::MintToken,
            Event::MintRetry { .. } => K::MintRetry,
            Event::MintNotReconnectable { .. } => K::MintNotReconnectable,
            Event::MintTransportUnavailable { .. } => K::MintTransportUnavailable,
            Event::Found { .. } => K::Found,
            Event::NotFound => K::NotFound,
            Event::DiscoveryFailed { .. } => K::DiscoveryFailed,
            Event::Attached { .. } => K::Attached,
            Event::AttachFailed => K::AttachFailed,
            Event::SocketOpen { .. } => K::SocketOpen,
            Event::OfferSeen { .. } => K::OfferSeen,
            Event::VideoConnected { .. } => K::VideoConnected,
            Event::Decoded { .. } => K::Decoded,
            Event::FirstFrame { .. } => K::FirstFrame,
            Event::PeersLost { .. } => K::PeersLost,
            Event::Unplayable { .. } => K::Unplayable,
            Event::SocketLost { .. } => K::SocketLost,
            Event::HostAway { .. } => K::HostAway,
            Event::NotAssigned { .. } => K::NotAssigned,
            Event::SessionClosed { .. } => K::SessionClosed,
            Event::HostBye { .. } => K::HostBye,
            Event::TakenOver { .. } => K::TakenOver,
            Event::VideoRefused { .. } => K::VideoRefused,
            Event::VideoAbandoned { .. } => K::VideoAbandoned,
            Event::WtRetryable { .. } => K::WtRetryable,
            Event::WtFallback { .. } => K::WtFallback,
            Event::Minor => K::Minor,
            Event::Stale => K::Stale,
            Event::LegacyHostLost => K::LegacyHostLost,
            Event::Cancel => K::Cancel,
            Event::End => K::End,
            Event::Resumed => K::Resumed,
            Event::Tick => K::Tick,
        }
    }

    /// The stamp of an engine event: media, closes, takeover and WebTransport.
    fn stamp(&self) -> Option<Stamp> {
        match self {
            Event::SocketOpen { stamp }
            | Event::OfferSeen { stamp }
            | Event::VideoConnected { stamp }
            | Event::Decoded { stamp }
            | Event::FirstFrame { stamp }
            | Event::PeersLost { stamp }
            | Event::Unplayable { stamp }
            | Event::SocketLost { stamp, .. }
            | Event::HostAway { stamp, .. }
            | Event::NotAssigned { stamp, .. }
            | Event::SessionClosed { stamp, .. }
            | Event::HostBye { stamp, .. }
            | Event::TakenOver { stamp, .. }
            | Event::VideoRefused { stamp }
            | Event::VideoAbandoned { stamp }
            | Event::WtRetryable { stamp, .. }
            | Event::WtFallback { stamp, .. } => Some(*stamp),
            _ => None,
        }
    }

    /// The session a control answer is about: a read of it, a mint for it, or the request a
    /// `401` refused. `None` for answers about no one session (the `POST`, discovery).
    fn about(&self) -> Option<&str> {
        match self {
            Event::RecordWaiting { record }
            | Event::RecordRunning { record }
            | Event::RecordEnded { record } => Some(&record.id),
            Event::Gone { id }
            | Event::PollForbidden { id }
            | Event::Stateless { id, .. }
            | Event::Unanswered { id, .. }
            | Event::MintToken { id, .. }
            | Event::MintRetry { id, .. }
            | Event::MintNotReconnectable { id, .. }
            | Event::MintTransportUnavailable { id, .. } => Some(id),
            Event::Unauthorized { session } => session.as_deref(),
            _ => None,
        }
    }
}

// ---- Actions --------------------------------------------------------------------------------

/// What the driver performs. The ADR's thirteen, and `Follow` for the abandoned launch (G6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `POST /v1/sessions` for the Press, with its key when it has one.
    Post,
    /// `GET /v1/sessions/{id}`.
    Poll { id: String },
    /// The signaling-token or the transport-token route.
    Mint { id: String, kind: TokenKind },
    /// `GET /v1/sessions`, to find what an unanswered `POST` made (G2).
    Discover,
    /// Attach the engine, behind the fence drain (Q3). For WebTransport, `connect_within_ms` is
    /// what the handshake gets to reach `hello_ack` (D6).
    Attach {
        transport: Transport,
        token: Token,
        connect_within_ms: Option<Ms>,
    },
    /// `restart_ice` for a `pc` that has no live peer (D8).
    AskForOffer { pc: Pc },
    /// Stop the engine: the launch entered C, or E other than Playing.
    StopEngine,
    /// A video takeover was refused: no video restart before this awake time (A.10).
    HoldVideoRestarts { until_awake_ms: Ms },
    /// The hold is over: ask the video offer, once (A.19).
    RequestVideoOffer,
    /// Report `transport.fallback` with this reason.
    ReportFallback { reason: FallbackReason },
    /// The one release (`DELETE`) of this session (G1).
    Release { id: String },
    /// Leave the session running and stop following it here (G4).
    Detach { id: String },
    /// Show this.
    Publish(Notice),
    /// Keep reading this session by id after the give-up (G6).
    Follow { id: String },
}

/// What a launch shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// The card a launch that ended holds, with its actions (G5).
    Card(Card),
    /// A refusal keeps today's toast and gets no card: there is no session to rejoin or end.
    Toast(Option<Answer>),
    /// A line appended to the player's own end; it replaces nothing (C7).
    Note(Cause),
    /// The host-lost copy on the loader.
    HostLost,
}

/// An ended launch's card (G5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub cause: Cause,
    pub actions: &'static [CardAction],
    pub claim: Claim,
    /// The session the actions apply to, when there is one.
    pub id: Option<String>,
}

/// An action a card offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardAction {
    Update,
    SignIn,
    TryAgain,
    CheckAgain,
    Back,
    KeepWaiting,
    EndSession,
    Rejoin,
    TakeBack,
    Leave,
}

/// What a card claims about the session (G5, last column).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    NoClaim,
    /// There is no session.
    NoSession,
    Ended,
    Unknown,
    LiveAtLastRead,
    Live,
    OnAnotherDevice,
}

/// How a launch ended: the appendix's kinds of E.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Outcome {
    Rejected,
    GaveUp,
    ServerEnd,
    TakenOver,
    UserCancel,
    Detached,
    /// The first frame arrived: the launch leaves the machine.
    Playing,
}

/// The stage a launch could not get past (G5, "could not connect").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    Signaling,
    Decode,
    Presentation,
    MediaDeadline,
    Mint,
    /// The attach count is spent.
    Ladder,
    /// The third `4409`.
    NotAssigned,
}

/// What C read before it gave up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Read {
    Live,
    Unknown,
}

/// The cause an ended launch shows. [`Cause::visible`] says what the player sees for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cause {
    Playing,
    /// The player's own end. Nothing is shown.
    UserCancel,
    /// The player left a session that was not this Press's. Nothing is shown.
    Detached,
    /// The player cancelled and the launch could not be confirmed (K.11): a note.
    CancelUnconfirmed,
    Rejected,
    UpdateRequired,
    SignIn,
    ServerEnd,
    /// `404`: no longer exists on the server.
    Gone,
    TakenOver,
    /// `403` on the session read (X8).
    AccessRefused,
    /// Two certificate or pin failures in a row (C6).
    Trust,
    /// The silence guard (C6).
    LostContact,
    /// A rejoin that was answered, but never with a record, for 30 s (D4).
    NoRecord,
    /// A D4 ceiling: the server is still preparing.
    ServerStalled,
    CouldNotConnect(Stage),
    Unplayable,
    /// The sixth video takeover refusal.
    TakeoverRefused,
    TakeoverAbandoned,
    /// From C: a close said the session ended; this is what the last read said.
    HostClosed(Read),
    /// Check again read `running`: the session is live, and Rejoin is offered.
    StillRunning,
    /// From C: the signaling-token mint answered `409`, which means the session has ended, and
    /// no read inside C's window said how.
    ReconnectRefused,
    /// The launch could not be confirmed, and its Press is kept to reconcile (P2.4, and P1.1
    /// after a `POST` of this launch went unanswered).
    Unconfirmed,
    /// P0.4 with nothing to compare: the `POST` went unanswered and the Press has neither a good
    /// list nor a key the server honours, so nothing could tell its session from another. There
    /// is nothing to check again.
    NothingToCompare,
    /// P1.1 when no `POST` of this launch was ever written, or each was refused: the server
    /// could not be reached and no session was made.
    NotSent,
    /// K.6 on a guess: unconfirmed, and the card offers End session for the matched id.
    UnconfirmedGuess,
}

/// What the player sees for a cause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visible {
    Card {
        actions: &'static [CardAction],
        claim: Claim,
    },
    /// Today's toast: it stays until dismissed and carries the one action the refusal allows.
    Toast,
    Note,
    /// The player's own end, or Playing.
    Nothing,
}

impl Cause {
    /// Every cause.
    pub const ALL: &'static [Cause] = &[
        Cause::Playing,
        Cause::UserCancel,
        Cause::Detached,
        Cause::CancelUnconfirmed,
        Cause::Rejected,
        Cause::UpdateRequired,
        Cause::SignIn,
        Cause::ServerEnd,
        Cause::Gone,
        Cause::TakenOver,
        Cause::AccessRefused,
        Cause::Trust,
        Cause::LostContact,
        Cause::NoRecord,
        Cause::ServerStalled,
        Cause::CouldNotConnect(Stage::Signaling),
        Cause::CouldNotConnect(Stage::Decode),
        Cause::CouldNotConnect(Stage::Presentation),
        Cause::CouldNotConnect(Stage::MediaDeadline),
        Cause::CouldNotConnect(Stage::Mint),
        Cause::CouldNotConnect(Stage::Ladder),
        Cause::CouldNotConnect(Stage::NotAssigned),
        Cause::Unplayable,
        Cause::TakeoverRefused,
        Cause::TakeoverAbandoned,
        Cause::HostClosed(Read::Live),
        Cause::HostClosed(Read::Unknown),
        Cause::ReconnectRefused,
        Cause::StillRunning,
        Cause::Unconfirmed,
        Cause::NothingToCompare,
        Cause::NotSent,
        Cause::UnconfirmedGuess,
    ];

    /// The G5 table: the card and its actions, the toast, a note, or nothing.
    pub fn visible(self) -> Visible {
        use CardAction as B;
        let card = |actions, claim| Visible::Card { actions, claim };
        match self {
            Cause::Playing | Cause::UserCancel | Cause::Detached => Visible::Nothing,
            Cause::CancelUnconfirmed => Visible::Note,
            Cause::Rejected => Visible::Toast,
            Cause::UpdateRequired => card(&[B::Update], Claim::NoClaim),
            Cause::SignIn => card(&[B::SignIn], Claim::NoClaim),
            Cause::ServerEnd | Cause::Gone | Cause::ReconnectRefused => {
                card(&[B::TryAgain], Claim::Ended)
            }
            Cause::TakenOver => card(&[B::TakeBack, B::Leave], Claim::OnAnotherDevice),
            Cause::AccessRefused => card(&[B::Back], Claim::NoClaim),
            Cause::Trust | Cause::LostContact | Cause::NoRecord => {
                card(&[B::CheckAgain, B::Back], Claim::Unknown)
            }
            Cause::ServerStalled => card(&[B::KeepWaiting, B::EndSession], Claim::LiveAtLastRead),
            Cause::CouldNotConnect(_) => card(&[B::Rejoin, B::EndSession], Claim::LiveAtLastRead),
            Cause::Unplayable => card(&[B::EndSession, B::Back], Claim::LiveAtLastRead),
            Cause::TakeoverRefused | Cause::TakeoverAbandoned => {
                card(&[B::Rejoin, B::Back], Claim::Live)
            }
            Cause::HostClosed(Read::Live) => card(&[B::Rejoin], Claim::Live),
            Cause::StillRunning => card(&[B::Rejoin, B::EndSession], Claim::Live),
            Cause::HostClosed(Read::Unknown) => card(&[B::CheckAgain], Claim::Unknown),
            Cause::Unconfirmed => card(&[B::CheckAgain, B::Back], Claim::Unknown),
            Cause::NothingToCompare => card(&[B::Back], Claim::Unknown),
            Cause::NotSent => card(&[B::TryAgain, B::Back], Claim::NoSession),
            Cause::UnconfirmedGuess => {
                card(&[B::EndSession, B::CheckAgain, B::Back], Claim::Unknown)
            }
        }
    }

    /// Whether a give-up with this cause leaves a session that core keeps following (G6). After
    /// a `401` or a `426` the session is kept as unknown, so the Play that follows the sign-in
    /// rejoins it instead of making a second one.
    pub fn followed(self) -> bool {
        matches!(
            self,
            Cause::SignIn
                | Cause::UpdateRequired
                | Cause::Trust
                | Cause::LostContact
                | Cause::NoRecord
                | Cause::ServerStalled
                | Cause::CouldNotConnect(_)
                | Cause::Unplayable
                | Cause::TakeoverRefused
                | Cause::TakeoverAbandoned
                | Cause::HostClosed(_)
                | Cause::StillRunning
                | Cause::UnconfirmedGuess
        )
    }
}

/// An ended launch. It absorbs every event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub outcome: Outcome,
    pub cause: Cause,
    /// The rule that ended it.
    pub rule: Rule,
    /// Whether that rule emitted the release.
    pub released: bool,
    /// The server's end (X5).
    pub server: Option<ServerEnd>,
    /// The refusal (rejected), or the last `Stateless` or mint error (give-ups).
    pub answer: Option<Answer>,
    /// The last silence's cause, for the lost-contact and trust cards.
    pub silence: Option<SilenceCause>,
    /// The session core keeps following after a give-up (G6).
    pub abandoned: Option<Abandoned>,
    /// The Press whose `POST` may have made a session nobody found: one went unanswered, and
    /// the launch ended before a session was known. The next Play of that game starts at
    /// [`start_reconcile`], not at a `POST`.
    pub unconfirmed: Option<Press>,
    /// The state the last record read, for a card that says what the server is doing: the
    /// stalled card says "still preparing" from this, not from a guess.
    pub last_read: Option<RecordState>,
}

/// A deadline in awake time, and how far wakes have pushed it (Q2, X12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deadline {
    at: Ms,
    pushed: Ms,
}

impl Deadline {
    fn at(at: Ms) -> Deadline {
        Deadline { at, pushed: 0 }
    }

    /// When it expires, in awake time.
    pub fn due(self) -> Ms {
        self.at
    }

    fn passed(self, now: Ms) -> bool {
        now >= self.at
    }

    /// After a wake the deadline is at least [`WAKE_FLOOR_MS`] away, and wakes move it by
    /// [`WAKE_PUSH_CAP_MS`] in total at most.
    fn wake(&mut self, now: Ms) {
        let floor = now.saturating_add(WAKE_FLOOR_MS);
        if self.at < floor {
            let push = (floor - self.at).min(WAKE_PUSH_CAP_MS - self.pushed);
            self.at += push;
            self.pushed += push;
        }
    }
}

/// The rung of an attach (Q8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rung {
    Signaling,
    Decode,
    Presentation,
}

impl Rung {
    fn budget(self) -> Ms {
        match self {
            Rung::Signaling => RUNG_SIGNALING_MS,
            Rung::Decode => RUNG_DECODE_MS,
            Rung::Presentation => RUNG_PRESENTATION_MS,
        }
    }

    fn stage(self) -> Stage {
        match self {
            Rung::Signaling => Stage::Signaling,
            Rung::Decode => Stage::Decode,
            Rung::Presentation => Stage::Presentation,
        }
    }
}

/// A video hold on A: the rung clock is stopped and what was left of it is kept (Q8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hold {
    until: Ms,
    remaining: Ms,
}

/// The video peer of the open epoch (Q7), as the machine has seen it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Peers {
    /// The open epoch has none: nothing was attached in it, or the engine was stopped.
    None,
    /// An attach built them and nothing has been heard from them yet.
    Built,
    /// Connected, or decoding, and not reported lost.
    Alive,
    /// Reported lost, or left behind with their transport.
    Dead,
}

/// What H holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// No record yet (a rejoin before its first answer), under the no-record ceiling.
    Nothing { ceiling: Deadline },
    /// A record that is not `running`, under that state's ceiling.
    Waiting(RecordState),
    /// A `running` record that is no longer fresh: a fresh one is owed before any attach.
    FreshOwed,
}

/// Why C is reading the record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirming {
    /// `4404`, `session_ended`, a `bye` that is not a takeover.
    Closed,
    /// `1000`.
    HostBye,
    /// The signaling-token mint answered `409`: the session has ended.
    NotReconnectable,
    /// Check again on an ended launch's card: one read, then the card for what it said.
    CheckAgain,
}

/// A state and what it keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Posting: `POST /v1/sessions` in flight.
    P0,
    /// Refusal wait.
    P1 { due: Ms },
    /// Reconciling an unanswered `POST` through discovery.
    P2 {
        since: Ms,
        lists: u32,
        next_list_at: Ms,
        /// Whether the `POST` goes again when nothing is found (G2). Not on Check again.
        repost: bool,
    },
    /// Held: has an id; no attach may go out.
    H { held: Held },
    /// Minting.
    M {
        kind: TokenKind,
        since: Ms,
        /// The mint wait.
        wait: Deadline,
        /// A transport mint falls back to WebRTC at this.
        fallback: Option<Deadline>,
        next_at: Ms,
        tries: u32,
        /// A mint was asked and has not been answered: no other goes out before `next_at`.
        in_flight: bool,
    },
    /// Ready: holds a usable token; the attach goes out on a `Tick`.
    R { kind: TokenKind },
    /// No offer yet: WebRTC attached and offers asked for.
    W {
        attached_at: Ms,
        /// The Signaling rung, from the attach.
        rung: Deadline,
        opened_at: Option<Ms>,
        no_offer: Option<Deadline>,
        connected_at: Option<Ms>,
        decoded_at: Option<Ms>,
    },
    /// Attaching.
    A {
        transport: Transport,
        rung: Rung,
        /// When the rung's budget is spent, unless a hold has stopped its clock.
        due: Deadline,
        connected_at: Option<Ms>,
        decoded_at: Option<Ms>,
        hold: Option<Hold>,
    },
    /// Confirming which end a close meant.
    C {
        why: Confirming,
        deadline: Deadline,
        reads: u32,
        /// Whether the last read that returned a record said the session is live.
        live: Option<bool>,
    },
    /// Closing: the player cancelled while the `POST` was unresolved.
    K {
        post_in_flight: bool,
        since: Ms,
        cap: Deadline,
        lists: u32,
        next_list_at: Ms,
    },
    /// Ended.
    E(Box<Ended>),
}

impl State {
    pub fn kind(&self) -> StateKind {
        match self {
            State::P0 => StateKind::P0,
            State::P1 { .. } => StateKind::P1,
            State::P2 { .. } => StateKind::P2,
            State::H { .. } => StateKind::H,
            State::M { .. } => StateKind::M,
            State::R { .. } => StateKind::R,
            State::W { .. } => StateKind::W,
            State::A { .. } => StateKind::A,
            State::C { .. } => StateKind::C,
            State::K { .. } => StateKind::K,
            State::E(_) => StateKind::E,
        }
    }
}

/// The contact record (C1, C2, C6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Contact {
    pub unanswered: u32,
    pub first_sent_awake_ms: Option<Ms>,
    pub last_cause: Option<SilenceCause>,
    pub certificate_failures: u32,
}

/// `budgets.assign_timeout_s` (amendment 118): one clock, started by the first read that carries
/// an integer and never restarted; withdrawn by a null after it, for good.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AssignBound {
    /// Null or absent on every read so far: no bound. The local 300 s ceiling applies.
    Unserved,
    /// The first integer, and when the read that carried it was received. A different integer
    /// later does not move it.
    Served { received: Ms, bound: u64 },
    /// Null after an integer (the session left the assign, or the control plane restarted): the
    /// bound is withdrawn and no integer returns for this session. The local ceiling is the
    /// backstop again, and not before one silence window after the read that withdrew it.
    Withdrawn { at: Ms },
    /// The bound's ceiling ended the wait and the player chose Keep waiting. It is not
    /// restarted: the local ceiling applies from there, and a later integer is not read.
    Passed,
}

/// When a waiting state was first read, and how far wakes have pushed its ceiling (D4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seen {
    since: Ms,
    pushed: Ms,
}

/// What `step` did: the one rule it applied, and the actions, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actions {
    /// The rule that matched the pair, or the state's default.
    pub rule: Rule,
    pub from: StateKind,
    pub to: StateKind,
    /// The closed epoch of a media event that was mapped to `Stale`, for the log (X1).
    pub stale_epoch: Option<u64>,
    pub list: Vec<Action>,
}

/// One launch, from its Press or its rejoin to its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    state: State,
    origin: Origin,
    id: Option<String>,
    app: Option<String>,
    press: Option<Press>,
    want: Transport,
    signaling: Option<HeldToken>,
    transport: Option<HeldToken>,
    wt_fresh_token_used: bool,
    attaches: u32,
    closes_4409: u32,
    refusals: u32,
    /// No attach goes out before this: the later of the attach backoff and a video hold.
    not_before: Ms,
    hold_until: Ms,
    /// Armed by `start_launch`, and again only by Keep waiting on a `pending` session. A
    /// `Retry-After` adds its grace.
    admission: Option<Deadline>,
    admission_grace_ms: Ms,
    post_retries: u32,
    /// A `POST` of this launch went unanswered and no session has been found since. Set at
    /// P0.4, at K.5 and by `start_reconcile`; cleared where a session is found (P0.1, P2.1, K.1,
    /// K.6) and by a `409 idempotency_key_reused`. While it stands every end keeps the Press,
    /// so the next Play reconciles first.
    post_unanswered: bool,
    /// How often P2.2 has sent the `POST` again ([`REPOSTS`]).
    reposts: u32,
    /// The one repeat of a launch whose answer was lost was refused, and the server does not
    /// honour the key: a refused repeat buys no other, so P1.1 ends the launch unconfirmed.
    repeat_refused: bool,
    /// WebTransport was left for good (A.15, A.14 once its fresh token is spent, M.2, M.5,
    /// M.16): no record brings it back.
    left_webtransport: bool,
    /// Armed by the first `running` record; never re-armed. A video hold pauses it.
    media_deadline: Option<Deadline>,
    /// Pending, assigned, starting, unknown: when each was first read.
    seen: [Option<Seen>; 4],
    /// `budgets.assign_timeout_s`, as the reads of an `assigned` session have served it.
    assign_bound: AssignBound,
    /// The first `start_timeout_s` a `starting` record served. Set once.
    start_bound: Option<u64>,
    epoch: u64,
    peers: Peers,
    /// The first host video offer for this session was seen (W.1). Kept until the launch ends:
    /// an attach retried before it is not a rebuild (second erratum to amendment 111).
    offer_seen: bool,
    /// When the session's one release was asked for from an ended launch's card (G6). Kept
    /// across Keep waiting and Check again, which it forbids.
    released_at: Option<Ms>,
    contact: Contact,
    /// The latest `Stateless` read, until a record withdraws it (C7).
    last_answer: Option<Answer>,
    /// The latest mint error, until a mint answers with a token.
    mint_error: Option<Answer>,
    /// The latest retryable refusal of the `POST`.
    last_refusal: Option<Answer>,
    last_read: Option<RecordState>,
    /// No poll goes out before this: one is in flight, or a `Retry-After` deferred it.
    poll_after: Ms,
}

/// A Press: P0, and the `POST`.
pub fn start_launch(press: Press, clock: Clock) -> (Launch, Vec<Action>) {
    let mut launch = Launch::new(State::P0, Origin::Launch, Transport::WebRtc);
    launch.app = Some(press.app.clone());
    launch.press = Some(press);
    launch.admission = Some(Deadline::at(clock.awake_ms + ADMISSION_MS));
    (launch, vec![Action::Post])
}

/// A rejoin (D7): H with no record, origin `Rejoin`, one poll asked. It attaches the WebRTC tail
/// to any session and reports no fallback.
pub fn start_rejoin(id: &str, clock: Clock) -> (Launch, Vec<Action>) {
    let now = clock.awake_ms;
    let held = Held::Nothing {
        ceiling: Deadline::at(now + NO_RECORD_CEILING_MS),
    };
    let mut launch = Launch::new(State::H { held }, Origin::Rejoin, Transport::WebRtc);
    launch.id = Some(id.to_owned());
    let mut list = Vec::new();
    launch.poll(now, &mut list);
    (launch, list)
}

/// A Press, or Check again, that meets an unconfirmed launch of the same game
/// ([`Ended::unconfirmed`]): P2, and discovery. A `POST` for it may have made a session, so none
/// goes out before discovery has looked (G2). `repost` is whether the `POST` goes again when
/// nothing is found: true for a Play, false for Check again, which then ends unconfirmed again.
pub fn start_reconcile(press: Press, repost: bool, clock: Clock) -> (Launch, Vec<Action>) {
    let now = clock.awake_ms;
    let state = State::P2 {
        since: now,
        lists: 0,
        next_list_at: now + LIST_EVERY_MS,
        repost,
    };
    let mut launch = Launch::new(state, Origin::Launch, Transport::WebRtc);
    launch.app = Some(press.app.clone());
    launch.press = Some(press);
    launch.post_unanswered = true;
    launch.admission = Some(Deadline::at(now + ADMISSION_MS));
    (launch, vec![Action::Discover])
}

/// One step. In order: the `Stale` mapping (and a guessed match under an honoured key read as
/// `NotFound`) and the contact update; the global rule for this event
/// in this state, if any; else the state's rule; else the state's default; then `StopEngine` if
/// the launch has just entered C, or E other than Playing.
pub fn step(launch: &mut Launch, event: Event, clock: Clock) -> Actions {
    let from = launch.state.kind();
    let mut list = Vec::new();
    if from == StateKind::E {
        return Actions {
            rule: Rule::Default(StateKind::E),
            from,
            to: from,
            stale_epoch: None,
            list,
        };
    }
    // 1. What is not this launch's becomes `Stale`: an engine event from a closed epoch, and a
    // control answer about another session. Then contact.
    // Amendment 120: where the server honours the key, this Press's session carries it. A
    // listed session of the same game without it may be another device's, so a guessed match
    // is no match.
    let event = match event {
        Event::Found { exact: false, .. } if launch.key_is_honoured() => Event::NotFound,
        event => event,
    };
    let mut stale_epoch = None;
    let foreign = match (event.about(), &launch.id) {
        (Some(about), Some(own)) => about != own,
        // No session yet: every answer about one is another launch's.
        (Some(_), None) => true,
        (None, _) => false,
    };
    let event = match event.stamp() {
        Some(stamp) if stamp.epoch != launch.epoch => {
            stale_epoch = Some(stamp.epoch);
            Event::Stale
        }
        _ if foreign => Event::Stale,
        _ => event,
    };
    launch.note_contact(&event, clock.awake_ms);
    // 2 to 4. One rule.
    let rule = rule_for(from, event.kind());
    launch.apply(rule, event, clock, &mut list);
    // 5. A peer left connected would keep the server's idle reap from firing.
    let to = launch.state.kind();
    let stopped = |kind: StateKind, launch: &Launch| {
        kind == StateKind::C || (kind == StateKind::E && !launch.is_playing())
    };
    if stopped(to, launch) && !matches!(from, StateKind::C | StateKind::E) {
        list.push(Action::StopEngine);
        // Stopping the engine closes the epoch (Q7).
        launch.epoch += 1;
        launch.peers = Peers::None;
    }
    Actions {
        rule,
        from,
        to,
        stale_epoch,
        list,
    }
}

/// What ends a launch, gathered before the state changes.
struct Ending {
    outcome: Outcome,
    cause: Cause,
    release: bool,
    detach: bool,
    server: Option<ServerEnd>,
    answer: Option<Answer>,
    /// The session the end is about, when it is not the launch's own id (K.6).
    session: Option<String>,
}

impl Ending {
    fn new(outcome: Outcome, cause: Cause) -> Ending {
        Ending {
            outcome,
            cause,
            release: false,
            detach: false,
            server: None,
            answer: None,
            session: None,
        }
    }

    fn gave_up(cause: Cause) -> Ending {
        Ending::new(Outcome::GaveUp, cause)
    }
}

fn backoff_ms(tries: u32) -> Ms {
    let doublings = tries.saturating_sub(1).min(16);
    (BACKOFF_BASE_MS << doublings).min(BACKOFF_MAX_MS)
}

/// A mint error that no retry can mend: any `4xx` but `429` with an `error.code`. (`401`, and
/// `404`, `409` and `426` with a code, arrive as their own events; this is what is left, `403` and
/// `400` among them.) The contract puts a code in every error body, so a `4xx` without one is an
/// answer that could not be read, a proxy's page for one, and is retried as such.
fn mint_refused(error: &Answer) -> bool {
    (400..500).contains(&error.status) && error.status != 429 && error.code.is_some()
}

fn seen_slot(state: RecordState) -> usize {
    match state {
        RecordState::Pending => 0,
        RecordState::Assigned => 1,
        RecordState::Starting => 2,
        _ => 3,
    }
}

impl Launch {
    fn new(state: State, origin: Origin, want: Transport) -> Launch {
        Launch {
            state,
            origin,
            id: None,
            app: None,
            press: None,
            want,
            signaling: None,
            transport: None,
            wt_fresh_token_used: false,
            attaches: 0,
            closes_4409: 0,
            refusals: 0,
            not_before: 0,
            hold_until: 0,
            admission: None,
            admission_grace_ms: 0,
            post_retries: 0,
            post_unanswered: false,
            reposts: 0,
            repeat_refused: false,
            left_webtransport: false,
            media_deadline: None,
            seen: [None; 4],
            assign_bound: AssignBound::Unserved,
            start_bound: None,
            epoch: 0,
            peers: Peers::None,
            offer_seen: false,
            released_at: None,
            contact: Contact::default(),
            last_answer: None,
            mint_error: None,
            last_refusal: None,
            last_read: None,
            poll_after: 0,
        }
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn kind(&self) -> StateKind {
        self.state.kind()
    }

    pub fn origin(&self) -> Origin {
        self.origin
    }

    /// The session, once known.
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    pub fn app(&self) -> Option<&str> {
        self.app.as_deref()
    }

    /// The Press this launch came from: its key and the list it saw, for the driver (G2).
    pub fn press(&self) -> Option<&Press> {
        self.press.as_ref()
    }

    /// The transport the next attach goes out on.
    pub fn want(&self) -> Transport {
        self.want
    }

    /// The open peer generation (Q7). A media event tagged with another is `Stale`.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Whether the open epoch's video peer is connected and not reported lost.
    pub fn peers_alive(&self) -> bool {
        self.peers == Peers::Alive
    }

    /// The open epoch's video peer, as the machine has seen it.
    pub fn peers(&self) -> Peers {
        self.peers
    }

    /// Whether this client has seen its first host video offer for the session (W.1). Until
    /// then a retried attach is not a rebuild and starts no recovery episode; the retries are
    /// this machine's alone (second erratum to amendment 111).
    pub fn offer_seen(&self) -> bool {
        self.offer_seen
    }

    /// The session a give-up left behind (G6). The driver's follow reads into this one, and the
    /// card's End session and End-and-replace are asked of this one, so the launch knows when
    /// its release is out.
    pub fn abandoned_mut(&mut self) -> Option<&mut Abandoned> {
        match &mut self.state {
            State::E(ended) => ended.abandoned.as_mut(),
            _ => None,
        }
    }

    pub fn attaches(&self) -> u32 {
        self.attaches
    }

    pub fn closes_4409(&self) -> u32 {
        self.closes_4409
    }

    pub fn refusals(&self) -> u32 {
        self.refusals
    }

    pub fn wt_fresh_token_used(&self) -> bool {
        self.wt_fresh_token_used
    }

    pub fn contact(&self) -> Contact {
        self.contact
    }

    /// The admission deadline, while the launch has one.
    pub fn admission_deadline(&self) -> Option<Ms> {
        self.admission.map(Deadline::due)
    }

    /// The media deadline, once the first `running` record armed it.
    pub fn media_deadline(&self) -> Option<Ms> {
        self.media_deadline.map(Deadline::due)
    }

    /// The end, once the launch has one.
    pub fn ended(&self) -> Option<&Ended> {
        match &self.state {
            State::E(ended) => Some(ended),
            _ => None,
        }
    }

    pub fn is_playing(&self) -> bool {
        self.ended()
            .is_some_and(|ended| ended.outcome == Outcome::Playing)
    }

    /// The awake time by which this state is left if nothing but `Tick` arrives (Q10). `None` in
    /// E, and where the bound is the driver's limit on the `POST`: P0, and K while it is in
    /// flight.
    pub fn deadline(&self) -> Option<Ms> {
        let media = self.media_deadline.map(Deadline::due);
        let least = |a: Ms, b: Option<Ms>| b.map_or(a, |b| a.min(b));
        match &self.state {
            State::P0 | State::E(_) => None,
            State::P1 { .. } | State::P2 { .. } => self.admission.map(Deadline::due),
            State::H { held } => match held {
                Held::Nothing { ceiling } => Some(least(ceiling.due(), media)),
                Held::Waiting(state) => self.ceiling(*state).map(|c| least(c.due(), media)),
                Held::FreshOwed => media,
            },
            State::M { wait, .. } => Some(least(wait.due(), media)),
            State::R { .. } => media,
            State::W { rung, .. } => Some(least(rung.due(), media)),
            State::A { due, hold, .. } => {
                let rung = hold.map_or(due.due(), |h| h.until + h.remaining);
                Some(least(rung, media))
            }
            State::C { deadline, .. } => Some(deadline.due()),
            State::K {
                post_in_flight,
                cap,
                ..
            } => (!post_in_flight).then_some(cap.due()),
        }
    }

    /// Keep waiting, on the stalled card: the same launch goes on, its origin unchanged, so a
    /// later Cancel still releases a session this Press created and still detaches a rejoin.
    /// It re-enters H and follows the session by id, with a fresh ceiling window for the state
    /// last read. A served assign bound is not restarted: it has passed, and the local 300 s
    /// applies. `None` when the launch did not end on that card, and once the session's release
    /// is out (G6): nothing follows a session the player ended.
    ///
    /// The driver drops the follow of [`Ended::abandoned`]: the launch reads the session again.
    pub fn keep_waiting(&mut self, clock: Clock) -> Option<Vec<Action>> {
        let ended = self.ended()?;
        if ended.cause != Cause::ServerStalled || self.id.is_none() || self.release_is_out() {
            return None;
        }
        let now = clock.awake_ms;
        let state = self
            .last_read
            .filter(|state| state.is_waiting())
            .unwrap_or(RecordState::Assigned);
        self.seen[seen_slot(state)] = Some(Seen {
            since: now,
            pushed: 0,
        });
        match state {
            RecordState::Pending if self.admission.is_some() => {
                self.admission = Some(Deadline::at(now + ADMISSION_MS));
            }
            RecordState::Assigned | RecordState::Unknown => {
                if let AssignBound::Served { .. } = self.assign_bound {
                    self.assign_bound = AssignBound::Passed;
                }
            }
            _ => {}
        }
        self.contact = Contact::default();
        self.last_answer = None;
        self.state = State::H {
            held: Held::Waiting(state),
        };
        let mut out = Vec::new();
        self.poll_now(now, &mut out);
        Some(out)
    }

    /// Check again, on a card that offers it for a session: one read by id, then the card for
    /// what was read. `running`: Rejoin is offered. Ended: the end's card. Still waiting: the
    /// stalled card. No record: unknown, as before. The launch and its origin are the same,
    /// except that a guessed match K.6 left behind is `Adopted` (G2). `None` when the card has
    /// no Check again or the launch has no session (an unconfirmed launch is checked with
    /// [`start_reconcile`]), and once the session's release is out (G6).
    pub fn check_again(&mut self, clock: Clock) -> Option<Vec<Action>> {
        let ended = self.ended()?;
        let offered = matches!(
            ended.cause.visible(),
            Visible::Card { actions, .. } if actions.contains(&CardAction::CheckAgain)
        );
        if !offered || ended.outcome != Outcome::GaveUp || self.release_is_out() {
            return None;
        }
        let ended = self.ended()?;
        let guessed = ended.abandoned.as_ref().map(|left| left.id.clone());
        if self.id.is_none() {
            self.id = Some(guessed?);
            self.origin = Origin::Adopted;
        }
        let now = clock.awake_ms;
        self.contact = Contact::default();
        self.last_answer = None;
        self.state = State::C {
            why: Confirming::CheckAgain,
            deadline: Deadline::at(now + CONFIRM_MS),
            reads: 0,
            live: None,
        };
        let mut out = Vec::new();
        self.poll_now(now, &mut out);
        Some(out)
    }

    // ---- shared pieces ----

    /// This Press sends a key and the server is known to honour it (amendment 120): the `POST`
    /// may be repeated, and only a match by that key is this Press's session.
    fn key_is_honoured(&self) -> bool {
        self.press
            .as_ref()
            .is_some_and(|press| press.key.is_some() && press.key_honoured)
    }

    /// There is something to find an unanswered `POST`'s session by: a good list the Press saw,
    /// or a key the server honours (G2).
    fn comparable(&self) -> bool {
        self.key_is_honoured()
            || self
                .press
                .as_ref()
                .is_some_and(|press| press.list.is_some())
    }

    /// Amendment 120: the `200` to a repeated `POST` may carry a provisional `transport`, so
    /// until the first attach each record says which one is wanted. Never for a rejoin, which
    /// attaches the WebRTC tail (D7), and never once WebTransport was left for good.
    fn follow_transport(&mut self, record: &Record) {
        if self.origin == Origin::Rejoin || self.attaches > 0 || self.left_webtransport {
            return;
        }
        self.want = match record.transport {
            Served::WebTransport => Transport::WebTransport,
            Served::WebRtc | Served::Unplayable => Transport::WebRtc,
        };
    }

    /// K.5, and K.2 to K.4 after an unanswered `POST`: the `POST` in flight is resolved, and K
    /// looks for the session one of this launch's `POST`s may have made.
    fn reconcile_closing(&mut self, now: Ms, out: &mut Vec<Action>) {
        if !matches!(
            self.state,
            State::K {
                post_in_flight: true,
                ..
            }
        ) {
            return;
        }
        self.state = State::K {
            post_in_flight: false,
            since: now,
            cap: Deadline::at(now + CLOSING_RECONCILE_CAP_MS),
            lists: 0,
            next_list_at: now + LIST_EVERY_MS,
        };
        out.push(Action::Discover);
    }

    /// Whether the session's one release has been asked for from the card of this ended launch.
    /// The launch keeps that, so no later end offers Rejoin or End session for it again.
    fn release_is_out(&mut self) -> bool {
        let asked = self
            .ended()
            .and_then(|ended| ended.abandoned.as_ref())
            .and_then(Abandoned::released_at);
        self.released_at = self.released_at.or(asked);
        self.released_at.is_some()
    }

    fn session(&self) -> String {
        self.id.clone().unwrap_or_default()
    }

    fn token(&self, kind: TokenKind) -> Option<&HeldToken> {
        match kind {
            TokenKind::Signaling => self.signaling.as_ref(),
            TokenKind::Transport => self.transport.as_ref(),
        }
    }

    fn keep_token(&mut self, token: Token) {
        let slot = match token.kind {
            TokenKind::Signaling => &mut self.signaling,
            TokenKind::Transport => &mut self.transport,
        };
        *slot = Some(HeldToken { token, used: false });
    }

    fn spend_token(&mut self, kind: TokenKind) {
        let held = match kind {
            TokenKind::Signaling => self.signaling.as_mut(),
            TokenKind::Transport => self.transport.as_mut(),
        };
        if let Some(held) = held {
            held.used = true;
        }
    }

    /// D2: unused, and received less than 55 s ago on the client's own wall clock. D6: a
    /// transport token also needs enough of that left for a handshake.
    fn usable(&self, kind: TokenKind, wall_ms: Ms) -> bool {
        let limit = match kind {
            TokenKind::Signaling => TOKEN_USABLE_MS,
            TokenKind::Transport => TOKEN_USABLE_MS - WEBTRANSPORT_TOKEN_MIN_LEFT_MS,
        };
        self.token(kind).is_some_and(|held| {
            !held.used && wall_ms.saturating_sub(held.token.received_wall_ms) < limit
        })
    }

    /// C1, C2: a status line is contact; a request with none is silence.
    fn note_contact(&mut self, event: &Event, now: Ms) {
        let silence = match event {
            Event::Unanswered { silence, .. } => Some(*silence),
            Event::DiscoveryFailed { silence } => {
                if silence.is_none() {
                    self.contact = Contact::default();
                }
                *silence
            }
            Event::LaunchNotSent { cause } => Some(Silence {
                sent_awake_ms: now,
                cause: *cause,
            }),
            Event::LaunchCreated { .. }
            | Event::LaunchRetryable { .. }
            | Event::LaunchFinal { .. }
            | Event::Unauthorized { .. }
            | Event::UpdateRequired { .. }
            | Event::RecordWaiting { .. }
            | Event::RecordRunning { .. }
            | Event::RecordEnded { .. }
            | Event::Gone { .. }
            | Event::PollForbidden { .. }
            | Event::Stateless { .. }
            | Event::MintToken { .. }
            | Event::MintRetry { .. }
            | Event::MintNotReconnectable { .. }
            | Event::MintTransportUnavailable { .. }
            | Event::Found { .. }
            | Event::NotFound => {
                self.contact = Contact::default();
                None
            }
            _ => None,
        };
        if let Some(silence) = silence {
            if self.contact.unanswered == 0 {
                self.contact.first_sent_awake_ms = Some(silence.sent_awake_ms.min(now));
            }
            self.contact.unanswered += 1;
            self.contact.last_cause = Some(silence.cause);
            self.contact.certificate_failures = match silence.cause {
                SilenceCause::Certificate => self.contact.certificate_failures + 1,
                _ => 0,
            };
        }
        // The answer of a session read: the next poll may go out.
        match event {
            Event::RecordWaiting { record }
            | Event::RecordRunning { record }
            | Event::RecordEnded { record } => {
                self.last_read = Some(record.state);
                self.poll_after = now;
                // An applied record withdraws a transient poll problem (C7).
                self.last_answer = None;
                // A rejoin learns its game from the record (G6 compares it with the next Press).
                if self.id.is_some() {
                    self.app = Some(record.app.clone());
                }
            }
            Event::Gone { .. } | Event::PollForbidden { .. } | Event::Stateless { .. } => {
                self.poll_after = now
            }
            Event::Unanswered {
                of: Asked::Read, ..
            } => self.poll_after = now,
            _ => {}
        }
    }

    /// C6, in its order: the trust problem, then the silence guard.
    fn guard(&self, now: Ms) -> Option<Cause> {
        if self.contact.certificate_failures >= CERTIFICATE_FAILURES {
            return Some(Cause::Trust);
        }
        let long = self
            .contact
            .first_sent_awake_ms
            .is_some_and(|sent| now.saturating_sub(sent) >= SILENCE_GUARD_MS);
        (self.contact.unanswered >= SILENCE_GUARD_REQUESTS && long).then_some(Cause::LostContact)
    }

    fn poll(&mut self, now: Ms, out: &mut Vec<Action>) {
        if now >= self.poll_after {
            self.poll_after = now + REQUEST_LIMIT_MS;
            out.push(Action::Poll { id: self.session() });
        }
    }

    fn poll_now(&mut self, now: Ms, out: &mut Vec<Action>) {
        self.poll_after = now;
        self.poll(now, out);
    }

    fn media_passed(&self, now: Ms) -> bool {
        self.media_deadline.is_some_and(|d| d.passed(now))
    }

    /// D5: armed by the first `running` record, wherever it arrives, and never again.
    fn arm_media(&mut self, now: Ms) {
        if self.media_deadline.is_none() {
            self.media_deadline = Some(Deadline::at(now + MEDIA_DEADLINE_MS));
        }
    }

    /// D5: after a failed attach the next one waits 0.5 s, doubling to 8 s.
    fn back_off(&mut self, now: Ms) {
        self.not_before = self.not_before.max(now + backoff_ms(self.attaches));
    }

    /// The ceiling of a waiting state (D4), each from the first record that read its state.
    ///
    /// `pending` keeps the admission deadline when the launch has one (a rejoin has none and gets
    /// the admission budget). `starting` gets the first `start_timeout_s` it was served, 90 s
    /// when none was, plus the margin. `assigned`, and a state this build does not know, get
    /// 300 s while `budgets.assign_timeout_s` is null or absent. From the first read that serves
    /// an integer the ceiling is that read's receipt time plus the integer plus the margin, and a
    /// later integer does not move it. A null after it withdraws the bound: the 300 s is the
    /// backstop again, one silence window after that read at the earliest.
    fn ceiling(&self, state: RecordState) -> Option<Deadline> {
        if state == RecordState::Pending {
            if let Some(admission) = self.admission {
                return Some(admission);
            }
        }
        let seen = self.seen[seen_slot(state)]?;
        let served = |s: u64| {
            s.clamp(SERVED_CLOCK_MIN_S, SERVED_CLOCK_MAX_S) * 1_000 + SERVED_CLOCK_MARGIN_MS
        };
        let at = match state {
            RecordState::Pending => seen.since + ADMISSION_MS,
            RecordState::Starting => {
                seen.since + served(self.start_bound.unwrap_or(START_TIMEOUT_DEFAULT_S))
            }
            _ => match self.assign_bound {
                AssignBound::Served { received, bound } => received + served(bound),
                AssignBound::Unserved | AssignBound::Passed => seen.since + ASSIGNED_CEILING_MS,
                // The read that withdrew the bound must not be the one that gives up.
                AssignBound::Withdrawn { at } => {
                    (seen.since + ASSIGNED_CEILING_MS).max(at + SILENCE_GUARD_MS)
                }
            },
        };
        Some(Deadline {
            at: at + seen.pushed,
            pushed: seen.pushed,
        })
    }

    /// H.1 and every other rule that takes a waiting record: H, under that state's ceiling. No
    /// later record re-arms a ceiling or replaces a served bound; a null after an integer
    /// withdraws it.
    fn hold(&mut self, record: &Record, now: Ms) {
        self.seen[seen_slot(record.state)].get_or_insert(Seen {
            since: now,
            pushed: 0,
        });
        match record.state {
            RecordState::Starting => self.start_bound = self.start_bound.or(record.start_timeout_s),
            RecordState::Assigned | RecordState::Unknown => {
                // Zero is no bound, as null is (the contract's decode says the same).
                let served = record.assign_timeout_s.filter(|bound| *bound > 0);
                self.assign_bound = match (self.assign_bound, served) {
                    (AssignBound::Unserved, Some(bound)) => AssignBound::Served {
                        received: now,
                        bound,
                    },
                    (AssignBound::Served { .. }, None) => AssignBound::Withdrawn { at: now },
                    (kept, _) => kept,
                };
            }
            _ => {}
        }
        self.state = State::H {
            held: Held::Waiting(record.state),
        };
    }

    fn mint(&mut self, now: Ms) {
        let kind = self.want.token();
        self.state = State::M {
            kind,
            since: now,
            wait: Deadline::at(now + MINT_WAIT_MS),
            fallback: (kind == TokenKind::Transport)
                .then(|| Deadline::at(now + TRANSPORT_MINT_FALLBACK_MS)),
            next_at: now.max(self.not_before),
            tries: 0,
            in_flight: false,
        };
    }

    /// R if the token for the wanted transport is unused and usable (D2), else M.
    fn ready_or_mint(&mut self, clock: Clock) {
        let kind = self.want.token();
        if self.usable(kind, clock.wall_ms) {
            self.state = State::R { kind };
        } else {
            self.mint(clock.awake_ms);
        }
    }

    /// M.5, and M.16's 10 s: the transport mint is given up and the launch wants WebRTC for good.
    /// A launch token that is still usable is used (R); else the mint becomes a signaling mint.
    fn leave_webtransport_minting(&mut self, clock: Clock) {
        self.want = Transport::WebRtc;
        self.left_webtransport = true;
        // A WebTransport connection the launch kept through a lost socket is left with it.
        self.peers = Peers::Dead;
        let not_before = self.not_before;
        if self.usable(TokenKind::Signaling, clock.wall_ms) {
            self.state = State::R {
                kind: TokenKind::Signaling,
            };
        } else if let State::M {
            kind,
            fallback,
            next_at,
            in_flight,
            ..
        } = &mut self.state
        {
            *kind = TokenKind::Signaling;
            *fallback = None;
            *next_at = clock.awake_ms.max(not_before);
            // The transport mint still out is a mint the launch has left.
            *in_flight = false;
        }
    }

    fn confirm(&mut self, why: Confirming, now: Ms, out: &mut Vec<Action>) {
        self.state = State::C {
            why,
            deadline: Deadline::at(now + CONFIRM_MS),
            reads: 0,
            live: None,
        };
        self.poll_now(now, out);
    }

    fn play(&mut self, rule: Rule, out: &mut Vec<Action>) {
        self.finish(rule, Ending::new(Outcome::Playing, Cause::Playing), out);
    }

    /// Every entry to E: the release or the detach, what is shown, and what is followed.
    fn finish(&mut self, rule: Rule, ending: Ending, out: &mut Vec<Action>) {
        let id = ending.session.or_else(|| self.id.clone());
        let mut released = false;
        if let Some(id) = &id {
            if ending.release {
                released = true;
                out.push(Action::Release { id: id.clone() });
            }
            if ending.detach {
                out.push(Action::Detach { id: id.clone() });
            }
        }
        // What the card may quote: the refusal, the last mint error where the mint is the cause,
        // else the last read that was answered without a record and not withdrawn since.
        let answer = ending.answer.or_else(|| match ending.cause {
            Cause::CouldNotConnect(Stage::Mint) | Cause::ReconnectRefused => {
                self.mint_error.clone()
            }
            _ => self.last_answer.clone(),
        });
        match ending.cause.visible() {
            Visible::Card { actions, claim } => out.push(Action::Publish(Notice::Card(Card {
                cause: ending.cause,
                actions,
                claim,
                id: id.clone(),
            }))),
            Visible::Toast => out.push(Action::Publish(Notice::Toast(answer.clone()))),
            Visible::Note => out.push(Action::Publish(Notice::Note(ending.cause))),
            Visible::Nothing => {}
        }
        let abandoned = match id {
            Some(id) if ending.outcome == Outcome::GaveUp && ending.cause.followed() => {
                out.push(Action::Follow { id: id.clone() });
                // After a `401` or a `426` nothing the launch read is trusted: unknown.
                let last = match ending.cause {
                    Cause::SignIn | Cause::UpdateRequired => None,
                    _ => self.last_read,
                };
                let mut left = Abandoned::new(id, self.app.clone(), ending.cause, last);
                left.carry_release(self.released_at);
                Some(left)
            }
            _ => None,
        };
        // A `POST` went unanswered and no session has been found since: every end keeps the
        // Press, the player's own included (G2). Where a session is found the flag is cleared,
        // so a launch never leaves both a Press to reconcile and a session to follow.
        let unconfirmed = self.post_unanswered.then(|| self.press.clone()).flatten();
        self.state = State::E(Box::new(Ended {
            outcome: ending.outcome,
            cause: ending.cause,
            rule,
            released,
            server: ending.server,
            answer,
            silence: self.contact.last_cause,
            abandoned,
            unconfirmed,
            last_read: self.last_read,
        }));
    }

    /// P0.1 and P2.1: the session is known. Waiting: H. `running`: arm the media deadline, then R
    /// on a usable token, else M. Ended: E, with the server's reason and no release (D3).
    fn adopt(&mut self, rule: Rule, record: Record, clock: Clock, out: &mut Vec<Action>) {
        let now = clock.awake_ms;
        self.id = Some(record.id.clone());
        self.app = Some(record.app.clone());
        self.last_read = Some(record.state);
        // A transport this build cannot play: the WebRTC tail (D7), no release.
        self.want = match record.transport {
            Served::WebTransport => Transport::WebTransport,
            Served::WebRtc | Served::Unplayable => Transport::WebRtc,
        };
        if record.state.is_ended() {
            let mut ending = Ending::new(Outcome::ServerEnd, Cause::ServerEnd);
            ending.server = record.end;
            self.finish(rule, ending, out);
        } else if record.state == RecordState::Running {
            self.arm_media(now);
            self.ready_or_mint(clock);
        } else {
            self.hold(&record, now);
        }
    }

    /// A.10, M.13, R.12: a video takeover was refused. The sixth of a launch ends it; the others
    /// hold video for 60 s, and the media deadline waits with it. Returns whether the launch ended.
    fn refuse(&mut self, rule: Rule, now: Ms, out: &mut Vec<Action>) -> bool {
        self.refusals += 1;
        if self.refusals > REFUSAL_RETRIES {
            self.finish(rule, Ending::gave_up(Cause::TakeoverRefused), out);
            return true;
        }
        let until = now + VIDEO_HOLD_MS;
        let newly_held = until - self.hold_until.clamp(now, until);
        if let Some(media) = &mut self.media_deadline {
            media.at += newly_held;
        }
        self.hold_until = until;
        self.not_before = self.not_before.max(until);
        out.push(Action::HoldVideoRestarts {
            until_awake_ms: until,
        });
        false
    }

    /// A.4, A.6, A.7 and W's copies: reattach with dead peers, after the backoff.
    fn reattach_dead(&mut self, now: Ms) {
        self.peers = Peers::Dead;
        self.back_off(now);
        self.mint(now);
    }

    /// A.8, W.6: `4409`. The third of a launch ends it; the others need a fresh record, and the
    /// next attach waits its backoff.
    fn not_assigned(&mut self, rule: Rule, now: Ms, out: &mut Vec<Action>) {
        self.closes_4409 += 1;
        if self.closes_4409 >= NOT_ASSIGNED_CLOSES {
            let cause = Cause::CouldNotConnect(Stage::NotAssigned);
            self.finish(rule, Ending::gave_up(cause), out);
        } else {
            self.back_off(now);
            self.state = State::H {
                held: Held::FreshOwed,
            };
        }
    }

    /// A.15, and A.14 once its one fresh token is spent: the engine closed WebTransport, so the
    /// launch wants WebRTC for good. R on a usable signaling token, else M.
    fn fall_back(&mut self, reason: FallbackReason, clock: Clock, out: &mut Vec<Action>) {
        out.push(Action::ReportFallback { reason });
        self.want = Transport::WebRtc;
        self.left_webtransport = true;
        self.peers = Peers::Dead;
        self.ready_or_mint(clock);
    }

    /// X10 and X11. P0, P2: K. P1: E, nothing to release, or K after an unanswered `POST`. K: none. With an id: `End` always
    /// releases; `Cancel` releases a session this Press created and detaches from any other (G4).
    fn leave(&mut self, rule: Rule, explicit_end: bool, now: Ms, out: &mut Vec<Action>) {
        match &self.state {
            State::P0 => {
                self.state = State::K {
                    post_in_flight: true,
                    since: now,
                    cap: Deadline::at(now + CLOSING_RECONCILE_CAP_MS),
                    lists: 0,
                    next_list_at: now,
                }
            }
            State::P2 { next_list_at, .. } => {
                self.state = State::K {
                    post_in_flight: false,
                    since: now,
                    cap: Deadline::at(now + CLOSING_RECONCILE_CAP_MS),
                    lists: 0,
                    next_list_at: *next_list_at,
                }
            }
            // An earlier `POST` of this launch went unanswered: its session may be running, so
            // the player's leaving looks for it, as from P2.
            State::P1 { .. } if self.post_unanswered => {
                self.state = State::K {
                    post_in_flight: false,
                    since: now,
                    cap: Deadline::at(now + CLOSING_RECONCILE_CAP_MS),
                    lists: 0,
                    next_list_at: now + LIST_EVERY_MS,
                };
                out.push(Action::Discover);
            }
            State::P1 { .. } => {
                let ending = Ending::new(Outcome::UserCancel, Cause::UserCancel);
                self.finish(rule, ending, out);
            }
            State::K { .. } | State::E(_) => {}
            _ => {
                let ending = if explicit_end || self.origin == Origin::Launch {
                    let mut ending = Ending::new(Outcome::UserCancel, Cause::UserCancel);
                    ending.release = true;
                    ending
                } else {
                    let mut ending = Ending::new(Outcome::Detached, Cause::Detached);
                    ending.detach = true;
                    ending
                };
                self.finish(rule, ending, out);
            }
        }
    }

    /// X12. The silence run is cleared, every armed deadline is at least 5 s away, R goes back to
    /// H for a fresh record and keeps its peers, and M mints now unless a mint is in flight.
    fn resume(&mut self, now: Ms, out: &mut Vec<Action>) {
        self.contact.unanswered = 0;
        self.contact.first_sent_awake_ms = None;
        if let Some(admission) = &mut self.admission {
            admission.wake(now);
        }
        if let Some(media) = &mut self.media_deadline {
            media.wake(now);
        }
        let id = self.session();
        if let State::H {
            held: Held::Waiting(state),
        } = self.state
        {
            // `pending` under the admission deadline was woken with it, above.
            let own = state != RecordState::Pending || self.admission.is_none();
            if let (true, Some(mut ceiling)) = (own, self.ceiling(state)) {
                ceiling.wake(now);
                if let Some(seen) = &mut self.seen[seen_slot(state)] {
                    seen.pushed = ceiling.pushed;
                }
            }
        }
        match &mut self.state {
            State::H { held } => {
                if let Held::Nothing { ceiling } = held {
                    ceiling.wake(now);
                }
            }
            State::R { .. } => {
                self.state = State::H {
                    held: Held::FreshOwed,
                }
            }
            State::M {
                kind,
                wait,
                fallback,
                next_at,
                in_flight,
                ..
            } => {
                wait.wake(now);
                if let Some(fallback) = fallback {
                    fallback.wake(now);
                }
                // One mint at a time: a wake does not add a second to the one still out.
                if !*in_flight {
                    *next_at = now + REQUEST_LIMIT_MS;
                    *in_flight = true;
                    out.push(Action::Mint { id, kind: *kind });
                }
            }
            State::W { rung, no_offer, .. } => {
                rung.wake(now);
                if let Some(no_offer) = no_offer {
                    no_offer.wake(now);
                }
            }
            State::A { due, hold, .. } => {
                if hold.is_none() {
                    due.wake(now);
                }
            }
            State::C { deadline, .. } => deadline.wake(now),
            State::K { cap, .. } => cap.wake(now),
            State::P0 | State::P1 { .. } | State::P2 { .. } | State::E(_) => {}
        }
    }

    // ---- the rules ----

    fn apply(&mut self, rule: Rule, event: Event, clock: Clock, out: &mut Vec<Action>) {
        let now = clock.awake_ms;
        let queued = event.stamp().map_or(now, |s| s.queued_awake_ms.min(now));
        match rule {
            // Default: ignore; the driver logs the rule it gets back.
            Rule::Default(_) => {}
            // X1: ignore; the closed epoch is in `Actions::stale_epoch`.
            Rule::X1 => {}
            // X2: none. Audio never gates a launch (Q8).
            Rule::X2 => {}
            // X3: update required; no release (the same gate would refuse it).
            Rule::X3 => self.finish(rule, Ending::gave_up(Cause::UpdateRequired), out),
            // X4: sign in; no release.
            Rule::X4 => self.finish(rule, Ending::gave_up(Cause::SignIn), out),
            // X5: the server's `end_reason`, `failure_code`, message.
            Rule::X5 => {
                let mut ending = Ending::new(Outcome::ServerEnd, Cause::ServerEnd);
                if let Event::RecordEnded { record } = event {
                    ending.server = record.end;
                }
                self.finish(rule, ending, out);
            }
            // X6: "no longer exists on the server".
            Rule::X6 => self.finish(rule, Ending::new(Outcome::ServerEnd, Cause::Gone), out),
            // X7: no reconnect, no release.
            Rule::X7 => self.finish(rule, Ending::new(Outcome::TakenOver, Cause::TakenOver), out),
            // X8: access refused, final for this account, no Rejoin (CN-7).
            Rule::X8 => self.finish(rule, Ending::gave_up(Cause::AccessRefused), out),
            // X9: contact; kept as the last answer; `Retry-After` defers the next poll, 60 s at
            // most.
            Rule::X9 => {
                if let Event::Stateless {
                    answer,
                    retry_after_ms,
                    ..
                } = event
                {
                    self.last_answer = Some(answer);
                    if let Some(wait) = retry_after_ms {
                        self.poll_after = now + wait.min(RETRY_AFTER_CAP_MS);
                    }
                }
            }
            // X10, X11.
            Rule::X10 => self.leave(rule, false, now, out),
            Rule::X11 => self.leave(rule, true, now, out),
            // X12.
            Rule::X12 => self.resume(now, out),
            // X13: a signaling-token `409` means the session has ended, whichever mint it
            // answers, a late answer of a mint the launch has left included. H, R, W, A: C, as
            // M.4. C: the reason becomes this one. The transport-token route's `409` says nothing
            // the launch still needs once it has left M: ignored.
            Rule::X13 => {
                let Event::MintNotReconnectable {
                    error,
                    route: TokenKind::Signaling,
                    ..
                } = event
                else {
                    return;
                };
                self.mint_error = Some(error);
                match &mut self.state {
                    State::C { why, .. } => *why = Confirming::NotReconnectable,
                    _ => self.confirm(Confirming::NotReconnectable, now, out),
                }
            }

            // P0.1: origin `Launch`; the answer names the session.
            Rule::P0_1 => {
                if let Event::LaunchCreated {
                    record,
                    signaling,
                    transport,
                } = event
                {
                    self.origin = Origin::Launch;
                    self.post_unanswered = false;
                    for token in [signaling, transport].into_iter().flatten() {
                        self.keep_token(token);
                    }
                    self.adopt(rule, record, clock, out);
                }
            }
            // P0.2: wait the server's `Retry-After` or the retry backoff. P0.5: retry; it counted
            // toward the silence guard in `note_contact`.
            Rule::P0_2 | Rule::P0_5 => {
                let mut retry_after_ms = None;
                if let Event::LaunchRetryable {
                    refusal,
                    retry_after_ms: hint,
                } = event
                {
                    // Kept for the launch: a `POST` that then cannot be sent does not lose it.
                    self.last_refusal = Some(refusal);
                    retry_after_ms = hint;
                    // The `POST` in flight was the one repeat of a launch whose answer was
                    // lost. Refused, it buys no other, unless the server honours the key.
                    self.repeat_refused = self.post_unanswered && !self.key_is_honoured();
                }
                self.post_retries += 1;
                let wait = match retry_after_ms {
                    Some(hint) => {
                        // A server that asks for patience gets it, up to the cap.
                        let grace = self
                            .admission_grace_ms
                            .max(hint)
                            .min(ADMISSION_GRACE_CAP_MS);
                        if let Some(admission) = &mut self.admission {
                            admission.at += grace - self.admission_grace_ms;
                        }
                        self.admission_grace_ms = grace;
                        hint.clamp(BACKOFF_BASE_MS, RETRY_AFTER_CAP_MS)
                    }
                    None => backoff_ms(self.post_retries),
                };
                self.state = State::P1 { due: now + wait };
            }
            // P0.3: the server's words; `403` is final on this route (C3).
            Rule::P0_3 => {
                let mut ending = Ending::new(Outcome::Rejected, Cause::Rejected);
                if let Event::LaunchFinal { refusal } = event {
                    // Amendment 120: the key names another launch. It is burned, so the Press
                    // is not kept: a Play that carried it again would meet the same `409`.
                    if refusal.code.as_deref() == Some(KEY_REUSED) {
                        self.post_unanswered = false;
                    }
                    ending.answer = Some(refusal);
                }
                self.finish(rule, ending, out);
            }
            // P0.4: something to compare with (a good list, or this Press's key on a server
            // known to honour it): P2, discover; never resubmit blind (G2). Nothing: E,
            // unconfirmed. A key the server may not honour is nothing: discovery could not find
            // the session by it, and P2.2 would then send a second `POST`.
            Rule::P0_4 => {
                let keyed = self.key_is_honoured();
                if self.comparable() {
                    self.post_unanswered = true;
                    self.state = State::P2 {
                        since: now,
                        lists: 0,
                        next_list_at: now + LIST_EVERY_MS,
                        // One more `POST` a launch at most: a guess by list cannot rule out
                        // that each one made a session. A key the server honours makes a second safe.
                        repost: keyed || self.reposts < REPOSTS,
                    };
                    out.push(Action::Discover);
                } else {
                    // Its card offers no Check again: there is nothing to look for.
                    self.finish(rule, Ending::gave_up(Cause::NothingToCompare), out);
                }
            }
            // P0.6: none. The `POST` is one request and the driver limits it to 30 s.
            Rule::P0_6 => {}

            // P1.1, in order: a refused repeat, trust, silence guard, admission deadline, wait
            // over. No session
            // was made by the `POST`s P1 waits between, so its ends claim none: "not sent", or
            // the last refusal at the admission deadline. Unless an earlier `POST` of this
            // launch went unanswered: then the end is unconfirmed and keeps the Press (G2).
            Rule::P1_1 => {
                let State::P1 { due } = &self.state else {
                    return;
                };
                let (due, last_refusal) = (*due, self.last_refusal.clone());
                let guarded = self.guard(now).is_some();
                if self.repeat_refused {
                    // One repeat of a launch whose answer was lost, and it was refused: no
                    // other goes out. The first `POST` may have made a session.
                    self.finish(rule, Ending::gave_up(Cause::Unconfirmed), out);
                } else if guarded || self.admission.is_some_and(|d| d.passed(now)) {
                    let ending = match last_refusal {
                        _ if self.post_unanswered => Ending::gave_up(Cause::Unconfirmed),
                        Some(refusal) if !guarded => {
                            let mut ending = Ending::new(Outcome::Rejected, Cause::Rejected);
                            ending.answer = Some(refusal);
                            ending
                        }
                        _ => Ending::gave_up(Cause::NotSent),
                    };
                    self.finish(rule, ending, out);
                } else if now >= due {
                    self.state = State::P0;
                    out.push(Action::Post);
                }
            }

            // P2.1: exact match by key: origin `Launch`. Match by app and time (G2): `Adopted`.
            Rule::P2_1 => {
                if let Event::Found { record, exact } = event {
                    let keyed = self.press.as_ref().is_some_and(|p| p.key.is_some());
                    self.origin = if exact && keyed {
                        Origin::Launch
                    } else {
                        Origin::Adopted
                    };
                    self.post_unanswered = false;
                    self.adopt(rule, record, clock, out);
                }
            }
            // P2.2: after 10 s and 3 lists with no match, P0 and send the `POST` again; never
            // past the admission deadline, which P2.4 then ends on, never for Check again,
            // which only looks, and once a launch at most unless the server honours the key
            // (P0.4 says so when it enters P2).
            Rule::P2_2 => {
                let in_time = !self.admission.is_some_and(|d| d.passed(now));
                if let State::P2 {
                    since,
                    lists,
                    repost,
                    ..
                } = &mut self.state
                {
                    *lists += 1;
                    if in_time
                        && *repost
                        && *lists >= RECONCILE_LISTS
                        && now.saturating_sub(*since) >= RECONCILE_WINDOW_MS
                    {
                        self.reposts += 1;
                        self.state = State::P0;
                        out.push(Action::Post);
                    }
                }
            }
            // P2.3: an answer or a silence, counted as either in `note_contact`. Not a list.
            Rule::P2_3 => {}
            // P2.4, in order: trust, silence guard, admission deadline, the window of a look
            // that may not send the `POST` again (a Check again, or a launch whose one re-`POST`
            // is spent) and found nothing; else list every 2 s.
            Rule::P2_4 => {
                let looked = matches!(
                    &self.state,
                    State::P2 { since, lists, repost: false, .. }
                        if *lists >= RECONCILE_LISTS
                            && now.saturating_sub(*since) >= RECONCILE_WINDOW_MS
                );
                if let Some(cause) = self.guard(now) {
                    self.finish(rule, Ending::gave_up(cause), out);
                } else if looked || self.admission.is_some_and(|d| d.passed(now)) {
                    self.finish(rule, Ending::gave_up(Cause::Unconfirmed), out);
                } else if let State::P2 { next_list_at, .. } = &mut self.state {
                    if now >= *next_list_at {
                        *next_list_at = now + LIST_EVERY_MS;
                        out.push(Action::Discover);
                    }
                }
            }

            // H.1: the first record ends the no-record ceiling; a new state starts that state's
            // ceiling (D4). M.6, R.4: D1, no attach while the server is not `running`; the media
            // deadline is kept.
            Rule::H1 | Rule::M6 | Rule::R4 => {
                if let Event::RecordWaiting { record } = event {
                    self.follow_transport(&record);
                    self.hold(&record, now);
                }
            }
            // H.2: arm the media deadline if it is not armed (D5). Token for the wanted transport
            // unused and usable (D2): R. Else M.
            Rule::H2 => {
                if let Event::RecordRunning { record } = &event {
                    self.follow_transport(record);
                }
                self.arm_media(now);
                self.ready_or_mint(clock);
            }
            // H.3, R.6, W.16, A.18: the silence run, kept in `note_contact`.
            Rule::H3 | Rule::R6 | Rule::W16 | Rule::A18 => {}
            // H.4: copy only; no attach goes out and the record decides.
            Rule::H4 => out.push(Action::Publish(Notice::HostLost)),
            // H.5, M.8, R.7: a frame of the open epoch plays, as A.3 and W.10 play it, whether
            // or not a connection or a decode was reported first. Ignored when the epoch's peers
            // were reported dead, or it has none.
            Rule::H5 | Rule::M8 | Rule::R7 => {
                if matches!(self.peers, Peers::Built | Peers::Alive) {
                    self.play(rule, out);
                }
            }
            // H.8, H.9, M.17, M.18, R.15, R.16: a kept video peer connected, or decoded, after its
            // socket was lost (A.5 keeps the peer and its epoch). It is alive: its frame plays
            // here, and the next attach keeps it. A stale one was mapped to `Stale` before this.
            Rule::H8 | Rule::H9 | Rule::M17 | Rule::M18 | Rule::R15 | Rule::R16 => {
                self.peers = Peers::Alive
            }
            // H.6, M.9, R.8: kept peers are dead. W.13: noted; the offers already asked for
            // replace them.
            Rule::H6 | Rule::M9 | Rule::R8 | Rule::W13 => self.peers = Peers::Dead,
            // H.7, in order: trust, silence guard, no-record ceiling, state ceiling, media
            // deadline if armed; else poll.
            Rule::H7 => {
                let State::H { held } = &self.state else {
                    return;
                };
                let ceiling = match held {
                    Held::Nothing { ceiling } => Some((*ceiling, Cause::NoRecord)),
                    Held::Waiting(state) => self.ceiling(*state).map(|c| (c, Cause::ServerStalled)),
                    Held::FreshOwed => None,
                };
                if let Some(cause) = self.guard(now) {
                    self.finish(rule, Ending::gave_up(cause), out);
                } else if let Some((_, cause)) = ceiling.filter(|(c, _)| c.passed(now)) {
                    self.finish(rule, Ending::gave_up(cause), out);
                } else if self.media_passed(now) {
                    let cause = Cause::CouldNotConnect(Stage::MediaDeadline);
                    self.finish(rule, Ending::gave_up(cause), out);
                } else {
                    self.poll(now, out);
                }
            }

            // M.1: the token; R.
            Rule::M1 => {
                if let Event::MintToken { token, .. } = event {
                    self.keep_token(token);
                    self.mint_error = None;
                    self.state = State::R {
                        kind: self.want.token(),
                    };
                }
            }
            // M.2: keep the error; next try after 0.5 s doubling to 8 s, or `Retry-After`. A
            // mint is retried on a `5xx`, a `429` and an answer that could not be read, a `4xx`
            // without an `error.code` included. Any other `4xx` ends that mint at once: the signaling mint ends the launch, the
            // transport mint leaves WebTransport for WebRTC, as M.5 does. An answer from the
            // route M is not minting on belongs to a mint the launch has left: ignored, as M.4
            // ignores it.
            // M.3: a mint with no answer at all: retried as M.2, and the silence run. A read's
            // silence is the silence run only: the mint is still out.
            Rule::M2 | Rule::M3 => {
                let State::M { kind, .. } = self.state else {
                    return;
                };
                // Nor is the silence of a mint on the route M has left: ignored, as its error
                // answer is below.
                match event {
                    Event::Unanswered {
                        of: Asked::Read, ..
                    } => return,
                    Event::Unanswered {
                        of: Asked::Mint(route),
                        ..
                    } if route != kind => return,
                    _ => {}
                }
                let mut hint = None;
                if let Event::MintRetry {
                    error,
                    route,
                    retry_after_ms,
                    ..
                } = event
                {
                    if route != kind {
                        return;
                    }
                    let refused = mint_refused(&error);
                    self.mint_error = Some(error);
                    match (refused, route) {
                        (true, TokenKind::Signaling) => {
                            let cause = Cause::CouldNotConnect(Stage::Mint);
                            self.finish(rule, Ending::gave_up(cause), out);
                            return;
                        }
                        (true, TokenKind::Transport) => {
                            out.push(Action::ReportFallback {
                                reason: FallbackReason::ConnectFailed,
                            });
                            self.leave_webtransport_minting(clock);
                            return;
                        }
                        (false, _) => hint = retry_after_ms,
                    }
                }
                let not_before = self.not_before;
                if let State::M {
                    next_at,
                    tries,
                    in_flight,
                    ..
                } = &mut self.state
                {
                    *in_flight = false;
                    *tries += 1;
                    // A `Retry-After: 0` waits the floor, as P0.2 does.
                    let wait = hint.map_or(backoff_ms(*tries), |h| {
                        h.clamp(BACKOFF_BASE_MS, RETRY_AFTER_CAP_MS)
                    });
                    *next_at = (now + wait).max(not_before);
                }
            }
            // M.4: the session has ended; read the record (C says which end). A transport-route
            // `409` that arrives when M has turned to the signaling mint answers a mint the
            // launch has left: ignored, as X13 ignores it elsewhere.
            Rule::M4 => {
                let minting = matches!(
                    self.state,
                    State::M {
                        kind: TokenKind::Transport,
                        ..
                    }
                );
                if let Event::MintNotReconnectable { error, route, .. } = event {
                    if route == TokenKind::Transport && !minting {
                        return;
                    }
                    self.mint_error = Some(error);
                }
                self.confirm(Confirming::NotReconnectable, now, out);
            }
            // M.5: at `running` this means use WebRTC (CN-1): report the fallback, then R on a
            // usable signaling token, else mint one.
            Rule::M5 => {
                if self.want == Transport::WebTransport {
                    out.push(Action::ReportFallback {
                        reason: FallbackReason::TransportUnavailable,
                    });
                    self.leave_webtransport_minting(clock);
                }
            }
            // M.7, R.5, W.14, A.16: still `running`. W.15, A.17: logged; the contract has no way
            // back from `running`.
            Rule::M7 | Rule::R5 | Rule::W14 | Rule::A16 | Rule::W15 | Rule::A17 => {}
            // M.10, M.11, R.9, R.10: peers dead; host-lost copy.
            Rule::M10 | Rule::M11 | Rule::R9 | Rule::R10 => {
                self.peers = Peers::Dead;
                out.push(Action::Publish(Notice::HostLost));
            }
            // M.12, R.11, W.7, A.9: read the record.
            Rule::M12 | Rule::R11 | Rule::W7 | Rule::A9 => {
                self.confirm(Confirming::Closed, now, out)
            }
            // M.13, R.12: as A.10; no attach before the hold is due.
            Rule::M13 | Rule::R12 => {
                self.refuse(rule, now, out);
            }
            // M.14, R.13, A.11: this device's answer was not usable; not retried.
            Rule::M14 | Rule::R13 | Rule::A11 => {
                self.finish(rule, Ending::gave_up(Cause::TakeoverAbandoned), out)
            }
            // M.15, R.3, W.9, A.12: unplayable here.
            Rule::M15 | Rule::R3 | Rule::W9 | Rule::A12 => {
                self.finish(rule, Ending::gave_up(Cause::Unplayable), out)
            }
            // M.16, in order: trust, silence guard, attach count is 5, mint wait of 150 s, media
            // deadline; a transport mint 10 s old; due (mint); else poll on the other beat.
            Rule::M16 => {
                let State::M { wait, fallback, .. } = &self.state else {
                    return;
                };
                let (wait, fallback) = (*wait, *fallback);
                if let Some(cause) = self.guard(now) {
                    self.finish(rule, Ending::gave_up(cause), out);
                } else if self.attaches >= ATTACHES {
                    let cause = Cause::CouldNotConnect(Stage::Ladder);
                    self.finish(rule, Ending::gave_up(cause), out);
                } else if wait.passed(now) {
                    // E with the last mint error: `finish` keeps the last answer.
                    let cause = Cause::CouldNotConnect(Stage::Mint);
                    self.finish(rule, Ending::gave_up(cause), out);
                } else if self.media_passed(now) {
                    let cause = Cause::CouldNotConnect(Stage::MediaDeadline);
                    self.finish(rule, Ending::gave_up(cause), out);
                } else {
                    if fallback.is_some_and(|f| f.passed(now)) {
                        // Want WebRTC, report `connect_timeout`; R on a usable signaling token,
                        // else mint one.
                        out.push(Action::ReportFallback {
                            reason: FallbackReason::DeadlinePassed,
                        });
                        self.leave_webtransport_minting(clock);
                    }
                    let id = self.session();
                    let mut minted = false;
                    if let State::M {
                        kind,
                        next_at,
                        in_flight,
                        ..
                    } = &mut self.state
                    {
                        if now >= *next_at {
                            *next_at = now + REQUEST_LIMIT_MS;
                            *in_flight = true;
                            out.push(Action::Mint { id, kind: *kind });
                            minted = true;
                        }
                    }
                    if !minted && self.kind() == StateKind::M {
                        self.poll(now, out);
                    }
                }
            }

            // R.1: attach count + 1. A kept video peer that is connected and alive: A, same
            // epoch, video not asked (D8); audio is asked if its peer was not kept. WebTransport:
            // a new epoch, A. Otherwise a new epoch, rung Signaling, ask for offers for each
            // `pc` with no live peer, W.
            Rule::R1 => {
                let (State::R { kind }, Event::Attached { kept }) = (&self.state, event) else {
                    return;
                };
                let kind = *kind;
                self.attaches += 1;
                self.spend_token(kind);
                let rung = Deadline::at(now + RUNG_SIGNALING_MS);
                if kind == TokenKind::Transport {
                    self.epoch += 1;
                    self.peers = Peers::Built;
                    self.state = State::A {
                        transport: Transport::WebTransport,
                        rung: Rung::Signaling,
                        due: rung,
                        connected_at: None,
                        decoded_at: None,
                        hold: None,
                    };
                } else if kept.video && self.peers == Peers::Alive {
                    // A `pc` whose kept peer carries media is never asked; the other one is.
                    if !kept.audio {
                        out.push(Action::AskForOffer { pc: Pc::Audio });
                    }
                    // A connected video peer is on Decode (Q8).
                    self.state = State::A {
                        transport: Transport::WebRtc,
                        rung: Rung::Decode,
                        due: Deadline::at(now + RUNG_DECODE_MS),
                        connected_at: Some(now),
                        decoded_at: None,
                        hold: None,
                    };
                } else {
                    self.epoch += 1;
                    self.peers = Peers::Built;
                    out.push(Action::AskForOffer { pc: Pc::Video });
                    if !kept.audio {
                        out.push(Action::AskForOffer { pc: Pc::Audio });
                    }
                    self.state = State::W {
                        attached_at: now,
                        rung,
                        opened_at: None,
                        no_offer: None,
                        connected_at: None,
                        decoded_at: None,
                    };
                }
            }
            // R.2: attach count + 1; backoff before the next attach (D5).
            Rule::R2 => {
                if let State::R { kind } = &self.state {
                    let kind = *kind;
                    self.attaches += 1;
                    self.spend_token(kind);
                    self.back_off(now);
                    self.mint(now);
                }
            }
            // R.14, in order: media deadline, attach count is 5, the last record read is not
            // `running` (D1: H, a fresh record is owed before any attach), token no longer
            // usable (M), backoff or hold not due (wait, and keep reading the record); else
            // attach.
            Rule::R14 => {
                let State::R { kind } = &self.state else {
                    return;
                };
                let kind = *kind;
                if self.media_passed(now) {
                    let cause = Cause::CouldNotConnect(Stage::MediaDeadline);
                    self.finish(rule, Ending::gave_up(cause), out);
                } else if self.attaches >= ATTACHES {
                    let cause = Cause::CouldNotConnect(Stage::Ladder);
                    self.finish(rule, Ending::gave_up(cause), out);
                } else if self.last_read.is_some_and(RecordState::is_waiting) {
                    // R was entered from W or A, where a waiting record is only logged (W.15,
                    // A.17): no attach goes out on it.
                    self.state = State::H {
                        held: Held::FreshOwed,
                    };
                } else if !self.usable(kind, clock.wall_ms) {
                    self.mint(now);
                } else if now < self.not_before {
                    self.poll(now, out);
                } else if let Some(held) = self.token(kind) {
                    let age = clock.wall_ms.saturating_sub(held.token.received_wall_ms);
                    let transport = kind.transport();
                    out.push(Action::Attach {
                        transport,
                        token: held.token.clone(),
                        // D6: 15 s, or what is left of its token's 55 s if that is less
                        // (5 s at least, or the token would not have been usable).
                        connect_within_ms: (transport == Transport::WebTransport)
                            .then(|| WEBTRANSPORT_CONNECT_MS.min(TOKEN_USABLE_MS - age)),
                    });
                }
            }

            // W.1: the first host offer of this epoch. The milestones W kept choose the rung.
            // The launch keeps that it has seen an offer: an attach retried before this one is
            // not a rebuild.
            Rule::W1 => {
                self.offer_seen = true;
                if let State::W {
                    rung,
                    connected_at,
                    decoded_at,
                    ..
                } = &self.state
                {
                    let (rung, due) = match (decoded_at, connected_at) {
                        (Some(at), _) => {
                            (Rung::Presentation, Deadline::at(at + RUNG_PRESENTATION_MS))
                        }
                        (None, Some(at)) => (Rung::Decode, Deadline::at(at + RUNG_DECODE_MS)),
                        (None, None) => (Rung::Signaling, *rung),
                    };
                    self.state = State::A {
                        transport: Transport::WebRtc,
                        rung,
                        due,
                        connected_at: *connected_at,
                        decoded_at: *decoded_at,
                        hold: None,
                    };
                }
            }
            // W.2: start the 10 s no-offer timer.
            Rule::W2 => {
                if let State::W {
                    opened_at,
                    no_offer,
                    ..
                } = &mut self.state
                {
                    if opened_at.is_none() {
                        *opened_at = Some(queued);
                        *no_offer = Some(Deadline::at(queued + NO_OFFER_MS));
                    }
                }
            }
            // W.3: a failed dial included; backoff before the next attach. A.5: reattach; peers
            // kept and the epoch stays open (Q7); backoff.
            Rule::W3 | Rule::A5 => {
                self.back_off(now);
                self.mint(now);
            }
            // A.4: reattach; peers dead; backoff before the next attach.
            Rule::A4 => self.reattach_dead(now),
            // A.6, A.7, W.4, W.5: as A.4 with host-lost copy.
            Rule::W4 | Rule::W5 | Rule::A6 | Rule::A7 => {
                self.reattach_dead(now);
                out.push(Action::Publish(Notice::HostLost));
            }
            // W.6, A.8.
            Rule::W6 | Rule::A8 => self.not_assigned(rule, now, out),
            // W.8, A.13: wait up to 2 s for the record's end.
            Rule::W8 | Rule::A13 => self.confirm(Confirming::HostBye, now, out),
            // W.10: a frame from a peer the engine still has. A.3: leaves the machine.
            Rule::W10 | Rule::A3 => self.play(rule, out),
            // W.11, W.12: first time only: the milestone is kept for A.
            Rule::W11 | Rule::W12 => {
                self.peers = Peers::Alive;
                if let State::W {
                    connected_at,
                    decoded_at,
                    ..
                } = &mut self.state
                {
                    let milestone = if rule == Rule::W11 {
                        connected_at
                    } else {
                        decoded_at
                    };
                    milestone.get_or_insert(queued);
                }
            }
            // W.17, in order: media deadline, Signaling rung; 10 s since `SocketOpen` with no
            // offer (M, reattach with backoff); else poll.
            Rule::W17 => {
                let State::W { rung, no_offer, .. } = &self.state else {
                    return;
                };
                let (rung, no_offer) = (*rung, *no_offer);
                if self.media_passed(now) {
                    let cause = Cause::CouldNotConnect(Stage::MediaDeadline);
                    self.finish(rule, Ending::gave_up(cause), out);
                } else if rung.passed(now) {
                    let cause = Cause::CouldNotConnect(Stage::Signaling);
                    self.finish(rule, Ending::gave_up(cause), out);
                } else if no_offer.is_some_and(|d| d.passed(now)) {
                    self.back_off(now);
                    self.mint(now);
                } else {
                    self.poll(now, out);
                }
            }

            // A.1: first time only: rung Decode, clock from its queue time. A.2: first time only:
            // rung Presentation. A decode sample implies the connection (Q8).
            Rule::A1 | Rule::A2 => {
                self.peers = Peers::Alive;
                if let State::A {
                    rung,
                    due,
                    connected_at,
                    decoded_at,
                    hold,
                    ..
                } = &mut self.state
                {
                    let next = if rule == Rule::A1 {
                        (connected_at.is_none() && decoded_at.is_none()).then_some(Rung::Decode)
                    } else {
                        decoded_at.is_none().then_some(Rung::Presentation)
                    };
                    if let Some(next) = next {
                        connected_at.get_or_insert(queued);
                        if next == Rung::Presentation {
                            *decoded_at = Some(queued);
                        }
                        *rung = next;
                        match hold {
                            // The clock is stopped: the new rung's whole budget is what is left.
                            Some(hold) => hold.remaining = next.budget(),
                            None => *due = Deadline::at(queued + next.budget()),
                        }
                    }
                }
            }
            // A.10: video hold 60 s, rung clock paused. The sixth refusal of a launch is E; the
            // session keeps running.
            Rule::A10 => {
                if !self.refuse(rule, now, out) {
                    let until = self.hold_until;
                    if let State::A { due, hold, .. } = &mut self.state {
                        let remaining = match hold {
                            Some(hold) => hold.remaining,
                            None => due.due().saturating_sub(now),
                        };
                        *hold = Some(Hold { until, remaining });
                    }
                }
            }
            // A.14: `auth_failed` or a lost stream: mint a transport token once per launch.
            // Already used: as A.15. Both apply to a WebTransport attach only.
            Rule::A14 | Rule::A15 => {
                let on_webtransport = matches!(
                    self.state,
                    State::A {
                        transport: Transport::WebTransport,
                        ..
                    }
                );
                match event {
                    // A late report about a connection this attach is not on: ignored.
                    _ if !on_webtransport => {}
                    Event::WtRetryable { .. } if !self.wt_fresh_token_used => {
                        self.wt_fresh_token_used = true;
                        self.peers = Peers::Dead;
                        self.mint(now);
                    }
                    Event::WtRetryable { cause, .. } => {
                        let reason = match cause {
                            WtRetry::AuthFailed => FallbackReason::AuthFailed,
                            WtRetry::StreamLost => FallbackReason::StreamLost,
                        };
                        self.fall_back(reason, clock, out);
                    }
                    Event::WtFallback { reason, .. } => self.fall_back(reason, clock, out),
                    _ => {}
                }
            }
            // A.19, in order: hold due (ask the video offer once, clock resumes), rung budget,
            // media deadline; else poll.
            Rule::A19 => {
                let State::A {
                    rung, due, hold, ..
                } = &mut self.state
                else {
                    return;
                };
                if let Some(held) = *hold {
                    if now >= held.until {
                        due.at = now + held.remaining;
                        *hold = None;
                        out.push(Action::RequestVideoOffer);
                    }
                }
                let (rung, spent) = (*rung, hold.is_none() && due.passed(now));
                if spent {
                    let cause = Cause::CouldNotConnect(rung.stage());
                    self.finish(rule, Ending::gave_up(cause), out);
                } else if self.media_passed(now) {
                    let cause = Cause::CouldNotConnect(Stage::MediaDeadline);
                    self.finish(rule, Ending::gave_up(cause), out);
                } else {
                    self.poll(now, out);
                }
            }

            // C.1, C.2: a live read; kept as the last read, and C keeps reading. A lagging record
            // must not be taken for "live" on its first read. Check again is one read: `running`
            // ends with Rejoin offered, a waiting state with the stalled card again.
            Rule::C1 | Rule::C2 => {
                if let State::C {
                    why, reads, live, ..
                } = &mut self.state
                {
                    *reads += 1;
                    *live = Some(true);
                    if *why == Confirming::CheckAgain {
                        let cause = if rule == Rule::C1 {
                            Cause::StillRunning
                        } else {
                            Cause::ServerStalled
                        };
                        self.finish(rule, Ending::gave_up(cause), out);
                    }
                }
            }
            // C.3, C.4: a failed read.
            Rule::C3 | Rule::C4 => {
                // The late silence of a mint is not a read of the record.
                if let Event::Unanswered {
                    of: Asked::Mint(_), ..
                } = event
                {
                    return;
                }
                if let Event::Stateless { answer, .. } = event {
                    self.last_answer = Some(answer);
                }
                if let State::C { reads, .. } = &mut self.state {
                    *reads += 1;
                }
            }
            // C.5: 2 s or 4 reads spent: E. After a signaling-token `409` the session has ended,
            // whatever a lagging read said. After Check again with no record read: unknown, as
            // before it. Otherwise as the last read said: live, or unknown.
            Rule::C5 => {
                let State::C {
                    why,
                    deadline,
                    reads,
                    live,
                } = &self.state
                else {
                    return;
                };
                if deadline.passed(now) || *reads >= CONFIRM_READS {
                    let cause = match (why, live) {
                        (Confirming::NotReconnectable, _) => Cause::ReconnectRefused,
                        (Confirming::CheckAgain, _) if self.last_answer.is_some() => {
                            Cause::NoRecord
                        }
                        (Confirming::CheckAgain, _) => Cause::LostContact,
                        (_, Some(true)) => Cause::HostClosed(Read::Live),
                        _ => Cause::HostClosed(Read::Unknown),
                    };
                    self.finish(rule, Ending::gave_up(cause), out);
                } else {
                    self.poll(now, out);
                }
            }

            // K.1: one release: the `POST`'s own answer names the session. None for a session
            // the answer says has ended (the `200` to a repeat can name a failed one).
            Rule::K1 => {
                let mut ending = Ending::new(Outcome::UserCancel, Cause::UserCancel);
                if let Event::LaunchCreated { record, .. } = event {
                    self.post_unanswered = false;
                    ending.release = !record.state.is_ended();
                    ending.session = Some(record.id);
                }
                self.finish(rule, ending, out);
            }
            // K.2, K.3, K.4: no session, no release. Unless an earlier `POST` of this launch
            // went unanswered: its session may be running, so K looks for it, as after K.5.
            Rule::K2 | Rule::K3 | Rule::K4 => {
                if let Event::LaunchFinal { refusal } = &event {
                    if refusal.code.as_deref() == Some(KEY_REUSED) {
                        self.post_unanswered = false;
                    }
                }
                if self.post_unanswered {
                    self.reconcile_closing(now, out);
                } else {
                    let ending = Ending::new(Outcome::UserCancel, Cause::UserCancel);
                    self.finish(rule, ending, out);
                }
            }
            // K.5: start reconciling: discover. Once: a second unknown answer re-arms nothing.
            // With something to find the session by, the Press is kept from here (G2).
            Rule::K5 => {
                if self.comparable() {
                    self.post_unanswered = true;
                }
                self.reconcile_closing(now, out);
            }
            // K.6: exact match by key: one release. Match by app and time: no release; E,
            // unconfirmed, and the card offers End session for that id (G2).
            Rule::K6 => {
                if let Event::Found { record, exact } = event {
                    let keyed = self.press.as_ref().is_some_and(|p| p.key.is_some());
                    // A session is in hand, the launch's own or a guess: it is what is followed
                    // or released, and the Press is not kept beside it.
                    self.post_unanswered = false;
                    let mut ending = if exact && keyed {
                        let mut ending = Ending::new(Outcome::UserCancel, Cause::UserCancel);
                        ending.release = !record.state.is_ended();
                        ending
                    } else {
                        Ending::gave_up(Cause::UnconfirmedGuess)
                    };
                    self.last_read = Some(record.state);
                    ending.session = Some(record.id);
                    self.finish(rule, ending, out);
                }
            }
            // K.7: counted.
            Rule::K7 => {
                if let State::K { lists, .. } = &mut self.state {
                    *lists += 1;
                }
            }
            // K.8: not counted as a list.
            Rule::K8 => {}
            // K.9: cannot confirm or release; sign-in problem shown.
            Rule::K9 => {
                let ending = Ending::new(Outcome::UserCancel, Cause::SignIn);
                self.finish(rule, ending, out);
            }
            // K.10: cannot confirm or release; update required shown.
            Rule::K10 => {
                let ending = Ending::new(Outcome::UserCancel, Cause::UpdateRequired);
                self.finish(rule, ending, out);
            }
            // K.11: while the `POST` is in flight: none, its 30 s limit ends that. Reconciling:
            // 10 s and 3 lists with no match, or 30 s whatever the lists said: E, no release, a
            // note that it could not be confirmed; else list every 2 s.
            Rule::K11 => {
                let State::K {
                    post_in_flight,
                    since,
                    cap,
                    lists,
                    next_list_at,
                } = &mut self.state
                else {
                    return;
                };
                if *post_in_flight {
                    return;
                }
                let window = now.saturating_sub(*since) >= RECONCILE_WINDOW_MS;
                if (window && *lists >= RECONCILE_LISTS) || cap.passed(now) {
                    let ending = Ending::new(Outcome::UserCancel, Cause::CancelUnconfirmed);
                    self.finish(rule, ending, out);
                } else if now >= *next_list_at {
                    *next_list_at = now + LIST_EVERY_MS;
                    out.push(Action::Discover);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
