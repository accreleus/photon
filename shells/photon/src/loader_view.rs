//! The launch loader, the game switch, the failure card and the launch toast as elements (§3.2
//! Loader, Failure card, Toast; U7).
//!
//! The loader is the game's stage, full window: the same hero art as the game's page, at 40 %
//! luminance, lit from the left by the 118° scrim and faded to the canvas at the bottom. At the
//! bottom left, "Starting <game>" (`t-h1`, Sora 600) and one plain status line, the elapsed time in
//! mono after 5 s, and the actions; along the bottom edge the beam's track (§1.1): four segments
//! with 4 pt gaps, a segment lit only once its own signal has arrived, the active one with the
//! glint (gpui's animation, which holds still when macOS asks to reduce motion). A stall says what
//! is slow in one sentence; its explanation waits under Details. A terminal failure leaves the
//! track for a card over the dimmed stage: nothing on screen may still read as progress.
//!
//! Every colour and length is a token.

use crate::theme::Elevation as _;
use std::rc::Rc;

use gpui::{
    div, linear_color_stop, linear_gradient, prelude::*, relative, Animation, AnimationExt,
    AnyElement, FontWeight, SharedString,
};
use quasar_client_core::ui::{ActionId, Tone};

use super::home_view::stage_art;
use super::kit::{self, At, Plain};
use super::{Cb, Session, Ui};
use crate::elements;
use crate::model::loader::{countdown_line, LoaderView, StepState, ToastVariant, RAIL_LABELS};
use crate::screens::{FailurePanel, ToastPanel};
use crate::theme::loader::{
    CARD_W, GLINT_SHARE, LOG_MAX_H, STAGE_DIM, STATUS_W, TOAST_W, TRACK_GAP, TRACK_PENDING,
};
use crate::theme::{self, color, len, text_len, tokens};

/// The stage behind the loader, the switch and the card (§1.2, §3.2): the game's hero art (its
/// page's, so the art stays on screen from the tile to the first frame) or its gradient, dimmed
/// to 40 % luminance, under the 118° scrim, with the 96 pt fade to the canvas at the bottom
/// edge, where the track sits.
fn backdrop(session: &Session, ui: &Ui) -> AnyElement {
    let fill = || div().absolute().top_0().left_0().size_full();
    let mut dim = color(tokens::SURF_CANVAS);
    dim.a = STAGE_DIM;
    let fade = div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(len(tokens::STAGE_FADE))
        .bg(linear_gradient(
            0.0,
            linear_color_stop(color(tokens::SURF_CANVAS), 0.0),
            linear_color_stop(theme::clear(tokens::SURF_CANVAS), 1.0),
        ));
    fill()
        .bg(color(tokens::SURF_CANVAS))
        .child(stage_art(
            ui.art.hero.as_ref(),
            session.app_id,
            "loader.stage.skeleton",
        ))
        .child(fill().bg(dim))
        .child(fill().bg(linear_gradient(
            tokens::PHOTON_ANGLE,
            linear_color_stop(color(tokens::STAGE_SCRIM), 0.0),
            linear_color_stop(theme::clear(tokens::STAGE_SCRIM), tokens::STAGE_SCRIM_STOP),
        )))
        .child(fade)
        .into_any_element()
}

/// The bottom-left block, clear of the track under it.
fn block(ui: &Ui) -> gpui::Div {
    let (left, _) = super::page_inset(ui);
    // As far above the track as `s9` is above `s6`, wherever the track sits.
    let (_, track) = super::edge_room(ui, tokens::S6);
    div()
        .absolute()
        .left(left)
        .bottom(track + len(tokens::S9 - tokens::S6))
        .w(len(STATUS_W))
        .max_w_full()
        .flex()
        .flex_col()
        .gap(len(tokens::S2))
}

/// "Starting <game>" (`t-h1`, Sora 600).
fn title(text: impl Into<SharedString>) -> gpui::Div {
    theme::heading(text)
        .text_size(text_len(tokens::T_H1))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(tokens::TEXT))
}

