//! What a control answer means to a launch, per route (ADR-0007 C3 to C5, Q6).
//!
//! Each function reads one [`Exchange`] of one route and gives the machine's own event for it
//! ([`crate::launch_wait::Event`]), so C3's table is in one place and a status becomes an event
//! nowhere else. Pure: no clock, no IO, no player. What a caller must know is passed in: the
//! session the request was about, when it was sent, and what this client knows about a session
//! that may hold the home.
//!
//! - Any HTTP status is contact, and a body lost after it is not silence (C1). Silence says
//!   which request it was, when that was sent and why nobody answered (C2, C3).
//! - Every answer about a session carries the id it was asked for (Q6). A record that names
//!   another session is no answer about this one, so it reads as unreadable, not as the other's.
//! - A session record that could not be read says nothing: [`Event::Stateless`], which has no
//!   retryable or final of its own (C5).
//!
//! Beside the event an answer keeps what the driver needs and the machine does not read: the
//! response's `Date` (the server's clock), the whole session, and a mint's coordinates.
//!
//! The contract puts an `error.code` in every error body, so an error without one is somebody
//! else's word: a proxy's page while the control plane restarts, a captive portal's. It ends
//! nothing. A `404`, a `403` on a read and a `409` on the signaling route say something about the
//! session only with a code, whichever it is; a `5xx` on the launch refuses it only with a code
//! this build knows. A blank code is none.
//!
//! What carries no fence, and so is the driver's to drop when it is late (slice 7): every answer
//! to the `POST` ([`launch`]), every answer to the list ([`list`]), and [`Event::UpdateRequired`]
//! on any route, name no launch; [`Event::Unauthorized`] names a session only on a read or a
//! mint. The machine takes each of them for its own. The driver has one `POST` and one list out
//! at a time: it gives a launch only the answers to requests that this launch made, over the
//! control client and the token it made them with, and drops the others unread.
//!
//! Not wired: nothing calls this until the driver does (slice 7).

use std::collections::BTreeMap;

use serde_json::Value;
use uuid::Uuid;

use crate::api::{
    Session, SessionState, SignalingCoords, Transport as ApiTransport, TransportOptions,
};
use crate::control::exchange::{Answered, Exchange, Sent, Unanswered};
use crate::control::{ApiError, ErrorDetails, LaunchError};
use crate::launch_outcome::{launch_outcome, HomeInUseReason, LaunchRetry};
use crate::launch_wait::{
    Answer, Asked, Attachment, Event, Ms, Record, RecordState, Served, ServerEnd, Silence, Token,
    TokenKind, Versions,
};
use crate::player::ControlFailure;

/// What the player reads while a launch waits for this device's own ended session to let go of
/// the home. The server's own words there can say that the game "is already running": while a
/// session nobody connected to is torn down, an older host's row still reads `running`.
pub const PREVIOUS_SESSION_CLOSING: &str = "The previous session is still shutting down.";

/// One answer: the machine's event, and what came with it that the machine does not read.
#[derive(Debug, Clone)]
pub struct Reply {
    pub event: Event,
    /// The response's `Date`, in Unix ms: the server's clock, not this client's. G2 compares a
    /// session's `created_at` with it.
    pub date_unix_ms: Option<Ms>,
    /// The session the answer carried, whole.
    pub session: Option<Box<ServedSession>>,
    /// What to attach with, from a launch or a mint. The machine keeps the token; the address,
    /// the ICE servers and the certificate hashes are here.
    pub coordinates: Coordinates,
}

/// Where a launch or a mint said to attach.
#[derive(Clone, Default)]
pub struct Coordinates {
    pub signaling: Option<SignalingCoords>,
    pub transport: Option<TransportOptions>,
}

/// Prints neither: both carry a token.
impl std::fmt::Debug for Coordinates {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Coordinates")
            .field("signaling", &self.signaling.is_some())
            .field("transport", &self.transport.is_some())
            .finish()
    }
}

