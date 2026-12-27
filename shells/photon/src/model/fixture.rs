//! Stand-ins for the model's capabilities that need no Keychain, no disk and no network: an
//! in-memory vault and list, a certificate review that answers from a table, and a canned control
//! plane under core's real player ([`FixtureControl`]). The model's tests use them, and the
//! iOS/tvOS host's debug `--seed` builds the model over them to reach screens a simulator cannot
//! reach without a server (the model, the runtime and core's player are the real ones; only the
//! answers are made up). Every name, address and fingerprint here is a documentation one
//! (`*.example`, `192.0.2.0/24`).

use quasar_client_core::sync::Mutex;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, PoisonError};

use quasar_client_core::control::exchange::Exchange;
use quasar_client_core::control::{
    ApiError, CertificateOffer, HttpMethod, HttpRequest, HttpResponse, HttpTransport,
    TransportBaseUrl,
};
use quasar_client_core::control_http::{CertificateReview, ReviewError, TransportFailure};
use quasar_client_core::media_candidate::TrustPolicy;
use quasar_client_core::server_url;
use quasar_client_core::storage::{ListStore, SecretVault, StoreError, VaultError, VaultItem};
use zeroize::Zeroizing;

use super::platform::{Reviewer, RuntimeFactory};
use crate::runtime::{ControlPlane, PlayerRuntime, Runtime};

/// A vault in memory. `without_device_key` refuses the device key, as a Keychain that cannot
/// provide one does.
#[derive(Default)]
pub struct MemoryVault {
    items: Mutex<HashMap<VaultItem, Vec<u8>>>,
    no_device_key: bool,
}

impl MemoryVault {
    /// A vault that cannot provide a device key; everything else works.
    pub fn without_device_key() -> Self {
        MemoryVault {
            items: Mutex::default(),
            no_device_key: true,
        }
    }

    fn check(&self, item: &VaultItem) -> Result<(), VaultError> {
        if self.no_device_key && *item == VaultItem::DeviceKey {
            Err(VaultError("this fixture's vault has no device key".into()))
        } else {
            Ok(())
        }
    }
}

impl SecretVault for MemoryVault {
    fn get(&self, item: VaultItem) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
        self.check(&item)?;
        Ok(self
            .items
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&item)
            .cloned()
            .map(Zeroizing::new))
    }
    fn set(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
        self.check(&item)?;
        self.items
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(item, value.to_vec());
        Ok(())
    }
    fn add(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
        self.check(&item)?;
        self.items
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(item)
            .or_insert_with(|| value.to_vec());
        Ok(())
    }
    fn delete(&self, item: VaultItem) -> Result<(), VaultError> {
        self.check(&item)?;
        self.items
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&item);
        Ok(())
    }
}

/// A server list in memory, shared so a test can rewrite it between two opens.
#[derive(Default, Clone)]
pub struct MemoryList(pub Arc<Mutex<Option<Vec<u8>>>>);

impl ListStore for MemoryList {
    fn read(&self) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }
    fn write(&self, bytes: &[u8]) -> Result<(), StoreError> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(bytes.to_vec());
        Ok(())
    }
    fn set_aside(&self) -> Result<String, StoreError> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
        Ok("set aside".into())
    }
}

/// A certificate review that answers from a table: an offer for each listed address, "could not
/// reach the server" for any other.
#[derive(Default)]
pub struct TableReviewer {
    pub offers: HashMap<String, CertificateReview>,
    /// Every address reviewed, in order.
    pub asked: Mutex<Vec<String>>,
}

impl TableReviewer {
    /// Offers `offer_for`'s self-signed certificate (fingerprint `[sha; 32]`) for `base_url`.
    pub fn offering(mut self, base_url: &str, sha: u8) -> Self {
        self.offers
            .insert(base_url.to_owned(), review_offer(base_url, sha));
        self
    }
}

