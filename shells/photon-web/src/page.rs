//! What the wasm module tells the page, and reads from it.
//!
//! The page's bootstrap (`web/bootstrap.js`) owns every navigation decision: falling back to the
//! classic view, sign-in, the `/play` ↔ `/app` mapping. The module only reports, as DOM events on
//! `document` the bootstrap listens to:
//!
//! - `photon:ready` (`detail`: what drew) once the first frame is on screen;
//! - `photon:fail` (`detail`: why) when the renderer cannot run (a panic, no adapter): the
//!   bootstrap sets the sticky classic flag and goes to the matching `/app` route;
//! - `photon:signed-out` when the server refuses the web token (401): the bootstrap goes to
//!   `/login?next=`.

use wasm_bindgen::JsValue;

pub fn now_ms() -> f64 {
    web_sys::window()
        .and_then(|w| w.performance())
        .map_or(0.0, |p| p.now())
}

/// `?name=value` from the page's address.
pub fn query(name: &str) -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    let params = web_sys::UrlSearchParams::new_with_str(&search).ok()?;
    params.get(name)
}

/// The worker script the bootstrap names (`globalThis.photonPlay.worker`).
#[cfg(feature = "threads")]
pub fn worker_script() -> Option<String> {
    let play = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("photonPlay")).ok()?;
    js_sys::Reflect::get(&play, &JsValue::from_str("worker"))
        .ok()?
        .as_string()
}

fn emit(name: &str, detail: &str) {
    let Some(document) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let init = web_sys::CustomEventInit::new();
    init.set_detail(&JsValue::from_str(detail));
    if let Ok(event) = web_sys::CustomEvent::new_with_event_init_dict(name, &init) {
        let _ = document.dispatch_event(&event);
    }
}

/// The first frame is on screen. Once per page; marks `<html data-photon-ready>` with the time
/// since navigation start, which the measurements read.
pub fn ready(what: &str) {
    let Some(root) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
    else {
        return;
    };
    if root.get_attribute("data-photon-ready").is_some() {
        return;
    }
    let at = now_ms();
    let _ = root.set_attribute("data-photon-ready", what);
    let _ = root.set_attribute("data-photon-ready-ms", &format!("{at:.0}"));
    photon::log_line!("photon-web: first frame ({what}) at {at:.0} ms after navigation start");
    emit("photon:ready", what);
}

/// The library has its titles on screen (the "usable library" the measurements time).
pub fn library_ready() {
    let Some(root) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
    else {
        return;
    };
    if root.get_attribute("data-photon-library-ms").is_some() {
        return;
    }
    let at = now_ms();
    let _ = root.set_attribute("data-photon-library-ms", &format!("{at:.0}"));
    photon::log_line!("photon-web: library usable at {at:.0} ms after navigation start");
}

/// The renderer cannot run: the bootstrap falls back to the classic view.
pub fn fail(why: &str) {
    web_sys::console::error_1(&JsValue::from_str(&format!("photon-web: {why}")));
    emit("photon:fail", why);
}

/// The server refused the token: the bootstrap goes to sign-in.
pub fn signed_out() {
    emit("photon:signed-out", "");
}
