//! What is said after a sign-out that the server did not confirm.
//!
//! A sign-out takes effect on this device whatever the server does: the token is forgotten and the
//! account state cleared ([`Player::sign_out`]). Whether the server ended the sign-in too is
//! another matter, and only the revoke's own answer says so. The person is told what is known of
//! it, in words for them; the log gets the kind of failure and the status, never the transport's
//! or the server's own text. Nothing is sent again: a sign-in the server keeps ends when it
//! expires, or when the password is changed, which revokes every token.
//!
//! It is also the one thing said. Every other problem belongs to the sign-in that has ended, and
//! goes with it, except that this build is too old for the server: that is true for the next
//! sign-in too, and no notice replaces it.

use super::{ControlFailure, Player, PlayerProblem, ProblemKind};
use crate::control::exchange::Sent;
use crate::control::RevokeError;
use crate::diagnostics::LogLevel;
use crate::failure_cause::{RequestCause, TransportCause};
use crate::log_text::LogText;

/// The request never reached the server, so the sign-in there is as it was.
const NOT_SENT: &str = "You are signed out here. The server could not be reached, so it keeps \
     this sign-in until it expires. To end it at once, change your password.";

/// The request was sent, or may have been, and no answer came: the server may have ended the
/// sign-in or not. A browser never knows more than this about a request that failed.
const UNANSWERED: &str = "You are signed out here. The server did not answer, so it may keep this \
     sign-in until it expires. To be sure that it ends, change your password.";

/// The server, or something in front of it, answered with an error. That is no word that the
/// sign-in ended, and none that it did not.
const REFUSED: &str = "You are signed out here. The server answered with an error, so it may keep \
     this sign-in until it expires. To be sure that it ends, change your password.";

/// Why [`super::ControlPlane::sign_out`] has no word from the server that the token is revoked.
/// The adapter holds no token afterwards all the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignOutFailure {
    /// The request certainly never reached the server.
    NotSent(TransportCause),
    /// No answer came, and the request may have reached the server.
    Unanswered(TransportCause),
    /// The server answered with an error.
    Refused {
        /// What the log says of it.
        answer: RequestCause,
        failure: ControlFailure,
    },
}

impl From<RevokeError> for SignOutFailure {
    fn from(error: RevokeError) -> Self {
        match error {
            RevokeError::Unanswered(silent) => match silent.sent {
                Sent::No => SignOutFailure::NotSent(silent.cause),
                Sent::Maybe => SignOutFailure::Unanswered(silent.cause),
            },
            RevokeError::Refused(error) => SignOutFailure::Refused {
                answer: error.cause(),
                failure: super::map_api_error(error),
            },
        }
    }
}

impl SignOutFailure {
    /// The line for the log and the diagnostics: the kind of failure and the status only.
    fn log(&self) -> LogText {
        const UNCONFIRMED: &str = "player: the server did not confirm the sign-out: ";
        let no_answer = |sent, cause| RequestCause::NoAnswer { sent, cause };
        let answer = match self {
            SignOutFailure::NotSent(cause) => no_answer(Sent::No, *cause),
            SignOutFailure::Unanswered(cause) => no_answer(Sent::Maybe, *cause),
            SignOutFailure::Refused { answer, .. } => *answer,
        };
        LogText::of(&[&UNCONFIRMED, &answer])
    }
}

impl Player {
    /// The sign-out is carried out: what is said about the sign-in that ends has had its time,
    /// what its teardown raised included, and only its kind is logged. An update that the server
    /// requires stays: it stands in the way of the next sign-in as well.
    pub(super) fn end_problem_with_the_sign_in(&mut self) {
        if self.update_required() {
            return;
        }
        if let Some(problem) = self.state.problem.take() {
            self.log_at_sign_out(LogText::of(&[
                &"player: a problem ended with the sign-out: ",
                &problem.kind,
            ]));
        }
        self.host_lost_problem = None;
        self.transient_problem = None;
    }

