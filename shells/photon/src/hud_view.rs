//! The in-stream HUD as elements (U8), after `docs/design/hud-v3-reference.html` and the design
//! language's §3.2 HUD row, made compact by the owner's review (2026-11-25): a glass pill docked
//! to a screen edge with the beam's edge form on that side, the figures in Geist Mono; summoned,
//! the bar (the app, its codec, the figures, the four sections as glyphs, the actions, close), one
//! row at a fixed depth; a section open, the shelf on the bar's inward face, also at a fixed depth.
//! The picture makes room for exactly that depth (`model::room`), so the HUD never covers the
//! game. The alert banners sit at the top of the picture and are the only thing drawn over it
//! while input is captured. Every HUD surface is glass (`theme::glass`, HUD level): the picture
//! blurred behind it, `glass-hud-tint` over that (README, "Glass").
//!
//! Every value is a token. What is drawn is `HudView`'s; nothing here decides.

use std::rc::Rc;

use gpui::{div, prelude::*, px, AnyElement, App, FontWeight, SharedString};

use super::library_view::{control, ringed};
use super::{Cb, Session, Ui};
use crate::elements;
use crate::glyphs::Glyph;
use crate::model::hud::{
    Alert, AutoHide, Choice, Dock, HudTab, HudView, Level, Preset, Series, Signal, SignalTone,
    StatCard, StatRow, Tone,
};
use crate::theme::PointerHover as _;
use crate::theme::{self, color, hud as m, len, metrics, text_len, tokens};
use quasar_client_core::ui::ActionId;

/// Which of the HUD layer's parts a box holds: all of them over the picture, or (the split
/// layout, the HUD drawn in the pad's pane: `HudView::below`) the picture's (the swap scene, the
/// alerts) and the pane's (the HUD at its dock) apart, so no banner lies over the pad's controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Parts {
    All,
    Picture,
    Docked,
}

/// The HUD layer over the picture: the alerts, the swap scene, and the HUD at its dock (those of
/// them `parts` names).
pub(super) fn layer(
    session: &Session,
    hud: &HudView,
    parts: Parts,
    ui: &Ui,
    cx: &mut App,
) -> AnyElement {
    let picture = parts != Parts::Docked;
    let docks = parts != Parts::Picture;
    if let Some(swap) = &hud.swap {
        return if picture {
            super::loader_view::swap(session, swap, ui)
        } else {
            div().into_any_element()
        };
    }
    let mut root = div().absolute().top_0().left_0().size_full();
    if docks && hud.level != Level::Hidden {
        root = root.child(docked(hud, &session.room, ui, cx));
    }
    if picture && !hud.alerts.is_empty() {
        // A HUD on the top edge of this box holds it: the banners go to the bottom edge then,
        // never over it.
        let top_taken = docks && hud.level != Level::Hidden && hud.dock() == Dock::Top;
        root = root.child(alerts(&hud.alerts, top_taken, hud.captured, ui, cx));
    }
    root.into_any_element()
}

/// The banners, stacked at the top of the picture (`SessionBannerHost`), each on the HUD's glass.
fn alerts(
    alerts: &[Alert],
    at_bottom: bool,
    captured: bool,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    // A press on an alert is the alert's: not the window's drag strip or the picture under it.
    let mut stack = div()
        .block_mouse_except_scroll()
        .w(len(m::BANNER_W))
        .max_w_full()
        .flex()
        .flex_col()
        .gap(len(tokens::S2));
    for alert in alerts {
        let tone = match alert.tone {
            Tone::Success => super::kit::NoticeTone::Success,
            Tone::Warning => super::kit::NoticeTone::Warning,
            Tone::Critical => super::kit::NoticeTone::Danger,
        };
        let stripe = super::kit::notice_palette(tone).accent;
        let card = theme::glass(
            theme::GlassLevel::Hud,
            gpui::Corners::all(len(tokens::R_PANEL)),
        )
        .flex()
        .overflow_hidden()
        .child(div().w(len(tokens::S1)).flex_none().bg(color(stripe)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .px(len(tokens::S4))
                .py(len(tokens::S3))
                .flex()
                .flex_col()
                .gap(len(tokens::S1))
                .child(
                    div()
                        .text_size(text_len(tokens::T_SM))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color(tokens::TEXT))
                        .child(alert.title.clone()),
                )
                .child(
                    div()
                        .text_size(text_len(tokens::T_SM))
                        .text_color(color(tokens::TEXT_2))
                        .child(alert.message.clone()),
                )
                // A figure (the rejoin's time left) in mono, as every figure is.
                .children(alert.figure.clone().map(|figure| {
                    theme::figure(figure)
                        .text_size(text_len(tokens::T_SM))
                        .text_color(color(tokens::TEXT))
                }))
                // The device-health banner goes away when tapped, for the rest of its
                // episode (`model::hud::HealthBanner`); it says so while that can be done.
                .children(
                    dismiss_hint(alert, captured, theme::has_pointer(ui.form)).map(|hint| {
                        div()
                            .text_size(text_len(tokens::T_XS))
                            .text_color(color(tokens::TEXT_2))
                            .child(hint)
                    }),
                ),
        );
        stack = stack.child(if alert.dismissable {
            dismiss_target(card, ui, cx).into_any_element()
        } else {
            card.into_any_element()
        });
    }
    // Good news only ("Now playing"): announced politely, as a status; anything else interrupts.
    let news_only = alerts.iter().all(|alert| alert.tone == Tone::Success);
    div()
        .id("hud-alerts")
        .role(if news_only {
            gpui::Role::Status
        } else {
            gpui::Role::Alert
        })
        .absolute()
        .when(!at_bottom, |host| host.top(len(m::EDGE_INSET)))
        .when(at_bottom, |host| host.bottom(len(m::EDGE_INSET)))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(stack)
}

/// What a dismissable banner says about putting it away. Nothing where the pointer is the game's
/// (`captured`, on a form that clicks): the click would never reach the banner, which goes by
/// itself (`model::hud::HEALTH_SHOWN_MS`). A finger reaches it either way.
fn dismiss_hint(alert: &Alert, captured: bool, pointer: bool) -> Option<&'static str> {
    match (alert.dismissable, pointer) {
        (true, true) => (!captured).then_some("Click to dismiss"),
        (true, false) => Some("Tap to dismiss"),
        (false, _) => None,
    }
}

/// A dismissable banner as a button ("Dismiss the alert", `elements::HUD_ALERT_DISMISS`): a
/// click or tap, or a keyboard's Tab to it and Enter or Space, puts it away, as the HUD's own
/// buttons are pressed (`icon_button`), in the beam's ring while focused.
fn dismiss_target(card: gpui::Div, ui: &Ui, cx: &mut App) -> gpui::Div {
    let id = elements::HUD_ALERT_DISMISS;
    let body = super::kit::pressable(
        card,
        id,
        super::kit::PressA11y::button("Dismiss the alert"),
        Some(activate(ui, id)),
        super::kit::PressPolicy::default().space(super::kit::SpacePolicy::hud()),
        cx,
    );
    ringed(id, tokens::R_PANEL, ui, body)
}

