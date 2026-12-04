//! Building the model on the main thread does not initialize the media engine.
//!
//! `AppModel::new` decides whether the library offers Launch from what the device is known to
//! decode (`Decoders::known_codecs`, a constant). Asking the capability report instead initializes
//! GStreamer on the UI thread before the first frame and prints its element and delay-budget lines
//! with no session; the report belongs on the worker. Its own test binary, so no other test has
//! initialized the engine in this process.

#![cfg(photon_macos)]

use std::any::Any;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use photon::device::{Decoders, DeviceFacts, Form};
use photon::model::platform::{CoreReviewer, Job, NoGameInput, PlayerRuntimes, SystemClock};
use photon::model::{AppModel, Device, Host, Lifecycle, Platform, Rect, VideoSurface};
use quasar_client_core::media_candidate::NativeSurface;
use quasar_client_core::storage::StoreError;

struct IdleHost;

impl Host for IdleHost {
    fn background(&self, _: Job) {}
    fn after(&self, _: Duration, _: Job) {}
}

struct NoVideo {
    visible: Cell<bool>,
}

impl VideoSurface for NoVideo {
    fn set_visible(&self, visible: bool) {
        self.visible.set(visible);
    }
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

/// A Mac, as the macOS shell reports it: VideoToolbox decodes.
struct Mac;

impl Device for Mac {
    fn facts(&self) -> Option<DeviceFacts> {
        None
    }
    fn decoders(&self) -> Decoders {
        Decoders::VideoToolbox
    }
    fn pyrowave_decoder(&self) -> photon::device::PyroWaveDecoder {
        photon::device::PyroWaveDecoder::NotYet
    }
    fn form(&self) -> Form {
        Form::Mac
    }
}

#[test]
fn building_the_model_does_not_initialize_the_media_engine() {
    assert!(
        !quasar_client_core::media_gstreamer::engine_initialized(),
        "the engine was initialized before the test began"
    );
    let model = AppModel::new(
        Platform {
            host: Rc::new(IdleHost),
            clock: Arc::new(SystemClock),
            runtimes: Rc::new(PlayerRuntimes),
            reviewer: Arc::new(CoreReviewer),
            video: Rc::new(NoVideo {
                visible: Cell::new(true),
            }),
            input: Rc::new(NoGameInput),
            device: Rc::new(Mac),
            lifecycle: Lifecycle::MACOS,
            dev_login: false,
            artwork: None,
            audio: std::sync::Arc::new(photon::model::audio::FakeAudio::default()),
            present: Default::default(),
        },
        Err(StoreError("no storage in this test".into())),
    );
    assert!(
        !quasar_client_core::media_gstreamer::engine_initialized(),
        "building the model initialized GStreamer on the calling thread"
    );
    drop(model);
}
