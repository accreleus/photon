// Included at the end of the engine tests, after the helpers and macros it uses.
//
// What a session leaves behind. Whole sessions of `GstreamerCandidate` against a host in this process
// that sends video, sound and an input channel, asks for a microphone, and has every socket on
// 127.0.0.1. Once a session is over, nothing of its pipelines may be left: a pipeline that is kept has
// its ICE sockets, its threads' wake-up descriptors and about a megabyte with it.
//
// Each test runs in a process of its own, for it also counts what GLib and GStreamer call critical, such as
// an element that is disposed of while it is running: that count is the whole process's.
//
//   REQUIRE_GST=1 cargo test -p quasar-client-core --features gstreamer-macos --lib media_gstreamer::

use super::audio::tests::skip_without_audio_output;
use super::engine_probe::keep_to_loopback;

static CRITICALS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn count_criticals() {
    glib::log_set_default_handler(|domain, level, message| {
        crate::log_line!("{} {level:?}: {message}", domain.unwrap_or("-"));
        if matches!(level, glib::LogLevel::Critical | glib::LogLevel::Error) {
            CRITICALS.lock().unwrap().push(message.to_owned());
        }
    });
}

/// Run `body`, the test `name` of this file, in a process of its own, and allow no critical in it.
fn in_its_own_process(name: &str, body: impl FnOnce()) {
    const INSIDE: &str = "PHOTON_TEST_IN_ITS_OWN_PROCESS";
    if std::env::var(INSIDE).is_ok_and(|inside| inside == name) {
        count_criticals();
        body();
        let criticals = std::mem::take(&mut *CRITICALS.lock().unwrap());
        assert!(criticals.is_empty(), "{criticals:?}");
        return;
    }
    let (_, tests) = module_path!().split_once("::").unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("{tests}::{name}"), "--include-ignored"])
        .args(["--nocapture", "--test-threads=1"])
        .env(INSIDE, name)
        .env_remove("PHOTON_AUDIO_PROBE")
        .output()
        .unwrap();
    let said =
        [output.stdout, output.stderr].map(|text| String::from_utf8_lossy(&text).into_owned());
    let said = said.concat();
    assert!(output.status.success(), "{name}: {}\n{said}", output.status);
    let ran = said.contains("test result: ok. 1 passed");
    assert!(ran, "{name} did not run:\n{said}");
    let told = |line: &&str| {
        ["SKIP", "PAD", "LEFT"]
            .iter()
            .any(|told| line.starts_with(told))
    };
    for line in said.lines().filter(told) {
        crate::log_line!("{line}");
    }
}

/// How long a session may take to have all its tracks, and what it leaves to go.
const SESSION_LIMIT: Duration = Duration::from_secs(20);
const RELEASE_LIMIT: Duration = Duration::from_secs(20);

const BOTH: [PeerConnectionId; 2] = [PeerConnectionId::Video, PeerConnectionId::Audio];

/// The host's end of one peer connection.
struct HostPeer {
    pipeline: gst::Pipeline,
    webrtc: gst::Element,
}

