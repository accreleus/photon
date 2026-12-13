// Included inside the existing engine tests so this exercises run_engine with the same
// real GStreamer pipelines and presentation sink as the signaling negotiation tests.

async fn assert_signaling_loss_preserves_engine(abrupt: bool) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel();
    let (close_tx, close_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        // Exercise protocol-level keepalive through the real engine's unsplit socket.
        socket.send(Message::Ping(vec![1, 2, 3])).await.unwrap();
        let pong = tokio::time::timeout(Duration::from_secs(1), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(pong, Message::Pong(vec![1, 2, 3]));
        accepted_tx.send(()).unwrap();
        close_rx.await.unwrap();
        if !abrupt {
            socket.send(Message::Close(Some(
                tokio_tungstenite::tungstenite::protocol::CloseFrame {
                    code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Away,
                    reason: "".into(),
                },
            ))).await.unwrap();
            // Drain the peer's close acknowledgement, exercising the real protocol path.
            let _ = socket.next().await;
        }
        // With abrupt=true dropping the upgraded TCP stream generates the client's1006 path.
    });
    let (commands, command_rx) = mpsc::unbounded_channel();
    let mut engine = tokio::spawn(run_engine(
        RunEngineParams {
            connect_url: format!("ws://{address}/v1/signal?token=lifecycle-test"),
            observer: Arc::new(SilentObserver),
            telemetry: None,
            config: crate::media_candidate::CandidateConfig {
                trust: trust(None, true),
                ..crate::media_candidate::CandidateConfig::default()
            },
            reattach: false,
            ice_servers: Vec::new(),
            probe: None,
        },
        signaling_test_sink(),
        command_rx,
    ));
    tokio::time::timeout(Duration::from_secs(5), accepted_rx)
        .await
        .unwrap()
        .unwrap();
    // run_engine plays both real pipelines before opening this socket. Closing only signaling
    // must not finish their owner; only the explicit Stop below should finish it.
    close_tx.send(()).unwrap();
    let premature = tokio::time::timeout(Duration::from_millis(300), &mut engine).await;
    if let Ok(result) = premature {
        server.abort();
        panic!(
            "signaling {} ended the actual media engine before explicit Stop: {result:?}",
            if abrupt { "1006" } else { "1001" }
        );
    }
    commands.send(Command::Stop).unwrap();
    tokio::time::timeout(Duration::from_secs(5), &mut engine)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    server.abort();
}

#[test]
fn signaling_1001_preserves_running_media_engine() {
    initialize_gstreamer().unwrap();
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(assert_signaling_loss_preserves_engine(false));
}

#[test]
fn signaling_1006_preserves_running_media_engine() {
    initialize_gstreamer().unwrap();
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(assert_signaling_loss_preserves_engine(true));
}

/// A message type this build does not know (any added by a later amendment) is ignored: the
/// engine keeps running and its signaling socket stays up.
#[test]
fn an_unknown_signaling_message_type_mid_session_does_not_end_the_engine() {
    initialize_gstreamer().unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (still_up_tx, still_up_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            for frame in [
                r#"{"type":"a_later_message","pc":"video","reason":"ice_failed"}"#,
                r#"{"type":"another_later_message"}"#,
                r#"{"type":"a_later_message","detail":{"n":1}}"#,
            ] {
                socket.send(Message::Text(frame.into())).await.unwrap();
            }
            // The socket still answers a ping after all three, so the engine read past them.
            socket.send(Message::Ping(vec![7])).await.unwrap();
            loop {
                match tokio::time::timeout(Duration::from_secs(2), socket.next()).await {
                    Ok(Some(Ok(Message::Pong(payload)))) => {
                        assert_eq!(payload, vec![7]);
                        break;
                    }
                    Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Err(_) => {
                        panic!("the signaling socket closed or went quiet after an unknown type")
                    }
                    Ok(Some(_)) => {}
                }
            }
            still_up_tx.send(()).unwrap();
            std::future::pending::<()>().await;
        });
        let (commands, command_rx) = mpsc::unbounded_channel();
        let mut engine = tokio::spawn(run_engine(
            RunEngineParams {
                connect_url: format!("ws://{address}/v1/signal?token=unknown-type-test"),
                observer: Arc::new(SilentObserver),
                telemetry: None,
                config: crate::media_candidate::CandidateConfig {
                    trust: trust(None, true),
                    ..crate::media_candidate::CandidateConfig::default()
                },
                reattach: false,
                ice_servers: Vec::new(),
                probe: None,
            },
            signaling_test_sink(),
            command_rx,
        ));
        tokio::time::timeout(Duration::from_secs(5), still_up_rx)
            .await
            .expect("the server saw the engine's pong")
            .unwrap();
        if let Ok(result) = tokio::time::timeout(Duration::from_millis(300), &mut engine).await {
            server.abort();
            panic!("an unknown signaling type ended the media engine: {result:?}");
        }
        commands.send(Command::Stop).unwrap();
        tokio::time::timeout(Duration::from_secs(5), &mut engine)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        server.abort();
    });
}

fn lifecycle_candidate(port: u16) -> GstreamerCandidate {
    let mut candidate = GstreamerCandidate::new();
    candidate
        .configure(CandidateRuntime {
            surface: NativeSurface::headless(1280, 720),
            clock: Arc::new(FixedClock),
            config: crate::media_candidate::CandidateConfig {
                trust: trust(None, true),
                ..crate::media_candidate::CandidateConfig::default()
            },
        })
        .unwrap();
    candidate
        .execute(CandidateCommand::Attach(CandidateMediaSession {
            session_id: uuid::Uuid::nil(),
            signaling: crate::player::SignalingCoordinates {
                url: format!("ws://127.0.0.1:{port}/signal"),
                token: "first".into(),
                ice_servers: vec![],
            },
            stream: crate::player::StreamDescription {
                width: 1280,
                height: 720,
                fps: 60,
                bitrate_kbps: 8000,
                codec: None,
                microphone_granted: false,
                rungs: vec![],
                external_resize_supported: None,
                external_width: None,
                external_height: None,
                external_owner: None,
                render_width: None,
                render_height: None,
                ui_scale: None,
            },
            reattach: false,
            webtransport: None,
        }))
        .unwrap();
    candidate
}