impl Reviewer for TableReviewer {
    fn review(&self, base_url: &str) -> Result<CertificateReview, ReviewError> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(base_url.to_owned());
        self.offers
            .get(base_url)
            .cloned()
            .ok_or_else(|| ReviewError::Unreachable("connection refused (fixture)".into()))
    }
}

/// The review of a self-signed server whose leaf has the fingerprint `[sha; 32]`.
pub fn review_offer(base_url: &str, sha: u8) -> CertificateReview {
    let sha256 = [sha; 32];
    let host = base_url
        .split_once("://")
        .map_or(base_url, |(_, rest)| rest)
        .split(':')
        .next()
        .unwrap_or_default()
        .to_owned();
    CertificateReview {
        base_url: base_url.to_owned(),
        system_trusted: false,
        offer: Some(CertificateOffer {
            sha256_display: quasar_client_core::control::fingerprint_display(&sha256),
            sha256_hex: quasar_client_core::tls_pin::hex_lower(&sha256),
            sha256,
            der: Vec::new(),
            pem: String::new(),
            subject: format!("CN={host}"),
            subject_alt_names: vec![host, "192.0.2.10".to_owned()],
            // 2027-03-14.
            not_after_unix: 1_805_000_000,
        }),
    }
}

/// The account every fixture signs in as.
pub const ACCOUNT: &str = "alex@example.com";
const USER: &str = r#"{"id":"11111111-1111-4111-8111-111111111111","email":"alex@example.com","username":"alex","role":"user"}"#;

/// The library a fixture server offers.
pub const APPS: [(&str, &str); 3] = [
    ("22222222-2222-4222-8222-222222222201", "Rally Forever"),
    ("22222222-2222-4222-8222-222222222202", "Orbital Garden"),
    ("22222222-2222-4222-8222-222222222203", "Night Train"),
];

/// `GET /v1/me/profiles`: one eligible 1080p60 H.264 profile, recommended (the shape of
/// `control-api.md`'s example).
const PROFILES: &str = r#"{"recommended_id":"1080p60","confidence":"high","notes":[],"profiles":[{"id":"1080p60","display_name":"1080p · 60 FPS","description":"Balanced 1080p launch profile","nominal":{"width":1920,"height":1080,"fps":60,"bitrate_kbps":15000},"eligibility":"eligible","reasons":[],"rungs":[{"id":"1080p60-h264","display_name":"1080p H.264","codec":"h264","width":1920,"height":1080,"fps":60,"h264_profile":"main","nominal_bitrate_kbps":15000,"min_offer_bandwidth_kbps":18000,"recommended_offer_bandwidth_kbps":22500,"headroom_factor":1.5,"abr_floor_kbps":4000,"max_startup_rtt_ms":0,"min_decode_height":1080,"high_refresh_display":"none","hardware_encoder_required":false,"browser_client":"recommended","playout0_ms":50,"visibility":"internal","position":1,"eligibility":"eligible","reasons":[]}]}]}"#;
const SESSION_ID: &str = "33333333-3333-4333-8333-333333333333";
const HOST_ID: &str = "44444444-4444-4444-8444-444444444444";

/// A control plane that answers like a Quasar server with one account and three apps, from
/// memory: sign-in with any password, the library, a launch that is assigned at once (and then
/// needs the media engine), and everything a teardown sends. Nothing leaves the process.
pub struct FixtureControl {
    base: String,
    /// Every request, as `METHOD PATH`.
    pub seen: Mutex<Vec<String>>,
    /// The app of the session a launch made, until its `DELETE`: what `GET /v1/sessions/{id}`
    /// answers (running while launched, stopped after).
    launched: Mutex<Option<String>>,
}

