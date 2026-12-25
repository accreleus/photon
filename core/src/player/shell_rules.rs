//! Session rules a shell used to decide for itself (#332): which session is on screen, the rate
//! its display link runs at, what follows a sign-in, in which order, what happens to a session
//! when the app leaves the foreground, and whether this client can start a session at all.

use crate::timing::{Duration, Instant};

use super::{
    ActiveSession, AuthenticationState, Player, PlayerAction, PlayerState, MAX_STOP_ATTEMPTS,
};
use crate::capability::CodecMap;

/// Whether this client can start a session at all, so whether a shell offers Launch: only with a
/// media engine linked (`engine_present`: the build's candidate is not core's `NoMediaEngine`,
/// [`crate::server_player::platform_has_media_engine`]) and a decoder for at least one codec in
/// what the device reports (`codecs`, the capability report's eligibility map). A build without
/// either cannot play whatever the server would assign it: its launch would only end at the
/// "no media engine" problem, or at a codec it cannot decode.
pub fn can_start_sessions(engine_present: bool, codecs: CodecMap) -> bool {
    let CodecMap {
        h264,
        hevc,
        av1,
        vp9,
    } = codecs;
    engine_present && (h264 || hevc || av1 || vp9)
}

/// The display link's rate before the session reports its stream (the macOS shell's last-resort
/// value).
pub const FALLBACK_PRESENT_FPS: f32 = 60.0;

/// The range a `QUASAR_PRESENT_FPS` override must fall in.
pub const PRESENT_FPS_OVERRIDE_RANGE: std::ops::RangeInclusive<f32> = 1.0..=480.0;

/// How a shell paces presentation (#330): the macOS shell's environment overrides, read once at
/// start-up. `QUASAR_PRESENT_PACING=off` leaves the engine free-running (no display link at all);
/// `QUASAR_PRESENT_FPS=<rate>` pins the display link's rate for an A/B rig, over the stream's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PresentPacing {
    /// Drive presentation from a display link. Off: the engine presents on arrival.
    pub enabled: bool,
    /// The display link's rate, over [`ActiveSession::present_fps`].
    pub fps_override: Option<f32>,
}

impl Default for PresentPacing {
    fn default() -> Self {
        PresentPacing {
            enabled: true,
            fps_override: None,
        }
    }
}

impl PresentPacing {
    /// The rule for the two override values, as the environment spells them. Only `off` turns
    /// pacing off. A rate must be a number in [`PRESENT_FPS_OVERRIDE_RANGE`]; anything else is
    /// refused, said in the log, and the stream's rate is used.
    pub fn from_overrides(pacing: Option<&str>, fps: Option<&str>) -> Self {
        let fps_override = fps.and_then(|raw| {
            let rate = raw
                .trim()
                .parse::<f32>()
                .ok()
                .filter(|rate| PRESENT_FPS_OVERRIDE_RANGE.contains(rate));
            if rate.is_none() {
                crate::log_line!(
                    "photon: QUASAR_PRESENT_FPS={raw:?} refused: not a rate from {} to {} fps; \
                     pacing at the stream's rate",
                    PRESENT_FPS_OVERRIDE_RANGE.start(),
                    PRESENT_FPS_OVERRIDE_RANGE.end()
                );
            }
            rate
        });
        PresentPacing {
            enabled: pacing.map(str::trim) != Some("off"),
            fps_override,
        }
    }

    /// [`Self::from_overrides`] for `QUASAR_PRESENT_PACING` and `QUASAR_PRESENT_FPS`.
    pub fn from_env() -> Self {
        let pacing = std::env::var("QUASAR_PRESENT_PACING").ok();
        let fps = std::env::var("QUASAR_PRESENT_FPS").ok();
        Self::from_overrides(pacing.as_deref(), fps.as_deref())
    }

    /// The display link's rate for `session`: the override, else the stream's rate, else
    /// [`FALLBACK_PRESENT_FPS`]. `None` when pacing is off: run no display link.
    pub fn link_fps(&self, session: &ActiveSession) -> Option<f32> {
        self.enabled
            .then(|| self.fps_override.unwrap_or_else(|| session.present_fps()))
    }
}

