//! The app's own model, signed in to core's fixture server, drawn by the screens as the app draws
//! it: a press goes through `view::actions` to `AppModel`.

use std::any::Any;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::{Context, IntoElement, Render, Window};
use photon::device::{Decoders, DeviceFacts, Form, PyroWaveDecoder};
use photon::elements;
use photon::model::fixture::{FixtureRuntimes, TableReviewer};
use photon::model::platform::{Device, Host, Job, NoGameInput, Rect, SystemClock, VideoSurface};
use photon::model::{AppModel, Lifecycle, Platform};
use photon::screens::{self, Chrome, Focus, Page, Ring, Screen, Ui};
use photon::view::{self, ModelView};
use quasar_client_core::media_candidate::NativeSurface;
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

/// A model on Home, its library loaded.
pub fn signed_in() -> AppModel {
    let mut model = AppModel::new(
        Platform {
            host: Rc::new(InlineHost),
            clock: Arc::new(SystemClock),
            runtimes: Rc::new(FixtureRuntimes),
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = Rc::new(self.model.screen());
        let ui = Ui {
            actions: view::actions(&self.model, &screen, cx),
            focus: self.focus.clone(),
            chrome: Chrome::macos(),
            form: self.model.form(),
            ring: Ring::none(),
            art: Default::default(),
            keyboard: self.model.keyboard_view(),
        };
        screens::render(&screen, &ui, cx)
    }
}
