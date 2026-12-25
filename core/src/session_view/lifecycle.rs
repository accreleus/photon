//! The session lifecycle around the stream (U9): picking a live session back up ("Continue
//! playing"), rejoining after a drop, another device taking the session over, a lost host, and
//! the end of a session with its summary. The Quasar web client's behaviour
//! (`AppHomeNext`'s live session and Resume, `SessionPage`'s resume, takeover and host-lost
//! screens, `sessionRuntime`'s mint retry budget, `sessionSummary.ts` and `home/panels.tsx`'s
//! summary card), as rules here; a shell's model follows the published state with them and its
//! view only draws what they decide. Pure, GPUI-free and unit-tested (`lifecycle_tests.rs`).
//!
//! Every state has a name ([`State`]); a shell names the control focus goes to in each, so a
//! person on a keyboard or a controller always lands on the thing that resolves it.
//!
//! - **Continue playing.** A session of this account that is still live (core's
//!   `resumable_sessions`, `GET /v1/sessions`) is found when the library loads, whenever Home is
//!   entered and whenever a session ends. Home's stage then features it ("Session live · 24
//!   minutes", **Continue playing**) and focus lands on that button: one press from a cold start.
//!   The game page's Play says the same for that game. Pressing it resumes the session (core's
//!   `ReattachTo`: a fresh signaling token, `POST /v1/sessions/{id}/signaling-token`), followed by
//!   the launch loader as a launch is.
//! - **Rejoining.** A stream that drops mid-session is re-attached by core on a fresh token; the
//!   web client gives that [`REJOIN_GRACE_MS`] (`MINT_RETRY_BUDGET_MS`, which outlasts the host
//!   agent's own 90 s grace). The picture says so in an alert with the time left in mono; focus
//!   stays on the picture. Past the window core ends the session and the card says the session
//!   could not be rejoined ([`CardKind::RejoinExpired`]): **Launch again** or **Back to game**.
//! - **Taken over.** Another device attached to the session (`4410`): the card says where the
//!   stream went, and offers **Take back** (resume it here) and **Leave** (Home, the session left
//!   running for the other device).
//! - **Host lost.** The host went away: the web client's card ("Host went offline") with
//!   **Launch again** as the primary (it starts on another host) and **Back to library**
//!   beside it.
//! - **Ended.** End session releases the session (core's `Stop`, the `DELETE`) at once, with no
//!   confirmation, as the web client's does; the frame comes back with the summary of what was
//!   played (play time, frame rate and latency, in mono) over it, focus on its Dismiss, until it is
//!   dismissed (focus back on the control that launched the session) or the page is left. A
//!   Continue playing cancelled on its loader is not an end: core's `Detach` lets go here only.

use uuid::Uuid;

use super::launch::{app_name, HeldCard};
use super::loader::Failure;
use super::CardKind;
use crate::player::{
    ActiveSession, LibraryState, PlaybackPhase, PlayerAction, PlayerState, RecoveryStand,
    SessionEndReason, SessionRecord,
};

/// How long a dropped stream is given to come back before the session is ended: the web client's
/// `MINT_RETRY_BUDGET_MS` (quasar `web/src/pages/app/sessionRuntime.ts`), the same as core's
/// in-place re-attach budget (`SIGNALING_REATTACH_BUDGET_MS`). It outlasts the host agent's grace
/// (`QUASAR_SESSION_GRACE_SECS`, 90 s by default), past which the mint answers `409`.
pub const REJOIN_GRACE_MS: u64 = 120_000;

/// How long a card's actions take no press after it appears (about a key's hold): the Return,
/// Space or pad A the player was holding for the game when the session failed under them must
/// not press the card's primary (Launch again, Take back).
pub const CARD_ARM_MS: u64 = 400;

/// Why a session the person ended here ended, as the summary says it.
pub const ENDED_BY_YOU: &str = "Ended by you";

/// Why a session whose game closed by itself ended (`game_exited`, `app_exited`; #35), as the
/// summary says it.
pub const GAME_CLOSED: &str = "The game closed";

/// Why a session the host ended after the viewer's connection dropped (`client_disconnected`,
/// `idle_timeout`; #140) ended, as the summary says it.
pub const CONNECTION_LOST: &str = "Lost connection to the host";

/// Why a session an administrator stopped (`admin_stopped`; #140) ended, as the summary says it.
pub const ENDED_BY_ADMIN: &str = "Ended by an administrator";

/// Why a session the server ended (`host_draining`, `agent_restarted`, `session_lost`, `other`,
/// or a reason this client does not know; #140) ended, as the summary says it.
pub const ENDED_BY_SERVER: &str = "The session was ended by the server";

/// Play's words for a live session (the stage's and the game page's).
pub const CONTINUE_PLAYING: &str = "Continue playing";

/// How often the summary samples the stream while it plays.
pub const SAMPLE_EVERY_MS: u64 = 1_000;

/// The most samples a summary keeps of each figure (a ten-hour session at one a second); older
/// ones are dropped first.
pub const SAMPLES_MAX: usize = 36_000;

/// How often the live sessions are asked for again while Home or a game page is on screen. The
/// web client reads them once per visit to its page; Photon's pages stay up for hours, so a slow
/// refresh keeps a session that ended elsewhere from being offered.
pub const DISCOVER_EVERY_MS: u64 = 30_000;

/// How many ended sessions [`Life`] remembers before evicting the oldest.
pub const ENDED_KEPT: usize = 16;

