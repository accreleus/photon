//! Building a [`Player`] for one server — the assembly every shell used to write by hand.
//!
//! The shells each built the same five things in their own words: a control client bound to the server's credential decision, a candidate
//! runtime carrying the server's trust policy and a placeholder surface, a per-process retry
//! jitter seed, and (on Apple) the surface-attach wait. [`build_player`] is that assembly once, so
//! the next shell calls it instead of writing a third copy.
//!
//! What a caller still decides, because it differs by shell and is not policy: the transport (an
//! `HttpTransport` over whatever HTTP stack the shell has, or `control_http::ControlTransport`
//! with the `http-client` feature), the media candidate, and whether the shell will supply a real
//! presentation surface after construction ([`PlayerSetup::expect_shell_surface`]).

use std::sync::Arc;

use crate::control::{
    Client as ControlClient, ClientConfig, CredentialTransport, HttpTransport, TransportBaseUrl,
};
use crate::media_candidate::{
    CandidateConfig, CandidateRuntime, MediaCandidate, NativeSurface, SystemMeasurementClock,
    TrustPolicy,
};
use crate::player::Player;

/// Everything about one server a player is built from.
#[derive(Debug, Clone)]
pub struct PlayerSetup {
    /// The server's base URL exactly as the player stored it. Bound to the base URL the
    /// transport reports for itself ([`TransportBaseUrl`]) by [`CredentialTransport::bound`]:
    /// credentials go out only when both name the same `https://` origin (amendment 50, ACC-128,
    /// ACC-131). There is deliberately no field for the transport's base URL: a caller-supplied
    /// copy could disagree with the transport that actually carries the request.
    pub server_url: String,
    /// This device's stable key: binds a minted token to the device and names the capability
    /// report. Without one the capability report is refused (`ControlFailure::NoDeviceKey`).
    pub device_key: Option<String>,
    /// The server's transport trust: the pin and the LAN acknowledgement. The engine's signaling
    /// socket is configured from this same value, so both halves of the connection agree (#102).
    pub trust: TrustPolicy,
    /// `true` when the shell will hand over its real surface after construction (a
    /// `CAMetalLayer`), so a launch waits briefly for it instead of attaching headless. See
    /// [`Player::expect_shell_surface`]; a harness or a shell whose surface is final at
    /// construction leaves it `false`.
    pub expect_shell_surface: bool,
}

/// Build the [`Player`] for one server.
///
/// The candidate is configured lazily on first attach, so this never touches the GPU or the
/// network. The transport is asked for its base URL once, here.
pub fn build_player<T>(
    transport: T,
    setup: PlayerSetup,
    candidate: Box<dyn MediaCandidate>,
) -> Player
where
    T: HttpTransport + TransportBaseUrl + Send + 'static,
{
    let mut config = ClientConfig::new();
    let has_device_key = setup.device_key.is_some();
    config.device_key = setup.device_key;
    let transport_base = transport.transport_base_url();
    let credentials = CredentialTransport::bound(&setup.server_url, &transport_base);
    let control = ControlClient::new(transport, config, credentials);
    let runtime = CandidateRuntime {
        // A headless placeholder. A shell with a real surface replaces it through
        // `Player::attach_surface`; `expect_shell_surface` keeps a launch from attaching against
        // it before the shell has had the chance.
        surface: NativeSurface::headless(1, 1),
        clock: Arc::new(SystemMeasurementClock::new()),
        config: CandidateConfig {
            // One player per server, so the server's trust belongs here rather than on each
            // session (#102).
            trust: setup.trust,
            ..CandidateConfig::default()
        },
    };
    let player = Player::new(Box::new(control), candidate, runtime)
        .with_retry_jitter(process_jitter_seed())
        .with_server_base_url(transport_base)
        .with_device_key_present(has_device_key);
    if setup.expect_shell_surface {
        player.expect_shell_surface()
    } else {
        player
    }
}

/// The media engine this build has for its platform: GStreamer on macOS, iOS and tvOS with
/// `gstreamer-macos`, on Linux with `gstreamer-linux` and on Android with `gstreamer-android`,
/// otherwise
/// [`crate::media_candidate::NoMediaEngine`], which fails an attach terminally rather than leaving
/// a launch looking like a stream that never starts.
#[cfg(any(
    all(
        any(target_os = "macos", target_os = "ios", target_os = "tvos"),
        feature = "gstreamer-macos"
    ),
    all(target_os = "android", feature = "gstreamer-android"),
    all(target_os = "linux", feature = "gstreamer-linux")
))]
pub fn platform_candidate() -> Box<dyn MediaCandidate> {
    Box::new(crate::media_gstreamer::GstreamerCandidate::new())
}

