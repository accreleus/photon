//! The Account page as elements (U10): the section list on the left, the selected section's
//! level-1 card on the right (design language §3.1, elevation 1: `surf-panel`, a `line` border,
//! `shadow-sm`, `r-panel`), and a dialog over the page. A child module of `screens`, a pure
//! function of the [`Account`] props; every rule is the model's (`model::account`).

use crate::theme::Elevation as _;
use std::rc::Rc;

use gpui::{div, prelude::*, AnyElement, App, FontWeight, SharedString};
use gpui_ui_kit::{Button, Input};

use super::game_view::panel_control;
use super::kit::{self, At, DeviceRow, Plain, ServerRow};
use super::library_view::{control, ringed};
use super::Ui;
use crate::model::account::{
    Account, AccountLayout, Block, Btn, Card, Dialog, Field, Item, Opt, StorageRow, Switch, Tone,
};
use crate::theme::PointerHover as _;
use crate::theme::{self, color, len, metrics, text_len, tokens};
use quasar_client_core::ui::{LabelContext, TargetKind};

/// The page as its layout says (`model::account::AccountLayout`): the section list and the card
/// side by side (the card scrolls), or on a compact width one at a time, the list and then the
/// card a row opens. Half folded, the frame places the two halves itself ([`folded_halves`]).
pub fn account_page(account: &Account, ui: &Ui, cx: &mut App) -> AnyElement {
    match account.layout {
        AccountLayout::List => section_scroll(account, true, ui, cx)
            .flex_1()
            .min_h_0()
            .into_any_element(),
        AccountLayout::Card => div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(len(tokens::S3))
            .child(back_row(ui, cx))
            .child(card_scroll(account, ui, cx))
            .into_any_element(),
        // Folded layouts are placed by the frame; drawn here, they fall back to side by side.
        AccountLayout::Split | AccountLayout::Beside { .. } | AccountLayout::Across { .. } => div()
            .flex_1()
            .min_h_0()
            .flex()
            .gap(len(tokens::S6))
            .child(split_sections(account, ui, cx))
            .child(card_scroll(account, ui, cx))
            .into_any_element(),
    }
}

/// The two halves of a half-folded window (`AccountLayout::Beside`, `Across`): the section list
/// and the card, each a region the frame places on its side of the fold band, nothing in the
/// band. `None` when the layout is not folded.
pub fn folded_halves(
    account: &Account,
    ui: &Ui,
    cx: &mut App,
) -> Option<(gpui::Stateful<gpui::Div>, gpui::Stateful<gpui::Div>)> {
    account.layout.folded().then(|| {
        (
            section_scroll(account, false, ui, cx),
            card_scroll(account, ui, cx),
        )
    })
}

/// The section rows, one column.
fn section_list(account: &Account, drill: bool, ui: &Ui, cx: &mut App) -> gpui::Div {
    let mut nav = div().flex().flex_col().gap(len(tokens::S1));
    for row in &account.sections {
        nav = nav.child(section_row(
            &row.id,
            &row.label,
            row.selected && !drill,
            drill,
            ui,
            cx,
        ));
    }
    nav
}

/// The section list beside the card (`AccountLayout::Split`). On the TV layout the rows (eleven,
/// at the TV's size) outgrow the screen: the list scrolls ([`section_scroll`]), with room beside
/// it for the ring (`theme::with_ring_room_across`) as padding inside the list's own width.
fn split_sections(account: &Account, ui: &Ui, cx: &mut App) -> AnyElement {
    if theme::layout().tv {
        theme::with_ring_room_across(
            section_scroll(account, false, ui, cx)
                .flex_none()
                .w(len(metrics::ACCOUNT_NAV_W + 2.0 * theme::ring_room())),
        )
        .into_any_element()
    } else {
        section_list(account, false, ui, cx)
            .flex_none()
            .w(len(metrics::ACCOUNT_NAV_W))
            .into_any_element()
    }
}

