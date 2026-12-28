//! The live player: photon's app model over this origin's control plane, signed in with the web
//! app's token (`seed`), drawn by photon's own screens, as the macOS and mobile hosts do.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{Context, IntoElement, Render, Task, Window};
use photon::model::address::AddressBar;
use photon::model::platform::{Reviewer, RuntimeFactory, SystemClock};
use photon::model::{AppModel, Lifecycle, Platform};
use photon::runtime::{PlayerRuntime, Runtime};
use photon::screens::{self, Chrome, Focus, Screen, Ui};
use photon::storage::AppStorage;
use photon::view::{self, GpuiHost, ModelView};
use quasar_client_core::control_http::{CertificateReview, ReviewError};
use quasar_client_core::media_candidate::TrustPolicy;

use crate::page;
use crate::transport::XhrControlPlane;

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
        // Artwork is fetched without the token: its 401 is no sign-out.
        let artwork = Arc::new(XhrControlPlane::new(server_url.to_owned()).without_sign_out());
        // The browser's WebRTC (`media`), or core's fake engine in a `fake-engine` build.
        #[cfg(feature = "fake-engine")]
        let runtime = PlayerRuntime::over(control, trust, device_key)?;
        #[cfg(not(feature = "fake-engine"))]
        let runtime = PlayerRuntime::over_with(
            control,
            trust,
            device_key,
            Box::new(crate::media::BrowserCandidate::new()),
        )?;
        let runtime = runtime.with_artwork(artwork);
        Ok(Rc::new(runtime) as Rc<dyn Runtime>)
    }

    /// The browser's own (`media`), or core's fake one.
    fn media_engine(&self) -> bool {
        true
    }
}

/// The browser as a device: the desktop form, and the browser's decoders behind WebRTC.
struct WebDevice;

impl photon::model::Device for WebDevice {
    /// This page's device facts, so core reports its capabilities on the device row the shared
    /// web-app token is bound to (`seed::storage` keeps that row's key). The server plans this
    /// page's launches from that row (`control-api.md` §The choice: "the launching device's
    /// fresh probe"), which otherwise holds the web app's own report, WebTransport and all.
    /// `None` without the web app's key: a report under another key is a row nothing reads.
    fn facts(&self) -> Option<photon::device::DeviceFacts> {
        page::device_facts()
            .key
            .map(|_| photon::device::DeviceFacts {
                client_name: "Photon (browser)".into(),
                os: quasar_client_core::capability::OsInfo {
                    name: "Web".into(),
                    version: String::new(),
                    arch: "wasm32".into(),
                },
                display: None,
            })
    }

    fn decoders(&self) -> photon::device::Decoders {
        let facts = page::device_facts();
        photon::device::Decoders::Browser(photon::device::BrowserCodecs {
            hevc: facts.hevc,
            av1: facts.av1,
            max_height: facts.max_height,
            webgpu: facts.webgpu,
        })
    }

    fn pyrowave_decoder(&self) -> photon::device::PyroWaveDecoder {
        photon::device::PyroWaveDecoder::NotYet
    }

