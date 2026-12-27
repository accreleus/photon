//! Hot-path measurements on the 2,000-title `fake-quasar` catalogue:
//! - (a) Library page builds per minute while idle and while in a session;
//! - (c) Cost of one rendered library frame (screen + focus_map + grid frame) in release mode.
//!
//! Run with:
//! ```sh
//! cargo test --profile dev-app --test library_perf -- --ignored --nocapture --test-threads=1
//! ```

#![allow(clippy::print_stdout)]

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hint::black_box;
use std::rc::Rc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use fake_quasar::catalogue::{Catalogue, CatalogueSpec, DEFAULT_SEED};
use photon::device::{Decoders, DeviceFacts, Form, PyroWaveDecoder};
use photon::model::audio::FakeAudio;
use photon::model::nav::Route;
use photon::model::platform::{
    Clock, Device, Host, Job, Lifecycle, NoGameInput, Rect, Reviewer, RuntimeFactory, VideoSurface,
};
use photon::model::{AppModel, Platform};
use photon::runtime::{Published, Runtime, WorkerJob};
use photon::storage::{AnyList, AnyVault};
use quasar_client_core::control_http::{CertificateReview, ReviewError, TransportFailure};
use quasar_client_core::media_candidate::{NativeSurface, TrustPolicy};
use quasar_client_core::player::{
    Account, AccountResource, AccountStatus, ActiveSession, AppDetails, AuthenticationState,
    InputSink, LibraryItem, LibraryItemKind, LibraryState, PlayHistoryEntry, PlaybackPhase,
    PlayerAction, PlayerState, PresentPacing, StreamDescription, TokenExpiry,
    IDLE_HEARTBEAT_INTERVAL, SESSION_HEARTBEAT_INTERVAL,
};
use quasar_client_core::storage::{
    ListStore, SecretVault, Storage, StoreError, StoredTrust, VaultError, VaultItem,
};
use quasar_client_core::timing::Duration;
use uuid::Uuid;
use zeroize::Zeroizing;

// --- minimal fake platform for deterministic 2,000-title model runs -----------------------------

struct SyncHost;
impl Host for SyncHost {
    fn background(&self, job: Job) {
        job();
    }
    fn after(&self, _: Duration, _: Job) {}
}

struct SteppedClock(AtomicI64);
impl SteppedClock {
    fn new(ms: i64) -> Self {
        Self(AtomicI64::new(ms))
    }
    fn advance_ms(&self, delta_ms: i64) {
        self.0.fetch_add(delta_ms, Ordering::Relaxed);
    }
}
impl Clock for SteppedClock {
    fn unix_ms(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
    }
}

struct NoopReviewer;
impl Reviewer for NoopReviewer {
    fn review(&self, _: &str) -> Result<CertificateReview, ReviewError> {
        Err(ReviewError::Unreachable("unused".into()))
    }
}

struct NoopVideo;
impl VideoSurface for NoopVideo {
    fn set_visible(&self, _: bool) {}
    fn show_at(&self, _: Rect, _: f64) -> Option<NativeSurface> {
        None
    }
    fn replace_layer(&self) -> Box<dyn Any> {
        Box::new(())
    }
    fn display_link(&self, _: f32, _: Box<dyn Fn()>) -> Box<dyn Any> {
        Box::new(())
    }
}

struct TestDevice;
impl Device for TestDevice {
    fn facts(&self) -> Option<DeviceFacts> {
        None
    }
    fn decoders(&self) -> Decoders {
        Decoders::Nothing
    }
    fn pyrowave_decoder(&self) -> PyroWaveDecoder {
        PyroWaveDecoder::NotYet
    }
    fn form(&self) -> Form {
        Form::Mac
    }
}

#[derive(Default)]
struct MemVault(Mutex<HashMap<VaultItem, Vec<u8>>>);
impl SecretVault for MemVault {
    fn get(&self, item: VaultItem) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&item)
            .cloned()
            .map(Zeroizing::new))
    }
    fn set(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(item, value.to_vec());
        Ok(())
    }
    fn add(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(item)
            .or_insert_with(|| value.to_vec());
        Ok(())
    }
    fn delete(&self, item: VaultItem) -> Result<(), VaultError> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&item);
        Ok(())
    }
}

#[derive(Default)]
struct MemList(Mutex<Option<Vec<u8>>>);
impl ListStore for MemList {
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
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
        Ok("set-aside".into())
    }
}

struct SyntheticRuntime {
    base_url: String,
    published: RefCell<Published>,
}

impl SyntheticRuntime {
    fn new(base_url: &str, state: PlayerState) -> Self {
        Self {
            base_url: base_url.to_owned(),
            published: RefCell::new(Published {
                state: Arc::new(state),
                publishes: 1,
                changes: 1,
                starts_finished: 0,
                at: quasar_client_core::timing::Instant::now(),
                steps_at: Default::default(),
                audio_holds: Default::default(),
                advertised: None,
            }),
        }
    }

