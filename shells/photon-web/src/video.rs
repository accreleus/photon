//! The session's picture: the page's `<video id="play-video">` under the canvas, placed where
//! photon's session view lays its video region out (`VideoSurface`), as the macOS host places its
//! `CAMetalLayer` view. The browser decodes and presents; there is no native surface to hand the
//! engine, so the player attaches headless and the page shows the stream.

use std::any::Any;
use std::cell::Cell;

use photon::model::{Rect, VideoSurface};
use quasar_client_core::media_candidate::NativeSurface;
use quasar_client_core::timing::Duration;

use crate::media::js_place;

pub struct WebVideo {
    foreground: gpui::ForegroundExecutor,
    background: gpui::BackgroundExecutor,
    visible: Cell<bool>,
    placed: Cell<Option<Rect>>,
}

impl WebVideo {
    pub fn new(cx: &gpui::App) -> Self {
        WebVideo {
            foreground: cx.foreground_executor().clone(),
            background: cx.background_executor().clone(),
            visible: Cell::new(false),
            placed: Cell::new(None),
        }
    }

    fn apply(&self) {
        match (self.visible.get(), self.placed.get()) {
            (true, Some(rect)) => js_place(true, rect.x, rect.y, rect.width, rect.height),
            _ => js_place(false, 0.0, 0.0, 0.0, 0.0),
        }
    }
}

impl VideoSurface for WebVideo {
    fn set_visible(&self, visible: bool) {
        if self.visible.replace(visible) != visible {
            self.apply();
        }
    }

    /// Showing it at `rect` is what makes it visible (as the native hosts' video views);
    /// `set_visible(false)` hides it again.
    fn show_at(&self, rect: Rect, _scale: f64) -> Option<NativeSurface> {
        let moved = self.placed.replace(Some(rect)) != Some(rect);
        let shown = !self.visible.replace(true);
        if moved || shown {
            self.apply();
        }
        None
    }

    fn fit_picture(&self, _region: Rect, fitted: Rect) {
        if self.placed.replace(Some(fitted)) != Some(fitted) {
            self.apply();
        }
    }

    fn forget_placement(&self) -> bool {
        self.placed.set(None);
        true
    }

    fn replace_layer(&self) -> Box<dyn Any> {
        Box::new(())
    }

    /// `tick` every `1 / fps` seconds on the page's thread until the handle is dropped.
    fn display_link(&self, fps: f32, tick: Box<dyn Fn()>) -> Box<dyn Any> {
        let period = Duration::from_secs_f32(1.0 / fps.max(1.0));
        let background = self.background.clone();
        Box::new(self.foreground.spawn(async move {
            loop {
                background.timer(period).await;
                tick();
            }
        }))
    }
}
