//! The library's grid, its head and index, the search page, and the ⌘K palette, as elements: a
//! child module of `screens` (it shares the screens' private helpers). Pure functions of the
//! [`Library`] and [`Palette`] props, like every screen.
//!
//! The grid is windowed: only the rows on screen and one screen's margin either way are built,
//! between two spacers as tall as the rows left out (`model::grid`). Where the rows are comes from
//! the scroll container's last layout (its `ScrollHandle`), which the view reads too, so the art it
//! asks for is the art of exactly the tiles drawn.

use crate::theme::Elevation as _;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    div, img, linear_color_stop, linear_gradient, prelude::*, px, Animation, AnimationExt as _,
    AnyElement, App, FontWeight, ImageSource, ObjectFit, SharedString,
};
use gpui_ui_kit::accessibility::apply_native_accessibility;
use gpui_ui_kit::{AccessibilityExt as _, AccessibilityNode, AriaProps, AriaRole, AriaState};
use gpui_ui_kit::{Button, EmptyState, Input};

use super::{
    cover_glyph, cover_gradient, warning, AppRow, Choice, Empty, Library, Palette, Ui,
    CANNOT_PLAY_TITLE, COVER_GRADIENT_ANGLE,
};
use crate::elements;
use crate::model::grid::{Block, Layout, Row};
use crate::theme::PointerHover as _;
use crate::theme::{self, color, len, metrics, text_len, tokens};

/// The A–Z index's column at the grid's right (`.lib-index`, the page gutter).
pub const INDEX_W: f32 = tokens::PAGE_PAD;

/// The grid's width before its first layout: the window (`theme::window_width`) less the page
/// padding, and the index when there is one.
pub fn default_grid_width(library: &Library) -> f32 {
    theme::window_width()
        - tokens::PAGE_PAD
        - tokens::PAGE_PAD
        - if library.letters.is_empty() {
            0.0
        } else {
            INDEX_W
        }
}

/// The grid's width from its scroll container's last layout, if it has one: inside the room
/// the TV layout keeps round it for the ring (`theme::with_ring_room`).
pub fn laid_out_width(scroll: &gpui::ScrollHandle) -> Option<f32> {
    let width = theme::unscaled(scroll.bounds().size.width) - 2.0 * theme::ring_room();
    (width > 1.0).then_some(width)
}

/// This frame's grid: the layout for the container's width, the viewport, and the rows to build.
#[derive(Debug, Clone)]
pub struct GridFrame {
    pub layout: Arc<Layout>,
    /// The viewport's top in content coordinates, and its height (0 before any layout).
    pub top: f32,
    pub height: f32,
    pub rows: Range<usize>,
}

impl GridFrame {
    /// The grid width and fit policy for `library` in `scroll`.
    pub fn params(
        library: &Library,
        scroll: &gpui::ScrollHandle,
    ) -> (f32, crate::model::grid::Fit) {
        let width = laid_out_width(scroll).unwrap_or_else(|| default_grid_width(library));
        // The TV form's layout always takes its own columns; elsewhere the model's choice.
        let fit = if theme::layout().tv {
            crate::model::grid::Fit::Tv
        } else {
            library.fit
        };
        (width, fit)
    }

    /// Build a [`GridFrame`] from a precomputed (or cached) `layout` and the scroll container's
    /// current viewport.
    pub fn with_layout(layout: Arc<Layout>, scroll: &gpui::ScrollHandle) -> GridFrame {
        // The TV layout's ring room (`theme::with_ring_room`): the grid starts that far down the
        // container, which shows that much more above and below it. A reveal keeps a row inside
        // the room (`height` is the container's less it, top and bottom); the rows built cover
        // all the container shows.
        let room = theme::ring_room();
        let height = (theme::unscaled(scroll.bounds().size.height) - 2.0 * room).max(0.0);
        let top = (-theme::unscaled(scroll.offset().y)).max(0.0);
        let rows = layout.rows_near((top - room).max(0.0), height + 2.0 * room);
        GridFrame {
            layout,
            top,
            height,
            rows,
        }
    }

    /// The grid of `library` as its scroll container last laid it out.
    pub fn of(library: &Library, scroll: &gpui::ScrollHandle) -> GridFrame {
        let (width, fit) = Self::params(library, scroll);
        let layout = Arc::new(Layout::fit(&library.blocks, width, fit));
        Self::with_layout(layout, scroll)
    }

    /// The items drawn this frame.
    pub fn items(&self) -> Vec<usize> {
        self.layout.items_in(self.rows.clone())
    }

    /// The letter whose section the viewport's top has reached (`spyLetter`): the last letter
    /// heading at or above the top, plus a breath.
    fn current_letter(&self, blocks: &[Block]) -> Option<char> {
        let edge = self.top + tokens::S3;
        let mut current = None;
        for (y, _, row) in &self.layout.rows {
            if *y > edge {
                break;
            }
            if let Row::Heading(index) = row {
                if let Some(Block::Letter { letter, .. }) = blocks.get(*index) {
                    current = Some(*letter);
                }
            }
        }
        current
    }
}

// --- controls ------------------------------------------------------------------------------------

/// A focusable control the shell builds itself, as the bar's items are: a selected state, an
/// accessibility node under its element id (`AXIdentifier`), Return or Space to press, Tab to
/// move on. `content` is what it shows.
#[allow(clippy::too_many_arguments)]
pub(super) fn control(
    id: &str,
    label: &str,
    content: impl IntoElement,
    selected: bool,
    enabled: bool,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    control_expanded(id, label, content, selected, None, enabled, ui, cx)
}

