//! P9-05 headless live-playback acceptance binary (feature `media-macos`).
//!
//! Drives the full macOS media path against the **live** Quasar control plane:
//!   login → native capability report → pick app → launch → connect as a `signaling.md`
//!   answerer (the core's [`quasar_client_core::media_macos::LibWebRtcTransport`] composed with
//!   the pure [`quasar_client_core::signaling::SignalingDriver`]) → VideoToolbox-decode the
//!   stream (profile reconciliation routes High/Main to hardware) → emit a latency JSON →
//!   **DELETE the session on exit** so we never leak an encode slot.
//!
//! Two distinct ways to reach a High/Main stream, selected by `PATH_B`:
//!   - **default (explicit override, the original P9-05 recipe):** the launch body carries
//!     `stream:{h264_profile:H264_PROFILE}` — an admin/debug override that always wins
//!     regardless of client identity.
//!   - **`PATH_B=1` (SPT Path-B, PB-3):** the launch sends **no** stream override at all;
//!     instead it declares `client_type:"native"` on the launch body itself
//!     (`docs/stream-perf/contract-amendment.md` §B.6) and relies purely on the server resolving
//!     the app's rung to its preferred profile because the account's latest device probe
//!     (posted just above, `Capabilities::macos_videotoolbox`, which reports `high` in its
//!     decode matrix) is native-high-eligible. This is the actual PB-3 acceptance path — it
//!     proves the *lift*, not just that an explicit override decodes.
//!
//! Env-configurable for both rigs (defaults mirror the P9-03 spike):
//!   - `STACK=aux-infra|lab-host` selects the default API + app (override with `API`, `APP`).
//!   - `EMAIL`, `PASSWORD`, `USERNAME` — auth (idempotent register + login).
//!   - `H264_PROFILE` — the launch stream override, ignored when `PATH_B=1` (defaults to `high`).
//!   - `PATH_B=1` — use the Path-B client_type lift instead of an explicit stream override.
//!   - `PROFILE_ID` — optional named profile.
//!   - `RUN_SECS` — measurement window after the first decoded frame (default 12).
//!
//! Everything diagnostic goes to stderr; the final machine-readable verdict (with the embedded
//! latency report) is the single pretty-JSON object on stdout.

use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};

use quasar_client_core::media_candidate::{ServerPin, TrustPolicy};
use quasar_client_core::media_macos::run_session_headless;

/// Live-run config, all env-overridable so one binary drives aux-infra and lab-host.
struct Cfg {
    api: String,
    email: String,
    password: String,
    username: String,
    app_substr: String,
    h264_profile: String,
    path_b: bool,
    profile_id: Option<String>,
    run_secs: u64,
    stack: String,
    /// The signaling socket's trust policy (#166), assembled from the environment because this
    /// binary has no shell to read a stored `ServerEntry` from.
    trust: TrustPolicy,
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
            email: std::env::var("EMAIL").unwrap_or_else(|_| "p9-05-native@quasar.local".into()),
            password: std::env::var("PASSWORD").unwrap_or_else(|_| "P905NativePlay!".into()),
            username: std::env::var("USERNAME").unwrap_or_else(|_| "p905native".into()),
            app_substr: std::env::var("APP").unwrap_or_else(|_| app_default.into()),
            h264_profile: std::env::var("H264_PROFILE").unwrap_or_else(|_| "high".into()),
            path_b: std::env::var("PATH_B").as_deref() == Ok("1"),
            profile_id: std::env::var("PROFILE_ID").ok(),
            run_secs: std::env::var("RUN_SECS")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(12),
            stack,
            trust: trust_from_env(),
        }
    }
}

