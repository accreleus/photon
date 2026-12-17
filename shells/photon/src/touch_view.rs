//! Touch on the session screen (phones and tablets, `model::touch`): the layer over the picture
//! that takes every contact and hands it to the model (the on-screen pad's controls first, else
//! the picture as a trackpad), the pad drawn from the model's layout, the split layout's panel,
//! and the HUD's two touch toggles while it is summoned.
//!
//! The layer covers the whole (full-bleed) session region, so a contact anywhere reaches the
//! model; everything it draws, and the area the model lays the pad and the split out in, keeps
//! inside the safe area (the Dynamic Island, the rounded corners, the home indicator).
//!
//! Multi-touch is GPUI's own: gpui-ios turns each `UITouch` into a `PointerEvent` with its own id
//! (the view has `multipleTouchEnabled`), and a contact claimed on its down
//! (`Window::capture_direct_pointer`) keeps coming here wherever it moves, with no mouse events
//! synthesised for it. A contact the model does not claim (the HUD is summoned and the touch is
//! on the picture) falls through to the mouse events gpui-ios makes of it.

use gpui::{canvas, div, prelude::*, px, AnyElement, App, Edges, FontWeight, Pixels};

use super::TouchActions;
use crate::model::platform::Rect;
use quasar_client_core::input::GamepadButton;

use crate::glyphs::Glyph;
use crate::model::hud::Dock;
use crate::model::touch::{Control, PadView, Phase, Placed, TouchView};
use crate::theme::{self, color, len, text_len, tokens};

/// The session region's origin in window points: the safe area's top-leading corner (the model's
/// `area`) less the safe insets.
pub(super) fn origin(touch: &TouchView, safe: Edges<Pixels>) -> (f64, f64) {
    (
        touch.area.x - f64::from(f32::from(safe.left)),
        touch.area.y - f64::from(f32::from(safe.top)),
    )
}

/// The touch layer, laid over the whole session region (above the picture, below the HUD).
/// `safe`: the safe area's insets.
pub(super) fn layer(
    touch: &TouchView,
    actions: &TouchActions,
    safe: Edges<Pixels>,
    cx: &mut App,
) -> AnyElement {
    let origin = origin(touch, safe);
    let report = actions.area.clone();
    let contact = |phase: Phase| {
        let contact = actions.contact.clone();
        move |event: &gpui::PointerEvent, window: &mut gpui::Window, cx: &mut gpui::App| {
            let x = f64::from(f32::from(event.position.x));
            let y = f64::from(f32::from(event.position.y));
            let outcome = contact(phase, event.pointer_id, x, y, window);
            if outcome.claimed {
                if phase == Phase::Down {
                    window.capture_direct_pointer(event.pointer_id);
                }
                cx.stop_propagation();
            }
        }
    };
    let mut root = div()
        .id("session.touch")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        // The safe area, for the model's layout (the pad's region, the split).
        .child(
            canvas(
                move |bounds, window, _| report(bounds, window),
                |_, _, _, _| {},
            )
            .absolute()
            .top(safe.top)
            .left(safe.left)
            .right(safe.right)
            .bottom(safe.bottom),
        )
        .on_pointer_down(contact(Phase::Down))
        .on_pointer_move(contact(Phase::Move))
        .on_pointer_up(contact(Phase::Up))
        .on_pointer_cancel(contact(Phase::Cancel));
    if let Some(split) = &touch.split {
        // The fold band and the pad's half are the app's: the letterbox's black down to the
        // screen's edge (under the home indicator too), nothing on the fold.
        root = root.child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .top(px((split.fold.0 - origin.1) as f32))
                .bg(color(tokens::VIDEO_LETTERBOX)),
        );
    }
    if let Some(pad) = &touch.pad {
        for placed in &pad.layout.controls {
            root = root.child(control(placed, Some(pad), origin, cx));
        }
    }
    if let Some(summon) = &touch.summon {
        root = root.child(control(summon, None, origin, cx));
    }
    if touch.summoned {
        root = root.child(toggles(touch, actions, safe, cx));
    }
    root.into_any_element()
}

/// A box at `rect` (window points), placed in the layer whose origin is `origin`.
fn at(rect: Rect, origin: (f64, f64)) -> gpui::Div {
    div()
        .absolute()
        .left(px((rect.x - origin.0) as f32))
        .top(px((rect.y - origin.1) as f32))
        .w(px(rect.width as f32))
        .h(px(rect.height as f32))
}