/// [`control`] that also says whether what it discloses is `expanded` (`aria-expanded`): a
/// Details toggle.
#[allow(clippy::too_many_arguments)]
pub(super) fn control_expanded(
    id: &str,
    label: &str,
    content: impl IntoElement,
    selected: bool,
    expanded: Option<bool>,
    enabled: bool,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    let id = SharedString::from(id.to_owned());
    let props = AriaProps::with_role(AriaRole::Button)
        .maybe_state(!enabled, AriaState::Disabled)
        .maybe_state(selected, AriaState::Selected(true))
        .maybe_state(
            expanded.is_some(),
            AriaState::Expanded(expanded.unwrap_or(false)),
        );
    cx.register_accessible(AccessibilityNode {
        element_id: id.clone().into(),
        label: label.to_owned().into(),
        props: props.clone(),
    });
    let mut item = div().id(id.clone()).child(content);
    if enabled {
        let handle = Button::focus_handle_for(id.clone(), cx).tab_stop(true);
        let activate = Rc::clone(&ui.actions.activate);
        let click_id = id.clone();
        let key_id = id.clone();
        let key_activate = Rc::clone(&ui.actions.activate);
        item = item
            .track_focus_element(&handle)
            .cursor_pointer()
            .on_click(move |_, window, cx| activate(&click_id, window, cx))
            .on_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                let modifiers = &event.keystroke.modifiers;
                match event.keystroke.key.as_str() {
                    // A modified Return (⌘Return: a tile's Play) is the caller's own key.
                    "enter" if modifiers.platform || modifiers.control => return,
                    "enter" | "space" => key_activate(&key_id, window, cx),
                    "tab" if event.keystroke.modifiers.shift => window.focus_prev(cx),
                    "tab" => window.focus_next(cx),
                    _ => return,
                }
                cx.stop_propagation();
            });
    }
    apply_native_accessibility(item, label.to_owned(), &props).accessibility_id(id)
}

/// The beam's ring round `child`, drawn while the ring is on `id` (as `screens::ring`, with the
/// child's own corner `radius`).
pub(super) fn ringed(id: &str, radius: f32, ui: &Ui, child: impl IntoElement) -> gpui::Div {
    ringed_on(id, ui.ring.shows_on(id), radius, ui, child).flex_none()
}

/// The beam's ring round `child` while `on`: for a row that is the active one without holding
/// GPUI focus (the palette's selected result, while focus stays in its field). Its room is kept
/// when it is off, as `ringed`'s is.
pub(super) fn ringed_on(
    id: &str,
    on: bool,
    radius: f32,
    ui: &Ui,
    child: impl IntoElement,
) -> gpui::Div {
    theme::beam_ring(id, on, radius, ui.beam(), child)
}

/// The one "selected" look (§3.2): the neutral control surface, the strong text and a check, so
/// the state is not carried by colour alone. Brand violet is never a fill.
fn marked(label: &str, selected: bool) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(len(tokens::S1))
        .when(selected, |line| line.child("✓"))
        .child(label.to_owned())
}

/// One segment of a segmented control (`.home .segmented button`): the selected look when chosen.
fn segment(choice: &Choice, ui: &Ui, cx: &mut App) -> gpui::Div {
    let (bg, fg) = if choice.selected {
        (Some(tokens::SURF_CONTROL), tokens::TEXT)
    } else {
        (None, tokens::TEXT_2)
    };
    let body = div()
        .px(len(tokens::S3))
        .py(len(metrics::SEGMENT_PY))
        .rounded(len(tokens::R_CONTROL))
        .text_size(text_len(tokens::T_SM))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(fg))
        .whitespace_nowrap()
        .child(marked(&choice.label, choice.selected));
    let body = match bg {
        Some(bg) => body.bg(color(bg)),
        None => body.hover_pointer(|style| style.text_color(color(tokens::TEXT))),
    };
    ringed(
        &choice.id,
        tokens::R_CONTROL,
        ui,
        control(
            &choice.id,
            &choice.label,
            body,
            choice.selected,
            true,
            ui,
            cx,
        ),
    )
}

/// A row of segments in the segmented box (`.segmented`, `.lib-menus`).
fn segmented(choices: &[Choice], label: &'static str, ui: &Ui, cx: &mut App) -> gpui::Div {
    // Its segments wrap inside the box when the row is narrower than they are (a phone's
    // Sort: four choices), rather than running off the screen.
    let mut group = div()
        .flex()
        .flex_wrap()
        .flex_initial()
        .min_w_0()
        .items_center()
        .gap(len(tokens::S1))
        .p(len(tokens::S1))
        .rounded(len(tokens::R_PANEL))
        .bg(color(tokens::SURF_INSET))
        .border_1()
        .border_color(color(tokens::GLASS_BORDER));
    for choice in choices {
        group = group.child(segment(choice, ui, cx));
    }
    div()
        .flex()
        .items_center()
        .max_w_full()
        .min_w_0()
        .gap(len(tokens::S2))
        .child(
            div()
                .flex_none()
                .text_size(text_len(tokens::T_XS))
                .text_color(color(tokens::TEXT_3))
                .child(label),
        )
        .child(group)
}

/// A genre chip (`.lib-chip`): the selected look when chosen.
fn chip(choice: &Choice, ui: &Ui, cx: &mut App) -> gpui::Div {
    let body = div()
        .flex()
        .items_center()
        .gap(len(tokens::S1))
        .px(len(tokens::S3))
        .py(len(tokens::S1))
        .rounded(len(tokens::R_PILL))
        .border_1()
        .text_size(text_len(tokens::T_SM))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .child(marked(&choice.label, choice.selected));
    let body = if choice.selected {
        body.bg(color(tokens::SURF_CONTROL))
            .border_color(color(tokens::LINE_3))
            .text_color(color(tokens::TEXT))
    } else {
        body.border_color(color(tokens::LINE_2))
            .text_color(color(tokens::TEXT_2))
            .hover_pointer(|style| style.text_color(color(tokens::TEXT)))
    };
    ringed(
        &choice.id,
        tokens::R_PILL.min(metrics::SEGMENT_RADIUS),
        ui,
        control(
            &choice.id,
            &choice.label,
            body,
            choice.selected,
            true,
            ui,
            cx,
        ),
    )
}

// --- the head ----------------------------------------------------------------------------------

