//! The game switcher (quick switch): what every form shows from the press until the new app is
//! on the stream, or the switch is over without it. Pure, on a clock passed in.
//!
//! The web client is the reference (`useSwapTransition.tsx`, `swapOutcome.ts`,
//! `SessionSwapTransition.tsx`): the scene is held from the press until the server confirms the
//! switch (core moves the session's app only then, once the engine proved the stream carried on),
//! then, while the new app boots, until the server reveals it (an older server: until it presents, at
//! most [`SWITCH_BOOT_HOLD_MAX_MS`]). A
//! switch that ends without the new app says why, in the server's words when it gave some, on
//! the scene for [`SWITCH_RESULT_MS`] and as a note that outlives it; a switch the server never
//! finishes is given up on the screen at [`switch_timeout_ms`] (it may still finish). A finished
//! switch says "Now playing …" as soon as core has the new app and it is not booting (the web
//! client waits for `swap complete` or, booting, `app presented`; core moves the app only once
//! the engine proved the stream carried on, which is at least as strong). The notes' copy and the
//! timeout's line are the web client's; the scene's switching line is Photon's own.

use uuid::Uuid;

use crate::player::{ActiveSession, PlaybackPhase, SwapRefusal};

/// Past this from the press with no answer, the scene says the switch is taking longer
/// (`CLIENT_SWAP_TIMEOUT_MS`: above the agent's longest swap, 99-105 s), on a server older than
/// amendment 108. A newer server's budget sets it ([`switch_timeout_ms`]).
pub const SWITCH_TIMEOUT_MS: u64 = 110_000;

/// How far inside the server's swap budget the scene gives the switch up: the server ends the
/// session at its budget, and the timed-out copy says so ("the session will end shortly").
pub const SWITCH_TIMEOUT_LEAD_MS: u64 = 10_000;

/// The most the scene stays up after the switch, waiting for the new app to present
/// (`BOOT_HOLD_MAX_MS`), on a server older than amendment 108. Fail-open. A newer server reveals
/// the new generation itself, at its reveal deadline at the latest, so the hold ends with its
/// `launch_phase: ready` and the client keeps no clock for it.
pub const SWITCH_BOOT_HOLD_MAX_MS: u64 = 180_000;

/// When the scene gives a switch up on `session`: [`SWITCH_TIMEOUT_LEAD_MS`] inside the server's
/// `budgets.swap_ready_timeout_s` (110 s at its 120 s default), or [`SWITCH_TIMEOUT_MS`] on an
/// older server.
pub fn switch_timeout_ms(session: &ActiveSession) -> u64 {
    session
        .progress
        .lifecycle
        .as_ref()
        .map_or(SWITCH_TIMEOUT_MS, |server| {
            server
                .budgets
                .swap_ready_timeout_s
                .saturating_mul(1_000)
                .saturating_sub(SWITCH_TIMEOUT_LEAD_MS)
                .max(SWITCH_TIMEOUT_LEAD_MS)
        })
}

/// How long a switch that ended without the new app stays on the scene (`DISMISS_AFTER_MS`).
pub const SWITCH_RESULT_MS: u64 = 3_500;

/// Where the switch is, as the scene shows it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case", tag = "stage")]
pub enum SwitchStage {
    /// Asked for, or the server is switching.
    Switching,
    /// Switched; the new app is starting (Steam's shader figure when it reports one).
    Booting { shader_percent: Option<u8> },
    /// Over without the new app: why, in words a player can act on.
    Failed { message: String },
    /// No answer within [`SWITCH_TIMEOUT_MS`]; it may still finish.
    TimedOut,
}

/// What the scene shows now.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SwitchView {
    pub app_id: Uuid,
    pub name: String,
    pub stage: SwitchStage,
    pub elapsed_ms: u64,
}

impl SwitchView {
    /// The scene covers a switch still going on (switching or booting), as opposed to a result
    /// shown for a moment: the old game is still on behind a result.
    pub fn covers_switch(&self) -> bool {
        matches!(
            self.stage,
            SwitchStage::Switching | SwitchStage::Booting { .. }
        )
    }

    /// The scene reports a problem (a failure, or a switch given up on screen).
    pub fn is_problem(&self) -> bool {
        matches!(
            self.stage,
            SwitchStage::Failed { .. } | SwitchStage::TimedOut
        )
    }

    /// The scene's heading.
    pub fn title(&self) -> String {
        match &self.stage {
            SwitchStage::Failed { .. } => format!("Couldn't switch to {}", self.name),
            SwitchStage::TimedOut => format!("Still switching to {}", self.name),
            _ => format!("Switching to {}", self.name),
        }
    }

