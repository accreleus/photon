//! The session lifecycle of a server older than quasar-protocol amendment 108: the fallback.
//!
//! A server that implements amendment 108 serves the lifecycle typed ([`super::lifecycle`]), and
//! nothing here runs for its records. An older server says the same facts only in prose and leaves
//! some to the client's own clocks, so for its records (no `revision`) core keeps the rules it had
//! before the amendment, all of them in this module:
//!
//! - `state_detail` is read here and nowhere else (`StateDetail::read`): the app's boot and
//!   first presented frame (`app booting` / `app presented`, #484 §3.2), a host the offline reaper
//!   gave up on (`host_lost`), the swap's progress (`swapping` / `swap complete` / `swap failed;
//!   rolled back: …` / `swap rejected`) and a quit game (`game exited`);
//! - the end reason from `stop_reason` and `app_launch_state` ([`end_reason`]);
//! - the reveal gate with its fail-open rules and the client's own reveal cap ([`LegacyReveal`],
//!   [`super::APP_PRESENT_REVEAL_MAX`]);
//! - the swap read off the detail and the app id ([`swap_signal`]).
//!
//! The session view's older-server branches (the loader's [`crate::session_view::loader::status_phase`]
//! and the switcher's boot hold) take this path's facts. Delete this module, and those branches,
//! once the oldest supported server implements amendment 108.

use uuid::Uuid;

use super::lifecycle::{SessionEndReason, SwapRefusal, SwapSignal};
use super::{ServerSessionState, SessionRecord, APP_PRESENT_REVEAL_MAX};
use crate::api::generated as api;

/// What a `state_detail` says, as far as the client acts on it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum StateDetail {
    /// No detail, or one the client takes no decision on (shown as prose at most).
    #[default]
    Other,
    /// `app booting`: the app is launched and has not committed its first surface.
    AppBooting,
    /// `app presented`: the agent's reveal signal. The app committed its first surface, or the
    /// agent stopped waiting for one (Steam needs the user for sign-in, Guard or a EULA; the
    /// agent's own reveal cap; no launch helper). It does not mean the game is running.
    AppPresented,
    /// `host_lost`: the offline reaper's word on a host that went away.
    HostLost,
    /// `swapping`: the server accepted a swap and is switching the app.
    Swapping,
    /// `swap complete`.
    SwapComplete,
    /// `… rolled back …`: the swap failed and the previous app was restored. `reason` is the text
    /// after `rolled back:`, when the server gave one.
    SwapRolledBack { reason: Option<String> },
    /// `swap rejected`: the swap never started.
    SwapRejected,
    /// `game exited`: the player quit the game (node-agent `GAME_EXITED_DETAIL`).
    GameExited,
}

impl StateDetail {
    /// Classify a record's `state_detail`.
    pub(crate) fn read(detail: Option<&str>) -> StateDetail {
        let Some(detail) = detail.map(str::trim) else {
            return StateDetail::Other;
        };
        match detail {
            "app booting" => return StateDetail::AppBooting,
            "app presented" => return StateDetail::AppPresented,
            "swapping" => return StateDetail::Swapping,
            "swap complete" => return StateDetail::SwapComplete,
            "swap rejected" => return StateDetail::SwapRejected,
            "game exited" => return StateDetail::GameExited,
            // Exactly: the reaper writes `host_lost` and nothing else (control-plane `store.go`),
            // so a swap's rollback reason that mentions it is still a rollback.
            "host_lost" => return StateDetail::HostLost,
            _ => {}
        }
        if let Some(at) = detail.find("rolled back") {
            let reason = detail[at + "rolled back".len()..]
                .strip_prefix(':')
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .map(str::to_owned);
            return StateDetail::SwapRolledBack { reason };
        }
        StateDetail::Other
    }

    /// The swap is over without happening (rolled back or rejected).
    pub(crate) fn swap_refused(&self) -> bool {
        matches!(
            self,
            StateDetail::SwapRolledBack { .. } | StateDetail::SwapRejected
        )
    }
}

