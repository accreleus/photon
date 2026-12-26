//! The server's typed session lifecycle (quasar-protocol amendment 108, `control-api.md`
//! §Session lifecycle fields), read from the session record on the existing poll.
//!
//! The server owns these facts: the launch phase, permission to reveal the stream, whether the
//! launch waits on the user, why a session ended, the outcome of the last swap and the clocks it
//! runs. Core reads them here and decides from them; a shell only draws what core decided.
//! Signaling, decode and presentation timers stay client-owned.
//!
//! A server older than the amendment sends none of these fields. A record without `revision`
//! carries no [`SessionLifecycle`], and core falls back to [`super::legacy_lifecycle`], the one
//! place the older rules (reading `state_detail`, the client's own reveal and swap clocks) live.

use uuid::Uuid;

use crate::api::generated as api;

/// The control plane's start watchdog when a record does not say (`budgets.start_timeout_s`).
const DEFAULT_START_TIMEOUT_S: u64 = 90;
/// How long an accepted swap may stay unresolved when a record does not say
/// (`budgets.swap_ready_timeout_s`).
const DEFAULT_SWAP_READY_TIMEOUT_S: u64 = 120;

/// Where the launch of the current generation is (`launch_phase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchPhase {
    /// `pending`: waiting for a host.
    Queued,
    /// `assigned`: a host has it.
    Assigned,
    /// `starting`: the host is preparing the session.
    Preparing,
    /// `running`, and the app may not be shown yet.
    Booting,
    /// `running`, and the server lets the client show the stream. The last phase.
    Ready,
    /// A phase this build does not know.
    Other,
}

/// Why the current generation was revealed (`reveal_reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RevealReason {
    AppDrawn,
    NeedsUser,
    RevealCap,
    SwapBudget,
    NoLaunchHelper,
    Deadline,
    Legacy,
    Other,
}

/// What the launch waits on the user for, inside the stream (`needs_user.reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NeedsUser {
    SignIn,
    SteamGuard,
    CloudConflict,
    Eula,
    Install,
    Other,
}

/// Why the server ended a session (`end_reason`). First writer wins on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionEndReason {
    UserStopped,
    AdminStopped,
    EntitlementRevoked,
    HostDraining,
    HostLost,
    StartTimedOut,
    SessionLost,
    LaunchFailed,
    SignalingFailed,
    StreamUnsustainable,
    GameExited,
    AppExited,
    IdleTimeout,
    ClientDisconnected,
    AgentRestarted,
    Other,
}

/// How the latest swap ended, or that it has not (`last_swap.outcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SwapOutcome {
    InProgress,
    Completed,
    RolledBack,
    Rejected,
    Other,
}

/// The latest swap the server accepted for the session (`last_swap`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct LastSwap {
    pub swap_id: Uuid,
    pub target_app_id: Uuid,
    pub outcome: SwapOutcome,
    pub generation: u64,
}

/// Whether each reconnect route's eligibility holds at read time (`reconnectable`). Advice: the
/// routes stay the authority.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Reconnectable {
    pub signaling: bool,
    pub transport: bool,
}

/// The clocks the server runs (`budgets`), in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Budgets {
    /// The start watchdog, `starting` to `running`; past it the session fails `start_timed_out`.
    pub start_timeout_s: u64,
    /// How long an accepted swap may stay unresolved before the server ends the session.
    pub swap_ready_timeout_s: u64,
    /// The agent's boot budget for the current generation, when known.
    pub app_boot_timeout_s: Option<u64>,
    /// The agent's reveal cap for the current generation, when known.
    pub reveal_cap_s: Option<u64>,
}

impl Default for Budgets {
    fn default() -> Self {
        Budgets {
            start_timeout_s: DEFAULT_START_TIMEOUT_S,
            swap_ready_timeout_s: DEFAULT_SWAP_READY_TIMEOUT_S,
            app_boot_timeout_s: None,
            reveal_cap_s: None,
        }
    }
}

/// The typed lifecycle of one session record. Present only when the server implements
/// amendment 108 (the record carries `revision`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SessionLifecycle {
    /// Orders this session's envelopes: a record is applied only if its revision is `>=` the
    /// one held ([`accepts`]).
    pub revision: u64,
    /// 1 at launch, +1 for each committed swap.
    pub generation: u64,
    pub last_swap: Option<LastSwap>,
    /// `None` once the session is stopping or ended.
    pub launch_phase: Option<LaunchPhase>,
    /// The client may show the stream. Latched per generation by the server.
    pub ready_to_reveal: bool,
    pub reveal_reason: Option<RevealReason>,
    pub needs_user: Option<NeedsUser>,
    pub end_reason: Option<SessionEndReason>,
    /// The `failure_code` the terminal transition wrote, when there is one.
    pub failure_code: Option<String>,
    pub reconnectable: Reconnectable,
    pub budgets: Budgets,
}