    fn form(&self) -> photon::device::Form {
        photon::device::Form::Desktop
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
    session_drawn: bool,
    /// The session recorded for a reload ([`page::note_playing`]), and when it was last looked at.
    kept: Option<(uuid::Uuid, uuid::Uuid)>,
    kept_checked: Option<quasar_client_core::timing::Instant>,
    /// The account the page is signed in to, and what the bootstrap was told of it
    /// (`sign_in.rs`).
    followed: crate::sign_in::Followed,
    /// Sign out was pressed since the last frame, and the bootstrap has been told
    /// ([`AppModel::on_sign_out`]).
    sign_out_pressed: Rc<std::cell::Cell<bool>>,
    /// The page's address, followed from the route on screen (#186).
    address: AddressBar,
    /// The browser's Back or Forward, heard and not yet followed, oldest first.
    moved: Rc<RefCell<Vec<page::Moved>>>,
    /// A shortcut that is held acts once ([`view::install_held_shortcuts`]).
    _held_shortcuts: gpui::Subscription,
    _refresh: Task<()>,
    _follow: Task<()>,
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
        let input = crate::input::WebInput::install();
        let held_shortcuts = {
            let input = Rc::clone(&input);
            view::install_held_shortcuts(move || input.repeats().now(), cx)
        };
        let platform = Platform {
            host: Rc::new(GpuiHost::in_window(window, cx)),
            clock,
            runtimes: Rc::new(WebRuntimes),
            reviewer: Arc::new(NoReview),
            video: Rc::new(crate::video::WebVideo::new(cx)),
            input,
            device: Rc::new(WebDevice),
            lifecycle: Lifecycle::DESKTOP,
            dev_login: false,
            artwork: Some(view::artwork(None)),
            audio: Arc::new(photon::model::audio::NoAudio),
            present: Default::default(),
        };
        let mut model = AppModel::new(platform, Ok(storage));
        let wake = photon::wake::Wake::default();
        model.set_wake(wake.clone());
        // A page's sign-in form is one sign-in's own: after a sign-out it starts empty, the
        // address included.
        model.forget_email_at_sign_out();
        // The address names the page to open on; it never launches anything.
        let here = page::entry();
        let address = AddressBar::new(&here.address, here.state.as_deref());
        model.start_at(address.place().clone());
        let moved = Rc::new(RefCell::new(Vec::new()));
        {
            let (moved, wake) = (Rc::clone(&moved), wake.clone());
            page::on_moved(move |to| {
                moved.borrow_mut().push(to);
                wake.raise();
            });
        }
        // The page goes away (unloaded, or kept by the browser to be shown again): both forms
        // with a secure field end while the page can still act, so a kept page holds nothing
        // of them.
        {
            let (view, mut app) = (cx.weak_entity(), cx.to_async());
            page::on_leaving(move || {
                let _ = view.update(&mut app, |view, cx| {
                    view.model.end_forms();
                    cx.notify();
                });
            });
        }
        // Sign out is told to the bootstrap at the press, before the server is asked: what is
        // stored of the sign-in goes then, whatever the server answers and when, and whether
        // the page is still open by then or not.
        // Removing the page's own server is such a sign-out too; another server's is not this
        // page's stored sign-in to end. Its own is the one of the page's origin, however the
        // address was written (a default port spelled out or left away).
        let sign_out_pressed = Rc::new(std::cell::Cell::new(false));
        {
            let pressed = Rc::clone(&sign_out_pressed);
            let own = crate::seed::origin().unwrap_or_default();
            model.on_sign_out(move |server| {
                if !quasar_client_core::server_url::same_origin(server, &own) {
                    return;
                }
                pressed.set(true);
                page::sign_in_changed(&crate::sign_in::Told::SignedOut);
            });
        }
        // A reload in a session: rejoin it at once, inside the server's short grace.
        if let Some((session, app, left)) = page::take_rejoin() {
            photon::log_line!("photon-web: rejoining the session this tab played before reloading");
            model.resume_after_reload(session, app, left);
            // For the account whose page played it, which the record named, and for no other.
            model.rejoin_only_as(crate::seed::web_account_id());
        }
        page::keep_through_reload();
        LiveView {
            model,
            focus: Focus::new(cx),
            first: true,
            library_seen: false,
            session_drawn: false,
            kept: None,
            kept_checked: None,
            followed: crate::sign_in::Followed::started_on(crate::seed::web_account_id()),
            sign_out_pressed,
            address,
            moved,
            _held_shortcuts: held_shortcuts,
            _refresh: view::refresh(cx),
            _follow: follow(wake, cx),
        }
    }
}

/// How often the page looks whether the player published (`follow`).
const FOLLOW: std::time::Duration = std::time::Duration::from_millis(8);

/// Follow the player's publishes as they happen rather than at the next 100 ms refresh, as the
/// native shells do through [`photon::wake::Wake`]: a sign-in, then the library, each reach the
/// screen a frame later instead of up to a refresh later. The player raises the wake on its
/// worker, and a worker cannot wake the page's executor (gpui_web's single-threaded dispatcher
/// drains no mailbox), so the page looks every few milliseconds instead and ticks the model only
/// when it was raised. A look is a lock and a flag; the media engine's own pump (`web/media.js`)
/// runs every 4 ms, and a hidden tab's timers are slowed by the browser.
///
/// The same look tells core whether the tab is hidden (`AppModel::presentation_changed`), as the
/// native shells do for a covered or minimized window: core does not watch a hidden picture for
/// stalls (a hidden tab may present nothing, and its timers are slowed), and its telemetry says
/// the player was not looking. A tab going hidden is seen at its next timer, which the browser
/// may delay by a second; coming back is seen at once.
fn follow(wake: photon::wake::Wake, cx: &mut Context<LiveView>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        let mut hidden = None;
        loop {
            cx.background_executor().timer(FOLLOW).await;
            // A game that has the input has the page to itself (#274): nothing is written for a
            // screen reader, and no tree is built, until it lets go.
            gpui_web::pause_accessibility(crate::input::captured());
            let now_hidden = crate::page::hidden();
            if hidden != Some(now_hidden) {
                hidden = Some(now_hidden);
                let alive = this.update(cx, |view, _| {
                    view.model.presentation_changed(Some(now_hidden), None);
                });
                if alive.is_err() {
                    break;
                }
            }
            if !wake.take_raised() {
                continue;
            }
            let alive = this.update(cx, |view, cx| {
                let moved = view.follow_browser();
                if view.model.tick() || moved {
                    cx.notify();
                }
            });
            if alive.is_err() {
                break;
            }
        }
    })
}

