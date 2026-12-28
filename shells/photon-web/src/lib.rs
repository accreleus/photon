//! Photon in a browser (#23): the GPUI shell's model and screens over the fork's `gpui_web`, the
//! `/play` document Quasar's control plane serves beside the React app. See README.md.
//!
//! - `page`: what the module reports to the bootstrap (ready, fail, signed out);
//! - `fonts`: the faces, fetched by the bootstrap as separate assets;
//! - `foot`: the strip under the screens that the page's classic link sits in;
//! - `fixture` (feature `fixtures`): `?fixture=NAME`, one fixed screen state;
//! - `live`: the app model over this origin's control plane, signed in with the web app's token.
#![cfg(target_family = "wasm")]

// The fake engine plays nothing: never in a build that could ship (photon refuses it too).
#[cfg(all(feature = "fake-engine", not(debug_assertions)))]
compile_error!("the `fake-engine` feature is for builds with debug assertions only");

#[cfg(feature = "fixtures")]
mod fixture;
mod fonts;
mod foot;
mod input;
mod live;
mod media;
mod page;
mod rejoin;
mod seed;
mod sign_in;
mod transport;
mod video;
mod wt;

use std::rc::Rc;

use gpui::{px, size, App, AppContext, Bounds, WindowBounds, WindowOptions};

#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    // Only the page's thread opens the window; a worker thread (`worker.js`) enters through
    // wasm_thread's entry point instead.
    if web_sys::window().is_none() {
        return;
    }
    #[cfg(feature = "threads")]
    page::worker_script().map_or_else(
        || page::fail("no worker script named by the page"),
        |url| {
            quasar_client_core::thread::Builder::new()
                .worker_script_url(url)
                .set_default()
        },
    );
    std::panic::set_hook(Box::new(|info| {
        console_error_panic_hook::hook(info);
        page::fail(&format!("panic: {info}"));
    }));
    photon::log_line!("photon-web: wasm start at {:.0} ms", page::now_ms());
    page::watch();
    page::tell_presses();
    page::claim_webtransport();
    // Secure text fields: the kit says when one has keyboard focus and whether it takes a new
    // password, and the web backend then uses a password input (the kit's `input/secure.rs` has
    // the rule).
    gpui_web::set_secure_text_input_source(
        gpui_ui_kit::secure_text_input,
        gpui_ui_kit::new_password_input,
    );
    page::follow_reader_switch();
    let platform = Rc::new(gpui_web::WebPlatform::new(true));
    let handle = gpui::Application::with_platform(platform).run_embedded(move |cx: &mut App| {
        photon::theme::install(cx);
        fonts::load(cx);
        photon::screens::bind_keys(cx);
        cx.set_global(photon::theme::HighContrast(
            photon::design::Contrast::default(),
        ));
        let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        let opened = open(options, cx);
        if let Err(error) = opened {
            page::fail(&format!("could not open the window: {error:?}"));
            return;
        }
        cx.activate(true);
    });
    // The application lives as long as the page.
    std::mem::forget(handle);
}

fn open(options: WindowOptions, cx: &mut App) -> anyhow::Result<()> {
    #[cfg(feature = "fixtures")]
    if let Some(name) = page::query("fixture") {
        let Some(view) = fixture::view(&name, cx) else {
            anyhow::bail!("no fixture named {name}");
        };
        cx.open_window(options, move |_, cx| cx.new(|_| view))?;
        return Ok(());
    }
    let now = photon::model::platform::Clock::unix_ms(&photon::model::platform::SystemClock);
    let storage = match seed::storage(now) {
        Ok(storage) => storage,
        Err(error) => {
            // No usable web token: sign-in, not the classic view.
            photon::log_line!("photon-web: {error}");
            page::signed_out();
            return Ok(());
        }
    };
    cx.open_window(options, |window, cx| {
        cx.new(|cx| live::LiveView::new(storage, window, cx))
    })?;
    Ok(())
}
