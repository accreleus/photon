//! P9-03 feasibility spike — native libwebrtc answerer against the LIVE Quasar server.
//!
//! Proves the three go/no-go axes:
//!   1. platform matrix  — this binary builds + links the prebuilt LiveKit libwebrtc (m137)
//!                         on macOS arm64 (a successful build is the evidence).
//!   2. H.264 main/high  — connects as a `signaling.md` answerer to the live node-agent
//!                         webrtcbin sender (via the control-plane relay), decodes the
//!                         stream, and records the negotiated H.264 profile + decoded-frame
//!                         evidence (first-IDR latency, sustained fps, frame dims).
//!   3. decoder factory  — see GATE-RESULT.md; determined by source inspection (the crate
//!                         exposes no VideoDecoderFactory injection — fallback documented).
//!
//! Throwaway: not a workspace member, not production code.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use futures_util::{SinkExt, StreamExt};
use libwebrtc::peer_connection::TrackEvent;
use libwebrtc::prelude::*;
use libwebrtc::video_stream::native::NativeVideoStream;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

/// CLI config, all overridable by env so the same binary drives aux-infra and lab-host.
struct Cfg {
    api: String,        // e.g. http://192.0.2.8:8080
    email: String,
    password: String,
    username: String,
    app_substr: String, // substring match against the app library
    profile_id: Option<String>,
    run_secs: u64,
    stack: String,
}

