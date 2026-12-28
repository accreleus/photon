//! A game page as elements (U5): the stage (art bled under the strip, Back, the logo or name, the
//! facts line, Play and the heart), then the stream settings line with Change, its note and the
//! history line, then Your history and About side by side, then More like this (Home's rail). A child module of
//! `screens`, like Home's view; a pure function of the [`Game`] props. Every rule is the model's
//! (`model::game`).

use crate::theme::Elevation as _;
use std::cell::Cell;
use std::rc::Rc;

use gpui::{div, prelude::*, px, AnyElement, App, FontWeight};
use quasar_client_core::ui::Tone as ButtonTone;

use super::home_view::{rail, stage, stage_art, stage_title};
use super::library_view::{control, ringed};
use super::{kit, play_view, problem, warning, Game, GameStatus, Ui, CANNOT_PLAY_TITLE};
use crate::elements;
use crate::glyphs::Glyph;
use crate::model::game::{SettingsAction, Tone, SECTION_GAP, SECTION_MIN_W};
use crate::model::launch_options::OptionRow;
use crate::theme::PointerHover as _;
use crate::theme::{self, color, len, metrics, text_len, tokens};

/// A glass control of the hero (Back, the heart, Change), built as the frame's own (an id, a
/// label, the ring), drawn disabled (dimmed, no focus, no press) when `enabled` is false. Play
/// is `play_view`'s, not this.
fn pill(
    id: &str,
    label: String,
    content: impl IntoElement,
    enabled: bool,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Div {
    let state = if enabled {
        kit::ButtonState::Enabled
    } else {
        kit::ButtonState::Disabled
    };
    let body = kit::button_body(
        ButtonTone::Secondary,
        kit::ButtonSurface::StageGlass,
        kit::ButtonSize::Pill,
        state,
    )
    .child(content);
    ringed(
        id,
        tokens::R_MD,
        ui,
        control(id, &label, body, false, enabled, ui, cx),
    )
}

fn tone_color(tone: Tone) -> u32 {
    match tone {
        Tone::Ok => tokens::SUCCESS,
        Tone::Risky => tokens::WARNING,
        Tone::Off => tokens::DANGER,
    }
}

/// "Stream  Default settings (chosen by the server at launch)  [Change]", then the note.
fn settings(game: &Game, ui: &Ui, cx: &mut App) -> gpui::Div {
    let s = &game.settings;
    // Under the launch options panel the page is inert (`inert` on `.gp-page`).
    let live = !game.options_open;
    let figures = ui.form.monospace_family();
    let mut sentence = div()
        .flex()
        .flex_wrap()
        .items_baseline()
        .gap_x(len(tokens::S2))
        .text_size(text_len(tokens::T_BASE))
        .text_color(color(tokens::D_INK));
    match &s.placeholder {
        Some(text) => {
            sentence = sentence.child(div().text_color(color(tokens::D_INK_3)).child(text.clone()));
        }
        None => {
            // Words in the body face, the readings (1080p, 60 fps, 20 Mbps) in mono; the codec
            // is a name, so it is a word.
            for (index, group) in s.groups.iter().enumerate() {
                let text = if index > 0 {
                    format!("· {group}")
                } else {
                    group.clone()
                };
                sentence = sentence.child(div().child(theme::mixed(
                    text,
                    figures,
                    tokens::D_INK,
                    FontWeight::NORMAL,
                )));
            }
            if let Some(by) = &s.chosen_by {
                sentence = sentence.child(
                    div()
                        .text_size(text_len(tokens::T_SM))
                        .text_color(color(tokens::D_INK_3))
                        .child(by.clone()),
                );
            }
        }
    }
    let label = theme::kicker("Stream").text_color(color(tokens::D_INK_3));
    let button = match s.action {
        SettingsAction::Change { enabled } => pill(
            elements::GAME_SETTINGS_CHANGE,
            "Change stream settings".to_owned(),
            "Change",
            enabled && live,
            ui,
            cx,
        ),
        SettingsAction::RetryProfiles | SettingsAction::RetryPreferences => pill(
            elements::GAME_SETTINGS_RETRY,
            "Retry".to_owned(),
            "Retry",
            live,
            ui,
            cx,
        ),
    };
    let recommended = s.use_recommended.as_ref().map(|text| {
        pill(
            elements::GAME_SETTINGS_RECOMMENDED,
            text.clone(),
            text.clone(),
            live,
            ui,
            cx,
        )
    });
    // Change sits on the settings sentence's line (the column's bottom), not centred on the
    // kicker above it.
    let line = div()
        .flex()
        .items_end()
        .gap(len(tokens::S3))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .min_w_0()
                .child(label)
                .child(sentence),
        )
        .child(button)
        .children(recommended);
    let note = div()
        .flex()
        .items_center()
        .gap(len(tokens::S2))
        .text_size(text_len(tokens::T_SM))
        .text_color(color(tokens::D_INK_2))
        .when(!s.per_game, |note| {
            note.child(
                div()
                    .flex_none()
                    .size(len(metrics::DOT))
                    .rounded_full()
                    .bg(color(tone_color(s.tone))),
            )
        })
        .when(s.per_game, |note| {
            note.child(
                div()
                    .flex_none()
                    .px(len(tokens::S2))
                    .py(px(1.0))
                    .rounded(len(tokens::R_PILL))
                    .bg(color(tokens::INFO_BG))
                    .border_1()
                    .border_color(color(tokens::INFO_LINE))
                    .text_size(text_len(tokens::T_XS))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(tokens::INFO_TEXT))
                    .child("This game"),
            )
        })
        .child(div().child(theme::mixed(
            s.note.clone(),
            figures,
            tokens::D_INK_2,
            FontWeight::NORMAL,
        )));
    div()
        .flex()
        .flex_col()
        .gap(len(tokens::S2))
        .child(line)
        .child(note)
}