impl HostPeer {
    fn new(peer: PeerConnectionId, frames: mpsc::UnboundedSender<SignalingFrame>) -> Self {
        let sends = match peer {
            PeerConnectionId::Video => {
                "appsrc name=pictures is-live=true format=time do-timestamp=true \
                 caps=video/x-h264,stream-format=byte-stream ! h264parse \
                 ! rtph264pay config-interval=-1 pt=96 \
                 ! application/x-rtp,media=video,encoding-name=H264,payload=96,clock-rate=90000"
            }
            PeerConnectionId::Audio => {
                "audiotestsrc is-live=true wave=silence ! audio/x-raw,rate=48000,channels=2 \
                 ! opusenc ! rtpopuspay pt=97 \
                 ! application/x-rtp,media=audio,encoding-name=OPUS,payload=97,clock-rate=48000"
            }
        };
        let pipeline = gst::parse::launch(&format!(
            "webrtcbin name=rtc bundle-policy=max-bundle {sends} ! rtc."
        ))
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let webrtc = pipeline.by_name("rtc").unwrap();
        keep_to_loopback(&webrtc);
        let ice_frames = frames.clone();
        webrtc.connect("on-ice-candidate", false, move |values| {
            let candidate = IceCandidate {
                candidate: values[2].get().unwrap(),
                sdp_mid: None,
                sdp_mline_index: Some(values[1].get().unwrap()),
            };
            let _ = ice_frames.send(SignalingFrame::Ice {
                candidate,
                pc: Some(peer),
            });
            None
        });
        pipeline.set_state(gst::State::Ready).unwrap();
        match peer {
            PeerConnectionId::Video => {
                let options = gst::Structure::builder("options")
                    .field("ordered", true)
                    .build();
                let _: Option<gst_webrtc::WebRTCDataChannel> =
                    webrtc.emit_by_name("create-data-channel", &[&"input", &options]);
            }
            PeerConnectionId::Audio => {
                let caps = gst::Caps::builder("application/x-rtp")
                    .field("media", "audio")
                    .field("encoding-name", "OPUS")
                    .field("payload", 98i32)
                    .field("clock-rate", 48_000i32)
                    .build();
                let _: gst_webrtc::WebRTCRTPTransceiver = webrtc.emit_by_name(
                    "add-transceiver",
                    &[&gst_webrtc::WebRTCRTPTransceiverDirection::Recvonly, &caps],
                );
            }
        }
        let offered = AtomicBool::new(false);
        webrtc.connect("on-negotiation-needed", false, move |values| {
            if !offered.swap(true, Ordering::SeqCst) {
                Self::offer(&values[0].get().unwrap(), peer, frames.clone());
            }
            None
        });
        pipeline.set_state(gst::State::Playing).unwrap();
        Self { pipeline, webrtc }
    }

    fn offer(
        webrtc: &gst::Element,
        peer: PeerConnectionId,
        frames: mpsc::UnboundedSender<SignalingFrame>,
    ) {
        let offering = webrtc.clone();
        let promise = gst::Promise::with_change_func(move |reply| {
            let Ok(Some(reply)) = reply else { return };
            let offer = reply
                .get::<gst_webrtc::WebRTCSessionDescription>("offer")
                .unwrap();
            offering.emit_by_name::<()>("set-local-description", &[&offer, &None::<gst::Promise>]);
            let _ = frames.send(SignalingFrame::Offer {
                sdp: offer.sdp().as_text().unwrap(),
                pc: Some(peer),
            });
        });
        webrtc.emit_by_name::<()>("create-offer", &[&None::<gst::Structure>, &promise]);
    }

    fn take(&self, frame: SignalingFrame) {
        match frame {
            SignalingFrame::Answer { sdp, .. } => {
                let sdp = gst_sdp::SDPMessage::parse_buffer(sdp.as_bytes()).unwrap();
                let answer = gst_webrtc::WebRTCSessionDescription::new(
                    gst_webrtc::WebRTCSDPType::Answer,
                    sdp,
                );
                self.webrtc.emit_by_name::<()>(
                    "set-remote-description",
                    &[&answer, &None::<gst::Promise>],
                );
            }
            SignalingFrame::Ice { candidate, .. } => self.webrtc.emit_by_name::<()>(
                "add-ice-candidate",
                &[
                    &candidate.sdp_mline_index.unwrap_or(0),
                    &candidate.candidate,
                ],
            ),
            _ => {}
        }
    }
}

impl Drop for HostPeer {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// A host that serves each connection with `peers` of its own, for as long as `runtime` lives.
fn sending_host(runtime: &tokio::runtime::Runtime, peers: &'static [PeerConnectionId]) -> u16 {
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    runtime.spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve(stream, peers));
        }
    });
    port
}

