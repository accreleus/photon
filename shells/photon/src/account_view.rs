//! The Account page as elements (U10): the section list on the left, the selected section's
//! level-1 card on the right (design language §3.1, elevation 1: `surf-panel`, a `line` border,
//! `shadow-sm`, `r-panel`), and a dialog over the page. A child module of `screens`, a pure
//! function of the [`Account`] props; every rule is the model's (`model::account`).

use std::rc::Rc;

use gpui::{div, prelude::*, AnyElement, App, FontWeight, Pixels, SharedString};

use super::kit::{
    self, At, DeviceRow, FieldTab, NoticeTone, Plain, RowDensity, Segment, ServerRow,
};
use super::library_view::{control, ringed};
use super::Ui;
use crate::model::account::{
    Account, AccountLayout, Block, Btn, Card, Dialog, Field, Item, StorageRow, Switch, Tone,
};
use crate::theme::{self, color, len, metrics, text_len, tokens, TypeRole};
use quasar_client_core::ui::{LabelContext, TargetKind, Tone as ButtonTone};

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
    let ringed = account.sections.iter().any(|row| ui.ring.shows_on(&row.id));
    let mut nav = div().flex().flex_col().gap(len(tokens::S1));
    for row in &account.sections {
        let chosen = row.selected && !drill;
        nav = nav.child(
            section_row(&row.id, &row.label, chosen, drill, ui, cx)
                .relative()
                .children(section_reveal(&row.id, chosen, ringed, ui)),
        );
    }
    nav
}

/// The section list beside the card (`AccountLayout::Split`), `account-nav-w` wide. Its eleven
/// rows outgrow a low window (a phone held sideways, #339) and the TV layout's screen: the list
/// scrolls ([`section_scroll`]), and its width has the room for the ring on top.
fn split_sections(account: &Account, ui: &Ui, cx: &mut App) -> AnyElement {
    let (across, _) = section_ring_room();
    section_scroll(account, false, ui, cx)
        .flex_none()
        .w(len(metrics::ACCOUNT_NAV_W + across + across))
        .into_any_element()
}

/// The room (token points) the list's scroll keeps for the ring of a row at its edge, which it
/// would clip: beside the rows, and above and below them. The bloom has all of its room beside
/// the rows; above and below, on the desktop and on touch, there is room for the ring's lines,
/// since rows scrolled away would show in more. The TV layout's has none there, as before.
fn section_ring_room() -> (f32, f32) {
    if theme::layout().tv {
        (theme::ring_room(), 0.0)
    } else {
        (tokens::S6, tokens::S2)
    }
}

/// The section rows the list was last scrolled for, each with the height the list had then.
#[derive(Debug, Default)]
pub struct SectionsShown {
    /// The one with the focus ring; `None` while the ring is on none of them.
    ring: Option<(String, Pixels)>,
    /// The one whose card is shown.
    chosen: Option<(String, Pixels)>,
}

/// The section rows in their own scroll, the row with the focus ring or the chosen one brought into
/// view ([`section_reveal`]).
fn section_scroll(
    account: &Account,
    drill: bool,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    if !account.sections.iter().any(|row| ui.ring.shows_on(&row.id)) {
        ui.focus.account_nav_shown.borrow_mut().ring = None;
    }
    // No row is marked as chosen in a list that stands alone: beside the card again, it shows it.
    if drill {
        ui.focus.account_nav_shown.borrow_mut().chosen = None;
    }
    let (across, down) = section_ring_room();
    section_list(account, drill, ui, cx)
        .id("account.sections.scroll")
        .track_scroll(&ui.focus.account_nav_scroll)
        .min_h_0()
        .overflow_y_scroll()
        // As much padding inside as margin taken back outside: the rows sit where they would.
        .mx(-len(across))
        .px(len(across))
        .my(-len(down))
        .py(len(down))
}