#[test]
#[allow(clippy::result_large_err)] // Upstream accept_hdr_async fixes the callback error type.
fn signaling_replacement_preserves_session_and_uses_new_socket() {
    initialize_gstreamer().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    // Candidate owns another runtime: keep it outside block_on so dropping cannot panic.
    let (port, attached_rx, replaced_rx) = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (attached_tx, attached_rx) = std_mpsc::sync_channel(1);
        let (replaced_tx, replaced_rx) = std_mpsc::sync_channel(1);
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut first = tokio_tungstenite::accept_async(stream).await.unwrap();
            first.send(Message::Close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
                code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Away,
                reason: "".into(),
            }))).await.unwrap();
            attached_tx.send(()).unwrap();
            let (stream, _) = listener.accept().await.unwrap();
            let mut replacement = tokio_tungstenite::accept_hdr_async(
                stream,
                |request: &tokio_tungstenite::tungstenite::handshake::server::Request, response| {
                    assert_eq!(request.uri().query(), Some("token=replacement"));
                    Ok(response)
                },
            )
            .await
            .unwrap();
            // Only the replacement may send the restart hints. Never accept stale answer/ICE
            // replay as proof that the replacement transport is connected.
            let mut hints = 0;
            while let Some(Ok(message)) = replacement.next().await {
                if let Message::Text(text) = message {
                    assert!(matches!(
                        serde_json::from_str::<SignalingFrame>(&text).unwrap(),
                        SignalingFrame::RestartIce { .. }
                    ));
                    hints += 1;
                    if hints == 2 {
                        replaced_tx.send(()).unwrap();
                    }
                }
            }
        });
        (port, attached_rx, replaced_rx)
    });
    let mut candidate = lifecycle_candidate(port);
    attached_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let original = candidate.session.as_ref().unwrap().command_tx.clone();
    candidate
        .execute(CandidateCommand::Reattach {
            signaling: crate::player::SignalingCoordinates {
                url: format!("ws://127.0.0.1:{port}/signal"),
                token: "replacement".into(),
                ice_servers: vec![],
            },
            mode: ReattachMode::REQUEST_ALL,
        })
        .unwrap();
    assert!(
        original.same_channel(&candidate.session.as_ref().unwrap().command_tx),
        "socket replacement must retain the actual InteractiveSession/pipeline owner"
    );
    replaced_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let events = candidate.drain().events;
    assert!(
        !events.iter().any(|event| matches!(
            event,
            CandidateEvent::Reattached | CandidateEvent::FirstFrame
        )),
        "opening a replacement socket without a displayed frame must not report recovery"
    );
    candidate.execute(CandidateCommand::Stop).unwrap();
}

/// P06-013, issue #275: an in-place re-attach keeps the peer connections, which never stopped
/// carrying media, and `signaling.md` says the client "MUST NOT send `restart_ice` on that
/// attach". Before this, every replacement socket sent the open-time hint for both peers.
#[test]
#[allow(clippy::result_large_err)] // Upstream accept_hdr_async fixes the callback error type.
fn signaling_in_place_reattach_sends_nothing_on_the_new_socket() {
    initialize_gstreamer().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (port, attached_rx, opened_rx, frames_rx) = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (attached_tx, attached_rx) = std_mpsc::sync_channel(1);
        let (opened_tx, opened_rx) = std_mpsc::sync_channel(1);
        let (frames_tx, frames_rx) = std_mpsc::sync_channel(1);
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut first = tokio_tungstenite::accept_async(stream).await.unwrap();
            first.send(Message::Close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
                code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Away,
                reason: "".into(),
            }))).await.unwrap();
            attached_tx.send(()).unwrap();
            let (stream, _) = listener.accept().await.unwrap();
            let mut replacement = tokio_tungstenite::accept_hdr_async(
                stream,
                |request: &tokio_tungstenite::tungstenite::handshake::server::Request, response| {
                    assert_eq!(request.uri().query(), Some("token=replacement"));
                    Ok(response)
                },
            )
            .await
            .unwrap();
            opened_tx.send(()).unwrap();
            // Past the 500 ms open hint and the 4 s startup nudge. This engine never presented
            // a frame, so a nudge left armed would fire here; an in-place re-attach (which the
            // policy issues only for a session that played) must not arm either.
            let deadline = tokio::time::Instant::now() + Duration::from_millis(5_500);
            let mut frames = Vec::new();
            while let Ok(Some(Ok(message))) =
                tokio::time::timeout_at(deadline, replacement.next()).await
            {
                if let Message::Text(text) = message {
                    frames.push(text.to_string());
                }
            }
            frames_tx.send(frames).unwrap();
        });
        (port, attached_rx, opened_rx, frames_rx)
    });
    let mut candidate = lifecycle_candidate(port);
    attached_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let original = candidate.session.as_ref().unwrap().command_tx.clone();
    candidate
        .execute(CandidateCommand::Reattach {
            signaling: crate::player::SignalingCoordinates {
                url: format!("ws://127.0.0.1:{port}/signal"),
                token: "replacement".into(),
                ice_servers: vec![],
            },
            mode: ReattachMode::InPlace,
        })
        .unwrap();
    assert!(
        original.same_channel(&candidate.session.as_ref().unwrap().command_tx),
        "an in-place re-attach keeps the engine and its peer connections"
    );
    opened_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let frames = frames_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(
        frames.is_empty(),
        "an in-place re-attach must send nothing on the new socket, restart_ice least of all: \
         {frames:?}"
    );
    // No new first frame is coming, so the engine says the re-attach landed when the socket
    // opened; and no ICE recovery started.
    let events = candidate.drain().events;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, CandidateEvent::Reattached)),
        "an in-place re-attach reports Reattached on open: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, CandidateEvent::RecoveryAttempt { .. })),
        "an in-place re-attach must not start an ICE recovery: {events:?}"
    );
    candidate.execute(CandidateCommand::Stop).unwrap();
}