/// The HUD at its dock: the bar, and the shelf on its inward face, at the depth the picture makes
/// room for (`model::room::hud_depth`). Open (bar or shelf), it enters with the room's motion: it
/// is drawn only in the band the picture has already left (`room.frame.insets` on its dock, the
/// same value the picture is fitted with this frame), anchored at the screen edge, so it rises
/// out of the edge as the picture moves and never lies over it; it fades in over the bar's depth,
/// and an opening shelf's content fades in as the room grows (`room.frame.grow`).
fn docked(hud: &HudView, room: &super::SessionRoom, ui: &Ui, cx: &mut App) -> AnyElement {
    let dock = hud.dock();
    let open = hud.level == Level::Shelf;
    let summoned = matches!(hud.level, Level::Bar | Level::Shelf);
    let (bar, focused_tip) = bar(hud, ui, cx);
    let (edge, edge_room) = beam_edge(dock, ui);
    // The beam's edge line lies along the docked side: the bar's content centres in what it
    // leaves, so a focused glyph's ring never meets the line (council round 2).
    let bar = match dock {
        Dock::Bottom => bar.pb(len(edge_room)),
        Dock::Top => bar.pt(len(edge_room)),
        Dock::Left => bar.pl(len(edge_room)),
        Dock::Right => bar.pr(len(edge_room)),
    };
    let bar = bar
        .flex_none()
        .when(open && dock.horizontal(), |bar| bar.w_full());
    let shelf = open.then(|| shelf(hud, laid_width(hud, room, ui), room.frame.grow, ui, cx));
    // One surface: the bar and the shelf share the glass, the radius only on the inward corners
    // (`REST_RADIUS`), none open on the docked edge.
    let r = len(m::RADIUS);
    let none = px(0.0);
    let radii = match dock {
        Dock::Bottom => gpui::Corners {
            top_left: r,
            top_right: r,
            bottom_right: none,
            bottom_left: none,
        },
        Dock::Top => gpui::Corners {
            top_left: none,
            top_right: none,
            bottom_right: r,
            bottom_left: r,
        },
        Dock::Left => gpui::Corners {
            top_left: none,
            top_right: r,
            bottom_right: r,
            bottom_left: none,
        },
        Dock::Right => gpui::Corners {
            top_left: r,
            top_right: none,
            bottom_right: none,
            bottom_left: r,
        },
    };
    // Open, the HUD meets every edge it docks to; at rest it floats clear of it. Its depth is the
    // room's (at most its share of the region), less that inset.
    let inset = if open { 0.0 } else { m::EDGE_INSET };
    // The room's depth for the HUD (its share of the region); a screen built without one (a test
    // rig) takes the tokens' own.
    let full = if room.hud_depth > 0.0 {
        room.hud_depth
    } else {
        crate::model::room::hud_depth(hud.level, dock, None)
    } as f32;
    // How much of it the picture has made room for this frame; the pill (closed) takes none. The
    // room is in window points from the region's edge (the HUD's box inset, then its depth at
    // the layout scale: `room::hud_insets_in`), so the HUD's inward edge is the picture's.
    // In the pad's pane (`HudView::below`) the picture makes no room for it: it is all shown.
    let shown = if summoned && !hud.below {
        let room_depth = room.frame.insets.on(dock) - room.hud_edge;
        ((room_depth / f64::from(crate::theme::layout().scale)) as f32).clamp(0.0, full)
    } else {
        full
    };
    // The rise's fade: over the bar's own depth, so a shelf opening from the bar keeps it lit.
    let bar_depth = crate::model::room::hud_depth(Level::Bar, dock, None) as f32;
    let opacity = if summoned && !hud.below && bar_depth > 0.0 {
        (shown / bar_depth).min(1.0)
    } else {
        1.0
    };
    let depth = full - inset;
    let mut body = theme::glass_faded(theme::GlassLevel::Hud, radii, opacity)
        .flex()
        .flex_none()
        .overflow_hidden()
        .when(dock.horizontal(), |body| body.max_w_full().h(len(depth)))
        .when(!dock.horizontal(), |body| body.max_h_full().w(len(depth)))
        .when(open && dock.horizontal(), |body| body.w_full())
        .when(open && !dock.horizontal(), |body| body.h_full());
    body = if dock.horizontal() {
        body.flex_col()
    } else {
        body.flex_row()
    };
    // Bar first, then the shelf on the inward face.
    body = match dock {
        Dock::Top | Dock::Left => body.child(bar).children(shelf),
        Dock::Bottom | Dock::Right => body.children(shelf).child(bar),
    };
    body = body.child(edge);
    let escape = activate(ui, elements::HUD_ESCAPE);
    let pointer_used = Rc::clone(&ui.actions.pointer_used);
    let focus = |direction| -> Cb {
        let move_focus = Rc::clone(&ui.actions.move_focus);
        Rc::new(move |window, cx| move_focus(direction, window, cx))
    };
    use super::{Cancel, FocusDown, FocusLeft, FocusRight, FocusUp};
    use crate::model::spatial::Direction;
    let (up, down, left, right) = (
        focus(Direction::Up),
        focus(Direction::Down),
        focus(Direction::Left),
        focus(Direction::Right),
    );
    let placed = ui.actions.hud_placed.clone();
    let surface = div()
        .id(elements::HUD)
        .accessibility_id(elements::HUD)
        .role(gpui::Role::Toolbar)
        .aria_label("Session menu")
        .flex_none()
        .relative()
        .opacity(opacity)
        .when(open && dock.horizontal(), |surface| surface.w_full())
        .when(open && !dock.horizontal(), |surface| surface.h_full())
        .when(dock.horizontal(), |surface| surface.max_w_full())
        .when(summoned, |surface| {
            surface
                .key_context(super::HUD_CONTEXT)
                .on_action(move |_: &Cancel, window, cx| escape(window, cx))
                .on_action(move |_: &FocusUp, window, cx| up(window, cx))
                .on_action(move |_: &FocusDown, window, cx| down(window, cx))
                .on_action(move |_: &FocusLeft, window, cx| left(window, cx))
                .on_action(move |_: &FocusRight, window, cx| right(window, cx))
        })
        .when(ui.ring.visible, |surface| {
            surface.capture_any_mouse_down(move |_, window, cx| pointer_used(window, cx))
        })
        // A click on the HUD is the HUD's, never the picture's (which would capture input).
        .block_mouse_except_scroll()
        .child(body)
        // Where it landed, for the automation driver (the picture must not meet it).
        .children(placed.map(|placed| {
            gpui::canvas(
                move |bounds, window, _| placed(bounds, window),
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full()
        }));
    // The band at the screen edge the HUD is drawn in: `shown` deep, clipping what the picture has
    // not yet left, the HUD anchored at the edge (its inward side overflows and is clipped).
    let band = div().absolute().flex().flex_row().overflow_hidden();
    // A top or bottom band spans the box, or keeps to one pane of a screen folded upright
    // (`SessionRoom::hud_span`, window points), so it never straddles the fold.
    let across = |band: gpui::Div| match room.hud_span {
        Some((left, width)) => band.left(px(left as f32)).w(px(width as f32)),
        None => band.left_0().right_0(),
    };
    let band = match dock {
        Dock::Bottom => across(band.bottom_0())
            .h(len(shown))
            .pb(len(inset))
            .justify_center()
            .items_end(),
        Dock::Top => across(band.top_0())
            .h(len(shown))
            .pt(len(inset))
            .justify_center()
            .items_start(),
        Dock::Left => band
            .left_0()
            .top_0()
            .bottom_0()
            .w(len(shown))
            .pl(len(inset))
            .justify_start()
            .items_center(),
        Dock::Right => band
            .right_0()
            .top_0()
            .bottom_0()
            .w(len(shown))
            .pr(len(inset))
            .justify_end()
            .items_center(),
    };
    let band = band.child(surface);
    // A side bar is glyphs only: a refused change's notice, else the focused control's name,
    // stands in the hint slot on the bar's inward side, outside the band (a top or bottom bar
    // shows it in its own hint slot).
    // Where focus follows touch every bar shows it there. In the bar it makes room for itself, and goes with
    // the focus ring as a finger comes down: the buttons moved under the finger, and it pressed another.
    let chip = if dock.horizontal() && !ui.chrome.tap_blurs {
        None
    } else {
        match (&hud.notice, focused_tip) {
            (Some(notice), _) => Some(hint_chip(notice.clone().into(), true)),
            (None, Some(tip)) => Some(hint_chip(tip.into(), false)),
            (None, None) => None,
        }
    };
    let chip = chip.map(|chip| {
        let host = div().absolute().flex().items_center();
        let host = match dock {
            Dock::Left => host.top_0().bottom_0().left(len(shown)),
            Dock::Right => host.top_0().bottom_0().right(len(shown)),
            Dock::Top => across(host).top(len(shown)).pt(len(tokens::S2)),
            Dock::Bottom => across(host).bottom(len(shown)).pb(len(tokens::S2)),
        };
        host.when(dock.horizontal(), |host| host.justify_center())
            .child(chip)
    });
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .child(band)
        .children(chip)
        .into_any_element()
}

/// The hint slot of a side dock, and of every dock where focus follows touch: a refused change's notice
/// (an alert, in the warning text) or the focused glyph's name, as a small glass label.
fn hint_chip(text: SharedString, notice: bool) -> gpui::Stateful<gpui::Div> {
    super::kit::glass_chip(text, notice.then_some(super::kit::NoticeTone::Warning))
        .id("hud-hint-chip")
        // A refused change is an alert; the focused glyph's name is a plain label (VoiceOver already
        // reads the focused button's name, so a status here would say it twice on every move).
        .when(notice, |chip| chip.role(gpui::Role::Alert))
        .mx(len(tokens::S2))
        .max_w(len(m::SHELF_COL_W))
        // A press on it is its own, not the drag strip's or the picture's.
        .block_mouse_except_scroll()
}

/// The beam's edge form (§1.1): a line of the beam along the HUD's screen-edge side, where it is
/// docked; and the room the bar keeps clear of it (its widest form, the contrast beam's, and a
/// hairline), so a ring inside the bar never touches the line.
fn beam_edge(dock: Dock, ui: &Ui) -> (gpui::Div, f32) {
    let beam = ui.beam();
    let line = div().absolute().bg(theme::raw(beam.rgba));
    let line = match dock {
        Dock::Bottom => line.left_0().right_0().bottom_0().h(len(beam.width)),
        Dock::Top => line.left_0().right_0().top_0().h(len(beam.width)),
        Dock::Left => line.top_0().bottom_0().left_0().w(len(beam.width)),
        Dock::Right => line.top_0().bottom_0().right_0().w(len(beam.width)),
    };
    (line, tokens::BEAM_W_CONTRAST)
}

fn activate(ui: &Ui, id: &'static str) -> Cb {
    let activate = Rc::clone(&ui.actions.activate);
    Rc::new(move |window, cx| activate(id, window, cx))
}

/// A line of the bar: a row on a top or bottom dock, a column on a side one.
fn line(dock: Dock) -> gpui::Div {
    let line = div().flex().gap(len(tokens::S2)).items_center();
    if dock.horizontal() {
        line.flex_row()
    } else {
        line.flex_col()
    }
}

/// A section's glyph and tooltip (its accessible name is the section's label).
fn tab_glyph(tab: HudTab) -> (Glyph, &'static str) {
    match tab {
        HudTab::Games => (Glyph::Games, "Switch game"),
        HudTab::Input => (Glyph::Input, "Controller & input"),
        HudTab::Stats => (
            Glyph::Stats,
            crate::chord_text!("Performance stats ({})", Stats),
        ),
        HudTab::Display => (Glyph::Display, "Display"),
    }
}

/// The bar (or, at rest, the pill), one line at its fixed depth: the connection glyph, the app and
/// its codec, the figures; the sections as glyphs, the actions and the chevron, as 28 pt icon
/// buttons; on a top or bottom dock, the hint slot (the focused control's name and shortcut, else
/// the chords). On a side dock it is a 39 pt column. Answers the focused control's tooltip too
/// (a side dock shows it beside the bar).
fn bar(hud: &HudView, ui: &Ui, cx: &mut App) -> (gpui::Div, Option<&'static str>) {
    let dock = hud.dock();
    let items = &hud.prefs.items;
    let summoned = matches!(hud.level, Level::Bar | Level::Shelf);
    let mut focused_tip: Option<&'static str> = None;
    let mut note_focus = |id: &str, tip: &'static str| {
        if ui.ring.shows_on(id) {
            focused_tip = Some(tip);
        }
    };
    // On a narrow window the readout gives way first (it shrinks and is cut), with the hint; the
    // controls never shrink, so none is ever clipped off the window.
    let mut readout = line(dock)
        .when(dock.horizontal(), |readout| {
            readout.min_w_0().overflow_hidden()
        })
        .when(!dock.horizontal(), |readout| readout.flex_none());
    if items.signal {
        readout = readout.child(signal(hud.signal));
    }
    // The app's name needs a row's room; on a side dock the shelf's heading carries it.
    let fit = hud.bar_shows();
    if summoned && fit.title && dock.horizontal() {
        readout = readout.child(
            div()
                .max_w(len(m::SHELF_COL_W))
                .truncate()
                .text_size(text_len(tokens::T_SM))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(tokens::TEXT))
                .child(hud.title.clone()),
        );
    }
    // On a side dock the column has room for it; on a top or bottom one only a wide enough bar.
    if fit.codec || (items.codec && !dock.horizontal()) {
        if let Some(codec) = hud.codec {
            readout = readout.child(chip(codec));
        }
    }
    if items.metrics {
        for figure in &hud.figures {
            let reading = div()
                .flex()
                .items_baseline()
                .gap(len(tokens::S1))
                .when(!dock.horizontal(), |reading| {
                    reading.flex_col().items_center()
                })
                .child(
                    theme::figure(figure.value.clone())
                        .whitespace_nowrap()
                        .text_size(text_len(m::FIGURE))
                        .text_color(color(tokens::TEXT)),
                )
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_size(text_len(m::UNIT))
                        .text_color(color(tokens::TEXT_2))
                        .child(figure.unit),
                );
            readout = readout.child(reading);
        }
    }
    let mut controls = line(dock).flex_none().gap(len(tokens::S1));
    if summoned {
        for tab in HudTab::ALL {
            let id = elements::hud_tab(tab);
            let (glyph, tip) = tab_glyph(tab);
            note_focus(&id, tip);
            let press = activate_owned(ui, id.clone());
            controls = controls.child(icon_button(
                &id,
                glyph,
                tab.label(),
                tip,
                Look {
                    selected: hud.tab == Some(tab),
                    ..Look::default()
                },
                press,
                ui,
                cx,
            ));
        }
        controls = controls.child(divider(dock));
    }
    for id in hud.action_ids() {
        let (button, tip) = action(hud, &id, ui, cx);
        note_focus(&id, tip);
        controls = controls.child(button);
    }
    // The chevron points at the shelf it would open at rest, and back at the edge open.
    let (chevron_id, chevron_label, chevron_tip) = if summoned {
        (
            elements::HUD_CLOSE,
            "Close the menu",
            crate::chord_text!("Close the menu ({})", HudSummon),
        )
    } else {
        (
            elements::HUD_MENU,
            "Open the menu",
            crate::chord_text!("Menu ({})", HudSummon),
        )
    };
    note_focus(chevron_id, chevron_tip);
    let inward = match (dock, summoned) {
        (Dock::Bottom, false) | (Dock::Top, true) => Glyph::ChevronUp,
        (Dock::Bottom, true) | (Dock::Top, false) => Glyph::ChevronDown,
        (Dock::Left, false) | (Dock::Right, true) => Glyph::ChevronRight,
        (Dock::Left, true) | (Dock::Right, false) => Glyph::ChevronLeft,
    };
    controls = controls.child(icon_button(
        chevron_id,
        inward,
        chevron_label,
        chevron_tip,
        Look::default(),
        activate(ui, chevron_id),
        ui,
        cx,
    ));
    let mut bar = line(dock)
        .when(dock.horizontal(), |bar| {
            bar.min_h(len(m::BAR_H))
                .max_w_full()
                .min_w_0()
                .justify_center()
                .px(len(tokens::S3))
        })
        .when(!dock.horizontal(), |bar| {
            bar.w(len(m::SIDE_W))
                .py(len(tokens::S2))
                .justify_center()
                .overflow_hidden()
        })
        .gap(len(tokens::S3))
        .child(readout)
        .child(controls);
    if dock.horizontal() {
        // The hint slot: the focused control's name (its tooltip, for keyboard and controller
        // focus), a refused change's notice, else the chords. One line, cut short before it wraps.
        // The focused control's name and its chord keep their room: the readout gives way to them
        // (council round 1), only the chord reminder is cut short.
        // Neither where focus follows touch: beside the bar, where they move nothing (`docked`).
        let (notice, tip) = if ui.chrome.tap_blurs {
            (None, None)
        } else {
            (hud.notice.as_ref(), focused_tip)
        };
        let reserve = notice.is_some() || tip.is_some();
        let (text, tone, alert) = match (notice, tip) {
            // A refused change's notice holds the slot for as long as it lasts, as an alert.
            (Some(notice), _) => (
                Some(SharedString::from(notice.clone())),
                tokens::WARNING_TEXT,
                true,
            ),
            (None, Some(tip)) => (Some(SharedString::from(tip)), tokens::TEXT, false),
            // No chords to remind of on a TV, a phone or a pad (`keys::show_chords`).
            (None, None) if summoned && items.hint && crate::platform::keys::chords_shown() => (
                // The release chord beside the summon's: a summon while captured released input.
                Some(SharedString::from(crate::chord_text!(
                    "{} closes · {} captures and releases · Esc steps back",
                    HudSummon,
                    Release
                ))),
                tokens::TEXT_2,
                false,
            ),
            // Without chords, the form's own words for closing and reopening the menu (a TV's
            // remote and controller).
            (None, None) if summoned && items.hint => (
                ui.form.hud_hint().map(SharedString::from),
                tokens::TEXT_2,
                false,
            ),
            _ => (None, tokens::TEXT_2, false),
        };
        if let Some(text) = text {
            bar = bar.child(
                div()
                    .id("hud-hint")
                    .role(if alert {
                        gpui::Role::Alert
                    } else {
                        gpui::Role::Status
                    })
                    .when(reserve, |hint| hint.flex_none().whitespace_nowrap())
                    .when(!reserve, |hint| hint.min_w_0().truncate())
                    .text_size(text_len(tokens::T_XS))
                    .text_color(color(tone))
                    .child(text),
            );
        }
    }
    (bar, focused_tip)
}