/// The Search page's field (`library.search`); the Library has none (owner review 2026-11-26:
/// "filter library seems redundant when we have search at the top": the strip's search, ⌘K,
/// ranks the games and its "See all results" opens this page). Its own key context (`PhotonText`) keeps the arrows that
/// move the caret from the frame's focus moves, and gives Escape to clearing the query.
fn search_field(library: &Library, ui: &Ui, cx: &mut App) -> gpui::Div {
    let changed = Rc::clone(&ui.actions.library_query);
    let clear = Rc::clone(&ui.actions.library_query);
    let label = "Search your library";
    // The kit's handle registry, by element id, as the frame's other controls: the focus map and
    // the model's focus requests reach the field by its id.
    let handle = Button::focus_handle_for(elements::LIBRARY_SEARCH, cx).tab_stop(true);
    let field = Input::new(elements::LIBRARY_SEARCH)
        .focus_handle(handle)
        .value(library.query.clone())
        .placeholder(label)
        .aria_label(label)
        .select_all_on_ctrl(super::CTRL_SELECTS_ALL)
        .on_text_change(move |text, window, cx| changed(text, window, cx));
    div()
        .key_context(super::TEXT_CONTEXT)
        .on_action(move |_: &super::ClearSearch, window, cx| clear("", window, cx))
        .flex_1()
        .min_w(len(metrics::SEARCH_MIN_W))
        .child(field)
}

/// The library's head (`.lib-head`): the search field (the Search page only), the count, the kind
/// filter and the sorts, then the genres and the chosen genre's chip. The kinds, sorts and genre
/// chips stay on the Library: the strip's search does not do their work.
fn head(library: &Library, ui: &Ui, cx: &mut App) -> gpui::Div {
    let count = library.count.map(|count| {
        div()
            .flex_none()
            .text_size(text_len(tokens::T_LG))
            .font_weight(FontWeight::MEDIUM)
            .text_color(color(tokens::TEXT_3))
            .child(if count == 1 {
                "1 app".to_owned()
            } else {
                format!("{count} apps")
            })
    });
    // One row while it fits; the sorts wrap under it in a narrow window.
    let mut first = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(len(tokens::S4))
        .when(library.search_page, |first| {
            first.child(search_field(library, ui, cx))
        })
        .children(count);
    if !library.kinds.is_empty() {
        first = first.child(segmented(&library.kinds, "Show", ui, cx));
    }
    if !library.sorts.is_empty() {
        first = first.child(segmented(&library.sorts, "Sort", ui, cx));
    }
    let mut out = div().flex().flex_col().gap(len(tokens::S3)).child(first);
    if !library.genres.is_empty() {
        let mut genres = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(len(tokens::S2))
            .child(
                div()
                    .text_size(text_len(tokens::T_XS))
                    .text_color(color(tokens::TEXT_3))
                    .child("Genre"),
            );
        for choice in &library.genres {
            genres = genres.child(chip(choice, ui, cx));
        }
        out = out.child(genres);
    }
    out
}

// --- tiles -------------------------------------------------------------------------------------

/// A tile's art: the cover over its gradient placeholder, the skeleton while it loads, or the
/// placeholder with the app's initials.
fn art(item: &AppRow, shown: Option<&super::TileArt>, width: f32) -> AnyElement {
    cover(
        &format!("library.app.{}", item.id),
        item.id,
        &item.name,
        shown,
        width,
        width * metrics::COVER_RATIO,
        // Home's glyph at Home's tile size, in proportion at another (the TV form's columns).
        metrics::RAIL_COVER_GLYPH * width / crate::model::grid::TILE_W,
        tokens::R_PANEL,
    )
}

/// Art in a `width` × `height` frame (absolutely placed at its parent's top left): the image over
/// the app's gradient placeholder, the skeleton while it loads, or the placeholder with the app's
/// initials (`glyph` points tall). `key` prefixes the frame's element ids (unique per place the
/// art is drawn).
#[allow(clippy::too_many_arguments)]
pub(super) fn cover(
    key: &str,
    id: uuid::Uuid,
    name: &str,
    shown: Option<&super::TileArt>,
    width: f32,
    height: f32,
    glyph: f32,
    radius: f32,
) -> AnyElement {
    let (from, to) = cover_gradient(id);
    let frame_id = SharedString::from(format!("{key}.cover"));
    let frame = move || {
        div()
            .id(frame_id.clone())
            .absolute()
            .top_0()
            .left_0()
            .w(len(width))
            .h(len(height))
            // The frame, its fill and the image are rounded themselves: `overflow_hidden` on a
            // parent clips to a rectangle in GPUI, not to its corners.
            .rounded(len(radius))
            .overflow_hidden()
    };
    let placeholder = || {
        frame()
            .bg(linear_gradient(
                COVER_GRADIENT_ANGLE,
                linear_color_stop(color(from), 0.0),
                linear_color_stop(color(to), 1.0),
            ))
            .flex()
            .items_center()
            .justify_center()
    };
    match shown {
        Some(super::TileArt::Image(image)) => placeholder()
            .child(
                img(ImageSource::Render(Arc::clone(image)))
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .rounded(len(radius))
                    .object_fit(ObjectFit::Cover),
            )
            .into_any_element(),
        // A pulse of the control surface; still when the system asks for reduced motion (gpui
        // draws a repeating animation's first frame then).
        Some(super::TileArt::Loading) => frame()
            .bg(color(tokens::SURF_CONTROL))
            .with_animation(
                SharedString::from(format!("{key}.skeleton")),
                Animation::new(theme::ms(tokens::GLINT))
                    .repeat()
                    .with_easing(gpui::pulsating_between(metrics::SKELETON_DIM, 1.0)),
                |frame, delta| frame.opacity(delta),
            )
            .into_any_element(),
        Some(super::TileArt::Placeholder) | None => placeholder()
            .child(
                div()
                    .text_size(text_len(glyph))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(tokens::COVER_GLYPH))
                    .child(cover_glyph(name)),
            )
            .into_any_element(),
    }
}

