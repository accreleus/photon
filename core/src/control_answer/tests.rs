use serde_json::json;

use super::*;
use crate::control::HttpResponse;
use crate::launch_wait::{self as lw, Clock, EventKind, SilenceCause, StateKind};

const SESSION: &str = "33333333-3333-3333-3333-333333333333";
const OTHER: &str = "44444444-4444-4444-4444-444444444444";
const APP: &str = "22222222-2222-2222-2222-222222222222";
/// `Tue, 02 Jun 2026 12:00:00 GMT`.
const DATE_MS: Ms = 1_780_401_600_000;
const WALL_MS: Ms = 7_000;
const SENT_MS: Ms = 900;

fn id() -> Uuid {
    SESSION.parse().unwrap()
}

fn session_body(state: &str) -> Value {
    json!({
        "id": SESSION, "user_id": APP, "app_id": APP, "host_id": null,
        "state": state, "state_detail": null, "error_message": null, "failure_code": null,
        "kind": "play", "launch_progress": null, "profile_id": null,
        "stream": { "width": 1920, "height": 1080, "fps": 60, "bitrate_kbps": 15000,
                    "h264_profile": "main" },
        "created_at": "2026-06-01T00:00:00Z", "started_at": null, "ended_at": null,
        "revision": 7
    })
}

fn with(mut body: Value, fields: Value) -> Value {
    for (name, value) in fields.as_object().unwrap() {
        body[name] = value.clone();
    }
    body
}

fn signaling_body() -> Value {
    json!({ "url": "wss://quasar.invalid/v1/signal", "token": "sig",
            "expires_at": "2026-06-01T00:01:00Z", "ice_servers": [] })
}

fn transport_body() -> Value {
    json!({ "webtransport": { "url": "https://quasar.invalid:4433/wt", "token": "wt",
            "expires_at": "2026-06-01T00:01:00Z", "cert_hashes": [] } })
}

fn answered_with(status: u16, headers: &[(&str, &str)], body: &[u8]) -> Exchange {
    let mut all = vec![(
        "Date".to_owned(),
        "Tue, 02 Jun 2026 12:00:00 GMT".to_owned(),
    )];
    all.extend(
        headers
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned())),
    );
    Exchange::read(HttpResponse {
        status,
        headers: all,
        body: body.to_vec(),
    })
}

fn json_answer(status: u16, body: Value) -> Exchange {
    answered_with(status, &[], &serde_json::to_vec(&body).unwrap())
}

fn error(status: u16, code: &str) -> Exchange {
    json_answer(
        status,
        json!({ "error": { "code": code, "message": "server words" } }),
    )
}

fn home_in_use(holder: Option<&str>, reason: Option<&str>, retry_after: Option<&str>) -> Exchange {
    let mut error = json!({ "code": "home_in_use", "message": "Game is already running" });
    if let Some(holder) = holder {
        error["session_id"] = json!(holder);
    }
    if let Some(reason) = reason {
        error["reason"] = json!(reason);
    }
    let headers: Vec<_> = retry_after
        .map(|s| ("Retry-After", s))
        .into_iter()
        .collect();
    answered_with(
        409,
        &headers,
        &serde_json::to_vec(&json!({ "error": error })).unwrap(),
    )
}

fn silent(sent: Sent, cause: SilenceCause) -> Exchange {
    Exchange::silent(sent, cause, "no answer")
}

fn posted(exchange: &Exchange) -> Reply {
    launch(exchange, &EndingSessions::default(), true, WALL_MS)
}

fn polled(exchange: &Exchange) -> Reply {
    read(exchange, id(), SENT_MS, true)
}

fn minted(route: TokenKind, exchange: &Exchange) -> Reply {
    mint(exchange, id(), route, SENT_MS, WALL_MS)
}

/// The routes of C3's table, in its order.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Route {
    Post,
    Read,
    Signaling,
    Transport,
    List,
}

impl Route {
    const ALL: [Route; 5] = [
        Route::Post,
        Route::Read,
        Route::Signaling,
        Route::Transport,
        Route::List,
    ];

    /// The names of the events an answer may be, as the ADR writes them.
    fn event(self, exchange: &Exchange) -> &'static str {
        let event = match self {
            Route::Post => posted(exchange).event,
            Route::Read => polled(exchange).event,
            Route::Signaling => minted(TokenKind::Signaling, exchange).event,
            Route::Transport => minted(TokenKind::Transport, exchange).event,
            Route::List => match list(exchange, SENT_MS) {
                ListReply::Listed { .. } => return "Found",
                ListReply::Event(event) => event,
            },
        };
        match event.kind() {
            EventKind::RecordWaiting | EventKind::RecordRunning | EventKind::RecordEnded => {
                "Record…"
            }
            kind => kind.name(),
        }
    }

    fn readable(self) -> Exchange {
        match self {
            Route::Post => json_answer(
                201,
                json!({ "session": session_body("assigned"), "signaling": signaling_body() }),
            ),
            Route::Read => json_answer(200, json!({ "session": session_body("running") })),
            Route::Signaling => json_answer(201, json!({ "signaling": signaling_body() })),
            Route::Transport => json_answer(201, json!({ "transport_options": transport_body() })),
            Route::List => json_answer(
                200,
                json!({ "items": [session_body("running")], "next_cursor": null }),
            ),
        }
    }
}

