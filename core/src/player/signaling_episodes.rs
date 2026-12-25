//! How many times in a row signaling may drop before a session is given up (P06-013, #213).
//!
//! Sans-IO, like [`super::recovery_budget`]: `Player` says when a signaling socket is confirmed
//! open, when it is lost, and when policy replaces it itself. Nothing here reads a clock or the
//! phase.
//!
//! A signaling loss with the media path alive is re-attached in place, and each such outage is
//! one **episode**. Without a bound, a control plane that accepts each attach and drops it again
//! would have the client mint tokens for ever, because every successful re-attach starts a new
//! retry budget. So [`MAX_EPISODES`] of them are allowed, and **the count starts again once
//! signaling has been stable for [`STABLE_MS`]**.
//!
//! What "stable" is measured on is the socket, and nothing else:
//!
//! - **From the moment a socket is confirmed open**, whoever asked for it and whether or not
//!   video is back on it. It was measured from the end of an episode, and a rung of the stall
//!   ladder ends one: a socket that then stayed up for over a minute counted for nothing, and
//!   its loss ended the session as the thirteenth of a row it was not part of.
//! - **Across a socket policy replaced itself** (a rung's re-attach, a rebuild): that one did
//!   not fail, so the time it was up is kept. The time without a socket is not counted. A
//!   socket that closed by itself starts the minute over, whether its loss is an in-place
//!   episode or a full drop (a `4401`, or a `1006` or `4409` before a frame).
//! - **Not over time policy did not observe** (the gap rule of `recovery_budget`: the process
//!   was suspended, or the machine slept on a system whose clock counts that). It is no proof
//!   that the socket held. Nor is the loss of a socket such a gap passed over proof of a
//!   control plane that drops every attach: that socket's loss is not counted as an episode,
//!   at the wake or later, unless the socket was up for a stable minute of observed time.
//!   On macOS a sleep leaves no gap: the monotonic clock stands still, so the time asleep is
//!   not seen at all, and a loss found at the wake is counted like any other.

/// Episodes allowed without [`STABLE_MS`] of stable signaling between them. The web client's
/// bound: `MAX_SIGNALING_EPISODES` in quasar `web/src/pages/app/sessionRuntime.ts`.
pub(crate) const MAX_EPISODES: u8 = 12;

/// How long signaling has to stay up for the count to start again. The web client's
/// `SIGNALING_STABLE_RESET_MS`.
pub(crate) const STABLE_MS: u64 = 60_000;

#[derive(Debug, Clone, Default)]
pub(crate) struct SignalingEpisodes {
    /// Episodes since signaling was last stable.
    count: u8,
    /// The socket is up since this time, less what sockets policy replaced were up before it.
    /// Timed only while there is a count to forgive.
    up_since_ms: Option<u64>,
    /// How long signaling had been up when policy replaced the last socket.
    up_before_ms: u64,
    /// Time went by unobserved while this socket was up: its loss, whenever it comes, is not
    /// counted.
    unseen: bool,
}

impl SignalingEpisodes {
    /// A signaling socket is confirmed open. Said again of the same socket, it changes nothing.
    pub(crate) fn socket_up(&mut self, now_ms: u64) {
        if self.up_since_ms.is_some() {
            return;
        }
        self.unseen = false;
        if self.count > 0 {
            self.up_since_ms = Some(now_ms.saturating_sub(self.up_before_ms));
            self.up_before_ms = 0;
        }
    }

    /// Policy took the session off its socket: a rung, a rebuild, a stop. After the socket's
    /// own loss this changes nothing.
    pub(crate) fn socket_replaced(&mut self, now_ms: u64) {
        if let Some(since) = self.up_since_ms.take() {
            self.up_before_ms = now_ms.saturating_sub(since);
            self.forgive_if_stable();
        }
        self.unseen = false;
    }

    /// Stable is stable, whatever becomes of the next socket.
    fn forgive_if_stable(&mut self) {
        if self.up_before_ms >= STABLE_MS {
            self.count = 0;
            self.up_before_ms = 0;
        }
    }

    /// The socket closed by itself. If signaling had been stable, the count starts again
    /// **here**: before this loss is counted, so that the cap is never tested on episodes that
    /// are forgiven. Either way the minute starts over.
    pub(crate) fn socket_lost(&mut self, now_ms: u64) {
        if let Some(since) = self.up_since_ms.take() {
            self.up_before_ms = now_ms.saturating_sub(since);
            self.forgive_if_stable();
        }
        self.up_before_ms = 0;
    }

    /// The loss just reported ([`Self::socket_lost`]) begins an episode. `false`: it is one too
    /// many, and the session is to be ended.
    pub(crate) fn episode_began(&mut self) -> bool {
        if std::mem::take(&mut self.unseen) {
            return true;
        }
        if self.count >= MAX_EPISODES {
            return false;
        }
        self.count += 1;
        true
    }

    /// `gap_ms` between two heartbeats was not observed.
    pub(crate) fn unobserved(&mut self, gap_ms: u64) {
        if let Some(since) = self.up_since_ms.as_mut() {
            *since = since.saturating_add(gap_ms);
            self.unseen = true;
        }
    }

    /// A new session: nothing is remembered.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// A confirmed socket is being timed.
    pub(crate) fn socket_timed(&self) -> bool {
        self.up_since_ms.is_some()
    }