/// The section rows in their own scroll (a compact list, a fold's half, the TV's list), the
/// focused row kept in view (`Focus::account_nav_scroll`). The rows are the scroll's own
/// children, so a row's index is its item for `scroll_to_item`.
fn section_scroll(
    account: &Account,
    drill: bool,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    let scroll = &ui.focus.account_nav_scroll;
    if let Some(index) = account
        .sections
        .iter()
        .position(|row| ui.ring.shows_on(&row.id))
    {
        scroll.scroll_to_item(index);
    }
    section_list(account, drill, ui, cx)
        .id("account.sections.scroll")
        .track_scroll(scroll)
        .min_h_0()
        .overflow_y_scroll()
}

/// The card in its own scroll.
fn card_scroll(account: &Account, ui: &Ui, cx: &mut App) -> gpui::Stateful<gpui::Div> {
    div()
        .id("account.card.scroll")
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_y_scroll()
        .child(card(&account.card, ui, cx))
}

/// The card's way back to the section list on a compact width: "‹ Account", a touch target tall.
fn back_row(ui: &Ui, cx: &mut App) -> gpui::Div {
    let id = crate::model::account::ACCOUNT_BACK;
    let body = div()
        .px(len(tokens::S2))
        .when_some(theme::touch_target(ui.form), |row, target| {
            row.min_h(len(target))
        })
        .rounded(len(tokens::R_CONTROL))
        .flex()
        .items_center()
        .gap(len(tokens::S2))
        .text_size(text_len(tokens::T_BASE))
        .text_color(color(tokens::TEXT_2))
        .hover_pointer(|style| style.text_color(color(tokens::TEXT)))
        .child(div().text_size(text_len(tokens::T_LG)).child("\u{2039}"))
        .child("Account");
    div().flex().child(ringed(
        id,
        tokens::R_CONTROL,
        ui,
        control(id, "Back to Account", body, false, true, ui, cx),
    ))
}

/// One section row: the section shown on the control fill in the strong text, semibold. No check
/// (council round 3: "Region ✓" beside a save that failed read as "Region saved"): a check marks a
/// chosen value, and this is where you are, not a choice.
fn section_row(
    id: &str,
    label: &str,
    selected: bool,
    drill: bool,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Div {
    let body = div()
        .w_full()
        .px(len(tokens::S3))
        .py(len(tokens::S2))
        .when_some(theme::touch_target(ui.form), |row, target| {
            row.min_h(len(target))
        })
        .rounded(len(tokens::R_CONTROL))
        .text_size(text_len(tokens::T_BASE))
        .font_weight(if selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(color(if selected {
            tokens::TEXT
        } else {
            tokens::TEXT_2
        }))
        .when(selected, |row| row.bg(color(tokens::SURF_CONTROL)))
        .when(!selected, |row| {
            row.hover_pointer(|style| style.text_color(color(tokens::TEXT)))
        })
        .flex()
        .items_center()
        .child(div().flex_1().min_w_0().child(label.to_owned()))
        // A drill-in row says it opens something.
        .when(drill, |row| {
            row.child(
                div()
                    .text_size(text_len(tokens::T_LG))
                    .text_color(color(tokens::TEXT_3))
                    .child("\u{203a}"),
            )
        });
    ringed(
        id,
        tokens::R_CONTROL,
        ui,
        control(id, label, body, selected, true, ui, cx).w_full(),
    )
    .w_full()
}

/// The section's card: its head, then each block.
fn card(card: &Card, ui: &Ui, cx: &mut App) -> gpui::Div {
    let mut body = div()
        .max_w(len(metrics::ACCOUNT_CARD_MAX_W))
        .bg(color(tokens::SURF_PANEL))
        .border_1()
        .border_color(color(tokens::LINE))
        .rounded(len(tokens::R_PANEL))
        .elevation_sm()
        .p(len(tokens::CARD_PAD))
        .flex()
        .flex_col()
        .gap(len(tokens::S4))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(len(tokens::S1))
                .child(
                    theme::heading(card.title.clone())
                        .text_size(text_len(tokens::T_H3))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color(tokens::TEXT)),
                )
                .child(
                    div()
                        .text_size(text_len(tokens::T_SM))
                        .text_color(color(tokens::TEXT_2))
                        .child(card.sub.clone()),
                ),
        );
    // Status lines take ids by their order among the card's status lines, not among its blocks:
    // the same line keeps its node from frame to frame, so it is announced once, when it changes.
    let mut live = 0;
    for block in &card.blocks {
        body = body.child(match block {
            Block::Note {
                text,
                tone,
                live: true,
            } => {
                live += 1;
                status_note(&card.title, live, text, *tone, ui, cx)
            }
            _ => block_view(block, ui, cx),
        });
    }
    body
}