/// The named states of a session's life, as the screen shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Nothing live, nothing ending.
    Idle,
    /// A live session of this account can be picked up: Home's stage (or the game page's Play)
    /// says Continue playing.
    ContinuePlaying,
    /// The loader, from Play (or Continue playing) to the first frame.
    Launching,
    /// The stream is on screen.
    Playing,
    /// The stream dropped and is being re-attached, within [`REJOIN_GRACE_MS`].
    Rejoining,
    /// The stream has not come back within [`REJOIN_GRACE_MS`] and the session is still live.
    /// core may still be asking for it (a re-attach is scheduled) or may have stopped (the
    /// re-attach is parked, or the one it made waits for a frame); the alert's words say
    /// which ([`rejoin_alert_while`]). Either way it is the player's call now
    /// ([`StalledAction`]), and the alert names End, the one of the two a shell offers today.
    RejoinStalled,
    /// Another device took the session.
    TakenOver,
    /// The host went away.
    HostLost,
    /// The stream did not come back in time, or the session could not be resumed.
    RejoinExpired,
    /// Any other failure card.
    Failed,
    /// The session was ended here; its summary is over the frame.
    Ended,
}

impl State {
    /// The named state for a failure card's [`CardKind`].
    pub fn from_card(kind: CardKind) -> Self {
        match kind {
            CardKind::Failure => State::Failed,
            CardKind::TakenOver => State::TakenOver,
            CardKind::HostLost => State::HostLost,
            CardKind::RejoinExpired => State::RejoinExpired,
        }
    }
}

/// The card for a session that could not be rejoined (the grace ran out) or resumed (the server
/// no longer offers it): the web client's "Can't resume that session" and its reconnect failure,
/// in plain words.
pub fn rejoin_expired(detail: Option<String>) -> Failure {
    Failure {
        title: "Couldn't rejoin your session".to_owned(),
        // Not "the server ended it": this card also follows a rejoin this device gave up on,
        // so it says what is known, and Details carries the reason.
        message: "The stream couldn't be brought back, so the session can't be rejoined. \
                  Launch the game again to keep playing."
            .to_owned(),
        detail,
        log_tail: None,
        retryable: true,
        kind: CardKind::RejoinExpired,
    }
}

// --- Continue playing ------------------------------------------------------------------------

/// The live session to continue: the newest (latest `started_at`; one not started yet counts as
/// newest, and the list's own order breaks a tie) of an app `wanted` accepts (Home: any in the
/// library; a game page: its own), unless this player has seen it end (`gone`).
pub fn continue_target(
    sessions: &[SessionRecord],
    wanted: impl Fn(Uuid) -> bool,
    gone: impl Fn(Uuid) -> bool,
) -> Option<&SessionRecord> {
    sessions
        .iter()
        .filter(|record| wanted(record.app_id) && !gone(record.id))
        .fold(
            None,
            |newest: Option<&SessionRecord>, record| match newest {
                Some(best)
                    if best.started_at_unix_ms.unwrap_or(i64::MAX)
                        >= record.started_at_unix_ms.unwrap_or(i64::MAX) =>
                {
                    Some(best)
                }
                _ => Some(record),
            },
        )
}

/// Whether the published session `id` is over as far as Continue playing goes: this player saw
/// it confirmed `Stopped` (its release answered). Asking to end it, or a failure, is not enough:
/// a failed stream can leave the server session running. A session another device took over is
/// still live there, and is offered (Take back's way in).
pub fn session_gone(session: Option<&ActiveSession>, id: Uuid) -> bool {
    session.is_some_and(|session| session.id == Some(id) && session.phase == PlaybackPhase::Stopped)
}

// --- the app in the background (iOS, tvOS) -----------------------------------------------------

/// The session (id, app) to keep on the host while the app is in the background: one past its
/// first frame that core can reattach to (it has an id, and is playing, being rejoined, or
/// swapping apps). `None` for anything else: no session, one that has ended, a host that is gone,
/// or a launch still on its way (that one is ended, as before: nothing to come back to yet).
pub fn kept_through_background(state: &PlayerState) -> Option<(Uuid, Uuid)> {
    let session = state.session_on_screen()?;
    let id = session.id?;
    matches!(
        session.phase,
        PlaybackPhase::Playing
            | PlaybackPhase::Reconnecting
            | PlaybackPhase::Reattaching
            | PlaybackPhase::Swapping
    )
    .then_some((id, session.app_id))
}

/// Whether a return at `now_unix_ms` from the background entered at `left_unix_ms` is inside the
/// server's grace ([`REJOIN_GRACE_MS`]), so the session left running is resumed rather than
/// reported ended. Wall time, not the model's monotonic clock: the server's grace runs while the
/// device sleeps, and a monotonic clock that stops then would undercount. A clock stepped back
/// counts as no time away (core checks the session with the server before it reattaches anyway).
pub fn back_within_grace(left_unix_ms: i64, now_unix_ms: i64) -> bool {
    let away = now_unix_ms.saturating_sub(left_unix_ms).max(0);
    u64::try_from(away).is_ok_and(|away| away <= REJOIN_GRACE_MS)
}

// --- rejoining ---------------------------------------------------------------------------------

/// Whether `phase` is a stream being brought back (an ICE blip, or a re-attach on a fresh token).
pub fn rejoining(phase: PlaybackPhase) -> bool {
    matches!(
        phase,
        PlaybackPhase::Reconnecting | PlaybackPhase::Reattaching
    )
}

/// Whether `phase`, in a session that has played, is still the stream being brought back: the
/// two above, and the phases a re-attach walks before its picture is back (`Connecting`,
/// `Signaling`, `WaitingForFirstFrame`). On a launch those three are the loader's; after the
/// first frame they are a recovery that has not shown a frame yet, and core can stay in them
/// for as long as none arrives.
pub fn rejoining_after_play(phase: PlaybackPhase) -> bool {
    rejoining(phase)
        || matches!(
            phase,
            PlaybackPhase::Connecting
                | PlaybackPhase::Signaling
                | PlaybackPhase::WaitingForFirstFrame
        )
}

/// The rejoin has outlasted its grace: [`State::RejoinStalled`].
pub fn rejoin_stalled(left_ms: u64) -> bool {
    left_ms == 0
}

/// What the player can do about a stalled rejoin ([`State::RejoinStalled`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StalledAction {
    /// Leave the stream, which keeps the session running on the host, and attach to it afresh:
    /// new peer connections on a fresh token, as a return from the background does.
    Rejoin,
    /// End the session.
    End,
}