/// When a shell turns display-synced pacing on (#330). The macOS shell turns it on at the first
/// display tick after the layer attaches, not once the session reaches `Playing`: a shell that
/// waits presents the first frames free-running, and drops them as stale.
///
/// The engine drops a pacing command while it has no session attached (it is advisory, and
/// answers `Ok` either way), and an engine attach may start unpaced. So pacing is (re)armed at the
/// first tick for each session, phase and engine attach the shell sees, and at no other tick
/// unless the last attempt failed: those change a handful of times per session, which keeps an
/// engine that logs each request (Linux) quiet.
#[derive(Debug, Default)]
pub struct PacingArm {
    /// The key pacing was last armed for; `None` after a failure, so the next tick tries again.
    armed_for: Option<PacingKey>,
    /// Pacing was turned on at least once since the last [`Self::disarm`].
    engaged: bool,
}

/// What [`PacingArm`] re-arms on: the session on screen, its phase, and how many times the
/// engine has been attached for it (a recovery reattach can land within one phase). Small and
/// `Copy`, so a shell can keep it beside its display link and read it on every tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacingKey {
    app_id: uuid::Uuid,
    session_id: Option<uuid::Uuid>,
    phase: super::PlaybackPhase,
    attaches: u64,
}

impl From<&ActiveSession> for PacingKey {
    fn from(session: &ActiveSession) -> Self {
        PacingKey {
            app_id: session.app_id,
            session_id: session.id,
            phase: session.phase,
            attaches: session.progress.attaches,
        }
    }
}

impl PacingArm {
    /// A display tick with the session `key` on screen and the layer attached: arm pacing with
    /// `arm` (the shell's `set_present_pacing(true)`) unless this key is armed already. `Ok(true)`
    /// when it armed now, `Ok(false)` when there was nothing to do, and `arm`'s error otherwise;
    /// a failure is not remembered, so the next tick tries again.
    pub fn on_tick<E>(
        &mut self,
        key: PacingKey,
        arm: impl FnOnce() -> Result<(), E>,
    ) -> Result<bool, E> {
        if self.armed_for == Some(key) {
            return Ok(false);
        }
        match arm() {
            Ok(()) => {
                self.armed_for = Some(key);
                self.engaged = true;
                Ok(true)
            }
            Err(error) => {
                self.armed_for = None;
                Err(error)
            }
        }
    }

    /// The display link stops or the session leaves the screen. Returns whether pacing had been
    /// turned on, so the shell turns it off before it lets the link go.
    pub fn disarm(&mut self) -> bool {
        self.armed_for = None;
        std::mem::take(&mut self.engaged)
    }

    /// Pacing is armed for the key last ticked.
    pub fn armed(&self) -> bool {
        self.armed_for.is_some()
    }
}

/// Which of the player's screens a state calls for (#332): what every shell draws from core's
/// state, before what it holds itself (a failure card, a loader for a press core has not
/// published yet, a sign-in being restored).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlayerScreen<'a> {
    /// A session is on screen ([`PlayerState::session_on_screen`]).
    Session(&'a ActiveSession),
    /// Signed in with no session on screen: the library and the rest of the signed-in frame.
    SignedIn,
    /// Not signed in (signing in included): the sign-in form for the open server.
    SignIn,
}

impl PlayerState {
    /// The screen this state calls for.
    pub fn screen(&self) -> PlayerScreen<'_> {
        if let Some(session) = self.session_on_screen() {
            PlayerScreen::Session(session)
        } else if self.authentication.is_signed_in() {
            PlayerScreen::SignedIn
        } else {
            PlayerScreen::SignIn
        }
    }
}

impl PlayerState {
    /// The session a shell shows: one that exists and has not ended. `None` returns the shell to
    /// the library.
    pub fn session_on_screen(&self) -> Option<&ActiveSession> {
        self.session
            .as_ref()
            .filter(|session| !session.phase.is_terminal())
    }
}