/// A section's status line (§6, VoiceOver: status changes polite, terminal errors assertive
/// once): a refusal is an alert (assertive), Saving… and a save's answer a status (polite), each
/// one node under `account.status.<card>.<n>`, named by its words.
fn status_note(
    card: &str,
    index: usize,
    text: &str,
    tone: Tone,
    ui: &Ui,
    cx: &mut App,
) -> AnyElement {
    use gpui_ui_kit::accessibility::apply_native_accessibility;
    use gpui_ui_kit::{AccessibilityExt as _, AccessibilityNode, AriaLive, AriaProps, AriaRole};
    let card = card.to_lowercase().replace(' ', "-");
    let id = SharedString::from(format!("account.status.{card}.{index}"));
    let props = if tone == Tone::Error {
        AriaProps::with_role(AriaRole::Alert).live(AriaLive::Assertive)
    } else {
        AriaProps::with_role(AriaRole::Status).live(AriaLive::Polite)
    };
    cx.register_accessible(AccessibilityNode {
        element_id: id.clone().into(),
        label: text.to_owned().into(),
        props: props.clone(),
    });
    let note = div()
        .id(id)
        .text_size(text_len(tokens::T_SM))
        .text_color(color(tone_color(tone)))
        .child(mixed(text, tone_color(tone), ui));
    apply_native_accessibility(note, text.to_owned(), &props).into_any_element()
}

fn label_text(text: &str) -> gpui::Div {
    div()
        .text_size(text_len(tokens::T_SM))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color(tokens::TEXT_2))
        .child(text.to_owned())
}

fn hint_text(text: &str) -> gpui::Div {
    div()
        .text_size(text_len(tokens::T_SM))
        .text_color(color(tokens::TEXT_3))
        .child(text.to_owned())
}

fn tone_color(tone: Tone) -> u32 {
    match tone {
        Tone::Muted => tokens::TEXT_2,
        Tone::Warn => tokens::WARNING_TEXT,
        Tone::Error => tokens::DANGER_TEXT,
        Tone::Ok => tokens::SUCCESS_TEXT,
    }
}

/// Words with their figures in the figure face (`theme::mixed`).
fn mixed(text: &str, ink: u32, ui: &Ui) -> impl IntoElement {
    theme::mixed(
        text.to_owned(),
        ui.form.monospace_family(),
        ink,
        FontWeight::NORMAL,
    )
}