    /// The server did not acknowledge the session's release before the token went. No other
    /// attempt can be made, and a person who has signed out can do nothing about it: a line for
    /// the log. The adapter has logged what the server answered.
    pub(super) fn log_release_left_at_sign_out(&mut self) {
        self.log_at_sign_out(LogText::of(&[
            &"player: signed out with the end of a session not confirmed, attempts: ",
            &self.stop_attempts,
        ]));
    }

    /// The server did not confirm the sign-out: log why, and tell the person what is known. The
    /// notice is the player's problem like any other: the next sign-in clears it, and another
    /// server is another player.
    pub(super) fn note_unconfirmed_sign_out(&mut self, failure: SignOutFailure) {
        self.log_at_sign_out(failure.log());
        if self.update_required() {
            return;
        }
        let notice = match failure {
            SignOutFailure::NotSent(_) => NOT_SENT,
            SignOutFailure::Unanswered(_) => UNANSWERED,
            SignOutFailure::Refused { failure, .. } => match failure {
                // The server says that the sign-in is no longer valid, which is what a sign-out
                // is for: nothing to tell.
                ControlFailure::Authentication => return,
                // The version gate refuses the next sign-in too: updating comes first.
                gated @ ControlFailure::Incompatible { .. } => {
                    return self.record_control_failure(gated);
                }
                _ => REFUSED,
            },
        };
        self.set_problem(PlayerProblem::new(ProblemKind::Control, notice, false));
    }

    /// The problem shown says that this build must be updated.
    fn update_required(&self) -> bool {
        self.state
            .problem
            .as_ref()
            .is_some_and(|problem| problem.kind == ProblemKind::Compatibility)
    }