#[test]
fn signaling_stop_cancels_a_stalled_replacement_handshake() {
    initialize_gstreamer().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (port, dial_rx) = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (dial_tx, dial_rx) = std_mpsc::sync_channel(1);
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut first = tokio_tungstenite::accept_async(stream).await.unwrap();
            while first.next().await.is_some() {} // replacement drops old socket
            let (stream, _) = listener.accept().await.unwrap();
            dial_tx.send(()).unwrap();
            let _stream = stream; // accept TCP but intentionally never upgrade
            std::future::pending::<()>().await;
        });
        (port, dial_rx)
    });
    let mut candidate = lifecycle_candidate(port);
    // Wait until initial upgrade is observed rather than racing the first connection attempt.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if candidate
            .drain()
            .events
            .iter()
            .any(|event| matches!(event, CandidateEvent::SignalingOpened))
        {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    candidate
        .execute(CandidateCommand::Reattach {
            signaling: crate::player::SignalingCoordinates {
                url: format!("ws://127.0.0.1:{port}/signal"),
                token: "replacement".into(),
                ice_servers: vec![],
            },
            mode: ReattachMode::REQUEST_ALL,
        })
        .unwrap();
    dial_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let started = Instant::now();
    candidate.session.as_ref().unwrap().stop();
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "Stop blocked on the handshake timeout"
    );
}

/// Re-attach `candidate` to `servers` with `mode`; returns whether it kept its engine (and so
/// its peer connections).
fn reattach_kept_engine(
    candidate: &mut GstreamerCandidate,
    port: u16,
    servers: Vec<crate::player::IceServerConfig>,
    mode: ReattachMode,
) -> bool {
    let before = candidate.session.as_ref().unwrap().command_tx.clone();
    candidate
        .execute(CandidateCommand::Reattach {
            signaling: crate::player::SignalingCoordinates {
                url: format!("ws://127.0.0.1:{port}/signal"),
                token: "replacement".into(),
                ice_servers: servers,
            },
            mode,
        })
        .unwrap();
    before.same_channel(&candidate.session.as_ref().unwrap().command_tx)
}

fn turn(urls: &[&str], credential: &str) -> Vec<crate::player::IceServerConfig> {
    vec![crate::player::IceServerConfig {
        urls: urls.iter().map(|url| url.to_string()).collect(),
        username: Some("ephemeral".into()),
        credential: Some(credential.into()),
    }]
}

/// The control plane re-mints `ice_servers` with every token and deployments issue ephemeral TURN
/// credentials, so a credential change is routine. An in-place re-attach never rebuilds: new peer
/// connections end the session it was meant to save (`signaling.md`). New server URLs rebuild
/// only when the media path needs offers anyway.
#[test]
fn signaling_changed_ice_configuration_rebuilds_only_for_new_urls_on_a_full_drop() {
    initialize_gstreamer().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (port, _frames, _changed) = runtime.block_on(spawn_recording_signal_server());
    let mut candidate = lifecycle_candidate(port);
    assert!(
        reattach_kept_engine(
            &mut candidate,
            port,
            turn(&["turn:127.0.0.1:3478"], "first"),
            ReattachMode::InPlace,
        ),
        "an in-place re-attach keeps its peer connections even when the server list changes"
    );
    assert!(
        reattach_kept_engine(
            &mut candidate,
            port,
            turn(&["turn:127.0.0.1:3478"], "second"),
            ReattachMode::InPlace,
        ),
        "re-minted TURN credentials alone never rebuild an in-place re-attach"
    );
    assert!(
        reattach_kept_engine(
            &mut candidate,
            port,
            turn(&["turn:127.0.0.1:3478"], "third"),
            ReattachMode::REQUEST_ALL,
        ),
        "re-minted TURN credentials alone do not rebuild a full drop either"
    );
    assert!(
        !reattach_kept_engine(
            &mut candidate,
            port,
            turn(&["turn:127.0.0.1:3479"], "third"),
            ReattachMode::REQUEST_ALL,
        ),
        "new server URLs on a full drop must not keep the old webrtcbin server list"
    );
    candidate.execute(CandidateCommand::Stop).unwrap();
}

#[test]
fn signaling_terminal_close_still_ends_engine() {
    initialize_gstreamer().unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        for code in [1000_u16, 4404, 4410] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                socket
                    .send(Message::Close(Some(
                        tokio_tungstenite::tungstenite::protocol::CloseFrame {
                            code: code.into(),
                            reason: "".into(),
                        },
                    )))
                    .await
                    .unwrap();
                let _ = socket.next().await;
            });
            let (_commands, command_rx) = mpsc::unbounded_channel();
            let engine = run_engine(
                RunEngineParams {
                    connect_url: format!("ws://{address}/signal?token=terminal-test"),
                    observer: Arc::new(SilentObserver),
                    telemetry: None,
                    config: crate::media_candidate::CandidateConfig {
                        trust: trust(None, true),
                        ..crate::media_candidate::CandidateConfig::default()
                    },
                    reattach: false,
                    ice_servers: vec![],
                    probe: None,
                },
                signaling_test_sink(),
                command_rx,
            );
            tokio::time::timeout(Duration::from_secs(3), engine)
                .await
                .unwrap()
                .unwrap();
            server.abort();
        }
    });
}