fn block_view(block: &Block, ui: &Ui, cx: &mut App) -> AnyElement {
    match block {
        Block::Identity {
            initials,
            name,
            hint,
            line,
        } => div()
            .flex()
            .items_center()
            .gap(len(tokens::S5))
            .child(
                div()
                    .flex_none()
                    .size(len(metrics::ACCOUNT_AVATAR))
                    .rounded_full()
                    .bg(color(tokens::SURF_CONTROL))
                    .border_1()
                    .border_color(color(tokens::LINE_2))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(text_len(tokens::T_LG))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(tokens::TEXT))
                    .child(initials.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(len(tokens::S1))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(len(tokens::S3))
                            .child(
                                theme::heading(name.clone())
                                    .text_size(text_len(tokens::T_H2))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(color(tokens::TEXT)),
                            )
                            .child(hint_text(hint)),
                    )
                    .child(
                        div()
                            .text_size(text_len(tokens::T_SM))
                            .text_color(color(tokens::TEXT_2))
                            .child(mixed(line, tokens::TEXT_2, ui)),
                    ),
            )
            .into_any_element(),
        Block::Facts { facts } => {
            let mut row = div().flex().flex_wrap().gap(len(tokens::S6));
            for (label, value) in facts {
                row = row.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(len(tokens::S1))
                        .child(theme::kicker(label.clone()))
                        .child(
                            div()
                                .text_size(text_len(tokens::T_BASE))
                                .text_color(color(tokens::TEXT))
                                .child(mixed(value, tokens::TEXT, ui)),
                        ),
                );
            }
            row.into_any_element()
        }
        Block::Kicker { text } => div()
            .pt(len(tokens::S2))
            .child(theme::kicker(text.clone()))
            .into_any_element(),
        Block::Note { text, tone, .. } => {
            let note = div()
                .text_size(text_len(tokens::T_SM))
                .text_color(color(tone_color(*tone)))
                .child(mixed(text, tone_color(*tone), ui));
            note.into_any_element()
        }
        Block::Field { field, hint } => div()
            .flex()
            .flex_col()
            .gap(len(tokens::S1))
            .child(field_view(field, None, ui, cx))
            .children(hint.as_deref().map(hint_text))
            .into_any_element(),
        Block::Switch { switch, hint } => div()
            .flex()
            .flex_col()
            .gap(len(tokens::S1))
            .child(switch_view(switch, ui, cx))
            .children(hint.as_deref().map(hint_text))
            .into_any_element(),
        Block::Choice {
            label,
            options,
            hint,
        } => {
            let mut group = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(len(tokens::S1))
                .p(len(tokens::S1))
                .rounded(len(tokens::R_PANEL))
                .bg(color(tokens::SURF_INSET))
                .border_1()
                .border_color(color(tokens::GLASS_BORDER));
            for opt in options {
                group = group.child(segment(opt, ui, cx));
            }
            div()
                .flex()
                .flex_col()
                .gap(len(tokens::S2))
                .child(label_text(label))
                .child(div().flex().child(group))
                .children(hint.as_deref().map(hint_text))
                .into_any_element()
        }
        Block::Picker {
            id,
            label,
            value,
            enabled,
            hint,
        } => div()
            .flex()
            .flex_col()
            .gap(len(tokens::S2))
            .child(label_text(label))
            .child(
                div().flex().child(ringed(
                    id,
                    tokens::R_MD,
                    ui,
                    control(
                        id,
                        &format!("{label}: {value}"),
                        picker_body(
                            *enabled,
                            div()
                                .flex()
                                .items_center()
                                .gap(len(tokens::S3))
                                .child(value.clone())
                                .child(div().text_color(color(tokens::TEXT_3)).child("Change…")),
                        ),
                        false,
                        *enabled,
                        ui,
                        cx,
                    ),
                )),
            )
            .children(hint.as_deref().map(hint_text))
            .into_any_element(),
        Block::Stepper {
            label,
            value,
            down,
            up,
        } => div()
            .flex()
            .flex_col()
            .gap(len(tokens::S2))
            .child(label_text(label))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(len(tokens::S3))
                    .child(button(down, None, ui, cx))
                    .child(
                        div()
                            .min_w(len(tokens::S9))
                            .flex()
                            .justify_center()
                            .text_size(text_len(tokens::T_BASE))
                            .text_color(color(tokens::TEXT))
                            .child(mixed(value, tokens::TEXT, ui)),
                    )
                    .child(button(up, None, ui, cx)),
            )
            .into_any_element(),
        Block::Buttons { buttons } => {
            let mut row = div().flex().flex_wrap().gap(len(tokens::S3));
            for b in buttons {
                row = row.child(button(b, None, ui, cx));
            }
            row.into_any_element()
        }
        Block::Stats { stats } => {
            let mut row = div().flex().flex_wrap().gap(len(tokens::S8));
            for (label, value) in stats {
                row = row.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(len(tokens::S1))
                        .child(theme::kicker(label.clone()))
                        .child(
                            theme::figure(value.clone())
                                .text_size(text_len(tokens::T_H2))
                                .text_color(color(tokens::TEXT)),
                        ),
                );
            }
            row.into_any_element()
        }
        Block::Item { item } => item_view(item, ui, cx).into_any_element(),
        Block::Storage { rows } => {
            let mut table = div().flex().flex_col();
            for row in rows {
                table = table.child(storage_row(row, ui));
            }
            table.into_any_element()
        }
        Block::Empty { title, text } => div()
            .py(len(tokens::S4))
            .flex()
            .flex_col()
            .gap(len(tokens::S1))
            .child(
                div()
                    .text_size(text_len(tokens::T_LG))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color(tokens::TEXT))
                    .child(title.clone()),
            )
            .child(
                div()
                    .text_size(text_len(tokens::T_SM))
                    .text_color(color(tokens::TEXT_2))
                    .child(text.clone()),
            )
            .into_any_element(),
    }
}