/// A line of words in the body face.
fn words(text: impl Into<SharedString>, size: f32, fg: u32) -> gpui::Div {
    div()
        .text_size(text_len(size))
        .text_color(color(fg))
        .child(text.into())
}

/// A figure (a number and its unit) in mono.
fn figure(text: impl Into<SharedString>, size: f32, fg: u32) -> gpui::Div {
    theme::figure(text)
        .text_size(text_len(size))
        .text_color(color(fg))
}

/// The one status line: its words, its figure (the shader percentage), and the elapsed time.
fn status_line(view: &LoaderView) -> gpui::Div {
    div()
        .flex()
        .flex_wrap()
        .items_baseline()
        .gap(len(tokens::S2))
        .child(words(view.status.clone(), tokens::T_BASE, tokens::TEXT_2))
        .children(
            view.status_figure
                .clone()
                .map(|value| figure(value, tokens::T_BASE, tokens::TEXT_2)),
        )
        // A wait's line already carries its countdown: one figure on it, not two.
        .children(
            view.elapsed
                .clone()
                .filter(|_| view.waiting.is_none())
                .map(|elapsed| {
                    figure(elapsed.clone(), tokens::T_SM, tokens::TEXT_2)
                        .id(SharedString::from(format!("{}.elapsed", elements::LOADER)))
                        .aria_label(format!("{elapsed} elapsed"))
                        .ml(len(tokens::S2))
                }),
        )
}

/// The beam's track along the bottom edge (§1.1 Track, §3.2): one segment per signal, 4 pt
/// apart. A segment is lit (the beam) once its own signal has arrived; the one in flight carries
/// the glint, which travels once per `glint` and holds at its start under reduced motion (and
/// while stalled: the sentence above says what is slow, the beam never carries status); the rest
/// are the pending colour, 3:1 against the stage.
fn track(view: &LoaderView, ui: &Ui) -> gpui::Stateful<gpui::Div> {
    let beam = ui.beam();
    let (left, right) = super::page_inset(ui);
    // `s6` up, or on a TV the overscan margin (it was inside it, 46 pt from the bottom).
    let (_, bottom) = super::edge_room(ui, tokens::S6);
    let mut row = div()
        .id(SharedString::from(format!("{}.rail", elements::LOADER)))
        .role(gpui::Role::List)
        .aria_label("Connection progress")
        .absolute()
        .left(left)
        .right(right)
        .bottom(bottom)
        .flex()
        .gap(len(TRACK_GAP));
    for (index, state) in view.rail.iter().copied().enumerate() {
        let id = format!("{}.step.{index}", elements::LOADER);
        let segment = div()
            .id(SharedString::from(id.clone()))
            .accessibility_id(id)
            .role(gpui::Role::ListItem)
            .aria_label(format!(
                "{}, {}",
                RAIL_LABELS[index],
                match state {
                    StepState::Done => "done",
                    StepState::Active => "in progress",
                    StepState::Stalled => "stalled",
                    StepState::Pending => "not started",
                }
            ))
            .relative()
            .flex_1()
            .h(len(beam.width))
            .overflow_hidden()
            .bg(match state {
                StepState::Done => theme::raw(beam.rgba),
                _ => color(TRACK_PENDING),
            });
        let glint = || {
            div()
                .absolute()
                .top_0()
                .left_0()
                .h_full()
                .w(relative(GLINT_SHARE))
                .bg(theme::raw(beam.rgba))
        };
        row = row.child(match state {
            // Reduced motion (§3.1): no glint travels; the active segment shows it at rest.
            StepState::Active if theme::motion_reduced() => segment.child(glint()),
            StepState::Active => segment.child(glint().with_animation(
                SharedString::from(format!("{}.step.{index}.glint", elements::LOADER)),
                Animation::new(theme::ms(tokens::GLINT)).repeat(),
                |glint, delta| glint.left(relative(delta * (1.0 - GLINT_SHARE))),
            )),
            StepState::Stalled => segment.child(glint()),
            StepState::Done | StepState::Pending => segment,
        });
    }
    row
}