/// A hairline between the sections and the actions.
fn divider(dock: Dock) -> gpui::Div {
    let rule = div().flex_none().bg(color(tokens::GLASS_BORDER));
    if dock.horizontal() {
        rule.w(px(tokens::HAIRLINE)).h(len(m::ICON))
    } else {
        rule.h(px(tokens::HAIRLINE)).w(len(m::ICON))
    }
}

/// The four-bar connection glyph (`Signal`): the lit bars rise with the quality (the cue that
/// does not rest on colour) and take its colour, `success` full, `warning` as it degrades,
/// `danger` when bad; the rest are the dim line.
fn signal(signal: Signal) -> gpui::Stateful<gpui::Div> {
    let ink = match signal.tone() {
        SignalTone::Success => tokens::SUCCESS,
        SignalTone::Warning => tokens::WARNING,
        SignalTone::Danger => tokens::DANGER,
    };
    let mut bars = div()
        .id("hud-signal")
        .role(gpui::Role::Image)
        .aria_label(signal.label())
        .flex()
        .items_end()
        .gap(px(tokens::HAIRLINE));
    for index in 0..4 {
        let lit = index < signal.bars();
        bars = bars.child(
            div()
                .w(len(m::SIGNAL_BAR_W))
                .h(len(m::SIGNAL_STEP * (index + 1) as f32))
                .rounded(px(tokens::HAIRLINE))
                .bg(color(if lit { ink } else { tokens::LINE_2 })),
        );
    }
    bars
}