/// Whether a record with `incoming` revision may replace one with `held`: `revision >=` the held
/// one (equal revisions carry equal envelopes, for one caller: amendment 121). A record from an
/// older server has no revision and is never held back by this rule.
pub fn accepts(held: Option<u64>, incoming: u64) -> bool {
    held.is_none_or(|held| incoming >= held)
}

impl SessionLifecycle {
    /// The typed lifecycle of `session`, or `None` for a record from a server older than
    /// amendment 108 (no `revision`).
    pub fn from_wire(session: &api::Session) -> Option<SessionLifecycle> {
        let revision = session.revision?.get();
        let budgets = session
            .budgets
            .as_ref()
            .map(|budgets| Budgets {
                // A budget the server sent malformed is no bound (#240): the same default as a
                // record without budgets.
                start_timeout_s: budgets
                    .start_timeout_s
                    .map_or(DEFAULT_START_TIMEOUT_S, |s| s.get()),
                swap_ready_timeout_s: budgets
                    .swap_ready_timeout_s
                    .map_or(DEFAULT_SWAP_READY_TIMEOUT_S, |s| s.get()),
                app_boot_timeout_s: budgets.app_boot_timeout_s.map(|s| s.get()),
                reveal_cap_s: budgets.reveal_cap_s.map(|s| s.get()),
            })
            .unwrap_or_default();
        let launch_phase = session.launch_phase.as_ref().map(LaunchPhase::from);
        Some(SessionLifecycle {
            revision,
            generation: session.generation.map_or(1, |g| g.get()),
            last_swap: session.last_swap.as_ref().map(|swap| LastSwap {
                swap_id: swap.swap_id,
                target_app_id: swap.target_app_id,
                outcome: SwapOutcome::from(&swap.outcome),
                generation: swap.generation.get(),
            }),
            // The erratum: `ready_to_reveal` and `needs_user` are false and null whenever the
            // phase is null. Held here too, so a server that slips cannot reveal an ended session.
            ready_to_reveal: launch_phase.is_some() && session.ready_to_reveal.unwrap_or(false),
            needs_user: launch_phase
                .and(session.needs_user.as_ref())
                .map(|needs| NeedsUser::from(&needs.reason)),
            launch_phase,
            reveal_reason: session.reveal_reason.as_ref().map(RevealReason::from),
            end_reason: session.end_reason.as_ref().map(SessionEndReason::from),
            failure_code: session
                .failure_code
                .clone()
                .filter(|code| !code.trim().is_empty()),
            reconnectable: session
                .reconnectable
                .as_ref()
                .map(|r| Reconnectable {
                    signaling: r.signaling,
                    transport: r.transport,
                })
                .unwrap_or_default(),
            budgets,
        })
    }

    /// The app of the current generation runs and may not be shown yet.
    pub fn app_booting(&self) -> bool {
        self.launch_phase == Some(LaunchPhase::Booting)
    }

    /// The host is preparing the session (`starting`).
    pub fn preparing(&self) -> bool {
        self.launch_phase == Some(LaunchPhase::Preparing)
    }

    /// The latest swap, when it is not the one `fence` names: a swap asked for after a record
    /// whose latest swap was `fence` (or none) is the first one with another id.
    pub fn swap_since(&self, fence: Option<Uuid>) -> Option<LastSwap> {
        self.last_swap.filter(|swap| Some(swap.swap_id) != fence)
    }
}

/// Where a swap the player asked for stands, on one record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SwapSignal {
    /// The record shows nothing of it yet.
    NotYet,
    /// The server is switching the app.
    InProgress,
    /// The swap committed: the session's app is the target.
    Completed,
    /// The swap is over without happening; the session plays on as it was.
    Refused(SwapRefusal),
}

/// How a swap ended without happening.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case", tag = "refusal")]
pub enum SwapRefusal {
    /// The swap failed and the previous app was restored. `reason` is the older server's prose
    /// after `rolled back:`; a server with typed lifecycle fields gives none.
    RolledBack { reason: Option<String> },
    /// The swap never started.
    Rejected,
    /// The swap ended any other way.
    Other,
}

impl SwapRefusal {
    fn from_outcome(outcome: SwapOutcome) -> Option<SwapRefusal> {
        match outcome {
            SwapOutcome::RolledBack => Some(SwapRefusal::RolledBack { reason: None }),
            SwapOutcome::Rejected => Some(SwapRefusal::Rejected),
            SwapOutcome::Other => Some(SwapRefusal::Other),
            SwapOutcome::InProgress | SwapOutcome::Completed => None,
        }
    }
}

impl SessionLifecycle {
    /// Where the swap to `target` stands. `fence` is the latest swap's id when the swap was asked
    /// for (`None` before any), so an earlier swap's outcome is never read as this one's.
    pub(crate) fn swap_signal(&self, fence: Option<Uuid>, target: Uuid) -> SwapSignal {
        let Some(swap) = self.swap_since(fence) else {
            return SwapSignal::NotYet;
        };
        // A swap to another app is not this one (a record that lags the request, or another
        // device's swap): wait for this one's own record. The switcher's timeout and the server's
        // swap budget bound the wait.
        if swap.target_app_id != target {
            return SwapSignal::NotYet;
        }
        match swap.outcome {
            SwapOutcome::InProgress => SwapSignal::InProgress,
            SwapOutcome::Completed => SwapSignal::Completed,
            outcome => SwapSignal::Refused(
                SwapRefusal::from_outcome(outcome).unwrap_or(SwapRefusal::Other),
            ),
        }
    }