/// A device or a session: the name and its tags, the mono line, the lines, then the switch and
/// the buttons.
fn item_view(item: &Item, ui: &Ui, cx: &mut App) -> gpui::Div {
    let mut head = div().flex().items_center().gap(len(tokens::S2)).child(
        div()
            .text_size(text_len(tokens::T_LG))
            .font_weight(FontWeight::MEDIUM)
            .text_color(color(tokens::TEXT))
            .child(item.title.clone()),
    );
    for tag in &item.tags {
        head = head.child(
            div()
                .px(len(tokens::S2))
                .rounded(len(tokens::R_PILL))
                .border_1()
                .border_color(color(tokens::LINE_2))
                .text_size(text_len(tokens::T_XS))
                .text_color(color(tokens::TEXT_2))
                .child(tag.clone()),
        );
    }
    let mut body = div()
        .pt(len(tokens::S3))
        .border_t_1()
        .border_color(color(tokens::LINE))
        .flex()
        .flex_col()
        .gap(len(tokens::S2))
        .child(head);
    if let Some(mono) = &item.mono {
        body = body.child(
            div()
                .text_size(text_len(tokens::T_SM))
                .text_color(color(tokens::TEXT_3))
                .child(mixed(mono, tokens::TEXT_3, ui)),
        );
    }
    for line in &item.lines {
        body = body.child(
            div()
                .text_size(text_len(tokens::T_SM))
                .text_color(color(tokens::TEXT_2))
                .child(mixed(line, tokens::TEXT_2, ui)),
        );
    }
    let mut actions = div().flex().flex_wrap().items_center().gap(len(tokens::S3));
    if let Some(switch) = &item.switch {
        actions = actions.child(switch_view(switch, ui, cx));
    }
    for b in &item.buttons {
        actions = actions.child(button(b, None, ui, cx));
    }
    body.child(actions)
}

fn storage_row(row: &StorageRow, ui: &Ui) -> gpui::Div {
    div()
        .py(len(tokens::S2))
        .border_t_1()
        .border_color(color(tokens::LINE))
        .flex()
        .items_center()
        .gap(len(tokens::S4))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(text_len(tokens::T_BASE))
                .text_color(color(tokens::TEXT))
                .child(row.app.clone()),
        )
        .child(
            div()
                .flex_none()
                .w(len(metrics::ACCOUNT_BAR_W))
                .h(len(tokens::S2))
                .rounded(len(tokens::R_PILL))
                .bg(color(tokens::SURF_CONTROL))
                .child(
                    div()
                        .h_full()
                        .w(len(metrics::ACCOUNT_BAR_W * row.share.clamp(0.0, 1.0)))
                        .rounded(len(tokens::R_PILL))
                        .bg(color(tokens::INFO)),
                ),
        )
        .child(
            div()
                .flex_none()
                .min_w(len(tokens::S10))
                .text_size(text_len(tokens::T_SM))
                .text_color(color(tokens::TEXT))
                .child(mixed(&row.size, tokens::TEXT, ui)),
        )
        .child(
            div()
                .flex_none()
                .w(len(metrics::ACCOUNT_BAR_W))
                .flex()
                .justify_end()
                .text_size(text_len(tokens::T_SM))
                .text_color(color(tokens::TEXT_3))
                .child(mixed(&row.last_used, tokens::TEXT_3, ui)),
        )
}