fn actions_row() -> gpui::Div {
    div()
        .mt(len(tokens::S3))
        .flex()
        .flex_wrap()
        .gap(len(tokens::S2))
}

fn activate(ui: &Ui, id: &'static str) -> Cb {
    let activate = Rc::clone(&ui.actions.activate);
    Rc::new(move |window, cx| activate(id, window, cx))
}

/// The loader, over the session's video region: opaque until the handoff, so nothing of the
/// compositor shows before the app has presented, and gone in the frame the stream is revealed.
pub(super) fn loader(
    session: &Session,
    view: &LoaderView,
    ui: &Ui,
    cx: &mut gpui::App,
) -> AnyElement {
    let mut inner = block(ui).child(title(view.title.clone()));
    if let Some(waiting) = &view.waiting {
        // A refusal core retries on its own clock: one status line, what it waits for and the
        // countdown in mono ("Waiting for a free slot · retry in 0:03"). VoiceOver hears the
        // whole of it, the web client's title and body included.
        inner = inner.child(
            div()
                .id(SharedString::from(format!(
                    "{}.countdown",
                    elements::LOADER
                )))
                .role(gpui::Role::Status)
                .aria_label(format!(
                    "{} {} {}",
                    waiting.title,
                    waiting.body,
                    countdown_line(waiting.seconds)
                ))
                .child(status_line(view)),
        );
    } else if let Some(stall) = &view.stall {
        // Not terminal: the track stays, this names the stuck phase in one sentence; the
        // explanation waits under Details.
        inner = inner
            .child(
                div()
                    .id(SharedString::from(format!("{}.stall", elements::LOADER)))
                    .role(gpui::Role::Alert)
                    .aria_label(stall.title)
                    .child(status_line(view)),
            )
            .child(div().flex().child(kit::disclosure(
                Plain::new(elements::LOADER_DETAILS).glass(),
                view.details_label(),
                view.details_open,
                ui,
                cx,
            )))
            .children(view.details_open.then(|| {
                words(stall.message, tokens::T_SM, tokens::TEXT_3).id(SharedString::from(format!(
                    "{}.stall.details",
                    elements::LOADER
                )))
            }));
    } else {
        inner = inner.child(status_line(view));
    }
    // Neutral buttons: the stage's only voice is the art's (§1.3).
    // At rest Cancel sits on the glass, so it stays legible over bright art.
    let cancel = kit::action_button(
        ActionId::LaunchCancel,
        {
            let cancel = At::new(elements::LOADER_CANCEL).words(view.cancel_words());
            if view.stall.is_none() {
                cancel.glass()
            } else {
                cancel
            }
        },
        ui,
        cx,
    );
    inner = inner.child(
        actions_row()
            .child(cancel)
            .children(view.can_keep_waiting.then(|| {
                kit::button(
                    Plain::new(elements::LOADER_KEEP_WAITING).glass(),
                    "Keep waiting",
                    Tone::Secondary,
                    ui,
                    cx,
                )
            })),
    );
    let scene = scene(session, ui)
        .role(gpui::Role::Status)
        .aria_label(if view.waiting.is_some() {
            "Waiting to launch".to_owned()
        } else {
            view.summary()
        })
        .child(backdrop(session, ui))
        .child(inner);
    // A wait keeps the track, unlit (the model holds every segment pending until it connects).
    scene.child(track(view, ui)).into_any_element()
}

/// The handoff (§1.2 art continuity): the loader's stage over the first frames of video, fading
/// out over `dur-fade` so the art gives way to the picture with no hard cut. Under reduced motion
/// gpui draws a one-shot animation at its end at once (no fade). It takes no clicks: the picture
/// under it does.
pub(super) fn handoff(session: &Session, ui: &Ui) -> AnyElement {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .child(backdrop(session, ui))
        .with_animation(
            SharedString::from(format!("{}.handoff", elements::LOADER)),
            Animation::new(theme::ms(tokens::DUR_FADE)).with_easing(theme::ease_out()),
            |stage, delta| stage.opacity(1.0 - delta),
        )
        .into_any_element()
}