/// The codec chip (`t-xs`, mono, on the control fill).
fn chip(text: &'static str) -> gpui::Div {
    super::kit::readout_chip(text)
}

fn activate_owned(ui: &Ui, id: String) -> Cb {
    let activate = Rc::clone(&ui.actions.activate);
    Rc::new(move |window, cx| activate(&id, window, cx))
}

/// How an icon button looks at rest.
#[derive(Clone, Copy, Default)]
struct Look {
    selected: bool,
    disabled: bool,
}

/// What the tooltip shows: the button's name and its shortcut.
struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        super::kit::glass_chip(self.0.clone(), None)
    }
}

/// A 28 pt pill with a 16 pt line icon (`.ib`): its accessibility label, a tooltip with its
/// shortcut, the selected fill, and the beam's ring on keyboard or controller focus. Return and
/// Space press it, as a click does.
#[allow(clippy::too_many_arguments)]
fn icon_button(
    id: &str,
    glyph: Glyph,
    label: &str,
    tip: &'static str,
    look: Look,
    press: Cb,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Div {
    let enabled = !look.disabled;
    let ink = if look.selected {
        tokens::TEXT
    } else {
        tokens::TEXT_2
    };
    crate::theme::record_ink(id, ink);
    // The accessible name carries the shortcut the tooltip shows.
    let name = accessible_name(label, tip);
    // The pill as drawn; on a touch form the button around it is a finger's target (44 pt,
    // `theme::touch_target`) and lends the bar's depth nothing: it reaches past the bar's line
    // equally above and below, so the HUD keeps the depth the model gives it (`room::hud_depth`).
    let pill = div()
        .size(len(m::ICON_BUTTON))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(len(tokens::R_PILL))
        .when(look.selected, |pill| pill.bg(color(tokens::SURF_CONTROL)))
        .child(theme::glyph(glyph, m::ICON, m::ICON_STROKE, ink));
    let target = theme::touch_target(ui.form).map(|target| target.max(m::ICON_BUTTON));
    let body = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(len(tokens::R_PILL))
        .map(|body| match target {
            Some(target) => body
                .size(len(target))
                .my(-len(theme::centred(target, m::ICON_BUTTON))),
            None => body.size(len(m::ICON_BUTTON)),
        })
        .when(!enabled, |body| body.opacity(metrics::DISABLED_OPACITY))
        .child(pill);
    let body = super::kit::pressable(
        body,
        SharedString::from(id.to_owned()),
        super::kit::PressA11y::button(name).selected(look.selected),
        Some(press),
        super::kit::PressPolicy::default()
            .enabled(enabled)
            .space(super::kit::SpacePolicy::hud())
            .hover(|style| style.bg(color(tokens::GLASS_CONTROL))),
        cx,
    )
    // A tooltip only where a pointer hovers: on touch a tap counts as a hover that never
    // leaves, so the tip would stay open over the picture.
    .when(theme::has_pointer(ui.form), |body| {
        body.tooltip(move |_, cx| cx.new(|_| Tip(SharedString::from(tip))).into())
    });
    ringed(id, tokens::R_PILL, ui, body)
}

/// The microphone control's words: the switch on its way, else core's state.
fn mic_label(mic: &crate::model::hud::Mic) -> &'static str {
    match mic.pending {
        Some(true) => "Microphone turning on…",
        Some(false) => "Microphone turning off…",
        None => mic.state.label(),
    }
}

/// A button's accessible name: its label, and the shortcut its tooltip names (the tooltip's
/// trailing parenthesis, `⌃⌥⇧Q` in "Menu (⌃⌥⇧Q)"), when the label does not say it already.
fn accessible_name(label: &str, tip: &str) -> String {
    let shortcut = tip
        .strip_suffix(')')
        .and_then(|head| head.rfind('(').map(|at| &head[at + 1..]))
        .filter(|keys| !keys.is_empty() && !label.contains(*keys));
    match shortcut {
        Some(keys) => format!("{label} ({keys})"),
        None => label.to_owned(),
    }
}

/// One of the shelf's controls: a strip item (selected: the control fill and the strong text), in
/// the beam's ring, pressed through `activate`.
fn item(
    id: &str,
    label: &str,
    selected: bool,
    enabled: bool,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    item_marked(id, label, selected, enabled, false, ui, cx)
}

/// A choice of a set (Display, the layout): the same, with a check on the selected one, so the
/// state is not colour alone (the one "selected" look, §3.2).
fn choice_item(
    id: &str,
    label: &str,
    selected: bool,
    enabled: bool,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    item_marked(id, label, selected, enabled, true, ui, cx)
}

fn item_marked(
    id: &str,
    label: &str,
    selected: bool,
    enabled: bool,
    check: bool,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    let text = if selected {
        tokens::TEXT
    } else if enabled {
        tokens::TEXT_2
    } else {
        tokens::TEXT_4
    };
    // Compact: the shelf holds three lines of these in its fixed depth.
    let body = div()
        .px(len(tokens::S2))
        .py(len(tokens::S1))
        .rounded(len(tokens::R_CONTROL))
        .text_size(text_len(tokens::T_SM))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color(text))
        .whitespace_nowrap()
        .when(selected, |body| body.bg(color(tokens::SURF_CONTROL)))
        .when(enabled && !selected, |body| {
            body.hover_pointer(|style| style.text_color(color(tokens::TEXT)))
        })
        .when(!enabled, |body| body.opacity(metrics::DISABLED_OPACITY))
        .child(
            div()
                .flex()
                .items_center()
                .gap(len(tokens::S1))
                .when(check && selected, |line| line.child("✓"))
                .child(label.to_owned()),
        );
    anchored(
        id,
        ui,
        ringed(
            id,
            tokens::R_CONTROL,
            ui,
            control(id, label, body, selected, enabled, ui, cx),
        ),
    )
}

/// A shelf control `id`, holding the shelf's scroll anchor while it has focus: a key or pad move
/// onto it scrolls the shelf just far enough to show it (`view::reveal_hud`).
fn anchored(id: &str, ui: &Ui, control: gpui::Div) -> gpui::Stateful<gpui::Div> {
    super::kit::hud_anchor(id, ui, control)
}

/// The actions the item set shows: capture, microphone, full screen, end session; each with its
/// tooltip.
fn action(hud: &HudView, id: &str, ui: &Ui, cx: &mut App) -> (AnyElement, &'static str) {
    let tip = match id {
        elements::HUD_CAPTURE => crate::chord_text!("Capture or release input ({})", Release),
        elements::HUD_MIC => hud
            .mic
            .unavailable
            .filter(|_| hud.mic.pending.is_none())
            .unwrap_or(mic_label(&hud.mic)),
        elements::HUD_FULLSCREEN => crate::chord_text!("Full screen ({})", Fullscreen),
        _ => ActionId::SessionEnd.spec().label(),
    };
    let button = match id {
        elements::HUD_CAPTURE => icon_button(
            id,
            Glyph::Capture,
            if hud.captured {
                "Release input"
            } else {
                "Capture input"
            },
            crate::chord_text!("Capture or release input ({})", Release),
            Look {
                selected: hud.captured,
                ..Look::default()
            },
            activate(ui, elements::HUD_CAPTURE),
            ui,
            cx,
        )
        .into_any_element(),
        // A press shows the state it asked for at once, its glyph and its words; the fill
        // follows once core says the engine has it (CF-3).
        elements::HUD_MIC => icon_button(
            id,
            if hud.mic.shown_on() {
                Glyph::Mic
            } else {
                Glyph::MicOff
            },
            mic_label(&hud.mic),
            hud.mic
                .unavailable
                .filter(|_| hud.mic.pending.is_none())
                .unwrap_or(mic_label(&hud.mic)),
            Look {
                selected: hud.mic.on,
                disabled: !hud.mic.state.pressable(),
            },
            activate(ui, elements::HUD_MIC),
            ui,
            cx,
        )
        .into_any_element(),
        elements::HUD_FULLSCREEN => icon_button(
            id,
            Glyph::Fullscreen,
            "Full screen",
            crate::chord_text!("Full screen ({})", Fullscreen),
            Look::default(),
            activate(ui, elements::HUD_FULLSCREEN),
            ui,
            cx,
        )
        .into_any_element(),
        // End session: the session's own action, drawn through the kit's opaque glyph constructor
        // so it is destructive on every form and dock (owner decision 1, issue #13).
        _ => super::kit::action_glyph(
            ActionId::SessionEnd,
            super::kit::At::new(elements::HUD_EXIT),
            Glyph::Exit,
            ActionId::SessionEnd.spec().label(),
            Rc::clone(&ui.actions.end_session),
            ui,
            cx,
        )
        .into_any_element(),
    };
    (button, tip)
}

