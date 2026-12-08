//! The live player: photon's app model over this origin's control plane, signed in with the web
//! app's token (`seed`), drawn by photon's own screens, as the macOS and mobile hosts do.

use std::rc::Rc;
use std::sync::Arc;

use gpui::{Context, IntoElement, Render, Task, Window};
use photon::model::platform::{Reviewer, RuntimeFactory, SystemClock};
use photon::model::{AppModel, Lifecycle, Platform};
use photon::runtime::{PlayerRuntime, Runtime};
use photon::screens::{self, Chrome, Focus, Screen, Ui};
use photon::storage::AppStorage;
use photon::view::{self, GpuiHost, ModelView};
use quasar_client_core::control_http::{CertificateReview, ReviewError};
use quasar_client_core::media_candidate::TrustPolicy;

use crate::page;
use crate::transport::{self, XhrControlPlane};

/// Builds a server's runtime over `XMLHttpRequest`: core's own player on a worker thread.
struct WebRuntimes;

impl RuntimeFactory for WebRuntimes {
    fn open(
        &self,
        server_url: &str,
        trust: TrustPolicy,
        device_key: Option<String>,
    ) -> Result<Rc<dyn Runtime>, String> {
        let control = Arc::new(XhrControlPlane::new(server_url.to_owned()));
        let artwork = Arc::new(XhrControlPlane::new(server_url.to_owned()));
        let runtime = PlayerRuntime::over(control, trust, device_key)?.with_artwork(artwork);
        Ok(Rc::new(runtime) as Rc<dyn Runtime>)
    }

    fn media_engine(&self) -> bool {
        false
    }
}

/// A browser cannot review a certificate: its own trust decides.
struct NoReview;

impl Reviewer for NoReview {
    fn review(&self, _base_url: &str) -> Result<CertificateReview, ReviewError> {
        Err(ReviewError::Unreachable(
            "a browser cannot review a server certificate".into(),
        ))
    }
}

pub struct LiveView {
    model: AppModel,
    focus: Focus,
    first: bool,
    library_seen: bool,
    _refresh: Task<()>,
}

impl ModelView for LiveView {
    fn model(&mut self) -> &mut AppModel {
        &mut self.model
    }

    fn focus(&self) -> Option<&Focus> {
        Some(&self.focus)
    }
}

impl LiveView {
    /// The view over `storage` (`seed::storage`).
    pub fn new(storage: AppStorage, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let clock = Arc::new(SystemClock);
        let platform = Platform {
            host: Rc::new(GpuiHost::in_window(window, cx)),
            clock,
            runtimes: Rc::new(WebRuntimes),
            reviewer: Arc::new(NoReview),
            video: Rc::new(photon::platform::Video::new(cx)),
            input: Rc::new(photon::platform::Input),
            device: Rc::new(photon::platform::DeviceInfo),
            lifecycle: Lifecycle::DESKTOP,
            dev_login: false,
            artwork: Some(view::artwork(None)),
            audio: Arc::new(photon::model::audio::NoAudio),
            present: Default::default(),
        };
        let model = AppModel::new(platform, Ok(storage));
        LiveView {
            model,
            focus: Focus::new(cx),
            first: true,
            library_seen: false,
            _refresh: view::refresh(cx),
        }
    }
}

impl Render for LiveView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if transport::take_signed_out() {
            page::signed_out();
        }
        if self.first {
            self.first = false;
            window.on_next_frame(|_, _| page::ready("live"));
        }
        let viewport = window.viewport_size();
        photon::theme::sync_layout(
            photon::theme::Layout::DESKTOP
                .with_text(self.model.text_scale(photon::theme::system_text_scale())),
            window,
            cx,
        );
        photon::theme::set_viewport(photon::theme::unscaled(viewport.width), cx);
        self.model
            .set_grid_width(screens::laid_out_width(&self.focus.library_scroll));
        self.model.set_reduce_motion(cx.reduce_motion());
        self.model
            .set_backing_scale(f64::from(window.scale_factor()));
        self.model.set_viewport(
            f64::from(f32::from(viewport.width)),
            f64::from(f32::from(viewport.height)),
        );
        let screen = Rc::new(self.model.screen());
        if !self.library_seen && library_has_titles(&screen) {
            self.library_seen = true;
            window.on_next_frame(|_, _| page::library_ready());
        }
        let system = photon::theme::system_appearance(window);
        photon::theme::set_preference(cx, self.model.theme_choice());
        photon::theme::sync(cx, system, screen.is_session());
        view::apply_scroll(&mut self.model, &screen, &self.focus);
        if self.model.has_ui_commands() {
            cx.defer_in(window, |view, window, cx| {
                view::apply_ui_commands(view, window, cx)
            });
        }
        let ring = view::ring(&self.model, &screen, window, cx);
        let art = view::library_art(
            &mut self.model,
            &screen,
            f32::from(viewport.width),
            window.scale_factor(),
            &self.focus,
            ring.focused.as_deref(),
        );
        view::report_art_paints(self, window, cx);
        let ui = Ui {
            actions: view::actions(&self.model, &screen, cx),
            focus: self.focus.clone(),
            chrome: Chrome::macos(),
            form: self.model.form(),
            ring,
            art,
            keyboard: self.model.keyboard_view(),
        };
        if let Some(target) = self.model.take_focus() {
            let handle = view::focus_handle(&self.focus, target, cx);
            window.defer(cx, move |window, cx| window.focus(&handle, cx));
        }
        screens::render(&screen, &ui, cx)
    }
}

/// The library (or Home) shows titles: what "usable" means for the cold-start measurement.
fn library_has_titles(screen: &Screen) -> bool {
    match screen {
        Screen::Frame(frame) => match &frame.page {
            screens::Page::Library(library) => !library.items.is_empty(),
            screens::Page::Home(home) => !home.rails.is_empty(),
            _ => false,
        },
        _ => false,
    }
}