/// A game switch (U8's Switch game) on the loader's stage: the target game's art, dimmed, and at
/// the bottom left "Switching to <game>" and what holds meanwhile. Nothing to cancel: the server
/// either lands the new app or rolls the old one back, and the stream stays connected throughout.
pub(super) fn swap(session: &Session, swap: &crate::model::hud::SwapView, ui: &Ui) -> AnyElement {
    let heading = swap.title();
    let line = swap.line();
    div()
        .id(SharedString::from(format!("{}.swap", elements::LOADER)))
        .accessibility_id(elements::LOADER)
        // A failure or a switch given up on interrupts; a switch going on is a status.
        .role(if swap.is_problem() {
            gpui::Role::Alert
        } else {
            gpui::Role::Status
        })
        .aria_label(format!("{heading}. {line}"))
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .overflow_hidden()
        .child(backdrop(session, ui))
        .child(
            block(ui)
                .child(title(heading))
                .child(words(line, tokens::T_BASE, tokens::TEXT_2)),
        )
        .block_mouse_except_scroll()
        .into_any_element()
}

/// The loader's root: the whole session region, its keys (Escape cancels or goes back, the arrows
/// move focus among its buttons).
fn scene(session: &Session, ui: &Ui) -> gpui::Stateful<gpui::Div> {
    let escape: Cb = if session.failure.is_some() {
        activate(ui, elements::LOADER_FAILURE_BACK)
    } else {
        activate(ui, elements::LOADER_CANCEL)
    };
    use super::{Cancel, FocusDown, FocusLeft, FocusRight, FocusUp};
    use crate::model::spatial::Direction;
    let focus = |direction| -> Cb {
        let move_focus = Rc::clone(&ui.actions.move_focus);
        Rc::new(move |window, cx| move_focus(direction, window, cx))
    };
    let (up, down, left, right) = (
        focus(Direction::Up),
        focus(Direction::Down),
        focus(Direction::Left),
        focus(Direction::Right),
    );
    let pointer_used = Rc::clone(&ui.actions.pointer_used);
    div()
        .id(elements::LOADER)
        .accessibility_id(elements::LOADER)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .overflow_hidden()
        .key_context(super::LOADER_CONTEXT)
        .on_action(move |_: &Cancel, window, cx| escape(window, cx))
        .on_action(move |_: &FocusUp, window, cx| up(window, cx))
        .on_action(move |_: &FocusDown, window, cx| down(window, cx))
        .on_action(move |_: &FocusLeft, window, cx| left(window, cx))
        .on_action(move |_: &FocusRight, window, cx| right(window, cx))
        .when(ui.ring.visible, |root| {
            root.capture_any_mouse_down(move |_, window, cx| pointer_used(window, cx))
        })
        // Nothing behind the loader takes a click (the picture would capture input).
        .block_mouse_except_scroll()
}

/// A row holding one secondary action on the content edge.
fn quiet_row(button: impl IntoElement) -> gpui::Div {
    div().flex().child(button)
}