/// How wide the box is that a top or bottom HUD spans, window points: the region less the safe area
/// at its sides. A pane's width (a screen folded upright, or the pad's when split) is inside the
/// safe area already.
fn laid_width(hud: &HudView, room: &super::SessionRoom, ui: &Ui) -> Option<gpui::Pixels> {
    let region = px(hud.region_w? as f32);
    if room.hud_span.is_some() || hud.below {
        return Some(region);
    }
    let safe = super::overlay_safe(ui.form, ui.chrome.safe_area);
    Some(region - safe.left - safe.right)
}

/// The shelf: one section at a time (`Shelf.tsx`), as deep as its content on a top or bottom dock
/// (council round 2: a fixed depth cut the Display help, the menu's layout row and the stats
/// verdict), at most its share of the region (`room::hud_depth_fit`); the content is measured as
/// it is laid out and the picture's room follows it.
/// a short note on the leading side, its controls beside them; on a side dock they stack. The
/// shelf sits straight on the HUD's glass (no inner panel: with the picture out from under the
/// HUD, a second tint only darkened it); content that does not fit scrolls. `grow` fades it in as
/// the picture makes room for it; `width` is [`laid_width`].
fn shelf(
    hud: &HudView,
    width: Option<gpui::Pixels>,
    grow: f32,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Div {
    let dock = hud.dock();
    let content = match hud.tab {
        Some(HudTab::Games) => games(hud, ui, cx),
        Some(HudTab::Input) => input(hud, ui, cx),
        Some(HudTab::Stats) => stats(hud, width, ui, cx),
        Some(HudTab::Display) => display(hud, ui, cx),
        None => div(),
    };
    // The content's own depth, as laid out, for the room the picture makes: a top or bottom
    // shelf fits it. A canvas over the content reads its bounds; the shelf adds its padding, the
    // hairline between it and the bar, and the glass's border above and below.
    let measure = hud
        .shelf_key()
        .zip(ui.actions.shelf_fit.clone())
        .map(|(key, fit)| {
            gpui::canvas(
                move |bounds, window, _| {
                    let depth = f64::from(theme::unscaled(bounds.size.height) + m::SHELF_CHROME);
                    fit(key, depth, window);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full()
        });
    let content = div().relative().child(content).children(measure);
    let scroll = &ui.focus.hud_scroll;
    // Another section (or dock, or way of showing it) opens at its top, not at the last one's
    // scroll position (PR #389 review).
    let key = hud.shelf_key();
    let last = ui.focus.hud_section.replace(key);
    if key.is_some() && !matches!((last, key), (Some(a), Some(b)) if a.same_section(&b)) {
        scroll.set_offset(gpui::point(px(0.0), px(0.0)));
    }
    let shelf = div()
        .id("hud-shelf")
        .role(gpui::Role::Group)
        .aria_label(hud.tab.map_or("", HudTab::label))
        .track_scroll(scroll)
        .overflow_y_scroll()
        .size_full()
        .px(len(tokens::S4))
        .py(len(tokens::S2))
        .opacity(grow)
        .child(content);
    // More above or below than the shelf shows: the content fades out at that edge, so a cut
    // row reads as "scrolls" rather than as clipped (council round 2).
    let max = theme::unscaled(scroll.max_offset().y);
    let at = -theme::unscaled(scroll.offset().y);
    let fade = |down: bool| {
        let edge = div()
            .absolute()
            .left_0()
            .right_0()
            .h(len(m::SHELF_FADE))
            .bg(gpui::linear_gradient(
                if down { metrics::DOWN } else { 0.0 },
                gpui::linear_color_stop(theme::clear(tokens::GLASS_HUD_TINT), 0.0),
                gpui::linear_color_stop(color(tokens::GLASS_HUD_TINT), 1.0),
            ));
        // And a chevron at its trailing end, pointing the way the rest is.
        let cue = div()
            .absolute()
            .right(len(tokens::S4))
            .when(down, |cue| cue.bottom_0())
            .when(!down, |cue| cue.top_0())
            .child(theme::glyph(
                if down {
                    Glyph::ChevronDown
                } else {
                    Glyph::ChevronUp
                },
                m::ICON,
                m::ICON_STROKE,
                tokens::TEXT_2,
            ));
        if down {
            edge.bottom_0().child(cue)
        } else {
            edge.top_0().child(cue)
        }
    };
    let shelf = div()
        .relative()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .child(shelf)
        .when(max > m::SCROLL_SLACK && at > m::SCROLL_SLACK, |host| {
            host.child(fade(false))
        })
        .when(
            max > m::SCROLL_SLACK && at < max - m::SCROLL_SLACK,
            |host| host.child(fade(true)),
        );
    let rule = div().flex_none().bg(color(tokens::GLASS_BORDER));
    let rule = if dock.horizontal() {
        rule.h(px(tokens::HAIRLINE)).w_full()
    } else {
        rule.w(px(tokens::HAIRLINE)).h_full()
    };
    let wrap = div().flex().flex_1().min_h_0().min_w_0();
    match dock {
        Dock::Bottom => wrap.flex_col().child(shelf).child(rule),
        Dock::Top => wrap.flex_col().child(rule).child(shelf),
        Dock::Left => wrap.flex_row().child(rule).child(shelf),
        Dock::Right => wrap.flex_row().child(shelf).child(rule),
    }
}

/// A section: its name (the kicker) and what it says on the leading side, then its body. A row
/// on a top or bottom dock (the heading a fixed column), stacked on a side one.
fn section(rows: bool, title: &'static str, lead: gpui::Div, body: gpui::Div) -> gpui::Div {
    section_with(rows, title, lead, body, false)
}

/// [`section`]; `fit`: the heading column is at least its width and as wide as a no-wrap line in
/// its lead (the stats' plain verdict, council round 2), rather than exactly its width.
fn section_with(
    rows: bool,
    title: &'static str,
    lead: gpui::Div,
    body: gpui::Div,
    fit: bool,
) -> gpui::Div {
    let heading = div()
        .flex()
        .flex_col()
        .gap(len(tokens::S1))
        .child(theme::type_role(theme::TypeRole::GlassKicker, title))
        .child(lead);
    if rows {
        div()
            .flex()
            .gap(len(tokens::S4))
            .child(if fit {
                heading.min_w(len(m::SHELF_COL_W)).flex_none()
            } else {
                heading.w(len(m::SHELF_COL_W)).flex_none()
            })
            .child(body.flex_1().min_w_0())
    } else {
        div()
            .flex()
            .flex_col()
            .gap(len(tokens::S3))
            .child(heading)
            .child(body)
    }
}

fn wrap_row() -> gpui::Div {
    div().flex().flex_wrap().gap(len(tokens::S2))
}

fn note(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(text_len(tokens::T_XS))
        .text_color(color(tokens::TEXT_2))
        .child(text.into())
}

/// Switch game (`GamesPane`): the library, the app playing first and not pickable. On every form
/// but the TV's one row of covers across, without their names (the accessible label carries the
/// name, the one playing ringed; owner decision 2 of #13), scrolling across with the focused cover
/// kept in view. The TV keeps its named grid, read from across the room.
fn games(hud: &HudView, ui: &Ui, cx: &mut App) -> gpui::Div {
    let note = note("Keeps this session and its stream: no reconnect, same resolution.");
    if ui.form == crate::device::Form::Tv {
        let mut grid = wrap_row().gap(len(tokens::S3));
        for game in &hud.games {
            grid = grid.child(game_tile(game, ui, cx));
        }
        return section(beside(hud), "Switch game", note, grid);
    }
    let scroll = &ui.focus.hud_games;
    // The covers are the scroll's own children, so a cover's index is its item. Scrolled to
    // only when the ring moves onto another cover: a wheel or trackpad then browses the row
    // without being pulled back to the focused one each frame.
    let ringed_on = hud
        .games
        .iter()
        .position(|game| ui.ring.shows_on(&game.id()));
    if ui.focus.hud_games_shown.replace(ringed_on) != ringed_on {
        if let Some(index) = ringed_on {
            scroll.scroll_to_item(index);
        }
    }
    // Room for the focus ring round the first and last cover, which the scroll would clip
    // (off the TV the ring has no bloom: its offset and line fit in S1).
    let room = tokens::S1;
    let mut row = div()
        .id("hud-games-row")
        .flex()
        .w_full()
        .gap(len(tokens::S2))
        .p(len(room))
        .track_scroll(scroll)
        .overflow_x_scroll();
    for game in &hud.games {
        row = row.child(game_cover(game, ui, cx));
    }
    section(beside(hud), "Switch game", note, div().min_w_0().child(row))
}

/// One game of Switch game's row: its cover alone, ringed when it is the one playing (which is
/// not pickable); its name only in its accessible label.
fn game_cover(
    game: &crate::model::hud::GameRow,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    let id = game.id();
    let cover = div()
        .relative()
        .flex_none()
        .w(len(m::GAME_TILE_W))
        .h(len(m::GAME_TILE_H))
        .rounded(len(tokens::R_CONTROL))
        .overflow_hidden()
        .child(super::library_view::cover(
            &id,
            game.app_id,
            &game.name,
            ui.art.get(&game.app_id),
            m::GAME_TILE_W,
            m::GAME_TILE_H,
            tokens::T_BASE,
            tokens::R_CONTROL,
        ));
    let body = div()
        .flex_none()
        .p(len(m::GAME_RING_GAP))
        .rounded(len(tokens::R_CONTROL + m::GAME_RING_GAP))
        .border(px(m::GAME_RING))
        .border_color(if game.current {
            color(tokens::TEXT)
        } else {
            theme::clear(tokens::TEXT)
        })
        .when(!game.current, |body| {
            body.hover_pointer(|style| style.border_color(color(tokens::LINE_3)))
        })
        .child(cover);
    let label = if game.current {
        format!("{} · Playing", game.name)
    } else {
        format!("Switch to {}", game.name)
    };
    let radius = tokens::R_CONTROL + m::GAME_RING_GAP;
    anchored(
        &id,
        ui,
        ringed(
            &id,
            radius,
            ui,
            control(&id, &label, body, game.current, !game.current, ui, cx),
        ),
    )
}

/// One game of Switch game on the TV (`GamesPane`'s `.qs`): its cover through the library's artwork cache
/// (the placeholder with its initials while there is none), its name beside it, and Playing on
/// the one on screen, which is not pickable.
fn game_tile(
    game: &crate::model::hud::GameRow,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    let id = game.id();
    let cover = div()
        .relative()
        .flex_none()
        .w(len(m::GAME_TILE_W))
        .h(len(m::GAME_TILE_H))
        .rounded(len(tokens::R_CONTROL))
        .overflow_hidden()
        .child(super::library_view::cover(
            &id,
            game.app_id,
            &game.name,
            ui.art.get(&game.app_id),
            m::GAME_TILE_W,
            m::GAME_TILE_H,
            tokens::T_BASE,
            tokens::R_CONTROL,
        ));
    let mut words = div()
        .w(len(m::GAME_NAME_W))
        .flex()
        .flex_col()
        .gap(len(tokens::S1))
        .child(
            div()
                .text_size(text_len(tokens::T_SM))
                .font_weight(FontWeight::MEDIUM)
                .text_color(color(if game.current {
                    tokens::TEXT
                } else {
                    tokens::TEXT_2
                }))
                .line_clamp(2)
                .child(game.name.clone()),
        );
    if game.current {
        words = words.child(theme::kicker("Playing"));
    }
    let body = div()
        .flex()
        .items_center()
        .gap(len(tokens::S2))
        .p(len(tokens::S1))
        .rounded(len(tokens::R_CONTROL))
        .when(game.current, |body| body.bg(color(tokens::SURF_CONTROL)))
        .when(!game.current, |body| {
            body.hover_pointer(|style| style.bg(color(tokens::SURF_CONTROL)))
        })
        .child(cover)
        .child(words);
    let label = if game.current {
        format!("{} · Playing", game.name)
    } else {
        format!("Switch to {}", game.name)
    };
    anchored(
        &id,
        ui,
        ringed(
            &id,
            tokens::R_CONTROL,
            ui,
            control(&id, &label, body, game.current, !game.current, ui, cx),
        ),
    )
}

/// Controller & input (`InputPane`): capture, the A/B swap, the microphone, the sound outputs;
/// the controllers and what a pad does here in the lead. While another app has the sound, that and
/// its button come before them all (#537).
fn input(hud: &HudView, ui: &Ui, cx: &mut App) -> gpui::Div {
    // With none connected the help is an instruction, not a fact followed by buttons the
    // player does not have (council round 3).
    let pads = match hud.pads {
        0 => "Connect a controller:".to_owned(),
        1 => "1 controller connected.".to_owned(),
        n => format!("{n} controllers connected."),
    };
    // Capture only where there is a pointer and keyboard to capture, and the A/B swap only
    // where Photon reads A and B in its menus (`HudControls`: neither on a TV).
    let capture = hud.controls.capture.then(|| {
        switch_row(
            elements::HUD_INPUT_CAPTURE,
            "Capture mouse and keyboard",
            if crate::platform::keys::chords_shown() {
                crate::chord_text!("{} captures and releases", Release)
            } else {
                "Mouse and keyboard to the game"
            },
            hud.captured,
            true,
            ui,
            cx,
        )
    });
    let swap = hud.controls.swap_ab.then(|| {
        switch_row(
            elements::HUD_INPUT_SWAP_AB,
            "Swap A and B in menus",
            "B presses, A goes back",
            hud.swap_ab,
            true,
            ui,
            cx,
        )
    });
    // Another app has the sound: a card of its own.
    let sound = hud.sound_elsewhere.then(|| {
        let here = item(
            elements::HUD_SOUND_HERE,
            crate::model::audio::SOUND_HERE,
            false,
            true,
            ui,
            cx,
        )
        .self_start();
        let row = info_row(
            "Sound",
            crate::model::audio::SOUND_ELSEWHERE,
            Some(here),
            ui,
            cx,
        );
        card().min_w_0().child(row.w_full().min_w_0())
    });
    let both = capture.is_some() && swap.is_some();
    let rows = (capture.is_some() || swap.is_some()).then(|| {
        card()
            .children(capture)
            .when(both, |card| card.child(rule()))
            .children(swap)
    });
    // The microphone's reason (and System Settings when macOS has it denied) and the sound
    // outputs (U12): a second card, beside the first on a top or bottom dock.
    let mut audio: Option<gpui::Div> = None;
    // Only where the device offers a microphone at all (`HudControls`): elsewhere its reason
    // (launch again with one) would be advice that cannot work.
    if let Some(reason) = hud.mic.unavailable.filter(|_| hud.controls.mic) {
        let settings = hud.mic.state.offers_settings().then(|| {
            item(
                elements::HUD_MIC_SETTINGS,
                crate::model::audio::OPEN_SETTINGS,
                false,
                true,
                ui,
                cx,
            )
            .self_start()
        });
        let mic = info_row("Microphone", reason, settings, ui, cx)
            .w_full()
            .min_w_0();
        audio = Some(card().child(mic));
    }
    // A choice of one is no choice: the picker shows with two outputs or more.
    if hud.outputs.len() > 1 {
        let mut choices = wrap_row().flex_1().min_w_0();
        for choice in &hud.outputs {
            choices = choices.child(choice_item(
                &choice.id,
                &choice.label,
                choice.selected,
                choice.enabled,
                ui,
                cx,
            ));
        }
        let outputs = div()
            .w_full()
            .min_w_0()
            .px(len(tokens::S3))
            .py(len(tokens::S2))
            .flex()
            .items_center()
            .gap(len(tokens::S3))
            .child(
                div()
                    .flex_none()
                    .text_size(text_len(tokens::T_SM))
                    .text_color(color(tokens::TEXT))
                    .child("Sound output"),
            )
            .child(choices);
        audio = Some(match audio {
            Some(card) => card.child(rule()).child(outputs),
            None => card().child(outputs),
        });
    }
    let help = note(format!(
        "{pads} A presses, B steps back, LB and RB change section, hold Start to close."
    ));
    // Stacked, the sound comes before the help too: an upright phone shows little more than that
    // much of the section without a scroll.
    let (first, lead) = match sound {
        Some(sound) if !beside(hud) => (
            None,
            div()
                .flex()
                .flex_col()
                .gap(len(tokens::S3))
                .child(sound)
                .child(help),
        ),
        sound => (sound, help),
    };
    // The sound outputs want a line of their own, and a sentence with a button too: beside the
    // switches their column takes the larger share.
    let larger = |mut column: gpui::Div| {
        if beside(hud) {
            column.style().flex_grow = Some(tokens::HUD_INPUT_AUDIO_SHARE);
        }
        column
    };
    let body = div()
        .flex()
        .gap(len(tokens::S3))
        .when(!beside(hud), |columns| columns.flex_col())
        .min_w_0()
        .children(first.map(|sound| larger(column()).child(sound)))
        .when_some(rows, |columns, rows| {
            columns.child(column().child(rows.min_w_0()))
        })
        .when_some(audio, |columns, audio| {
            columns.child(larger(column()).child(audio.min_w_0()))
        });
    section(beside(hud), "Controller & input", lead, body)
}

/// Whether a section lays its heading beside its body (a top or bottom dock wide enough for it),
/// rather than above it (a side dock, or a phone's narrow width, where the heading column would
/// leave the body too little room: switches without their names, outputs cut off).
fn beside(hud: &HudView) -> bool {
    hud.dock().horizontal() && !hud.compact()
}

/// One of the input shelf's two columns: an equal share of the width that never grows past it.
fn column() -> gpui::Div {
    div().flex().flex_col().flex_1().min_w_0()
}

/// A glass panel inside the shelf (`.card` in the reference): an inset group of rows.
fn card() -> gpui::Div {
    super::kit::surface(super::kit::SurfaceLevel::GlassInset)
}

fn rule() -> gpui::Div {
    div()
        .h(px(tokens::HAIRLINE))
        .bg(color(tokens::GLASS_BORDER))
}

/// A row with a name, a line under it, and nothing to press (optionally with a control below).
fn info_row(
    name: &'static str,
    line: &'static str,
    below: Option<impl IntoElement>,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Div {
    let mut row = super::kit::row(name)
        .subtitle(line)
        .density(super::kit::RowDensity::Compact);
    if let Some(below) = below {
        row = row.below(below);
    }
    row.build(ui, cx)
}

/// A switch row (`.toggle` in the reference): its name and what it does, and the switch at the
/// trailing edge, on in the beam-free control fill. The whole row presses.
#[allow(clippy::too_many_arguments)]
fn switch_row(
    id: &'static str,
    name: &'static str,
    line: &'static str,
    on: bool,
    enabled: bool,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    anchored(
        id,
        ui,
        super::kit::switch(
            &super::kit::Switch {
                id,
                label: name,
                subtitle: Some(line),
                a11y_label: name,
                on,
                enabled,
                layout: super::kit::SwitchLayout::TrailingRow,
            },
            ui,
            cx,
        ),
    )
}

/// Stats (`StatsPane`): Simple (four cards and the plain verdict) or Detailed (every reading, in
/// columns, and the server's verdict beside them). The lead holds the Simple/Detailed choice.
/// `width`: [`laid_width`].
fn stats(hud: &HudView, width: Option<gpui::Pixels>, ui: &Ui, cx: &mut App) -> gpui::Div {
    let dock = hud.dock();
    let segments = super::kit::segmented(
        &[
            super::kit::Segment {
                id: elements::HUD_STATS_SIMPLE,
                label: "Simple",
                selected: !hud.stats_detailed,
                enabled: true,
            },
            super::kit::Segment {
                id: elements::HUD_STATS_DETAILED,
                label: "Detailed",
                selected: hud.stats_detailed,
                enabled: true,
            },
        ],
        None,
        super::kit::SegmentedStyle::CompactHud,
        ui,
        cx,
    );
    let mut lead = div().flex().flex_col().gap(len(tokens::S2)).child(segments);
    let verdict = match &hud.verdict {
        Some(verdict) => {
            let word = if verdict.likely {
                tokens::WARNING_TEXT
            } else {
                tokens::TEXT
            };
            if hud.stats_detailed {
                // Details: the server's own lines, under its word.
                lead = lead.child(
                    item(
                        elements::HUD_STATS_DETAILS,
                        if hud.stats_details_open {
                            "Hide details"
                        } else {
                            "Details"
                        },
                        hud.stats_details_open,
                        true,
                        ui,
                        cx,
                    )
                    .self_start(),
                );
                let said = div()
                    .text_size(text_len(tokens::T_SM))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(word))
                    .child(verdict.word.clone());
                // The server's own word, its explanation and the measurements it rests on.
                div()
                    .flex()
                    .flex_col()
                    .gap(len(tokens::S1))
                    .child(said)
                    .child(note(verdict.reason.clone()))
                    .child(verdict_rows(&verdict.rows))
                    // What the server sent, as it sent it.
                    .children(hud.stats_details_open.then(|| verdict_rows(&verdict.raw)))
            } else {
                // Simple: the plain verdict and what was measured, the figures in mono.
                // One line, never wrapped ("Smooth · 3 drops · 11 ms", council round 2): the
                // heading column takes its width.
                div()
                    .whitespace_nowrap()
                    .text_size(text_len(tokens::T_SM))
                    .child(theme::mixed(
                        verdict.simple.clone(),
                        tokens::FACE_FIGURE,
                        word,
                        FontWeight::SEMIBOLD,
                    ))
            }
        }
        None => div().child(note("The server's verdict appears here once it has one.")),
    };
    let body = if hud.stats_detailed {
        // Every reading, a few to a column, then the server's verdict: dense, nothing below the
        // fold on a top or bottom dock. A side shelf is narrow: they stack.
        let per_column = if dock.horizontal() {
            tokens::HUD_READINGS_PER_COLUMN as usize
        } else {
            usize::MAX
        };
        // A top or bottom dock keeps its wide gaps (the verdict wraps in what is left, so it
        // no longer clips at 1120 pt); a side shelf's stack is tighter.
        let mut readings = div().flex().gap(len(tokens::S5));
        if !dock.horizontal() {
            readings = readings.flex_col().gap(len(tokens::S1));
        }
        for chunk in hud.rows.chunks(per_column.max(1)) {
            readings = readings.child(rows(chunk).flex_none());
        }
        // How the session reaches its host, under the readings and over their whole width: beside
        // the verdict's explanation it made the shelf taller, and its end was cut (#356). On a HUD
        // too narrow for the readings, which run past its edge, the text wraps in what shows.
        let mut around = tokens::S4 + tokens::S4;
        if beside(hud) {
            around += m::SHELF_COL_W + tokens::S4;
        }
        let shows = width
            .filter(|_| dock.horizontal())
            .map(|width| (width - len(around)).max(px(0.0)));
        let connection = (!hud.connection.is_empty()).then(|| {
            let mut lines = div()
                .flex()
                .flex_wrap()
                .gap_x(len(tokens::S5))
                .when_some(shows, |lines, width| lines.max_w(width));
            for text in &hud.connection {
                let line = note(text.clone()).min_w_0();
                #[cfg(any(feature = "automation", feature = "snapshots"))]
                let line = line
                    .relative()
                    .child(theme::place_marker(&elements::hud_connection(text)));
                lines = lines.child(line);
            }
            lines
        });
        let readings = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(len(tokens::S1))
            .child(readings.flex_none())
            .children(connection);
        div()
            .flex()
            .gap(len(if dock.horizontal() {
                tokens::S5
            } else {
                tokens::S4
            }))
            .when(!dock.horizontal(), |columns| columns.flex_col())
            .child(readings)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(len(tokens::S1))
                    .child(theme::type_role(
                        theme::TypeRole::GlassKicker,
                        "Server verdict",
                    ))
                    .child(verdict),
            )
    } else {
        // The four cards: a row on a top or bottom dock, one column on a side one (a 2x2 grid
        // there pushed "Mbps" past the Bitrate card and wrapped "Jitter buffer", council round
        // 3); the plain verdict under them.
        let per_row = if dock.horizontal() {
            hud.cards.len().max(1)
        } else {
            1
        };
        let mut cards = div().flex().flex_col().gap(len(tokens::S2));
        for chunk in hud.cards.chunks(per_row) {
            let mut row = div().flex().gap(len(tokens::S2));
            for card in chunk {
                row = row.child(stat_card(card));
            }
            cards = cards.child(row);
        }
        // The server's plain verdict sits in the heading column, so the cards and their
        // sparklines keep the shelf's whole depth.
        lead = lead.child(verdict);
        cards
    };
    section_with(
        beside(hud),
        "Performance stats",
        lead,
        body,
        !hud.stats_detailed,
    )
}

/// A card: its name, the figure now in its series' colour, and the last 44 seconds as a sparkline
/// (the web client's `.stat-card`: frame rate `success-text`, latency `info-text`, jitter buffer
/// `warning-text`, bitrate `text-2`).
fn stat_card(card: &StatCard) -> gpui::Div {
    let ink = match card.series {
        Series::FrameRate => tokens::SUCCESS_TEXT,
        Series::Latency => tokens::INFO_TEXT,
        Series::Bitrate => tokens::TEXT_2,
        Series::JitterBuffer => tokens::WARNING_TEXT,
    };
    let spark = theme::sparkline(
        crate::model::hud::spark_points(&card.samples),
        m::SPARK_H,
        m::SPARK_STROKE,
        ink,
        m::SPARK_AREA,
    );
    stat_card_body(card, ink).child(spark.mt(len(tokens::S1)))
}

fn stat_card_body(card: &StatCard, ink: u32) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .px(len(tokens::S3))
        .py(len(tokens::S2))
        .rounded(len(tokens::R_PANEL))
        .bg(color(tokens::SURF_INSET))
        .flex()
        .flex_col()
        .child(
            div()
                .text_size(text_len(tokens::T_XS))
                .text_color(color(tokens::TEXT_2))
                .child(card.label),
        )
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(len(tokens::S1))
                .child(
                    theme::figure(card.value.clone())
                        .text_size(text_len(m::CARD_VALUE))
                        .text_color(color(ink)),
                )
                .child(
                    div()
                        .text_size(text_len(m::UNIT))
                        .text_color(color(tokens::TEXT_2))
                        .child(card.unit),
                ),
        )
}