/// The heart in a tile's corner (`.tile-heart`): out of the Tab order (`F` on the focused tile is
/// its key), a press that does not open the tile. A favourited heart always shows; an empty one
/// is cover chrome (§3.2 Tile): hidden at rest, shown while the tile is hovered or `lit` (it has
/// the focus ring).
fn heart(item: &AppRow, lit: bool, ui: &Ui, cx: &mut App) -> gpui::Stateful<gpui::Div> {
    let id = SharedString::from(elements::app_favourite(item.id));
    let label = if item.favourite {
        format!("Remove {} from favourites", item.name)
    } else {
        format!("Add {} to favourites", item.name)
    };
    let props = AriaProps::with_role(AriaRole::Button)
        .maybe_state(item.favourite, AriaState::Pressed(true));
    cx.register_accessible(AccessibilityNode {
        element_id: id.clone().into(),
        label: label.clone().into(),
        props: props.clone(),
    });
    let activate = Rc::clone(&ui.actions.activate);
    let click_id = id.clone();
    let glyph = div()
        .size(len(metrics::TILE_PLAY_GLYPH))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        // The glass tint without the blur, as the caption chip (README, "Glass": tile chrome).
        .bg(color(tokens::GLASS_STRONG))
        .border_1()
        .border_color(color(tokens::GLASS_BORDER))
        .text_size(text_len(tokens::T_BASE))
        .text_color(color(if item.favourite {
            tokens::COVER_ROSE_A
        } else {
            tokens::TEXT_2
        }))
        .child(if item.favourite { "♥" } else { "♡" });
    let button = div()
        .id(id.clone())
        .absolute()
        .top(len(metrics::TILE_CHROME_INSET))
        .right(len(metrics::TILE_CHROME_INSET))
        .cursor_pointer()
        .when(!item.favourite, |button| {
            button
                .opacity(if lit { metrics::HEART_OFF_OPACITY } else { 0.0 })
                .group_hover(TILE_GROUP, |style| {
                    style.opacity(metrics::HEART_OFF_OPACITY)
                })
        })
        .hover_pointer(|style| style.opacity(1.0))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            activate(&click_id, window, cx);
        })
        .child(glyph);
    apply_native_accessibility(button, label, &props).accessibility_id(id)
}

/// The Play disc centred on a cover (`.lib-tile-play`; owner review 2026-11-25: hovering the art
/// offers Play, which goes straight into the game). Shown on hover of the tile's `group` and while
/// the tile has the focus ring; out of the Tab order (`P` or ⌘Return on the focused tile is its
/// key). A press launches and does not open the tile.
pub(super) fn cover_play(
    id: String,
    name: &str,
    group: &'static str,
    (width, height): (f32, f32),
    lit: bool,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    let id = SharedString::from(id);
    let label = format!("Play {name}");
    let props = AriaProps::with_role(AriaRole::Button);
    cx.register_accessible(AccessibilityNode {
        element_id: id.clone().into(),
        label: label.clone().into(),
        props: props.clone(),
    });
    let activate = Rc::clone(&ui.actions.activate);
    let click_id = id.clone();
    let size = metrics::TILE_PLAY_SIZE;
    let button = div()
        .id(id.clone())
        .absolute()
        .top(len(theme::centred_at(height, metrics::TILE_PLAY_AT, size)))
        .left(len(theme::centred(width, size)))
        .size(len(size))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        // The tile's Play wears Play's own neutral pair (delta 7).
        .bg(color(tokens::PLAY_FILL))
        .text_color(color(tokens::PLAY_INK))
        .text_size(text_len(tokens::T_LG))
        .elevation_md()
        .cursor_pointer()
        .opacity(if lit { 1.0 } else { 0.0 })
        .group_hover(group, |style| style.opacity(1.0))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            activate(&click_id, window, cx);
        })
        .child("▶");
    apply_native_accessibility(button, label, &props).accessibility_id(id)
}

/// What sits on a cover besides Play (owner review 2026-11-25: the art carries its own title, so
/// the name is not drawn at rest): the inner hairline (§1.2), and on hover or focus the name and
/// one short line on a scrim rising from the cover's bottom edge. A placeholder (no art) always
/// shows the name: its initials alone do not say which game it is. Drawn dark in every theme:
/// it is text over art, as on the stage. Nothing moves: all of it is laid over the cover.
pub(super) fn cover_caption(
    group: &'static str,
    (width, height): (f32, f32),
    name: &str,
    meta: Option<String>,
    shown: Option<&super::TileArt>,
    lit: bool,
    ui: &Ui,
) -> [gpui::Div; 2] {
    let always = !matches!(
        shown,
        Some(super::TileArt::Image(_) | super::TileArt::Loading)
    );
    let hairline = div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .rounded(len(tokens::R_LG))
        .border_1()
        .border_color(color(tokens::LINE_FAINT));
    let caption = theme::dark_surface(|| {
        let text = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .line_clamp(2)
                    .line_height(text_len(tokens::T_SM_LINE))
                    .text_size(text_len(tokens::T_SM))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color(tokens::TEXT))
                    .child(name.to_owned()),
            )
            .children(meta.map(|meta| {
                div()
                    .truncate()
                    .line_height(text_len(tokens::T_XS_LINE))
                    .text_size(text_len(tokens::T_XS))
                    .child(theme::mixed(
                        meta,
                        ui.form.monospace_family(),
                        tokens::TEXT_2,
                        FontWeight::NORMAL,
                    ))
            }));
        div()
            .absolute()
            .left_0()
            .bottom_0()
            .w(len(width))
            .h(len((height * tokens::TILE_SCRIM_SHARE).round()))
            // The cover's bottom corners: the scrim is rounded with it.
            .rounded_b(len(tokens::R_PANEL))
            .px(len(tokens::S3))
            .pb(len(tokens::S3))
            .flex()
            .flex_col()
            .justify_end()
            .bg(linear_gradient(
                0.0,
                linear_color_stop(color(tokens::STAGE_SCRIM), 0.0),
                linear_color_stop(theme::clear(tokens::STAGE_SCRIM), 1.0),
            ))
            .opacity(if always || lit { 1.0 } else { 0.0 })
            .group_hover(group, |style| style.opacity(1.0))
            .child(text)
    });
    [hairline, caption]
}

/// A tile's keys besides Return and Space (which open its page): `F` toggles the favourite, `P`
/// or ⌘Return plays.
pub(super) fn tile_keys(
    ui: &Ui,
    favourite: Option<String>,
    launch: Option<String>,
) -> impl Fn(&gpui::KeyDownEvent, &mut gpui::Window, &mut App) + 'static {
    let activate = Rc::clone(&ui.actions.activate);
    move |event: &gpui::KeyDownEvent, window: &mut gpui::Window, cx: &mut App| {
        let keystroke = &event.keystroke;
        let modifiers = &keystroke.modifiers;
        let target = match keystroke.key.as_str() {
            "enter" if modifiers.platform && !modifiers.control => launch.as_ref(),
            _ if modifiers.platform || modifiers.control => return,
            "f" => favourite.as_ref(),
            "p" => launch.as_ref(),
            _ => return,
        };
        let Some(target) = target else {
            return;
        };
        activate(target, window, cx);
        cx.stop_propagation();
    }
}

