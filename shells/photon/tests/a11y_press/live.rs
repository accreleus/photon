//! The app's own model, signed in to core's fixture server, drawn by the screens as the app draws
//! it: a press goes through `view::actions` to `AppModel`.

use std::any::Any;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::{Context, IntoElement, Render, Window};
use photon::device::{Decoders, DeviceFacts, Form, PyroWaveDecoder};
use photon::elements;
use photon::model::fixture::{FixtureRuntimes, TableReviewer};
use photon::model::platform::{
    Device, Host, Job, NoGameInput, Rect, RuntimeFactory, SystemClock, VideoSurface,
};
use photon::model::{AppModel, Lifecycle, Platform};
use photon::runtime::{Published, Runtime, WorkerJob};
use photon::screens::{self, Chrome, Focus, Page, Screen, Ui};
use photon::view::{self, ModelView};
use quasar_client_core::control_http::TransportFailure;
use quasar_client_core::media_candidate::{NativeSurface, TrustPolicy};
use quasar_client_core::player::{InputSink, LibraryState, PlayerAction};
use quasar_client_core::storage::StoreError;
use quasar_client_core::timing::Duration;

const SERVER: &str = "https://quasar.example:8443";

struct InlineHost;

impl Host for InlineHost {
    fn background(&self, job: Job) {
        job();
    }
    fn after(&self, _: Duration, _: Job) {}
}

struct NoVideo;

impl VideoSurface for NoVideo {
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

struct Mac;

impl Device for Mac {
    fn facts(&self) -> Option<DeviceFacts> {
        None
    }
    fn decoders(&self) -> Decoders {
        Decoders::VideoToolbox
    }
    fn pyrowave_decoder(&self) -> PyroWaveDecoder {
        PyroWaveDecoder::NotYet
    }
    fn form(&self) -> Form {
        Form::Mac
    }
}

/// Follow the runtime until `ready` answers, for at most 5 s.
pub fn wait<T>(model: &mut AppModel, mut ready: impl FnMut(&mut AppModel) -> Option<T>) -> T {
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Some(answer) = ready(model) {
            return answer;
        }
        assert!(Instant::now() < deadline, "timed out on the fixture server");
        model.drain();
        model.tick();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// What the fixture server says on top of its own: a session that plays the library's first
/// game, and a picture that cannot keep up, for which the model raises its banner after a while.
#[derive(Default)]
pub struct Server {
    pub plays: Cell<bool>,
    pub struggles: Cell<bool>,
}

/// The fixture's runtimes, with what `Server` says.
struct Runtimes(Rc<Server>);

impl RuntimeFactory for Runtimes {
    fn open(
        &self,
        server: &str,
        trust: TrustPolicy,
        key: Option<String>,
    ) -> Result<Rc<dyn Runtime>, String> {
        let inner = FixtureRuntimes.open(server, trust, key)?;
        Ok(Rc::new(Playing(inner, Rc::clone(&self.0))))
    }
    fn media_engine(&self) -> bool {
        true
    }
}

struct Playing(Rc<dyn Runtime>, Rc<Server>);

impl Runtime for Playing {
    fn base_url(&self) -> &str {
        self.0.base_url()
    }
    fn snapshot(&self) -> Published {
        let mut published = self.0.snapshot();
        if self.1.plays.get() {
            let state = Arc::make_mut(&mut published.state);
            let LibraryState::Ready { items, .. } = &state.library else {
                panic!("the library is there")
            };
            let mut session = photon::model::fixture::active_session(items[0].id);
            session.id = Some(uuid::Uuid::from_u128(0x5e55));
            if self.1.struggles.get() {
                use quasar_client_core::health::{ClientHealth, HealthResult};
                session.stream_health.health = Some(HealthResult {
                    class: ClientHealth::PresentationDegrading,
                    reason: String::new(),
                });
            }
            state.session = Some(session);
            published.publishes += 1_000;
            published.changes += 1_000;
        }
        published
    }
    fn dispatch(&self, action: PlayerAction) {
        self.0.dispatch(action);
    }
    fn starts_sent(&self) -> u64 {
        self.0.starts_sent()
    }
    fn with_player(&self, job: WorkerJob) {
        self.0.with_player(job);
    }
    fn report_capabilities(&self, facts: DeviceFacts, decoders: Decoders) {
        self.0.report_capabilities(facts, decoders);
    }
    fn last_transport_failure(&self) -> Option<TransportFailure> {
        self.0.last_transport_failure()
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
    fn cancel_launch(&self) {
        self.0.cancel_launch();
    }
    fn begin_shutdown(&self) {
        self.0.begin_shutdown();
    }
    fn is_finished(&self) -> bool {
        self.0.is_finished()
    }
    fn wait_finished(&self, limit: Duration) -> bool {
        self.0.wait_finished(limit)
    }
}

/// A model on Home, its library loaded.
pub fn signed_in() -> AppModel {
    signed_in_to(Rc::new(Server::default()))
}

/// The same, over a server that can be told to play.
pub fn signed_in_to(server: Rc<Server>) -> AppModel {
    let mut model = AppModel::new(
        Platform {
            host: Rc::new(InlineHost),
            clock: Arc::new(SystemClock),
            runtimes: Rc::new(Runtimes(server)),
            reviewer: Arc::new(TableReviewer::default().offering(SERVER, 1)),
            video: Rc::new(NoVideo),
            input: Rc::new(NoGameInput),
            device: Rc::new(Mac),
            lifecycle: Lifecycle::MACOS,
            dev_login: false,
            artwork: None,
            audio: Arc::new(photon::model::audio::FakeAudio::default()),
            present: Default::default(),
        },
        Err(StoreError("no storage in this test".into())),
    );
    model.address_changed(SERVER);
    model.submit_address();
    model.drain();
    model.activate(elements::CERTIFICATE_TRUST).unwrap();
    model.drain();
    model.email_changed("alex@example.com");
    model.password_changed("correct horse");
    model.sign_in();
    wait(&mut model, |model| match model.screen() {
        Screen::Frame(frame) => match &frame.page {
            Page::Home(home) if home.has_foot() => Some(()),
            _ => None,
        },
        _ => None,
    });
    model
}

pub struct LiveView {
    pub model: AppModel,
    pub focus: Focus,
}

impl ModelView for LiveView {
    fn model(&mut self) -> &mut AppModel {
        &mut self.model
    }
    fn focus(&self) -> Option<&Focus> {
        Some(&self.focus)
    }
}

impl Render for LiveView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = Rc::new(self.model.screen());
        // The ring and the focus's rules of every host's frame (`view::ring`).
        let ring = view::ring(&self.model, &screen, window, cx);
        let ui = Ui {
            actions: view::actions(&self.model, &screen, cx),
            focus: self.focus.clone(),
            chrome: Chrome::macos(),
            form: self.model.form(),
            ring,
            art: Default::default(),
            keyboard: self.model.keyboard_view(),
        };
        screens::render(&screen, &ui, cx)
    }
}