/// Brings the section row `id` into the list's view, with its ring, when the ring gets to it, and
/// the `chosen` one when Account opens on it or the choice changes (#352); both also when the list's
/// height changes (a window resized, a phone turned). A ring on another row (`ringed`) goes before the
/// choice. While neither changes, the list is left to the wheel or the finger, also when the ring
/// goes: that is a click or a touch beginning, and nothing may move under it. Read once the
/// list is laid out, so in the same frame.
fn section_reveal(id: &str, chosen: bool, ringed: bool, ui: &Ui) -> Option<impl IntoElement> {
    let ring = ui.ring.shows_on(id);
    if !ring && !chosen {
        return None;
    }
    let shown = Rc::clone(&ui.focus.account_nav_shown);
    let (id, scroll) = (id.to_owned(), ui.focus.account_nav_scroll.clone());
    let room = len(tokens::S2);
    let place = gpui::canvas(
        move |row, window, _| {
            let view = scroll.bounds();
            let now = Some((id, view.size.height));
            let new = {
                let shown = &mut *shown.borrow_mut();
                let new_choice = chosen && shown.chosen != now;
                if new_choice {
                    shown.chosen.clone_from(&now);
                }
                let new_ring = ring && shown.ring != now;
                if new_ring {
                    shown.ring = now;
                }
                new_ring || (new_choice && (ring || !ringed))
            };
            if !new {
                return;
            }
            let mut offset = scroll.offset();
            let to = super::game_view::offset_showing(
                offset.y,
                offset.y,
                (row.top() - room, row.bottom() + room),
                (view.top(), view.bottom()),
            )
            .min(gpui::px(0.0))
            .max(-scroll.max_offset().y);
            if to == offset.y {
                return;
            }
            offset.y = to;
            scroll.set_offset(offset);
            // A jump, not a motion: the next frame is drawn there (as `game_view::option_reveal`).
            window.on_next_frame(|window, _| window.refresh());
        },
        |_, (), _, _| {},
    );
    Some(place.absolute().top_0().left_0().size_full())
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
    kit::row("Account")
        .pressable(crate::model::account::ACCOUNT_BACK)
        .a11y_label("Back to Account")
        .density(RowDensity::Inline)
        .leading_chevron()
        .touch_target(true)
        .build(ui, cx)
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
    let mut row = kit::row(label.to_owned())
        .pressable(id.to_owned())
        .selected(selected)
        .semibold_selected(true)
        .touch_target(true);
    if drill {
        // A drill-in row says it opens something.
        row = row.trailing_disclosure();
    }
    row.build(ui, cx)
}

/// The section's card: its head, then each block.
fn card(card: &Card, ui: &Ui, cx: &mut App) -> gpui::Div {
    let mut body = kit::surface(kit::SurfaceLevel::Panel)
        .max_w(len(metrics::ACCOUNT_CARD_MAX_W))
        .p(len(tokens::CARD_PAD))
        .gap(len(tokens::S4))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(len(tokens::S1))
                .child(theme::type_role(TypeRole::CardTitle, card.title.clone()))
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
    let card = card.to_lowercase().replace(' ', "-");
    let id = SharedString::from(format!("account.status.{card}.{index}"));
    kit::status_notice(
        id,
        notice_tone(tone),
        tone == Tone::Error,
        text,
        mixed(text, tone_color(tone), ui),
        cx,
    )
}

fn label_text(text: &str) -> gpui::Div {
    theme::type_role(TypeRole::FieldLabel, text.to_owned())
}

fn hint_text(text: &str) -> gpui::Div {
    theme::type_role(TypeRole::Caption, text.to_owned())
}

fn notice_tone(tone: Tone) -> NoticeTone {
    match tone {
        Tone::Muted => NoticeTone::Muted,
        Tone::Warn => NoticeTone::Warning,
        Tone::Error => NoticeTone::Danger,
        Tone::Ok => NoticeTone::Success,
    }
}