/// Whether a pointer can hover the tiles (macOS's desktop form): only then is a tile's Play drawn
/// at rest, invisible until hovered. A touch or TV form (iOS, iPadOS, tvOS, Couch mode) draws it
/// only on the focused tile, so a tap on a bare cover never lands on an unseen Play.
pub(super) fn hover_capable(ui: &Ui) -> bool {
    ui.form.is_desktop()
}

/// The library's hover group: a tile's chrome shows while the pointer is over it.
const TILE_GROUP: &str = "library-tile";

/// One tile (§3.2 Tile, delta 6, owner review 2026-11-25): the unframed 2:3 cover with its
/// hairline and heart; on hover or focus Play in the centre and the name on a bottom scrim. The
/// tile itself is the one Tab stop: Return (or a click anywhere but Play and the heart) opens the
/// game's page, `F` toggles the favourite, `P` or ⌘Return plays.
fn tile(item: &AppRow, layout: &Layout, can_launch: bool, ui: &Ui, cx: &mut App) -> gpui::Div {
    let open = elements::app_open(item.id);
    let focused = ui.ring.shows_on(&open);
    // On the TV layout the focused tile grows toward the viewer (§4, `focus-scale-tv`), its place
    // in the row kept (`lifted`).
    let (grow_x, grow_y) = if focused {
        crate::design::focus_growth(theme::layout().tv, layout.tile_width, layout.tile_height)
    } else {
        (0.0, 0.0)
    };
    let width = layout.tile_width + 2.0 * grow_x;
    let art_h = layout.tile_height + 2.0 * grow_y;
    let shown = ui.art.get(&item.id);
    let [hairline, caption] = cover_caption(
        TILE_GROUP,
        (width, art_h),
        &item.name,
        item.meta.clone(),
        shown,
        focused,
        ui,
    );
    let mut body = div()
        .group(TILE_GROUP)
        .relative()
        .w(len(width))
        .h(len(art_h))
        .rounded(len(tokens::R_LG))
        .overflow_hidden()
        .child(art(item, shown, width))
        .child(hairline)
        .child(caption)
        .child(heart(item, focused, ui, cx));
    if can_launch && (focused || hover_capable(ui)) {
        body = body.child(cover_play(
            elements::app_launch(item.id),
            &item.name,
            TILE_GROUP,
            (width, art_h),
            focused,
            ui,
            cx,
        ));
    }
    let keys = tile_keys(
        ui,
        Some(elements::app_favourite(item.id)),
        can_launch.then(|| elements::app_launch(item.id)),
    );
    let control = control(&open, &item.name, body, false, true, ui, cx).on_key_down(keys);
    lifted((grow_x, grow_y), ringed(&open, tokens::R_LG, ui, control))
}

/// A tile grown by `growth` on each side (`design::focus_growth`), drawn over the same place in
/// its row: the growth taken back by as much negative margin. Unchanged when it has not grown.
pub(super) fn lifted(growth: (f32, f32), tile: gpui::Div) -> gpui::Div {
    let (x, y) = growth;
    if x == 0.0 && y == 0.0 {
        return tile;
    }
    div().flex_none().mx(-len(x)).my(-len(y)).child(tile)
}

/// A source heading (`.src-head`): its title, the count as a pill, and the line beside it, in a
/// row `height` tall (its own height and the room under it, `grid::heading_room`).
fn source_heading(title: &str, sub: &str, count: usize, height: f32) -> gpui::Div {
    div()
        .h(len(height))
        .pt(len(tokens::S5))
        .pb(len(height - crate::model::grid::SOURCE_HEAD))
        .flex()
        .items_center()
        .gap(len(tokens::S3))
        .child(
            div()
                .text_size(text_len(tokens::T_H3))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(tokens::TEXT))
                .child(title.to_owned()),
        )
        .child(
            div()
                .px(len(tokens::S2))
                .py(px(1.0))
                .rounded(len(tokens::R_PILL))
                .bg(color(tokens::INK_3))
                .border_1()
                .border_color(color(tokens::LINE))
                .text_size(text_len(tokens::T_SM))
                .text_color(color(tokens::TEXT_3))
                .child(count.to_string()),
        )
        .child(
            div()
                .text_size(text_len(tokens::T_SM))
                .text_color(color(tokens::TEXT_3))
                .child(sub.to_owned()),
        )
}

/// A letter heading inside A–Z (`.lib-letter-h`), in a row `height` tall (as
/// [`source_heading`]).
fn letter_heading(letter: char, count: usize, height: f32) -> gpui::Div {
    div()
        .h(len(height))
        .pb(len(height - crate::model::grid::LETTER_HEAD))
        .flex()
        .items_center()
        .gap(len(tokens::S2))
        .child(
            div()
                .text_size(text_len(tokens::T_LG))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(tokens::TEXT))
                .child(letter.to_string()),
        )
        .child(
            div()
                .text_size(text_len(tokens::T_SM))
                .text_color(color(tokens::TEXT_3))
                .child(count.to_string()),
        )
}

/// The windowed grid: a spacer for the rows above, the rows near the viewport, a spacer for the
/// rows below.
fn grid(library: &Library, frame: &GridFrame, ui: &Ui, cx: &mut App) -> gpui::Stateful<gpui::Div> {
    let layout = &frame.layout;
    let rows = &layout.rows[frame.rows.clone()];
    let above = rows.first().map_or(0.0, |(y, _, _)| *y);
    let below_from = rows.last().map_or(0.0, |(y, h, row)| {
        y + h
            + if matches!(row, Row::Tiles(_)) {
                layout.gap
            } else {
                0.0
            }
    });
    let list = div()
        .id("library")
        .track_scroll(&ui.focus.library_scroll)
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_y_scroll()
        .child(div().flex_none().h(len(above)));
    // On the TV layout, room round the grid for the ring of a tile at its edge (and the focused
    // tile's growth): the first column's ring was cut by the container's left edge.
    let mut list = theme::with_ring_room(list);
    for (_, height, row) in rows {
        match row {
            // The row's height is the heading's and the room under it for a focused tile's
            // ring (`grid::heading_room`): the words keep their place, the room pads the foot.
            Row::Heading(index) => match library.blocks.get(*index) {
                Some(Block::Source {
                    title, sub, count, ..
                }) => list = list.child(source_heading(title, sub, *count, *height)),
                Some(Block::Letter { letter, count }) => {
                    list = list.child(letter_heading(*letter, *count, *height));
                }
                _ => {}
            },
            Row::Tiles(items) => {
                let mut line = div()
                    .flex_none()
                    .flex()
                    .gap(len(layout.gap))
                    .h(len(layout.tile_height))
                    .mb(len(layout.gap));
                for item in &library.items[items.clone()] {
                    line = line.child(tile(item, layout, library.can_launch, ui, cx));
                }
                list = list.child(line);
            }
        }
    }
    list.child(
        div()
            .flex_none()
            .h(len((layout.height - below_from).max(0.0))),
    )
}

