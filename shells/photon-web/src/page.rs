//! What the wasm module tells the page, and reads from it.
//!
//! The page's bootstrap (`web/bootstrap.js`) owns every navigation decision: falling back to the
//! classic view, sign-in, the `/play` ↔ `/app` mapping. The module only reports, as DOM events on
//! `document` the bootstrap listens to:
//!
//! - `photon:ready` (`detail`: what drew) once the first frame is on screen;
//! - `photon:fail` (`detail`: why) when the renderer cannot run (a panic, no adapter): the
//!   bootstrap sets the sticky classic flag and goes to the matching `/app` route;
//! - `photon:moved` when the route on screen changed the page's address (its history entries are
//!   written here, `write_entry`: the document stays), so the classic link follows it;
//! - `photon:signed-out` when the server refuses the web token (401): the bootstrap goes to
//!   `/login?next=`.

use photon::model::address::{AddressBar, Write};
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

/// A session is on screen (`<html data-photon-session>`), or no longer is.
pub fn mark_session(on: bool) {
    let Some(root) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
    else {
        return;
    };
    let _ = if on {
        root.set_attribute("data-photon-session", "")
    } else {
        root.remove_attribute("data-photon-session")
    };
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

/// A worker thread's failure, for the page's thread to report ([`watch`]).
static WORKER_FAILURE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Whether the tab is hidden (`document.hidden`): in the background, or its window minimized.
/// A page with no document (a worker) is not hidden.
pub fn hidden() -> bool {
    web_sys::window()
        .and_then(|window| window.document())
        .is_some_and(|document| document.hidden())
}

/// The player cannot go on: the bootstrap falls back to the classic view. From a worker thread
/// (which has no document) the page's thread reports it on its next look ([`watch`]).
pub fn fail(why: &str) {
    web_sys::console::error_1(&JsValue::from_str(&format!("photon-web: {why}")));
    if web_sys::window().is_some() {
        emit("photon:fail", why);
    } else {
        let _ = WORKER_FAILURE.set(why.to_owned());
    }
}

/// On the page's thread, every half second: report a worker thread's failure, and a token the
/// server refused (`transport`), neither of which a worker can tell the page itself.
pub fn watch() {
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast;
    let Some(window) = web_sys::window() else {
        return;
    };
    let reported = std::cell::Cell::new(false);
    let tick = Closure::<dyn Fn()>::new(move || {
        if reported.get() {
            return;
        }
        if let Some(why) = WORKER_FAILURE.get() {
            reported.set(true);
            emit("photon:fail", why);
        } else if crate::transport::take_signed_out() {
            reported.set(true);
            signed_out();
        }
    });
    let _ = window
        .set_interval_with_callback_and_timeout_and_arguments_0(tick.as_ref().unchecked_ref(), 500);
    // The page keeps it for its lifetime.
    tick.forget();
}

/// The server refused the token: the bootstrap goes to sign-in.
pub fn signed_out() {
    emit("photon:signed-out", "");
}

/// The page has the keyboard's focus now.
pub fn focused() -> bool {
    web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.has_focus().ok())
        .unwrap_or(false)
}

/// Where /play is served: what a route's address ([`photon::model::nav::Route::address`]) is
/// after.
const ROOT: &str = "/play";

/// The browser moved to another of this page's history entries: its address after [`ROOT`], and
/// what this page kept in it.
pub struct Moved {
    pub address: String,
    pub state: Option<String>,
}

/// The entry on screen now.
pub fn entry() -> Moved {
    let window = web_sys::window();
    let path = window
        .as_ref()
        .and_then(|w| w.location().pathname().ok())
        .unwrap_or_default();
    let state = window
        .and_then(|w| w.history().ok())
        .and_then(|history| history.state().ok())
        .and_then(|state| state.as_string());
    Moved {
        address: path.strip_prefix(ROOT).unwrap_or_default().to_owned(),
        state,
    }
}

/// Hear the browser's Back and Forward between this page's entries.
pub fn on_moved(heard: impl Fn(Moved) + 'static) {
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast;
    let Some(window) = web_sys::window() else {
        return;
    };
    let moved = Closure::<dyn Fn()>::new(move || {
        heard(entry());
        emit("photon:moved", "");
    });
    let _ = window.add_event_listener_with_callback("popstate", moved.as_ref().unchecked_ref());
    moved.forget();
}

