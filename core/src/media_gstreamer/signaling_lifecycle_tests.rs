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
            terms: SessionTerms::default(),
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

/// A message type this build does not know (amendment 111's `transport_failed`, or any later
/// one) is ignored: the engine keeps running and its signaling socket stays up.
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
                r#"{"type":"transport_failed","pc":"video","reason":"ice_failed"}"#,
                r#"{"type":"transport_failed","pc":"audio","reason":"something_new"}"#,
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
                terms: SessionTerms::default(),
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
    candidate_offering(port, Default::default())
}

/// A candidate attached to the signaling server on `port`, for a session that offered
/// `advertised_codecs`.
fn candidate_offering(
    port: u16,
    advertised_codecs: crate::advertised_codecs::AdvertisedCodecs,
) -> GstreamerCandidate {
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
                playout0_ms: None,
            },
            reattach: false,
            webtransport: None,
            advertised_codecs,
            udp_relays_only: false,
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
                    terms: SessionTerms::default(),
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
    let original_telemetry = candidate.observer.as_ref().unwrap().telemetry.clone();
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
    // The replaced run's worker can still report while it tears down: nothing it reports as
    // progress may reach policy as the rebuilt run's.
    original_telemetry.event(CandidateEvent::FirstFrame);
    assert!(
        !candidate.drain().events.contains(&CandidateEvent::FirstFrame),
        "the replaced run's first frame reached policy"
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