/// Drain the candidate until `done` holds for everything drained so far, or five seconds pass.
fn drain_until(
    candidate: &mut GstreamerCandidate,
    seen: &mut Vec<CandidateEvent>,
    done: impl Fn(&[CandidateEvent]) -> bool,
) -> bool {
    let deadline = crate::timing::Instant::now() + Duration::from_secs(5);
    while crate::timing::Instant::now() < deadline {
        seen.extend(candidate.drain().events);
        if done(seen) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// ACC-40 / P06-014, amendments 42 and 54. An `error` frame reaches policy with its `code` and
/// its `pc`, and only `taken_over` (or a code-less error) ends the socket.
///
/// Before this, the engine attributed every error frame to video and treated the driver's
/// `ReportError` as an unexpected action, so any `error` from the host failed the engine.
#[test]
fn signaling_error_frames_reach_policy_by_pc_and_only_taken_over_closes() {
    initialize_gstreamer().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (port, refusals_sent_rx, send_taken_over_tx, client_close_rx) = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (refusals_sent_tx, refusals_sent_rx) = std_mpsc::sync_channel(1);
        let (send_taken_over_tx, send_taken_over_rx) = tokio::sync::oneshot::channel::<()>();
        let (client_close_tx, client_close_rx) = std_mpsc::sync_channel(1);
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            for frame in [
                r#"{"type":"error","pc":"audio","code":"takeover_rate_limited","message":"slow down"}"#,
                r#"{"type":"error","pc":"video","code":"takeover_abandoned","message":"bad answer"}"#,
            ] {
                socket.send(Message::Text(frame.into())).await.unwrap();
            }
            refusals_sent_tx.send(()).unwrap();
            send_taken_over_rx.await.unwrap();
            socket
                .send(Message::Text(
                    r#"{"type":"error","code":"taken_over","message":"moved"}"#.into(),
                ))
                .await
                .unwrap();
            while let Some(Ok(message)) = socket.next().await {
                if let Message::Close(frame) = message {
                    let _ = client_close_tx.send(frame.map(|frame| u16::from(frame.code)));
                    break;
                }
            }
        });
        (port, refusals_sent_rx, send_taken_over_tx, client_close_rx)
    });
    let mut candidate = lifecycle_candidate(port);
    refusals_sent_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap();

    let mut seen = Vec::new();
    let refusals = |events: &[CandidateEvent]| {
        events
            .iter()
            .filter(|event| matches!(event, CandidateEvent::SignalingError { .. }))
            .count()
            >= 2
    };
    assert!(
        drain_until(&mut candidate, &mut seen, refusals),
        "both refusals must reach policy, got {seen:?}"
    );
    assert!(seen.contains(&CandidateEvent::SignalingError {
        peer: PeerConnection::Audio,
        code: Some(crate::wire::SignalingErrorCode::TakeoverRateLimited),
        message: "slow down".into(),
    }));
    assert!(seen.contains(&CandidateEvent::SignalingError {
        peer: PeerConnection::Video,
        code: Some(crate::wire::SignalingErrorCode::TakeoverAbandoned),
        message: "bad answer".into(),
    }));
    // "The session keeps running, the WebSocket stays open."
    assert!(
        !seen.iter().any(|event| matches!(
            event,
            CandidateEvent::CloseObserved { .. } | CandidateEvent::Failed { .. }
        )),
        "a takeover refusal must neither close the socket nor fail the engine: {seen:?}"
    );

    send_taken_over_tx.send(()).unwrap();
    // The client closes its side with a plain `1000` on the wire: `4410` is the control plane's
    // code. Policy is still told `4410`, so the close can never read as a graceful end that
    // deletes the new owner's session, even if the `taken_over` report were missed.
    assert_eq!(
        client_close_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        Some(1000)
    );
    assert!(
        drain_until(&mut candidate, &mut seen, |events| events
            .contains(&CandidateEvent::CloseObserved { code: 4410 })),
        "the close must be reported as 4410, got {seen:?}"
    );
    assert!(
        !seen.contains(&CandidateEvent::CloseObserved { code: 1000 }),
        "{seen:?}"
    );
    // And the report itself still precedes the close.
    let report = seen.iter().position(|event| {
        *event
            == CandidateEvent::SignalingError {
                peer: PeerConnection::Video,
                code: Some(crate::wire::SignalingErrorCode::TakenOver),
                message: "moved".into(),
            }
    });
    let close = seen
        .iter()
        .position(|event| *event == CandidateEvent::CloseObserved { code: 4410 });
    assert!(
        report.is_some() && report < close,
        "taken_over must be reported before the close: {seen:?}"
    );
    assert!(!seen
        .iter()
        .any(|event| matches!(event, CandidateEvent::Failed { .. })));
    let _ = candidate.execute(CandidateCommand::Stop);
}

/// An `error` with no `code` is handled "as before" (amendment 42): a host abort, closed with
/// `1011`. That close has to reach policy, which recovers from it. The engine used to stop on the
/// spot instead, sending a close with no code and reporting none, so policy never learned the
/// socket had gone.
#[test]
fn a_code_less_error_frame_closes_with_1011_and_policy_sees_the_close() {
    initialize_gstreamer().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (port, client_close_rx) = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (client_close_tx, client_close_rx) = std_mpsc::sync_channel(1);
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            socket
                .send(Message::Text(
                    r#"{"type":"error","message":"encoder unavailable"}"#.into(),
                ))
                .await
                .unwrap();
            while let Some(Ok(message)) = socket.next().await {
                if let Message::Close(frame) = message {
                    let _ = client_close_tx.send(frame.map(|frame| u16::from(frame.code)));
                    break;
                }
            }
        });
        (port, client_close_rx)
    });
    let mut candidate = lifecycle_candidate(port);
    assert_eq!(
        client_close_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        Some(1011)
    );
    let mut seen = Vec::new();
    assert!(
        drain_until(&mut candidate, &mut seen, |events| events
            .contains(&CandidateEvent::CloseObserved { code: 1011 })),
        "the driver's 1011 must reach policy, got {seen:?}"
    );
    assert!(seen.contains(&CandidateEvent::SignalingError {
        peer: PeerConnection::Video,
        code: None,
        message: "encoder unavailable".into(),
    }));
    assert!(!seen
        .iter()
        .any(|event| matches!(event, CandidateEvent::Failed { .. })));
    candidate.execute(CandidateCommand::Stop).unwrap();
}