    /// Mimics an unchanged heartbeat publish: `publishes` increments, `changes` stays the same.
    fn publish_heartbeat(&self) {
        let mut slot = self.published.borrow_mut();
        slot.publishes += 1;
    }
}

impl Runtime for SyntheticRuntime {
    fn base_url(&self) -> &str {
        &self.base_url
    }
    fn snapshot(&self) -> Published {
        self.published.borrow().clone()
    }
    fn dispatch(&self, _: PlayerAction) {}
    fn starts_sent(&self) -> u64 {
        0
    }
    fn with_player(&self, _: WorkerJob) {}
    fn report_capabilities(&self, _: DeviceFacts, _: Decoders) {}
    fn last_transport_failure(&self) -> Option<TransportFailure> {
        None
    }
    fn take_input_sink(&self) -> Option<InputSink> {
        None
    }
    fn attach_surface(&self, _: NativeSurface) {}
    fn reconfigure_surface(&self, _: u32, _: u32, _: u64) {}
    fn set_present_pacing(&self, _: bool) -> Result<(), String> {
        Ok(())
    }
    fn present_tick(&self) -> Result<(), String> {
        Ok(())
    }
    fn cancel_launch(&self) {}
    fn begin_shutdown(&self) {}
    fn is_finished(&self) -> bool {
        true
    }
    fn wait_finished(&self, _: Duration) -> bool {
        true
    }
}

struct SingleRuntimeFactory(Rc<SyntheticRuntime>);
impl RuntimeFactory for SingleRuntimeFactory {
    fn open(&self, _: &str, _: TrustPolicy, _: Option<String>) -> Result<Rc<dyn Runtime>, String> {
        Ok(Rc::clone(&self.0) as Rc<dyn Runtime>)
    }
    fn media_engine(&self) -> bool {
        true
    }
}

fn catalogue_2000_state(with_held_session: bool) -> PlayerState {
    let cat = Catalogue::generate(CatalogueSpec {
        apps: 2000,
        seed: DEFAULT_SEED,
        real: false,
    });
    let items: Vec<LibraryItem> = cat
        .items
        .iter()
        .map(|v| {
            let kind = match v["kind"].as_str().unwrap_or("game") {
                "desktop" => LibraryItemKind::Desktop,
                "launcher" => LibraryItemKind::Launcher,
                _ => LibraryItemKind::Game,
            };
            let added_at_unix_ms = v["added_at"]
                .as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp_millis());
            LibraryItem {
                id: Uuid::parse_str(v["id"].as_str().unwrap()).unwrap(),
                name: v["name"].as_str().unwrap_or_default().to_owned(),
                description: v["description"].as_str().unwrap_or_default().to_owned(),
                cover_url: v["cover_url"].as_str().map(str::to_owned),
                hero_url: v["hero_url"].as_str().map(str::to_owned),
                logo_url: v["logo_url"].as_str().map(str::to_owned),
                advertised_stream: Some(StreamDescription {
                    width: v["default_width"].as_u64().unwrap_or(1920) as u32,
                    height: v["default_height"].as_u64().unwrap_or(1080) as u32,
                    fps: v["default_fps"].as_u64().unwrap_or(60) as u32,
                    bitrate_kbps: v["default_bitrate_kbps"].as_u64().unwrap_or(15000) as u32,
                    codec: None,
                    microphone_granted: false,
                    rungs: Vec::new(),
                    external_resize_supported: None,
                    external_width: None,
                    external_height: None,
                    external_owner: None,
                    render_width: None,
                    render_height: None,
                    ui_scale: None,
                    playout0_ms: None,
                }),
                favourite: v["favourite"].as_bool().unwrap_or(false),
                kind,
                genres: v["genres"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|g| g.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default(),
                added_at_unix_ms,
                external_source: v["external_source"].as_str().unwrap_or_default().to_owned(),
                parent_app_id: v["parent_app_id"]
                    .as_str()
                    .and_then(|s| Uuid::parse_str(s).ok()),
                details: AppDetails::default(),
            }
        })
        .collect();
    let first_id = items[0].id;
    let history: Vec<PlayHistoryEntry> = cat
        .play_history
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|v| PlayHistoryEntry {
                    app_id: Uuid::parse_str(v["app_id"].as_str().unwrap()).unwrap(),
                    last_played_at_unix_ms: v["last_played_at"]
                        .as_str()
                        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                        .map_or(0, |dt| dt.timestamp_millis()),
                    sessions: v["sessions"].as_u64().unwrap_or(1),
                    total_seconds: v["total_seconds"].as_u64().unwrap_or(600),
                })
                .collect()
        })
        .unwrap_or_default();

    let mut state = PlayerState {
        authentication: AuthenticationState::SignedIn {
            account: Account {
                id: Uuid::nil(),
                email: "player@example.com".into(),
                username: "player".into(),
            },
            expires_at_unix_ms: None,
            expiry: TokenExpiry::Fresh,
        },
        library: LibraryState::Ready {
            items,
            loaded_at_unix_ms: 1_700_000_000_000,
        },
        ..PlayerState::default()
    };
    state.account.play_history = AccountResource {
        status: AccountStatus::Ready,
        value: Some(history),
        failure: None,
    };
    if with_held_session {
        // Stopped session held in `state.session`: core's heartbeat runs at
        // `SESSION_HEARTBEAT_INTERVAL` while the library screen is shown.
        state.session = Some(ActiveSession {
            decoded_codec: None,
            transport_fallback: None,
            id: Some(Uuid::from_u128(1)),
            app_id: first_id,
            phase: PlaybackPhase::Stopped,
            server_state: None,
            stream: None,
            state_detail: None,
            reconnect_attempt: 0,
            next_attempt_at_ms: None,
            recovery: Default::default(),
            microphone: false,
            stream_health: Default::default(),
            background_media_active: false,
            audio_output: None,
            microphone_available: true,
            progress: Default::default(),
            swap_target: None,
            started_at_unix_ms: None,
        });
    }
    state
}