    /// How the latest swap ended, when it ended without happening.
    pub fn swap_refusal(&self) -> Option<SwapRefusal> {
        self.last_swap
            .and_then(|swap| SwapRefusal::from_outcome(swap.outcome))
    }
}

impl From<&api::SessionLaunchPhase> for LaunchPhase {
    fn from(phase: &api::SessionLaunchPhase) -> Self {
        use api::SessionLaunchPhase as W;
        match phase {
            W::Queued => LaunchPhase::Queued,
            W::Assigned => LaunchPhase::Assigned,
            W::Preparing => LaunchPhase::Preparing,
            W::Booting => LaunchPhase::Booting,
            W::Ready => LaunchPhase::Ready,
            W::Other | W::Unknown(_) => LaunchPhase::Other,
        }
    }
}

impl From<&api::SessionRevealReason> for RevealReason {
    fn from(reason: &api::SessionRevealReason) -> Self {
        use api::SessionRevealReason as W;
        match reason {
            W::AppDrawn => RevealReason::AppDrawn,
            W::NeedsUser => RevealReason::NeedsUser,
            W::RevealCap => RevealReason::RevealCap,
            W::SwapBudget => RevealReason::SwapBudget,
            W::NoLaunchHelper => RevealReason::NoLaunchHelper,
            W::Deadline => RevealReason::Deadline,
            W::Legacy => RevealReason::Legacy,
            W::Other | W::Unknown(_) => RevealReason::Other,
        }
    }
}

impl From<&api::SessionNeedsUserReason> for NeedsUser {
    fn from(reason: &api::SessionNeedsUserReason) -> Self {
        use api::SessionNeedsUserReason as W;
        match reason {
            W::SignIn => NeedsUser::SignIn,
            W::SteamGuard => NeedsUser::SteamGuard,
            W::CloudConflict => NeedsUser::CloudConflict,
            W::Eula => NeedsUser::Eula,
            W::Install => NeedsUser::Install,
            W::Other | W::Unknown(_) => NeedsUser::Other,
        }
    }
}

impl From<&api::SessionEndReason> for SessionEndReason {
    fn from(reason: &api::SessionEndReason) -> Self {
        use api::SessionEndReason as W;
        match reason {
            W::UserStopped => SessionEndReason::UserStopped,
            W::AdminStopped => SessionEndReason::AdminStopped,
            W::EntitlementRevoked => SessionEndReason::EntitlementRevoked,
            W::HostDraining => SessionEndReason::HostDraining,
            W::HostLost => SessionEndReason::HostLost,
            W::StartTimedOut => SessionEndReason::StartTimedOut,
            W::SessionLost => SessionEndReason::SessionLost,
            W::LaunchFailed => SessionEndReason::LaunchFailed,
            W::SignalingFailed => SessionEndReason::SignalingFailed,
            W::StreamUnsustainable => SessionEndReason::StreamUnsustainable,
            W::GameExited => SessionEndReason::GameExited,
            W::AppExited => SessionEndReason::AppExited,
            W::IdleTimeout => SessionEndReason::IdleTimeout,
            W::ClientDisconnected => SessionEndReason::ClientDisconnected,
            W::AgentRestarted => SessionEndReason::AgentRestarted,
            W::Other | W::Unknown(_) => SessionEndReason::Other,
        }
    }
}

impl From<&api::SessionLastSwapOutcome> for SwapOutcome {
    fn from(outcome: &api::SessionLastSwapOutcome) -> Self {
        use api::SessionLastSwapOutcome as W;
        match outcome {
            W::InProgress => SwapOutcome::InProgress,
            W::Completed => SwapOutcome::Completed,
            W::RolledBack => SwapOutcome::RolledBack,
            W::Rejected => SwapOutcome::Rejected,
            W::Other | W::Unknown(_) => SwapOutcome::Other,
        }
    }
}

/// A typed lifecycle at `phase` with the documented default budgets, for the view tests.
#[cfg(test)]
pub(crate) fn at_phase(phase: Option<LaunchPhase>) -> SessionLifecycle {
    let ready = phase == Some(LaunchPhase::Ready);
    SessionLifecycle {
        revision: 1,
        generation: 1,
        last_swap: None,
        launch_phase: phase,
        ready_to_reveal: ready,
        reveal_reason: ready.then_some(RevealReason::AppDrawn),
        needs_user: None,
        end_reason: None,
        failure_code: None,
        reconnectable: Reconnectable::default(),
        budgets: Budgets::default(),
    }
}

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod tests;