/// #49, `signaling.md` "PeerConnection loss": once the engine's in-place ladder has run out,
/// policy re-attaches with [`ReattachMode::Rebuild`]. The engine replaces its peer connections
/// (a new session owner, so new `webrtcbin`s) rather than re-pointing the old ones, and the new
/// socket asks for an offer for each peer.
#[test]
#[allow(clippy::result_large_err)] // Upstream accept_hdr_async fixes the callback error type.
fn a_rebuild_reattach_replaces_the_peer_connections_and_asks_for_both_offers() {
    initialize_gstreamer().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (port, attached_rx, replaced_rx) = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (attached_tx, attached_rx) = std_mpsc::sync_channel(1);
        let (replaced_tx, replaced_rx) = std_mpsc::sync_channel(1);
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut first = tokio_tungstenite::accept_async(stream).await.unwrap();
            attached_tx.send(()).unwrap();
            let (stream, _) = listener.accept().await.unwrap();
            let mut replacement = tokio_tungstenite::accept_hdr_async(
                stream,
                |request: &tokio_tungstenite::tungstenite::handshake::server::Request, response| {
                    assert_eq!(request.uri().query(), Some("token=replacement"));
                    Ok(response)
                },
            )
            .await
            .unwrap();
            let mut peers = std::collections::BTreeSet::new();
            while let Some(Ok(message)) = replacement.next().await {
                if let Message::Text(text) = message {
                    if let SignalingFrame::RestartIce { pc } =
                        serde_json::from_str::<SignalingFrame>(&text).unwrap()
                    {
                        peers.insert(pc.unwrap_or(PeerConnectionId::Video).as_str());
                        if peers.len() == 2 {
                            replaced_tx.send(peers.clone()).unwrap();
                        }
                    }
                }
            }
            drop(first.close(None).await);
        });
        (port, attached_rx, replaced_rx)
    });
    let mut candidate = lifecycle_candidate(port);
    attached_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let original = candidate.session.as_ref().unwrap().command_tx.clone();
    candidate
        .execute(CandidateCommand::Reattach {
            signaling: crate::player::SignalingCoordinates {
                url: format!("ws://127.0.0.1:{port}/signal"),
                token: "replacement".into(),
                ice_servers: vec![],
            },
            mode: ReattachMode::Rebuild,
        })
        .unwrap();
    assert!(
        !original.same_channel(&candidate.session.as_ref().unwrap().command_tx),
        "a rebuild must replace the session that owned the lost peer connections"
    );
    let peers = replaced_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(peers.into_iter().collect::<Vec<_>>(), vec!["audio", "video"]);
    let events = candidate.drain().events;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, CandidateEvent::Failed { .. })),
        "a rebuild is not a failure: {events:?}"
    );
    candidate.execute(CandidateCommand::Stop).unwrap();
}

/// The client frames read from `socket` until one satisfies `done` or `within` passes, with
/// whether one did. Ends early if the client closes the socket.
async fn client_frames_until(
    socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    within: Duration,
    done: impl Fn(&SignalingFrame) -> bool,
) -> (Vec<SignalingFrame>, bool) {
    let mut frames = Vec::new();
    let deadline = tokio::time::Instant::now() + within;
    loop {
        match tokio::time::timeout_at(deadline, socket.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                let frame: SignalingFrame = serde_json::from_str(&text).unwrap();
                let matched = done(&frame);
                frames.push(frame);
                if matched {
                    return (frames, true);
                }
            }
            Ok(Some(Ok(Message::Close(_)))) | Ok(Some(Err(_))) | Ok(None) | Err(_) => {
                return (frames, false)
            }
            Ok(Some(Ok(_))) => {}
        }
    }
}

fn host_offer(peer: PeerConnectionId, offer_seq: u64) -> Message {
    let fixture = match peer {
        PeerConnectionId::Video => {
            include_str!("../../../fixtures/quasar-wire/git-0914984/sdp/video-h264-abr-fec.sdp")
        }
        PeerConnectionId::Audio => {
            include_str!("../../../fixtures/quasar-wire/git-0914984/sdp/audio-no-mic.sdp")
        }
    };
    Message::Text(
        serde_json::to_string(&SignalingFrame::Offer {
            sdp: negotiable_offer(fixture),
            pc: Some(peer),
            offer_seq: Some(offer_seq),
        })
        .unwrap(),
    )
}

fn is_answer_for(peer: PeerConnectionId) -> impl Fn(&SignalingFrame) -> bool {
    move |frame| matches!(frame, SignalingFrame::Answer { pc, .. } if pc.unwrap_or_default() == peer)
}

fn is_restart_ice(frame: &SignalingFrame) -> bool {
    matches!(frame, SignalingFrame::RestartIce { .. })
}

/// Amendment 111 against a running engine. The answer to an offer that carried `offer_seq`
/// echoes it. A `transport_failed` for video then takes the rebuild path at once: the engine
/// ends with the stop policy answers with new peer connections, reports `RecoveryExhausted` for
/// video, and sends no `restart_ice` on the way.
#[test]
fn a_video_transport_failed_mid_session_rebuilds_at_once_and_answers_echo_offer_seq() {
    initialize_gstreamer().unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let host = ScriptedHost::start().await;
        host.accept();
        let engine = ScriptedEngine::start(&host, false);
        // The answer echoes its offer's `offer_seq` (checked by `offer_answered`).
        host.offer_answered(PeerConnectionId::Video, 7).await;
        // The report is this peer connection's own once DTLS has established on it.
        engine.dtls_established(PeerConnectionId::Video);
        host.transport_failed(PeerConnectionId::Video);
        let output = engine.output.clone();
        engine.assert_rebuilds().await;
        assert!(
            output.lock().unwrap().events.iter().any(|event| matches!(
                event,
                CandidateEvent::RecoveryExhausted { peer: PeerConnection::Video, .. }
            )),
            "policy hears the video peer connection is lost"
        );
        let (frames, _) = host.read_until(Duration::from_secs(3), |_| false).await;
        assert!(!frames.iter().any(is_restart_ice), "no restart_ice: {frames:?}");
    });
}

