//! OF2-P stage 2: the WebTransport client against the scripted agent over a real QUIC
//! connection on loopback, pinned by certificate hash.
//!
//! `cargo test -p quasar-client-core --features webtransport-agent --test webtransport`
//! (add `gstreamer-macos` to also decode what arrives on Metal).
#![cfg(feature = "webtransport-agent")]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use quasar_client_core::media_candidate::TrustPolicy;
use quasar_client_core::pyrowave::{
    parse_pwv1, FrameUpload, Layout, UploadBuilder, BLOCK_LOST, BLOCK_ZERO,
};
use quasar_client_core::webtransport::agent::{self, AgentScript, AgentVideo, FakeAgent};
use quasar_client_core::webtransport::session::{
    self, WtClose, WtCommand, WtEvent, WtOptions, WtTarget,
};
use serde_json::json;

const TOKEN: &str = "transport-token";
const SESSION: &str = "00000000-0000-4000-8000-000000000001";
/// How long a stream may take to bring what a test waits for. It takes about a second; a busy
/// machine takes longer, and that is no failure.
const PATIENCE: Duration = Duration::from_secs(30);

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("testdata/pyrowave")
            .join(name),
    )
    .unwrap()
}

/// Three 320x192 fixture frames under one PWV1 header.
fn pyrowave_video() -> (AgentVideo, Vec<Vec<u8>>) {
    let mut header = Vec::new();
    let mut frames = Vec::new();
    for name in [
        "detail_320x192_hi.pwv1",
        "flat_320x192_hi.pwv1",
        "detail_320x192_xhi.pwv1",
    ] {
        let file = fixture(name);
        header = file[..24].to_vec();
        let (_, f) = parse_pwv1(&file).unwrap();
        frames.push(f[0].to_vec());
    }
    (
        AgentVideo::PyroWave {
            pwv1_header: header,
            frames: frames.clone(),
        },
        frames,
    )
}

fn standard_video() -> AgentVideo {
    AgentVideo::Standard {
        codec: "h264".into(),
        frames: vec![vec![0x5a; 3000], vec![0xa5; 900]],
        width: 320,
        height: 192,
    }
}

fn target(agent: &FakeAgent) -> WtTarget {
    WtTarget {
        url: agent.url(),
        token: TOKEN.into(),
        session_id: SESSION.into(),
        cert_hashes: vec![agent.cert_sha256],
        trust: TrustPolicy::default(),
    }
}

fn pyrowave_options() -> WtOptions {
    WtOptions {
        pyrowave: true,
        ..WtOptions::default()
    }
}

/// Collects events until `done` says so or `timeout` passes.
fn collect(
    rt: &tokio::runtime::Runtime,
    handle: &mut session::WtHandle,
    timeout: Duration,
    mut done: impl FnMut(&[WtEvent]) -> bool,
) -> Vec<WtEvent> {
    let deadline = Instant::now() + timeout;
    let mut events = Vec::new();
    while Instant::now() < deadline && !done(&events) {
        let left = deadline.saturating_duration_since(Instant::now());
        match rt.block_on(async { tokio::time::timeout(left, handle.events.recv()).await }) {
            Ok(Some(e)) => events.push(e),
            _ => break,
        }
    }
    events
}

fn closed(events: &[WtEvent]) -> Option<&WtClose> {
    events.iter().find_map(|e| match e {
        WtEvent::Closed(c) => Some(c),
        _ => None,
    })
}

fn upload(frame: &[u8]) -> FrameUpload {
    let layout = Layout::new(320, 192).unwrap();
    let mut b = UploadBuilder::new(&layout);
    b.push_packets(frame).unwrap();
    b.finish(None).unwrap()
}

/// Block `i` of an upload: its words, none for a zero block, `None` for a lost one.
fn block(upload: &FrameUpload, i: usize) -> Option<&[u32]> {
    match upload.offsets[i] {
        BLOCK_LOST => None,
        BLOCK_ZERO => Some(&[]),
        at => {
            let at = at as usize;
            let words = (upload.payload[at] >> 16) & 0xfff;
            Some(&upload.payload[at..at + words as usize])
        }
    }
}