/// C3's table, read out of the ADR: one row per route, its cells in column order.
fn adr_table() -> Vec<Vec<String>> {
    let adr = include_str!("../../../docs/adr/0007-launch-wait-follows-server.md");
    adr.lines()
        .skip_while(|line| !line.starts_with("| Route | readable `2xx` |"))
        .skip(2)
        .take_while(|line| line.starts_with('|'))
        .map(|line| {
            line.trim_matches('|')
                .split(" | ")
                .map(|cell| cell.trim().to_owned())
                .collect()
        })
        .collect()
}

/// The part of a cell that speaks of an answer with an `error.code`, or of one without: what
/// follows "; no code", where a cell tells them apart.
fn part(cell: &str, coded: bool) -> &str {
    match cell.split_once("; no code") {
        Some((with, _)) if coded => with,
        Some((_, without)) => without,
        None => cell,
    }
}

/// The ways an answer comes without a code: no body, a proxy's page, a blank code, an error that
/// is no object, a body lost after the status line.
fn without_a_code(status: u16) -> Vec<Exchange> {
    vec![
        answered_with(status, &[], b""),
        answered_with(status, &[], b"<html>404 page not found</html>"),
        error(status, ""),
        error(status, "  "),
        json_answer(status, json!({ "error": "not_found" })),
        json_answer(status, json!({ "error": { "message": "x" } })),
        Exchange::body_lost(status, Vec::new(), "reset"),
    ]
}

/// Every route and every kind of answer gives the event the ADR's cell names, so the code and
/// the document cannot disagree.
#[test]
fn every_answer_on_every_route_is_the_event_the_adrs_table_names() {
    let table = adr_table();
    assert_eq!(table.len(), Route::ALL.len(), "{table:?}");
    for (route, row) in Route::ALL.into_iter().zip(&table) {
        assert_eq!(row.len(), 8, "{route:?}: {row:?}");
        // (the column, whether the answers have a code, the answers)
        let columns = [
            (1, true, vec![route.readable()]),
            (
                2,
                true,
                vec![
                    answered_with(200, &[], b"{\"session\":{\"id\":"),
                    answered_with(200, &[], b""),
                    json_answer(200, json!({})),
                    Exchange::body_lost(200, Vec::new(), "reset"),
                ],
            ),
            (3, true, vec![error(403, "forbidden"), error(403, "x")]),
            (3, false, without_a_code(403)),
            (4, true, vec![error(404, "not_found"), error(404, "x")]),
            (4, false, without_a_code(404)),
            (5, true, vec![error(409, "conflict")]),
            (5, false, without_a_code(409)),
            (
                6,
                true,
                vec![
                    error(429, "rate_limited"),
                    error(503, "agent_not_connected"),
                    error(500, "internal"),
                    error(400, "validation_failed"),
                ],
            ),
            (6, false, without_a_code(502)),
            (6, false, without_a_code(503)),
            (7, true, vec![silent(Sent::Maybe, SilenceCause::Timeout)]),
        ];
        for (column, coded, exchanges) in columns {
            let cell = part(&row[column], coded);
            for exchange in exchanges {
                let event = route.event(&exchange);
                assert!(
                    cell.contains(&format!("`{event}`")),
                    "{route:?}, {exchange:?}: {event}, but the ADR says {cell}"
                );
            }
        }
        // `401` and `426` mean the same on every route.
        assert_eq!(route.event(&error(401, "unauthorized")), "Unauthorized");
        assert_eq!(route.event(&error(426, "client_too_old")), "UpdateRequired");
        for uncoded in without_a_code(426) {
            assert_eq!(route.event(&uncoded), "UpdateRequired", "{uncoded:?}");
        }
    }
}

/// A proxy's `404`, `403` or `409` while the control plane restarts ends no wait: the launch
/// polls on, and mints again. The control plane's own, with a code, still ends it.
#[test]
fn an_error_without_a_code_ends_no_launch() {
    let clock = |awake_ms| Clock {
        awake_ms,
        wall_ms: awake_ms,
    };
    let held = || lw::start_rejoin(SESSION, clock(0)).0;
    for status in [403, 404, 409] {
        for uncoded in without_a_code(status) {
            let mut machine = held();
            lw::step(&mut machine, polled(&uncoded).event, clock(100));
            assert_eq!(machine.kind(), StateKind::H, "{uncoded:?}");
        }
    }
    for (status, code) in [(403, "forbidden"), (404, "not_found")] {
        let mut machine = held();
        lw::step(&mut machine, polled(&error(status, code)).event, clock(100));
        assert_eq!(machine.kind(), StateKind::E, "{status}");
    }

    let minting = || {
        let mut machine = held();
        let running = polled(&Route::Read.readable()).event;
        lw::step(&mut machine, running, clock(100));
        lw::step(&mut machine, Event::Tick, clock(200));
        assert_eq!(machine.kind(), StateKind::M);
        machine
    };
    for status in [400, 403, 404, 409] {
        for uncoded in without_a_code(status) {
            let mut machine = minting();
            let event = minted(TokenKind::Signaling, &uncoded).event;
            lw::step(&mut machine, event, clock(300));
            assert_eq!(machine.kind(), StateKind::M, "{uncoded:?}");
            let again = lw::step(&mut machine, Event::Tick, clock(2_000));
            assert!(
                again
                    .list
                    .iter()
                    .any(|action| matches!(action, lw::Action::Mint { .. })),
                "{uncoded:?}: {:?}",
                again.list
            );
        }
    }
    for (status, code, end) in [
        (403, "forbidden", StateKind::E),
        (404, "not_found", StateKind::E),
        (409, "conflict", StateKind::C),
    ] {
        let mut machine = minting();
        let event = minted(TokenKind::Signaling, &error(status, code)).event;
        lw::step(&mut machine, event, clock(300));
        assert_eq!(machine.kind(), end, "{status}");
    }
}