fn tone_color(tone: Tone) -> u32 {
    kit::notice_palette(notice_tone(tone)).ink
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
                            .child(theme::type_role(TypeRole::FeatureTitle, name.clone()))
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
            let segments: Vec<Segment<'_>> = options
                .iter()
                .map(|opt| Segment {
                    id: &opt.id,
                    label: &opt.label,
                    selected: opt.selected,
                    enabled: opt.enabled,
                })
                .collect();
            let group = kit::segmented(&segments, None, kit::SegmentedStyle::Inset, ui, cx);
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
        } => {
            let state = if *enabled {
                kit::ButtonState::Enabled
            } else {
                kit::ButtonState::Disabled
            };
            div()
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
                            kit::button_body(
                                ButtonTone::Secondary,
                                kit::ButtonSurface::Page,
                                kit::ButtonSize::Standard,
                                state,
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(len(tokens::S3))
                                    .child(value.clone())
                                    .child(
                                        div().text_color(color(tokens::TEXT_3)).child("Change…"),
                                    ),
                            ),
                            false,
                            *enabled,
                            ui,
                            cx,
                        ),
                    )),
                )
                .children(hint.as_deref().map(hint_text))
                .into_any_element()
        }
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
            .child(theme::type_role(TypeRole::ItemTitle, title.clone()))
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
    let mut head = div()
        .flex()
        .items_center()
        .gap(len(tokens::S2))
        .child(theme::type_role(TypeRole::ItemTitle, item.title.clone()));
    for tag in &item.tags {
        head = head.child(kit::outline_chip(tag.clone()));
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

/// A labelled field (`kit::field`, masked for a password), reached by its element id.
fn field_view(field: &Field, cycle: Option<&Rc<Vec<String>>>, ui: &Ui, cx: &mut App) -> gpui::Div {
    let changed = Rc::clone(&ui.actions.account_field);
    let id = field.id.clone();
    let on_change: super::TextCb = Rc::new(move |text, window, cx| changed(&id, text, window, cx));
    let value = match &field.secret {
        Some(secret) => secret.as_str().to_owned(),
        None => field.text.clone(),
    };
    // Every Account field advances focus on Tab: window Tab order on the card, or the modal
    // dialog's shared control cycle inside a dialog.
    let tab = match cycle {
        Some(cycle) => FieldTab::Cycle(Rc::clone(cycle)),
        None => FieldTab::Window,
    };
    let mut spec = kit::field(
        SharedString::from(field.id.clone()),
        value,
        field.placeholder.clone(),
        on_change,
    )
    .label(field.label.clone())
    .password(field.secret.is_some())
    .new_password(matches!(
        field.id.as_str(),
        crate::model::account::PASSWORD_NEW | crate::model::account::PASSWORD_CONFIRM
    ))
    .enabled(field.enabled)
    .clear_on_escape(true)
    .escape_leaves_when_empty(cycle.is_some())
    .tab(tab);
    if let Some(submit_id) = &field.submit {
        spec = spec.on_submit(kit::activate_cb(SharedString::from(submit_id.clone()), ui));
    }
    spec.build(cx)
}

/// A switch row: the track, then the label (`kit::switch`).
fn switch_view(switch: &Switch, ui: &Ui, cx: &mut App) -> gpui::Div {
    let label = format!("{}: {}", switch.label, if switch.on { "on" } else { "off" });
    kit::switch(
        &kit::Switch {
            id: &switch.id,
            label: &switch.label,
            subtitle: None,
            a11y_label: &label,
            on: switch.on,
            enabled: switch.enabled,
            layout: kit::SwitchLayout::Leading,
        },
        ui,
        cx,
    )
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

/// Scrolls the picker's options to the one the ring moved onto (only then: the wheel browses
/// freely). Laid out after the list, so the list's own size is known when it asks, on a dialog's
/// first frame too; the scroll is the next frame's. `scroll_to_item` puts a revealed row's ring
/// flush with the list's clip: the line is whole, but its 1 pt outer keyline has no room on that
/// edge.
fn reveal_option(dialog: &Dialog, ui: &Ui) -> Option<impl IntoElement> {
    let ringed_on = dialog.list.iter().position(|opt| ui.ring.shows_on(&opt.id));
    let moved = ui.focus.account_pick_shown.replace(ringed_on) != ringed_on;
    let index = ringed_on.filter(|_| moved)?;
    let scroll = ui.focus.account_pick_scroll.clone();
    Some(
        gpui::canvas(
            move |_, window, _| {
                scroll.scroll_to_item(index);
                window.on_next_frame(|window, _| window.refresh());
            },
            |_, (), _, _| {},
        )
        .absolute(),
    )
}

/// The dialog over the page, if one is open: `kit::dialog` (a scrim, and a level-2 panel with its
/// title, words, field or list, and buttons). Modal: Tab stays inside it via `cycle`, Escape and B
/// cancel it (the model's `go_back`), a click outside cancels it.
pub fn dialog(account: &Account, ui: &Ui, cx: &mut App) -> Option<AnyElement> {
    let Some(dialog): Option<&Dialog> = account.dialog.as_ref() else {
        // The next picker opens at its top.
        ui.focus.account_pick_shown.set(None);
        ui.focus.account_pick_scroll.set_offset(Default::default());
        return None;
    };
    let cycle: Rc<Vec<String>> = Rc::new(
        dialog
            .controls()
            .into_iter()
            .filter(|c| c.enabled)
            .map(|c| c.id)
            .collect(),
    );
    let mut content = div().flex().flex_col().gap(len(tokens::S4));
    for line in &dialog.body {
        content = content.child(
            div()
                .text_size(text_len(tokens::T_BASE))
                .text_color(color(tokens::TEXT_2))
                .child(line.clone()),
        );
    }
    if let Some(field) = &dialog.field {
        content = content.child(field_view(field, Some(&cycle), ui, cx));
    }
    if !dialog.list.is_empty() {
        let mut list = theme::with_ring_line_room(
            div()
                .id("account.pick.list")
                .track_scroll(&ui.focus.account_pick_scroll)
                .max_h(len(
                    metrics::ACCOUNT_LIST_MAX_H + theme::ring_line_room_both()
                ))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(len(tokens::S1)),
        );
        for opt in &dialog.list {
            let mut row = kit::row(opt.label.clone())
                .pressable(opt.id.clone())
                .selected(opt.selected)
                .enabled(opt.enabled)
                .cycle(&cycle);
            if opt.selected {
                row = row.trailing_check();
            }
            list = list.child(row.build(ui, cx));
        }
        content = content.child(list).children(reveal_option(dialog, ui));
    }
    let mut foot = div().flex().flex_wrap().justify_end().gap(len(tokens::S3));
    for b in &dialog.buttons {
        foot = foot.child(button(b, Some(&cycle), ui, cx));
    }
    let cancel = dialog
        .buttons
        .first()
        .map(|b| b.id.clone())
        .unwrap_or_default();
    let outside = Rc::clone(&ui.actions.activate);
    let pane = match account.layout {
        AccountLayout::Across { fold_top, .. } => kit::DialogPane::Across { fold_top },
        AccountLayout::Beside { fold_right, .. } => kit::DialogPane::Beside { fold_right },
        AccountLayout::Split | AccountLayout::List | AccountLayout::Card => kit::DialogPane::Full,
    };
    Some(
        kit::dialog("account.dialog.panel", dialog.title.clone(), ui)
            .scrim_id("account.dialog.scrim")
            .size(kit::DialogSize::Sm)
            .pane(pane)
            .close_on_backdrop(true)
            .on_close(Rc::new(move |window, cx| outside(&cancel, window, cx)))
            .content(content)
            .footer(foot)
            .into_any_element(),
    )
}
