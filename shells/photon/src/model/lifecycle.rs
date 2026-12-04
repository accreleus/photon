//! The session lifecycle around the stream (U9): picking a live session back up ("Continue
//! playing"), rejoining after a drop, another device taking the session over, a lost host, and
//! the end of a session with its summary. The Quasar web client's behaviour
//! (`AppHomeNext`'s live session and Resume, `SessionPage`'s resume, takeover and host-lost
//! screens, `sessionRuntime`'s mint retry budget, `sessionSummary.ts` and `home/panels.tsx`'s
//! summary card), as rules here; the model ([`super::AppModel`]) follows the published state with
//! them and the view only draws what they decide. GPUI-free and unit-tested
//! (`lifecycle_tests.rs`).
//!
//! Every state has a name ([`State`]) and names the control focus goes to in it
//! ([`State::focus`]), so a person on a keyboard or a controller always lands on the thing that
//! resolves it.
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

use quasar_client_core::player::{ActiveSession, PlaybackPhase, PlayerState, SessionRecord};
use uuid::Uuid;

use crate::elements;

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

/// Play's words for a live session (the stage's and the game page's).
pub const CONTINUE_PLAYING: &str = "Continue playing";

/// How often the summary samples the stream while it plays.
pub const SAMPLE_EVERY_MS: u64 = 1_000;

/// The most samples a summary keeps of each figure (a ten-hour session at one a second); older
/// ones are dropped first.
pub const SAMPLES_MAX: usize = 36_000;

/// The named states of a session's life, as the screen shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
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
    /// The control focus goes to in this state (`None`: none of its own; the frame's rules).
    pub fn focus(self, kind_primary: Option<&'static str>) -> Option<&'static str> {
        match self {
            State::Idle => None,
            State::ContinuePlaying => Some(elements::HOME_HERO_LAUNCH),
            State::Launching => Some(elements::LOADER_CANCEL),
            State::Playing | State::Rejoining => Some(elements::SESSION_VIDEO),
            State::TakenOver | State::HostLost | State::RejoinExpired | State::Failed => {
                kind_primary
            }
            // The summary's Dismiss, so it is found and one press away; Dismiss gives focus back
            // to the control that launched the session (§3.3).
            State::Ended => Some(elements::SUMMARY_DISMISS),
        }
    }
}

/// Which card a session that ended badly holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum CardKind {
    /// A launch or stream failure (U7's card).
    #[default]
    Failure,
    /// Another device took the session (`4410`).
    TakenOver,
    /// The host went away.
    HostLost,
    /// The stream did not come back within the grace, or a resume was refused.
    RejoinExpired,
}

impl CardKind {
    /// The card's actions, the primary first (§3.2 Failure card: "Primary: what to do").
    pub fn actions(self, retryable: bool) -> Vec<(&'static str, &'static str)> {
        let back = (elements::LOADER_FAILURE_BACK, "Back to game");
        match self {
            CardKind::Failure if retryable => {
                vec![(elements::LOADER_FAILURE_RETRY, "Try again"), back]
            }
            CardKind::Failure => vec![back],
            CardKind::TakenOver => vec![
                (elements::LOADER_FAILURE_TAKE_BACK, "Take back"),
                (elements::LOADER_FAILURE_BACK, "Leave"),
            ],
            // The record is retryable (`loader::host_lost`), and launching again picks a healthy
            // host: that is what resolves the card, so it is the primary (council round 1).
            CardKind::HostLost => vec![
                (elements::LOADER_FAILURE_RETRY, "Launch again"),
                (elements::LOADER_FAILURE_BACK, "Back to library"),
            ],
            CardKind::RejoinExpired => {
                vec![(elements::LOADER_FAILURE_RETRY, "Launch again"), back]
            }
        }
    }