/// Only a `2xx` carries a record: an error page that quotes one says nothing.
#[test]
fn a_record_in_an_error_is_no_record() {
    let quoted = json_answer(500, json!({ "session": session_body("failed") }));
    assert!(matches!(polled(&quoted).event, Event::Stateless { .. }));
}

/// The list is whole or it is nothing: the row that cannot be read may be the one looked for.
#[test]
fn a_list_with_an_unreadable_row_is_no_list() {
    let rows = json!({ "items": [session_body("running"), { "id": SESSION }] });
    assert_eq!(
        Route::List.event(&json_answer(200, rows)),
        "DiscoveryFailed"
    );
}

/// C1 and C3 for the `POST`: only a request that certainly never left may be sent again as if
/// nothing happened, and a certificate failure stays one.
#[test]
fn a_launch_that_got_no_answer_says_whether_it_was_sent() {
    for cause in [
        SilenceCause::Certificate,
        SilenceCause::Unreachable,
        SilenceCause::Timeout,
    ] {
        assert_eq!(
            posted(&silent(Sent::No, cause)).event,
            Event::LaunchNotSent { cause }
        );
        assert_eq!(
            posted(&silent(Sent::Maybe, cause)).event,
            Event::LaunchUnknown
        );
    }
}

/// C3: a silence names its request and its route, the session it was asked for, when it was
/// sent, and its concrete cause.
#[test]
fn a_silence_says_which_request_went_unanswered() {
    let trust = silent(Sent::No, SilenceCause::Certificate);
    let silence = Silence {
        sent_awake_ms: SENT_MS,
        cause: SilenceCause::Certificate,
    };
    for (reply, of) in [
        (polled(&trust), Asked::Read),
        (
            minted(TokenKind::Signaling, &trust),
            Asked::Mint(TokenKind::Signaling),
        ),
        (
            minted(TokenKind::Transport, &trust),
            Asked::Mint(TokenKind::Transport),
        ),
    ] {
        assert_eq!(
            reply.event,
            Event::Unanswered {
                id: SESSION.into(),
                of,
                silence
            }
        );
    }
    match list(&trust, SENT_MS) {
        ListReply::Event(event) => assert_eq!(
            event,
            Event::DiscoveryFailed {
                silence: Some(silence)
            }
        ),
        other => panic!("{other:?}"),
    }
}

/// Q6: every answer about a session says which it was asked for.
#[test]
fn every_answer_about_a_session_names_the_session_it_was_asked_for() {
    let answers = [
        error(401, "unauthorized"),
        error(403, "forbidden"),
        error(404, "not_found"),
        error(409, "session_not_reconnectable"),
        error(409, "transport_unavailable"),
        error(503, "agent_not_connected"),
        answered_with(200, &[], b"{"),
        silent(Sent::Maybe, SilenceCause::Timeout),
    ];
    let mut events: Vec<Event> = answers
        .iter()
        .flat_map(|exchange| {
            [
                polled(exchange).event,
                minted(TokenKind::Signaling, exchange).event,
                minted(TokenKind::Transport, exchange).event,
            ]
        })
        .collect();
    for route in [Route::Signaling, Route::Transport] {
        let kind = if route == Route::Signaling {
            TokenKind::Signaling
        } else {
            TokenKind::Transport
        };
        events.push(minted(kind, &route.readable()).event);
    }
    for event in events {
        let named = match &event {
            Event::Gone { id }
            | Event::PollForbidden { id }
            | Event::Stateless { id, .. }
            | Event::Unanswered { id, .. }
            | Event::MintToken { id, .. }
            | Event::MintRetry { id, .. }
            | Event::MintNotReconnectable { id, .. }
            | Event::MintTransportUnavailable { id, .. } => Some(id.as_str()),
            Event::Unauthorized { session } => session.as_deref(),
            other => panic!("{other:?}"),
        };
        assert_eq!(named, Some(SESSION), "{event:?}");
    }
    // The `POST` and the list ask about none.
    assert_eq!(
        posted(&error(401, "unauthorized")).event,
        Event::Unauthorized { session: None }
    );
}

/// A record that names another session answers nothing about this one. It must not move the
/// other's state into the launch, nor be dropped as if no answer had come.
#[test]
fn a_record_of_another_session_is_an_unreadable_answer() {
    let body = with(session_body("failed"), json!({ "id": OTHER }));
    let reply = polled(&json_answer(200, json!({ "session": body })));
    assert!(
        matches!(&reply.event, Event::Stateless { id, answer, .. }
            if id == SESSION && answer.status == 200),
        "{:?}",
        reply.event
    );
    assert!(reply.session.is_none());
}