/// Write the bar's entry as `write` says, keeping the address's query. No navigation: the
/// document stays.
pub fn write_entry(write: Write, bar: &AddressBar) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let Ok(history) = window.history() else {
        return;
    };
    let search = window.location().search().unwrap_or_default();
    let url = format!("{ROOT}{}{search}", bar.address());
    let state = JsValue::from_str(&bar.state());
    let written = match write {
        Write::Push => history.push_state_with_url(&state, "", Some(&url)),
        Write::Replace => history.replace_state_with_url(&state, "", Some(&url)),
        Write::Back(entries) => history.go_with_delta(-(entries as i32)),
    };
    if written.is_err() {
        photon::log_line!("photon-web: the browser refused a history entry");
    }
    emit("photon:moved", "");
}

/// Tell the kit whose press each one is, before the canvas hears it: gpui hands the views a
/// finger's (or a pen's) tap as a mouse click, and a tile's Play disc shows only under a mouse's
/// pointer (#186).
pub fn tell_presses() {
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast;
    let Some(window) = web_sys::window() else {
        return;
    };
    let down = Closure::<dyn Fn(web_sys::PointerEvent)>::new(|event: web_sys::PointerEvent| {
        photon::screens::kit::press_by_finger(event.pointer_type() != "mouse");
    });
    let _ = window.add_event_listener_with_callback_and_bool(
        "pointerdown",
        down.as_ref().unchecked_ref(),
        true,
    );
    down.forget();
}

/// Keep from the page the keys that were down before it opened ([`photon::held_keys`]): the Enter
/// that opened a game's link must not press the Play its page puts the focus on.
pub fn drop_held_keys() {
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast;
    let Some(window) = web_sys::window() else {
        return;
    };
    let keys = std::cell::RefCell::new(photon::held_keys::HeldKeys::default());
    let heard =
        Closure::<dyn Fn(web_sys::KeyboardEvent)>::new(move |event: web_sys::KeyboardEvent| {
            let mut keys = keys.borrow_mut();
            let ours = if event.type_() == "keydown" {
                keys.down(&event.code(), event.repeat())
            } else {
                keys.up(&event.code())
            };
            if !ours {
                event.prevent_default();
                event.stop_immediate_propagation();
            }
        });
    for kind in ["keydown", "keyup"] {
        let _ = window.add_event_listener_with_callback_and_bool(
            kind,
            heard.as_ref().unchecked_ref(),
            true,
        );
    }
    heard.forget();
}

/// The session this tab plays (`sessionStorage`, this tab only), and the one it played when it
/// unloaded: a reload rejoins it within the server's peer-rejoin grace.
const PLAYING: &str = "photon.play.playing";
const REJOIN: &str = "photon.play.rejoin";

fn tab_storage() -> Option<web_sys::Storage> {
    web_sys::window()?.session_storage().ok().flatten()
}

/// Record the session on screen (`session id`, `app id`), or that none is.
pub fn note_playing(kept: Option<(uuid::Uuid, uuid::Uuid)>) {
    let Some(storage) = tab_storage() else {
        return;
    };
    let _ = match kept {
        Some((session, app)) => storage.set_item(
            PLAYING,
            &serde_json::json!({ "s": session, "a": app }).to_string(),
        ),
        None => storage.remove_item(PLAYING),
    };
}

/// As the page unloads (`pagehide`: a reload, a navigation), what it played becomes what the
/// next page rejoins, stamped with the time it left.
pub fn keep_through_reload() {
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast;
    let Some(window) = web_sys::window() else {
        return;
    };
    let unload = Closure::<dyn FnMut()>::new(|| {
        let Some(storage) = tab_storage() else {
            return;
        };
        let playing = storage.get_item(PLAYING).ok().flatten();
        let Some(mut kept) =
            playing.and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        else {
            // Nothing plays: no earlier record may outlive this page.
            let _ = storage.remove_item(REJOIN);
            return;
        };
        kept["at"] = serde_json::json!(js_sys::Date::now() as i64);
        let _ = storage.set_item(REJOIN, &kept.to_string());
    });
    let _ = window.add_event_listener_with_callback("pagehide", unload.as_ref().unchecked_ref());
    unload.forget();
    // Restored from the back/forward cache: this page lives on, so its own record is void.
    let shown = Closure::<dyn FnMut()>::new(|| {
        if let Some(storage) = tab_storage() {
            let _ = storage.remove_item(REJOIN);
        }
    });
    let _ = window.add_event_listener_with_callback("pageshow", shown.as_ref().unchecked_ref());
    shown.forget();
}

