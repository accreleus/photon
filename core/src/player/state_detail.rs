//! The one place core reads a session record's `state_detail`.
//!
//! The protocol calls `state_detail` advisory prose, yet several lifecycle facts reach the client
//! only through it today: the app's boot and first presented frame (`app booting` / `app
//! presented`, #484 §3.2), a host the offline reaper gave up on (`host_lost`), the swap's progress
//! (`swapping` / `swap complete` / `swap failed; rolled back: …` / `swap rejected`) and a quit game
//! (`game exited`). Every reader in core and the shell asks [`StateDetail::read`] instead of
//! matching the text itself, so when the protocol gives these a typed field (ADR-0006) this module
//! is the only one that changes.

/// What a `state_detail` says, as far as the client acts on it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum StateDetail {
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
    pub fn read(detail: Option<&str>) -> StateDetail {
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
    pub fn swap_refused(&self) -> bool {
        matches!(
            self,
            StateDetail::SwapRolledBack { .. } | StateDetail::SwapRejected
        )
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