/// A labelled field: the kit's `Input` (masked for a password), reached by its element id.
fn field_view(field: &Field, cycle: Option<&Rc<Vec<String>>>, ui: &Ui, cx: &mut App) -> gpui::Div {
    let changed = Rc::clone(&ui.actions.account_field);
    let clear = Rc::clone(&ui.actions.account_field);
    let id = field.id.clone();
    let clear_id = field.id.clone();
    let tab_id = field.id.clone();
    let tab_cycle = cycle.cloned();
    let handle = Button::focus_handle_for(SharedString::from(field.id.clone()), cx).tab_stop(true);
    let value = match &field.secret {
        Some(secret) => secret.as_str().to_owned(),
        None => field.text.clone(),
    };
    let input = Input::new(SharedString::from(field.id.clone()))
        .focus_handle(handle)
        .value(value)
        .placeholder(field.placeholder.clone())
        .aria_label(field.label.clone())
        .password(field.secret.is_some())
        .disabled(!field.enabled)
        .select_all_on_ctrl(crate::screens::CTRL_SELECTS_ALL)
        .on_text_change(move |text, window, cx| changed(&id, text, window, cx));
    // Only a described setting's text field (it has `submit`) moves focus on Tab; the other
    // fields (password change, rename) keep develop's behaviour, where Tab does nothing.
    let tab_moves = field.submit.is_some();
    let mut wrap = div()
        .key_context(super::TEXT_CONTEXT)
        .on_action(move |_: &super::ClearSearch, window, cx| clear(&clear_id, "", window, cx))
        // `gpui_ui_kit::Input` lets Tab bubble so the host advances focus (as `kit::pressable`
        // does for every other control on the card / modal dialog).
        .on_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
            if !tab_moves || event.keystroke.key.as_str() != "tab" {
                return;
            }
            if let Some(cycle) = &tab_cycle {
                let at = cycle.iter().position(|other| other == &tab_id).unwrap_or(0);
                let count = cycle.len().max(1);
                let next = if event.keystroke.modifiers.shift {
                    (at + count - 1) % count
                } else {
                    (at + 1) % count
                };
                if let Some(next) = cycle.get(next) {
                    let handle = Button::focus_handle_for(SharedString::from(next.clone()), cx);
                    window.focus(&handle, cx);
                }
            } else if event.keystroke.modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            cx.stop_propagation();
        })
        .child(input);
    // Enter-only submit (`PhotonForm`'s `Submit` key-context pattern, `screens.rs`): never wire
    // the kit Input's `on_change`, which also fires on focus-out and outside mouse-down
    // (`third_party/gpui_ui_kit/src/input.rs` `commit_edit`).
    if let Some(submit_id) = field.submit.as_ref().filter(|_| field.enabled) {
        let activate = Rc::clone(&ui.actions.activate);
        let submit_id = submit_id.clone();
        wrap = div()
            .key_context(super::FORM_CONTEXT)
            .on_action(move |_: &super::Submit, window, cx| activate(&submit_id, window, cx))
            .child(wrap);
    }
    div()
        .flex()
        .flex_col()
        .gap(len(tokens::S1))
        .child(label_text(&field.label))
        .child(wrap)
}

/// A switch row: the label, then the track (the HUD's switch, `theme::hud`).
fn switch_view(switch: &Switch, ui: &Ui, cx: &mut App) -> gpui::Div {
    use crate::theme::hud as m;
    let knob_room = len(m::SWITCH_W - m::SWITCH_H);
    let track = div()
        .flex_none()
        .w(len(m::SWITCH_W))
        .h(len(m::SWITCH_H))
        .rounded(len(tokens::R_PILL))
        .p(len(m::SWITCH_PAD))
        .bg(color(if switch.on {
            tokens::PLAY_FILL
        } else {
            tokens::LINE_3
        }))
        .child(
            div()
                .when(switch.on, |knob| knob.ml(knob_room))
                .size(len(m::SWITCH_KNOB))
                .rounded(len(tokens::R_PILL))
                .bg(color(if switch.on {
                    tokens::PLAY_INK
                } else {
                    tokens::SURF_PANEL
                })),
        );
    let body = div()
        .flex()
        .items_center()
        .gap(len(tokens::S3))
        .py(len(tokens::S1))
        .px(len(tokens::S1))
        .rounded(len(tokens::R_CONTROL))
        .when(!switch.enabled, |row| {
            row.opacity(metrics::DISABLED_OPACITY)
        })
        .child(track)
        .child(
            div()
                .text_size(text_len(tokens::T_BASE))
                .text_color(color(tokens::TEXT))
                .child(switch.label.clone()),
        );
    let label = format!("{}: {}", switch.label, if switch.on { "on" } else { "off" });
    ringed(
        &switch.id,
        tokens::R_CONTROL,
        ui,
        control(&switch.id, &label, body, switch.on, switch.enabled, ui, cx),
    )
}