/// The A–Z index (`.lib-index`): a column at the grid's right, the section on screen lit; a
/// letter with no section is disabled.
fn index(library: &Library, frame: &GridFrame, ui: &Ui, cx: &mut App) -> gpui::Div {
    let current = frame.current_letter(&library.blocks);
    let mut column = div()
        .id("library.index")
        .w(len(INDEX_W))
        .flex_none()
        .flex()
        .flex_col()
        .justify_center()
        .items_center()
        .gap(px(1.0));
    for letter in &library.letters {
        let id = elements::index_letter(letter.letter);
        let lit = current == Some(letter.letter);
        let text = if !letter.present {
            tokens::TEXT_4
        } else if lit {
            tokens::TEXT
        } else {
            tokens::TEXT_3
        };
        let body = div()
            .w(len(metrics::KEYCAP_W))
            .min_h(len(metrics::KEYCAP_H))
            .flex()
            .items_center()
            .justify_center()
            .rounded(len(tokens::R_CONTROL))
            .text_size(text_len(tokens::T_XS))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color(text))
            .when(lit, |body| body.bg(color(tokens::SURF_CONTROL)))
            .when(letter.present && !lit, |body| {
                body.hover_pointer(|style| {
                    style
                        .bg(color(tokens::SURF_CONTROL))
                        .text_color(color(tokens::TEXT))
                })
            })
            .child(letter.letter.to_string());
        let label = format!("Jump to {}", letter.letter);
        column = column.child(ringed(
            &id,
            tokens::R_CONTROL,
            ui,
            control(&id, &label, body, lit, letter.present, ui, cx),
        ));
    }
    div().flex().child(column)
}

/// An empty state for a filter or a search, with the button that undoes it.
fn empty(state: &Empty, ui: &Ui, cx: &mut App) -> gpui::Div {
    let mut body = div()
        .flex()
        .flex_col()
        .items_center()
        .gap(len(tokens::S3))
        .py(len(tokens::S9))
        .child(
            div()
                .text_size(text_len(tokens::T_H3))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(tokens::TEXT))
                .child(state.title.clone()),
        )
        .child(
            div()
                .text_size(text_len(tokens::T_BASE))
                .text_color(color(tokens::TEXT_3))
                .child(state.body.clone()),
        );
    if let Some(action) = &state.action {
        body = body.child(super::kit::button(
            super::kit::Plain::new(elements::LIBRARY_EMPTY_ACTION),
            action.clone(),
            quasar_client_core::ui::Tone::Secondary,
            ui,
            cx,
        ));
    }
    div().flex().justify_center().child(body)
}

/// The library page (and the search page): notices, the head, then the grid and its index, or
/// what stands for them (loading, an empty catalogue, nothing matching).
pub fn library_page(library: &Library, ui: &Ui, cx: &mut App) -> AnyElement {
    library_column(library, true, ui, cx).into_any_element()
}

/// The library page's column (notices, the head, the grid), for a frame that wraps it.
pub fn library_column_of(library: &Library, ui: &Ui, cx: &mut App) -> gpui::Div {
    library_column(library, true, ui, cx)
}

/// The library half folded (`LibraryFold::Across`, `Beside`): its head, the controls (the
/// search field, the count, the kind filter, the sorts, the genres; none while the catalogue is
/// loading or failed), for the frame to place on its side of the fold band.
pub fn folded_head(library: &Library, ui: &Ui, cx: &mut App) -> Option<gpui::Div> {
    library.status.is_none().then(|| head(library, ui, cx))
}

/// The library half folded: the rest of the page (notices, the grid and its index, or what
/// stands for them), for the frame to place on the other side of the fold band.
pub fn folded_grid(library: &Library, ui: &Ui, cx: &mut App) -> gpui::Div {
    library_column(library, false, ui, cx)
}

/// The page's column: notices, the head (`with_head`), then the grid and its index, or what
/// stands for them.
fn library_column(library: &Library, with_head: bool, ui: &Ui, cx: &mut App) -> gpui::Div {
    let mut page = div()
        .size_full()
        .flex()
        .flex_col()
        .gap(len(tokens::S4))
        .children(
            library
                .cannot_play
                .clone()
                .map(|message| warning("cannot-play", CANNOT_PLAY_TITLE, message, None, ui, cx)),
        )
        .children(
            library
                .notice
                .clone()
                .map(|message| super::problem("library-notice", message)),
        );
    if let Some(status) = &library.status {
        return page.child(EmptyState::new(status.clone()));
    }
    if with_head {
        page = page.child(head(library, ui, cx));
    }
    if let Some(state) = &library.empty {
        return page.child(empty(state, ui, cx));
    }
    let owned;
    let frame = match ui.art.grid_frame.as_ref() {
        Some((cached_lib, frame)) if std::ptr::eq(cached_lib.as_ref(), library) => frame.as_ref(),
        _ => {
            owned = GridFrame::of(library, &ui.focus.library_scroll);
            &owned
        }
    };
    let mut body = div()
        .flex_1()
        .min_h_0()
        .flex()
        .child(grid(library, frame, ui, cx));
    if !library.letters.is_empty() {
        body = body.child(index(library, frame, ui, cx));
    }
    page.child(body)
}

// --- the palette -------------------------------------------------------------------------------

