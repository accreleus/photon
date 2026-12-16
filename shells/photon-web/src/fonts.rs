//! The faces the screens draw with. `theme::load_fonts` reads them from the app bundle
//! (`std::fs`), which a browser does not have, and a canvas cannot use the page's web fonts: the
//! bootstrap (`web/bootstrap.js`) fetches them as separate hashed, precompressed, immutable assets
//! (`play/assets/font-*.ttf`, laid out by `scripts/web/build-play.sh`) while the module downloads
//! and compiles, and leaves their bytes in `globalThis.photonFonts` before the module starts.
//!
//! Body text names the platform UI face (`.SystemUI`, SF Pro on Apple), which a canvas cannot
//! reach: GPUI's web text system falls back to `.ZedSans`, IBM Plex Sans, which the build adds
//! from the GPUI fork's own assets (SIL OFL 1.1, `assets/fonts/IBMPlexSans-LICENSE.txt`).

use std::borrow::Cow;

use gpui::App;
use wasm_bindgen::{JsCast, JsValue};

const GLOBAL: &str = "photonFonts";

/// Add every face the bootstrap fetched to the text system, and drop the page's copies.
pub fn load(cx: &mut App) {
    let faces = take();
    if faces.is_empty() {
        photon::log_line!("photon-web: no fonts were handed over; text falls back");
        return;
    }
    if let Err(error) = cx.text_system().add_fonts(faces) {
        photon::log_line!("photon-web: fonts not added: {error}");
    }
}

/// The bytes of `globalThis.photonFonts` (an array of `ArrayBuffer`s), removed from the page.
fn take() -> Vec<Cow<'static, [u8]>> {
    let global = js_sys::global();
    let key = JsValue::from_str(GLOBAL);
    let Ok(list) = js_sys::Reflect::get(&global, &key) else {
        return Vec::new();
    };
    let _ = js_sys::Reflect::delete_property(global.unchecked_ref::<js_sys::Object>(), &key);
    let Ok(list) = list.dyn_into::<js_sys::Array>() else {
        return Vec::new();
    };
    let faces: Vec<Cow<'static, [u8]>> = list
        .iter()
        .filter(|face| face.is_instance_of::<js_sys::ArrayBuffer>())
        .map(|face| Cow::Owned(js_sys::Uint8Array::new(&face).to_vec()))
        .collect();
    if faces.len() != list.length() as usize {
        photon::log_line!(
            "photon-web: {} of {} fonts were not bytes",
            list.length() as usize - faces.len(),
            list.length()
        );
    }
    faces
}