/// The stage (§3.2): the game's wide art bled under the strip, and at the bottom left the logo
/// or name, the facts line, Play and the heart. Back is the strip's: the page draws none.
fn hero(game: &Game, ui: &Ui, cx: &mut App) -> gpui::Stateful<gpui::Div> {
    // Under the launch options panel the page is inert (`inert` on `.gp-page`).
    let live = !game.options_open;
    let mut actions = div().flex().items_center().gap(len(tokens::S3));
    if game.can_launch {
        actions = actions.child(play_view::play(
            elements::GAME_LAUNCH,
            &format!("{} {}", game.play_label, game.name),
            &game.play_label,
            game.play_enabled && live,
            game.play_busy,
            ui,
            cx,
        ));
    }
    let heart_label = if game.favourite {
        format!("Remove {} from favourites", game.name)
    } else {
        format!("Add {} to favourites", game.name)
    };
    actions = actions.child(pill(
        elements::GAME_FAVOURITE,
        heart_label,
        if game.favourite {
            theme::text_glyph(Glyph::HeartFull, tokens::T_LG, tokens::DANGER_TEXT)
        } else {
            theme::text_glyph(Glyph::Heart, tokens::T_LG, tokens::D_INK_STRONG)
        },
        live,
        ui,
        cx,
    ));
    let block = div()
        .flex()
        .flex_col()
        .gap(len(tokens::S4))
        .child(stage_title(
            "game.title",
            &game.name,
            game.logo.is_some(),
            ui.art.logo.as_ref(),
            cx,
        ))
        .children(game.meta.clone().map(|meta| {
            div()
                .text_size(text_len(tokens::T_SM))
                .text_color(color(tokens::D_INK_3))
                .child(meta)
        }))
        .child(actions);
    let height = game_stage_height(ui);
    let art = stage_art(ui.art.hero.as_ref(), game.app_id, "game.hero.skeleton");
    stage("game.hero", height, art, block, ui)
}

/// Whether the game page leads with a stage under the strip: it is ready and no notice is above
/// it.
pub fn staged(game: &Game) -> bool {
    game.status == GameStatus::Ready && game.cannot_play.is_none() && game.notice.is_none()
}

/// The game page's stage height now: its share of the scroll container's last laid-out height.
fn game_stage_height(ui: &Ui) -> f32 {
    crate::design::stage_height_on(
        crate::design::Stage::Game,
        theme::unscaled(ui.focus.game_scroll.bounds().size.height),
        theme::layout().tv,
    )
}

/// Under the stage: the stream settings line with Change and its note. The last-played line is
/// not drawn here: "Your history" below says the same (`game.history_line` stays in the model).
fn under_stage(game: &Game, ui: &Ui, cx: &mut App) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(len(tokens::S3))
        .max_w(len(metrics::READING_W))
        .child(settings(game, ui, cx))
}

/// A section of the body: its heading (`.gp-h2`) over its content.
fn section(title: &'static str, content: impl IntoElement) -> gpui::Div {
    div()
        .flex_1()
        .min_w(len(SECTION_MIN_W))
        .flex()
        .flex_col()
        .gap(len(tokens::S4))
        .child(theme::type_role(theme::TypeRole::SectionTitle, title))
        .child(content)
}

/// A small upper-case term over its value (`.gp-stats dt`, `.gp-credits dt`).
fn term(name: &str) -> gpui::Div {
    theme::kicker(name.to_owned())
}

fn history(game: &Game, ui: &Ui) -> Option<gpui::Div> {
    let stats = game.history.as_ref()?;
    let figure = |name: &str, value: String| {
        div()
            .flex()
            .flex_col()
            .gap(len(tokens::S1))
            .child(term(name))
            .child(div().text_size(text_len(tokens::T_H3)).child(theme::mixed(
                value,
                ui.form.monospace_family(),
                tokens::TEXT,
                FontWeight::NORMAL,
            )))
    };
    Some(section(
        "Your history",
        div()
            .flex()
            .gap(len(tokens::S7))
            .child(figure("Last played", stats.last_played.clone()))
            .child(figure("Total", stats.total.clone()))
            .child(figure("Sessions", stats.sessions.to_string())),
    ))
}

fn about(game: &Game) -> Option<gpui::Div> {
    let about = game.about.as_ref()?;
    let mut content = div().flex().flex_col().gap(len(tokens::S4));
    if let Some(text) = &about.description {
        content = content.child(
            div()
                .max_w(len(metrics::READING_W))
                .text_size(text_len(tokens::T_BASE))
                .line_height(text_len(tokens::T_BASE * metrics::BODY_LEADING))
                .text_color(color(tokens::TEXT_2))
                .child(text.clone()),
        );
    }
    if !about.genres.is_empty() {
        content = content.child(div().flex().flex_wrap().gap(len(tokens::S2)).children(
            about.genres.iter().map(|genre| {
                div()
                    .px(len(tokens::S3))
                    .py(len(metrics::CHIP_PY))
                    .rounded(len(tokens::R_PILL))
                    .bg(color(tokens::INK_3))
                    .border_1()
                    .border_color(color(tokens::LINE))
                    .text_size(text_len(tokens::T_SM))
                    .text_color(color(tokens::TEXT_2))
                    .child(genre.clone())
            }),
        ));
    }
    if !about.credits.is_empty() {
        content = content.child(div().flex().flex_wrap().gap(len(tokens::S5)).children(
            about.credits.iter().map(|(name, value)| {
                div()
                    .min_w(len(metrics::OPTION_BUTTON_MIN_W))
                    .flex()
                    .flex_col()
                    .gap(len(tokens::S1))
                    .child(term(name))
                    .child(
                        div()
                            .text_size(text_len(tokens::T_SM))
                            .text_color(color(tokens::TEXT))
                            .child(value.clone()),
                    )
            }),
        ));
    }
    Some(section("About", content))
}