/// The palette's Play key, in its footer and on the selected game's row. Nothing where chords are
/// not shown (`keys::show_chords`): a controller's X plays there.
pub fn palette_play_hint() -> &'static str {
    if !crate::platform::keys::chords_shown() {
        return "";
    }
    crate::chord_text!("{} play", PalettePlay)
}

/// The ⌘K palette (`CommandPalette`): a scrim over the frame, the panel at the top with its field,
/// the results by group with one row selected, and the keys it takes. Its own key context
/// (`PhotonPalette`) takes the arrows, Return and Escape before the frame does; a click outside
/// the panel closes it.
pub fn palette(palette: &Palette, ui: &Ui, cx: &mut App) -> AnyElement {
    let changed = Rc::clone(&ui.actions.palette_query);
    let command = &ui.actions.palette;
    let handle = Button::focus_handle_for(elements::PALETTE_SEARCH, cx).tab_stop(true);
    let field = Input::new(elements::PALETTE_SEARCH)
        .focus_handle(handle)
        .value(palette.query.clone())
        .placeholder("Search games and pages")
        .aria_label("Search games and pages")
        .select_all_on_ctrl(super::CTRL_SELECTS_ALL)
        .on_text_change(move |text, window, cx| changed(text, window, cx));
    // The results scroll inside the panel (its height is capped to the window); the selected
    // row is scrolled into view when the selection moves. `child` counts the list's children
    // (group titles and rows), as the scroll handle does.
    let mut list = div()
        .id("palette-results")
        .track_scroll(&ui.focus.palette_scroll)
        .overflow_y_scroll()
        .min_h_0()
        .flex_shrink(1.0)
        .flex()
        .flex_col()
        .gap(px(2.0))
        .py(len(tokens::S2))
        .border_t_1()
        .border_color(color(tokens::LINE));
    let mut index = 0;
    let mut child = 0;
    let mut selected_child = None;
    for group in &palette.groups {
        let title_child = child;
        child += 1;
        list = list.child(
            div()
                .px(len(tokens::S4))
                .pt(len(tokens::S2))
                .pb(len(tokens::S1))
                .text_size(text_len(tokens::T_XS))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(tokens::TEXT_3))
                .child(group.title.to_uppercase()),
        );
        for (in_group, row) in group.items.iter().enumerate() {
            if row.selected {
                // The first row of a group brings its title into view with it.
                selected_child = Some(if in_group == 0 { title_child } else { child });
            }
            child += 1;
            let id = elements::palette_item(index);
            // The active row carries the beam while the keyboard or a controller drives the
            // palette (council round 3: a tint alone did not read as focus); under the pointer
            // the tint marks it instead. The tint stays the hover look either way. One ring: only
            // while focus is in the palette's field (or on this row), and never under the
            // on-screen keyboard, whose key holds the ring then.
            let beamed = row.selected
                && ui.ring.visible
                && ui.keyboard.is_none()
                && ui
                    .ring
                    .focused
                    .as_deref()
                    .is_some_and(|focused| elements::rings_for(&id, focused));
            let body = div()
                .px(len(tokens::S3))
                .py(len(tokens::S2))
                .rounded(len(tokens::R_CONTROL))
                .flex()
                .items_center()
                .gap(len(tokens::S3))
                .when(row.selected && !beamed, |row| {
                    row.bg(color(tokens::SURF_CONTROL))
                })
                .hover_pointer(|style| style.bg(color(tokens::GLASS_CONTROL)))
                // A game's 32 × 48 cover (§3.2): its art when loaded, else the placeholder.
                .children(row.app_id.map(|app_id| {
                    div()
                        .relative()
                        .flex_none()
                        .w(len(metrics::PALETTE_COVER_W))
                        .h(len(metrics::PALETTE_COVER_H))
                        .rounded(len(tokens::R_CONTROL))
                        .overflow_hidden()
                        .child(cover(
                            &format!("palette.item.{index}"),
                            app_id,
                            &row.label,
                            ui.art.get(&app_id),
                            metrics::PALETTE_COVER_W,
                            metrics::PALETTE_COVER_H,
                            metrics::PALETTE_COVER_GLYPH,
                            tokens::R_CONTROL,
                        ))
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(text_len(tokens::T_BASE))
                        .text_color(color(tokens::TEXT))
                        .child(row.label.clone()),
                )
                .children(row.source.clone().map(|source| {
                    div()
                        .flex_none()
                        .text_size(text_len(tokens::T_SM))
                        .text_color(color(tokens::TEXT_3))
                        .child(source)
                }))
                .children(row.meta.clone().map(|meta| {
                    div()
                        .flex_none()
                        .text_size(text_len(tokens::T_SM))
                        .text_color(color(tokens::TEXT_3))
                        .child(meta)
                }))
                // The selected game's hint key (§3.2 Palette): ⌘Return plays it.
                .when(row.selected && row.app_id.is_some(), |body| {
                    body.child(
                        div()
                            .flex_none()
                            .text_size(len(tokens::T_XS))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(tokens::TEXT_2))
                            .child(palette_play_hint()),
                    )
                });
            let body = div().mx(len(tokens::S2)).flex().flex_col().child(ringed_on(
                &id,
                beamed,
                tokens::R_CONTROL,
                ui,
                body,
            ));
            list = list.child(control(&id, &row.label, body, row.selected, true, ui, cx));
            index += 1;
        }
    }
    let foot = div()
        .flex()
        .gap(len(tokens::S4))
        .px(len(tokens::S4))
        .py(len(tokens::S2))
        .border_t_1()
        .border_color(color(tokens::LINE))
        .text_size(text_len(tokens::T_XS))
        .text_color(color(tokens::TEXT_3))
        .child("↑↓ navigate")
        .child("↵ open")
        .child(palette_play_hint())
        .child("esc close");
    // A fresh opening or a new query starts at the top; a key's or a pad's move scrolls the
    // selected row into view. Nothing else scrolls it (a hover, a click, the wheel's own scroll
    // stays where the person put it).
    let mut shown = ui.focus.palette_shown.borrow_mut();
    let fresh = shown
        .as_ref()
        .is_none_or(|(query, _)| *query != palette.query);
    let moved = shown
        .as_ref()
        .is_some_and(|(_, moves)| *moves != palette.moves);
    if fresh {
        ui.focus
            .palette_scroll
            .set_offset(gpui::point(px(0.0), px(0.0)));
    } else if moved {
        if let Some(child) = selected_child {
            ui.focus.palette_scroll.scroll_to_item(child);
        }
    }
    *shown = Some((palette.query.clone(), palette.moves));
    drop(shown);
    // The field and the keys stay; the results take what is left of the window and scroll.
    let content = div()
        .relative()
        .flex()
        .flex_col()
        .min_h_0()
        .flex_shrink(1.0)
        .child(div().flex_none().p(len(tokens::S3)).child(field))
        .child(list)
        .child(foot.flex_none());
    let (up, down, run, play, close, toggle) = (
        Rc::clone(command),
        Rc::clone(command),
        Rc::clone(command),
        Rc::clone(command),
        Rc::clone(command),
        Rc::clone(command),
    );
    let outside = Rc::clone(command);
    let safe = ui.chrome.safe_area;
    let side = len(theme::page_pad(ui.form));
    // Under the status bar, and over the keyboard (on iOS the safe area's bottom carries its
    // inset), so no result is drawn under it. On the desktop both insets are zero.
    let top = len(metrics::PALETTE_TOP).max(safe.top + len(tokens::S4));
    // The panel's column: centred, the panel's top and a margin under it, so the panel never
    // outgrows its pane; the page's side padding round a panel narrower than `palette-w` (a
    // phone): the panel takes what is left (`max_w_full`) and never meets the screen's edges.
    let edges = (
        top,
        len(tokens::S7) + safe.bottom,
        side + safe.left,
        side + safe.right,
    );
    fn column<E: Styled>(
        pane: E,
        (top, bottom, left, right): (gpui::Pixels, gpui::Pixels, gpui::Pixels, gpui::Pixels),
    ) -> E {
        pane.flex()
            .justify_center()
            .items_start()
            .pt(top)
            .pb(bottom)
            .pl(left)
            .pr(right)
    }
    // Half folded, the panel keeps to one pane so it never straddles the band (as the Account
    // page's dialogs do): above it on a table, after it book-wise (the strip's search side). The
    // scrim still covers the whole window.
    let fold = &ui.chrome.fold;
    let pane = if let Some((fold_top, _)) = fold.across_band() {
        Some(
            column(div(), edges)
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(fold_top as f32))
                .pb(len(tokens::S4)),
        )
    } else {
        fold.upright_band().map(|(_, fold_right)| {
            column(div(), edges)
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(fold_right as f32))
                .right_0()
                .pl(len(tokens::S4))
        })
    };
    let scrim = div()
        .id("palette-scrim")
        .key_context(super::PALETTE_CONTEXT)
        .on_action(move |_: &super::PaletteUp, window, cx| {
            up(super::PaletteCommand::Up, window, cx)
        })
        .on_action(move |_: &super::PaletteDown, window, cx| {
            down(super::PaletteCommand::Down, window, cx)
        })
        .on_action(move |_: &super::PaletteRun, window, cx| {
            run(super::PaletteCommand::Run, window, cx)
        })
        .on_action(move |_: &super::PalettePlay, window, cx| {
            play(super::PaletteCommand::Play, window, cx)
        })
        .on_action(move |_: &super::PaletteClose, window, cx| {
            close(super::PaletteCommand::Close, window, cx)
        })
        .on_action(move |_: &super::TogglePalette, window, cx| {
            toggle(super::PaletteCommand::Close, window, cx)
        })
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        // Modal: no pointer reaches the frame behind it.
        .occlude()
        .bg(color(tokens::MODAL_SCRIM))
        .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
            outside(super::PaletteCommand::Close, window, cx)
        });
    match pane {
        Some(pane) => scrim.child(pane.child(arriving(content))),
        // The window is the pane: the scrim is the column.
        None => column(scrim, edges).child(arriving(content)),
    }
    .into_any_element()
}