/// How many PyroWave frames of `events` are complete and how many are not, after a check of what
/// the session promises for each of them. A datagram may be lost or late between two ends on one
/// machine too (#469): when one of them does not run for a moment, the other goes on. PyroWave
/// asks for nothing again, so a frame without one is right, if it says so.
///
/// - Each frame is newer than the one before: none comes twice, none in the wrong order.
/// - One that says it is complete has exactly what was sent.
/// - One that says it is not counts the blocks it lost, at least one, and has every other block
///   as it was sent.
/// - The session's counters agree, wherever it reports them.
fn check_frames(events: &[WtEvent], sent: &[Vec<u8>]) -> (u64, u64) {
    let sent: Vec<FrameUpload> = sent.iter().map(|frame| upload(frame)).collect();
    let (mut complete, mut partial) = (0, 0);
    let mut last: Option<u16> = None;
    for event in events {
        let f = match event {
            WtEvent::PyroWave(f) => f,
            WtEvent::Stats(s) => {
                let counted = (s.pyrowave.complete_frames, s.pyrowave.partial_frames);
                assert_eq!(counted, (complete, partial), "after frame {last:?}");
                continue;
            }
            _ => continue,
        };
        let seq = f.frame_seq;
        assert!(last.is_none_or(|l| seq > l), "frame {seq} after {last:?}");
        last = Some(seq);
        let expect = &sent[usize::from(seq) % sent.len()];
        let up = &f.upload;
        assert_eq!(up.offsets.len(), expect.offsets.len(), "frame {seq}");
        let mut lost = 0;
        for i in 0..up.offsets.len() {
            match block(up, i) {
                None => lost += 1,
                got => assert_eq!(got, block(expect, i), "frame {seq}, block {i}"),
            }
        }
        assert_eq!(up.lost, lost, "frame {seq} counts what it lost");
        assert_eq!(f.complete, lost == 0, "frame {seq} lost {lost}");
        if f.complete {
            assert_eq!(up.payload.len(), expect.payload.len(), "frame {seq}");
            complete += 1;
        } else {
            partial += 1;
        }
    }
    (complete, partial)
}

/// Whether at least `least` PyroWave frames of `events` are complete (or are not), and at least half
/// of all that were sent up to the last one: a receiver that hands on a few of many is no stream.
fn enough(events: &[WtEvent], complete: bool, least: usize) -> bool {
    let mut frames = events.iter().filter_map(|e| match e {
        WtEvent::PyroWave(f) => Some(f),
        _ => None,
    });
    let count = frames.clone().filter(|f| f.complete == complete).count();
    let sent = frames
        .next_back()
        .map_or(0, |f| usize::from(f.frame_seq) + 1);
    count >= least && 2 * count >= sent
}

fn has_stats(events: &[WtEvent]) -> bool {
    events.iter().any(|e| matches!(e, WtEvent::Stats(_)))
}