/// Amendment 111: an audio `transport_failed` while the player is giving input marks every peer
/// connection for replacement but waits for the input to pause. Meanwhile an `offer` for the
/// audio peer connection, which is being replaced, is not answered, and no `restart_ice` goes
/// out for it; once input stops for 3 s, the rebuild starts.
#[test]
fn an_audio_transport_failed_waits_for_idle_input_and_leaves_audio_offers_unanswered() {
    initialize_gstreamer().unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (failed_tx, failed_rx) = tokio::sync::oneshot::channel();
        let (dtls_tx, dtls_rx) = tokio::sync::oneshot::channel();
        let (dtls_done_tx, dtls_done_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            socket.send(host_offer(PeerConnectionId::Video, 1)).await.unwrap();
            let (mut frames, answered) = client_frames_until(
                &mut socket,
                Duration::from_secs(5),
                is_answer_for(PeerConnectionId::Video),
            )
            .await;
            assert!(answered, "no video answer: {frames:?}");
            // The audio peer answers, and DTLS establishes on it: a report before that may be
            // about a peer connection it replaced, and is ignored (amendment 111's third erratum).
            socket.send(host_offer(PeerConnectionId::Audio, 3)).await.unwrap();
            let (audio, audio_answered) = client_frames_until(
                &mut socket,
                Duration::from_secs(5),
                is_answer_for(PeerConnectionId::Audio),
            )
            .await;
            assert!(audio_answered, "no first audio answer: {audio:?}");
            frames.extend(audio);
            dtls_tx.send(()).unwrap();
            dtls_done_rx.await.unwrap();
            socket
                .send(Message::Text(
                    r#"{"type":"transport_failed","pc":"audio","reason":"something_new"}"#.into(),
                ))
                .await
                .unwrap();
            socket.send(host_offer(PeerConnectionId::Audio, 4)).await.unwrap();
            let (during, audio_answered) = client_frames_until(
                &mut socket,
                Duration::from_millis(1_500),
                is_answer_for(PeerConnectionId::Audio),
            )
            .await;
            assert!(!audio_answered, "an offer for a pc being replaced is answered: {during:?}");
            frames.extend(during);
            failed_tx.send(()).unwrap();
            let (after, _) =
                client_frames_until(&mut socket, Duration::from_secs(8), |_| false).await;
            frames.extend(after);
            frames
        });
        let (observer, output) = observer_fixture();
        let telemetry = observer.telemetry.clone();
        let (commands, command_rx) = mpsc::unbounded_channel();
        let probe = EngineProbe::new(false);
        let mut engine = tokio::spawn(run_engine(
            RunEngineParams {
                connect_url: format!("ws://{address}/v1/signal?token=transport-failed-audio"),
                observer,
                telemetry: Some(telemetry),
                config: crate::media_candidate::CandidateConfig {
                    trust: trust(None, true),
                    ..crate::media_candidate::CandidateConfig::default()
                },
                reattach: false,
                ice_servers: Vec::new(),
                probe: Some(probe.clone()),
            },
            signaling_test_sink(),
            command_rx,
        ));
        tokio::time::timeout(Duration::from_secs(15), dtls_rx)
            .await
            .expect("the audio peer answered")
            .unwrap();
        probe.connection_state(PeerConnectionId::Audio, gst_webrtc::WebRTCPeerConnectionState::Connected);
        dtls_done_tx.send(()).unwrap();
        // The player is giving input until the audio offer has gone unanswered.
        let mut failed_rx = failed_rx;
        loop {
            commands.send(Command::Input("{}".into())).unwrap();
            tokio::select! {
                _ = &mut failed_rx => break,
                _ = tokio::time::sleep(Duration::from_millis(200)) => {}
            }
            assert!(!engine.is_finished(), "rebuilt while input was still coming");
        }
        let input_stopped = Instant::now();
        let ended = tokio::time::timeout(Duration::from_secs(8), &mut engine)
            .await
            .expect("the rebuild started once input paused")
            .unwrap();
        assert!(
            input_stopped.elapsed() >= Duration::from_millis(2_500),
            "waited for input to be idle"
        );
        let error = ended.expect_err("the engine ends so policy can rebuild");
        assert!(
            error.downcast_ref::<pipeline::RecoveryExhaustedStop>().is_some(),
            "{error:?}"
        );
        assert!(output.lock().unwrap().events.iter().any(|event| matches!(
            event,
            CandidateEvent::RecoveryExhausted { peer: PeerConnection::Video, .. }
        )));
        let frames = tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .unwrap()
            .unwrap();
        // The video peer's own startup nudge (no first frame in this test) may still ask while
        // the rebuild waits; the audio peer, whose transport failed, never does.
        assert!(
            !frames.iter().any(|frame| is_restart_ice(frame)
                && frame.peer() == PeerConnectionId::Audio),
            "no audio restart_ice: {frames:?}"
        );
        assert!(
            !frames.iter().any(|frame| matches!(
                frame,
                SignalingFrame::Answer { pc: Some(PeerConnectionId::Audio), offer_seq: Some(4), .. }
            )),
            "{frames:?}"
        );
    });
}

/// One step of a [`ScriptedHost`].
enum HostStep {
    /// Accept the client's next signaling socket, replacing the current one.
    Accept,
    Send(Message),
    /// Drop the current socket without a close frame (the client sees `1006`).
    Drop,
    /// Read client frames until one satisfies `done` or `within` passes; see
    /// [`client_frames_until`].
    Read {
        within: Duration,
        done: Box<dyn Fn(&SignalingFrame) -> bool + Send>,
        reply: tokio::sync::oneshot::Sender<(Vec<SignalingFrame>, bool)>,
    },
}