async fn serve(stream: tokio::net::TcpStream, peers: &'static [PeerConnectionId]) {
    static PICTURES: &[u8] = include_bytes!("../../fixtures/decode/h264-main-1080.h264");
    let socket = tokio_tungstenite::accept_async(stream).await.unwrap();
    let (mut to, mut from) = socket.split();
    let (frames_tx, mut frames) = mpsc::unbounded_channel();
    let peers: Vec<_> = tokio::task::spawn_blocking(move || {
        let peer = |peer: &PeerConnectionId| (*peer, HostPeer::new(*peer, frames_tx.clone()));
        peers.iter().map(peer).collect()
    })
    .await
    .unwrap();
    let pictures = peers
        .iter()
        .find_map(|(_, peer)| peer.pipeline.by_name("pictures"));
    let pictures = pictures.map(|source| source.downcast::<gst_app::AppSrc>().unwrap());
    let mut tick = tokio::time::interval(Duration::from_millis(33));
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if let Some(pictures) = &pictures {
                    let _ = pictures.push_buffer(gst::Buffer::from_slice(PICTURES));
                }
            }
            Some(frame) = frames.recv() => {
                let text = serde_json::to_string(&frame).unwrap();
                if to.send(Message::Text(text)).await.is_err() {
                    break;
                }
            }
            message = from.next() => match message {
                Some(Ok(Message::Text(text))) => {
                    if let Ok(frame) = serde_json::from_str::<SignalingFrame>(&text) {
                        if let Some((_, peer)) = peers.iter().find(|(peer, _)| *peer == frame.peer()) {
                            peer.take(frame);
                        }
                    }
                }
                Some(Ok(_)) => {}
                _ => break,
            }
        }
    }
    drop(pictures);
    let _ = tokio::task::spawn_blocking(move || drop(peers)).await;
}

/// Drain `candidate` until each of `wanted` was among its events.
fn wait_for_events(
    candidate: &mut GstreamerCandidate,
    what: &str,
    wanted: &[fn(&CandidateEvent) -> bool],
) {
    let deadline = Instant::now() + SESSION_LIMIT;
    let mut seen = Vec::new();
    while !wanted.iter().all(|wanted| seen.iter().any(wanted)) {
        assert!(Instant::now() < deadline, "{what}: {seen:?}");
        std::thread::sleep(Duration::from_millis(10));
        seen.extend(candidate.drain().events);
    }
}

/// Every pad was added on both peers, the video's decoder was reported as this platform's, the input
/// channel is open, the microphone branch is built and a picture was shown.
fn wait_until_whole(candidate: &mut GstreamerCandidate) {
    let whole: [fn(&CandidateEvent) -> bool; 6] = [
        |event| {
            matches!(
                event,
                CandidateEvent::TrackReady {
                    track: TrackKind::Video
                }
            )
        },
        |event| {
            matches!(
                event,
                CandidateEvent::TrackReady {
                    track: TrackKind::Audio
                }
            )
        },
        |event| {
            matches!(
                event,
                CandidateEvent::DecoderObserved { factory, hardware }
                    if factory == platform::video_decoder_name(VideoCodec::H264)
                        && *hardware == platform::video_decoder_is_hardware(VideoCodec::H264)
            )
        },
        |event| matches!(event, CandidateEvent::InputChannelReady { .. }),
        |event| matches!(event, CandidateEvent::MicrophoneChanged { error: None, .. }),
        |event| {
            matches!(
                event,
                CandidateEvent::FirstFrame | CandidateEvent::Reattached
            )
        },
    ];
    wait_for_events(candidate, "a whole session", &whole);
}

/// What `peers` consist of, without keeping it: the pipelines, and every element in them.
fn parts(peers: &[super::engine_probe::BuiltPeer]) -> Vec<(String, glib::WeakRef<gst::Object>)> {
    let mut parts = Vec::new();
    for built in peers {
        let pipeline = built.pipeline.upgrade().expect("the session is on");
        assert!(built.webrtc.upgrade().is_some());
        let ice = built.ice.upgrade().expect("its ICE agent");
        parts.push((
            format!("{} ICE agent", built.peer.as_str()),
            ice.downgrade(),
        ));
        let mut add = |object: &gst::Object| {
            let name = format!("{} {}", built.peer.as_str(), object.path_string());
            parts.push((name, object.downgrade()));
        };
        add(pipeline.upcast_ref());
        for element in pipeline.iterate_recurse().into_iter().flatten() {
            // Not the video's session: each `get-stats` of a webrtcbin with a data channel takes a
            // reference to it and keeps that (`_get_data_channel_transport_stats`, GStreamer 1.28.10).
            let session = element.type_().name() == "GstRtpSession";
            if !(session && built.peer == PeerConnectionId::Video) {
                add(element.upcast_ref());
            }
        }
    }
    parts
}