#[test]
fn pyrowave_frames_audio_input_and_feedback_flow_then_a_clean_close() {
    let rt = runtime();
    let (video, frames) = pyrowave_video();
    let agent = agent::start(rt.handle(), AgentScript::new(TOKEN, SESSION, video), 0).unwrap();
    let mut h = session::spawn(rt.handle(), target(&agent), pyrowave_options());
    h.commands
        .send(WtCommand::InputReliable(
            json!({"t": "k", "code": 30, "pressed": true}),
        ))
        .unwrap();
    let moved = json!({"t": "mm", "dx": 3, "dy": -1});
    h.commands
        .send(WtCommand::InputDatagram(moved.clone()))
        .unwrap();
    let events = collect(&rt, &mut h, PATIENCE, |ev| {
        let audio = ev.iter().filter(|e| matches!(e, WtEvent::Audio(_)));
        enough(ev, true, 60) && audio.count() >= 50 && has_stats(ev)
    });
    let WtEvent::Configured(ack) = &events[0] else {
        panic!("first event: {:?}", events[0])
    };
    assert!(ack.is_pyrowave());
    assert_eq!(ack.codec_switch_reason.as_deref(), Some("launch"));
    let (complete, partial) = check_frames(&events, &frames);
    assert!(
        enough(&events, true, 60),
        "{complete} complete, {partial} not, of {} sent",
        agent.log().frames_sent
    );
    assert!(
        has_stats(&events),
        "a second of stream reports its counters"
    );
    let audio = events.iter().filter(|e| matches!(e, WtEvent::Audio(_)));
    assert!(audio.count() >= 50);
    // The movement went out once, as a datagram, which may be lost too: then another one is sent.
    let deadline = Instant::now() + PATIENCE;
    while agent.log().input_datagrams.is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
        h.commands
            .send(WtCommand::InputDatagram(moved.clone()))
            .unwrap();
    }
    h.commands.send(WtCommand::Close).unwrap();
    let rest = collect(&rt, &mut h, Duration::from_secs(5), |ev| {
        closed(ev).is_some()
    });
    assert_eq!(closed(&rest), Some(&WtClose::ClientClosed));
    let log = agent.log_once(|log| !log.byes.is_empty() && !log.input_datagrams.is_empty());
    assert_eq!(log.hellos[0]["client"], "native");
    assert_eq!(log.hellos[0]["pyrowave"], true);
    assert_eq!(log.hellos[0]["audio_red"], true);
    assert_eq!(
        log.inputs,
        vec![json!({"t": "k", "code": 30, "pressed": true})]
    );
    assert!(!log.input_datagrams.is_empty());
    assert!(log.input_datagrams.iter().all(|m| *m == moved));
    assert!(log.feedback >= 5, "feedback every 50 ms: {}", log.feedback);
    assert!(
        log.last_feedback.unwrap().get("decoded").is_none(),
        "no decoded under PyroWave"
    );
    assert!(log.pings >= 1);
    assert_eq!(log.byes, vec!["client_closed".to_owned()]);
}

#[test]
fn dropped_datagrams_lose_their_blocks_and_frames_keep_coming() {
    let rt = runtime();
    let (video, frames) = pyrowave_video();
    let mut script = AgentScript::new(TOKEN, SESSION, video);
    // The shortest frame has 12 datagrams, so each of them loses one at least.
    script.drop_every = Some(9);
    let agent = agent::start(rt.handle(), script, 0).unwrap();
    let mut h = session::spawn(rt.handle(), target(&agent), pyrowave_options());
    let events = collect(&rt, &mut h, PATIENCE, |ev| {
        enough(ev, false, 30) && has_stats(ev)
    });
    let (complete, partial) = check_frames(&events, &frames);
    assert!(
        enough(&events, false, 30),
        "{partial} frames came without a datagram, of {} sent",
        agent.log().frames_sent
    );
    assert_eq!(complete, 0, "and none of them says it has everything");
    assert!(
        has_stats(&events),
        "a second of stream reports its counters"
    );
    assert!(agent.log().nacks == 0, "PyroWave sends no NACK");
}

#[test]
fn a_wrong_certificate_hash_is_refused_and_falls_back() {
    let rt = runtime();
    let (video, _) = pyrowave_video();
    let agent = agent::start(rt.handle(), AgentScript::new(TOKEN, SESSION, video), 0).unwrap();
    let mut t = target(&agent);
    t.cert_hashes = vec![[9; 32]];
    let mut h = session::spawn(rt.handle(), t, pyrowave_options());
    let events = collect(&rt, &mut h, Duration::from_secs(12), |ev| {
        closed(ev).is_some()
    });
    let close = closed(&events).unwrap();
    assert!(matches!(close, WtClose::ConnectFailed(_)), "{close:?}");
    assert_eq!(close.fallback_reason(), Some("connect_failed"));
    assert_eq!(
        agent.log().hellos.len(),
        0,
        "no hello reaches an unverified server"
    );
}