/// A host the test drives one step at a time, so a test reads in the order things happen on the
/// wire and can act on the engine (the probe, a command) between two steps.
struct ScriptedHost {
    steps: mpsc::UnboundedSender<HostStep>,
    address: std::net::SocketAddr,
}

impl ScriptedHost {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (steps, mut step_rx) = mpsc::unbounded_channel::<HostStep>();
        tokio::spawn(async move {
            let mut socket = None;
            while let Some(step) = step_rx.recv().await {
                match step {
                    HostStep::Accept => {
                        let (stream, _) = listener.accept().await.unwrap();
                        socket = Some(tokio_tungstenite::accept_async(stream).await.unwrap());
                    }
                    HostStep::Send(message) => {
                        socket.as_mut().unwrap().send(message).await.unwrap();
                    }
                    HostStep::Drop => socket = None,
                    HostStep::Read { within, done, reply } => {
                        let read =
                            client_frames_until(socket.as_mut().unwrap(), within, done).await;
                        let _ = reply.send(read);
                    }
                }
            }
        });
        Self { steps, address }
    }

    fn accept(&self) {
        self.steps.send(HostStep::Accept).unwrap();
    }

    fn send(&self, message: Message) {
        self.steps.send(HostStep::Send(message)).unwrap();
    }

    fn drop_socket(&self) {
        self.steps.send(HostStep::Drop).unwrap();
    }

    fn transport_failed(&self, peer: PeerConnectionId) {
        self.send(Message::Text(format!(
            r#"{{"type":"transport_failed","pc":"{}","reason":"ice_failed"}}"#,
            peer.as_str()
        )));
    }

    async fn read_until(
        &self,
        within: Duration,
        done: impl Fn(&SignalingFrame) -> bool + Send + 'static,
    ) -> (Vec<SignalingFrame>, bool) {
        let (reply, read) = tokio::sync::oneshot::channel();
        self.steps
            .send(HostStep::Read { within, done: Box::new(done), reply })
            .unwrap();
        read.await.unwrap()
    }

    /// Offer `peer` and return its answer, which declares `accepts` and echoes `offer_seq`.
    async fn offer_answered(&self, peer: PeerConnectionId, offer_seq: u64) {
        self.send(host_offer(peer, offer_seq));
        let (frames, answered) =
            self.read_until(Duration::from_secs(5), is_answer_for(peer)).await;
        assert!(answered, "no {} answer: {frames:?}", peer.as_str());
        let Some(SignalingFrame::Answer { offer_seq: seq, accepts, .. }) = frames.last() else {
            unreachable!()
        };
        assert_eq!(*seq, Some(offer_seq));
        assert_eq!(accepts.as_deref(), Some(&["transport_failed".to_owned()][..]));
    }
}

/// A running engine for the scripted-host tests, with its probe, output and command sender.
struct ScriptedEngine {
    run: tokio::task::JoinHandle<anyhow::Result<()>>,
    probe: Arc<EngineProbe>,
    output: Arc<Mutex<CandidateOutput>>,
    commands: mpsc::UnboundedSender<Command>,
}

impl ScriptedEngine {
    /// `reattach` attaches as a rebuild's new peer connections, which ask `restart_ice`.
    fn start(host: &ScriptedHost, reattach: bool) -> Self {
        let (observer, output) = observer_fixture();
        let telemetry = observer.telemetry.clone();
        let (commands, command_rx) = mpsc::unbounded_channel();
        let probe = EngineProbe::new(false);
        let run = tokio::spawn(run_engine(
            RunEngineParams {
                connect_url: format!("ws://{}/v1/signal?token=scripted", host.address),
                observer,
                telemetry: Some(telemetry),
                config: crate::media_candidate::CandidateConfig {
                    trust: trust(None, true),
                    ..crate::media_candidate::CandidateConfig::default()
                },
                reattach,
                ice_servers: Vec::new(),
                probe: Some(probe.clone()),
            },
            signaling_test_sink(),
            command_rx,
        ));
        Self { run, probe, output, commands }
    }

    /// What webrtcbin reports once ICE and DTLS have both established on `peer`. No DTLS peer
    /// runs in these tests, so this drives the engine's own `connection-state` handler.
    fn dtls_established(&self, peer: PeerConnectionId) {
        self.probe
            .connection_state(peer, gst_webrtc::WebRTCPeerConnectionState::Connected);
    }

    fn connected(&self, peer: PeerConnection) -> bool {
        self.output.lock().unwrap().events.iter().any(|event| {
            matches!(event, CandidateEvent::PeerConnected { peer: connected } if *connected == peer)
        })
    }

    /// No rebuild has started: the engine still runs a second on, and reported no lost peer.
    async fn assert_no_rebuild(&self, after: &str) {
        tokio::time::sleep(Duration::from_millis(1_000)).await;
        assert!(!self.run.is_finished(), "{after} started a rebuild");
        assert!(
            !self.output.lock().unwrap().events.iter().any(|event| matches!(
                event,
                CandidateEvent::RecoveryExhausted { .. }
            )),
            "{after} reported a lost peer connection"
        );
    }

    async fn stop(self) {
        self.commands.send(Command::Stop).unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.run).await;
    }

    /// The engine ended so policy rebuilds, for the video peer's recovery.
    async fn assert_rebuilds(self) {
        let ended = tokio::time::timeout(Duration::from_secs(8), self.run)
            .await
            .expect("the transport_failed started a rebuild")
            .unwrap();
        let error = ended.expect_err("the engine ends so policy can rebuild");
        let stop = error
            .downcast_ref::<pipeline::RecoveryExhaustedStop>()
            .unwrap_or_else(|| panic!("not the rebuild stop: {error:?}"));
        assert_eq!(stop.peer, PeerConnectionId::Video);
    }
}