/// One control, in a handheld's manner: a dark translucent body with a thin light outline (the
/// game shows through over the picture), brighter while held; the face buttons in their
/// controller colours; View, Menu and the HUD as glyphs. Drawn at the model's drawn size, centred
/// in its whole target (the box VoiceOver reads). `pad`: the pad it belongs to (`None`: the lone
/// HUD button).
fn control(
    placed: &Placed,
    pad: Option<&PadView>,
    origin: (f64, f64),
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    let held = pad.is_some_and(|pad| pad.held.contains(&placed.control));
    let face = face_colours(placed.control);
    let (fill, line, ink) = match (face, held) {
        (Some((ink, _, fill_held)), true) => (fill_held, ink, tokens::TOUCH_INK),
        (Some((ink, line, _)), false) => (tokens::TOUCH_FILL, line, ink),
        (None, true) => (
            tokens::TOUCH_FILL_HELD,
            tokens::TOUCH_LINE_HELD,
            tokens::TOUCH_INK,
        ),
        (None, false) => (tokens::TOUCH_FILL, tokens::TOUCH_LINE, tokens::TOUCH_INK),
    };
    let (dw, dh) = (placed.draw_w, placed.draw_h);
    let body = div()
        .relative()
        .flex_none()
        .w(px((dw + dw) as f32))
        .h(px((dh + dh) as f32))
        .rounded(px(dw.min(dh) as f32))
        .flex()
        .items_center()
        .justify_center()
        .text_color(color(ink))
        .font_weight(FontWeight::SEMIBOLD);
    let outlined = |body: gpui::Div| {
        body.bg(color(fill))
            .border(len(tokens::TOUCH_LINE_W))
            .border_color(color(line))
    };
    let mark = |glyph: Glyph| {
        let radius = dw.min(dh);
        let side = (radius + radius) * f64::from(tokens::TOUCH_GLYPH_SHARE);
        theme::glyph(
            glyph,
            theme::unscaled(px(side as f32)),
            tokens::HUD_ICON_STROKE,
            ink,
        )
    };
    let drawn = match (placed.control, pad) {
        (Control::LeftStick | Control::RightStick, Some(pad)) => {
            let (dx, dy) = if placed.control == Control::LeftStick {
                pad.left
            } else {
                pad.right
            };
            // The knob: under the finger, at most the ring's reach; a ring of its own round a
            // hub, as a thumbstick's cap.
            let knob = dw * f64::from(tokens::TOUCH_KNOB_SHARE);
            let reach = dw - knob;
            let kx = dw - knob + dx * reach;
            let ky = dw - knob - dy * reach;
            let hub = knob * f64::from(tokens::TOUCH_HUB_SHARE);
            outlined(body.bg(color(tokens::TOUCH_WELL))).child(
                div()
                    .absolute()
                    .left(px(kx as f32))
                    .top(px(ky as f32))
                    .size(px((knob + knob) as f32))
                    .rounded(px(knob as f32))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(color(if held {
                        tokens::TOUCH_KNOB_HELD
                    } else {
                        tokens::TOUCH_KNOB
                    }))
                    .border(len(tokens::TOUCH_LINE_W))
                    .border_color(color(tokens::TOUCH_KNOB_LINE))
                    .child(
                        div()
                            .size(px((hub + hub) as f32))
                            .rounded(px(hub as f32))
                            .border(len(tokens::TOUCH_LINE_W))
                            .border_color(color(tokens::TOUCH_LINE)),
                    ),
            )
        }
        (Control::Dpad, _) => dpad(placed, pad, body),
        (Control::Hud, _) => outlined(body).child(mark(Glyph::Settings)),
        (Control::Button(GamepadButton::Back), _) => outlined(body).child(mark(Glyph::View)),
        (Control::Button(GamepadButton::Start), _) => outlined(body).child(mark(Glyph::Menu)),
        (other, _) => {
            let size = if face.is_some() {
                tokens::T_SM
            } else {
                tokens::T_XS
            };
            outlined(body)
                .font_weight(if face.is_some() {
                    FontWeight::BOLD
                } else {
                    FontWeight::SEMIBOLD
                })
                .text_size(text_len(size))
                .child(other.label())
        }
    };
    // VoiceOver reads each control by name (the d-pad's arms, the sticks and the glyphs have no
    // label), over its whole target. Contacts are claimed by the parent `session.touch` layer's
    // direct multi-touch pointer handlers rather than GPUI focus or click handlers.
    let body = at(placed.bounds(), origin)
        .flex()
        .items_center()
        .justify_center()
        .child(drawn);
    super::kit::pressable(
        body,
        gpui::SharedString::from(format!("session.touch.{}", placed.control.key())),
        super::kit::PressA11y::button(placed.control.name()).native_only(),
        None,
        super::kit::PressPolicy::default()
            .tab(super::kit::TabPolicy::None)
            .pointer(super::kit::PointerPolicy::None)
            .cursor_pointer(false),
        cx,
    )
}

/// A face button's colours (ink, outline, held fill): A green, B red, X blue, Y yellow, as on the
/// controller; `None` for every other control.
fn face_colours(control: Control) -> Option<(u32, u32, u32)> {
    Some(match control {
        Control::Button(GamepadButton::South) => (
            tokens::TOUCH_FACE_A,
            tokens::TOUCH_FACE_A_LINE,
            tokens::TOUCH_FACE_A_HELD,
        ),
        Control::Button(GamepadButton::East) => (
            tokens::TOUCH_FACE_B,
            tokens::TOUCH_FACE_B_LINE,
            tokens::TOUCH_FACE_B_HELD,
        ),
        Control::Button(GamepadButton::West) => (
            tokens::TOUCH_FACE_X,
            tokens::TOUCH_FACE_X_LINE,
            tokens::TOUCH_FACE_X_HELD,
        ),
        Control::Button(GamepadButton::North) => (
            tokens::TOUCH_FACE_Y,
            tokens::TOUCH_FACE_Y_LINE,
            tokens::TOUCH_FACE_Y_HELD,
        ),
        _ => return None,
    })
}

