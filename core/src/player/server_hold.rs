//! The server-held launch wait (amendment 106), as one small state machine.
//!
//! While the server reports a launching session `assigned` or `starting`, it is preparing the
//! host: the launch waits on the server, not on a client rung. The server ends the wait itself
//! (`running`, `stopping` or an end state). The client keeps two guards for the cases where that
//! answer can no longer come, or never will:
//!
//! - **Lost contact.** [`MIN_UNANSWERED_READS`] session reads in a row got no HTTP response at
//!   all (connect, TLS, timeout), the first of them at least [`SILENCE_GUARD`] ago. Silence is
//!   counted by what the requests got back, never by how far apart the heartbeats were: a
//!   heartbeat slowed by the client's own blocked requests and an app that was suspended are
//!   judged the same way. Any HTTP response is contact, a `429` or a `5xx` included.
//! - **Ceiling.** The hold has lasted longer than the server's own budgets allow plus
//!   [`HOLD_MARGIN`], measured on the monotonic clock from when the hold began, whatever the
//!   heartbeats did in between.
//!
//! The player feeds it every session read's outcome and asks for a [`HoldVerdict`] only after that
//! heartbeat's read has been applied, so a server that recovered in time is never judged on state
//! from before its answer.

use crate::timing::Duration;

/// The server's start watchdog when a record does not carry `budgets.start_timeout_s` (an older
/// server's default).
pub(super) const FALLBACK_START_TIMEOUT: Duration = Duration::from_secs(90);

/// Margin over the server's own start watchdog before the client gives up on a server-held wait.
///
/// A fresh build after a declined adoption first waits out the old runtime's exit (up to 90 s, in
/// `assigned`) and then runs the server's start watchdog (`starting`, `budgets.start_timeout_s`,
/// past which the server fails the session itself). This covers that 90 s `assigned` leg plus
/// 60 s of slack, so the ceiling only ever ends a server that is wedged, never one that is slow
/// and still within its own budgets.
pub(super) const HOLD_MARGIN: Duration = Duration::from_secs(150);

/// How long a run of unanswered session reads may last before the hold counts the connection to
/// the server as dead. Several heartbeats' worth and then some, short of the 60 s a user would
/// read as a hang.
pub(super) const SILENCE_GUARD: Duration = Duration::from_secs(45);

/// The fewest unanswered reads in a row that count as a dead connection: one is a blip, not
/// evidence, and an app resuming from the background gets more than one read to reconnect.
pub(super) const MIN_UNANSWERED_READS: u32 = 3;

/// The server-held wait of one launch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct ServerHold {
    /// The last record the server answered with reads `assigned` or `starting`.
    holding: bool,
    /// When the hold began, on the monotonic clock. Kept across `assigned` → `starting`, so the
    /// ceiling bounds the whole wait.
    started_ms: Option<u64>,
    /// The longest hold the server's own budgets allow, plus [`HOLD_MARGIN`].
    ceiling_ms: u64,
    /// Session reads in a row that got no HTTP response.
    unanswered_reads: u32,
    /// When the first of those reads failed, on the monotonic clock.
    unanswered_since_ms: Option<u64>,
}

/// What the hold says about the launch on this heartbeat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HoldVerdict {
    /// The server is not holding the launch: the client's own rungs time it.
    NotHeld,
    /// The server holds the launch and neither guard has tripped.
    Waiting,
    /// No answer from the server for `silent_ms`.
    LostContact { silent_ms: u64 },
    /// The server has held the launch for `held_ms`, past its own budgets.
    PastCeiling { held_ms: u64 },
}

/// What a record did to the hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HoldChange {
    /// Held before and after, or not held before and after.
    Unchanged,
    /// The record started the hold.
    Started,
    /// The record ended the hold: the server moved on from preparing the host.
    Released,
}

impl ServerHold {
    /// Whether the server holds the launch.
    pub(super) fn is_holding(&self) -> bool {
        self.holding
    }

    /// The server answered a session read with a record. `holds`: its state is `assigned` or
    /// `starting`. `start_timeout_ms`: the server's start watchdog, when the record carries it.
    pub(super) fn on_record(
        &mut self,
        holds: bool,
        start_timeout_ms: Option<u64>,
        now_ms: u64,
    ) -> HoldChange {
        self.on_answer();
        let change = match (self.holding, holds) {
            (false, true) => HoldChange::Started,
            (true, false) => HoldChange::Released,
            _ => HoldChange::Unchanged,
        };
        self.holding = holds;
        if holds {
            self.started_ms.get_or_insert(now_ms);
            let start_timeout_ms =
                start_timeout_ms.unwrap_or(FALLBACK_START_TIMEOUT.as_millis() as u64);
            let ceiling_ms = start_timeout_ms.saturating_add(HOLD_MARGIN.as_millis() as u64);
            self.ceiling_ms = self.ceiling_ms.max(ceiling_ms);
        }
        change
    }

    /// The server answered a request: an HTTP response of any status. The silence run ends.
    pub(super) fn on_answer(&mut self) {
        self.unanswered_reads = 0;
        self.unanswered_since_ms = None;
    }

    /// A session read got no HTTP response (connect, TLS, timeout).
    pub(super) fn on_unanswered(&mut self, now_ms: u64) {
        self.unanswered_reads = self.unanswered_reads.saturating_add(1);
        self.unanswered_since_ms.get_or_insert(now_ms);
    }