/// `GET /v1/sessions` (P2 and K): the list, or the event that says there is none.
#[derive(Debug, Clone)]
pub enum ListReply {
    /// The sessions, newest first. Which one is the Press's, if any, is the driver's to say
    /// ([`Event::Found`], [`Event::NotFound`]): it holds the Press.
    Listed {
        sessions: Vec<ServedSession>,
        date_unix_ms: Option<Ms>,
    },
    Event(Event),
}

// ---- The session as it is served -------------------------------------------------------------

/// A session body: the generated model, and the signed fields that the pinned contract does not
/// have yet. Each is read when a server sends it and required of none.
#[derive(Debug, Clone)]
pub struct ServedSession {
    pub session: Session,
    pub assign_timeout: AssignTimeout,
    /// The `Idempotency-Key` of the launch that made this session (amendment 120). `None` when
    /// that launch sent none, or the server is from before the amendment.
    pub idempotency_key: Option<String>,
    /// Amendment 121. `None` when the field is not there: a server from before the amendment.
    pub attachment: Option<Attachment>,
}

/// `budgets.assign_timeout_s` (amendment 118).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignTimeout {
    /// The field is not there: a control plane from before the amendment, which will never serve
    /// one.
    Absent,
    /// `null`, or anything that is no positive integer (#240): no bound now. It can still come,
    /// and after an integer it is a withdrawal.
    Null,
    Seconds(u64),
}

impl AssignTimeout {
    fn read(session: &Value) -> AssignTimeout {
        match session.pointer("/budgets/assign_timeout_s") {
            None => AssignTimeout::Absent,
            Some(value) => match value.as_u64() {
                Some(seconds) if seconds > 0 => AssignTimeout::Seconds(seconds),
                _ => AssignTimeout::Null,
            },
        }
    }

    /// The bound, for the machine, to which absent and `null` are the same (D4).
    pub fn seconds(self) -> Option<u64> {
        match self {
            AssignTimeout::Seconds(seconds) => Some(seconds),
            AssignTimeout::Absent | AssignTimeout::Null => None,
        }
    }
}

/// Amendment 121's `attachment`, or `None` when the field is absent. A field that says nothing
/// (`null`, no object, no boolean `attached`) is one the server cannot tell now, and whose device
/// it is means something only while a client is attached.
fn attachment(session: &Value) -> Option<Attachment> {
    let served = session.get("attachment")?;
    let flag = |name: &str| served.get(name).and_then(Value::as_bool);
    let attached = flag("attached");
    Some(Attachment {
        attached,
        this_device: flag("this_device").filter(|_| attached == Some(true)),
    })
}

impl ServedSession {
    /// `None` when the body is no session this build can read.
    pub fn read(body: &Value) -> Option<ServedSession> {
        let session = serde_json::from_value(body.clone()).ok()?;
        Some(ServedSession {
            session,
            assign_timeout: AssignTimeout::read(body),
            idempotency_key: body
                .get("idempotency_key")
                .and_then(Value::as_str)
                .filter(|key| !key.is_empty())
                .map(str::to_owned),
            attachment: attachment(body),
        })
    }

    /// The fields the machine reads. `plays_webtransport` is whether this build does
    /// ([`crate::player::webtransport_playable`]).
    pub fn record(&self, plays_webtransport: bool) -> Record {
        let session = &self.session;
        let state = match session.state {
            SessionState::Pending => RecordState::Pending,
            SessionState::Assigned => RecordState::Assigned,
            SessionState::Starting => RecordState::Starting,
            SessionState::Running => RecordState::Running,
            SessionState::Stopping => RecordState::Stopping,
            SessionState::Stopped => RecordState::Stopped,
            SessionState::Failed => RecordState::Failed,
            SessionState::Unknown(_) => RecordState::Unknown,
        };
        Record {
            id: session.id.to_string(),
            app: session.app_id.to_string(),
            state,
            // Absent is an older server, whose sessions are all WebRTC (amendment 54).
            transport: match &session.transport {
                None | Some(ApiTransport::Webrtc) => Served::WebRtc,
                Some(ApiTransport::Webtransport) => webtransport(plays_webtransport),
                Some(ApiTransport::Unknown(_)) => Served::Unplayable,
            },
            start_timeout_s: session
                .budgets
                .as_ref()
                .and_then(|budgets| budgets.start_timeout_s)
                .map(|seconds| seconds.get()),
            assign_timeout_s: self.assign_timeout.seconds(),
            end: state.is_ended().then(|| ServerEnd {
                end_reason: crate::player::legacy_lifecycle::end_reason_on_the_wire(session),
                failure_code: session
                    .failure_code
                    .clone()
                    .filter(|code| !code.trim().is_empty()),
                message: session.error_message.clone(),
            }),
            attached: self.attachment,
        }
    }
}