    /// The line under it.
    pub fn line(&self) -> String {
        match &self.stage {
            SwitchStage::Switching => {
                "Your stream stays connected while the host changes the game.".to_owned()
            }
            SwitchStage::Booting {
                shader_percent: Some(percent),
            } if *percent > 0 => format!("Processing shaders — {percent}%"),
            SwitchStage::Booting { .. } => "Starting…".to_owned(),
            SwitchStage::Failed { message } => message.clone(),
            SwitchStage::TimedOut => "Still waiting on a confirmation from the host. The switch \
                                      may still finish. If the host never picked it up, the \
                                      session will end shortly."
                .to_owned(),
        }
    }
}

/// A note to raise once, beside or after the scene: it outlives the scene, so a player who looked
/// away still learns how the switch went.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case", tag = "note")]
pub enum SwitchNote {
    /// "Now playing X. Stream quality unchanged."
    NowPlaying { name: String },
    /// The switch is over without the new app.
    Failed { name: String, message: String },
    /// The switch is taking longer than expected.
    TakingLonger { name: String },
}

impl SwitchNote {
    /// The note's words.
    pub fn text(&self) -> String {
        match self {
            SwitchNote::NowPlaying { name } => {
                format!("Now playing {name}. Stream quality unchanged.")
            }
            SwitchNote::Failed { message, .. } => message.clone(),
            SwitchNote::TakingLonger { name } => format!(
                "Switching to {name} is taking longer than expected. It may still finish. If \
                 the host never picked it up, the session will end shortly."
            ),
        }
    }

    /// The note as a toast's heading.
    pub fn title(&self) -> String {
        match self {
            SwitchNote::NowPlaying { name } => format!("Now playing {name}"),
            SwitchNote::Failed { name, .. } => format!("Couldn't switch to {name}"),
            SwitchNote::TakingLonger { name } => format!("Still switching to {name}"),
        }
    }

    /// The note as a toast's line under the heading.
    pub fn body(&self) -> String {
        match self {
            SwitchNote::NowPlaying { .. } => "Stream quality unchanged.".to_owned(),
            SwitchNote::Failed { message, .. } => message.clone(),
            SwitchNote::TakingLonger { .. } => "It's taking longer than expected. It may still \
                                                finish. If the host never picked it up, the \
                                                session will end shortly."
                .to_owned(),
        }
    }

    /// Whether the note reports a problem (a warning) rather than news.
    pub fn is_problem(&self) -> bool {
        !matches!(self, SwitchNote::NowPlaying { .. })
    }
}

/// What one observation of a switch says to do.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SwitchUpdate {
    /// The scene, or `None` once it is gone (the switch is over and its result has been shown).
    pub view: Option<SwitchView>,
    /// A note to raise now, at most once per switch outcome.
    pub note: Option<SwitchNote>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    /// Pressed; core has not answered whether it took the switch.
    Asked,
    /// Core took it (phase `Swapping`).
    Accepted,
    /// The session has the new app; held while it boots, since `at`.
    Booting { at: u64 },
    /// Over, shown since `at`.
    Ended { at: u64, stage: SwitchStage },
    /// Nothing more to show.
    Done,
}

/// One switch, from the press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switch {
    target: Uuid,
    name: String,
    started_ms: u64,
    step: Step,
}

impl Switch {
    /// A switch to `target` (`name` for the words) pressed at `now_ms`.
    pub fn new(target: Uuid, name: impl Into<String>, now_ms: u64) -> Self {
        Switch {
            target,
            name: name.into(),
            started_ms: now_ms,
            step: Step::Asked,
        }
    }

    pub fn target(&self) -> Uuid {
        self.target
    }

    /// The switch is over and its result shown: the shell may forget it.
    pub fn is_done(&self) -> bool {
        self.step == Step::Done
    }

    /// The switch is still in flight (asked, switching or the new app booting): a second one may
    /// not start.
    pub fn in_flight(&self) -> bool {
        matches!(
            self.step,
            Step::Asked | Step::Accepted | Step::Booting { .. }
        )
    }

    /// Core answered the press: it took the switch, or refused it with `problem` (core's words).
    pub fn answered(&mut self, accepted: bool, problem: Option<&str>, now_ms: u64) -> SwitchUpdate {
        if self.step != Step::Asked {
            return SwitchUpdate::default();
        }
        if accepted {
            self.step = Step::Accepted;
            let elapsed = now_ms.saturating_sub(self.started_ms);
            return self.update(SwitchStage::Switching, elapsed, None);
        }
        let message = refusal(problem.unwrap_or_default());
        self.end(SwitchStage::Failed { message }, now_ms)
    }