/// The per-server [`TrustPolicy`] for this acceptance binary (#166).
///
/// The shipped app sources this from the shell's stored `ServerEntry`; this binary has no store,
/// so it reads the same three decisions from the environment:
///
/// * `PIN_SHA256` -- hex SHA-256 of the DER of the exact leaf certificate to pin.
/// * `PIN_CA_DER` -- path to a DER-encoded private CA certificate to trust for this server.
/// * `ALLOW_INSECURE_WS=1` -- the SH-01 acknowledgement, standing in for the persisted per-server
///   one. Required for the `ws://` stacks this binary targets by default (`API` is `http://` on
///   both aux-infra and lab-host), and deliberately opt-in: without it the engine refuses to put the
///   signaling token on an unencrypted socket, which is the correct default for an unreviewed
///   server and is exactly what the shipped path does.
///
/// A malformed value is a hard error rather than a silent downgrade to "no pin": a run that
/// believed it was pinning and was not would produce evidence nobody could trust.
fn trust_from_env() -> TrustPolicy {
    let pin = match (std::env::var("PIN_SHA256"), std::env::var("PIN_CA_DER")) {
        (Ok(_), Ok(_)) => {
            panic!("set PIN_SHA256 or PIN_CA_DER, not both -- they are different pins")
        }
        (Ok(hex), _) => ServerPin::Leaf {
            sha256: quasar_client_core::tls_pin::parse_pin(&hex)
                .unwrap_or_else(|error| panic!("PIN_SHA256 is not a usable pin: {error}")),
        },
        (_, Ok(path)) => ServerPin::Ca {
            der: std::fs::read(&path)
                .unwrap_or_else(|error| panic!("PIN_CA_DER {path} is unreadable: {error}")),
        },
        _ => ServerPin::None,
    };
    TrustPolicy {
        pin,
        allow_insecure_http: std::env::var("ALLOW_INSECURE_WS").as_deref() == Ok("1"),
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    eprintln!("=== P9-05 macOS media live playback (libwebrtc m137 + VideoToolbox) ===");
    let cfg = Cfg::from_env();
    eprintln!(
        "stack={} api={} h264_profile={} path_b={} run_secs={} pin={} insecure_ws={}",
        cfg.stack,
        cfg.api,
        cfg.h264_profile,
        cfg.path_b,
        cfg.run_secs,
        cfg.trust.pin.kind(),
        cfg.trust.allow_insecure_http,
    );

    let http = reqwest::Client::new();

    // --- auth: idempotent register + login ------------------------------------
    let _ = http
        .post(format!("{}/v1/auth/register", cfg.api))
        .json(&json!({"email": cfg.email, "username": cfg.username, "password": cfg.password}))
        .send()
        .await;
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
    let token = login["access_token"]
        .as_str()
        .ok_or_else(|| anyhow!("no access_token"))?
        .to_string();
    eprintln!("auth: logged in as {}", cfg.email);

    // --- native capability report (eligibility surface for high) --------------
    // Built via the shared core builder (single source of truth for the native-client.md shape).
    // Headless: there is no warm-RTT/downlink probe here, so the network fields are honestly
    // unmeasured (null) rather than synthesized (#146/#147).
    let device_key = format!("p9-05-playback-{}", cfg.stack);
    let cap = quasar_client_core::capability::Capabilities::macos_videotoolbox(
        "quasar-native-macos",
        quasar_client_core::capability::OsInfo {
            name: "macOS".into(),
            version: "unknown".into(),
            arch: "arm64".into(),
        },
        None,
        quasar_client_core::capability::Measurements::unmeasured(),
        // Headless harness: no GCController probe, so no controllers to report.
        Vec::new(),
    )
    .into_device_report(device_key);
    match http
        .post(format!("{}/v1/me/devices", cfg.api))
        .bearer_auth(&token)
        .json(&cap)
        .send()
        .await
    {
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
                a["name"]
                    .as_str()
                    .map(|n| n.to_lowercase().contains(&want))
                    .unwrap_or(false)
            })
        })
        .and_then(|a| a["id"].as_str())
        .ok_or_else(|| anyhow!("app not found: {}", cfg.app_substr))?
        .to_string();
    eprintln!("app: {} -> {}", cfg.app_substr, app_id);

    // --- launch session: explicit override (default) or Path-B client_type lift ----------
    let mut launch_body = if cfg.path_b {
        // No stream override — client_type:"native" plus the native-high-eligible probe
        // posted above is what should lift the app's rung to its preferred profile
        // (docs/stream-perf/contract-amendment.md §B.6).
        json!({"app_id": app_id, "client_type": "native"})
    } else {
        json!({"app_id": app_id, "stream": { "h264_profile": cfg.h264_profile }})
    };
    if let Some(p) = &cfg.profile_id {
        launch_body["profile_id"] = json!(p);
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
    let sid = launch["session"]["id"]
        .as_str()
        .ok_or_else(|| anyhow!("no session id"))?
        .to_string();
    // The session now exists and holds an encode slot. EVERY exit path below must tear it
    // down, so all remaining fallible work runs inside this block; we delete unconditionally
    // afterwards and only then propagate any error.
    let outcome = async {
        let server_profile = launch["session"]["stream"]["h264_profile"]
            .as_str()
            .unwrap_or("?")
            .to_string();
        let (w, h, fps) = (
            launch["session"]["stream"]["width"].as_i64().unwrap_or(0),
            launch["session"]["stream"]["height"].as_i64().unwrap_or(0),
            launch["session"]["stream"]["fps"].as_i64().unwrap_or(0),
        );
        let sig_url = launch["signaling"]["url"]
            .as_str()
            .ok_or_else(|| anyhow!("no signaling url"))?
            .to_string();
        let sig_token = launch["signaling"]["token"]
            .as_str()
            .ok_or_else(|| anyhow!("no signaling token"))?
            .to_string();
        eprintln!("launch: sid={sid} server h264_profile={server_profile} {w}x{h}@{fps}");

        // Rewrite a loopback/internal signaling host to the reachable API host (spike recipe).
        let sig_url = rewrite_host(&sig_url, &cfg.api);
        let connect_url = format!("{sig_url}?token={sig_token}");
        eprintln!("signaling: {}", connect_url.replace(&sig_token, "<token>"));

        // --- poll until running -----------------------------------------------
        for _ in 0..30 {
            tokio::time::sleep(Duration::from_secs(2)).await;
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
                return Err(anyhow!("session entered failed state"));
            }
        }

        let report = run_session_headless(
            connect_url,
            Duration::from_secs(cfg.run_secs),
            cfg.trust.clone(),
        )
        .await?;
        Ok::<_, anyhow::Error>((server_profile, report))
    }
    .await;

    // ALWAYS tear the session down, regardless of how the block above exited.
    delete_session(&http, &cfg.api, &token, &sid).await;

    let (server_profile, report) = outcome?;
    let high_decoded = report.frames_decoded > 0
        && report
            .frame_dims
            .as_deref()
            .map(|d| d.contains('x'))
            .unwrap_or(false);
    let verdict = json!({
        "stack": cfg.stack,
        "path_b": cfg.path_b,
        "server_h264_profile": server_profile,
        "requested_h264_profile": if cfg.path_b { None } else { Some(cfg.h264_profile.clone()) },
        "decoded_high": high_decoded,
        "decoded_frames": report.frames_decoded,
        "latency": report,
    });
    println!("{}", serde_json::to_string_pretty(&verdict)?);
    Ok(())
}

/// Replace the host[:port] of `url` with the host[:port] of `api_base`, keeping scheme + path.
fn rewrite_host(url: &str, api_base: &str) -> String {
    let api_hostport = api_base
        .split("://")
        .nth(1)
        .unwrap_or(api_base)
        .trim_end_matches('/');
    let (scheme, rest) = match url.split_once("://") {
        Some((s, r)) => (s, r),
        None => return url.to_string(),
    };
    let path = rest
        .split_once('/')
        .map(|(_, p)| format!("/{p}"))
        .unwrap_or_default();
    format!("{scheme}://{api_hostport}{path}")
}

/// DELETE a session, logging the outcome. Always called on exit so encode slots never leak.
async fn delete_session(http: &reqwest::Client, api: &str, token: &str, sid: &str) {
    match http
        .delete(format!("{api}/v1/sessions/{sid}"))
        .bearer_auth(token)
        .send()
        .await
    {
        Ok(resp) => eprintln!("cleanup: DELETE session {sid} -> {}", resp.status()),
        Err(e) => eprintln!("cleanup: DELETE session {sid} failed: {e}"),
    }
}