fn build_model(state: PlayerState) -> (AppModel, Rc<SyntheticRuntime>, Arc<SteppedClock>) {
    let base = "https://example.invalid:8443";
    let runtime = Rc::new(SyntheticRuntime::new(base, state));
    // Start cleanly at the start of a wall-clock minute (1_700_000_040_000 ms).
    let clock = Arc::new(SteppedClock::new(1_700_000_040_000));
    let list = MemList::default();
    let vault = MemVault::default();
    let storage = Storage::open(AnyVault::new(vault), AnyList::new(list));
    let server = quasar_client_core::storage::NewServer {
        name: "bench".into(),
        url: base.into(),
        trust: StoredTrust::default(),
    };
    let mut port = DummyPort {
        origin: base.into(),
    };
    let quasar_client_core::storage::SignedIn::Yes { id, .. } = storage
        .add_after_sign_in(
            server,
            &mut port,
            quasar_client_core::storage::Credentials {
                email: "player@example.com".into(),
                password: zeroize::Zeroizing::new("unused".into()),
            },
            false,
            clock.unix_ms(),
        )
        .unwrap()
    else {
        panic!("expected saved server");
    };
    let mut model = AppModel::new(
        Platform {
            host: Rc::new(SyncHost),
            clock: Arc::clone(&clock) as Arc<dyn Clock>,
            runtimes: Rc::new(SingleRuntimeFactory(Rc::clone(&runtime))),
            reviewer: Arc::new(NoopReviewer),
            video: Rc::new(NoopVideo),
            input: Rc::new(NoGameInput),
            device: Rc::new(TestDevice),
            lifecycle: Lifecycle::MACOS,
            dev_login: false,
            artwork: None,
            audio: Arc::new(FakeAudio::default()),
            present: PresentPacing::default(),
        },
        Ok(storage),
    );
    model.open_server(id);
    model.drain();
    model.tick();
    let _ = model.navigate(Route::Library);
    model.set_grid_width(Some(1024.0));
    // Warm up the initial build.
    let screen = model.screen();
    assert_eq!(screen.library().unwrap().items.len(), 2000);
    (model, runtime, clock)
}

struct DummyPort {
    origin: String,
}
impl quasar_client_core::storage::SignInPort for DummyPort {
    fn server_origin(&self) -> Option<String> {
        Some(self.origin.clone())
    }
    fn has_device_key(&self) -> bool {
        true
    }
    fn restore(
        &mut self,
        _: &quasar_client_core::player::SessionToken,
    ) -> quasar_client_core::storage::Attempt {
        quasar_client_core::storage::Attempt::SignedIn
    }
    fn sign_in(&mut self, _: &str, _: &str) -> quasar_client_core::storage::Attempt {
        quasar_client_core::storage::Attempt::SignedIn
    }
    fn session_token(&self) -> Option<quasar_client_core::player::SessionToken> {
        None
    }
    fn revoke(&mut self) {}
}