impl PlayerState {
    /// What to dispatch as the app leaves the foreground on a platform that suspends it there
    /// (iOS, tvOS): `Stop`, whenever there could be a session on the host to end.
    ///
    /// A suspended app neither presents, nor decodes, nor sends heartbeats, so a session left
    /// running only holds a host and its GPU until the server times it out, and the person comes
    /// back to a picture that has to be renegotiated anyway. Ending it at once frees the host and
    /// brings the person back to the library. This is what the tvOS shell did on backgrounding;
    /// the iOS shell only paused its heartbeat, which left the host streaming to nobody. One rule
    /// for both, here, so neither host decides it.
    ///
    /// "Could be" is wider than "the state shows one". A launch is published only when it
    /// returns, so a launch dispatched a moment ago, still waiting on the server, is in no
    /// snapshot, yet the session it creates would outlive the app's foreground. Core cannot see it
    /// from here, so the rule is: a signed-in player (the only kind that can launch) is always
    /// told to stop, and so is any player that still has a session, ended or not, because an ended
    /// one may still owe its release. `Stop` on a player with nothing to end is a no-op: it
    /// changes no state and raises no problem (`stop` returns before it reaches either).
    pub fn leaving_foreground(&self) -> Option<PlayerAction> {
        (self.session.is_some() || self.authentication.is_signed_in()).then_some(PlayerAction::Stop)
    }
}

/// What the host is left holding for a session once the app has asked for it to end
/// ([`Player::release_within`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostHold {
    /// Nothing: there is no session, or it ended and the server confirmed the release (or had
    /// already forgotten it).
    Free,
    /// A session is still on the host, or its release is owed and still being retried.
    Held,
    /// Core stopped trying: the release budget is spent, or the server's version gate refuses the
    /// call. The host may still hold the session until the server reaps it, and core has said so
    /// in the player's problem.
    Unconfirmed,
}

impl Player {
    /// Where this player's session stands with the host.
    pub fn host_hold(&self) -> HostHold {
        let Some(session) = self.state.session.as_ref() else {
            return HostHold::Free;
        };
        if !session.phase.is_terminal() {
            return HostHold::Held;
        }
        if self.release_gate_refused || (self.stop_attempts >= MAX_STOP_ATTEMPTS && !self.stop_sent)
        {
            return HostHold::Unconfirmed;
        }
        if self.server_cleanup_pending {
            return HostHold::Held;
        }
        HostHold::Free
    }

    /// End and release any session, and keep the release going until the host holds nothing or
    /// `deadline` passes: what the app does when it leaves the foreground and will be suspended
    /// next. Returns what the host is left holding (`Held` means the deadline came first).
    ///
    /// The rule [`Self::teardown`] applies when a player closes, without closing it: the player
    /// takes actions again afterwards, because the app may come back. A launch in flight is
    /// cancelled (`Stop` cancels the token, and the launch abandons what the server created), and
    /// a release that fails is re-sent every `retry_interval` with the backoff clock advanced by
    /// the real time spent here, which a backgrounding shell no longer drives (`Synchronize`).
    ///
    /// Blocking, like [`Self::teardown`]: run it on the thread that owns the player, never a UI
    /// thread. The deadline is checked between attempts, and each release request is bounded by
    /// the time left in it ([`ControlPlane::set_request_limit`], at least 100 ms), so the call
    /// returns at about `deadline` even if the server never answers. A launch still in flight
    /// when it starts is not bounded by it: that request finishes first (a cancelled launch
    /// abandons what it created as soon as it returns). With nothing held it returns before
    /// dispatching `Stop`, so the token it cancelled is left cancelled until the next launch
    /// clears it (a launch starts with a fresh token).
    pub fn release_within(
        &mut self,
        deadline: Duration,
        retry_interval: Duration,
        on_state: impl FnMut(&PlayerState),
    ) -> HostHold {
        self.cancel.cancel();
        self.release_budget_ends = Some(Instant::now() + deadline);
        self.release_until_settled(deadline, retry_interval, on_state);
        self.release_budget_ends = None;
        self.host_hold()
    }
}

impl ActiveSession {
    /// The rate to pace presentation at: the stream's frame rate, or [`FALLBACK_PRESENT_FPS`]
    /// until the session reports a stream.
    pub fn present_fps(&self) -> f32 {
        self.stream
            .as_ref()
            .map_or(FALLBACK_PRESENT_FPS, |stream| stream.fps as f32)
    }