impl FixtureControl {
    /// A control plane for `server_url`, normalised as core's transport normalises it.
    pub fn new(server_url: &str, trust: &TrustPolicy) -> Result<Self, String> {
        let base = server_url::connect_candidates(server_url, trust.allow_insecure_http)
            .map_err(|error| error.to_string())?
            .into_iter()
            .next()
            .ok_or_else(|| "no address".to_owned())?;
        Ok(FixtureControl {
            base,
            seen: Mutex::default(),
            launched: Mutex::default(),
        })
    }

    fn answer(&self, request: &HttpRequest) -> HttpResponse {
        let path = request.path.split('?').next().unwrap_or_default();
        let json = |status: u16, body: String| HttpResponse::new(status, body.into_bytes());
        match (&request.method, path) {
            (HttpMethod::Post, "/v1/auth/login") => json(
                200,
                format!(
                    r#"{{"access_token":"fixture-token","token_type":"Bearer","user":{USER}}}"#
                ),
            ),
            (HttpMethod::Get, "/v1/me") => json(200, format!(r#"{{"user":{USER}}}"#)),
            (HttpMethod::Get, "/v1/apps") => {
                let items: Vec<String> = APPS
                    .iter()
                    .map(|(id, name)| {
                        format!(
                            r#"{{"id":"{id}","name":"{name}","description":"","cover_url":null,"hero_url":null,"kind":"game","parent_app_id":null,"external_source":"","external_id":"","favourite":false,"default_width":1920,"default_height":1080,"default_fps":60,"default_bitrate_kbps":15000,"default_profile_id":null,"profile_policy":"inherit","enabled":true}}"#
                        )
                    })
                    .collect();
                json(
                    200,
                    format!(r#"{{"items":[{}],"next_cursor":null}}"#, items.join(",")),
                )
            }
            (HttpMethod::Post, "/v1/sessions") => {
                let app_id = request
                    .body
                    .as_ref()
                    .and_then(|body| body.get("app_id"))
                    .and_then(|id| id.as_str())
                    .unwrap_or(APPS[0].0)
                    .to_owned();
                *self.launched.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some(app_id.clone());
                json(
                    201,
                    format!(
                        r#"{{"session":{},"signaling":{{"url":"wss://quasar.example/v1/signal","token":"fixture-signal","expires_at":"2099-01-01T00:00:00Z"}}}}"#,
                        session_json(&app_id, "assigned")
                    ),
                )
            }
            // Enveloped, as a server answers it: the launched session is running until its
            // `DELETE` (so a fake engine's stream stays up), then stopped.
            (HttpMethod::Get, path) if path.starts_with("/v1/sessions/") => {
                let launched = self
                    .launched
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                let session = match launched {
                    Some(app_id) => session_json(&app_id, "running"),
                    None => session_json(APPS[0].0, "stopped"),
                };
                json(200, format!(r#"{{"session":{session}}}"#))
            }
            (HttpMethod::Delete, path) if path.starts_with("/v1/sessions/") => {
                self.launched
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                HttpResponse::new(204, Vec::new())
            }
            (HttpMethod::Get, "/v1/sessions") => {
                json(200, r#"{"items":[],"next_cursor":null}"#.into())
            }
            // The capability report: upserted, and what it claims printed (the seeds' evidence of
            // what a platform reports).
            (HttpMethod::Post, "/v1/me/devices") => {
                if let Some(capabilities) = request
                    .body
                    .as_ref()
                    .and_then(|body| body.get("capabilities"))
                {
                    crate::log_line!(
                        "photon fixture: capability report from {}: codecs {} max_decode_height \
                         {} render_path {}",
                        capabilities["client_name"],
                        capabilities["codecs"],
                        capabilities["max_decode_height"],
                        capabilities["metrics"]["render_path"]
                    );
                }
                json(200, "{}".into())
            }
            (HttpMethod::Get, "/v1/me/highlights") => json(
                200,
                format!(
                    r#"{{"items":[{{"app_id":"{}","reason":"most_played","play_seconds":7200,"last_played_at":"2026-05-31T20:00:00Z","session_id":null,"session_started_at":null}}]}}"#,
                    APPS[1].0
                ),
            ),
            (HttpMethod::Get, "/v1/me/play-history") => json(
                200,
                format!(
                    r#"{{"items":[{{"app_id":"{}","last_played_at":"2026-05-31T20:00:00Z","sessions":3,"total_seconds":7200}}]}}"#,
                    APPS[1].0
                ),
            ),
            (HttpMethod::Post, "/v1/auth/logout") => HttpResponse::new(204, Vec::new()),
            // The rest of what a signed-in page asks for, so a seeded page draws its content
            // rather than a 404 (which core reads as "the server has no such session"): one
            // launch profile (every app's menu, `?app_id=` or not), no profile preference, no
            // devices, no saved data, the server's defaults for everything else Account reads,
            // and the library's Steam heartbeat.
            (HttpMethod::Get, "/v1/me/profiles") => json(200, PROFILES.into()),
            (HttpMethod::Get, "/v1/me/profile-preferences") => json(
                200,
                r#"{"default_profile_id":null,"global_default_profile_id":null,"steam_dialogs":"show","user_overrides_allowed":true}"#.into(),
            ),
            (HttpMethod::Get, "/v1/me/devices") => json(200, r#"{"devices":[]}"#.into()),
            (HttpMethod::Get, "/v1/me/storage") => json(200, r#"{"items":[]}"#.into()),
            (HttpMethod::Get, "/v1/me/ui-preferences" | "/v1/me/region-input") => {
                json(200, "{}".into())
            }
            (HttpMethod::Put, "/v1/me/steam-warm") => HttpResponse::new(204, Vec::new()),
            (method, path) => {
                crate::log_line!("photon fixture: not part of this fixture: {method:?} {path}");
                json(
                    404,
                    r#"{"error":"not_found","message":"not part of this fixture"}"#.into(),
                )
            }
        }
    }
}

fn session_json(app_id: &str, state: &str) -> String {
    format!(
        r#"{{"id":"{SESSION_ID}","user_id":"11111111-1111-4111-8111-111111111111","app_id":"{app_id}","host_id":"{HOST_ID}","state":"{state}","state_detail":null,"error_message":null,"kind":"play","launch_progress":null,"shared_home_app_id":null,"profile_id":"1080p60","stream":{{"width":1920,"height":1080,"fps":60,"bitrate_kbps":15000,"h264_profile":"main"}},"created_at":"2026-06-01T00:00:00Z","started_at":null,"ended_at":null}}"#
    )
}

impl FixtureControl {
    /// Note the request and answer it: a fixture always does.
    fn serve(&self, request: &HttpRequest) -> HttpResponse {
        let method = match request.method {
            HttpMethod::Get => "GET",
            HttpMethod::Post => "POST",
            HttpMethod::Put => "PUT",
            HttpMethod::Delete => "DELETE",
            HttpMethod::Patch => "PATCH",
        };
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(format!("{method} {}", request.path));
        self.answer(request)
    }
}

impl HttpTransport for FixtureControl {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
        Ok(self.serve(&request))
    }

    fn exchange(&self, request: HttpRequest) -> Exchange {
        Exchange::read(self.serve(&request))
    }
}

impl TransportBaseUrl for FixtureControl {
    fn transport_base_url(&self) -> String {
        self.base.clone()
    }
}

impl ControlPlane for FixtureControl {
    fn base_url(&self) -> String {
        self.base.clone()
    }
    fn last_failure(&self) -> Option<TransportFailure> {
        None
    }
    fn measure_warm_rtt_ms(&self) -> Option<i64> {
        None
    }
}

/// Real runtimes (core's player on a worker thread) over [`FixtureControl`].
pub struct FixtureRuntimes;

impl RuntimeFactory for FixtureRuntimes {
    fn open(
        &self,
        server_url: &str,
        trust: TrustPolicy,
        device_key: Option<String>,
    ) -> Result<Rc<dyn Runtime>, String> {
        let control = Arc::new(FixtureControl::new(server_url, &trust)?);
        PlayerRuntime::over(control, trust, device_key)
            .map(|runtime| Rc::new(runtime) as Rc<dyn Runtime>)
    }

    /// Core's real player with the platform's candidate, as for a real server.
    fn media_engine(&self) -> bool {
        crate::runtime::has_media_engine()
    }
}

/// A playing session of `app_id` at 1920×1080 60 fps H.264 15 Mbps, with nothing measured yet:
/// the HUD's tests and snapshots start from it.
pub fn active_session(app_id: uuid::Uuid) -> quasar_client_core::player::ActiveSession {
    use quasar_client_core::player::{
        ActiveSession, PlaybackPhase, PlayerCodec, ServerSessionState, StreamDescription,
    };
    ActiveSession {
        id: Some(uuid::Uuid::from_u128(0x5e55)),
        app_id,
        phase: PlaybackPhase::Playing,
        server_state: Some(ServerSessionState::Running),
        stream: Some(StreamDescription {
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 15_000,
            codec: Some(PlayerCodec::H264),
            microphone_granted: false,
            rungs: vec![(1920, 1080), (1600, 900), (1280, 720)],
            external_resize_supported: Some(true),
            external_width: Some(1920),
            external_height: Some(1080),
            external_owner: None,
            render_width: Some(1920),
            render_height: Some(1080),
            ui_scale: None,
            playout0_ms: None,
        }),
        state_detail: None,
        reconnect_attempt: 0,
        next_attempt_at_ms: None,
        recovery: Default::default(),
        microphone: false,
        stream_health: Default::default(),
        background_media_active: false,
        audio_output: None,
        microphone_available: true,
        // Every launch step done: the loader has handed off to the stream.
        progress: quasar_client_core::player::LaunchProgress {
            signaling_open: true,
            peer_connected: true,
            first_frame: true,
            input_open: true,
            host_assigned: true,
            server_running: true,
            launch: 1,
            app_presented: true,
            ..Default::default()
        },
        decoded_codec: None,
        transport_fallback: None,
        swap_target: None,
        started_at_unix_ms: None,
    }
}

/// A HUD on its bar over that session, with the fake server's numbers.
pub fn hud_view() -> super::hud::HudView {
    use super::hud::{HudPrefs, HudView, Level, Mic, Readout, Signal};
    let readout = Readout {
        fps: Some(60.0),
        latency_ms: Some(12.0),
        bitrate_mbps: Some(15.0),
        decode_ms: Some(2.4),
        codec: Some("H.264"),
        width: Some(1920),
        height: Some(1080),
        stream_fps: Some(60),
        media_up: true,
        delivered: true,
        ..Readout::default()
    };
    HudView {
        level: Level::Bar,
        tab: None,
        prefs: HudPrefs::default(),
        title: "Rally Forever".to_owned(),
        codec: readout.codec,
        signal: Signal::Good,
        figures: super::hud::figures(&readout),
        captured: false,
        mic: Mic::of(
            super::audio::MicState::NotLaunched,
            crate::device::Form::Mac,
        ),
        prefs_saving: false,
        notice: None,
        alerts: Vec::new(),
        swap: None,
        games: Vec::new(),
        stats_detailed: false,
        stats_details_open: false,
        cards: super::hud::stat_cards(&readout, &super::hud::StatsHistory::default()),
        rows: super::hud::stat_rows(&readout),
        connection: Vec::new(),
        verdict: None,
        stream_choices: Vec::new(),
        render_choices: Vec::new(),
        scale_choices: Vec::new(),
        display_busy: false,
        display_note: None,
        display_notes: Default::default(),
        pads: 0,
        swap_ab: false,
        sound_elsewhere: false,
        outputs: Vec::new(),
        region_w: None,
        controls: super::hud::HudControls::ALL,
        below: false,
    }
}