#[test]
#[ignore = "perf measurement: run with --profile dev-app --test library_perf -- --ignored --nocapture --test-threads=1"]
fn measure_library_builds_per_minute_2000_titles() {
    // (1) Idle: real IDLE_HEARTBEAT_INTERVAL (2 s => 30 publishes/min).
    {
        let (mut model, runtime, clock) = build_model(catalogue_2000_state(false));
        let before = model.library_builds();
        let step_ms = IDLE_HEARTBEAT_INTERVAL.as_millis() as i64;
        let beats = 60_000 / step_ms;
        for _ in 0..beats {
            clock.advance_ms(step_ms);
            runtime.publish_heartbeat();
            model.tick();
            black_box(model.screen());
        }
        let builds = model.library_builds() - before;
        println!("IDLE_BUILDS_PER_MIN (step={step_ms}ms, beats={beats}, sort=Az) = {builds}");
    }

    // (2) In-session heartbeat cadence: real SESSION_HEARTBEAT_INTERVAL (500 ms => 120 publishes/min).
    {
        let (mut model, runtime, clock) = build_model(catalogue_2000_state(true));
        let before = model.library_builds();
        let step_ms = SESSION_HEARTBEAT_INTERVAL.as_millis() as i64;
        let beats = 60_000 / step_ms;
        for _ in 0..beats {
            clock.advance_ms(step_ms);
            runtime.publish_heartbeat();
            model.tick();
            black_box(model.screen());
        }
        let builds = model.library_builds() - before;
        println!(
            "SESSION_500MS_BUILDS_PER_MIN (step={step_ms}ms, beats={beats}, sort=Az) = {builds}"
        );
    }

    // (3) Fast in-session cadence (200 ms => 300 publishes/min).
    {
        let (mut model, runtime, clock) = build_model(catalogue_2000_state(true));
        let before = model.library_builds();
        let step_ms = 200i64;
        let beats = 60_000 / step_ms;
        for _ in 0..beats {
            clock.advance_ms(step_ms);
            runtime.publish_heartbeat();
            model.tick();
            black_box(model.screen());
        }
        let builds = model.library_builds() - before;
        println!(
            "SESSION_200MS_BUILDS_PER_MIN (step={step_ms}ms, beats={beats}, sort=Az) = {builds}"
        );
    }
}

#[test]
#[ignore = "perf measurement: run with --profile dev-app --test library_perf -- --ignored --nocapture"]
fn measure_library_frame_cost_2000_titles() {
    let (model, _runtime, _clock) = build_model(catalogue_2000_state(false));
    let scroll = gpui::ScrollHandle::new();

    // Warm up caches (library page, focus map, grid layout).
    for _ in 0..10 {
        let screen = model.screen();
        let map = model.focus_map(&screen);
        let frame = model.library_grid_frame(&screen, &scroll).unwrap();
        black_box((map.spots.len(), frame.rows.len()));
    }

    let iters = 200u32;

    // A: Exact per-frame work as PhotonView::render executes it on the library page:
    // screen() + focus_map (drawn_map) + focus_map (view::ring) + single GridFrame +
    // Layout::items_wanted (library_art; reused in library_view without a second GridFrame::of).
    let start = Instant::now();
    let mut sink = 0usize;
    for _ in 0..iters {
        let screen = model.screen();
        let map1 = model.focus_map(&screen);
        let map2 = model.focus_map(&screen);
        let lib = screen.library().unwrap();
        let frame = model.library_grid_frame(&screen, &scroll).unwrap();
        let ahead = photon::model::PREFETCH_ROWS * frame.layout.columns;
        let (vis, pre) =
            frame
                .layout
                .items_wanted((frame.top, frame.top + 900.0), lib.items.len(), ahead);
        sink = sink.wrapping_add(
            map1.spots.len() + map2.spots.len() + vis.len() + pre.len() + frame.rows.len(),
        );
    }
    let elapsed_full = start.elapsed();
    let us_full = elapsed_full.as_secs_f64() * 1e6 / f64::from(iters);
    let fps_full = 1e6 / us_full;
    println!(
        "RENDER_FRAME_HOT_PATH (screen + 2x focus_map + 1x cached GridFrame + items_wanted, N={iters}): {us_full:.2} us/frame ({fps_full:.0} frames/scroll-s) [sink={sink}]"
    );

    // B: Minimal 1x screen + 1x focus_map + 1x GridFrame.
    let start = Instant::now();
    let mut sink2 = 0usize;
    for _ in 0..iters {
        let screen = model.screen();
        let map = model.focus_map(&screen);
        let frame = model.library_grid_frame(&screen, &scroll).unwrap();
        sink2 = sink2.wrapping_add(map.spots.len() + frame.rows.len());
    }
    let elapsed_min = start.elapsed();
    let us_min = elapsed_min.as_secs_f64() * 1e6 / f64::from(iters);
    let fps_min = 1e6 / us_min;
    println!(
        "SINGLE_CALL_HOT_PATH (1x screen + 1x focus_map + 1x GridFrame, N={iters}): {us_min:.2} us/frame ({fps_min:.0} frames/scroll-s) [sink={sink2}]"
    );
}