    /// Follow the switch on `session` (the session shown; `None` once it is gone) at `now_ms`.
    pub fn observe(&mut self, session: Option<&ActiveSession>, now_ms: u64) -> SwitchUpdate {
        let elapsed = now_ms.saturating_sub(self.started_ms);
        match self.step.clone() {
            Step::Done => return SwitchUpdate::default(),
            Step::Ended { at, stage } => {
                if now_ms.saturating_sub(at) >= SWITCH_RESULT_MS {
                    self.step = Step::Done;
                    return SwitchUpdate::default();
                }
                return self.update(stage, elapsed, None);
            }
            _ => {}
        }
        // The session ended: its card says so; the switch is over without a note of its own
        // competing with it.
        let Some(session) = session.filter(|session| {
            !session.phase.is_terminal() && session.phase != PlaybackPhase::Stopping
        }) else {
            self.step = Step::Done;
            return SwitchUpdate::default();
        };
        let timeout = switch_timeout_ms(session);
        // In recovery (a blip while the source changes is likely): the lifecycle's alert has the
        // picture; the scene steps aside but the switch keeps its place and its clock, since core
        // keeps the swap through recovery and may still finish it.
        if !matches!(
            session.phase,
            PlaybackPhase::Swapping | PlaybackPhase::Playing
        ) {
            if matches!(self.step, Step::Asked | Step::Accepted) && elapsed >= timeout {
                return self.time_out(now_ms);
            }
            return SwitchUpdate::default();
        }
        match self.step.clone() {
            Step::Asked => {
                if elapsed >= timeout {
                    return self.time_out(now_ms);
                }
                self.update(SwitchStage::Switching, elapsed, None)
            }
            Step::Accepted => {
                // Core follows the swap until it is over; the phase reads `Playing` again at the
                // next status poll while the old app plays on (#32).
                if session.phase == PlaybackPhase::Swapping
                    || session.swap_target == Some(self.target)
                {
                    if elapsed >= timeout {
                        return self.time_out(now_ms);
                    }
                    return self.update(SwitchStage::Switching, elapsed, None);
                }
                if session.app_id != self.target {
                    // Only this switch's own refusal is worded: a typed `last_swap` to another app
                    // is someone else's swap.
                    let ours = session.progress.lifecycle.as_ref().is_none_or(|server| {
                        server
                            .last_swap
                            .is_none_or(|swap| swap.target_app_id == self.target)
                    });
                    let message = match session.swap_refusal().filter(|_| ours) {
                        Some(SwapRefusal::RolledBack {
                            reason: Some(reason),
                        }) => reason,
                        Some(SwapRefusal::RolledBack { reason: None }) => {
                            "The switch failed and the previous app was restored.".to_owned()
                        }
                        Some(SwapRefusal::Rejected) => {
                            "The switch could not be started.".to_owned()
                        }
                        _ => "The switch did not happen; the game you were playing is still on."
                            .to_owned(),
                    };
                    return self.end(SwitchStage::Failed { message }, now_ms);
                }
                if session.progress.app_booting {
                    self.step = Step::Booting { at: now_ms };
                    return self.booting(session, elapsed);
                }
                self.finish()
            }
            Step::Booting { at } => {
                if !session.progress.app_booting {
                    return self.finish();
                }
                if session.progress.lifecycle.is_none()
                    && now_ms.saturating_sub(at) >= SWITCH_BOOT_HOLD_MAX_MS
                {
                    // Fail-open: the stream shows; no news to announce.
                    self.step = Step::Done;
                    return SwitchUpdate::default();
                }
                self.booting(session, elapsed)
            }
            Step::Ended { .. } | Step::Done => SwitchUpdate::default(),
        }
    }

    fn booting(&self, session: &ActiveSession, elapsed: u64) -> SwitchUpdate {
        let stage = SwitchStage::Booting {
            shader_percent: session.progress.shader_percent,
        };
        self.update(stage, elapsed, None)
    }

    fn finish(&mut self) -> SwitchUpdate {
        self.step = Step::Done;
        SwitchUpdate {
            view: None,
            note: Some(SwitchNote::NowPlaying {
                name: self.name.clone(),
            }),
        }
    }

    fn time_out(&mut self, now_ms: u64) -> SwitchUpdate {
        let mut update = self.end(SwitchStage::TimedOut, now_ms);
        update.note = Some(SwitchNote::TakingLonger {
            name: self.name.clone(),
        });
        update
    }

    fn end(&mut self, stage: SwitchStage, now_ms: u64) -> SwitchUpdate {
        let note = match &stage {
            SwitchStage::Failed { message } => Some(SwitchNote::Failed {
                name: self.name.clone(),
                message: message.clone(),
            }),
            _ => None,
        };
        self.step = Step::Ended {
            at: now_ms,
            stage: stage.clone(),
        };
        self.update(stage, now_ms.saturating_sub(self.started_ms), note)
    }

    fn update(
        &self,
        stage: SwitchStage,
        elapsed_ms: u64,
        note: Option<SwitchNote>,
    ) -> SwitchUpdate {
        SwitchUpdate {
            view: Some(SwitchView {
                app_id: self.target,
                name: self.name.clone(),
                stage,
                elapsed_ms,
            }),
            note,
        }
    }
}

/// A switch core refused before the server started it, in words a player can act on: core's own
/// words, else a plain fallback.
pub fn refusal(message: &str) -> String {
    if message.trim().is_empty() {
        "Could not switch apps.".to_owned()
    } else {
        message.to_owned()
    }
}

#[cfg(test)]
#[path = "switch_tests.rs"]
mod tests;