// --- the launch options panel ------------------------------------------------------------------

use metrics::{CODEC_COL_W, FPS_COL_W, PANEL_H, PANEL_W};

/// A focusable control of the panel, built as the frame's own (an id, a label, Return or Space to
/// press), whose Tab and Shift-Tab walk the panel's own controls only (`cycle`, in order): the
/// panel is modal and keeps focus inside it.
#[allow(clippy::too_many_arguments)]
pub(super) fn panel_control(
    id: &str,
    label: &str,
    content: impl IntoElement,
    selected: bool,
    enabled: bool,
    cycle: &Rc<Vec<String>>,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    let id = gpui::SharedString::from(id.to_owned());
    super::kit::pressable(
        div().child(content),
        id.clone(),
        super::kit::PressA11y::button(label.to_owned()).selected(selected),
        Some(super::kit::activate_cb(id, ui)),
        super::kit::PressPolicy::default()
            .enabled(enabled)
            .cycle(cycle),
        cx,
    )
}

/// A small upper-case caption (`.qp-eyebrow`, `.qp-section`, `.qp-spec .l`). In `text-2`: the
/// panel's glass over white art holds 4.5:1 for `text-2`, not `text-3` (review of #384).
fn caption(text: &str) -> gpui::Div {
    theme::kicker(text.to_owned())
        .text_size(text_len(metrics::OPTION_TAG_TEXT))
        .text_color(color(tokens::TEXT_2))
}

/// A row tag (`.qp-tag`): Recommended in the accent, Risky in the warning colours.
fn tag(text: &'static str, risky: bool) -> gpui::Div {
    let (fg, bg) = if risky {
        (tokens::WARNING_TEXT, tokens::WARNING_BG)
    } else {
        (tokens::TEXT_2, tokens::SURF_CONTROL)
    };
    div()
        .flex_none()
        .px(len(tokens::S2))
        .py(px(2.0))
        .rounded(len(tokens::R_XS))
        .bg(color(bg))
        .text_size(text_len(metrics::OPTION_TAG_TEXT))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(fg))
        .whitespace_nowrap()
        .child(text.to_uppercase())
}

/// A row's accessible name: its label and the line under it, and for a row that cannot be picked
/// its title too, so the full reason (PyroWave's, say) is read out with the row and not left in a
/// tooltip the panel never shows.
pub(crate) fn row_label(row: &OptionRow) -> String {
    let mut label = row.label.clone();
    for part in [
        row.sub.as_ref(),
        row.title.as_ref().filter(|_| !row.enabled),
    ]
    .into_iter()
    .flatten()
    {
        label.push_str(", ");
        label.push_str(part);
    }
    label
}

/// One radio row (`.qp-row`): its label, the line under it, a risky row's reason, its tags and
/// the check. A row that cannot be picked takes no press and dims its control (the label, the
/// tags, the check); the line under it is its reason, and the reason stays at full opacity in
/// `text-2` (4.5:1) so it can be read (§6).
fn option_row(row: &OptionRow, cycle: &Rc<Vec<String>>, ui: &Ui, cx: &mut App) -> gpui::Div {
    let figures = ui.form.monospace_family();
    let mixed = |text: String, ink: u32| theme::mixed(text, figures, ink, FontWeight::NORMAL);
    // Codec names are words ("Auto", "H.264"); "60 fps" and "1080p" are readings.
    let name = div()
        .text_size(text_len(metrics::OPTION_NAME_TEXT))
        .when(!row.enabled, |name| name.opacity(metrics::OFF_OPACITY))
        .child(mixed(row.label.clone(), tokens::TEXT));
    let mut text = div().flex().flex_col().gap(px(2.0)).min_w_0().child(name);
    if let Some(sub) = &row.sub {
        // `text-2` either way: `text-3` does not hold 4.5:1 on the glass over white art.
        let ink = tokens::TEXT_2;
        text = text.child(
            div()
                .text_size(text_len(metrics::OPTION_SPEC_TEXT))
                .child(mixed(sub.clone(), ink)),
        );
    }
    if let Some(why) = &row.why {
        text = text.child(
            div()
                .text_size(text_len(metrics::OPTION_SPEC_TEXT))
                .child(mixed(why.clone(), tokens::WARNING_TEXT)),
        );
    }
    let check = div()
        .flex_none()
        .size(len(metrics::OPTION_GLYPH))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(text_len(metrics::OPTION_GLYPH_TEXT))
        .when(row.selected, |check| {
            check
                .bg(color(tokens::PLAY_FILL))
                .text_color(color(tokens::PLAY_INK))
                .child("✓")
        })
        .when(!row.selected, |check| {
            check.border_1().border_color(color(tokens::LINE_3))
        });
    let mut side = div().flex_none().flex().items_center().gap(len(tokens::S2));
    if row.recommended {
        side = side.child(tag("Recommended", false));
    }
    if row.risky {
        side = side.child(tag("Risky", true));
    }
    side = side.child(check);
    let side = side.when(!row.enabled, |side| side.opacity(metrics::OFF_OPACITY));
    let body = div()
        .relative()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(len(tokens::S3))
        .px(len(tokens::S3))
        .py(len(tokens::S2))
        .rounded(len(tokens::R_MD))
        .border_1()
        .border_color(color(if row.selected {
            tokens::LINE_3
        } else {
            tokens::LINE_2
        }))
        .when(row.selected, |body| body.bg(color(tokens::SURF_CONTROL)))
        .when(row.enabled && !row.selected, |body| {
            body.hover_pointer(|style| style.border_color(color(tokens::LINE_3)))
        })
        .children(row.selected.then(|| beam_lead(ui)))
        .child(text)
        .child(side);
    let label = row_label(row);
    ringed(
        &row.id,
        tokens::R_MD,
        ui,
        panel_control(
            &row.id,
            &label,
            body,
            row.selected,
            row.enabled,
            cycle,
            ui,
            cx,
        )
        .w_full(),
    )
    .relative()
    .w_full()
}