/// The failure card (§3.2 Failure card), over the dimmed stage: the title says what happened, one
/// line says why, then the primary action (Try again when the failure is safe to retry, else
/// Back to game) and the other. Under a quiet Details row, closed at first: the error code and
/// the server's detail, the app log tail in mono, and Copy details. Never a raw code as the title
/// (`model::loader::failure_card` maps every code to words).
pub(super) fn failure(
    session: &Session,
    card: &FailurePanel,
    ui: &Ui,
    cx: &mut gpui::App,
) -> AnyElement {
    let failure = &card.failure;
    // Terminal: an alert, assertive, once (§6), in the kit's tree as on the native element.
    announce(
        cx,
        elements::LOADER,
        format!("{}. {}", failure.title, failure.message),
        false,
    );
    let mut actions = actions_row().items_center();
    for (id, action) in card.action_ids() {
        // One button set, at the Play pair's size (council round 2): the registry says which is
        // the primary, and the card which words it shows.
        let at = At::new(id).words(card.failure.kind.words(action)).tall();
        actions = actions.child(kit::action_button(action, at.glass(), ui, cx));
    }
    let mut body = div()
        .id(SharedString::from(format!("{}.failure", elements::LOADER)))
        .w(len(CARD_W))
        .max_w_full()
        .p(len(tokens::S6))
        .rounded(len(tokens::R_FEATURE))
        .border_1()
        .border_color(color(tokens::LINE_2))
        .bg(color(tokens::SURF_RAISED))
        .elevation_lg()
        .flex()
        .flex_col()
        .gap(len(tokens::S2))
        .child(
            theme::heading(failure.title.clone())
                .text_size(text_len(tokens::T_H2))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(tokens::TEXT)),
        )
        .child(words(
            failure.message.clone(),
            tokens::T_BASE,
            tokens::TEXT_2,
        ))
        .child(actions)
        .child(
            div()
                .mt(len(tokens::S3))
                .pt(len(tokens::S2))
                .border_t_1()
                .border_color(color(tokens::LINE))
                .child(quiet_row(kit::disclosure(
                    Plain::new(elements::LOADER_FAILURE_DETAILS).glass(),
                    card.details_label(),
                    card.details_open,
                    ui,
                    cx,
                ))),
        );
    if card.details_open {
        let mono = |text: String| {
            div()
                .font_family(ui.form.monospace_family())
                .text_size(text_len(tokens::T_XS))
                .text_color(color(tokens::TEXT_3))
                .child(text)
        };
        // A code in mono; the server's prose in the body face.
        body = body
            .children(failure.detail.clone().map(|detail| {
                if crate::model::loader::is_code(&detail) {
                    mono(detail)
                } else {
                    words(detail, tokens::T_SM, tokens::TEXT_3)
                }
            }))
            .children(failure.log_tail.clone().map(|tail| {
                mono(tail)
                    .id(SharedString::from(format!("{}.log", elements::LOADER)))
                    .max_h(len(LOG_MAX_H))
                    .overflow_y_scroll()
                    .p(len(tokens::S3))
                    .rounded(len(tokens::R_SM))
                    .bg(color(tokens::SURF_INSET))
                    .text_color(color(tokens::TEXT_2))
            }))
            .child(quiet_row(kit::button(
                Plain::new(elements::LOADER_FAILURE_COPY).glass(),
                card.copy_label(),
                Tone::Secondary,
                ui,
                cx,
            )));
    }
    scene(session, ui)
        .role(gpui::Role::Alert)
        .aria_label(format!("{}. {}", failure.title, failure.message))
        .child(backdrop(session, ui))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(len(tokens::S8))
                .child(body),
        )
        .into_any_element()
}

/// Register an announcement in the kit's accessibility tree under `id`: an alert (assertive) for
/// a failure, a status (polite) for news (§6, VoiceOver). The element itself carries the same
/// role and name natively.
fn announce(cx: &mut gpui::App, id: &'static str, label: String, polite: bool) {
    use gpui_ui_kit::{AccessibilityExt as _, AccessibilityNode, AriaLive, AriaProps, AriaRole};
    let props = if polite {
        AriaProps::with_role(AriaRole::Status).live(AriaLive::Polite)
    } else {
        AriaProps::with_role(AriaRole::Alert).live(AriaLive::Assertive)
    };
    cx.register_accessible(AccessibilityNode {
        element_id: id.into(),
        label: label.into(),
        props,
    });
}

/// The layer of a card that floats over the frame: a press on it is the card's, not the tile's, or
/// its Play's, behind it. Blocking the mouse also hides the press from the frame's root, so what
/// the root does with every press is done here: the software keyboard goes, and the ring.
fn card_layer(ui: &Ui) -> gpui::Div {
    let pointer_used = Rc::clone(&ui.actions.pointer_used);
    div()
        .absolute()
        .w(len(TOAST_W))
        .max_w_full()
        .block_mouse_except_scroll()
        .when(ui.chrome.tap_blurs, |card| {
            card.capture_any_mouse_down(|_, window, cx| window.blur(cx))
        })
        .when(ui.ring.visible, |card| {
            card.capture_any_mouse_down(move |_, window, cx| pointer_used(window, cx))
        })
}