    /// What must hold of this state whatever happened (`Player::check_invariants`).
    pub(crate) fn violations(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.count > MAX_EPISODES {
            out.push(format!("{} signaling episodes counted", self.count));
        }
        if self.count == 0 && self.up_since_ms.is_some() {
            out.push("signaling timed with no episode to forgive".into());
        }
        if self.up_since_ms.is_some() && self.up_before_ms > 0 {
            out.push("signaling up, with the time before it still to be added".into());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `count` episodes, a second each, the last one's socket lost at the returned time.
    fn after(count: u8) -> (SignalingEpisodes, u64) {
        let mut episodes = SignalingEpisodes::default();
        let mut now = 1_000;
        for _ in 0..count {
            episodes.socket_lost(now);
            assert!(episodes.episode_began());
            episodes.socket_up(now + 500);
            now += 1_000;
        }
        (episodes, now)
    }

    #[test]
    fn twelve_quick_episodes_are_allowed_and_the_thirteenth_is_not() {
        let (mut episodes, now) = after(MAX_EPISODES);
        episodes.socket_lost(now);
        assert!(!episodes.episode_began());
        assert!(episodes.violations().is_empty());
    }

    /// The bound is a minute of the socket being up, to the millisecond.
    #[test]
    fn a_stable_minute_starts_the_count_again_before_the_cap_is_tested() {
        for (up, allowed) in [(STABLE_MS - 1, false), (STABLE_MS, true)] {
            let (mut episodes, now) = after(MAX_EPISODES);
            episodes.socket_lost(now - 500 + up);
            assert_eq!(episodes.episode_began(), allowed, "up for {up}");
            if allowed {
                assert_eq!(episodes.count, 1, "this one is the first of a new row");
            }
        }
    }

    /// Said twice, a socket is timed from the first time.
    #[test]
    fn a_socket_confirmed_again_is_not_a_new_socket() {
        let (mut episodes, now) = after(MAX_EPISODES);
        episodes.socket_up(now + 40_000);
        episodes.socket_lost(now - 500 + STABLE_MS);
        assert!(episodes.episode_began());
    }

    /// Sockets policy replaced add up; the time between them does not count, and a loss
    /// anywhere starts over.
    #[test]
    fn a_socket_policy_replaced_keeps_its_time() {
        for (first, detached, second, allowed) in [
            (30_000u64, 1_000u64, 30_000u64, true),
            (30_000, 1_000, 29_999, false),
            (30_000, 600_000, 29_999, false),
        ] {
            let (mut episodes, now) = after(MAX_EPISODES);
            let mut now = now - 500 + first;
            episodes.socket_replaced(now);
            assert!(!episodes.socket_timed());
            now += detached;
            episodes.socket_up(now);
            assert!(episodes.violations().is_empty());
            episodes.socket_lost(now + second);
            assert_eq!(
                episodes.episode_began(),
                allowed,
                "{first}, {detached}, {second}"
            );
        }
        // Replaced, and the replacement lost before it opened.
        let (mut episodes, now) = after(MAX_EPISODES);
        episodes.socket_replaced(now + 50_000);
        episodes.socket_lost(now + 51_000);
        episodes.socket_up(now + 52_000);
        episodes.socket_lost(now + 72_000);
        assert!(!episodes.episode_began(), "the fifty seconds were lost");
        // Replaced after a stable minute: forgiven there, so losing the replacement before it
        // opened takes nothing back.
        let (mut episodes, now) = after(MAX_EPISODES);
        episodes.socket_replaced(now + STABLE_MS);
        episodes.socket_lost(now + STABLE_MS + 1_000);
        assert!(episodes.episode_began());
        assert_eq!(episodes.count, 1);
    }

    /// The loss of a socket that time went by unobserved over is free, at the wake or a while
    /// after it; the loss of the one that replaces it is not.
    #[test]
    fn a_socket_a_gap_passed_over_is_lost_for_nothing_however_much_later() {
        let (mut episodes, now) = after(MAX_EPISODES);
        episodes.unobserved(600_000);
        let now = now + 600_000;
        episodes.socket_lost(now + 40_000);
        assert!(episodes.episode_began());
        assert_eq!(episodes.count, MAX_EPISODES);
        episodes.socket_up(now + 41_000);
        episodes.socket_replaced(now + 42_000);
        episodes.socket_up(now + 43_000);
        episodes.socket_lost(now + 44_000);
        assert!(!episodes.episode_began());
    }

    /// Unobserved time neither forgives nor counts, and only for the socket it passed over.
    #[test]
    fn unobserved_time_is_no_proof_either_way() {
        let (mut episodes, now) = after(MAX_EPISODES);
        episodes.unobserved(600_000);
        let now = now + 600_000;
        episodes.socket_lost(now);
        assert!(episodes.episode_began(), "not counted");
        assert_eq!(episodes.count, MAX_EPISODES, "and not forgiven");
        episodes.socket_up(now + 500);
        episodes.socket_lost(now + 1_000);
        assert!(!episodes.episode_began(), "the next one is counted again");
        // Slept, and then up for a minute that was observed.
        let (mut episodes, now) = after(MAX_EPISODES);
        episodes.unobserved(600_000);
        episodes.socket_lost(now + 600_000 + STABLE_MS);
        assert!(episodes.episode_began());
        assert_eq!(episodes.count, 0);
    }

    /// A healthy session is not timed, and a new one remembers nothing.
    #[test]
    fn nothing_is_timed_without_a_count_and_a_reset_forgets_it() {
        let mut episodes = SignalingEpisodes::default();
        episodes.socket_up(1_000);
        assert!(!episodes.socket_timed());
        let (mut episodes, _) = after(3);
        episodes.reset();
        assert_eq!(episodes.count, 0);
        assert!(!episodes.socket_timed() && episodes.violations().is_empty());
    }
}