/// The server's clock comes with every answer that has one, and only the IMF form is read.
#[test]
fn every_answer_keeps_the_servers_date() {
    for route in [Route::Post, Route::Read, Route::Signaling, Route::Transport] {
        for exchange in [route.readable(), error(503, "x"), error(404, "not_found")] {
            let reply = match route {
                Route::Post => posted(&exchange),
                Route::Read => polled(&exchange),
                Route::Signaling => minted(TokenKind::Signaling, &exchange),
                _ => minted(TokenKind::Transport, &exchange),
            };
            assert_eq!(reply.date_unix_ms, Some(DATE_MS), "{route:?} {exchange:?}");
        }
    }
    match list(&Route::List.readable(), SENT_MS) {
        ListReply::Listed { date_unix_ms, .. } => assert_eq!(date_unix_ms, Some(DATE_MS)),
        other => panic!("{other:?}"),
    }
    for unreadable in ["", "yesterday", "Tue, 02 Jun 1969 12:00:00 GMT"] {
        let mut response = HttpResponse::new(200, Vec::new());
        response.headers.push(("date".into(), unreadable.into()));
        assert_eq!(response.date_unix_ms(), None, "{unreadable:?}");
    }
    assert_eq!(HttpResponse::new(200, Vec::new()).date_unix_ms(), None);
}

// ---- The launch ------------------------------------------------------------------------------