/// Where parts of a column were laid out in this frame, their top and bottom.
#[derive(Clone, Default)]
struct Spot(Rc<Cell<(gpui::Pixels, gpui::Pixels)>>);

impl Spot {
    /// A child of the part (which is `relative`) that writes it down. It takes no room.
    fn mark(&self) -> impl IntoElement {
        let spot = Rc::clone(&self.0);
        gpui::canvas(
            move |part, _, _| spot.set((part.top(), part.bottom())),
            |_, (), _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// `part` with that child, and its place under `id` for the tests.
    fn marks(&self, part: gpui::Div, id: String) -> gpui::Div {
        let part = part.relative().child(self.mark());
        #[cfg(any(feature = "automation", feature = "snapshots"))]
        let part = part.child(theme::place_marker(&id));
        #[cfg(not(any(feature = "automation", feature = "snapshots")))]
        let _ = id;
        part
    }
}

/// What the list shows because focus came to a row.
struct Reveal {
    id: String,
    row: Spot,
    /// The first of these to the last one, as far as there is room beside the row.
    from: Spot,
    to: Spot,
    /// The room above `from` and under `to` that belongs to them.
    around: (gpui::Pixels, gpui::Pixels),
    /// All that is under the row, to the end of the list.
    ends_the_list: bool,
}

/// Keeps the focused row in the options' view, which scrolls when its rows outgrow it (a narrow
/// window stacks the columns): the first frame focus is on it, the list moves just far enough to
/// show it, and what `reveal` says with it. Focus that stays leaves the list to the wheel. The last
/// child of the column: by then its parts are laid out.
fn option_reveal(reveal: Reveal, ui: &Ui) -> impl IntoElement {
    let shown = Rc::clone(&ui.focus.options_shown);
    let scroll = ui.focus.options_scroll.clone();
    gpui::canvas(
        move |_, window, _| {
            let view = scroll.bounds();
            if view.size.height <= px(0.0) {
                return;
            }
            let view = (view.top(), view.bottom());
            *shown.borrow_mut() = Some(reveal.id);
            let mut offset = scroll.offset();
            let wanted = if reveal.ends_the_list {
                -scroll.max_offset().y
            } else {
                let (above, under) = reveal.around;
                let whole = (reveal.from.0.get().0 - above, reveal.to.0.get().1 + under);
                offset_showing(offset.y, offset.y, whole, view)
            };
            let to = offset_showing(wanted, offset.y, reveal.row.0.get(), view);
            if to == offset.y {
                return;
            }
            offset.y = to;
            scroll.set_offset(offset);
            // A jump, not a motion: the next frame is drawn there (as `view::reveal_hud`).
            window.on_next_frame(|window, _| window.refresh());
        },
        |_, (), _, _| {},
    )
    .absolute()
    .size_0()
}

/// The scroll offset nearest `wanted` that shows a row laid out at `row` (its top and bottom, at
/// the offset `now`) inside `view`: all of it, or its top where the view is lower than the row.
pub(super) fn offset_showing(
    wanted: gpui::Pixels,
    now: gpui::Pixels,
    row: (gpui::Pixels, gpui::Pixels),
    view: (gpui::Pixels, gpui::Pixels),
) -> gpui::Pixels {
    let top_in_view = now + view.0 - row.0;
    let bottom_in_view = now + view.1 - row.1;
    wanted.min(bottom_in_view).max(top_in_view)
}

/// The beam's leading-edge form (§1.1, design language §3.2 Launch-options panel): a stroke of
/// the beam down the selected row's leading edge, inside its corners.
fn beam_lead(ui: &Ui) -> gpui::Div {
    let beam = ui.beam();
    div()
        .absolute()
        .left_0()
        .top(len(tokens::S2))
        .bottom(len(tokens::S2))
        .w(len(beam.width))
        .rounded(len(beam.width))
        .bg(theme::raw(beam.rgba))
}

/// One column (`.qp-col`): its caption, its rows, the hints under them. `stacked`: the full width,
/// under the column before it.
#[allow(clippy::too_many_arguments)]
fn option_column(
    title: &str,
    rows: &[OptionRow],
    hints: &[&String],
    width: Option<f32>,
    stacked: bool,
    first: bool,
    cycle: &Rc<Vec<String>>,
    ends_the_list: Option<&str>,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Div {
    // The row focus came to since the list last followed it.
    let came_to = rows.iter().find(|row| {
        ui.ring.focused.as_deref() == Some(row.id.as_str())
            && ui.focus.options_shown.borrow().as_deref() != Some(row.id.as_str())
    });
    let (top, middle, end) = (Spot::default(), Spot::default(), Spot::default());
    let mut column = div()
        .relative()
        .when_some(width, |column, width| column.flex_none().w(len(width)))
        .when(stacked, |column| column.flex_none().w_full())
        .when(width.is_none() && !stacked, |column| column.flex_1())
        .min_w_0()
        .flex()
        .flex_col()
        .gap(len(tokens::S2))
        .px(len(tokens::S5))
        .py(len(tokens::S4))
        .when(!first, |column| {
            if stacked {
                column.border_t_1()
            } else {
                column.border_l_1()
            }
            .border_color(color(tokens::LINE_2))
        })
        .child(top.marks(
            caption(title).pb(len(tokens::S1)),
            elements::options_title(title),
        ));
    for (index, row) in rows.iter().enumerate() {
        let mut drawn = option_row(row, cycle, ui, cx);
        if came_to.is_some_and(|to| to.id == row.id) {
            drawn = drawn.child(middle.mark());
        }
        if hints.is_empty() && index + 1 == rows.len() {
            drawn = end.marks(drawn, elements::options_end(title));
        }
        column = column.child(drawn);
    }
    for (index, hint) in hints.iter().enumerate() {
        let mut drawn = div()
            .pt(len(tokens::S1))
            .text_size(text_len(metrics::OPTION_SPEC_TEXT))
            .line_height(text_len(metrics::OPTION_SPEC_LINE))
            .text_color(color(tokens::TEXT_2))
            .child((*hint).clone());
        if index + 1 == hints.len() {
            drawn = end.marks(drawn, elements::options_end(title));
        }
        column = column.child(drawn);
    }
    #[cfg(any(feature = "automation", feature = "snapshots"))]
    {
        column = column.child(theme::place_marker(&elements::options_column(title)));
    }
    let Some(row) = came_to else {
        return column;
    };
    // Focus is only ever on a row, so a key or a controller brings the caption with the first row it
    // can be on, and the hints with the last one. Without a ring in sight a mouse has given the
    // focus, as its button went down: only the row counts then, or a row in full view would move
    // from under the pointer and lose the click.
    let is =
        |edge: Option<&OptionRow>| ui.ring.visible && edge.is_some_and(|edge| edge.id == row.id);
    let first = is(rows.iter().find(|row| row.enabled));
    let last = is(rows.iter().rfind(|row| row.enabled));
    let padding = |there: bool| if there { len(tokens::S4) } else { px(0.0) };
    column.child(option_reveal(
        Reveal {
            id: row.id.clone(),
            from: if first { top } else { middle.clone() },
            to: if last { end } else { middle.clone() },
            around: (padding(first), padding(last)),
            row: middle,
            ends_the_list: last && ends_the_list == Some(row.id.as_str()),
        },
        ui,
    ))
}

/// A foot button of the panel: Set as default and Cancel in the glass; Play now is the shared
/// Play (`play_view`).
fn foot_button(
    id: &str,
    label: &str,
    enabled: bool,
    cycle: &Rc<Vec<String>>,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Div {
    let body = div()
        .flex()
        .items_center()
        .gap(len(tokens::S2))
        .min_h(len(metrics::OPTION_BUTTON_H))
        .px(len(tokens::S4))
        .rounded(len(tokens::R_MD))
        .text_size(text_len(tokens::T_BASE))
        .font_weight(FontWeight::MEDIUM)
        .border_1()
        .bg(color(tokens::GLASS_CONTROL))
        .border_color(color(tokens::GLASS_BORDER))
        .text_color(color(tokens::TEXT))
        .when(enabled, |b| {
            b.hover_pointer(|s| s.bg(color(tokens::SURF_CONTROL)))
        })
        .when(!enabled, |b| b.opacity(metrics::DISABLED_OPACITY))
        .child(label.to_owned());
    ringed(
        id,
        tokens::R_MD,
        ui,
        panel_control(id, label, body, false, enabled, cycle, ui, cx),
    )
}

/// The panel's Play now: the shared Play, in the panel's own modal control.
fn play_now(
    id: &str,
    label: &str,
    enabled: bool,
    busy: bool,
    cycle: &Rc<Vec<String>>,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Div {
    ringed(
        id,
        tokens::R_MD,
        ui,
        panel_control(
            id,
            label,
            play_view::play_body(label, enabled, busy),
            false,
            enabled,
            cycle,
            ui,
            cx,
        ),
    )
}

/// The launch options' scrim: the drawer's (52 %), between the modal scrim and none.
const OPTIONS_SCRIM: u32 = tokens::DRAWER_SCRIM;

/// The launch options over the frame (`LaunchOptions.tsx` in the game page's sheet): a scrim, and
/// the panel with its head (the game, the draft's spec, Close), the three columns, and its foot
/// (the verdict, Set as default, Cancel, Play now). Modal: no pointer reaches the frame behind it,
/// Tab stays inside it, a click on the scrim closes it, and the frame's Escape (Back) and B close
/// it too.
pub fn launch_options(game: &Game, ui: &Ui, cx: &mut App) -> Option<AnyElement> {
    let Some(panel) = game.options.as_ref() else {
        // The next opening starts at its top.
        ui.focus.options_shown.take();
        ui.focus.options_scroll.set_offset(Default::default());
        return None;
    };
    if ui.focus.options_shown.borrow().as_deref() != ui.ring.focused.as_deref() {
        ui.focus.options_shown.take();
    }
    let cycle: Rc<Vec<String>> = Rc::new(
        crate::elements::launch_panel_elements(panel)
            .into_iter()
            .filter(|element| element.enabled)
            .map(|element| element.id)
            .collect(),
    );
    let figures = ui.form.monospace_family();
    // A narrow window (a browser's, a phone's) has no room for three columns beside each other:
    // the head's figures go under the title, the columns and the foot under each other.
    let narrow = theme::compact(cx);
    // And a short one as well (a phone held landscape) none for the figures and the verdict
    // outside the list: they scroll with it, under its rows, and only the title and the buttons
    // stay (#252 review). Short: the window is lower than the panel wants to be.
    let short = narrow && theme::viewport_height(cx) < PANEL_H + tokens::S6 + tokens::S6;
    let spec = |label: &str, value: &str| {
        div()
            .flex()
            .flex_col()
            .gap(len(tokens::S1))
            .child(caption(label))
            .child(div().text_size(text_len(tokens::T_SM)).child(theme::mixed(
                value.to_owned(),
                figures,
                tokens::TEXT,
                FontWeight::NORMAL,
            )))
    };
    let close = ringed(
        elements::GAME_OPTIONS_CLOSE,
        tokens::R_MD,
        ui,
        panel_control(
            elements::GAME_OPTIONS_CLOSE,
            "Close options",
            div()
                .size(len(metrics::OPTION_CLOSE))
                .rounded(len(tokens::R_MD))
                .flex()
                .items_center()
                .justify_center()
                .bg(color(tokens::GLASS_CONTROL))
                .border_1()
                .border_color(color(tokens::GLASS_BORDER))
                .hover_pointer(|s| s.bg(color(tokens::SURF_CONTROL)))
                // The button keeps its size at every text size, and so does its mark.
                .child(theme::glyph(
                    Glyph::Close,
                    tokens::T_BASE,
                    theme::hud::ICON_STROKE,
                    tokens::TEXT,
                )),
            false,
            true,
            &cycle,
            ui,
            cx,
        ),
    );
    let title = div()
        .flex()
        .flex_col()
        .gap(len(tokens::S1))
        .min_w_0()
        .child(caption("Launch options"))
        .child(theme::type_role(theme::TypeRole::SectionTitle, panel.app_name.clone()).truncate());
    let specs = div()
        .flex()
        .child(spec("Resolution", &panel.spec.resolution))
        .child(spec("Frame rate", &panel.spec.fps))
        .child(spec("Bitrate", &panel.spec.bitrate))
        .child(spec("Codec", &panel.spec.codec));
    let specs = if narrow {
        specs
            .flex_wrap()
            .gap_x(len(tokens::S5))
            .gap_y(len(tokens::S2))
    } else {
        specs.ml_auto().gap(len(tokens::S6))
    };
    let (head_specs, list_specs) = if short {
        (None, Some(specs))
    } else {
        (Some(specs), None)
    };
    let bar_y = if short { tokens::S3 } else { tokens::S4 };
    let head = div()
        .flex_none()
        .flex()
        .px(len(tokens::S6))
        .pt(len(if short { tokens::S3 } else { tokens::S5 }))
        .pb(len(bar_y))
        .border_b_1()
        .border_color(color(tokens::LINE_2));
    let head = if narrow {
        head.flex_col()
            .gap(len(tokens::S3))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(len(tokens::S3))
                    .child(title.flex_1())
                    .child(close),
            )
            .children(head_specs)
    } else {
        head.items_end()
            .gap(len(tokens::S6))
            .child(title)
            .children(head_specs)
            .child(close)
    };
    let columns = &panel.columns;
    // A short panel has the figures and the verdict under the columns, where nothing takes focus: a
    // key or a controller gets to them from the last row.
    let ends_the_list = [&columns.codec, &columns.fps, &columns.resolution]
        .into_iter()
        .flatten()
        .rfind(|row| short && row.enabled)
        .map(|row| row.id.as_str());
    let codec_hints = [&columns.codec_hint];
    let fps_hints: Vec<&String> = columns.fps_hint.iter().collect();
    let res_hints: Vec<&String> = columns.resolution_hint.iter().collect();
    // As tall as the tallest column: beside each other they would else be stretched to the list's
    // view, which then takes them for a list that fits and does not scroll.
    let beside = div()
        .flex_none()
        .w_full()
        .flex()
        .map(|columns| {
            if narrow {
                columns.flex_col()
            } else {
                columns.min_h_full()
            }
        })
        .child(option_column(
            "Codec",
            &columns.codec,
            &codec_hints,
            (!narrow).then_some(CODEC_COL_W),
            narrow,
            true,
            &cycle,
            ends_the_list,
            ui,
            cx,
        ))
        .child(option_column(
            "Frame rate",
            &columns.fps,
            &fps_hints,
            (!narrow).then_some(FPS_COL_W),
            narrow,
            false,
            &cycle,
            ends_the_list,
            ui,
            cx,
        ))
        .child(option_column(
            "Resolution",
            &columns.resolution,
            &res_hints,
            None,
            narrow,
            false,
            &cycle,
            ends_the_list,
            ui,
            cx,
        ));
    let body = div()
        .id("game.options.columns")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&ui.focus.options_scroll)
        .flex()
        .flex_col()
        .child(beside);
    let verdict = div()
        .flex()
        .items_start()
        .gap(len(tokens::S2))
        .text_size(text_len(metrics::OPTION_VERDICT_TEXT))
        .line_height(text_len(metrics::OPTION_VERDICT_LINE))
        .text_color(color(match panel.verdict.tone {
            Tone::Ok => tokens::TEXT_2,
            Tone::Risky => tokens::WARNING_TEXT,
            Tone::Off => tokens::DANGER_TEXT,
        }))
        .child(
            div()
                .flex_none()
                .mt(len(metrics::VERDICT_DOT_NUDGE))
                .size(len(metrics::VERDICT_DOT))
                .rounded_full()
                .bg(color(match panel.verdict.tone {
                    Tone::Ok => tokens::SUCCESS,
                    Tone::Risky => tokens::WARNING_TEXT,
                    Tone::Off => tokens::DANGER_TEXT,
                })),
        )
        .child(div().flex_1().min_w_0().child(theme::mixed(
            panel.verdict.text.clone(),
            figures,
            match panel.verdict.tone {
                Tone::Ok => tokens::TEXT_2,
                Tone::Risky => tokens::WARNING_TEXT,
                Tone::Off => tokens::DANGER_TEXT,
            },
            FontWeight::NORMAL,
        )));
    let mut words = div()
        .when(!narrow, |words| words.flex_1())
        .min_w_0()
        .flex()
        .flex_col()
        .gap(len(tokens::S1))
        .child(verdict);
    // Why a press on one of the foot's buttons did nothing: beside them, on a short panel too.
    let notice = panel.notice.as_ref().map(|notice| {
        div()
            .text_size(text_len(metrics::OPTION_NOTICE_TEXT))
            .text_color(color(tokens::DANGER_TEXT))
            .child(notice.clone())
    });
    let mut foot_notice = None;
    if let Some(notice) = notice {
        if short {
            foot_notice = Some(notice);
        } else {
            words = words.child(notice);
        }
    } else if let Some(hint) = &panel.default_hint {
        words = words.child(
            div()
                .text_size(text_len(metrics::OPTION_SPEC_TEXT))
                .text_color(color(tokens::TEXT_2))
                .child(hint.clone()),
        );
    }
    let (body, foot_words) = if short {
        let under = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(len(tokens::S3))
            .px(len(tokens::S6))
            .py(len(tokens::S4))
            .border_t_1()
            .border_color(color(tokens::LINE_2))
            .children(list_specs)
            .child(words);
        (body.child(under), None)
    } else {
        (body, Some(words))
    };
    let foot = div()
        .flex_none()
        .flex()
        .map(|foot| {
            if narrow {
                foot.flex_col().gap(len(tokens::S3))
            } else {
                foot.items_center().justify_between().gap(len(tokens::S6))
            }
        })
        .px(len(tokens::S6))
        .py(len(bar_y))
        .border_t_1()
        .border_color(color(tokens::LINE_2))
        .children(foot_notice)
        .children(foot_words)
        .child(
            div()
                .flex_none()
                .flex()
                .when(narrow, |buttons| buttons.flex_wrap())
                .items_center()
                .gap(len(tokens::S3))
                .child(foot_button(
                    elements::GAME_OPTIONS_DEFAULT,
                    &panel.default_label,
                    panel.default_enabled,
                    &cycle,
                    ui,
                    cx,
                ))
                .child(foot_button(
                    elements::GAME_OPTIONS_CANCEL,
                    "Cancel",
                    true,
                    &cycle,
                    ui,
                    cx,
                ))
                .child(play_now(
                    elements::GAME_OPTIONS_LAUNCH,
                    &panel.play_label,
                    panel.play_enabled,
                    panel.play_busy,
                    &cycle,
                    ui,
                    cx,
                )),
        );
    // Level-3 glass over the stage (§5 U10): the art blurred behind the panel.
    let sheet = theme::glass(
        theme::GlassLevel::Surface,
        gpui::Corners::all(len(tokens::R_XL)),
    )
    .id("game.options")
    .w(len(PANEL_W))
    .h(len(PANEL_H))
    .max_w_full()
    .max_h_full()
    .overflow_hidden()
    .elevation_lg()
    .flex()
    .flex_col()
    // A click inside the panel stays in it.
    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
    .child(head)
    .child(body)
    .child(foot);
    let outside = Rc::clone(&ui.actions.activate);
    Some(
        div()
            .id("game.options.scrim")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            // Modal: no pointer reaches the frame behind it. A lighter scrim than the modal one,
            // so the stage shows through the level-3 glass (council round 1: the modal scrim
            // under the glass's own tint read as opaque), and as dark as the panel's `text-2`
            // needs over white art (`design::tests`, review of #384).
            .occlude()
            .bg(color(OPTIONS_SCRIM))
            .p(len(tokens::S6))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                outside(elements::GAME_OPTIONS_CLOSE, window, cx)
            })
            .child(sheet)
            .into_any_element(),
    )
}

/// What stands for the page while it cannot show the app: "Loading…", the library that did not
/// load with Try again, or the app that is not in it with Back to library.
fn placeholder(game: &Game, ui: &Ui, cx: &mut App) -> AnyElement {
    let heading = |text: String| theme::type_role(theme::TypeRole::SectionTitle, text);
    let state = div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(len(tokens::S4));
    match game.status {
        GameStatus::Loading => state
            .child(
                div()
                    .text_size(text_len(tokens::T_BASE))
                    .text_color(color(tokens::TEXT_3))
                    .child("Loading…"),
            )
            .into_any_element(),
        GameStatus::Failed => state
            .child(heading(game.name.clone()))
            .child(
                div()
                    .text_size(text_len(tokens::T_BASE))
                    .text_color(color(tokens::TEXT_2))
                    .child("The server didn't return your catalogue."),
            )
            .child(kit::button(
                kit::Plain::new(elements::GAME_RETRY),
                "Try again",
                ButtonTone::Primary,
                ui,
                cx,
            ))
            .into_any_element(),
        GameStatus::Missing | GameStatus::Ready => state
            .child(heading(game.name.clone()))
            .child(kit::button(
                kit::Plain::new(elements::GAME_MISSING),
                "Back to library",
                ButtonTone::Secondary,
                ui,
                cx,
            ))
            .into_any_element(),
    }
}

/// The game page: its notices, then (in one scroll container) the hero, Your history and About
/// side by side, and More like this; the launch options panel over all of it while open.
pub fn game_page(game: &Game, lead: Vec<AnyElement>, ui: &Ui, cx: &mut App) -> AnyElement {
    let (left, right) = super::page_inset(ui);
    if game.status != GameStatus::Ready {
        return div()
            .size_full()
            .pt(super::strip_height(ui))
            .pl(left)
            .pr(right)
            .flex()
            .flex_col()
            .gap(len(tokens::S4))
            .children(lead)
            .child(placeholder(game, ui, cx))
            .into_any_element();
    }
    let mut body = div()
        .flex()
        .flex_wrap()
        .gap_x(len(tokens::S9))
        .gap_y(len(tokens::S8));
    let mut has_body = false;
    for section in [history(game, ui), about(game)].into_iter().flatten() {
        body = body.child(section);
        has_body = true;
    }
    let padded = |child: gpui::Div| div().flex_none().pl(left).pr(right).child(child);
    let list = div()
        .id("game")
        .track_scroll(&ui.focus.game_scroll)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(len(SECTION_GAP))
        .pb(len(tokens::PAGE_PAD))
        // The stage is an art surface: dark in every theme (§1.2, delta 12).
        .child(theme::dark_surface(|| hero(game, ui, cx)))
        .child(padded(under_stage(game, ui, cx)))
        .when(has_body, |list| list.child(padded(body)))
        .children(
            game.related
                .as_ref()
                .map(|related| padded(rail(related, game.can_launch, ui, cx))),
        );
    let mut notices = lead;
    notices.extend(game.cannot_play.clone().map(|message| {
        warning("cannot-play", CANNOT_PLAY_TITLE, message, None, ui, cx).into_any_element()
    }));
    notices.extend(
        game.notice
            .clone()
            .map(|message| problem("game-notice", message).into_any_element()),
    );
    // With a notice, the page starts below the strip; without, the stage bleeds under it.
    let top = if notices.is_empty() {
        px(0.0)
    } else {
        super::strip_height(ui) + len(tokens::S4)
    };
    let page = div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .gap(len(tokens::S4))
        .pt(top)
        .when(!notices.is_empty(), |page| {
            page.child(
                div()
                    .flex_none()
                    .pl(left)
                    .pr(right)
                    .flex()
                    .flex_col()
                    .gap(len(tokens::S4))
                    .children(notices),
            )
        })
        .child(list);
    // P plays from anywhere on the page (`aria-keyshortcuts="P"`), not while the panel is open.
    let plays = game.can_launch && game.play_enabled && !game.options_open;
    let activate = Rc::clone(&ui.actions.activate);
    let page = page.on_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
        let keystroke = &event.keystroke;
        if !plays
            || keystroke.modifiers.platform
            || keystroke.modifiers.control
            || keystroke.modifiers.alt
            || keystroke.key != "p"
        {
            return;
        }
        activate(elements::GAME_LAUNCH, window, cx);
        cx.stop_propagation();
    });
    page.into_any_element()
}