/// A refused launch's toast, bottom right over the frame (§3.2 Toast): level 2, at most 420 pt
/// wide, its icon, its sentence (the title, and the web client's line under it), at most one
/// action, a Details disclosure where the server said more (its code in mono, never body text),
/// and its close, a × in the corner. An error or a warning stays until it is dismissed (the ×,
/// Escape, B) or resolved; info goes after 4 s (`model::loading`).
pub(super) fn toast(panel: &ToastPanel, ui: &Ui, cx: &mut gpui::App) -> AnyElement {
    let toast = &panel.toast;
    announce(
        cx,
        "toast",
        format!("{}. {}", toast.title, toast.body),
        toast.variant == ToastVariant::Info,
    );
    let (glyph, ink, fill, line, role) = match toast.variant {
        ToastVariant::Danger => (
            "!",
            tokens::DANGER_TEXT,
            tokens::DANGER_BG,
            tokens::DANGER_LINE,
            gpui::Role::Alert,
        ),
        ToastVariant::Warning => (
            "!",
            tokens::WARNING_TEXT,
            tokens::WARNING_BG,
            tokens::WARNING_LINE,
            gpui::Role::Alert,
        ),
        ToastVariant::Info => (
            "i",
            tokens::INFO_TEXT,
            tokens::INFO_BG,
            tokens::INFO_LINE,
            gpui::Role::Status,
        ),
    };
    // The tone's icon: a warning is a triangle, so it differs from an error by its shape and
    // not only its colour (review of PR #391); an error and info are a letter in a tinted disc.
    let icon = div()
        .flex_none()
        .size(len(tokens::S5))
        .flex()
        .items_center()
        .justify_center();
    let icon = if toast.variant == ToastVariant::Warning {
        icon.child(theme::glyph(
            crate::glyphs::Glyph::Warning,
            tokens::S5,
            tokens::HUD_ICON_STROKE,
            ink,
        ))
    } else {
        icon.rounded(len(tokens::R_PILL))
            .bg(color(fill))
            .text_size(text_len(tokens::T_XS))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color(ink))
            .child(glyph)
    };
    let mut buttons = div().flex().flex_wrap().items_center().gap(len(tokens::S2));
    if let Some(action) = toast.action {
        // The toast's one action is its primary: the Play pair.
        // At the control height, as Details beside it (council round 3).
        buttons = buttons.child(super::play_view::primary_compact(
            elements::TOAST_ACTION,
            action.label(),
            ui,
            cx,
        ));
    }
    if toast.detail.is_some() {
        buttons = buttons.child(kit::disclosure(
            Plain::new(elements::TOAST_DETAILS).glass(),
            panel.details_label(),
            panel.details_open,
            ui,
            cx,
        ));
    }
    // Under Details, line by line: a code the server led with in mono, its words after it.
    let details = toast
        .detail
        .as_deref()
        .filter(|_| panel.details_open)
        .map(|detail| {
            // A live region: VoiceOver reads the details out as they open.
            let mut lines = div()
                .id("toast.details")
                .role(gpui::Role::Status)
                .aria_label(format!("Details. {}", detail.replace('\n', ". ")))
                .flex()
                .flex_col()
                .gap(len(tokens::S1));
            for line in detail.lines() {
                let (code, rest) = crate::model::loader::split_code(line);
                lines = lines
                    .children(code.map(|code| {
                        div()
                            .font_family(ui.form.monospace_family())
                            .text_size(text_len(tokens::T_XS))
                            .text_color(color(tokens::TEXT_2))
                            .child(code.to_owned())
                    }))
                    .children(
                        rest.map(|rest| words(rest.to_owned(), tokens::T_XS, tokens::TEXT_3)),
                    );
            }
            lines
        });
    let text = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(len(tokens::S1))
        .child(
            div()
                .text_size(text_len(tokens::T_SM))
                .font_weight(FontWeight::MEDIUM)
                .text_color(color(tokens::TEXT))
                .child(toast.title.clone()),
        )
        .child(words(toast.body.clone(), tokens::T_SM, tokens::TEXT_2))
        .when(toast.action.is_some() || toast.detail.is_some(), |text| {
            text.child(buttons.mt(len(tokens::S2)))
        })
        .children(details);
    // The close: a × glyph, named Dismiss to VoiceOver, drawn through the kit (never a raw
    // toolkit Button).
    let dismiss = kit::dismiss_button(
        Plain::new(elements::TOAST_DISMISS),
        "\u{00d7}",
        "Dismiss",
        ui,
        cx,
    );
    // `s6` in from the corner, or on a TV the overscan margins.
    let (right, bottom) = super::edge_room(ui, tokens::S6);
    card_layer(ui)
        .right(right)
        .bottom(bottom)
        .child(
            theme::glass(
                theme::GlassLevel::Surface,
                gpui::Corners::all(len(tokens::R_PANEL)),
            )
            .id("toast")
            .accessibility_id("toast")
            .role(role)
            .aria_label(format!("{}. {}", toast.title, toast.body))
            .flex()
            .items_start()
            .gap(len(tokens::S3))
            .p(len(tokens::S4))
            // The tone's hairline in place of the glass's.
            .border_color(color(line))
            .elevation_md()
            .child(icon)
            .child(text)
            .child(dismiss),
        )
        .into_any_element()
}