/// The media engine this build has for its platform. See the GStreamer variant.
#[cfg(not(any(
    all(
        any(target_os = "macos", target_os = "ios", target_os = "tvos"),
        feature = "gstreamer-macos"
    ),
    all(target_os = "android", feature = "gstreamer-android"),
    all(target_os = "linux", feature = "gstreamer-linux")
)))]
pub fn platform_candidate() -> Box<dyn MediaCandidate> {
    Box::new(crate::media_candidate::NoMediaEngine)
}

/// Whether this build links a media engine for its platform: `false` exactly when
/// [`platform_candidate`] is [`crate::media_candidate::NoMediaEngine`] (iOS and tvOS when the
/// shell links core without `gstreamer-macos`, Linux without `gstreamer-linux`, Android without
/// `gstreamer-android`). One input of
/// [`crate::player::can_start_sessions`].
pub const fn platform_has_media_engine() -> bool {
    cfg!(any(
        all(
            any(target_os = "macos", target_os = "ios", target_os = "tvos"),
            feature = "gstreamer-macos"
        ),
        all(target_os = "android", feature = "gstreamer-android"),
        all(target_os = "linux", feature = "gstreamer-linux")
    ))
}

/// Per-process jitter seed, so clients refused together do not retry together.
fn process_jitter_seed() -> u64 {
    crate::timing::SystemTime::now()
        .duration_since(crate::timing::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or(0)
        ^ u64::from(crate::thread::process_id())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::Mutex;

    /// The engine flag says what the candidate is: absent exactly when it is `NoMediaEngine`.
    #[test]
    fn the_engine_flag_matches_the_platform_candidate() {
        let no_engine =
            platform_candidate().identity() == crate::media_candidate::NoMediaEngine.identity();
        assert_eq!(platform_has_media_engine(), !no_engine);
    }
    use crate::control::{ApiError, HttpRequest, HttpResponse, TransportError};
    use crate::media_candidate::NoMediaEngine;
    use crate::player::{
        ActiveSession, PlaybackPhase, PlayerAction, PlayerState, ProblemKind,
        IDLE_HEARTBEAT_INTERVAL, SESSION_HEARTBEAT_INTERVAL,
    };

    /// Records every path it is asked for and answers nothing. Reports `base` as its own base
    /// URL.
    #[derive(Clone)]
    struct Recorder(Arc<Mutex<Vec<String>>>, String);

    impl Recorder {
        fn at(base: &str) -> Self {
            Recorder(Arc::default(), base.into())
        }
    }

    impl HttpTransport for Recorder {
        fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
            self.0.lock().unwrap().push(request.path);
            Err(ApiError::Transport(TransportError::words_only(
                "recorder: no server",
            )))
        }
        fn exchange(
            &self,
            request: crate::control::HttpRequest,
        ) -> crate::control::exchange::Exchange {
            crate::control::exchange::Exchange::from_executed(self.execute(request))
        }
    }

    impl TransportBaseUrl for Recorder {
        fn transport_base_url(&self) -> String {
            self.1.clone()
        }
    }

    fn setup(server_url: &str) -> PlayerSetup {
        PlayerSetup {
            server_url: server_url.into(),
            device_key: Some("device-1".into()),
            trust: TrustPolicy::system_roots_only(),
            expect_shell_surface: true,
        }
    }

    fn sign_in(player: &mut Player) -> PlayerState {
        player.dispatch(PlayerAction::SignIn {
            email: "a@b.c".into(),
            password: "pw".into(),
        })
    }

    /// A `SignIn` dropped because shutdown has begun still has its password wiped, and nothing
    /// is sent.
    #[test]
    fn a_sign_in_dropped_at_shutdown_still_wipes_its_password() {
        let recorder = Recorder::at("https://nas.lan:8443");
        let mut player = build_player(
            recorder.clone(),
            setup("https://nas.lan:8443"),
            Box::new(NoMediaEngine),
        );
        player.cancellation().begin_shutdown();
        let wiped = || crate::player::PASSWORDS_WIPED.with(std::cell::Cell::get);
        let before = wiped();
        sign_in(&mut player);
        assert_eq!(wiped(), before + 1, "the dropped password was not wiped");
        assert!(recorder.0.lock().unwrap().is_empty());
    }

    /// Storage compares a stored secret's origin with this before handing the secret over, so it
    /// must name where requests actually go: the transport's base, never the shell's declaration.
    #[test]
    fn the_player_reports_its_transports_base_as_where_it_sends() {
        let player = build_player(
            Recorder::at("https://nas.lan:8443"),
            setup("https://declared.lan:8443"),
            Box::new(NoMediaEngine),
        );
        assert_eq!(player.server_base_url(), Some("https://nas.lan:8443"));
        assert_eq!(
            crate::storage::SignInPort::server_origin(&player).as_deref(),
            Some("https://nas.lan:8443")
        );
        assert!(crate::storage::SignInPort::has_device_key(&player));
        let mut without = setup("https://nas.lan:8443");
        without.device_key = None;
        let player = build_player(
            Recorder::at("https://nas.lan:8443"),
            without,
            Box::new(NoMediaEngine),
        );
        assert!(!crate::storage::SignInPort::has_device_key(&player));
    }

    #[test]
    fn a_matching_https_pair_sends_the_sign_in() {
        let recorder = Recorder::at("https://nas.lan:8443");
        let mut player = build_player(
            recorder.clone(),
            setup("https://nas.lan:8443"),
            Box::new(NoMediaEngine),
        );
        sign_in(&mut player);
        assert_eq!(*recorder.0.lock().unwrap(), ["/v1/auth/login"]);
    }

    /// The credential decision comes from the transport that will carry the request. A shell
    /// that declares `https://` over a transport whose own base is `http://` gets no credentials
    /// route, whatever it declares.
    #[test]
    fn a_declared_https_server_over_an_http_transport_refuses_the_credentials_route() {
        let recorder = Recorder::at("http://nas.lan:8443");
        let mut player = build_player(
            recorder.clone(),
            setup("https://nas.lan:8443"),
            Box::new(NoMediaEngine),
        );
        let state = sign_in(&mut player);
        assert!(
            recorder.0.lock().unwrap().is_empty(),
            "the password must not leave over the http transport"
        );
        assert_eq!(
            state.problem.map(|problem| problem.kind),
            Some(ProblemKind::HttpsRequired)
        );
    }

    #[test]
    fn credentials_never_leave_for_http_or_a_mismatched_origin() {
        for (declared, base) in [
            ("http://nas.lan:8080", "http://nas.lan:8080"),
            ("https://nas.lan:8443", "http://nas.lan:8443"),
            ("https://nas.lan:8443", "https://other.lan:8443"),
        ] {
            let recorder = Recorder::at(base);
            let mut player =
                build_player(recorder.clone(), setup(declared), Box::new(NoMediaEngine));
            let state = sign_in(&mut player);
            assert!(
                recorder.0.lock().unwrap().is_empty(),
                "{declared} over {base}: no request may be sent"
            );
            assert_eq!(
                state.problem.map(|problem| problem.kind),
                Some(ProblemKind::HttpsRequired),
                "{declared} over {base}"
            );
        }
    }

    #[test]
    fn the_heartbeat_is_fast_only_while_a_session_exists() {
        let player = build_player(
            Recorder::at("https://nas.lan"),
            setup("https://nas.lan"),
            Box::new(NoMediaEngine),
        );
        assert_eq!(player.state().heartbeat_interval(), IDLE_HEARTBEAT_INTERVAL);
        let mut in_session = player.state().clone();
        in_session.session = Some(ActiveSession {
            id: None,
            app_id: uuid::Uuid::nil(),
            // Not live yet: the fast cadence applies to every phase of a session.
            phase: PlaybackPhase::Launching,
            server_state: None,
            stream: None,
            state_detail: None,
            reconnect_attempt: 0,
            next_attempt_at_ms: None,
            recovery: Default::default(),
            microphone: false,
            stream_health: Default::default(),
            background_media_active: false,
            audio_output: None,
            microphone_available: true,
            progress: Default::default(),
            decoded_codec: None,
            transport_fallback: None,
            swap_target: None,
            started_at_unix_ms: None,
        });
        assert_eq!(in_session.heartbeat_interval(), SESSION_HEARTBEAT_INTERVAL);
        assert_eq!(
            IDLE_HEARTBEAT_INTERVAL,
            crate::timing::Duration::from_secs(2)
        );
        assert_eq!(
            SESSION_HEARTBEAT_INTERVAL,
            crate::timing::Duration::from_millis(500)
        );
    }
}