impl StalledAction {
    /// Both, the primary first: rejoining keeps the session.
    pub const ALL: [StalledAction; 2] = [StalledAction::Rejoin, StalledAction::End];

    /// Its words. End's are the registry's (`ActionId::SessionEnd`).
    pub fn label(self) -> &'static str {
        match self {
            StalledAction::Rejoin => "Rejoin",
            StalledAction::End => crate::ui::ActionId::SessionEnd.spec().label(),
        }
    }

    /// core's actions for it on session `session_id`, in the order to dispatch them. A rejoin is
    /// a `Detach` (no `DELETE`: the session stays on the host), a fresh list of the account's
    /// live sessions, then `RejoinTo`, which checks with the server that the session is still
    /// there before it attaches.
    pub fn actions(self, session_id: Uuid) -> Vec<PlayerAction> {
        match self {
            StalledAction::Rejoin => vec![
                PlayerAction::Detach,
                PlayerAction::DiscoverSessions,
                PlayerAction::RejoinTo(session_id),
            ],
            StalledAction::End => vec![PlayerAction::Stop],
        }
    }
}

/// The time left to rejoin, entered at `since_ms`, at `now_ms`.
pub fn rejoin_left_ms(since_ms: u64, now_ms: u64) -> u64 {
    REJOIN_GRACE_MS.saturating_sub(now_ms.saturating_sub(since_ms))
}

/// `m:ss`, rounded up to the second (a countdown never shows 0:00 while time is left).
pub fn countdown(ms: u64) -> String {
    let seconds = ms.div_ceil(1000);
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// The alert over the picture while the stream is rejoined: the web client's recovery banner
/// (`SessionPage`: "Reconnecting to the control plane" while only signaling is down, "Recovering
/// connection" otherwise), and the time left as a figure (mono). The figure is nominal: it is the
/// budget's bound ("up to"), and the session can end sooner (the server says the grace ran out).
/// `media_alive`: only signaling dropped, the picture still moves.
pub fn rejoin_alert(left_ms: u64, media_alive: bool) -> (String, String, String) {
    rejoin_alert_while(left_ms, media_alive, false)
}

/// [`rejoin_alert`], told whether core is still bringing the stream back (`still_trying`:
/// [`RecoveryStand::Retrying`]). Past the grace the words follow what core is doing: while it
/// still asks for the stream they say so, and only when it has stopped (a re-attach it could
/// not make is parked, or one it made has held and waits for a frame no further step of
/// core's will fetch) do they say the stream is not coming back on its own.
pub fn rejoin_alert_while(
    left_ms: u64,
    media_alive: bool,
    still_trying: bool,
) -> (String, String, String) {
    // Past the grace nothing counts down, and the alert says what the player can do instead of
    // a time that has run out. Only what the player can do today: End session is in the
    // session controls. Rejoining without ending ([`StalledAction::Rejoin`]) has no control on
    // any form yet.
    if rejoin_stalled(left_ms) && !media_alive {
        let title = "The stream hasn't come back".to_owned();
        if still_trying {
            return (
                title,
                "Photon is still trying to bring it back. You can end the session and start it \
                 again."
                    .to_owned(),
                "still trying".to_owned(),
            );
        }
        return (
            title,
            "It isn't coming back on its own. End the session and start it again.".to_owned(),
            "stalled".to_owned(),
        );
    }
    let left = format!("up to {} left", countdown(left_ms));
    if media_alive {
        (
            "Reconnecting to the control plane".to_owned(),
            "Your stream is still running. Session controls are unavailable until this \
             reconnects."
                .to_owned(),
            left,
        )
    } else {
        (
            "Recovering connection".to_owned(),
            "The stream dropped; Photon is reconnecting.".to_owned(),
            left,
        )
    }
}

// --- the end summary ---------------------------------------------------------------------------

/// Why a session ended elsewhere stopped, as the summary says it; `None` when the end belongs to
/// the person (`user_stopped`, whose End session already recorded [`ENDED_BY_YOU`]) or to a
/// failure/problem card. Exhaustive over [`SessionEndReason`] so a new variant is a compile-time
/// decision; unknown wire values reach this as [`SessionEndReason::Other`].
pub fn end_summary_reason(reason: SessionEndReason) -> Option<&'static str> {
    match reason {
        SessionEndReason::GameExited | SessionEndReason::AppExited => Some(GAME_CLOSED),
        SessionEndReason::ClientDisconnected | SessionEndReason::IdleTimeout => {
            Some(CONNECTION_LOST)
        }
        SessionEndReason::AdminStopped => Some(ENDED_BY_ADMIN),
        SessionEndReason::HostDraining
        | SessionEndReason::AgentRestarted
        | SessionEndReason::SessionLost
        | SessionEndReason::Other => Some(ENDED_BY_SERVER),
        SessionEndReason::UserStopped
        | SessionEndReason::EntitlementRevoked
        | SessionEndReason::HostLost
        | SessionEndReason::StartTimedOut
        | SessionEndReason::LaunchFailed
        | SessionEndReason::SignalingFailed
        | SessionEndReason::StreamUnsustainable => None,
    }
}

/// One figure of the summary: its label, and its value (drawn in mono).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Figure {
    pub label: &'static str,
    pub value: String,
}

/// What a session that was ended here leaves on screen (`SessionSummary`).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct EndSummary {
    pub app_id: Uuid,
    pub app_name: String,
    pub play_ms: u64,
    pub fps_p50: Option<f64>,
    pub fps_p95: Option<f64>,
    pub presented_fps_p50: Option<f64>,
    pub presented_fps_p95: Option<f64>,
    pub presented_decoded_ratio: Option<f64>,
    pub latency_p50_ms: Option<f64>,
    pub latency_p95_ms: Option<f64>,
    pub end_reason: String,
    pub recommendation: String,
}