/// The end summary (U9), bottom right over the frame where a toast would be: "Session complete",
/// the game, the figures (label, then the value in mono), the web client's one line of advice,
/// and Dismiss. Not modal: focus stays on the control that launched the session (§3.3), and
/// its Dismiss, or leaving the page, takes it away.
pub(super) fn summary(
    summary: &crate::model::lifecycle::EndSummary,
    ui: &Ui,
    cx: &mut gpui::App,
) -> AnyElement {
    let mut figures = div().flex().flex_col().gap(len(tokens::S1));
    for item in summary.figures() {
        figures = figures.child(
            div()
                .flex()
                .justify_between()
                .gap(len(tokens::S3))
                .child(words(item.label, tokens::T_SM, tokens::TEXT_3))
                .child(figure(item.value, tokens::T_SM, tokens::TEXT)),
        );
    }
    figures = figures.child(
        div()
            .flex()
            .justify_between()
            .gap(len(tokens::S3))
            .child(words("End reason", tokens::T_SM, tokens::TEXT_3))
            .child(words(
                summary.end_reason.clone(),
                tokens::T_SM,
                tokens::TEXT,
            )),
    );
    // `s6` in from the corner, or on a TV the overscan margins.
    let (right, bottom) = super::edge_room(ui, tokens::S6);
    card_layer(ui)
        .right(right)
        .bottom(bottom)
        .child(
            theme::glass(
                theme::GlassLevel::Surface,
                gpui::Corners::all(len(tokens::R_PANEL)),
            )
            .id(elements::SUMMARY)
            .accessibility_id(elements::SUMMARY)
            .role(gpui::Role::Status)
            .aria_label(format!("Session complete. {}", summary.app_name))
            .flex()
            .flex_col()
            .gap(len(tokens::S2))
            .p(len(tokens::S4))
            .elevation_md()
            .child(theme::kicker("Session complete"))
            .child(
                theme::heading(summary.app_name.clone())
                    .text_size(text_len(tokens::T_LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(tokens::TEXT)),
            )
            .child(figures)
            .child(words(
                summary.recommendation.clone(),
                tokens::T_SM,
                tokens::TEXT_2,
            ))
            .child(quiet_row(kit::button(
                Plain::new(elements::SUMMARY_DISMISS).glass(),
                "Dismiss summary",
                Tone::Secondary,
                ui,
                cx,
            ))),
        )
        .into_any_element()
}