/// Readings as two columns: what (text) and its value (mono, a figure at 13 pt); a failed check
/// in the warning text.
fn rows(rows: &[StatRow]) -> gpui::Div {
    let mut list = div().flex().flex_col();
    for row in rows {
        list = list.child(
            div()
                .flex()
                .items_baseline()
                .gap(len(tokens::S2))
                .child(
                    div()
                        .w(len(m::READING_LABEL_W))
                        .flex_none()
                        .truncate()
                        .text_size(text_len(tokens::T_XS))
                        .text_color(color(tokens::TEXT_2))
                        .child(row.label.clone()),
                )
                .child(
                    theme::figure(row.value.clone())
                        .whitespace_nowrap()
                        .text_size(text_len(m::FIGURE))
                        .text_color(color(if row.warn {
                            tokens::WARNING_TEXT
                        } else {
                            tokens::TEXT
                        })),
                ),
        );
    }
    list
}

/// The verdict's measurements: label and value as `rows`, but the value takes what is left of
/// the column and wraps there instead of running past the shelf's edge (the server's raw lines,
/// "1.4 < 4 · n=17940", clipped at 1120 pt, council round 3).
fn verdict_rows(rows: &[StatRow]) -> gpui::Div {
    let mut list = div().flex().flex_col();
    for row in rows {
        list = list.child(
            div()
                .flex()
                .items_baseline()
                .gap(len(tokens::S2))
                .child(
                    div()
                        .w(len(m::READING_LABEL_W))
                        .flex_none()
                        .truncate()
                        .text_size(text_len(tokens::T_XS))
                        .text_color(color(tokens::TEXT_2))
                        .child(row.label.clone()),
                )
                .child(
                    theme::figure(row.value.clone())
                        .flex_1()
                        .min_w_0()
                        .text_size(text_len(m::FIGURE))
                        .text_color(color(if row.warn {
                            tokens::WARNING_TEXT
                        } else {
                            tokens::TEXT
                        })),
                ),
        );
    }
    list
}

