//! The faces the screens draw with, compiled in: `theme::load_fonts` reads them from the app
//! bundle (`std::fs`), which a browser does not have.
//!
//! Body text names the platform UI face (`.SystemUI`, SF Pro on Apple), which a canvas cannot
//! reach: GPUI's web text system falls back to `.ZedSans`, IBM Plex Sans, which is added here
//! from the GPUI fork's own assets (SIL OFL 1.1, `assets/fonts/IBMPlexSans-LICENSE.txt`).

use std::borrow::Cow;

use gpui::App;

macro_rules! face {
    ($path:literal) => {
        Cow::Borrowed(&include_bytes!($path)[..])
    };
}

/// Add every face to the text system.
pub fn load(cx: &mut App) {
    let faces: Vec<Cow<'static, [u8]>> = vec![
        face!("../../photon/resources/fonts/Sora-Regular.ttf"),
        face!("../../photon/resources/fonts/Sora-SemiBold.ttf"),
        face!("../../photon/resources/fonts/GeistMono-Regular.ttf"),
        face!("../../photon/resources/fonts/GeistMono-Medium.ttf"),
        face!("../../photon/resources/fonts/GeistMono-SemiBold.ttf"),
        face!("../../photon/resources/fonts/Michroma-Regular.ttf"),
        face!("../assets/fonts/IBMPlexSans-Regular.ttf"),
        face!("../assets/fonts/IBMPlexSans-SemiBold.ttf"),
    ];
    if let Err(error) = cx.text_system().add_fonts(faces) {
        photon::log_line!("photon-web: fonts not added: {error}");
    }
}