    /// The control focus goes to when the card shows.
    pub fn primary(self, retryable: bool) -> &'static str {
        self.actions(retryable)[0].0
    }

    /// The named state the card is.
    pub fn state(self) -> State {
        match self {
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
pub fn rejoin_expired(detail: Option<String>) -> super::loader::Failure {
    super::loader::Failure {
        title: "Couldn't rejoin your session".to_owned(),
        message: "The session ended on the server before the stream could come back, so it \
                  can't be rejoined. Launch the game again to keep playing."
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

/// One figure of the summary: its label, and its value (drawn in mono).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Figure {
    pub label: &'static str,
    pub value: String,
}

/// What a session that was ended here leaves on screen (`SessionSummary`).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct EndSummary {
    pub app_id: Uuid,
    pub app_name: String,
    pub play_ms: u64,
    pub fps_p50: Option<f64>,
    pub fps_p95: Option<f64>,
    pub latency_p50_ms: Option<f64>,
    pub latency_p95_ms: Option<f64>,
    pub end_reason: String,
    pub recommendation: String,
}

impl EndSummary {
    /// The figures, in the web card's order: duration, frame rate, latency, end reason.
    pub fn figures(&self) -> Vec<Figure> {
        let pair = |a: Option<f64>, b: Option<f64>| {
            let show = |v: Option<f64>| v.map_or_else(|| "–".to_owned(), |v| format!("{v:.0}"));
            format!("{} / {}", show(a), show(b))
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

/// What the model records of the session on screen, for the rejoin alert and the end summary.
#[derive(Debug, Default)]
pub struct Tracker {
    /// The session being recorded, and its app.
    session: Option<(Option<Uuid>, Uuid)>,
    /// When the stream first played (the model's clock).
    played_at: Option<u64>,
    /// The latest time it was seen, playing or rejoining.
    last_seen: Option<u64>,
    fps: Vec<f64>,
    latency: Vec<f64>,
    last_sample: Option<u64>,
    target_fps: Option<u32>,
    /// The stream has been rejoining since then, and whether its picture still moves.
    rejoin: Option<(u64, bool)>,
    /// It was rejoining when it was last seen (a failure then is a rejoin that ran out).
    was_rejoining: bool,
    /// What the rejoin alert said at the last look (its countdown and whether the picture moved).
    shown: Option<(String, bool)>,
}

impl Tracker {
    /// Follow the session on screen at `now`, with its measured frame rate and latency. Returns
    /// whether what the screen shows of it (the rejoin alert's second) changed.
    pub fn observe(
        &mut self,
        session: Option<&ActiveSession>,
        fps: Option<f64>,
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
            *self = Tracker {
                session: Some(key),
                ..Tracker::default()
            };
        } else if let Some((id, _)) = self.session.as_mut() {
            *id = id.or(key.0);
        }
        if let Some(stream) = &session.stream {
            self.target_fps = Some(stream.fps);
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
                push_bounded(&mut self.latency, latency_ms);
            }
        } else if self.played_at.is_some() && rejoining(session.phase) {
            self.last_seen = Some(now);
            let alive = session.background_media_active;
            let since = self.rejoin.map_or(now, |(since, _)| since);
            self.rejoin = Some((since, alive));
            self.was_rejoining = true;
        } else if !session.phase.is_terminal() {
            self.rejoin = None;
        }
        let shown = self
            .rejoin
            .map(|(since, alive)| (countdown(rejoin_left_ms(since, now)), alive));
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

    /// The session ended while it was being rejoined (its failure is a rejoin that ran out).
    pub fn ended_rejoining(&self, session: Option<Uuid>) -> bool {
        self.was_rejoining && session.is_some() && self.session.is_some_and(|(id, _)| id == session)
    }

    /// The summary of the session recorded, ended at `now` for `end_reason`; `None` when it never
    /// played.
    pub fn summary(&self, app_name: String, end_reason: &str, now: u64) -> Option<EndSummary> {
        let (_, app_id) = self.session?;
        let played_at = self.played_at?;
        let fps_p50 = percentile(&self.fps, 0.5);
        Some(EndSummary {
            app_id,
            app_name,
            play_ms: now
                .max(self.last_seen.unwrap_or(now))
                .saturating_sub(played_at),
            fps_p50,
            fps_p95: percentile(&self.fps, 0.95),
            latency_p50_ms: percentile(&self.latency, 0.5),
            latency_p95_ms: percentile(&self.latency, 0.95),
            end_reason: end_reason.to_owned(),
            recommendation: recommendation(fps_p50, self.target_fps),
        })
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

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod tests;