/// One segment of a choice: the one selected look (§3.2) when chosen.
fn segment(opt: &Opt, ui: &Ui, cx: &mut App) -> gpui::Div {
    let body = div()
        .px(len(tokens::S3))
        .py(len(metrics::SEGMENT_PY))
        .rounded(len(tokens::R_CONTROL))
        .text_size(text_len(tokens::T_SM))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .flex()
        .items_center()
        .gap(len(tokens::S1))
        .text_color(color(if opt.selected {
            tokens::TEXT
        } else {
            tokens::TEXT_2
        }))
        .when(opt.selected, |s| {
            s.bg(color(tokens::SURF_CONTROL)).child("✓")
        })
        .when(!opt.selected && opt.enabled, |s| {
            s.hover_pointer(|style| style.text_color(color(tokens::TEXT)))
        })
        .when(!opt.enabled, |s| s.opacity(metrics::DISABLED_OPACITY))
        .child(opt.label.clone());
    ringed(
        &opt.id,
        tokens::R_CONTROL,
        ui,
        control(&opt.id, &opt.label, body, opt.selected, opt.enabled, ui, cx),
    )
}

/// The look of a picker's button, around `content`: the quiet control.
fn picker_body(enabled: bool, content: impl IntoElement) -> gpui::Div {
    let body = div()
        .flex()
        .items_center()
        .justify_center()
        .min_h(len(tokens::CONTROL_H))
        .px(len(tokens::S4))
        .rounded(len(tokens::R_MD))
        .text_size(text_len(tokens::T_BASE))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(content)
        .bg(color(tokens::SURF_CONTROL))
        .border_1()
        .border_color(color(tokens::LINE_2))
        .text_color(color(tokens::TEXT))
        .when(enabled, |b| {
            b.hover_pointer(|s| s.border_color(color(tokens::LINE_3)))
        });
    if enabled {
        body
    } else {
        body.opacity(metrics::DISABLED_OPACITY)
    }
}

/// A button of the page or of its dialog (`cycle`: Tab walks the dialog's own controls): a
/// registry action drawn as the action it is, any other as a plain control of its weight. The
/// kit draws both; the model says which.
fn button(b: &Btn, cycle: Option<&Rc<Vec<String>>>, ui: &Ui, cx: &mut App) -> kit::ActionButton {
    let pending = b.words == LabelContext::Pending;
    let Some(action) = b.action else {
        let mut target = Plain::new(b.id.clone()).enabled(b.enabled);
        if let Some(cycle) = cycle {
            target = target.cycle(cycle);
        }
        return kit::button(target, b.label.clone(), b.kind.tone(), ui, cx);
    };
    match action.spec().target() {
        TargetKind::None => {
            let mut target = At::new(b.id.clone())
                .words(b.words)
                .enabled(b.enabled)
                .pending(pending);
            if let Some(cycle) = cycle {
                target = target.cycle(cycle);
            }
            kit::action_button(action, target, ui, cx)
        }
        TargetKind::Device => {
            let row = b
                .row
                .expect("device action button must carry a device row id");
            let mut target = DeviceRow::new(row, b.id.clone())
                .words(b.words)
                .pending(pending);
            if let Some(cycle) = cycle {
                target = target.cycle(cycle);
            }
            kit::action_button(action, target, ui, cx)
        }
        TargetKind::Server => {
            let row = b
                .row
                .expect("server action button must carry a server row id");
            let mut target = ServerRow::new(row, b.id.clone())
                .words(b.words)
                .pending(pending);
            if let Some(cycle) = cycle {
                target = target.cycle(cycle);
            }
            kit::action_button(action, target, ui, cx)
        }
    }
}