impl EndSummary {
    /// The figures, in the web card's order: duration, decoded frame rate, presented frame rate
    /// (with presented/decoded ratio when both are known), latency.
    pub fn figures(&self) -> Vec<Figure> {
        let pair = |a: Option<f64>, b: Option<f64>| {
            let show = |v: Option<f64>| v.map_or_else(|| "–".to_owned(), |v| format!("{v:.0}"));
            format!("{} / {}", show(a), show(b))
        };
        let presented = match self.presented_decoded_ratio {
            Some(ratio) if ratio.is_finite() => format!(
                "{} fps ({:.0}%)",
                pair(self.presented_fps_p50, self.presented_fps_p95),
                ratio * 100.0
            ),
            _ => format!(
                "{} fps",
                pair(self.presented_fps_p50, self.presented_fps_p95)
            ),
        };
        vec![
            Figure {
                label: "Played",
                value: play_time(self.play_ms),
            },
            Figure {
                label: "Frame rate p50 / p95",
                value: format!("{} fps", pair(self.fps_p50, self.fps_p95)),
            },
            Figure {
                label: "Presented p50 / p95",
                value: presented,
            },
            Figure {
                label: "Latency p50 / p95",
                value: format!("{} ms", pair(self.latency_p50_ms, self.latency_p95_ms)),
            },
        ]
    }
}

/// "0m 42s", "12m 03s", "1h 02m".
pub fn play_time(ms: u64) -> String {
    let seconds = (ms / 1000).max(1);
    let (hours, minutes, seconds) = (seconds / 3600, (seconds / 60) % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}h {minutes:02}m")
    } else {
        format!("{minutes}m {seconds:02}s")
    }
}

/// Nearest-rank percentile, `p` a fraction (`percentileFraction`).
pub fn percentile(values: &[f64], p: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = (p * sorted.len() as f64).ceil() as usize;
    Some(sorted[rank.saturating_sub(1).min(sorted.len() - 1)])
}

/// The web client's one-line advice (`recommendation`): below 90 % of the stream's rate at the
/// median, a lower frame rate would be steadier.
pub fn recommendation(fps_p50: Option<f64>, target_fps: Option<u32>) -> String {
    match (fps_p50, target_fps) {
        (Some(p50), Some(target)) if p50 < f64::from(target) * 0.9 => {
            "Try the next lower frame-rate profile for steadier presentation.".to_owned()
        }
        _ => "This profile was sustained; use it again for the next session.".to_owned(),
    }
}

/// Upper bound on server-`started_at` play time for rejoined sessions, so a client wall clock set
/// far ahead of the server never produces an unbounded duration.
pub const MAX_REJOIN_PLAY_TIME_MS: u64 = 24 * 60 * 60 * 1_000;

/// What the model records of the session on screen, for the rejoin alert and the end summary.
#[derive(Debug, Default)]
pub struct Tracker {
    /// The session being recorded, and its app.
    session: Option<(Option<Uuid>, Uuid)>,
    /// When the session started running on the server (`Session.started_at`, UNIX ms).
    started_at_unix_ms: Option<i64>,
    /// Whether this tracker first saw the session as a rejoin/attach to an already-running
    /// session (not a fresh launch from this client, and not after an app swap inside the same
    /// session). Only then may `started_at_unix_ms` extend play time past `attach_ms`.
    use_started_at: bool,
    /// The next session observed was started as a fresh launch from this client (`begin_launch`),
    /// so its attach duration is authoritative even if first observed already `Playing`.
    fresh_launch: bool,
    /// When the stream first played (the model's clock).
    played_at: Option<u64>,
    /// The latest time it was seen, playing or rejoining.
    last_seen: Option<u64>,
    fps: Vec<f64>,
    presented_fps: Vec<f64>,
    latency: Vec<f64>,
    last_sample: Option<u64>,
    target_fps: Option<u32>,
    /// The stream has been rejoining since then, and whether its picture still moves.
    rejoin: Option<(u64, bool)>,
    /// core has a re-attach scheduled for the rejoin in progress: it is still asking for the
    /// stream. `false` once that is parked, or while an attach it made waits for a frame.
    rejoin_trying: bool,
    /// It was rejoining when it was last seen (a failure then is a rejoin that ran out).
    was_rejoining: bool,
    /// What the rejoin alert said at the last look (its countdown and whether the picture moved).
    shown: Option<(String, bool, bool)>,
}

impl Tracker {
    /// A tracker primed for a fresh launch from this client (not a rejoin).
    fn fresh_launch() -> Self {
        Self {
            fresh_launch: true,
            ..Self::default()
        }
    }

    /// Follow the session on screen at `now`, with its measured decoded frame rate and latency.
    /// Returns whether what the screen shows of it (the rejoin alert's second) changed.
    pub fn observe(
        &mut self,
        session: Option<&ActiveSession>,
        fps: Option<f64>,
        latency_ms: Option<f64>,
        now: u64,
    ) -> bool {
        self.observe_with_presented(
            session,
            fps,
            session.and_then(|s| s.stream_health.summary_presented_fps()),
            latency_ms,
            now,
        )
    }

