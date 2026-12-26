//! What an Escape that no control used does: the system's Back, or a keyboard's Escape. It names nothing
//! of Android, so `shells/photon/tests/frame_keys.rs` runs this file on the host.

use photon::model::AppModel;
use photon::screens::Screen;

/// One step back, from where `model` is at this moment, which the last frame may not show yet. Returns
/// whether the press was used.
///
/// In a session it closes the session's menu a step, or opens it: `summon` is core's, which gives the
/// keyboard, the mouse and the controllers back from the game. While the game is being switched it does
/// nothing. The menu is not drawn over the switch's scene, and one opened there would stand over the
/// next game and keep its input. Anywhere else it is one step back in the app.
pub fn step(model: &mut AppModel, summon: impl FnOnce()) -> bool {
    let hud = match model.screen() {
        Screen::Session(session) if session.loader.is_none() && session.failure.is_none() => {
            session.hud
        }
        _ => None,
    };
    let Some(hud) = hud else {
        return model.unclaimed_escape();
    };
    if hud.swap.is_none() && !model.hud_escape() {
        summon();
        model.take_hud_request();
    }
    true
}