/// The palette's panel and its entrance (owner review 2026-11-25: it should feel fluid). The
/// panel is glass (`theme::glass_faded`, level Surface, `r-feature` corners) laid under
/// `content`. It lights up and settles down from the strip's search field, `palette-rise` points
/// over `dur-palette` on `photon-out` (§1.5: opacity plus a short travel, no overshoot): the glass
/// fades through `glass_faded`, whose blur GPUI's `opacity` would not reach, and the content with
/// it. The first frame already draws it a third lit, so the palette is on screen within one frame
/// of ⌘K. Under Reduce Motion it is simply there. Each opening is a new element, so the entrance
/// runs every time it opens.
fn arriving(content: gpui::Div) -> AnyElement {
    let radii = gpui::Corners::all(len(tokens::R_FEATURE));
    let first = metrics::PALETTE_FIRST_LIGHT;
    let light = move |t: f32| first + (1.0 - first) * t;
    let rise = metrics::PALETTE_RISE;
    let entrance = || Animation::new(theme::ms(tokens::DUR_PALETTE)).with_easing(theme::ease_out());
    let reduced = theme::motion_reduced();
    let backdrop = div().absolute().top_0().left_0().size_full();
    let backdrop = if reduced {
        backdrop
            .child(theme::glass(theme::GlassLevel::Surface, radii).size_full())
            .into_any_element()
    } else {
        backdrop
            .with_animation("palette.glass", entrance(), move |host, t| {
                host.child(
                    theme::glass_faded(theme::GlassLevel::Surface, radii, light(t)).size_full(),
                )
            })
            .into_any_element()
    };
    let content = if reduced {
        content.into_any_element()
    } else {
        content
            .with_animation("palette.content", entrance(), move |content, t| {
                content.opacity(light(t))
            })
            .into_any_element()
    };
    let panel = div()
        .id("palette")
        .relative()
        .w(len(metrics::PALETTE_W))
        .max_w_full()
        .max_h_full()
        .flex()
        .flex_col()
        .rounded(len(tokens::R_FEATURE))
        .elevation_lg()
        // A click inside the panel stays in it.
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(backdrop)
        .child(content);
    if reduced {
        return panel.into_any_element();
    }
    panel
        .with_animation("palette.enter", entrance(), move |panel, t| {
            panel.mt(len(-rise * (1.0 - t)))
        })
        .into_any_element()
}