/// An agent that stops granting control-stream credit (it keeps answering keep-alives and
/// sending frames) cannot hold the session: a stalled write closes it as a lost stream within
/// the write deadline, and a `Close` sent meanwhile is answered just as fast.
#[test]
fn a_control_stream_without_credit_ends_the_session_in_bounded_time() {
    let rt = runtime();
    let (video, _) = pyrowave_video();
    for send_close in [false, true] {
        let mut script = AgentScript::new(TOKEN, SESSION, video.clone());
        script.stall_control = true;
        let agent = agent::start(rt.handle(), script, 0).unwrap();
        let mut h = session::spawn(rt.handle(), target(&agent), pyrowave_options());
        let events = collect(&rt, &mut h, Duration::from_secs(10), |ev| {
            ev.iter().any(|e| matches!(e, WtEvent::Configured(_)))
        });
        assert!(closed(&events).is_none(), "{events:?}");
        // Feedback every 50 ms fills a 2 KiB window well inside this.
        std::thread::sleep(Duration::from_secs(2));
        let started = Instant::now();
        if send_close {
            let _ = h.commands.send(WtCommand::Close);
        }
        let events = collect(&rt, &mut h, Duration::from_secs(10), |ev| {
            closed(ev).is_some()
        });
        let close = closed(&events).cloned();
        assert!(
            started.elapsed() <= session::CONTROL_WRITE_DEADLINE + Duration::from_millis(500),
            "closed after {:?}: {close:?}",
            started.elapsed()
        );
        assert!(
            matches!(close, Some(WtClose::Lost(_)) | Some(WtClose::ClientClosed)),
            "{close:?}"
        );
        if !send_close {
            assert!(
                matches!(&close, Some(WtClose::Lost(m)) if m.contains("stalled")),
                "{close:?}"
            );
        }
    }
}

#[test]
fn hello_refusals_and_session_not_ready() {
    let rt = runtime();
    let (video, _) = pyrowave_video();
    // A wrong token: auth_failed, which falls back after a re-mint.
    let agent = agent::start(
        rt.handle(),
        AgentScript::new("other", SESSION, video.clone()),
        0,
    )
    .unwrap();
    let mut h = session::spawn(rt.handle(), target(&agent), pyrowave_options());
    let events = collect(&rt, &mut h, Duration::from_secs(10), |ev| {
        closed(ev).is_some()
    });
    let close = closed(&events).unwrap();
    assert!(
        matches!(close, WtClose::Refused { code, .. } if code == "auth_failed"),
        "{close:?}"
    );
    assert_eq!(close.fallback_reason(), Some("auth_failed"));

    // session_ended: stop, no fallback.
    let mut script = AgentScript::new(TOKEN, SESSION, video.clone());
    script.refuse = Some("session_ended".into());
    let agent = agent::start(rt.handle(), script, 0).unwrap();
    let mut h = session::spawn(rt.handle(), target(&agent), pyrowave_options());
    let events = collect(&rt, &mut h, Duration::from_secs(10), |ev| {
        closed(ev).is_some()
    });
    assert_eq!(closed(&events).unwrap().fallback_reason(), None);

    // session_not_ready twice: the same token is retried and the third hello is accepted.
    let mut script = AgentScript::new(TOKEN, SESSION, video);
    script.not_ready = 2;
    let agent = agent::start(rt.handle(), script, 0).unwrap();
    let mut h = session::spawn(rt.handle(), target(&agent), pyrowave_options());
    let events = collect(&rt, &mut h, Duration::from_secs(10), |ev| {
        ev.iter().any(|e| matches!(e, WtEvent::PyroWave(_)))
    });
    assert!(
        matches!(events[0], WtEvent::Configured(_)),
        "{:?}",
        events.first()
    );
    let log = agent.log();
    assert_eq!(log.hellos.len(), 3);
    assert!(log.hellos.iter().all(|h| h["token"] == TOKEN));
}