/// The dialog over the page, if one is open: a scrim, and a level-2 panel with its title, words,
/// field or list, and buttons. Modal: Tab stays inside it, Escape and B cancel it (the model's
/// `go_back`), a click outside cancels it.
pub fn dialog(account: &Account, ui: &Ui, cx: &mut App) -> Option<AnyElement> {
    let dialog: &Dialog = account.dialog.as_ref()?;
    let cycle: Rc<Vec<String>> = Rc::new(
        dialog
            .controls()
            .into_iter()
            .filter(|c| c.enabled)
            .map(|c| c.id)
            .collect(),
    );
    // As wide as `account-dialog-w`, narrower where the window is (a phone below 440 points):
    // the scrim keeps the page's side padding round it.
    let mut panel = div()
        .w_full()
        .max_w(len(metrics::ACCOUNT_DIALOG_W))
        .min_w_0()
        .bg(color(tokens::SURF_RAISED))
        .border_1()
        .border_color(color(tokens::LINE_2))
        .rounded(len(tokens::R_FEATURE))
        .elevation_md()
        .p(len(tokens::S6))
        .flex()
        .flex_col()
        .gap(len(tokens::S4))
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            theme::heading(dialog.title.clone())
                .text_size(text_len(tokens::T_H3))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(tokens::TEXT)),
        );
    for line in &dialog.body {
        panel = panel.child(
            div()
                .text_size(text_len(tokens::T_BASE))
                .text_color(color(tokens::TEXT_2))
                .child(line.clone()),
        );
    }
    if let Some(field) = &dialog.field {
        panel = panel.child(field_view(field, Some(&cycle), ui, cx));
    }
    if !dialog.list.is_empty() {
        let mut list = div()
            .id("account.pick.list")
            .max_h(len(metrics::ACCOUNT_LIST_MAX_H))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(len(tokens::S1));
        for opt in &dialog.list {
            let body = div()
                .w_full()
                .px(len(tokens::S3))
                .py(len(tokens::S2))
                .rounded(len(tokens::R_CONTROL))
                .text_size(text_len(tokens::T_BASE))
                .text_color(color(if opt.selected {
                    tokens::TEXT
                } else {
                    tokens::TEXT_2
                }))
                .when(opt.selected, |row| row.bg(color(tokens::SURF_CONTROL)))
                .flex()
                .justify_between()
                .child(opt.label.clone())
                .when(opt.selected, |row| row.child("✓"));
            list = list.child(
                ringed(
                    &opt.id,
                    tokens::R_CONTROL,
                    ui,
                    panel_control(
                        &opt.id,
                        &opt.label,
                        body,
                        opt.selected,
                        opt.enabled,
                        &cycle,
                        ui,
                        cx,
                    )
                    .w_full(),
                )
                .w_full(),
            );
        }
        panel = panel.child(list);
    }
    let mut foot = div().flex().flex_wrap().justify_end().gap(len(tokens::S3));
    for b in &dialog.buttons {
        foot = foot.child(button(b, Some(&cycle), ui, cx));
    }
    panel = panel.child(foot);
    // Never taller than its pane: a tall dialog (a long pick list, a phone held flat, the pane
    // above a table's fold) scrolls inside it rather than spilling past the pane's edge.
    let panel = panel
        .id("account.dialog.panel")
        .max_h_full()
        .overflow_y_scroll();
    let cancel = dialog
        .buttons
        .first()
        .map(|b| b.id.clone())
        .unwrap_or_default();
    let outside = Rc::clone(&ui.actions.activate);
    let safe = ui.chrome.safe_area;
    let pad = len(theme::page_pad(ui.form));
    // The pane the panel is centred in: the window, or half folded the card's side of the band
    // (above it on a table, after it book-wise), so the panel never straddles the fold. The
    // scrim still covers the whole window.
    let pane = div()
        .absolute()
        .flex()
        .items_center()
        .justify_center()
        .pl(pad + safe.left)
        .pr(pad + safe.right)
        .pt(safe.top)
        .pb(safe.bottom);
    let pane = match account.layout {
        AccountLayout::Across { fold_top, .. } => pane
            .top_0()
            .left_0()
            .right_0()
            .h(gpui::px(fold_top))
            .pb(len(tokens::S4)),
        AccountLayout::Beside { fold_right, .. } => pane
            .top_0()
            .bottom_0()
            .left(gpui::px(fold_right))
            .right_0()
            .pl(len(tokens::S4)),
        AccountLayout::Split | AccountLayout::List | AccountLayout::Card => {
            pane.top_0().left_0().size_full()
        }
    };
    Some(
        div()
            .id("account.dialog.scrim")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .bg(color(tokens::MODAL_SCRIM))
            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                outside(&cancel, window, cx)
            })
            .child(pane.child(panel))
            .into_any_element(),
    )
}