    /// Judge the hold at `now_ms`, after this heartbeat's read has been applied. `grace_ms` is a
    /// `Retry-After` the server granted on the admission rung, honoured by both guards.
    pub(super) fn judge(&self, now_ms: u64, grace_ms: u64) -> HoldVerdict {
        if !self.holding {
            return HoldVerdict::NotHeld;
        }
        let silent_ms = self
            .unanswered_since_ms
            .map_or(0, |since| now_ms.saturating_sub(since));
        let silence_guard_ms = (SILENCE_GUARD.as_millis() as u64).saturating_add(grace_ms);
        if self.unanswered_reads >= MIN_UNANSWERED_READS && silent_ms >= silence_guard_ms {
            return HoldVerdict::LostContact { silent_ms };
        }
        let held_ms = self
            .started_ms
            .map_or(0, |since| now_ms.saturating_sub(since));
        if held_ms >= self.ceiling_ms.saturating_add(grace_ms) {
            return HoldVerdict::PastCeiling { held_ms };
        }
        HoldVerdict::Waiting
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CEILING_MS: u64 = 90_000 + 150_000;

    fn held_at(now_ms: u64) -> ServerHold {
        let mut hold = ServerHold::default();
        assert_eq!(hold.on_record(true, None, now_ms), HoldChange::Started);
        hold
    }

    #[test]
    fn not_held_until_the_server_holds() {
        let mut hold = ServerHold::default();
        assert_eq!(hold.judge(1_000_000, 0), HoldVerdict::NotHeld);
        assert_eq!(hold.on_record(false, None, 0), HoldChange::Unchanged);
        assert_eq!(hold.judge(1_000_000, 0), HoldVerdict::NotHeld);
    }

    #[test]
    fn the_ceiling_counts_from_the_hold_start_across_states() {
        let mut hold = held_at(1_000);
        // `assigned` → `starting` with the server's own 120 s start watchdog.
        assert_eq!(
            hold.on_record(true, Some(120_000), 50_000),
            HoldChange::Unchanged
        );
        let ceiling = 120_000 + 150_000;
        assert_eq!(hold.judge(1_000 + ceiling - 1, 0), HoldVerdict::Waiting);
        assert_eq!(
            hold.judge(1_000 + ceiling, 0),
            HoldVerdict::PastCeiling { held_ms: ceiling }
        );
    }

    #[test]
    fn the_ceiling_ignores_heartbeat_spacing() {
        // Heartbeats a minute apart (a hung control plane blocking each one): nothing about the
        // spacing restarts the ceiling.
        let mut hold = held_at(0);
        let mut now = 0;
        while now < CEILING_MS {
            assert_eq!(hold.judge(now, 0), HoldVerdict::Waiting);
            now += 60_000;
            hold.on_answer();
        }
        assert!(matches!(
            hold.judge(now, 0),
            HoldVerdict::PastCeiling { .. }
        ));
    }

    #[test]
    fn silence_needs_enough_unanswered_reads_and_time() {
        let mut hold = held_at(0);
        hold.on_unanswered(1_000);
        hold.on_unanswered(2_000);
        // Two reads, however long ago, are not enough.
        assert_eq!(hold.judge(100_000, 0), HoldVerdict::Waiting);
        hold.on_unanswered(3_000);
        assert_eq!(hold.judge(45_999, 0), HoldVerdict::Waiting);
        assert_eq!(
            hold.judge(46_000, 0),
            HoldVerdict::LostContact { silent_ms: 45_000 }
        );
    }

    #[test]
    fn slow_unanswered_reads_still_count_as_silence() {
        // Each read blocks to its timeout, so the heartbeats are 60 s apart: the silence is
        // measured by the reads' outcomes, not reset by the gaps.
        let mut hold = held_at(0);
        hold.on_unanswered(60_000);
        hold.on_unanswered(120_000);
        hold.on_unanswered(180_000);
        assert_eq!(
            hold.judge(180_000, 0),
            HoldVerdict::LostContact { silent_ms: 120_000 }
        );
    }

    #[test]
    fn any_answer_ends_the_silence() {
        let mut hold = held_at(0);
        for at in [1_000, 2_000, 3_000] {
            hold.on_unanswered(at);
        }
        hold.on_answer();
        hold.on_unanswered(50_000);
        assert_eq!(hold.judge(60_000, 0), HoldVerdict::Waiting);
    }

    #[test]
    fn a_retry_after_grace_extends_both_guards() {
        let mut hold = held_at(0);
        for at in [1_000, 2_000, 3_000] {
            hold.on_unanswered(at);
        }
        assert_eq!(hold.judge(50_000, 10_000), HoldVerdict::Waiting);
        hold.on_answer();
        assert_eq!(hold.judge(CEILING_MS, 10_000), HoldVerdict::Waiting);
        assert!(matches!(
            hold.judge(CEILING_MS + 10_000, 10_000),
            HoldVerdict::PastCeiling { .. }
        ));
    }

    #[test]
    fn a_running_record_releases_the_hold() {
        let mut hold = held_at(0);
        assert_eq!(hold.on_record(false, None, 10_000), HoldChange::Released);
        assert!(!hold.is_holding());
        assert_eq!(hold.judge(10_000_000, 0), HoldVerdict::NotHeld);
    }
}