/// How long after a page left its session is still rejoined: the server's peer-rejoin grace (one
/// second, then ten) with room for the page to load. Later (a tab reopened, a return from
/// another site), the session is gone, and Home offers whatever the server still lists.
const REJOIN_WITHIN_MS: i64 = 15_000;

/// The session the page before this one played as it unloaded (`session id`, `app id`, when it
/// left, UNIX ms), once and only within [`REJOIN_WITHIN_MS`]: read, then forgotten.
pub fn take_rejoin() -> Option<(uuid::Uuid, uuid::Uuid, i64)> {
    let storage = tab_storage()?;
    let text = storage.get_item(REJOIN).ok().flatten();
    let _ = storage.remove_item(REJOIN);
    let _ = storage.remove_item(PLAYING);
    let kept: serde_json::Value = serde_json::from_str(&text?).ok()?;
    let session = kept["s"].as_str()?.parse().ok()?;
    let app = kept["a"].as_str()?.parse().ok()?;
    let at = kept["at"].as_i64()?;
    let age = js_sys::Date::now() as i64 - at;
    if !(0..=REJOIN_WITHIN_MS).contains(&age) {
        return None;
    }
    Some((session, app, at))
}

/// The developer switch for WebTransport (`?transport=webtransport`, kept for the tab by the
/// bootstrap), with the page's own probe: `globalThis.photonWebTransport` is set only when the
/// switch is on and this browser has `WebTransport` with datagrams, and WebCodecs decodes H.264
/// and Opus. Then core claims WebTransport for this device (`capability::
/// claim_browser_webtransport`): the capability report carries the probe keys and a launch asks
/// for WebTransport.
pub fn claim_webtransport() {
    let wanted = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("photonWebTransport"))
        .ok()
        .is_some_and(|probe| probe.is_object());
    if wanted {
        photon::log_line!("photon-web: WebTransport claimed (developer switch)");
    }
    quasar_client_core::capability::claim_browser_webtransport(wanted);
}

/// This browser as a device, as the bootstrap found it (`globalThis.photonDevice`, `routes.js`).
#[derive(Debug, Clone)]
pub struct WebDeviceFacts {
    /// The web app's device key: the row the shared token is bound to, which /play's capability
    /// report goes under. `None`: no report at all (one under another key is a row nothing reads).
    pub key: Option<String>,
    /// WebRTC receives HEVC here (`RTCRtpReceiver.getCapabilities`).
    pub hevc: bool,
    /// WebRTC receives AV1 here.
    pub av1: bool,
    /// The tallest picture WebRTC decodes well here (1080 or 2160).
    pub max_height: u32,
    /// The bootstrap's renderer probe obtained a WebGPU adapter and device.
    pub webgpu: bool,
}

impl Default for WebDeviceFacts {
    fn default() -> Self {
        WebDeviceFacts {
            key: None,
            hevc: false,
            av1: false,
            max_height: 1080,
            webgpu: false,
        }
    }
}

/// The bootstrap's `globalThis.photonDevice`; everything absent when it is not there.
pub fn device_facts() -> WebDeviceFacts {
    let Ok(device) = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("photonDevice"))
    else {
        return WebDeviceFacts::default();
    };
    if !device.is_object() {
        return WebDeviceFacts::default();
    }
    let field = |name: &str| js_sys::Reflect::get(&device, &JsValue::from_str(name)).ok();
    WebDeviceFacts {
        key: field("key")
            .and_then(|key| key.as_string())
            .filter(|key| !key.trim().is_empty()),
        hevc: field("hevc").and_then(|v| v.as_bool()).unwrap_or(false),
        av1: field("av1").and_then(|v| v.as_bool()).unwrap_or(false),
        max_height: match field("maxHeight").and_then(|v| v.as_f64()) {
            Some(height) if height >= 2160.0 => 2160,
            _ => 1080,
        },
        webgpu: field("webgpu").and_then(|v| v.as_bool()).unwrap_or(false),
    }
}