impl LiveView {
    /// Go where the browser's Back or Forward went. The next frame writes the address again when
    /// the model stayed (a panel closed instead, or a session is on screen).
    fn follow_browser(&mut self) -> bool {
        let heard = std::mem::take(&mut *self.moved.borrow_mut());
        for to in &heard {
            if let Some(place) = self.address.moved(&to.address, to.state.as_deref()) {
                self.model.go_to_place(&place);
            }
        }
        !heard.is_empty()
    }

    /// The page's address is the route on screen.
    fn follow_address(&mut self) {
        let Some(place) = self.model.place() else {
            return;
        };
        if let Some(write) = self.address.follow(&place) {
            page::write_entry(write, &self.address);
        }
    }

    /// Keep the tab's record of the session it plays current, for a reload. Looked at no more
    /// than twice a second while a session is on screen, and once as it leaves.
    fn note_kept(&mut self, session: bool) {
        use quasar_client_core::timing::{Duration, Instant};
        if !session && self.kept.is_none() {
            return;
        }
        if session
            && self
                .kept_checked
                .is_some_and(|at| at.elapsed() < Duration::from_millis(500))
        {
            return;
        }
        self.kept_checked = Some(Instant::now());
        let kept = if session {
            self.model.kept_session()
        } else {
            None
        };
        if kept != self.kept {
            self.kept = kept;
            // Whose session it is: the account the page is signed in to, not a store's.
            page::note_playing(kept, self.followed.account());
        }
    }

    /// Follow the page's sign-in, and tell the bootstrap of a sign-out or a sign-in made
    /// inside the page.
    fn note_sign_in(&mut self) {
        use crate::sign_in::Seen;
        use quasar_client_core::player::AuthenticationState;
        // A press of Sign out since the last frame: the bootstrap was told at the press.
        if self.sign_out_pressed.take() {
            self.followed.signing_out();
        }
        let state = self.model.authentication();
        let id = state
            .as_ref()
            .and_then(|state| state.account())
            .map(|account| account.id.to_string());
        let seen = match (&state, &id) {
            (None, _) => Seen::Closed,
            (_, Some(id)) => Seen::Account(id),
            (Some(AuthenticationState::SignedOut), None) => Seen::SignedOut,
            _ => Seen::Between,
        };
        if let Some(told) = self.followed.now(seen) {
            page::sign_in_changed(&told);
        }
    }
}

impl Render for LiveView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        // What the screens have of it: above the page's foot.
        photon::theme::set_viewport(
            gpui::size(
                viewport.width,
                viewport.height - gpui::px(crate::foot::height(self.session_drawn)),
            ),
            cx,
        );
        self.model
            .set_grid_width(screens::laid_out_width(&self.focus.library_scroll));
        // The menu's shortcut while captured, or a pad's Start hold: core's router asked for the
        // HUD.
        self.model.take_hud_request();
        self.model.set_reduce_motion(cx.reduce_motion());
        self.model
            .set_backing_scale(f64::from(window.scale_factor()));
        let fit = |model: &mut AppModel, session: bool| {
            model.set_viewport(
                f64::from(f32::from(viewport.width)),
                f64::from(f32::from(viewport.height) - crate::foot::height(session)),
            );
        };
        fit(&mut self.model, self.session_drawn);
        let screen = Rc::new(self.model.screen());
        self.follow_address();
        if !self.library_seen && library_has_titles(&screen) {
            self.library_seen = true;
            window.on_next_frame(|_, _| page::library_ready());
        }
        // In a session the canvas is transparent where photon leaves the picture's region
        // unpainted, so the page's <video> under it shows; elsewhere it is opaque. The page hides
        // its classic link while a session is on screen.
        let session = screen.is_session();
        if session != self.session_drawn {
            self.session_drawn = session;
            window.set_background_appearance(if session {
                gpui::WindowBackgroundAppearance::Transparent
            } else {
                gpui::WindowBackgroundAppearance::Opaque
            });
            page::mark_session(session);
            // The page's foot came or went: the next frame is built for the height it left.
            fit(&mut self.model, session);
            window.request_animation_frame();
        }
        self.note_sign_in();
        self.note_kept(session);
        // Full screen as the native views have it (the HUD's button, the menu, launch in full
        // screen): the page's, since the picture is a <video> under the canvas. Asked on the
        // frame after the click or key, inside the browser's user-activation window; the page's
        // `fullscreenchange` (Esc included) is what `is_fullscreen` reads.
        self.model.set_window_fullscreen(window.is_fullscreen());
        if self.model.follow_fullscreen(session) {
            let asked = crate::media::js_toggle_fullscreen();
            photon::log_line!("photon-web: full screen asked ({asked})");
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
        if view::menu_follows_focus(&mut self.model, &ring) {
            cx.notify();
        }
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
        let hidden = crate::foot::out_of_sight(&screen, window);
        crate::foot::above(screens::render(&screen, &ui, cx), session, hidden)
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