    /// Follow the session on screen at `now`, recording decoded fps, presented fps and latency.
    pub fn observe_with_presented(
        &mut self,
        session: Option<&ActiveSession>,
        fps: Option<f64>,
        presented_fps: Option<f64>,
        latency_ms: Option<f64>,
        now: u64,
    ) -> bool {
        let Some(session) = session else {
            self.shown = None;
            return self.rejoin.take().is_some();
        };
        let key = (session.id, session.app_id);
        let same = self.session.is_some_and(|(id, app)| {
            app == key.1 && (id.is_none() || key.0.is_none() || id == key.0)
        });
        if !same {
            // A swap changes `app_id` while keeping the same session id and server `started_at`:
            // count play time for the new app from the swap, not from the original session start.
            let swapped_app = self
                .session
                .is_some_and(|(id, app)| app != key.1 && id.is_some() && id == key.0);
            let use_started_at = !swapped_app
                && !self.fresh_launch
                && (session.progress.resumed
                    || matches!(
                        session.phase,
                        PlaybackPhase::Playing
                            | PlaybackPhase::Reconnecting
                            | PlaybackPhase::Reattaching
                    ));
            *self = Tracker {
                session: Some(key),
                use_started_at,
                ..Tracker::default()
            };
        } else if let Some((id, _)) = self.session.as_mut() {
            *id = id.or(key.0);
        }
        if let Some(stream) = &session.stream {
            self.target_fps = Some(stream.fps);
        }
        if self.use_started_at {
            if let Some(started_at) = session.started_at_unix_ms {
                self.started_at_unix_ms = Some(started_at);
            }
        }
        if session.phase == PlaybackPhase::Playing {
            self.played_at.get_or_insert(now);
            self.last_seen = Some(now);
            self.rejoin = None;
            self.was_rejoining = false;
            if self
                .last_sample
                .is_none_or(|at| now.saturating_sub(at) >= SAMPLE_EVERY_MS)
            {
                self.last_sample = Some(now);
                push_bounded(&mut self.fps, fps);
                push_bounded(&mut self.presented_fps, presented_fps);
                push_bounded(&mut self.latency, latency_ms);
            }
        } else if self.played_at.is_some() && rejoining_after_play(session.phase) {
            self.last_seen = Some(now);
            let alive = session.background_media_active;
            let since = self.rejoin.map_or(now, |(since, _)| since);
            self.rejoin = Some((since, alive));
            // What core says it is doing, not whether an attempt happens to be scheduled on
            // this beat: read from the schedule, the words said "it isn't coming back on its
            // own" on every beat between two re-attaches of a path that core re-attached 61
            // times in the hour (#213 gate 3).
            self.rejoin_trying = session.recovery == RecoveryStand::Retrying;
            self.was_rejoining = true;
        } else if !session.phase.is_terminal() {
            self.rejoin = None;
        }
        let trying = self.rejoin_trying;
        let shown = self
            .rejoin
            .map(|(since, alive)| (countdown(rejoin_left_ms(since, now)), alive, trying));
        let changed = shown != self.shown;
        self.shown = shown;
        changed
    }

    /// The session `id` is the one recorded, and it has played.
    pub fn played(&self, id: Option<Uuid>) -> bool {
        self.played_at.is_some()
            && id.is_some()
            && self.session.is_some_and(|(recorded, _)| recorded == id)
    }

    /// The rejoin in progress: since when (the model's clock), and whether the picture moves.
    pub fn rejoin(&self) -> Option<(u64, bool)> {
        self.rejoin
    }

    /// core is still bringing the stream back in the rejoin in progress.
    pub fn rejoin_trying(&self) -> bool {
        self.rejoin.is_some() && self.rejoin_trying
    }

    /// The session ended while it was being rejoined (its failure is a rejoin that ran out).
    pub fn ended_rejoining(&self, session: Option<Uuid>) -> bool {
        self.was_rejoining && session.is_some() && self.session.is_some_and(|(id, _)| id == session)
    }

    /// Record the server's session start time (UNIX ms) when known from a session record.
    /// Ignored for fresh launches and post-swap apps where monotonic attach time is authoritative.
    pub fn note_started_at(&mut self, started_at_unix_ms: Option<i64>) {
        if !self.use_started_at {
            return;
        }
        if let Some(started_at) = started_at_unix_ms {
            self.started_at_unix_ms = Some(started_at);
        }
    }

    /// The summary of the session recorded, ended at `now` for `end_reason`; `None` when it never
    /// played. For a fresh launch or after an in-session app swap, play time is `attach_ms`
    /// (monotonic). For a rejoin/attach to an already-running session where `started_at_unix_ms`
    /// and `now_unix_ms` are both known, play time is
    /// `max(attach_ms, min(now_unix_ms - started_at, MAX_REJOIN_PLAY_TIME_MS))`.
    pub fn summary_at(
        &self,
        app_name: String,
        end_reason: &str,
        now: u64,
        now_unix_ms: Option<i64>,
    ) -> Option<EndSummary> {
        let (_, app_id) = self.session?;
        let played_at = self.played_at?;
        let fps_p50 = percentile(&self.fps, 0.5);
        let presented_fps_p50 = percentile(&self.presented_fps, 0.5);
        let presented_fps_p95 = percentile(&self.presented_fps, 0.95);
        let presented_decoded_ratio = match (presented_fps_p50, fps_p50) {
            (Some(presented), Some(decoded)) if decoded > 0.0 => Some(presented / decoded),
            _ => None,
        };
        let attach_ms = now
            .max(self.last_seen.unwrap_or(now))
            .saturating_sub(played_at);
        let play_ms = if self.use_started_at {
            match (self.started_at_unix_ms, now_unix_ms) {
                (Some(started_at), Some(now_unix_ms)) => {
                    let wall = u64::try_from(now_unix_ms.saturating_sub(started_at).max(0))
                        .unwrap_or(0)
                        .min(MAX_REJOIN_PLAY_TIME_MS);
                    wall.max(attach_ms)
                }
                _ => attach_ms,
            }
        } else {
            attach_ms
        };
        Some(EndSummary {
            app_id,
            app_name,
            play_ms,
            fps_p50,
            fps_p95: percentile(&self.fps, 0.95),
            presented_fps_p50,
            presented_fps_p95,
            presented_decoded_ratio,
            latency_p50_ms: percentile(&self.latency, 0.5),
            latency_p95_ms: percentile(&self.latency, 0.95),
            end_reason: end_reason.to_owned(),
            recommendation: recommendation(fps_p50, self.target_fps),
        })
    }

    /// The summary of the session recorded, ended at `now` for `end_reason`; `None` when it never
    /// played.
    pub fn summary(&self, app_name: String, end_reason: &str, now: u64) -> Option<EndSummary> {
        self.summary_at(app_name, end_reason, now, None)
    }
}

fn push_bounded(samples: &mut Vec<f64>, value: Option<f64>) {
    let Some(value) = value.filter(|v| v.is_finite()) else {
        return;
    };
    if samples.len() >= SAMPLES_MAX {
        samples.remove(0);
    }
    samples.push(value);
}