#[test]
fn codec_switches_reconfigure_by_config_id() {
    let rt = runtime();
    let (video, _) = pyrowave_video();
    // The agent steps down after 10 frames; the client then gets access units.
    let mut script = AgentScript::new(TOKEN, SESSION, video.clone());
    script.standard = Some(standard_video());
    script.switch_after = Some((10, "congestion".into()));
    let agent = agent::start(rt.handle(), script, 0).unwrap();
    let mut h = session::spawn(rt.handle(), target(&agent), pyrowave_options());
    let events = collect(&rt, &mut h, Duration::from_secs(10), |ev| {
        ev.iter()
            .filter(|e| matches!(e, WtEvent::AccessUnit(_)))
            .count()
            >= 10
    });
    let configs: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            WtEvent::Configured(a) => Some(a),
            _ => None,
        })
        .collect();
    assert_eq!(configs.len(), 2);
    assert_eq!(
        (configs[1].config_id, configs[1].video.codec.as_str()),
        (1, "h264")
    );
    assert_eq!(
        configs[1].codec_switch_reason.as_deref(),
        Some("congestion")
    );
    let aus: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            WtEvent::AccessUnit(a) => Some(a),
            _ => None,
        })
        .collect();
    assert!(aus
        .iter()
        .all(|a| a.config_id == 1 && (a.data.len() == 3000 || a.data.len() == 900)));
    // After the switch no PyroWave frame of the old configuration is handed on.
    let switch_at = events
        .iter()
        .position(|e| matches!(e, WtEvent::Configured(a) if a.config_id == 1))
        .unwrap();
    assert!(!events[switch_at..]
        .iter()
        .any(|e| matches!(e, WtEvent::PyroWave(_))));

    // codec_fallback from the client: the agent switches with client_decode_error.
    let mut script = AgentScript::new(TOKEN, SESSION, video.clone());
    script.standard = Some(standard_video());
    let agent = agent::start(rt.handle(), script, 0).unwrap();
    let mut h = session::spawn(rt.handle(), target(&agent), pyrowave_options());
    collect(&rt, &mut h, Duration::from_secs(5), |ev| {
        ev.iter().any(|e| matches!(e, WtEvent::PyroWave(_)))
    });
    h.commands
        .send(WtCommand::CodecFallback("decode_error".into()))
        .unwrap();
    h.commands
        .send(WtCommand::CodecFallback("decode_error".into()))
        .unwrap();
    let events = collect(&rt, &mut h, Duration::from_secs(5), |ev| {
        ev.iter()
            .any(|e| matches!(e, WtEvent::Configured(a) if a.config_id == 1))
    });
    let ack = events.iter().find_map(|e| match e {
        WtEvent::Configured(a) => Some(a),
        _ => None,
    });
    assert_eq!(
        ack.unwrap().codec_switch_reason.as_deref(),
        Some("client_decode_error")
    );
    assert_eq!(
        agent.log().codec_fallbacks,
        vec!["decode_error".to_owned()],
        "once per configuration"
    );

    // A client that offers no PyroWave gets the standard codec from the start.
    let mut script = AgentScript::new(TOKEN, SESSION, video);
    script.standard = Some(standard_video());
    let agent = agent::start(rt.handle(), script, 0).unwrap();
    let mut h = session::spawn(rt.handle(), target(&agent), WtOptions::default());
    let events = collect(&rt, &mut h, Duration::from_secs(5), |ev| !ev.is_empty());
    let WtEvent::Configured(ack) = &events[0] else {
        panic!()
    };
    assert_eq!(ack.video.codec, "h264");
    assert_eq!(
        ack.codec_switch_reason.as_deref(),
        Some("client_no_decoder")
    );
}

#[test]
fn a_takeover_stops_and_silence_is_a_lost_stream() {
    let rt = runtime();
    let (video, _) = pyrowave_video();
    let mut script = AgentScript::new(TOKEN, SESSION, video.clone());
    script.bye_after = Some((5, "taken_over".into()));
    let agent = agent::start(rt.handle(), script, 0).unwrap();
    let mut h = session::spawn(rt.handle(), target(&agent), pyrowave_options());
    let events = collect(&rt, &mut h, Duration::from_secs(10), |ev| {
        closed(ev).is_some()
    });
    let close = closed(&events).unwrap();
    assert!(
        matches!(close, WtClose::Bye { reason } if reason == "taken_over"),
        "{close:?}"
    );
    assert_eq!(close.fallback_reason(), None);

    let mut script = AgentScript::new(TOKEN, SESSION, video);
    script.silent_after = Some(5);
    script.audio = false;
    let agent = agent::start(rt.handle(), script, 0).unwrap();
    let mut h = session::spawn(rt.handle(), target(&agent), pyrowave_options());
    let events = collect(&rt, &mut h, Duration::from_secs(15), |ev| {
        closed(ev).is_some()
    });
    let close = closed(&events).unwrap();
    assert_eq!(close.fallback_reason(), Some("stream_lost"), "{close:?}");
}