    fn log_at_sign_out(&mut self, line: LogText) {
        crate::log_line!("{line}");
        self.diagnostics.record_log(LogLevel::Warning, line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::exchange::{Exchange, XhrOutcome};
    use crate::control::{
        ApiError, ClientConfig, CredentialTransport, HttpRequest, HttpResponse, HttpTransport,
    };
    use crate::failure_cause::CertificateReason;
    use crate::media_candidate::{
        CandidateConfig, CandidateRuntime, NativeSurface, NoMediaEngine, SystemMeasurementClock,
    };
    use crate::player::{AuthenticationState, PlayerAction, PlayerState};
    use crate::sync::Mutex;
    use std::sync::Arc;

    const TOKEN: &str = "stored-token";
    const EMAIL: &str = "p@example.com";

    /// A server that signs in whoever asks, and answers the revoke with what the test says.
    #[derive(Clone)]
    struct Server {
        revoke: Exchange,
        asked: Arc<Mutex<Vec<String>>>,
    }

    impl HttpTransport for Server {
        fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
            match self.exchange(request) {
                Exchange::Answered(answered) => Ok(answered.response),
                Exchange::Unanswered(silent) => Err(ApiError::Transport(silent.into())),
            }
        }
        fn exchange(&self, request: HttpRequest) -> Exchange {
            let route = format!("{} {}", request.method.as_str(), request.path);
            self.asked.lock().unwrap().push(route.clone());
            let user = serde_json::json!({
                "id": "11111111-1111-1111-1111-111111111111",
                "email": EMAIL, "username": "p", "role": "user"
            });
            let body = match route.as_str() {
                "GET /v1/me" => serde_json::json!({ "user": user }),
                "POST /v1/auth/login" => serde_json::json!({
                    "access_token": TOKEN, "token_type": "Bearer",
                    "expires_at": "2099-06-02T12:00:00Z", "user": user
                }),
                "POST /v1/auth/logout" => return self.revoke.clone(),
                other => panic!("not asked for in these tests: {other}"),
            };
            Exchange::read(HttpResponse::new(200, serde_json::to_vec(&body).unwrap()))
        }
    }

    fn answered(status: u16, code: &str) -> Exchange {
        let body = serde_json::json!({ "error": { "code": code, "message": "server words" } });
        Exchange::read(HttpResponse::new(
            status,
            serde_json::to_vec(&body).unwrap(),
        ))
    }

    /// A player over core's real client, signed in on a stored token, and its server.
    fn signed_in(revoke: Exchange) -> (Player, Server) {
        let server = Server {
            revoke,
            asked: Arc::default(),
        };
        let client = crate::control::Client::new(
            server.clone(),
            ClientConfig::new(),
            CredentialTransport::from_base_url("https://quasar.example"),
        );
        let runtime = CandidateRuntime {
            surface: NativeSurface::headless(1, 1),
            clock: Arc::new(SystemMeasurementClock::new()),
            config: CandidateConfig::default(),
        };
        let mut player = Player::new(Box::new(client), Box::new(NoMediaEngine), runtime);
        restore(&mut player);
        (player, server)
    }

    fn restore(player: &mut Player) -> PlayerState {
        let state = player.dispatch(PlayerAction::RestoreSession {
            access_token: TOKEN.into(),
            expires_at_unix_ms: None,
        });
        assert!(state.authentication.is_signed_in());
        state
    }

    /// Sign out with the revoke ending as `revoke`: what the form then says.
    fn said_after(revoke: Exchange) -> Option<String> {
        let (mut player, server) = signed_in(revoke);
        let state = player.dispatch(PlayerAction::SignOut);
        // The local half is the same every time.
        assert_eq!(state.authentication, AuthenticationState::SignedOut);
        assert!(player.session_token().is_none(), "the token is forgotten");
        let revokes = server
            .asked
            .lock()
            .unwrap()
            .iter()
            .filter(|route| *route == "POST /v1/auth/logout")
            .count();
        assert_eq!(revokes, 1, "asked once, and not again");
        state.problem.map(|problem| problem.message)
    }

    /// Each ending of the revoke, and no more said than it tells.
    #[test]
    fn the_notice_says_what_is_known_of_the_sign_in_on_the_server() {
        let silent =
            |sent, cause: TransportCause| Exchange::silent(sent, cause, "tcp connect error");
        let expired = TransportCause::Certificate(CertificateReason::Expired);
        let threw = |name: &str| {
            XhrOutcome::Threw {
                name: Some(name.into()),
                message: "Failed to execute 'send' on 'XMLHttpRequest'".into(),
            }
            .exchange()
        };
        for (revoke, said) in [
            // Certainly not sent: the server keeps the sign-in.
            (
                silent(Sent::No, TransportCause::Unreachable),
                Some(NOT_SENT),
            ),
            (silent(Sent::No, expired), Some(NOT_SENT)),
            // Perhaps sent: a timeout, and every failure in a browser.
            (
                silent(Sent::Maybe, TransportCause::Timeout),
                Some(UNANSWERED),
            ),
            (threw("NetworkError"), Some(UNANSWERED)),
            (threw("TimeoutError"), Some(UNANSWERED)),
            // Answered with an error.
            (answered(500, "internal"), Some(REFUSED)),
            (answered(429, "rate_limited"), Some(REFUSED)),
            (answered(403, "forbidden"), Some(REFUSED)),
            (answered(404, "not_found"), Some(REFUSED)),
            // The sign-in is over on the server: revoked now, or not valid any more.
            (Exchange::read(HttpResponse::new(204, Vec::new())), None),
            (
                Exchange::body_lost(204, Vec::new(), "connection reset"),
                None,
            ),
            (answered(401, "unauthorized"), None),
        ] {
            assert_eq!(said_after(revoke.clone()).as_deref(), said, "{revoke:?}");
        }
    }

    /// The approved words, and what each of the others must not claim.
    #[test]
    fn the_words() {
        assert_eq!(
            NOT_SENT,
            "You are signed out here. The server could not be reached, so it keeps this sign-in \
             until it expires. To end it at once, change your password."
        );
        for unsure in [UNANSWERED, REFUSED] {
            assert!(unsure.contains("it may keep this sign-in"), "{unsure}");
            assert!(!unsure.contains("could not be reached"), "{unsure}");
        }
        for words in [NOT_SENT, UNANSWERED, REFUSED] {
            assert!(words.starts_with("You are signed out here. "), "{words}");
            assert!(words.ends_with("change your password."), "{words}");
        }
    }

    /// A build the server no longer serves is told to update, as from every other request.
    #[test]
    fn the_version_gate_is_still_what_a_gated_sign_out_shows() {
        let (mut player, _) = signed_in(answered(426, "client_too_old"));
        let state = player.dispatch(PlayerAction::SignOut);
        assert_eq!(state.authentication, AuthenticationState::SignedOut);
        assert_eq!(
            state.problem.map(|problem| problem.kind),
            Some(ProblemKind::Compatibility)
        );
    }

    /// A sign-in the server had already called invalid: signing out of it leaves nothing said.
    #[test]
    fn a_dead_sign_in_leaves_nothing_said_once_signed_out() {
        let (mut player, _) = signed_in(answered(401, "unauthorized"));
        player.record_control_failure(ControlFailure::Authentication);
        assert!(player.state().problem.is_some());
        let state = player.dispatch(PlayerAction::SignOut);
        assert_eq!(state.problem, None);
    }

    /// The notice stays through the app's own requests and the heartbeat, and is gone with the
    /// next sign-in. A sign-out after that one that the server confirms says nothing.
    #[test]
    fn the_notice_ends_with_the_next_sign_in() {
        let lost = Exchange::silent(Sent::No, TransportCause::Unreachable, "offline");
        let (mut player, _) = signed_in(lost.clone());
        let said = player.dispatch(PlayerAction::SignOut).problem;
        assert_eq!(said.as_ref().map(|p| p.message.as_str()), Some(NOT_SENT));
        for quiet in [
            PlayerAction::Account(crate::player::AccountAction::KeepSteamWarm { now_unix_ms: 1 }),
            PlayerAction::LoadLibrary { now_unix_ms: 1 },
            PlayerAction::Synchronize {
                now_monotonic_ms: 1_000,
                now_unix_ms: 1_000,
            },
        ] {
            assert_eq!(player.dispatch(quiet).problem, said);
        }
        assert_eq!(restore(&mut player).problem, None, "a stored sign-in");

        let (mut player, _) = signed_in(lost);
        player.dispatch(PlayerAction::SignOut);
        let state = player.dispatch(PlayerAction::SignIn {
            email: EMAIL.into(),
            password: "a password".into(),
        });
        assert!(state.authentication.is_signed_in());
        assert_eq!(state.problem, None, "a typed one");
    }

    /// The log and the diagnostics get the kind of failure and the status, and nothing a
    /// transport or a server wrote: no address, no certificate's name, no token, no error code.
    #[test]
    fn the_log_gets_the_kind_and_the_status_and_no_text_from_outside() {
        let raw = format!(
            "https://quasar.example/v1/auth/logout: certificate not valid for nas.lan \
             (Authorization: Bearer {TOKEN})"
        );
        let silent = |sent, cause: TransportCause| Exchange::silent(sent, cause, raw.as_str());
        for (revoke, logged) in [
            (
                silent(
                    Sent::No,
                    TransportCause::Certificate(CertificateReason::WrongName),
                ),
                "not sent (certificate: issued for another name)",
            ),
            (
                silent(Sent::No, TransportCause::Unreachable),
                "not sent (unreachable)",
            ),
            (
                silent(Sent::Maybe, TransportCause::Timeout),
                "no answer (timeout)",
            ),
            (answered(503, "some_code"), "answered 503"),
            (answered(400, "some_code"), "answered 400"),
            (answered(409, "some_code"), "answered 409"),
            (answered(401, "some_code"), "answered 401"),
            (answered(426, "some_code"), "answered 426"),
        ] {
            let (mut player, _) = signed_in(revoke);
            player.dispatch(PlayerAction::SignOut);
            player.dispatch(PlayerAction::BuildDiagnostics);
            let bundle = &player.diagnostics().expect("a bundle").json;
            let line = format!("player: the server did not confirm the sign-out: {logged}\"");
            assert!(bundle.contains(&line), "{logged}: {bundle}");
            for outside in [
                "quasar.example",
                "nas.lan",
                TOKEN,
                "some_code",
                "server words",
            ] {
                assert!(!bundle.contains(outside), "{logged}, {outside}: {bundle}");
            }
        }
    }
}