    /// How the latest swap ended, when it ended without happening: the server's `last_swap`, or
    /// an older server's `state_detail` (`legacy_lifecycle`). A view asks this, never the text.
    pub fn swap_refusal(&self) -> Option<super::SwapRefusal> {
        match &self.progress.lifecycle {
            Some(lifecycle) => lifecycle.swap_refusal(),
            None => super::legacy_lifecycle::swap_refusal(self.state_detail.as_deref()),
        }
    }
}

/// What a shell does when its player becomes signed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterSignIn {
    /// `PlayerAction::LoadLibrary`.
    LoadLibrary,
    /// The capability report, with what the shell measures of its device.
    ReportCapabilities,
}

/// Watches published states for the signed-in edge. Both steps are queued ahead of any launch the
/// person can click: the library first, then the capability report.
#[derive(Debug, Default)]
pub struct SignInEdge {
    signed_in: bool,
}

impl SignInEdge {
    /// The steps to run for `state`, in order: both on the edge into signed in, none otherwise.
    pub fn observe(&mut self, state: &PlayerState) -> &'static [AfterSignIn] {
        let signed_in = matches!(state.authentication, AuthenticationState::SignedIn { .. });
        let edge = signed_in && !self.signed_in;
        self.signed_in = signed_in;
        if edge {
            &[AfterSignIn::LoadLibrary, AfterSignIn::ReportCapabilities]
        } else {
            &[]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::{Account, PlaybackPhase, TokenExpiry};

    /// A session can start only with an engine and something to decode: a build without an
    /// engine (iOS and tvOS today) cannot, whatever its device reports, and neither can an engine
    /// with no decoder.
    #[test]
    fn a_session_needs_an_engine_and_a_decoder() {
        let none = CodecMap {
            h264: false,
            hevc: false,
            av1: false,
            vp9: false,
        };
        let h264 = CodecMap { h264: true, ..none };
        let hevc_only = CodecMap { hevc: true, ..none };
        assert!(can_start_sessions(true, h264));
        assert!(can_start_sessions(true, hevc_only));
        assert!(!can_start_sessions(false, h264), "no engine");
        assert!(!can_start_sessions(true, none), "nothing to decode");
        assert!(!can_start_sessions(false, none));
    }

    fn signed_in() -> PlayerState {
        PlayerState {
            authentication: AuthenticationState::SignedIn {
                account: Account {
                    id: uuid::Uuid::nil(),
                    email: "alex@example.com".into(),
                    username: "alex".into(),
                },
                expires_at_unix_ms: None,
                expiry: TokenExpiry::Fresh,
            },
            ..PlayerState::default()
        }
    }

    #[test]
    fn signing_in_loads_the_library_then_reports_capabilities_once() {
        let mut edge = SignInEdge::default();
        assert!(edge.observe(&PlayerState::default()).is_empty());
        assert_eq!(
            edge.observe(&signed_in()),
            [AfterSignIn::LoadLibrary, AfterSignIn::ReportCapabilities]
        );
        assert!(
            edge.observe(&signed_in()).is_empty(),
            "again while signed in"
        );
        assert!(edge.observe(&PlayerState::default()).is_empty());
        assert_eq!(edge.observe(&signed_in()).len(), 2, "a second sign-in");
    }

    #[test]
    fn an_ended_session_is_not_on_screen_and_the_rate_falls_back_to_60() {
        let session = |phase| crate::player::ActiveSession {
            phase,
            ..sample_session()
        };
        let mut state = PlayerState {
            session: Some(session(PlaybackPhase::Playing)),
            ..PlayerState::default()
        };
        assert!(state.session_on_screen().is_some());
        assert_eq!(
            state.session_on_screen().map(ActiveSession::present_fps),
            Some(60.0)
        );
        state.session = Some(session(PlaybackPhase::Stopped));
        assert!(state.session_on_screen().is_none());
        state.session = None;
        assert!(state.session_on_screen().is_none());
    }

    /// #332: the screen a state calls for. A session on screen wins; an ended one does not show;
    /// otherwise signed in is the frame, and anything else (signing in too) the sign-in form.
    #[test]
    fn the_screen_follows_the_session_then_the_sign_in() {
        let mut state = PlayerState::default();
        assert_eq!(state.screen(), PlayerScreen::SignIn);
        state.authentication = AuthenticationState::SigningIn;
        assert_eq!(state.screen(), PlayerScreen::SignIn);
        state = signed_in();
        assert_eq!(state.screen(), PlayerScreen::SignedIn);
        state.session = Some(ActiveSession {
            phase: PlaybackPhase::Connecting,
            ..sample_session()
        });
        assert!(matches!(state.screen(), PlayerScreen::Session(session)
            if session.phase == PlaybackPhase::Connecting));
        state.session = Some(ActiveSession {
            phase: PlaybackPhase::Stopped,
            ..sample_session()
        });
        assert_eq!(state.screen(), PlayerScreen::SignedIn, "an ended session");
    }

    /// A signed-in player is always told to stop: a launch dispatched a moment ago is in no
    /// snapshot yet, and its session would outlive the foreground. Only a player that cannot have
    /// launched anything (signed out, no session) is left alone.
    #[test]
    fn leaving_the_foreground_stops_whatever_a_snapshot_cannot_show() {
        let mut state = PlayerState {
            session: Some(ActiveSession {
                phase: PlaybackPhase::Playing,
                ..sample_session()
            }),
            ..signed_in()
        };
        assert!(matches!(
            state.leaving_foreground(),
            Some(PlayerAction::Stop)
        ));
        state.session = Some(ActiveSession {
            phase: PlaybackPhase::Launching,
            ..sample_session()
        });
        assert!(
            matches!(state.leaving_foreground(), Some(PlayerAction::Stop)),
            "a launch published as in flight"
        );
        state.session = Some(ActiveSession {
            phase: PlaybackPhase::Stopped,
            ..sample_session()
        });
        assert!(
            matches!(state.leaving_foreground(), Some(PlayerAction::Stop)),
            "an ended session may still owe its release"
        );
        state.session = None;
        assert!(
            matches!(state.leaving_foreground(), Some(PlayerAction::Stop)),
            "the library: a launch may be in flight, unpublished"
        );
        assert!(
            PlayerState::default().leaving_foreground().is_none(),
            "signed out: nothing can have been launched"
        );
    }

    #[test]
    fn the_rate_is_the_streams_once_it_is_known() {
        let mut session = sample_session();
        session.stream = Some(crate::player::StreamDescription {
            fps: 120,
            ..sample_stream()
        });
        assert_eq!(session.present_fps(), 120.0);
    }

    fn phased(phase: PlaybackPhase) -> ActiveSession {
        ActiveSession {
            id: Some(uuid::Uuid::from_u128(7)),
            phase,
            ..sample_session()
        }
    }

    /// #330: pacing is armed at the first tick after the layer attaches, long before `Playing`,
    /// and armed again once per phase (the engine drops it until it has a session, and a reattach
    /// starts unpaced), never on every tick.
    #[test]
    fn pacing_is_armed_before_playing_and_once_per_phase() {
        let mut arm = PacingArm::default();
        assert!(!arm.armed());
        assert!(
            tick(&mut arm, &phased(PlaybackPhase::Connecting)),
            "first tick"
        );
        assert!(arm.armed());
        assert!(
            !tick(&mut arm, &phased(PlaybackPhase::Connecting)),
            "same phase"
        );
        assert!(tick(&mut arm, &phased(PlaybackPhase::WaitingForFirstFrame)));
        assert!(tick(&mut arm, &phased(PlaybackPhase::Playing)));
        assert!(!tick(&mut arm, &phased(PlaybackPhase::Playing)));
        assert!(tick(&mut arm, &phased(PlaybackPhase::Reattaching)));
        assert!(
            tick(&mut arm, &phased(PlaybackPhase::Playing)),
            "a reattach starts unpaced"
        );
        let other = ActiveSession {
            id: Some(uuid::Uuid::from_u128(8)),
            ..phased(PlaybackPhase::Playing)
        };
        assert!(tick(&mut arm, &other), "a new session");
        assert!(arm.disarm());
        assert!(!arm.disarm(), "already off");
        assert!(
            tick(&mut arm, &other),
            "armed again after the link restarts"
        );
        // A recovery reattach that lands within one phase still re-arms (#368 review).
        let mut reattached = other.clone();
        reattached.progress.attaches += 1;
        assert!(tick(&mut arm, &reattached), "a new engine attach");
        assert!(!tick(&mut arm, &reattached));
    }

    fn tick(arm: &mut PacingArm, session: &ActiveSession) -> bool {
        arm.on_tick(PacingKey::from(session), || Ok::<(), ()>(()))
            .expect("arming succeeds")
    }

    /// A refused arm is not remembered: the next tick tries again, and only a success counts
    /// towards turning pacing off at the end.
    #[test]
    fn a_refused_arm_is_retried_on_the_next_tick() {
        let mut arm = PacingArm::default();
        let key = PacingKey::from(&phased(PlaybackPhase::Connecting));
        assert_eq!(arm.on_tick(key, || Err("busy")), Err("busy"));
        assert!(!arm.armed());
        assert!(!arm.disarm(), "never turned on");
        assert_eq!(arm.on_tick(key, || Err("busy")), Err("busy"), "retried");
        assert_eq!(arm.on_tick(key, || Ok::<(), &str>(())), Ok(true));
        assert_eq!(arm.on_tick(key, || Err("unused")), Ok(false), "armed");
        let next = PacingKey::from(&phased(PlaybackPhase::Playing));
        assert_eq!(arm.on_tick(next, || Err("busy")), Err("busy"));
        assert!(arm.disarm(), "turned on earlier, so turned off");
    }

    /// `QUASAR_PRESENT_PACING` / `QUASAR_PRESENT_FPS`, as the macOS shell reads them.
    #[test]
    fn the_pacing_overrides_follow_the_macos_shell() {
        let playing = phased(PlaybackPhase::Playing);
        let default = PresentPacing::from_overrides(None, None);
        assert_eq!(default, PresentPacing::default());
        assert_eq!(default.link_fps(&playing), Some(FALLBACK_PRESENT_FPS));
        let off = PresentPacing::from_overrides(Some("off"), Some("120"));
        assert!(!off.enabled);
        assert_eq!(off.link_fps(&playing), None, "free-running: no link");
        let pinned = PresentPacing::from_overrides(Some("on"), Some(" 120 "));
        assert!(pinned.enabled);
        assert_eq!(pinned.link_fps(&playing), Some(120.0));
        for edge in ["1", "480"] {
            assert!(
                PresentPacing::from_overrides(None, Some(edge))
                    .fps_override
                    .is_some(),
                "{edge}"
            );
        }
        for junk in ["", "fast", "0", "0.5", "-30", "481", "1000", "NaN", "inf"] {
            assert_eq!(
                PresentPacing::from_overrides(None, Some(junk)).fps_override,
                None,
                "{junk:?}"
            );
        }
    }

    fn sample_session() -> ActiveSession {
        ActiveSession {
            id: None,
            app_id: uuid::Uuid::nil(),
            phase: PlaybackPhase::Launching,
            server_state: None,
            stream: None,
            state_detail: None,
            reconnect_attempt: 0,
            next_attempt_at_ms: None,
            recovery: Default::default(),
            microphone: false,
            stream_health: crate::stream_health::StreamHealth::default(),
            background_media_active: false,
            audio_output: None,
            microphone_available: true,
            progress: Default::default(),
            decoded_codec: None,
            transport_fallback: None,
            swap_target: None,
            started_at_unix_ms: None,
        }
    }

    fn sample_stream() -> crate::player::StreamDescription {
        crate::player::StreamDescription {
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 15000,
            codec: None,
            microphone_granted: false,
            rungs: Vec::new(),
            external_resize_supported: None,
            external_width: None,
            external_height: None,
            external_owner: None,
            render_width: None,
            render_height: None,
            ui_scale: None,
            playout0_ms: None,
        }
    }
}