#[cfg(test)]
mod row_label_tests {
    use super::row_label;
    use crate::model::launch_options::pyrowave_row;

    /// The PyroWave row is drawn with its reason: the line under the label, and its title in the
    /// row's accessible name, since the panel shows no tooltip.
    #[test]
    fn the_pyrowave_row_is_drawn_with_its_title() {
        let row = pyrowave_row();
        assert!(!row.enabled);
        let label = row_label(&row);
        assert!(
            label.starts_with("Ultra-low latency (PyroWave), "),
            "{label}"
        );
        assert!(label.contains(row.sub.as_deref().unwrap()), "{label}");
        assert!(label.contains(row.title.as_deref().unwrap()), "{label}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `offset_showing` in points.
    fn showing(wanted: f32, now: f32, row: (f32, f32), view: (f32, f32)) -> f32 {
        let to = offset_showing(
            px(wanted),
            px(now),
            (px(row.0), px(row.1)),
            (px(view.0), px(view.1)),
        );
        f32::from(to)
    }

    #[test]
    fn a_row_is_shown_with_the_least_move() {
        let view = (100.0, 200.0);
        assert_eq!(showing(-50.0, -50.0, (120.0, 160.0), view), -50.0);
        assert_eq!(showing(-50.0, -50.0, (80.0, 120.0), view), -30.0, "above");
        assert_eq!(showing(-50.0, -50.0, (180.0, 220.0), view), -70.0, "below");
    }

    /// The last row asks for the end of the list, where the figures and the verdict are, and gets
    /// no further than its own top; the first asks for the start and keeps its bottom.
    #[test]
    fn an_end_row_never_leaves_the_view_for_what_is_beside_it() {
        let view = (100.0, 200.0);
        // Room for the row and what is under it: the very end.
        assert_eq!(showing(-300.0, -250.0, (150.0, 190.0), view), -300.0);
        // 90 points under the row and 100 of view: its top stays at the view's.
        assert_eq!(showing(-330.0, -250.0, (160.0, 200.0), view), -310.0);
        assert_eq!(showing(0.0, -40.0, (90.0, 130.0), view), 0.0);
        assert_eq!(showing(0.0, -40.0, (190.0, 230.0), view), -70.0);
        // A row higher than the view shows its top.
        assert_eq!(showing(-330.0, -250.0, (160.0, 290.0), view), -310.0);
    }
}