/// The swap the record shows, if it shows one ended without happening.
pub(super) fn swap_refusal(state_detail: Option<&str>) -> Option<SwapRefusal> {
    match StateDetail::read(state_detail) {
        StateDetail::SwapRolledBack { reason } => Some(SwapRefusal::RolledBack { reason }),
        StateDetail::SwapRejected => Some(SwapRefusal::Rejected),
        _ => None,
    }
}

/// Why an older server ended the session: `stop_reason: entitlement_revoked` (amendment 24), or
/// `app_launch_state: game_exited` (the 2026-08-02 game-exit amendment). Nothing else is said.
pub(super) fn end_reason(session: &api::Session) -> Option<SessionEndReason> {
    if matches!(
        session.stop_reason,
        Some(api::SessionStopReason::EntitlementRevoked)
    ) {
        return Some(SessionEndReason::EntitlementRevoked);
    }
    matches!(
        session.app_launch_state,
        Some(api::SessionAppLaunchState::GameExited)
    )
    .then_some(SessionEndReason::GameExited)
}

/// The end reason a record carries, as the wire spells it: `end_reason`, or, from a server that
/// has no `end_reason` to serve, what [`end_reason`] reads. An unknown value stays as served.
pub(crate) fn end_reason_on_the_wire(session: &api::Session) -> Option<String> {
    if session.end_reason.is_some() || session.revision.is_some() {
        return session.end_reason.as_ref().map(ToString::to_string);
    }
    match end_reason(session)? {
        SessionEndReason::EntitlementRevoked => Some("entitlement_revoked".to_owned()),
        SessionEndReason::GameExited => Some("game_exited".to_owned()),
        _ => None,
    }
}

/// The app is launched and has not presented: `app_launch_state: starting`, or a `running` record
/// whose detail is `app booting` (#484 §3.2).
pub(super) fn app_booting(session: &api::Session) -> bool {
    matches!(
        session.app_launch_state,
        Some(api::SessionAppLaunchState::Starting)
    ) || (session.state == api::SessionState::Running
        && StateDetail::read(session.state_detail.as_deref()) == StateDetail::AppBooting)
}

/// A live record whose detail is the offline reaper's `host_lost`: the host is gone while the
/// session still reads `running`.
pub(super) fn host_lost(record: &SessionRecord) -> bool {
    StateDetail::read(record.state_detail.as_deref()) == StateDetail::HostLost
}

/// Where a swap the player asked for (from `from` to `target`) stands on an older server's record.
/// `seen_swapping`: an earlier record said `swapping`.
pub(super) fn swap_signal(
    record: &SessionRecord,
    seen_swapping: bool,
    from: Option<Uuid>,
    target: Uuid,
) -> SwapSignal {
    let detail = StateDetail::read(record.state_detail.as_deref());
    if detail == StateDetail::Swapping {
        return SwapSignal::InProgress;
    }
    if let Some(refusal) = swap_refusal(record.state_detail.as_deref()) {
        return SwapSignal::Refused(refusal);
    }
    // The server has acted when it showed `swapping`, or the app moved, or it says so. A swap to
    // the app already running must not read the first poll as done.
    let acted = seen_swapping || Some(record.app_id) != from || detail == StateDetail::SwapComplete;
    if seen_swapping && record.app_id != target {
        return SwapSignal::Refused(SwapRefusal::Other);
    }
    if record.app_id != target || !acted {
        return SwapSignal::NotYet;
    }
    SwapSignal::Completed
}

/// The older server's reveal gate (#484 §3.2, §3.3), which the client keeps on its own clock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct LegacyReveal {
    /// When this session's first `running` record arrived without the app having presented, on
    /// the monotonic clock; cleared once it has. Arms [`APP_PRESENT_REVEAL_MAX`]. From `running`,
    /// not from Play: admission, capacity waits and a cold host boot are not the app's boot.
    wait_started_at_ms: Option<u64>,
    /// A swap began (`swapping`) before the app presented (a resume landing mid-swap). Until the
    /// swap ends (`app presented`, `swap complete`, rolled back or rejected), a plain `running`
    /// read is not taken for a presented app: the incoming generation may not have said `app
    /// booting` yet (node-agent #749, "later boots follow `Running`").
    new_generation: bool,
}