// --- the session-life state machine ------------------------------------------------------------

/// A session this device detached from as the app went to the background, kept on the host for a
/// return within the grace ([`REJOIN_GRACE_MS`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Suspended {
    pub session_id: Uuid,
    pub app_id: Uuid,
    /// When the app left (wall time, UNIX ms: the server's grace runs while the device sleeps).
    pub left_unix_ms: i64,
    /// The app is back in the foreground: the next refresh resumes the session, or reports it
    /// ended.
    pub back: bool,
}

/// How a session is resumed here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resume {
    /// The person's Continue playing (or Take back): core's `ReattachTo`, which launches the
    /// same app fresh when the session turns out unreachable before its first frame.
    Continue,
    /// The app's own rejoin on a return from the background: core's `RejoinTo`, which leaves an
    /// unreachable session running on the server and reports it (the could-not-rejoin card).
    Rejoin,
}

impl Resume {
    /// core's action to resume `session_id` this way.
    pub fn action(self, session_id: Uuid) -> PlayerAction {
        match self {
            Resume::Continue => PlayerAction::ReattachTo(session_id),
            Resume::Rejoin => PlayerAction::RejoinTo(session_id),
        }
    }
}

/// What a return from the background (or a reload) with a session left running decides to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Suspension {
    /// Inside the grace and core has finished detaching: resume the session via `RejoinTo`.
    Rejoin { session_id: Uuid, app_id: Uuid },
    /// Past the grace: show the could-not-rejoin card at once.
    Expired { session_id: Uuid, app_id: Uuid },
}

/// Which page is offering a live session to continue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfferScope {
    /// Home: any live session of an app in the library.
    Home,
    /// A game page: only a live session of that game.
    Game(Uuid),
}

/// What one observation of the session lifecycle ([`Life::observe`]) reports back to the shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LifeUpdate {
    /// Whether what the screen shows of the rejoin countdown changed.
    pub changed: bool,
    /// A session whose confirmed `Stopped` state was just observed for the first time.
    pub ended: Option<Uuid>,
    /// Whether this observation recorded a summary for a session that ended elsewhere (the shell
    /// focuses its Dismiss control).
    pub summary_recorded: bool,
}

/// Per-refresh inputs for [`Life::observe_at`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ObserveInput {
    pub fps: Option<f64>,
    pub presented_fps: Option<f64>,
    pub latency_ms: Option<f64>,
    pub card_shown: bool,
    pub toast_shown: bool,
    pub now_ms: u64,
    pub now_unix_ms: Option<i64>,
}

/// What the shell passes to [`Life::view`] to derive the lifecycle's current [`LifeState`].
#[derive(Debug, Clone, Copy)]
pub struct LifeInputs<'a> {
    pub state: &'a PlayerState,
    pub card_shown: Option<&'a HeldCard>,
    pub loader_up: bool,
    pub session_shown: Option<&'a ActiveSession>,
    pub offer_scope: Option<OfferScope>,
    pub now_ms: u64,
}

/// The platform-independent lifecycle view derived by [`Life::view`].
#[derive(Debug, Clone, PartialEq)]
pub struct LifeState {
    pub state: State,
    pub session_id: Option<Uuid>,
    pub app_id: Option<Uuid>,
    pub rejoin_left_ms: Option<u64>,
    pub summary: Option<EndSummary>,
}

/// The session-life state machine (U9): tracks the session on screen for rejoin countdowns and
/// end summaries, remembers sessions seen to end until a fresh server list arrives, paces
/// periodic live-session discovery, and manages background/reload rejoin state.
#[derive(Debug, Default)]
pub struct Life {
    /// The session on screen, recorded for the rejoin alert and the summary.
    tracker: Tracker,
    /// The summary of the session ended here, over the frame until it is dismissed.
    summary: Option<EndSummary>,
    /// Sessions this player saw end (newest last, [`ENDED_KEPT`] at most): never offered to
    /// continue, until a fresh list from the server says otherwise.
    ended: Vec<Uuid>,
    /// The live-session list on record when a session was last marked ended: a different one
    /// is the server's fresh answer.
    list_at_mark: Option<Vec<SessionRecord>>,
    /// The session whose confirmed stop was last marked.
    stopped_seen: Option<Uuid>,
    /// When the live sessions were last asked for (monotonic ms).
    discovered_at: Option<u64>,
    /// The session left running on the host when the app went to the background (iOS, tvOS) or
    /// after a browser reload once signed in, until the return resumes it or reports it ended.
    suspended: Option<Suspended>,
    /// The session a reloaded page played (`session_id`, `app_id`, `left_unix_ms`), promoted to
    /// `suspended` once the account is signed in.
    reload: Option<(Uuid, Uuid, i64)>,
}

impl Life {
    /// Reset the lifecycle state on sign-out or server switch, preserving a pending post-reload
    /// rejoin (opening the saved server resets loading before the sign-in lands).
    pub fn reset(&mut self) {
        let reload = self.reload.take();
        *self = Self {
            reload,
            ..Self::default()
        };
    }

    /// Clear the previous session's summary and tracker when a fresh launch starts, so nothing
    /// recorded of an earlier session (a takeover's samples, its rejoin) carries into the next
    /// and play time uses monotonic attach duration rather than server `started_at`.
    pub fn begin_launch(&mut self) {
        self.summary = None;
        self.tracker = Tracker::fresh_launch();
    }

    /// Clear the previous session's summary and tracker when a resume (`ReattachTo` / `RejoinTo`)
    /// starts, keeping server `started_at` eligible for play time.
    pub fn begin_resume(&mut self) {
        self.summary = None;
        self.tracker = Tracker::default();
    }