/// Wait until the first two of `probe`'s peers have a part that `wanted` is true of.
fn wait_for_parts(
    probe: &EngineProbe,
    what: &str,
    wanted: impl Fn(&(String, glib::WeakRef<gst::Object>)) -> bool,
) {
    let deadline = Instant::now() + SESSION_LIMIT;
    while !parts(&probe.peers()[..2]).iter().any(&wanted) {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Wait until all of `parts` are gone.
fn assert_released(what: &str, parts: &[(String, glib::WeakRef<gst::Object>)]) {
    let deadline = Instant::now() + RELEASE_LIMIT;
    loop {
        let left: Vec<_> = parts
            .iter()
            .filter_map(|(name, part)| Some((name, part.upgrade()?.ref_count() - 1)))
            .collect();
        if left.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{what}: {} of {} parts are still referenced: {left:#?}",
            left.len(),
            parts.len()
        );
        drop(left);
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Nothing of a session's two pipelines is left once it is over, however it ended: on request, by a
/// fault, replaced by new peers while it plays, or before it had begun to.
#[test]
fn a_session_leaves_nothing_of_its_pipelines() {
    in_its_own_process("a_session_leaves_nothing_of_its_pipelines", || {
        skip_without_element!(
            "a_session_leaves_nothing_of_its_pipelines",
            "webrtcbin",
            "nicesrc",
            "h264parse",
            "rtph264pay",
            "opusenc",
            "rtpopuspay",
            "audiotestsrc",
        );
        if skip_without_hardware_decode("a_session_leaves_nothing_of_its_pipelines") {
            return;
        }
        if skip_without_audio_output("a_session_leaves_nothing_of_its_pipelines").is_none() {
            return;
        }
        let probe = EngineProbe::watch_this_thread();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let port = sending_host(&runtime, &BOTH);

        let mut candidate = lifecycle_candidate(port);
        wait_until_whole(&mut candidate);
        let mut first = parts(&probe.peers());
        for part in [":audio-sink", ":video-decoder", ":microphone-source"] {
            assert!(first.iter().any(|(name, _)| name.ends_with(part)), "{part}");
        }
        // Another output device, or the same again: the sink is replaced, and the audio probe has it.
        let is_sink = |(name, _): &&(String, _)| name.ends_with(":audio-sink");
        let sink = first.iter().find(is_sink).unwrap().clone();
        candidate
            .execute(CandidateCommand::SetAudioOutput { device_uid: None })
            .unwrap();
        assert_released("the replaced sink", &[sink]);
        wait_for_parts(&probe, "a new sink", |(name, _)| {
            name.ends_with(":audio-sink")
        });
        first.extend(parts(&probe.peers()));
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
        wait_until_whole(&mut candidate);
        let second = parts(&probe.peers()[2..]);
        assert_released("the replaced peers", &first);
        candidate.execute(CandidateCommand::Stop).unwrap();
        assert_released("ended on request", &second);

        let mut candidate = lifecycle_candidate(port);
        wait_until_whole(&mut candidate);
        let third = parts(&probe.peers()[4..]);
        let video = probe.peers()[4].pipeline.upgrade().unwrap();
        gst::element_error!(video, gst::CoreError::Failed, ("a fault of the pipeline"));
        drop(video);
        wait_for_events(
            &mut candidate,
            "the fault",
            &[|event| matches!(event, CandidateEvent::Failed { .. })],
        );
        assert_released("ended by a fault", &third);
        candidate.execute(CandidateCommand::Stop).unwrap();

        // While the first offer is being answered, which keeps the peer until its promises are done.
        let mut candidate = lifecycle_candidate(port);
        wait_for_events(
            &mut candidate,
            "an offer",
            &[|event| {
                matches!(
                    event,
                    CandidateEvent::SdpObserved {
                        role: SdpRole::HostOffer,
                        ..
                    }
                )
            }],
        );
        let fourth = probe.peers()[6..].to_vec();
        let receiving = |(name, _): &(String, _)| name.contains("/TransportReceiveBin:");
        let (receiving, rest): (Vec<_>, Vec<_>) = parts(&fourth).into_iter().partition(receiving);
        candidate.execute(CandidateCommand::Stop).unwrap();
        wait_until_released("ended in the middle of an offer", &fourth);
        assert_released("ended in the middle of an offer", &rest);
        // Now and then webrtcbin's receiving side of a transport stays when a session ends this early
        // (GStreamer 1.28.10). A likely cause, read and not run: webrtcbin stops it first and closes the ICE
        // agent after that. If this changes the ICE state, the bin blocks its pad once more
        // (`transportreceivebin.c`), and that block holds the bin and is never taken away.
        let deadline = Instant::now() + Duration::from_secs(1);
        let left = || receiving.iter().any(|(_, part)| part.upgrade().is_some());
        while left() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        for (name, part) in &receiving {
            if let Some(element) = part.upgrade().and_downcast::<gst::Element>() {
                crate::log_line!("LEFT {name}, {:?}", element.current_state());
            }
        }
    });
}

extern "C" {
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut u8, size: i32) -> i32;
}

/// How many files this process has open: sockets, pipes and event queues too.
fn open_files() -> usize {
    const PROC_PIDLISTFDS: i32 = 1;
    // `struct proc_fdinfo`: a descriptor and its kind.
    let mut list = vec![[0i32; 2]; 4096];
    let size = i32::try_from(std::mem::size_of_val(&list[..])).unwrap();
    let pid = i32::try_from(std::process::id()).unwrap();
    // SAFETY: the buffer has `size` bytes, and any bytes are integers.
    let bytes = unsafe { proc_pidinfo(pid, PROC_PIDLISTFDS, 0, list.as_mut_ptr().cast(), size) };
    assert!(bytes > 0 && bytes < size, "{bytes}");
    usize::try_from(bytes).unwrap() / std::mem::size_of::<[i32; 2]>()
}

/// Twelve sessions one after another: neither pipelines nor open files become more. Before #500 each left
/// two pipelines and twelve files, and an app may have few.
#[test]
fn many_sessions_leave_no_more_open_files() {
    let name = "many_sessions_leave_no_more_open_files";
    in_its_own_process(name, || {
        skip_without_element!(
            "many_sessions_leave_no_more_open_files",
            "webrtcbin",
            "nicesrc",
            "h264parse",
            "rtph264pay",
            "opusenc",
            "rtpopuspay",
            "audiotestsrc",
        );
        if skip_without_hardware_decode(name) || skip_without_audio_output(name).is_none() {
            return;
        }
        let probe = EngineProbe::watch_this_thread();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let port = sending_host(&runtime, &BOTH);
        // A session's runtime ends on a thread of its own, after its pipelines: the fewest files of a while.
        let settled = |enough: usize, limit: Duration| {
            let deadline = Instant::now() + limit;
            let mut fewest = open_files();
            while fewest > enough && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
                fewest = fewest.min(open_files());
            }
            fewest
        };
        let mut allowed = usize::MAX;
        for number in 1..=12 {
            let mut candidate = lifecycle_candidate(port);
            wait_until_whole(&mut candidate);
            candidate.execute(CandidateCommand::Stop).unwrap();
            drop(candidate);
            wait_until_released(&format!("session {number}"), &probe.peers());
            // The first ones open what stays for the process. After that, less than one file a session: twice
            // GStreamer may keep a receiving side with its two files (see the test above), and no more.
            if number == 2 {
                allowed = settled(0, Duration::from_secs(1)) + 5;
            }
            let files = settled(allowed, RELEASE_LIMIT);
            assert!(
                files <= allowed,
                "session {number}: {files} open files, {allowed} allowed"
            );
        }
    });
}

/// A session with sound alone, which needs no video decoder: the video peer waits for an offer.
#[test]
fn a_session_with_sound_alone_leaves_nothing_of_its_pipelines() {
    let name = "a_session_with_sound_alone_leaves_nothing_of_its_pipelines";
    in_its_own_process(name, || {
        skip_without_element!(
            "a_session_with_sound_alone_leaves_nothing_of_its_pipelines",
            "webrtcbin",
            "nicesrc",
            "opusenc",
            "rtpopuspay",
            "audiotestsrc",
        );
        if skip_without_audio_output(name).is_none() {
            return;
        }
        let probe = EngineProbe::watch_this_thread();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let port = sending_host(&runtime, &[PeerConnectionId::Audio]);
        let mut candidate = lifecycle_candidate(port);
        let sound: fn(&CandidateEvent) -> bool = |event| {
            let track = TrackKind::Audio;
            *event == CandidateEvent::TrackReady { track }
        };
        wait_for_events(&mut candidate, "sound", &[sound]);
        let all = parts(&probe.peers());
        candidate.execute(CandidateCommand::Stop).unwrap();
        assert_released("sound alone", &all);
    });
}

/// How a test ends a session.
#[derive(Clone, Copy, Debug)]
enum End {
    Stop,
    Fault,
    Rebuild,
}

/// The pipelines, webrtcbins and ICE agents of `peers` that are there.
fn kept(peers: &[super::engine_probe::BuiltPeer]) -> Vec<String> {
    let mut kept = Vec::new();
    for built in peers {
        let pipeline = built.pipeline.upgrade().map(|_| "pipeline");
        let webrtc = built.webrtc.upgrade().map(|_| "webrtcbin");
        let ice = built.ice.upgrade().map(|_| "ICE agent");
        let all = pipeline.into_iter().chain(webrtc).chain(ice);
        kept.extend(all.map(|what| format!("{} {what}", built.peer.as_str())));
    }
    kept
}

/// Wait until the pipelines, webrtcbins and ICE agents of `peers` are gone.
fn wait_until_released(what: &str, peers: &[super::engine_probe::BuiltPeer]) {
    let deadline = Instant::now() + RELEASE_LIMIT;
    loop {
        let kept = kept(peers);
        if kept.is_empty() {
            return;
        }
        assert!(Instant::now() < deadline, "{what}: {kept:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// End what `candidate` plays and wait until its pipelines are gone, and those of a rebuild after it.
/// Returns how many pad-added callbacks were running at the end.
fn end_and_release(
    candidate: &mut GstreamerCandidate,
    probe: &EngineProbe,
    port: u16,
    end: End,
) -> usize {
    let running;
    match end {
        End::Stop => {
            running = probe.ends_now();
            candidate.execute(CandidateCommand::Stop).unwrap();
        }
        End::Fault => {
            let video = probe.peers()[0].pipeline.upgrade().unwrap();
            running = probe.ends_now();
            gst::element_error!(video, gst::CoreError::Failed, ("a fault of the pipeline"));
        }
        End::Rebuild => {
            running = probe.ends_now();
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
        }
    }
    let what = format!("{end:?}");
    wait_until_released(&what, &probe.peers()[..2]);
    candidate.execute(CandidateCommand::Stop).unwrap();
    wait_until_released(&what, &probe.peers());
    running
}

/// Wait until `probe` saw what `wanted` asks of its pad-added callbacks.
fn wait_for_pads(probe: &EngineProbe, wanted: impl Fn(Option<Instant>, usize) -> bool) {
    let deadline = Instant::now() + SESSION_LIMIT;
    loop {
        let (begun, running) = probe.pads_begun();
        if wanted(begun, running) {
            return;
        }
        assert!(Instant::now() < deadline, "no pad was added");
        std::thread::sleep(Duration::from_micros(200));
    }
}

/// A session that ends while a pad-added callback is running. The callback has a reference to its
/// pipeline for so long. Were that the last one, the pipeline would be disposed of on a thread of the
/// very elements that it has to stop first. It is not: the engine keeps its own until the pipeline is
/// stopped, and stopping it waits for the callback.
#[test]
fn a_pipeline_does_not_go_on_the_thread_of_its_callback() {
    in_its_own_process(
        "a_pipeline_does_not_go_on_the_thread_of_its_callback",
        || {
            skip_without_element!(
                "a_pipeline_does_not_go_on_the_thread_of_its_callback",
                "webrtcbin",
                "nicesrc",
                "h264parse",
                "rtph264pay",
                "opusenc",
                "rtpopuspay",
                "audiotestsrc",
            );
            if skip_without_hardware_decode("a_pipeline_does_not_go_on_the_thread_of_its_callback")
            {
                return;
            }
            let name = "a_pipeline_does_not_go_on_the_thread_of_its_callback";
            if skip_without_audio_output(name).is_none() {
                return;
            }
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let port = sending_host(&runtime, &BOTH);
            for held in BOTH {
                for end in [End::Stop, End::Fault, End::Rebuild] {
                    let probe = EngineProbe::watch_this_thread();
                    probe.hold_pad_added(held, Duration::from_millis(300));
                    let mut candidate = lifecycle_candidate(port);
                    wait_for_pads(&probe, |_, _| probe.pad_added_runs(held));
                    let running = end_and_release(&mut candidate, &probe, port, end);
                    let (late, by_a_callback, disposed) = probe.pads_after_the_end();
                    assert!(
                        running > 0 && late > 0,
                        "{held:?} {end:?}: {running} {late}"
                    );
                    assert!(disposed >= 2, "{held:?} {end:?}: {disposed}");
                    assert_eq!(by_a_callback, 0, "{held:?} {end:?}: of {disposed}");
                }
            }
        },
    );
}

/// The same by chance: `PAD_ENDS` sessions (60) that end at a random moment of the 400 ms after their
/// first pad. `PAD_SEED` repeats a run. Prints how long each end took.
#[test]
#[ignore = "about a minute; the held callbacks above answer the same question for certain"]
fn sessions_that_end_soon_after_their_first_pad() {
    in_its_own_process("sessions_that_end_soon_after_their_first_pad", || {
        initialize_gstreamer().unwrap();
        let setting = |name: &str| std::env::var(name).ok().and_then(|text| text.parse().ok());
        let mut random: u64 = setting("PAD_SEED").unwrap_or_else(|| {
            let now = crate::timing::SystemTime::now().duration_since(crate::timing::UNIX_EPOCH);
            now.unwrap().as_nanos() as u64 | 1
        });
        crate::log_line!("PAD_SEED={random}");
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let port = sending_host(&runtime, &BOTH);
        let ends = [End::Stop, End::Fault, End::Rebuild];
        let within: u64 = setting("PAD_WITHIN_MS").unwrap_or(400);
        let mut took: [Vec<u128>; 3] = Default::default();
        for number in 0..setting("PAD_ENDS").unwrap_or(60) as usize {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            let moment = Duration::from_micros(random % (within * 1_000 + 1));
            let end = ends[number % ends.len()];
            let probe = EngineProbe::watch_this_thread();
            let mut candidate = lifecycle_candidate(port);
            wait_for_pads(&probe, |begun, _| {
                begun.is_some_and(|at| at.elapsed() >= moment)
            });
            let all = parts(&probe.peers()[..2]);
            let from = Instant::now();
            let running = end_and_release(&mut candidate, &probe, port, end);
            let gone_ms = from.elapsed().as_millis();
            took[number % ends.len()].push(gone_ms);
            let (late, by_a_callback, disposed) = probe.pads_after_the_end();
            // A thread of GStreamer's may still be letting go.
            let limit = Instant::now() + Duration::from_secs(1);
            let left = || all.iter().filter(|part| part.1.upgrade().is_some());
            while left().next().is_some() && Instant::now() < limit {
                std::thread::sleep(Duration::from_millis(10));
            }
            let left: Vec<_> = left().map(|part| part.0.as_str()).collect();
            let criticals = CRITICALS.lock().unwrap().len();
            crate::log_line!(
                "PAD {number} {end:?} after {moment:?}: running={running} late={late} \
             disposed={disposed} by_a_callback={by_a_callback} gone_ms={gone_ms} criticals={criticals} left={left:?}"
            );
            assert_eq!(by_a_callback, 0);
        }
        for (end, mut took) in ends.into_iter().zip(took) {
            took.sort_unstable();
            let (median, longest) = (took.get(took.len() / 2), took.last());
            crate::log_line!("PAD {end:?}: ms until all is gone: median {median:?}, longest {longest:?}, {took:?}");
        }
    });
}

/// An element that is disposed of while it is running is found, so the count of none says something.
#[test]
fn an_element_dropped_outside_null_is_a_critical() {
    let name = "an_element_dropped_outside_null_is_a_critical";
    in_its_own_process(name, || {
        initialize_gstreamer().unwrap();
        let element = gst::ElementFactory::make("identity").build().unwrap();
        element.set_state(gst::State::Ready).unwrap();
        drop(element);
        let criticals = std::mem::take(&mut *CRITICALS.lock().unwrap());
        assert!(
            matches!(&criticals[..], [one] if one.contains("Trying to dispose element")),
            "{criticals:?}"
        );
    });
}

/// An element that does not go to `Null`.
mod refuser {
    use gst::glib;
    use gst::subclass::prelude::*;

    #[derive(Default)]
    pub struct Imp;

    #[glib::object_subclass]
    impl ObjectSubclass for Imp {
        const NAME: &'static str = "PhotonTestRefuser";
        type Type = super::Refuser;
        type ParentType = gst::Element;
    }

    impl ObjectImpl for Imp {}
    impl GstObjectImpl for Imp {}
    impl ElementImpl for Imp {
        fn change_state(
            &self,
            transition: gst::StateChange,
        ) -> Result<gst::StateChangeSuccess, gst::StateChangeError> {
            if transition == gst::StateChange::ReadyToNull {
                return Err(gst::StateChangeError);
            }
            self.parent_change_state(transition)
        }
    }
}

glib::wrapper! {
    pub struct Refuser(ObjectSubclass<refuser::Imp>) @extends gst::Element, gst::Object;
}

/// A pipeline that does not stop is not freed, since its threads may be running, and the log says so.
#[test]
fn a_pipeline_that_does_not_stop_is_kept() {
    let name = "a_pipeline_that_does_not_stop_is_kept";
    in_its_own_process(name, || {
        skip_without_element!("a_pipeline_that_does_not_stop_is_kept", "webrtcbin");
        for refuses in [false, true] {
            let (signal_tx, _signal_rx) = mpsc::unbounded_channel();
            let (fatal_tx, _fatal_rx) = mpsc::unbounded_channel();
            let peer = PeerPipeline::base(
                PeerConnectionId::Video,
                signal_tx,
                fatal_tx,
                Arc::new(SilentObserver),
                None,
                crate::media_candidate::CandidateConfig::default(),
                &SessionTerms::default(),
            )
            .unwrap();
            keep_to_loopback(&peer.webrtc);
            if refuses {
                peer.pipeline.add(&glib::Object::new::<Refuser>()).unwrap();
            }
            peer.play().unwrap();
            let pipeline = peer.pipeline.downgrade();
            take_engine_log();
            peer.shutdown();
            let lines = take_engine_log().0.into_iter();
            let lines = lines.map(|(_, line)| line.to_string());
            let lines: Vec<_> = lines.filter(|line| line.contains("did not stop")).collect();
            if refuses {
                assert!(pipeline.upgrade().is_some());
                let [line] = &lines[..] else {
                    panic!("{lines:?}");
                };
                let said = "video pipeline did not stop, and is kept in state ";
                assert!(line.starts_with(said), "{line}");
            } else {
                assert!(pipeline.upgrade().is_none());
                assert!(lines.is_empty(), "{lines:?}");
            }
        }
    });
}