fn webtransport(playable: bool) -> Served {
    if playable {
        Served::WebTransport
    } else {
        Served::Unplayable
    }
}

fn record_event(record: Record) -> Event {
    if record.state.is_ended() {
        Event::RecordEnded { record }
    } else if record.state == RecordState::Running {
        Event::RecordRunning { record }
    } else {
        Event::RecordWaiting { record }
    }
}

// ---- The sessions this client knows are ending -----------------------------------------------

/// The sessions this client knows are on their way out. A `409 home_in_use` that names one is
/// waited out, not shown as a refusal (G5): while an older host tears down a session nobody
/// connected to, its row still reads `running`, so the server cannot say it is closing.
///
/// What this client knows can be wrong: a session it gave up may live on under another device.
/// So an entry holds only as long as an ending can take, and [`Self::live`] drops it sooner. Times
/// are the client's wall clock, as [`launch`]'s is, so a sleep counts; an entry from a clock that
/// has since been set back is not used.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EndingSessions(BTreeMap<Uuid, Ending>);

/// A session reads `stopping` for this long at most (amendment 124).
pub const TEARDOWN_MS: Ms = 125_000;
/// The server's idle reap of a session nobody is attached to (amendment 117).
pub const IDLE_REAP_MS: Ms = 120_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ending {
    whose: Whose,
    since_wall_ms: Ms,
    lasts_ms: Ms,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Whose {
    /// This device's: it saw the session end, released it, or gave it up and left it to the
    /// server's idle reap.
    Own,
    /// A read of it said `stopping` or ended; nothing says whose it was.
    Seen,
}

impl EndingSessions {
    /// This device's own session has ended, or its release was asked for.
    pub fn own_ended(&mut self, id: Uuid, now_wall_ms: Ms) {
        self.note(id, Whose::Own, now_wall_ms, TEARDOWN_MS);
    }

    /// This device gave its session up and left it to the idle reap, which comes first.
    pub fn own_left(&mut self, id: Uuid, now_wall_ms: Ms) {
        self.note(id, Whose::Own, now_wall_ms, IDLE_REAP_MS + TEARDOWN_MS);
    }

    /// A read of this session said it is ending. One already known as this device's stays so.
    pub fn seen(&mut self, id: Uuid, now_wall_ms: Ms) {
        let whose = self.0.get(&id).map_or(Whose::Seen, |ending| ending.whose);
        self.note(id, whose, now_wall_ms, TEARDOWN_MS);
    }

    /// It is live after all: a read shows a client attached to it, or this device rejoined it.
    /// A read that says no more than `running` is no such evidence: so does the row of a session
    /// that an older host is tearing down.
    pub fn live(&mut self, id: Uuid) {
        self.0.remove(&id);
    }

    fn note(&mut self, id: Uuid, whose: Whose, now_wall_ms: Ms, lasts_ms: Ms) {
        self.0.retain(|_, ending| ending.holds(now_wall_ms));
        let ending = Ending {
            whose,
            since_wall_ms: now_wall_ms,
            lasts_ms,
        };
        self.0.insert(id, ending);
    }

    fn holder(&self, id: Uuid, now_wall_ms: Ms) -> Option<Whose> {
        self.0
            .get(&id)
            .filter(|ending| ending.holds(now_wall_ms))
            .map(|ending| ending.whose)
    }
}

impl Ending {
    fn holds(&self, now_wall_ms: Ms) -> bool {
        now_wall_ms
            .checked_sub(self.since_wall_ms)
            .is_some_and(|age| age < self.lasts_ms)
    }
}

// ---- The routes ------------------------------------------------------------------------------

/// `POST /v1/sessions`.
///
/// `received_wall_ms` is the client's wall clock when the answer was read; a token's age counts
/// from it (D2), and so does what `ending` still knows.
pub fn launch(
    exchange: &Exchange,
    ending: &EndingSessions,
    plays_webtransport: bool,
    received_wall_ms: Ms,
) -> Reply {
    let answered = match exchange {
        Exchange::Answered(answered) => answered,
        Exchange::Unanswered(silent) => {
            return Reply::bare(match silent.sent {
                Sent::No => Event::LaunchNotSent {
                    cause: silent.cause.silence(),
                },
                Sent::Maybe => Event::LaunchUnknown,
            })
        }
    };
    let details = details(answered);
    if let Some(event) = gate(answered, &details, None) {
        return Reply::to(answered, event);
    }
    let status = answered.response.status;
    if is_success(status) {
        return created(answered, plays_webtransport, received_wall_ms);
    }
    let mut refusal = refusal(status, &details);
    let retryable = match (status, details.code.as_deref()) {
        (409, Some("home_in_use")) => {
            let holder = details
                .session_id
                .and_then(|id| ending.holder(id, received_wall_ms));
            if holder == Some(Whose::Own) {
                refusal.message = Some(PREVIOUS_SESSION_CLOSING.to_owned());
            }
            // Amendment 123: the server sends `Retry-After` here only while the holder is
            // `stopping`. A `reason` this build knows names a live Steam-family session, unless
            // this client knows that the session it names is over; an unknown one is no reason.
            let live = HomeInUseReason::from_wire(details.reason.as_deref()).is_some();
            holder.is_some() || (details.retry_after_secs.is_some() && !live)
        }
        // Amendment 124: the home's last session is over and its host has not finished closing
        // it. No session is named, and it clears by itself. Any other `home_conflict` does not.
        (409, Some("home_conflict")) => details.reason.as_deref() == Some("teardown_pending"),
        (429, _) => true,
        // Not one of the control plane's launch refusals: a proxy's answer, or a fault that may
        // have come after the session was made (amendment 120, "When a key is bound"). It does
        // not say that nothing was launched, so it is looked for (C3).
        (500..=599, _) if LaunchError::from_response(status, &details.code).is_none() => {
            return Reply::to(answered, Event::LaunchUnknown)
        }
        _ => paced(status, &details),
    };
    let event = if retryable {
        Event::LaunchRetryable {
            refusal,
            retry_after_ms: retry_after_ms(&details),
        }
    } else {
        Event::LaunchFinal { refusal }
    };
    Reply::to(answered, event)
}

/// Whether `launch_outcome` retries this typed refusal by itself. Its delays are not used: the
/// waits are the machine's (C3).
fn paced(status: u16, details: &ErrorDetails) -> bool {
    let Some(error) = LaunchError::from_response(status, &details.code) else {
        return false;
    };
    let failure = ControlFailure::from(ApiError::Launch {
        error,
        retry_after_secs: details.retry_after_secs,
        reason: details.reason.clone(),
        message: details.message.clone(),
    });
    launch_outcome(&failure, 0, false, None)
        .is_some_and(|outcome| matches!(outcome.retry, LaunchRetry::After(_)))
}

/// A `2xx` to the `POST`: `201`, or the `200` a repeat with the same key gets, which carries the
/// session alone (amendment 120). The session is all that is required: once it is known, a token
/// that is missing or unreadable is one mint, and losing the session would be a second launch.
fn created(answered: &Answered, plays_webtransport: bool, received_wall_ms: Ms) -> Reply {
    let body = body(answered);
    let Some(served) = body
        .as_ref()
        .and_then(|body| ServedSession::read(body.get("session")?))
    else {
        return Reply::to(answered, Event::LaunchUnknown);
    };
    let coordinates = Coordinates {
        signaling: member(&body, "signaling"),
        transport: member(&body, "transport_options"),
    };
    let mut record = served.record(plays_webtransport);
    // As the player reads it today: options for WebTransport say the session is on it, whatever
    // the record beside them says or leaves out.
    if coordinates.transport.is_some() {
        record.transport = webtransport(plays_webtransport);
    }
    let event = Event::LaunchCreated {
        record,
        signaling: coordinates.token(TokenKind::Signaling, received_wall_ms),
        transport: coordinates.token(TokenKind::Transport, received_wall_ms),
    };
    Reply {
        session: Some(Box::new(served)),
        coordinates,
        ..Reply::to(answered, event)
    }
}

/// `GET /v1/sessions/{id}`, asked for session `id` and sent at `sent_awake_ms`.
pub fn read(exchange: &Exchange, id: Uuid, sent_awake_ms: Ms, plays_webtransport: bool) -> Reply {
    let answered = match exchange {
        Exchange::Answered(answered) => answered,
        Exchange::Unanswered(silent) => return unanswered(id, Asked::Read, sent_awake_ms, silent),
    };
    let details = details(answered);
    if let Some(event) = gate(answered, &details, Some(id)) {
        return Reply::to(answered, event);
    }
    let asked = id.to_string();
    let status = answered.response.status;
    match (status, &details.code) {
        (403, Some(_)) => return Reply::to(answered, Event::PollForbidden { id: asked }),
        (404, Some(_)) => return Reply::to(answered, Event::Gone { id: asked }),
        _ => {}
    }
    let served = is_success(status)
        .then(|| body(answered))
        .flatten()
        .and_then(|body| ServedSession::read(body.get("session")?))
        .filter(|served| served.session.id == id);
    match served {
        Some(served) => Reply {
            event: record_event(served.record(plays_webtransport)),
            session: Some(Box::new(served)),
            ..Reply::to(answered, Event::Stale)
        },
        None => Reply::to(
            answered,
            Event::Stateless {
                id: asked,
                answer: refusal(status, &details),
                retry_after_ms: retry_after_ms(&details),
            },
        ),
    }
}

/// A token route: `POST /v1/sessions/{id}/signaling-token` or `…/transport-token`.
pub fn mint(
    exchange: &Exchange,
    id: Uuid,
    route: TokenKind,
    sent_awake_ms: Ms,
    received_wall_ms: Ms,
) -> Reply {
    let answered = match exchange {
        Exchange::Answered(answered) => answered,
        Exchange::Unanswered(silent) => {
            return unanswered(id, Asked::Mint(route), sent_awake_ms, silent)
        }
    };
    let details = details(answered);
    if let Some(event) = gate(answered, &details, Some(id)) {
        return Reply::to(answered, event);
    }
    let asked = id.to_string();
    let status = answered.response.status;
    if is_success(status) {
        let body = body(answered);
        let coordinates = match route {
            TokenKind::Signaling => Coordinates {
                signaling: member(&body, "signaling"),
                transport: None,
            },
            TokenKind::Transport => Coordinates {
                signaling: None,
                transport: member(&body, "transport_options"),
            },
        };
        if let Some(token) = coordinates.token(route, received_wall_ms) {
            return Reply {
                coordinates,
                ..Reply::to(answered, Event::MintToken { id: asked, token })
            };
        }
        // The lost token is unused and expires.
    }
    let error = refusal(status, &details);
    let event = match (status, route, details.code.as_deref()) {
        (404, _, Some(_)) => Event::Gone { id: asked },
        // Whatever its code: an older control plane sends `conflict` (amendment 111 erratum).
        (409, TokenKind::Signaling, Some(_))
        | (409, TokenKind::Transport, Some("session_not_reconnectable")) => {
            Event::MintNotReconnectable {
                error,
                route,
                id: asked,
            }
        }
        (409, TokenKind::Transport, Some("transport_unavailable")) => {
            Event::MintTransportUnavailable { id: asked, error }
        }
        // Everything else, unreadable included: a `2xx` without its token, an error without a
        // code. Which of these is retried is the machine's (M.2).
        _ => Event::MintRetry {
            id: asked,
            error,
            route,
            retry_after_ms: retry_after_ms(&details),
        },
    };
    Reply::to(answered, event)
}

/// `GET /v1/sessions`, as discovery asks it.
pub fn list(exchange: &Exchange, sent_awake_ms: Ms) -> ListReply {
    let answered = match exchange {
        Exchange::Answered(answered) => answered,
        Exchange::Unanswered(silent) => {
            return ListReply::Event(Event::DiscoveryFailed {
                silence: Some(silence(sent_awake_ms, silent)),
            })
        }
    };
    if let Some(event) = gate(answered, &details(answered), None) {
        return ListReply::Event(event);
    }
    let sessions = is_success(answered.response.status)
        .then(|| body(answered))
        .flatten()
        .and_then(|body| {
            // One row that cannot be read fails the list: it may be the one looked for.
            body.get("items")?
                .as_array()?
                .iter()
                .map(ServedSession::read)
                .collect::<Option<Vec<_>>>()
        });
    match sessions {
        Some(sessions) => ListReply::Listed {
            sessions,
            date_unix_ms: answered.response.date_unix_ms(),
        },
        None => ListReply::Event(Event::DiscoveryFailed { silence: None }),
    }
}

// ---- What every route shares -----------------------------------------------------------------

/// `401` and `426`, which mean the same on every route.
///
/// Only a `426 client_too_old` says that this build is too old, and a `426` with no code to read
/// is taken for one, since that gate can answer any request. Another code is another refusal
/// (amendment 125: `media_engine_too_old` refuses one launch and nothing else) and is left to
/// the route, with its code.
fn gate(answered: &Answered, details: &ErrorDetails, session: Option<Uuid>) -> Option<Event> {
    match (answered.response.status, details.code.as_deref()) {
        (401, _) => Some(Event::Unauthorized {
            session: session.map(|id| id.to_string()),
        }),
        (426, None | Some("client_too_old")) => Some(Event::UpdateRequired {
            versions: Versions {
                min_client_version: details.min_client_version.clone(),
                latest_client_version: details.latest_client_version.clone(),
            },
        }),
        _ => None,
    }
}

fn is_success(status: u16) -> bool {
    (200..300).contains(&status)
}

fn body(answered: &Answered) -> Option<Value> {
    serde_json::from_slice(&answered.response.body).ok()
}

fn member<D: serde::de::DeserializeOwned>(body: &Option<Value>, name: &str) -> Option<D> {
    serde_json::from_value(body.as_ref()?.get(name)?.clone()).ok()
}

/// The error's fields. A blank code is none: it names nothing.
fn details(answered: &Answered) -> ErrorDetails {
    let mut details = ErrorDetails::from_body(body(answered).as_ref())
        .with_retry_after(answered.response.retry_after_secs());
    details.code = details.code.filter(|code| !code.trim().is_empty());
    details
}

fn refusal(status: u16, details: &ErrorDetails) -> Answer {
    Answer {
        status,
        code: details.code.clone(),
        message: details.message.clone(),
    }
}

/// The server's number as it is: the machine caps what it waits.
fn retry_after_ms(details: &ErrorDetails) -> Option<Ms> {
    details
        .retry_after_secs
        .map(|seconds| seconds.saturating_mul(1_000))
}

fn silence(sent_awake_ms: Ms, silent: &Unanswered) -> Silence {
    Silence {
        sent_awake_ms,
        cause: silent.cause.silence(),
    }
}

fn unanswered(id: Uuid, of: Asked, sent_awake_ms: Ms, silent: &Unanswered) -> Reply {
    Reply::bare(Event::Unanswered {
        id: id.to_string(),
        of,
        silence: silence(sent_awake_ms, silent),
    })
}

impl Reply {
    fn bare(event: Event) -> Reply {
        Reply {
            event,
            date_unix_ms: None,
            session: None,
            coordinates: Coordinates::default(),
        }
    }

    fn to(answered: &Answered, event: Event) -> Reply {
        Reply {
            date_unix_ms: answered.response.date_unix_ms(),
            ..Reply::bare(event)
        }
    }
}

impl Coordinates {
    fn token(&self, kind: TokenKind, received_wall_ms: Ms) -> Option<Token> {
        let value = match kind {
            TokenKind::Signaling => &self.signaling.as_ref()?.token,
            TokenKind::Transport => &self.transport.as_ref()?.webtransport.token,
        };
        (!value.is_empty()).then(|| Token {
            kind,
            value: value.clone(),
            received_wall_ms,
        })
    }
}

#[cfg(test)]
mod tests;