    /// Follow the published `state` on every refresh: mark a newly confirmed `Stopped` session
    /// ended (recording its summary if it ended elsewhere without a summary, card, toast or
    /// problem), unmark sessions present in a fresh `resumable_sessions` list, and update the
    /// rejoin/summary tracker from the session on screen.
    pub fn observe(
        &mut self,
        state: &PlayerState,
        fps: Option<f64>,
        latency_ms: Option<f64>,
        card_shown: bool,
        toast_shown: bool,
        now_ms: u64,
    ) -> LifeUpdate {
        self.observe_at(
            state,
            ObserveInput {
                fps,
                presented_fps: state
                    .session_on_screen()
                    .and_then(|session| session.stream_health.summary_presented_fps()),
                latency_ms,
                card_shown,
                toast_shown,
                now_ms,
                now_unix_ms: None,
            },
        )
    }

    /// [`Self::observe`] with wall-clock time (`now_unix_ms`) so end-summary play time counts from
    /// the server's session start across rejoins.
    pub fn observe_at(&mut self, state: &PlayerState, input: ObserveInput) -> LifeUpdate {
        let mut ended = None;
        let mut summary_recorded = false;
        if let Some(id) = state
            .session
            .as_ref()
            .filter(|session| session_gone(Some(session), session.id.unwrap_or_default()))
            .and_then(|session| session.id)
            // Once per stop: the record stays published until the next launch, and a fresh list
            // that unmarks it must not be undone at the next refresh.
            .filter(|id| self.stopped_seen != Some(*id))
        {
            self.stopped_seen = Some(id);
            self.list_at_mark = Some(state.resumable_sessions.clone());
            self.note_ended(id);
            ended = Some(id);
            summary_recorded = self.record_ended_elsewhere(
                state,
                input.card_shown,
                input.toast_shown,
                input.now_ms,
                input.now_unix_ms,
            );
        }
        self.follow_discovered(state);
        let session = state.session_on_screen();
        let changed = self.tracker.observe_with_presented(
            session,
            input.fps,
            input.presented_fps,
            input.latency_ms,
            input.now_ms,
        );
        if let Some(session) = session {
            let started_at = session.started_at_unix_ms.or_else(|| {
                let id = session.id?;
                state
                    .resumable_sessions
                    .iter()
                    .find(|record| record.id == id)
                    .and_then(|record| record.started_at_unix_ms)
            });
            self.tracker.note_started_at(started_at);
        }
        LifeUpdate {
            changed,
            ended,
            summary_recorded,
        }
    }

    /// The session ended without a press of End session and without raising a problem or card
    /// (#35, #140): record the summary with why it ended, as End session's says "Ended by you".
    /// A summary End session already recorded stands; any active problem card, toast or problem
    /// on the state wins over a summary. Returns whether a new summary was recorded.
    fn record_ended_elsewhere(
        &mut self,
        state: &PlayerState,
        card_shown: bool,
        toast_shown: bool,
        now_ms: u64,
        now_unix_ms: Option<i64>,
    ) -> bool {
        if self.summary.is_some() || card_shown || toast_shown || state.problem.is_some() {
            return false;
        }
        let Some(reason) = state.session_end_reason.and_then(end_summary_reason) else {
            return false;
        };
        let Some(session) = state.session.as_ref() else {
            return false;
        };
        let name = app_name(state, session.app_id);
        self.record_summary_at(name, reason, now_ms, now_unix_ms)
    }

    /// A list of live sessions other than the one on record when a session was marked ended is a
    /// fresh answer from the server: what it lists as live is not ended (its word wins over a
    /// stale mark).
    fn follow_discovered(&mut self, state: &PlayerState) {
        let Some(seen) = &self.list_at_mark else {
            return;
        };
        if *seen != state.resumable_sessions {
            let listed = &state.resumable_sessions;
            self.ended
                .retain(|id| !listed.iter().any(|record| record.id == *id));
            self.list_at_mark = None;
        }
    }

    /// Whether the slow live-session refresh is due: Home or a game page is on screen, the window
    /// is key, the frame is showing, and at least [`DISCOVER_EVERY_MS`] has elapsed since the
    /// last discovery (or none has run yet).
    pub fn discover_due(
        &self,
        now_ms: u64,
        on_offer_page: bool,
        window_key: bool,
        frame_showing: bool,
    ) -> bool {
        if !window_key || !on_offer_page || !frame_showing {
            return false;
        }
        self.discovered_at
            .is_none_or(|at| now_ms.saturating_sub(at) >= DISCOVER_EVERY_MS)
    }

    /// Record that a `DiscoverSessions` request went out at `now_ms`.
    pub fn discovered(&mut self, now_ms: u64) {
        self.discovered_at = Some(now_ms);
    }

    /// Remember a session left running on the host when the app entered the background.
    pub fn leave_running(&mut self, session_id: Uuid, app_id: Uuid, left_unix_ms: i64) {
        self.suspended = Some(Suspended {
            session_id,
            app_id,
            left_unix_ms,
            back: false,
        });
    }

    /// The app is back in the foreground: mark any suspended session ready to act on once the
    /// scene is key.
    pub fn foreground(&mut self) {
        if let Some(suspended) = self.suspended.as_mut() {
            suspended.back = true;
        }
    }

    /// The scene resigned active: undo a foreground mark not yet acted on, so a suspended
    /// session is resumed only from an active scene.
    pub fn resigned(&mut self) {
        if let Some(suspended) = self.suspended.as_mut() {
            suspended.back = false;
        }
    }

    /// Record a session a reloaded page played at `left_unix_ms`, to rejoin as soon as the
    /// account is signed in. Survives [`Self::reset`].
    pub fn resume_after_reload(&mut self, session_id: Uuid, app_id: Uuid, left_unix_ms: i64) {
        self.reload = Some((session_id, app_id, left_unix_ms));
    }

    /// Forget a pending reload rejoin: the account that is signed in is not the one whose page
    /// played that session.
    pub fn forget_reload(&mut self) {
        self.reload = None;
    }

    /// Promote a pending reload rejoin into a returned suspended session once `signed_in`.
    pub fn follow_reload(&mut self, signed_in: bool) {
        if !signed_in {
            return;
        }
        if let Some((session_id, app_id, left_unix_ms)) = self.reload.take() {
            self.suspended = Some(Suspended {
                session_id,
                app_id,
                left_unix_ms,
                back: true,
            });
        }
    }