impl LegacyReveal {
    /// Whether `record` presents the app, for a session whose app has not presented yet. Sticky
    /// rule: `app presented`, or a running session that is not booting (no app, or an agent too
    /// old to say `app booting`: fail-open rule 1). Once a swap has begun, only its end presents:
    /// `app presented`, `swap complete`, or a rollback/rejection (the old app is still up and
    /// nothing more will be said).
    pub(super) fn observe(&mut self, record: &SessionRecord, now_ms: u64) -> bool {
        if record.state != ServerSessionState::Running {
            return false;
        }
        self.wait_started_at_ms.get_or_insert(now_ms);
        let detail = StateDetail::read(record.state_detail.as_deref());
        let presented = match detail {
            StateDetail::AppPresented | StateDetail::SwapComplete => true,
            _ if detail.swap_refused() => true,
            StateDetail::Swapping => {
                self.new_generation = true;
                false
            }
            _ => !record.launch.app_booting && !self.new_generation,
        };
        if presented {
            *self = LegacyReveal::default();
        }
        presented
    }

    /// Fail-open rule 2 (#484 §3.3): an app that has held the reveal [`APP_PRESENT_REVEAL_MAX`]
    /// since the session first ran no longer holds it. True once, when the cap is reached.
    pub(super) fn cap_reached(&mut self, now_ms: u64) -> bool {
        let Some(started) = self.wait_started_at_ms else {
            return false;
        };
        let cap = u64::try_from(APP_PRESENT_REVEAL_MAX.as_millis()).unwrap_or(u64::MAX);
        if now_ms.saturating_sub(started) < cap {
            return false;
        }
        self.wait_started_at_ms = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::StateDetail;

    #[test]
    fn each_known_detail_reads_as_its_signal() {
        let read = |text| StateDetail::read(Some(text));
        assert_eq!(read("app booting"), StateDetail::AppBooting);
        assert_eq!(read("app presented"), StateDetail::AppPresented);
        assert_eq!(read("swapping"), StateDetail::Swapping);
        assert_eq!(read("swap complete"), StateDetail::SwapComplete);
        assert_eq!(read("swap rejected"), StateDetail::SwapRejected);
        assert_eq!(read("game exited"), StateDetail::GameExited);
        assert_eq!(read("host_lost"), StateDetail::HostLost);
        assert_eq!(
            read("swap failed; rolled back: host_lost on the new generation"),
            StateDetail::SwapRolledBack {
                reason: Some("host_lost on the new generation".into())
            },
            "a rollback that mentions host_lost is a rollback"
        );
    }

    #[test]
    fn a_rollback_keeps_its_reason_when_it_has_one() {
        assert_eq!(
            StateDetail::read(Some("swap failed; rolled back: home not mounted")),
            StateDetail::SwapRolledBack {
                reason: Some("home not mounted".into())
            }
        );
        assert_eq!(
            StateDetail::read(Some("swap failed; rolled back")),
            StateDetail::SwapRolledBack { reason: None }
        );
        assert_eq!(
            StateDetail::read(Some("rolled back:  ")),
            StateDetail::SwapRolledBack { reason: None }
        );
        assert!(StateDetail::read(Some("swap rejected")).swap_refused());
    }

    #[test]
    fn prose_and_absence_are_other() {
        assert_eq!(StateDetail::read(None), StateDetail::Other);
        assert_eq!(StateDetail::read(Some("pipeline live")), StateDetail::Other);
        assert_eq!(
            StateDetail::read(Some("app booting soon")),
            StateDetail::Other
        );
    }
}