/// Display (`DisplayPane`): the web client's three controls, each a labelled column with its
/// choices and the note that says what it changes (Stream resolution, with the ladder's "Auto ·"
/// chip while the host owns the size; Render resolution; Interface size); then this menu's own
/// layout (Menu, Dock, Auto-hide), synced to the account, on one line.
fn display(hud: &HudView, ui: &Ui, cx: &mut App) -> gpui::Div {
    let row_of = |choices: &[Choice], ui: &Ui, cx: &mut App| {
        let mut row = wrap_row().gap(len(tokens::S1));
        for choice in choices {
            row = row.child(choice_item(
                &choice.id,
                &choice.label,
                choice.selected,
                choice.enabled,
                ui,
                cx,
            ));
        }
        row
    };
    let notes = &hud.display_notes;
    let column = |title: &'static str, chip: Option<&str>, choices: gpui::Div, says: &str| {
        let mut head = div()
            .flex()
            .items_center()
            .gap(len(tokens::S2))
            .child(theme::type_role(theme::TypeRole::GlassKicker, title));
        if let Some(chip) = chip {
            head = head.child(
                theme::figure(chip.to_owned())
                    .whitespace_nowrap()
                    .px(len(tokens::S1))
                    .rounded(len(tokens::R_CONTROL))
                    .bg(color(tokens::SURF_CONTROL))
                    .text_size(text_len(tokens::T_XS))
                    .text_color(color(tokens::TEXT_2)),
            );
        }
        div()
            .flex_1()
            .min_w(len(m::SHELF_COL_W))
            .flex()
            .flex_col()
            .gap(len(tokens::S1))
            .child(head)
            .child(choices)
            .child(
                div()
                    .text_size(text_len(tokens::T_XS))
                    .text_color(color(tokens::TEXT_3))
                    .child(says.to_owned()),
            )
    };
    let mut controls = div()
        .flex()
        .flex_wrap()
        .gap_x(len(tokens::S4))
        .gap_y(len(tokens::S2));
    if hud.display_note.is_none() {
        controls = controls
            .child(column(
                "Stream resolution",
                notes.stream_auto.as_deref(),
                row_of(&hud.stream_choices, ui, cx),
                &notes.stream,
            ))
            .child(column(
                "Render resolution",
                None,
                row_of(&hud.render_choices, ui, cx),
                &notes.render,
            ))
            .child(column(
                "Interface size",
                None,
                row_of(&hud.scale_choices, ui, cx),
                &notes.scale,
            ));
    }
    let set = |title: &'static str, choices: gpui::Div| {
        div()
            .flex()
            .items_center()
            .gap(len(tokens::S1))
            .child(theme::type_role(theme::TypeRole::GlassKicker, title))
            .child(choices)
    };
    let prefs = &hud.prefs;
    let named = |preset: Preset| (elements::hud_preset(preset), preset.label());
    let mut presets = wrap_row().gap(len(tokens::S1));
    for (id, label) in Preset::NAMED.map(named) {
        let selected = id == elements::hud_preset(prefs.preset);
        presets = presets.child(choice_item(&id, label, selected, true, ui, cx));
    }
    let mut docks = wrap_row().gap(len(tokens::S1));
    for dock in Dock::ALL {
        let id = elements::hud_dock(dock);
        docks = docks.child(choice_item(
            &id,
            dock.label(),
            dock == prefs.dock,
            true,
            ui,
            cx,
        ));
    }
    let mut hides = wrap_row().gap(len(tokens::S1));
    for mode in AutoHide::ALL {
        let id = elements::hud_auto_hide(mode);
        hides = hides.child(choice_item(
            &id,
            mode.label(),
            mode == prefs.auto_hide,
            true,
            ui,
            cx,
        ));
    }
    let layout = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(len(tokens::S3))
        .gap_y(len(tokens::S1))
        .child(set("Menu", presets))
        .child(set("Dock", docks))
        .child(set("Auto-hide", hides));
    let saving = if hud.prefs_saving {
        "Saving to your account…"
    } else {
        "Menu layout synced to your account."
    };
    let mut lead = div()
        .flex()
        .flex_col()
        .gap(len(tokens::S1))
        .child(note("Applies at once; the stream keeps playing."));
    if let Some(text) = &hud.display_note {
        lead = lead.child(note(text.clone()));
    }
    if hud.display_busy {
        lead = lead.child(note("Applying…"));
    }
    lead = lead.child(note(saving));
    let body = div()
        .flex()
        .flex_col()
        .gap(len(tokens::S2))
        .child(controls)
        .child(rule_line())
        .child(layout);
    section(beside(hud), "Display", lead, body)
}