#[test]
fn a_created_launch_carries_its_record_and_both_tokens() {
    let session = with(
        session_body("assigned"),
        json!({ "transport": "webtransport" }),
    );
    let reply = posted(&json_answer(
        201,
        json!({ "session": session, "signaling": signaling_body(),
                "transport_options": transport_body() }),
    ));
    match reply.event {
        Event::LaunchCreated {
            record,
            signaling: Some(signaling),
            transport: Some(transport),
        } => {
            assert_eq!(
                (record.id.as_str(), record.app.as_str(), record.state),
                (SESSION, APP, RecordState::Assigned)
            );
            assert_eq!(record.transport, Served::WebTransport);
            assert_eq!(
                (signaling.value.as_str(), signaling.kind),
                ("sig", TokenKind::Signaling)
            );
            assert_eq!(
                (transport.value.as_str(), transport.kind),
                ("wt", TokenKind::Transport)
            );
            assert_eq!(
                (signaling.received_wall_ms, transport.received_wall_ms),
                (WALL_MS, WALL_MS)
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(reply.session.is_some());
    assert!(reply.coordinates.signaling.is_some() && reply.coordinates.transport.is_some());
}

/// Amendment 120: the `200` of a repeat carries the session alone. And a session whose tokens
/// cannot be read is still this launch's: losing it would launch twice.
#[test]
fn a_launch_answer_needs_only_its_session() {
    let alone = json!({ "session": session_body("starting") });
    for body in [
        alone.clone(),
        with(alone.clone(), json!({ "signaling": null })),
        with(alone.clone(), json!({ "signaling": { "token": 5 } })),
        with(
            alone,
            json!({ "signaling": with(signaling_body(), json!({ "token": "" })) }),
        ),
    ] {
        for status in [200, 201] {
            match posted(&json_answer(status, body.clone())).event {
                Event::LaunchCreated {
                    record,
                    signaling: None,
                    transport: None,
                } => assert_eq!(record.state, RecordState::Starting),
                other => panic!("{status} {body}: {other:?}"),
            }
        }
    }
}

/// Options for WebTransport beside the session say it is on WebTransport, as the player reads
/// them today, and a build that does not play it is told so.
#[test]
fn a_transport_this_build_cannot_play_is_served_unplayable() {
    let served = |transport: Value, options: bool, plays: bool| {
        let mut body = json!({
            "session": with(session_body("assigned"), json!({ "transport": transport }))
        });
        if options {
            body["transport_options"] = transport_body();
        }
        match launch(
            &json_answer(201, body),
            &EndingSessions::default(),
            plays,
            WALL_MS,
        )
        .event
        {
            Event::LaunchCreated { record, .. } => record.transport,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(served(Value::Null, false, true), Served::WebRtc);
    assert_eq!(served(json!("webrtc"), false, false), Served::WebRtc);
    assert_eq!(
        served(json!("webtransport"), false, true),
        Served::WebTransport
    );
    assert_eq!(
        served(json!("webtransport"), false, false),
        Served::Unplayable
    );
    assert_eq!(served(json!("carrier"), false, true), Served::Unplayable);
    assert_eq!(served(Value::Null, true, true), Served::WebTransport);
    assert_eq!(served(json!("webrtc"), true, false), Served::Unplayable);
}

/// A refusal is retried where `launch_outcome` retries it, plus a `429`, whose pacing is the
/// server's. Everything else the control plane says is final.
#[test]
fn a_typed_refusal_is_retried_where_launch_outcome_retries_it() {
    let refusal = |status: u16, code: &str, reason: Option<&str>| {
        let mut error = json!({ "code": code, "message": "server words" });
        if let Some(reason) = reason {
            error["reason"] = json!(reason);
        }
        answered_with(
            status,
            &[("Retry-After", "7")],
            &serde_json::to_vec(&json!({ "error": error })).unwrap(),
        )
    };
    for (status, code, reason) in [
        (503, "capacity_exhausted", None),
        (503, "capacity_exhausted", Some("steam_restarting")),
        (503, "host_not_ready", None),
        (429, "rate_limited", None),
    ] {
        match posted(&refusal(status, code, reason)).event {
            Event::LaunchRetryable {
                refusal,
                retry_after_ms,
            } => {
                assert_eq!(retry_after_ms, Some(7_000));
                assert_eq!((refusal.status, refusal.code), (status, Some(code.into())));
                assert_eq!(refusal.message.as_deref(), Some("server words"));
            }
            other => panic!("{status} {code} {reason:?}: {other:?}"),
        }
    }
    for (status, code, reason) in [
        (503, "no_host_available", None),
        (503, "no_host_available", Some("home_host_unavailable")),
        (503, "no_host_available", Some("compat_tool_missing")),
        (409, "session_quota_exceeded", None),
        (409, lw::KEY_REUSED, None),
        (409, "conflict", None),
        (400, "validation_failed", None),
        (403, "forbidden", None),
        (404, "not_found", None),
    ] {
        match posted(&refusal(status, code, reason)).event {
            Event::LaunchFinal { refusal } => {
                assert_eq!((refusal.status, refusal.code), (status, Some(code.into())));
            }
            other => panic!("{status} {code} {reason:?}: {other:?}"),
        }
    }
}

/// C3: a `5xx` is a refusal only where the control plane says it is one of its launch refusals. A
/// proxy may have passed the request on, and a fault, `internal` or one this build has never
/// heard of, may have come after the session was made.
#[test]
fn a_5xx_that_is_no_known_refusal_may_have_launched() {
    for status in [500, 502, 503, 504, 520] {
        for exchange in [
            answered_with(status, &[("Retry-After", "7")], b"<html>bad gateway</html>"),
            answered_with(status, &[], b""),
            Exchange::body_lost(status, Vec::new(), "reset"),
            error(status, "internal"),
            error(status, "agent_not_connected"),
            error(status, "solar_flare"),
            error(status, ""),
        ] {
            assert_eq!(
                posted(&exchange).event,
                Event::LaunchUnknown,
                "{exchange:?}"
            );
        }
    }
}

/// Amendment 125: the media runtime's floor refuses one launch. It is not "this build is too
/// old", and neither is a `426` code this build has never heard of.
#[test]
fn a_426_that_is_not_client_too_old_is_not_an_update() {
    for code in ["media_engine_too_old", "something_too_old"] {
        let refused = error(426, code);
        match posted(&refused).event {
            Event::LaunchFinal { refusal } => {
                assert_eq!((refusal.status, refusal.code), (426, Some(code.into())));
                assert_eq!(refusal.message.as_deref(), Some("server words"));
            }
            other => panic!("{code}: {other:?}"),
        }
        for route in Route::ALL {
            assert_ne!(route.event(&refused), "UpdateRequired", "{route:?} {code}");
        }
    }
    let gated = json_answer(
        426,
        json!({ "error": { "code": "client_too_old", "message": "m" },
                "min_client_version": "2.4.0", "latest_client_version": "2.9.1" }),
    );
    assert_eq!(
        polled(&gated).event,
        Event::UpdateRequired {
            versions: Versions {
                min_client_version: Some("2.4.0".into()),
                latest_client_version: Some("2.9.1".into()),
            }
        }
    );
}

// ---- 409 home_in_use -------------------------------------------------------------------------

fn waits(exchange: &Exchange, ending: &EndingSessions) -> Result<Answer, Answer> {
    match launch(exchange, ending, true, WALL_MS).event {
        Event::LaunchRetryable { refusal, .. } => Ok(refusal),
        Event::LaunchFinal { refusal } => Err(refusal),
        other => panic!("{other:?}"),
    }
}

/// G5: Try again while this device's own session is torn down is waited out, in words that are
/// true, although the server's row still reads `running` and says so.
#[test]
fn the_home_held_by_this_devices_ended_session_is_waited_for() {
    let mut ending = EndingSessions::default();
    ending.own_ended(id(), WALL_MS);
    for reason in [None, Some("steam_game_running")] {
        let waited = waits(&home_in_use(Some(SESSION), reason, None), &ending)
            .expect("a session this client saw end is on its way out");
        assert_eq!(
            waited.message.as_deref(),
            Some("The previous session is still shutting down."),
        );
        assert_eq!(
            (waited.status, waited.code.as_deref()),
            (409, Some("home_in_use"))
        );
    }
    // A later read of it says no more than that it is ending: it is still this device's.
    ending.seen(id(), WALL_MS);
    let waited = waits(&home_in_use(Some(SESSION), None, Some("2")), &ending).unwrap();
    assert_eq!(waited.message.as_deref(), Some(PREVIOUS_SESSION_CLOSING));
}

/// A holder that is only known to be ending is waited for too, in the server's words: nothing
/// says that it was this device's.
#[test]
fn a_holder_that_is_ending_is_waited_for_in_the_servers_words() {
    let mut ending = EndingSessions::default();
    ending.seen(id(), WALL_MS);
    let waited = waits(&home_in_use(Some(SESSION), None, None), &ending).unwrap();
    assert_eq!(waited.message.as_deref(), Some("Game is already running"));
    // Amendment 123: `Retry-After` says the holder is `stopping`, named or not.
    for holder in [Some(SESSION), None] {
        assert!(waits(
            &home_in_use(holder, None, Some("2")),
            &EndingSessions::default()
        )
        .is_ok());
    }
}

/// A live holder is a refusal: waiting does not clear it.
#[test]
fn a_live_holder_is_a_refusal() {
    let mut other = EndingSessions::default();
    other.own_ended(OTHER.parse().unwrap(), WALL_MS);
    for (holder, reason, retry_after) in [
        (Some(SESSION), None, None),
        (None, None, None),
        (Some(SESSION), Some("steam_game_running"), None),
        (Some(SESSION), Some("steam_game_running"), Some("2")),
    ] {
        assert!(
            waits(&home_in_use(holder, reason, retry_after), &other).is_err(),
            "{holder:?} {reason:?} {retry_after:?}"
        );
    }
    // It was left to the idle reap, and another device attached first.
    let mut rejoined = EndingSessions::default();
    rejoined.own_left(id(), WALL_MS);
    rejoined.live(id());
    assert!(waits(&home_in_use(Some(SESSION), None, None), &rejoined).is_err());
}

/// Amendment 124: a home whose last session has not finished closing clears by itself. Any other
/// conflict over a home, an unknown reason included, does not.
#[test]
fn a_home_that_is_still_being_torn_down_is_waited_for() {
    let conflict = |reason: Option<&str>| {
        let mut error = json!({ "code": "home_conflict", "message": "server words" });
        if let Some(reason) = reason {
            error["reason"] = json!(reason);
        }
        json_answer(409, json!({ "error": error }))
    };
    let nothing_known = EndingSessions::default();
    match posted(&conflict(Some("teardown_pending"))).event {
        Event::LaunchRetryable {
            refusal,
            retry_after_ms: None,
        } => {
            assert_eq!(refusal.code.as_deref(), Some("home_conflict"));
            assert_eq!(refusal.message.as_deref(), Some("server words"));
        }
        other => panic!("{other:?}"),
    }
    for reason in [None, Some("solar_flare")] {
        assert!(
            waits(&conflict(reason), &nothing_known).is_err(),
            "{reason:?}"
        );
    }
    // Only that code has the reason: it buys a `home_in_use` nothing.
    assert!(waits(
        &home_in_use(None, Some("teardown_pending"), None),
        &nothing_known
    )
    .is_err());
}

/// Amendment 124: near the end of a teardown the server's wait shrinks to one second. It goes to
/// the machine as it was served.
#[test]
fn a_closing_holders_retry_after_is_kept_as_served() {
    for (served, wait) in [("2", 2_000), ("1", 1_000)] {
        match posted(&home_in_use(Some(SESSION), None, Some(served))).event {
            Event::LaunchRetryable { retry_after_ms, .. } => {
                assert_eq!(retry_after_ms, Some(wait));
            }
            other => panic!("{other:?}"),
        }
    }
}

/// A `reason` this build does not know is no reason, as everywhere: with the server's own
/// `Retry-After` the holder is closing.
#[test]
fn an_unknown_reason_does_not_make_a_closing_holder_live() {
    let nothing_known = EndingSessions::default();
    for reason in ["solar_flare", ""] {
        assert!(waits(
            &home_in_use(Some(SESSION), Some(reason), Some("2")),
            &nothing_known
        )
        .is_ok());
        assert!(waits(
            &home_in_use(Some(SESSION), Some(reason), None),
            &nothing_known
        )
        .is_err());
    }
}

/// What this client knows about an ending holds for as long as an ending can take. After that a
/// session that still holds the home is live, whatever this client thought, and the refusal is
/// the server's at once.
#[test]
fn what_is_known_about_an_ending_runs_out() {
    type Note = fn(&mut EndingSessions, Uuid, Ms);
    let notes: [(Note, Ms); 3] = [
        (EndingSessions::own_ended, TEARDOWN_MS),
        (EndingSessions::own_left, IDLE_REAP_MS + TEARDOWN_MS),
        (EndingSessions::seen, TEARDOWN_MS),
    ];
    let noted_at = 1_000_000;
    let held = home_in_use(Some(SESSION), None, None);
    let retried = |ending: &EndingSessions, at: Ms| match launch(&held, ending, true, at).event {
        Event::LaunchRetryable { .. } => true,
        Event::LaunchFinal { refusal } => {
            assert_eq!(refusal.message.as_deref(), Some("Game is already running"));
            false
        }
        other => panic!("{other:?}"),
    };
    for (note, lasts) in notes {
        let mut ending = EndingSessions::default();
        note(&mut ending, id(), noted_at);
        assert!(retried(&ending, noted_at));
        assert!(retried(&ending, noted_at + lasts - 1));
        assert!(!retried(&ending, noted_at + lasts));
        // A clock set back says nothing about how old the entry is.
        assert!(!retried(&ending, noted_at - 1));
        // Later evidence starts the time again, and an old entry does not stay.
        note(&mut ending, OTHER.parse().unwrap(), noted_at + lasts);
        assert_eq!(ending.0.len(), 1);
        note(&mut ending, id(), noted_at + lasts);
        assert!(retried(&ending, noted_at + lasts + 1));
    }
}

/// The answer drives the machine: the launch waits in P1 and posts again.
#[test]
fn the_machine_waits_out_a_closing_holder_and_posts_again() {
    let clock = |awake_ms| Clock {
        awake_ms,
        wall_ms: awake_ms,
    };
    let press = lw::Press {
        app: APP.into(),
        key: None,
        key_honoured: false,
        list: None,
    };
    let (mut machine, _) = lw::start_launch(press, clock(0));
    let mut ending = EndingSessions::default();
    ending.own_ended(id(), WALL_MS);
    let reply = launch(
        &home_in_use(Some(SESSION), None, None),
        &ending,
        true,
        WALL_MS,
    );
    lw::step(&mut machine, reply.event, clock(100));
    assert_eq!(machine.kind(), StateKind::P1);
    let again = lw::step(&mut machine, Event::Tick, clock(2_000));
    assert!(again.list.contains(&lw::Action::Post), "{:?}", again.list);
}

// ---- The record ------------------------------------------------------------------------------

fn served(fields: Value) -> ServedSession {
    ServedSession::read(&with(session_body("assigned"), fields)).expect("a readable session")
}

/// Amendment 118: absent is a control plane that will never say, null one that does not say now.
#[test]
fn an_absent_assign_timeout_is_not_a_null_one() {
    let budgets = |assign: Option<Value>| {
        let mut budgets = json!({ "start_timeout_s": 90, "swap_ready_timeout_s": 120,
                                  "app_boot_timeout_s": null, "reveal_cap_s": null });
        if let Some(assign) = assign {
            budgets["assign_timeout_s"] = assign;
        }
        served(json!({ "budgets": budgets }))
    };
    assert_eq!(budgets(None).assign_timeout, AssignTimeout::Absent);
    assert_eq!(served(json!({})).assign_timeout, AssignTimeout::Absent);
    for no_bound in [
        json!(null),
        json!(0),
        json!(-5),
        json!(1.5),
        json!("110"),
        json!({}),
    ] {
        assert_eq!(
            budgets(Some(no_bound.clone())).assign_timeout,
            AssignTimeout::Null,
            "{no_bound}"
        );
    }
    let bound = budgets(Some(json!(110)));
    assert_eq!(bound.assign_timeout, AssignTimeout::Seconds(110));
    let record = bound.record(true);
    assert_eq!(
        (record.assign_timeout_s, record.start_timeout_s),
        (Some(110), Some(90))
    );
    // To the machine, absent and null are the same (D4).
    for assign in [None, Some(json!(null))] {
        assert_eq!(budgets(assign).record(true).assign_timeout_s, None);
    }
}

/// Amendment 121: absent, `null` and a member the server cannot tell are all "unknown", and
/// `false` is not.
#[test]
fn an_attachment_is_read_when_it_is_served() {
    let read = |value: Value| served(json!({ "attachment": value })).record(true).attached;
    // Not there: a server from before the amendment. The follow keeps what it had.
    assert_eq!(served(json!({})).attachment, None);
    // There, and saying nothing: the server cannot tell now, so nothing older may stand.
    let cannot_tell = Some(Attachment {
        attached: None,
        this_device: None,
    });
    for unknown in [
        json!(null),
        json!(true),
        json!("x"),
        json!({}),
        json!({ "this_device": false }),
        json!({ "attached": null, "this_device": false }),
        json!({ "attached": "yes" }),
    ] {
        assert_eq!(read(unknown.clone()), cannot_tell, "{unknown}");
    }
    for (attached, this_device) in [
        (Some(true), Some(true)),
        (Some(true), Some(false)),
        (Some(true), None),
        (Some(false), None),
        (None, None),
    ] {
        assert_eq!(
            read(json!({ "attached": attached, "this_device": this_device })),
            Some(Attachment {
                attached,
                this_device
            })
        );
    }
}

#[test]
fn the_launchs_key_is_read_when_it_is_echoed() {
    let key = "0f8fad5b-d9cb-469f-a165-70867728950e";
    assert_eq!(
        served(json!({ "idempotency_key": key }))
            .idempotency_key
            .as_deref(),
        Some(key)
    );
    for none in [
        json!({}),
        json!({ "idempotency_key": null }),
        json!({ "idempotency_key": "" }),
    ] {
        assert_eq!(served(none.clone()).idempotency_key, None, "{none}");
    }
    // The list and the launch carry it as well as the read.
    let body = with(session_body("running"), json!({ "idempotency_key": key }));
    match list(&json_answer(200, json!({ "items": [body] })), SENT_MS) {
        ListReply::Listed { sessions, .. } => {
            assert_eq!(sessions[0].idempotency_key.as_deref(), Some(key));
        }
        other => panic!("{other:?}"),
    }
}

/// The state decides the event; an ended record carries the server's reason, and an older
/// server's typed one where it has no `end_reason`.
#[test]
fn a_record_is_waiting_running_or_ended() {
    for (state, kind) in [
        ("pending", EventKind::RecordWaiting),
        ("assigned", EventKind::RecordWaiting),
        ("starting", EventKind::RecordWaiting),
        ("hibernating", EventKind::RecordWaiting),
        ("running", EventKind::RecordRunning),
        ("stopping", EventKind::RecordEnded),
        ("stopped", EventKind::RecordEnded),
        ("failed", EventKind::RecordEnded),
    ] {
        let event = polled(&json_answer(200, json!({ "session": session_body(state) }))).event;
        assert_eq!(event.kind(), kind, "{state}");
    }
    // Amendment 123: the idle reap of a session nobody connected to, `stopping` and then
    // `failed`. The code comes only with the second, and both are the same end.
    let ends = |body: Value| {
        ServedSession::read(&body)
            .unwrap()
            .record(true)
            .end
            .expect("an ended record says how")
    };
    let stopping = ends(with(
        session_body("stopping"),
        json!({ "end_reason": "idle_timeout" }),
    ));
    let failed = ends(with(
        session_body("failed"),
        json!({ "end_reason": "idle_timeout", "failure_code": "client_never_connected",
                "error_message": "idle: transport never established" }),
    ));
    assert!(stopping.nobody_connected() && failed.nobody_connected());
    assert_eq!(stopping.failure_code, None);
    assert_eq!(
        (failed.failure_code.as_deref(), failed.message.as_deref()),
        (
            Some("client_never_connected"),
            Some("idle: transport never established")
        )
    );
    // Amendment 124: a teardown the control plane cut off. `state_detail` says so and decides
    // nothing; the reason is still the one that ended the session.
    for detail in [json!(null), json!("teardown_timed_out"), json!("anything")] {
        let cut_off = with(
            session_body("stopped"),
            json!({ "end_reason": "idle_timeout", "state_detail": detail }),
        );
        assert_eq!(ends(cut_off), stopping);
    }
    // A blank code is none.
    let blank = with(session_body("failed"), json!({ "failure_code": " " }));
    assert_eq!(ends(blank).failure_code, None);
    // A server that has the lifecycle fields says why in `end_reason` or not at all.
    let silent = with(
        session_body("stopped"),
        json!({ "end_reason": null, "stop_reason": "entitlement_revoked" }),
    );
    assert_eq!(ends(silent).end_reason, None);
    // A reason this build does not know is kept as it was served.
    let unknown = ends(with(
        session_body("stopped"),
        json!({ "end_reason": "solar_flare" }),
    ));
    assert_eq!(unknown.end_reason.as_deref(), Some("solar_flare"));
    // Before amendment 108.
    let mut old = with(
        session_body("stopped"),
        json!({ "stop_reason": "entitlement_revoked" }),
    );
    old.as_object_mut().unwrap().remove("revision");
    assert_eq!(ends(old).end_reason.as_deref(), Some("entitlement_revoked"));
    assert_eq!(
        ServedSession::read(&session_body("running"))
            .unwrap()
            .record(true)
            .end,
        None
    );
}

// ---- The mints -------------------------------------------------------------------------------

/// The machine retries what the contract retries and nothing else: a `5xx`, a `429`, an answer
/// that could not be read, and silence. The status on the event is what it decides from.
#[test]
fn a_mints_error_reaches_the_machine_with_its_status_and_its_route() {
    for route in [TokenKind::Signaling, TokenKind::Transport] {
        for (exchange, status, wait) in [
            (error(503, "agent_not_connected"), 503, None),
            (
                answered_with(429, &[("Retry-After", "3")], b""),
                429,
                Some(3_000),
            ),
            (error(400, "validation_failed"), 400, None),
            (error(426, "media_engine_too_old"), 426, None),
            (Exchange::body_lost(201, Vec::new(), "reset"), 201, None),
            (
                json_answer(201, json!({ "signaling": 1, "transport_options": 1 })),
                201,
                None,
            ),
        ] {
            match minted(route, &exchange).event {
                Event::MintRetry {
                    error,
                    route: from,
                    retry_after_ms,
                    ..
                } => assert_eq!(
                    (error.status, from, retry_after_ms),
                    (status, route, wait),
                    "{exchange:?}"
                ),
                other => panic!("{exchange:?}: {other:?}"),
            }
        }
    }
}

/// C3: any `409` of the signaling route means the session has ended. The transport route keeps
/// its codes.
#[test]
fn a_mints_409_depends_on_its_route() {
    use TokenKind::{Signaling, Transport};
    for (route, code, kind) in [
        (
            Signaling,
            "session_not_reconnectable",
            EventKind::MintNotReconnectable,
        ),
        (Signaling, "conflict", EventKind::MintNotReconnectable),
        (
            Signaling,
            "transport_unavailable",
            EventKind::MintNotReconnectable,
        ),
        (
            Transport,
            "session_not_reconnectable",
            EventKind::MintNotReconnectable,
        ),
        (
            Transport,
            "transport_unavailable",
            EventKind::MintTransportUnavailable,
        ),
        (Transport, "conflict", EventKind::MintRetry),
    ] {
        let event = minted(route, &error(409, code)).event;
        assert_eq!(event.kind(), kind, "{route:?} {code}");
        if let Event::MintNotReconnectable { route: from, .. } = event {
            assert_eq!(from, route);
        }
    }
}

/// A token never reaches a log through an answer.
#[test]
fn an_answer_prints_no_token() {
    let launched = posted(&json_answer(
        201,
        json!({ "session": session_body("assigned"),
                "signaling": with(signaling_body(), json!({ "token": "s3cret" })) }),
    ));
    let minted = minted(
        TokenKind::Signaling,
        &json_answer(
            201,
            json!({ "signaling": with(signaling_body(), json!({ "token": "s3cret" })) }),
        ),
    );
    for reply in [launched, minted] {
        assert!(reply.coordinates.signaling.is_some());
        assert!(!format!("{reply:?}").contains("s3cret"));
    }
}