/// The d-pad as a cross of four arms round an empty middle, each outlined on its own and the
/// held directions lit (a diagonal lights two).
fn dpad(placed: &Placed, pad: Option<&PadView>, body: gpui::Div) -> gpui::Div {
    let r = placed.draw_w;
    let arm_w = r * f64::from(tokens::TOUCH_DPAD_ARM_W);
    let gap = r * f64::from(tokens::TOUCH_DPAD_ARM_GAP);
    let arm_l = r - theme::half(arm_w) - gap;
    let lit = |button: GamepadButton| pad.is_some_and(|pad| pad.dpad.contains(&button));
    let arm = |button: GamepadButton, left: f64, top: f64, w: f64, h: f64| {
        let on = lit(button);
        div()
            .absolute()
            .left(px(left as f32))
            .top(px(top as f32))
            .w(px(w as f32))
            .h(px(h as f32))
            .rounded(px((arm_w * f64::from(tokens::TOUCH_DPAD_ARM_RADIUS)) as f32))
            .bg(color(if on {
                tokens::TOUCH_FILL_HELD
            } else {
                tokens::TOUCH_FILL
            }))
            .border(len(tokens::TOUCH_LINE_W))
            .border_color(color(if on {
                tokens::TOUCH_LINE_HELD
            } else {
                tokens::TOUCH_LINE
            }))
    };
    let across = r - theme::half(arm_w);
    let diameter = r + r;
    body.child(arm(GamepadButton::DpadUp, across, 0.0, arm_w, arm_l))
        .child(arm(
            GamepadButton::DpadDown,
            across,
            diameter - arm_l,
            arm_w,
            arm_l,
        ))
        .child(arm(GamepadButton::DpadLeft, 0.0, across, arm_l, arm_w))
        .child(arm(
            GamepadButton::DpadRight,
            diameter - arm_l,
            across,
            arm_l,
            arm_w,
        ))
}

/// While the HUD is summoned, its two touch toggles in a corner of the safe area away from the
/// HUD's dock (the HUD is drawn over this layer, so a toggle under it could not be pressed): the
/// top trailing corner, the bottom trailing one with the HUD on the top edge, the top leading
/// one with it on the trailing edge. The on-screen controls (Auto, On, Off), and (a phone held
/// upright, not half folded) the split layout. Each on a dark scrim (glass that Reduce
/// Transparency makes opaque), so its ink reads over a bright picture.
fn toggles(
    touch: &TouchView,
    actions: &TouchActions,
    safe: Edges<Pixels>,
    cx: &mut App,
) -> gpui::Div {
    let pill = |id: &'static str, label: String, on: bool, press: super::Cb, cx: &mut App| {
        let body = div()
            .min_h(len(tokens::TOUCH_TOGGLE_H))
            .px(len(tokens::TOUCH_TOGGLE_PAD))
            .flex()
            .items_center()
            .rounded(len(tokens::R_PILL))
            .bg(color(if on {
                tokens::TOUCH_TOGGLE_ON
            } else {
                tokens::TOUCH_TOGGLE_OFF
            }))
            .border_1()
            .border_color(color(if on {
                tokens::TOUCH_LINE_HELD
            } else {
                tokens::TOUCH_TOGGLE_LINE
            }))
            .text_color(color(tokens::TOUCH_TOGGLE_INK))
            .text_size(text_len(tokens::T_SM))
            .font_weight(FontWeight::SEMIBOLD)
            .child(label.clone());
        super::kit::pressable(
            body,
            id,
            super::kit::PressA11y::button(label).native_only(),
            Some(press),
            super::kit::PressPolicy::default()
                .tab(super::kit::TabPolicy::None)
                .pointer(super::kit::PointerPolicy::MouseDownStopPropagation)
                .cursor_pointer(false),
            cx,
        )
    };
    let choice = touch.prefs.pad;
    let inset = len(tokens::TOUCH_TOGGLE_INSET);
    let row = div().absolute();
    let row = match touch.dock {
        Dock::Top => row.bottom(safe.bottom + inset).right(safe.right + inset),
        Dock::Right => row.top(safe.top + inset).left(safe.left + inset),
        Dock::Bottom | Dock::Left => row.top(safe.top + inset).right(safe.right + inset),
    };
    let mut row = row
        .flex()
        .gap(len(tokens::TOUCH_TOGGLE_GAP))
        .block_mouse_except_scroll()
        .child(pill(
            "session.touch.controls",
            format!("Controls: {}", choice.label()),
            touch.pad_on,
            actions.toggle_pad.clone(),
            cx,
        ));
    if touch.can_split {
        row = row.child(pill(
            "session.touch.split",
            "Split: stream on top".to_owned(),
            touch.prefs.split || touch.split.is_some(),
            actions.toggle_split.clone(),
            cx,
        ));
    }
    row
}