impl Cfg {
    fn from_env() -> Self {
        let stack = std::env::var("STACK").unwrap_or_else(|_| "aux-infra".into());
        let (api_default, app_default) = match stack.as_str() {
            "lab-host" => ("http://192.0.2.4:18080", "NV Bench Ball"),
            _ => ("http://192.0.2.8:8080", "Quasar Bench: Ball"),
        };
        Cfg {
            api: std::env::var("API").unwrap_or_else(|_| api_default.into()),
            email: std::env::var("EMAIL").unwrap_or_else(|_| "p9-03-native@quasar.local".into()),
            password: std::env::var("PASSWORD").unwrap_or_else(|_| "REDACTED-TEST-PASSWORD".into()),
            username: std::env::var("USERNAME").unwrap_or_else(|_| "p903native".into()),
            app_substr: std::env::var("APP").unwrap_or_else(|_| app_default.into()),
            profile_id: std::env::var("PROFILE_ID").ok(),
            run_secs: std::env::var("RUN_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(20),
            stack,
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    eprintln!("=== P9-03 native libwebrtc answerer spike (libwebrtc m137) ===");
    let cfg = Cfg::from_env();
    eprintln!("stack={} api={}", cfg.stack, cfg.api);

    let http = reqwest::Client::new();

    // --- auth: register (idempotent) + login ----------------------------------
    let _ = http
        .post(format!("{}/v1/auth/register", cfg.api))
        .json(&json!({"email": cfg.email, "username": cfg.username, "password": cfg.password}))
        .send()
        .await;
    // NOTE: the deployed control-plane predates P9-01 and rejects the optional
    // client_version/contract_version login fields ("malformed JSON body", 400). Send the
    // plain Phase-1 login shape; the P9-01 handshake is a server-side (monorepo) concern.
    let login: Value = http
        .post(format!("{}/v1/auth/login", cfg.api))
        .json(&json!({ "email": cfg.email, "password": cfg.password }))
        .send()
        .await
        .context("login request")?
        .error_for_status()
        .context("login status")?
        .json()
        .await?;
    let token = login["access_token"].as_str().ok_or_else(|| anyhow!("no access_token"))?.to_string();
    eprintln!("auth: logged in as {}", cfg.email);

    // --- capability report: native client advertises H.264 main/high decode ----
    // This is the eligibility surface (native-client.md): a native client that reports
    // decode.h264.profiles incl. "high" is what unlocks the server offering main/high.
    let device_key = format!("p9-03-spike-{}", cfg.stack);
    let cap = json!({
        "device_key": device_key,
        "capabilities": {
            "report_version": 1, "client_type": "native",
            "client_name": "quasar-native-macos-spike", "client_version": env!("CARGO_PKG_VERSION"),
            "platform": "macOS", "os": {"name": "macOS", "arch": "arm64"},
            "codecs": {"h264": true, "hevc": true, "av1": false, "vp9": false},
            "max_decode_height": 2160,
            "decode": {"h264": {"hw": true, "profiles": ["constrained-baseline","main","high"],
                                "levels": ["4.2","5.1"], "max_height": 2160}},
            "audio": {"channels": 2, "sample_rate": 48000, "codecs": ["opus"]}
        }
    });
    let cap_resp = http
        .post(format!("{}/v1/me/devices", cfg.api))
        .bearer_auth(&token)
        .json(&cap)
        .send()
        .await;
    match cap_resp {
        Ok(r) => eprintln!("capability report: POST /v1/me/devices -> {}", r.status()),
        Err(e) => eprintln!("capability report: failed (non-fatal): {e}"),
    }

    // --- pick app -------------------------------------------------------------
    let apps: Value = http
        .get(format!("{}/v1/apps", cfg.api))
        .bearer_auth(&token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let want = cfg.app_substr.to_lowercase();
    let app_id = apps["items"]
        .as_array()
        .and_then(|items| {
            items.iter().find(|a| {
                a["name"].as_str().map(|n| n.to_lowercase().contains(&want)).unwrap_or(false)
            })
        })
        .and_then(|a| a["id"].as_str())
        .ok_or_else(|| anyhow!("app not found: {}", cfg.app_substr))?
        .to_string();
    eprintln!("app: {} -> {}", cfg.app_substr, app_id);

    // --- launch session -------------------------------------------------------
    let mut launch_body = json!({"app_id": app_id});
    if let Some(p) = &cfg.profile_id {
        launch_body["profile_id"] = json!(p);
    }
    // Explicit stream override (admin/debug path, control-api.md): force an H.264 profile
    // regardless of the app/profile default. This is how a native client gets a real
    // `high` stream today, ahead of the capability-handshake auto-path (P9-08 / monorepo).
    if let Ok(prof) = std::env::var("H264_PROFILE") {
        launch_body["stream"] = json!({ "h264_profile": prof });
    }
    let launch: Value = http
        .post(format!("{}/v1/sessions", cfg.api))
        .bearer_auth(&token)
        .json(&launch_body)
        .send()
        .await?
        .error_for_status()
        .context("launch (POST /v1/sessions)")?
        .json()
        .await?;
    let sid = launch["session"]["id"].as_str().ok_or_else(|| anyhow!("no session id"))?.to_string();
    let h264_profile = launch["session"]["stream"]["h264_profile"].as_str().unwrap_or("?").to_string();
    let (w, h, fps) = (
        launch["session"]["stream"]["width"].as_i64().unwrap_or(0),
        launch["session"]["stream"]["height"].as_i64().unwrap_or(0),
        launch["session"]["stream"]["fps"].as_i64().unwrap_or(0),
    );
    let mut sig_url = launch["signaling"]["url"].as_str().ok_or_else(|| anyhow!("no signaling url"))?.to_string();
    let sig_token = launch["signaling"]["token"].as_str().ok_or_else(|| anyhow!("no signaling token"))?.to_string();
    eprintln!(
        "launch: sid={sid} server-side h264_profile={h264_profile} {w}x{h}@{fps} profile_id={:?}",
        cfg.profile_id
    );

    // The control plane may emit a loopback/internal signaling host; rewrite it to the
    // API host we can actually reach from this Mac on the LAN.
    sig_url = rewrite_host(&sig_url, &cfg.api);
    let connect_url = format!("{sig_url}?token={sig_token}");
    eprintln!("signaling: {}", connect_url.replace(&sig_token, "<token>"));

    // --- poll until running ---------------------------------------------------
    for _ in 0..30 {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let st: Value = http
            .get(format!("{}/v1/sessions/{}", cfg.api, sid))
            .bearer_auth(&token)
            .send()
            .await?
            .json()
            .await?;
        let state = st["session"]["state"].as_str().unwrap_or("?");
        eprintln!("session state: {state}");
        if state == "running" {
            break;
        }
        if state == "failed" {
            delete_session(&http, &cfg.api, &token, &sid).await;
            return Err(anyhow!("session entered failed state"));
        }
    }

    // --- run the answerer; ensure we always tear the session down -------------
    let result = run_answerer(&connect_url, cfg.run_secs).await;
    delete_session(&http, &cfg.api, &token, &sid).await;

    let report = result?;
    // Final machine-readable verdict line on stdout (everything else is on stderr).
    let verdict = json!({
        "stack": cfg.stack,
        "server_h264_profile": h264_profile,
        "negotiated_offer_h264": report.offer_h264,
        "negotiated_answer_h264": report.answer_h264,
        "ice_connected": report.ice_connected,
        "first_video_frame_ms": report.first_frame_ms,
        "video_frames_decoded": report.frames,
        "sustained_fps": report.fps,
        "frame_dims": report.dims,
        "audio_track_present": report.audio_present,
        "offers_received": report.offers,
    });
    println!("{}", serde_json::to_string_pretty(&verdict)?);
    Ok(())
}

struct Report {
    offer_h264: Option<String>,
    answer_h264: Option<String>,
    ice_connected: bool,
    first_frame_ms: Option<u64>,
    frames: u64,
    fps: f64,
    dims: Option<String>,
    audio_present: bool,
    offers: u64,
}

async fn run_answerer(connect_url: &str, run_secs: u64) -> Result<Report> {
    let (ws, _) = tokio_tungstenite::connect_async(connect_url).await.context("ws connect")?;
    eprintln!("ws: connected");
    let (mut ws_sink, mut ws_stream) = ws.split();

    let factory = PeerConnectionFactory::default();
    let config = RtcConfiguration {
        ice_servers: vec![],
        continual_gathering_policy: ContinualGatheringPolicy::GatherOnce,
        ice_transport_type: IceTransportsType::All,
    };
    let pc = factory.create_peer_connection(config).context("create_peer_connection")?;

    // Channels bridging libwebrtc's sync callbacks into the async world.
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Message>();
    let (track_tx, mut track_rx) = mpsc::unbounded_channel::<MediaStreamTrack>();
    let ice_connected = Arc::new(AtomicBool::new(false));
    let frames = Arc::new(AtomicU64::new(0));
    let audio_present = Arc::new(AtomicBool::new(false));

    // local ICE candidates -> control plane
    {
        let out_tx = out_tx.clone();
        pc.on_ice_candidate(Some(Box::new(move |c: IceCandidate| {
            let msg = json!({
                "type": "ice",
                "candidate": {
                    "candidate": c.candidate(),
                    "sdpMid": c.sdp_mid(),
                    "sdpMLineIndex": c.sdp_mline_index(),
                }
            });
            let _ = out_tx.send(Message::Text(msg.to_string()));
        })));
    }
    // incoming remote track
    {
        let track_tx = track_tx.clone();
        let audio_present = audio_present.clone();
        pc.on_track(Some(Box::new(move |ev: TrackEvent| {
            match &ev.track {
                MediaStreamTrack::Video(_) => eprintln!("on_track: VIDEO {}", ev.track.id()),
                MediaStreamTrack::Audio(_) => {
                    audio_present.store(true, Ordering::Relaxed);
                    eprintln!("on_track: AUDIO {}", ev.track.id());
                }
            }
            let _ = track_tx.send(ev.track);
        })));
    }
    // connection state
    {
        let ice_connected = ice_connected.clone();
        pc.on_connection_state_change(Some(Box::new(move |s: PeerConnectionState| {
            eprintln!("pc state: {s:?}");
            if matches!(s, PeerConnectionState::Connected) {
                ice_connected.store(true, Ordering::Relaxed);
            }
        })));
    }

    // Writer task owns the ws sink.
    let writer = tokio::spawn(async move {
        while let Some(m) = out_rx.recv().await {
            if ws_sink.send(m).await.is_err() {
                break;
            }
        }
    });

    // Frame consumer: started when the video track arrives.
    let first_frame_ms = Arc::new(AtomicU64::new(0));
    let dims = Arc::new(std::sync::Mutex::new(None::<String>));
    {
        let frames = frames.clone();
        let first_frame_ms = first_frame_ms.clone();
        let dims = dims.clone();
        tokio::spawn(async move {
            if let Some(MediaStreamTrack::Video(vt)) = track_rx.recv().await {
                let start = Instant::now();
                let mut stream = NativeVideoStream::new(vt);
                while let Some(frame) = stream.next().await {
                    let n = frames.fetch_add(1, Ordering::Relaxed) + 1;
                    if n == 1 {
                        first_frame_ms.store(start.elapsed().as_millis() as u64, Ordering::Relaxed);
                        let d = format!("{}x{}", frame.buffer.width(), frame.buffer.height());
                        *dims.lock().unwrap() = Some(d.clone());
                        eprintln!(
                            "FIRST DECODED FRAME @ {} ms, {d}",
                            first_frame_ms.load(Ordering::Relaxed)
                        );
                    } else if n % 60 == 0 {
                        eprintln!("decoded {n} frames…");
                    }
                }
            }
        });
    }

    // Signaling read loop.
    let mut offer_h264: Option<String> = None;
    let mut answer_h264: Option<String> = None;
    let mut offers: u64 = 0;
    let deadline = Instant::now() + std::time::Duration::from_secs(run_secs + 15);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let next = tokio::time::timeout(remaining, ws_stream.next()).await;
        let msg = match next {
            Err(_) => break,   // overall timeout
            Ok(None) => break, // ws closed
            Ok(Some(Err(e))) => {
                eprintln!("ws error: {e}");
                break;
            }
            Ok(Some(Ok(m))) => m,
        };
        let txt = match msg {
            Message::Text(t) => t,
            Message::Close(_) => {
                eprintln!("ws: server closed");
                break;
            }
            _ => continue,
        };
        let v: Value = match serde_json::from_str(&txt) {
            Ok(v) => v,
            Err(_) => continue,
        };
        match v["type"].as_str() {
            Some("offer") => {
                offers += 1;
                let mut sdp = v["sdp"].as_str().unwrap_or_default().to_string();
                offer_h264 = parse_h264_profile(&sdp);
                eprintln!("<- offer (#{offers}); offer H.264 profile-level-id={:?}", offer_h264);
                // Profile reconciliation: the LiveKit prebuilt's VideoToolbox (ObjC) decoder
                // factory advertises Constrained-High (640c1f), not full High (64002a) or
                // full Main (4d). So a full-High/Main offer is either rejected or routed to
                // the software OpenH264 decoder (baseline-only → 0 frames). VideoToolbox
                // itself decodes the real High/Main bitstream fine (it reads the in-band
                // SPS); we only have to make WebRTC's SDP negotiation route to it. Rewrite
                // the offered profile-level-id to a VideoToolbox-advertised one.
                if let Ok(to) = std::env::var("MUNGE_H264_TO") {
                    if let Some(from) = offer_h264.as_ref().and_then(|s| s.split_whitespace().next()) {
                        let before = sdp.clone();
                        sdp = sdp.replace(
                            &format!("profile-level-id={from}"),
                            &format!("profile-level-id={to}"),
                        );
                        if sdp != before {
                            eprintln!("   munged offer profile-level-id {from} -> {to} (route to VideoToolbox; bitstream unchanged)");
                        }
                    }
                }
                if std::env::var("DUMP_SDP").is_ok() {
                    let _ = std::fs::write("/tmp/spike-offer.sdp", &sdp);
                    for l in sdp.lines().filter(|l| l.contains("profile-level-id") || l.starts_with("m=")) {
                        eprintln!("  offer| {l}");
                    }
                }
                pc.set_remote_description(SessionDescription::parse(&sdp, SdpType::Offer)?)
                    .await
                    .context("set_remote_description")?;
                let answer = pc.create_answer(AnswerOptions::default()).await.context("create_answer")?;
                let answer_sdp = answer.to_string();
                answer_h264 = parse_h264_profile(&answer_sdp);
                eprintln!("-> answer; answer H.264 profile-level-id={:?}", answer_h264);
                if std::env::var("DUMP_SDP").is_ok() {
                    let _ = std::fs::write("/tmp/spike-answer.sdp", &answer_sdp);
                    for l in answer_sdp.lines().filter(|l| l.contains("profile-level-id") || l.starts_with("m=")) {
                        eprintln!("  answer| {l}");
                    }
                }
                pc.set_local_description(answer).await.context("set_local_description")?;
                out_tx.send(Message::Text(json!({"type":"answer","sdp":answer_sdp}).to_string()))?;
            }
            Some("ice") => {
                let c = &v["candidate"];
                let cand = c["candidate"].as_str().unwrap_or_default();
                if cand.is_empty() {
                    continue;
                }
                let mid = c["sdpMid"].as_str().unwrap_or("0");
                let idx = c["sdpMLineIndex"].as_i64().unwrap_or(0) as i32;
                match IceCandidate::parse(mid, idx, cand) {
                    Ok(ic) => {
                        if let Err(e) = pc.add_ice_candidate(ic).await {
                            eprintln!("add_ice_candidate failed: {e}");
                        }
                    }
                    Err(e) => eprintln!("ice parse failed: {e}"),
                }
            }
            Some("bye") => {
                eprintln!("<- bye");
                break;
            }
            Some("error") => eprintln!("<- error: {}", v["message"]),
            _ => {}
        }
    }

    // let the consumer settle, then snapshot
    let run_window = std::time::Duration::from_secs(run_secs.min(5));
    tokio::time::sleep(run_window).await;
    // The on_ice_candidate callback (held by `pc`) owns an out_tx clone, so the writer
    // never sees the channel close while pc is alive — abort it rather than await.
    drop(out_tx);
    writer.abort();

    let total = frames.load(Ordering::Relaxed);
    let ff = first_frame_ms.load(Ordering::Relaxed);
    let ff_opt = if total > 0 { Some(ff) } else { None };
    let dims_snapshot = dims.lock().unwrap().clone();
    let fps = if total > 1 {
        let secs = (run_secs as f64) + run_window.as_secs_f64();
        (total as f64) / secs
    } else {
        0.0
    };

    Ok(Report {
        offer_h264,
        answer_h264,
        ice_connected: ice_connected.load(Ordering::Relaxed),
        first_frame_ms: ff_opt,
        frames: total,
        fps,
        dims: dims_snapshot,
        audio_present: audio_present.load(Ordering::Relaxed),
        offers,
    })
}

/// Collect every distinct H.264 `profile-level-id` in an SDP, mapping each profile_idc byte
/// to a human name. An SDP commonly lists several H.264 payload types (baseline, main,
/// high); the highest one present is what the peer is willing to use.
fn parse_h264_profile(sdp: &str) -> Option<String> {
    let mut seen: Vec<String> = Vec::new();
    for line in sdp.lines() {
        if let Some(idx) = line.find("profile-level-id=") {
            let rest = &line[idx + "profile-level-id=".len()..];
            let hex: String = rest.chars().take(6).collect();
            let name = match hex.get(0..2).map(|s| s.to_ascii_lowercase()).as_deref() {
                Some("42") => "constrained-baseline/baseline",
                Some("4d") => "main",
                Some("64") => "high",
                _ => "unknown",
            };
            let entry = format!("{hex} ({name})");
            if !seen.contains(&entry) {
                seen.push(entry);
            }
        }
    }
    if seen.is_empty() {
        None
    } else {
        Some(seen.join(", "))
    }
}

/// Replace the host[:port] of `url` with the host[:port] from `api_base` (keeping the
/// ws/wss scheme + path), so a loopback signaling URL becomes LAN-reachable.
fn rewrite_host(url: &str, api_base: &str) -> String {
    let api_hostport = api_base.split("://").nth(1).unwrap_or(api_base).trim_end_matches('/');
    let (scheme, rest) = match url.split_once("://") {
        Some((s, r)) => (s, r),
        None => return url.to_string(),
    };
    let path = rest.splitn(2, '/').nth(1).map(|p| format!("/{p}")).unwrap_or_default();
    format!("{scheme}://{api_hostport}{path}")
}

async fn delete_session(http: &reqwest::Client, api: &str, token: &str, sid: &str) {
    let r = http
        .delete(format!("{api}/v1/sessions/{sid}"))
        .bearer_auth(token)
        .send()
        .await;
    match r {
        Ok(resp) => eprintln!("cleanup: DELETE session {sid} -> {}", resp.status()),
        Err(e) => eprintln!("cleanup: DELETE session {sid} failed: {e}"),
    }
}