/// Amendment 111's third erratum, the loop it ends. After a rebuild the new peer connections ask
/// `restart_ice` on the replacement socket; the host, still holding each `pc` as the peer it
/// replaced, replies with that old peer's `transport_failed` before its offer. DTLS has not
/// established on the new peer connection, so the report is ignored: the offer is answered,
/// declaring `accepts`, the peer connects, and there is no second rebuild.
#[test]
fn a_rebuilt_peer_ignores_the_replaced_peers_transport_failed_and_connects() {
    initialize_gstreamer().unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let host = ScriptedHost::start().await;
        host.accept();
        let engine = ScriptedEngine::start(&host, true);
        let (frames, asked) = host
            .read_until(Duration::from_secs(5), |frame| {
                is_restart_ice(frame) && frame.peer() == PeerConnectionId::Video
            })
            .await;
        assert!(asked, "no video restart_ice on the replacement socket: {frames:?}");
        host.transport_failed(PeerConnectionId::Video);
        host.transport_failed(PeerConnectionId::Audio);
        host.offer_answered(PeerConnectionId::Video, 1).await;
        engine.dtls_established(PeerConnectionId::Video);
        assert!(engine.connected(PeerConnection::Video), "the rebuilt peer did not connect");
        // An audio report with no input would rebuild at once, were it acted on.
        engine.assert_no_rebuild("the replaced peers' transport_failed").await;
        assert_eq!(engine.probe.builds(PeerConnectionId::Video), 1);
        engine.stop().await;
    });
}

/// Amendment 111's third erratum: a report after this peer answered, but before DTLS has
/// established, can still be about the old transport (the host applies no new peer's first
/// answer, and a lost or superseded answer leaves the old one in place). It is ignored, and the
/// attach completes.
#[test]
fn a_transport_failed_after_the_answer_but_before_dtls_is_ignored() {
    initialize_gstreamer().unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let host = ScriptedHost::start().await;
        host.accept();
        let engine = ScriptedEngine::start(&host, true);
        host.offer_answered(PeerConnectionId::Video, 1).await;
        host.transport_failed(PeerConnectionId::Video);
        engine.assert_no_rebuild("a transport_failed before DTLS").await;
        engine.dtls_established(PeerConnectionId::Video);
        assert!(engine.connected(PeerConnection::Video), "the attach did not complete");
        engine.assert_no_rebuild("completing the attach").await;
        engine.stop().await;
    });
}

/// Once DTLS has established on the peer connection, a `transport_failed` is its own and
/// rebuilds, as amendment 111 has it.
#[test]
fn a_transport_failed_once_dtls_has_established_rebuilds() {
    initialize_gstreamer().unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let host = ScriptedHost::start().await;
        host.accept();
        let engine = ScriptedEngine::start(&host, true);
        host.offer_answered(PeerConnectionId::Video, 1).await;
        engine.dtls_established(PeerConnectionId::Video);
        host.transport_failed(PeerConnectionId::Video);
        engine.assert_rebuilds().await;
    });
}

/// A replaced signaling socket keeps its peer connections, and DTLS on them is the same, so the
/// flag survives the re-attach: a `transport_failed` on the new socket (which the host sends
/// once it has applied this peer's answer there) rebuilds.
#[test]
fn a_same_peer_reattach_acts_on_a_transport_failed() {
    initialize_gstreamer().unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let host = ScriptedHost::start().await;
        host.accept();
        let engine = ScriptedEngine::start(&host, false);
        host.offer_answered(PeerConnectionId::Video, 1).await;
        engine.dtls_established(PeerConnectionId::Video);
        host.accept();
        engine
            .commands
            .send(Command::Reattach {
                connect_url: format!("ws://{}/v1/signal?token=replacement", host.address),
                trust: trust(None, true),
                request_offers: [true, false],
                ice_servers: None,
            })
            .unwrap();
        // The same peer asks on the new socket and answers the host's offer there.
        let (frames, asked) = host
            .read_until(Duration::from_secs(5), |frame| {
                is_restart_ice(frame) && frame.peer() == PeerConnectionId::Video
            })
            .await;
        assert!(asked, "no video restart_ice on the re-attached socket: {frames:?}");
        host.offer_answered(PeerConnectionId::Video, 2).await;
        assert_eq!(engine.probe.builds(PeerConnectionId::Video), 1, "the peer was kept");
        host.transport_failed(PeerConnectionId::Video);
        engine.assert_rebuilds().await;
    });
}

/// Review of amendment 111: an audio-only `transport_failed` while the player keeps giving input
/// rebuilds at its 10 s cap, on time (its own timer, not the next 1 s tick after it), and with
/// the signaling socket gone by then: the rebuild needs a new socket anyway, so it does not wait
/// for the replacement one.
#[test]
fn an_audio_rebuild_keeps_its_10_s_cap_with_the_socket_down() {
    initialize_gstreamer().unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let host = ScriptedHost::start().await;
        host.accept();
        let engine = ScriptedEngine::start(&host, false);
        host.offer_answered(PeerConnectionId::Video, 1).await;
        host.offer_answered(PeerConnectionId::Audio, 1).await;
        engine.dtls_established(PeerConnectionId::Audio);
        engine.commands.send(Command::Input("{}".into())).unwrap();
        host.transport_failed(PeerConnectionId::Audio);
        // Sent before the engine reads it, so this is at or before the engine's own clock.
        let reported = Instant::now();
        let mut dropped = false;
        while !engine.run.is_finished() && reported.elapsed() < Duration::from_secs(13) {
            engine.commands.send(Command::Input("{}".into())).unwrap();
            if !dropped && reported.elapsed() >= Duration::from_secs(1) {
                host.drop_socket();
                dropped = true;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let elapsed = reported.elapsed();
        assert!(engine.run.is_finished(), "no rebuild 13 s after the report");
        assert!(
            elapsed >= Duration::from_millis(9_900) && elapsed <= Duration::from_millis(10_500),
            "rebuilt {} ms after the report, not at the 10 s cap",
            elapsed.as_millis()
        );
        engine.assert_rebuilds().await;
    });
}