    /// Decide what to do with a suspended session once back in the foreground and `window_key`:
    /// within [`REJOIN_GRACE_MS`], wait while a session is still on screen (detach not yet
    /// published), then return [`Suspension::Rejoin`]; past the grace, return
    /// [`Suspension::Expired`] at once. Consumes the suspended entry when returning `Some`.
    pub fn follow_suspended(
        &mut self,
        window_key: bool,
        now_unix_ms: i64,
        on_screen: bool,
    ) -> Option<Suspension> {
        let suspended = self
            .suspended
            .filter(|suspended| suspended.back && window_key)?;
        let in_grace = back_within_grace(suspended.left_unix_ms, now_unix_ms);
        if in_grace && on_screen {
            return None;
        }
        self.suspended = None;
        Some(if in_grace {
            Suspension::Rejoin {
                session_id: suspended.session_id,
                app_id: suspended.app_id,
            }
        } else {
            Suspension::Expired {
                session_id: suspended.session_id,
                app_id: suspended.app_id,
            }
        })
    }

    /// Record the end summary for the tracked session, ended at `now_ms` (`now_unix_ms` wall time)
    /// for `end_reason`. Returns whether a summary was recorded (`false` when the session never
    /// played).
    pub fn record_summary_at(
        &mut self,
        app_name: String,
        end_reason: &str,
        now_ms: u64,
        now_unix_ms: Option<i64>,
    ) -> bool {
        self.summary = self
            .tracker
            .summary_at(app_name, end_reason, now_ms, now_unix_ms);
        self.summary.is_some()
    }

    /// Record the end summary for the tracked session, ended at `now_ms` for `end_reason`.
    /// Returns whether a summary was recorded (`false` when the session never played).
    pub fn record_summary(&mut self, app_name: String, end_reason: &str, now_ms: u64) -> bool {
        self.record_summary_at(app_name, end_reason, now_ms, None)
    }

    /// Clear the end summary over the frame. Returns whether one was present.
    pub fn dismiss_summary(&mut self) -> bool {
        self.summary.take().is_some()
    }

    /// The end summary over the frame, if any.
    pub fn summary(&self) -> Option<&EndSummary> {
        self.summary.as_ref()
    }

    /// Remember that session `id` is over here (ended, failed, refused), so a list read before
    /// its end does not offer it again. Keeps at most [`ENDED_KEPT`] sessions, evicting the
    /// oldest first.
    pub fn note_ended(&mut self, id: Uuid) {
        if !self.ended.contains(&id) {
            if self.ended.len() >= ENDED_KEPT {
                self.ended.remove(0);
            }
            self.ended.push(id);
        }
    }

    /// Whether session `id` is currently remembered as ended here.
    pub fn is_ended(&self, id: Uuid) -> bool {
        self.ended.contains(&id)
    }

    /// The stream was being rejoined when the session ended, or the session was a resume that
    /// never played: its failure is a rejoin that could not land.
    pub fn rejoin_failed(&self, session_id: Option<Uuid>, resume: bool) -> bool {
        self.tracker.ended_rejoining(session_id) || (resume && !self.tracker.played(session_id))
    }

    /// The live session to offer to continue in `scope` (`Home`: any app in the library;
    /// `Game(app)`: only that app, if in the library), never one this player saw end.
    pub fn continue_target<'a>(
        &self,
        state: &'a PlayerState,
        scope: OfferScope,
    ) -> Option<&'a SessionRecord> {
        let LibraryState::Ready { items, .. } = &state.library else {
            return None;
        };
        continue_target(
            &state.resumable_sessions,
            |app_id| {
                let in_scope = match scope {
                    OfferScope::Home => true,
                    OfferScope::Game(target) => app_id == target,
                };
                in_scope && items.iter().any(|item| item.id == app_id)
            },
            |id| self.ended.contains(&id),
        )
    }

    /// The rejoin alert's `(title, message, figure)` while the stream is being rejoined at
    /// `now_ms`; `None` otherwise.
    pub fn rejoin_alert(&self, now_ms: u64) -> Option<(String, String, String)> {
        let (since, alive) = self.tracker.rejoin()?;
        Some(rejoin_alert_while(
            rejoin_left_ms(since, now_ms),
            alive,
            self.tracker.rejoin_trying(),
        ))
    }

    /// Derive the lifecycle's named state, subject session/app, rejoin countdown and summary.
    pub fn view(&self, inputs: LifeInputs<'_>) -> LifeState {
        let mut view = LifeState {
            state: State::Idle,
            session_id: None,
            app_id: None,
            rejoin_left_ms: None,
            summary: self.summary.clone(),
        };
        if let Some(card) = inputs.card_shown {
            view.state = State::from_card(card.failure.kind);
            view.session_id = card.session_id;
            view.app_id = Some(card.app_id);
            return view;
        }
        if inputs.loader_up {
            view.state = State::Launching;
            return view;
        }
        if let Some(session) = inputs.session_shown {
            view.session_id = session.id;
            view.app_id = Some(session.app_id);
            view.state = match self.tracker.rejoin() {
                Some((since, alive)) => {
                    let left_ms = rejoin_left_ms(since, inputs.now_ms);
                    view.rejoin_left_ms = Some(left_ms);
                    // A picture that still moves is only waiting for its signaling: not stalled.
                    if rejoin_stalled(left_ms) && !alive {
                        State::RejoinStalled
                    } else {
                        State::Rejoining
                    }
                }
                None => State::Playing,
            };
            return view;
        }
        if view.summary.is_some() {
            view.state = State::Ended;
            view.app_id = view.summary.as_ref().map(|summary| summary.app_id);
            return view;
        }
        if let Some(record) = inputs
            .offer_scope
            .and_then(|scope| self.continue_target(inputs.state, scope))
        {
            view.state = State::ContinuePlaying;
            view.session_id = Some(record.id);
            view.app_id = Some(record.app_id);
        }
        view
    }
}

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod tests;