/// A hairline across the section, between the session's controls and the menu's own layout.
fn rule_line() -> gpui::Div {
    div()
        .w_full()
        .h(px(tokens::HAIRLINE))
        .bg(color(tokens::GLASS_BORDER))
}

#[cfg(test)]
mod tests {
    use super::{accessible_name, dismiss_hint};

    /// #187: "Click to dismiss" only where a click can reach the banner.
    #[test]
    fn a_banner_offers_a_dismissal_only_where_it_can_be_pressed() {
        use crate::model::hud::{Alert, AlertKind, Tone};
        let mut alert = Alert {
            kind: AlertKind::Decode,
            tone: Tone::Warning,
            title: String::new(),
            message: String::new(),
            figure: None,
            dismissable: true,
        };
        assert_eq!(dismiss_hint(&alert, false, true), Some("Click to dismiss"));
        assert_eq!(dismiss_hint(&alert, true, true), None, "the game's pointer");
        assert_eq!(dismiss_hint(&alert, true, false), Some("Tap to dismiss"));
        alert.dismissable = false;
        assert_eq!(dismiss_hint(&alert, false, true), None);
    }

    #[test]
    fn an_accessible_name_carries_the_shortcut() {
        assert_eq!(
            accessible_name("Open the menu", "Menu (⌃⌥⇧Q)"),
            "Open the menu (⌃⌥⇧Q)"
        );
        assert_eq!(
            accessible_name("Performance stats", "Performance stats (⇧S)"),
            "Performance stats (⇧S)"
        );
        assert_eq!(accessible_name("Display", "Display"), "Display");
        assert_eq!(accessible_name("End session", "End session"), "End session");
    }
}
