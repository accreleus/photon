//! Home's page as elements (U3): the hero band, then the rails, then the way to the library. A
//! child module of `screens`, like the library's view; a pure function of the [`Home`] props.
//! Every rule (what is featured, which rails show, their order and lines) is the model's
//! (`model::home`), and so is the geometry (`model::home::HomeLayout`, the rail sizes), so the
//! focus moves and the scroll requests agree with what is drawn.
//!
//! Each rail is windowed across: only the tiles in its viewport and one viewport's margin either
//! way are built, between two spacers, from where its scroll container laid out last (its
//! `ScrollHandle`, which the view reads for the art too).

use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    div, img, linear_color_stop, linear_gradient, prelude::*, px, Animation, AnimationExt as _,
    AnyElement, App, FontWeight, ImageSource, ObjectFit, SharedString,
};
use gpui_ui_kit::{ButtonVariant, EmptyState};

use super::library_view::{control, cover, ringed};
use super::{
    cover_gradient, play_view, problem, rail_index, ringed_button, warning, Featured, HeroPanel,
    Home, HomeTile, Rail, TileArt, Ui, CANNOT_PLAY_TITLE, COVER_GRADIENT_ANGLE,
};
use crate::elements;
use crate::model::home::{
    tile_left, tiles_near, track_width, Kicker, Tone, RAIL_HEAD_H, RAIL_PAD, SECTION_GAP,
    SKELETON_TILES, TILE_ART_H, TILE_GAP, TILE_W,
};
use crate::model::nav::Route;
use crate::screens::RailKind;
use crate::theme::PointerHover as _;
use crate::theme::{self, color, len, metrics, text_len, tokens};

/// Where a rail's viewport is now, from its scroll container's last layout: the left edge of
/// what is shown in track coordinates, and its width (0 before any layout).
pub fn rail_viewport(scroll: &gpui::ScrollHandle) -> (f32, f32) {
    // Inside the TV layout's ring room (`theme::with_ring_room`), which pads the track's ends.
    let width = theme::unscaled(scroll.bounds().size.width) - 2.0 * theme::ring_room();
    let left = (-theme::unscaled(scroll.offset().x) - RAIL_PAD).max(0.0);
    (left, width.max(0.0))
}

/// A kicker line (§1.4): the uppercase 600 eyebrow in `text-3` (status hues belong to status
/// components); a live one leads with its status dot.
fn kicker(kicker: &Kicker) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(len(tokens::S2))
        .min_w_0()
        .when(kicker.tone == Tone::Live, |line| {
            line.child(
                div()
                    .flex_none()
                    .size(len(metrics::DOT))
                    .rounded_full()
                    .bg(color(tokens::SUCCESS)),
            )
        })
        .child(theme::kicker(kicker.text.clone()).min_w_0().truncate())
}

/// A skeleton block: the control surface, pulsing (still under Reduce Motion: gpui draws a
/// repeating animation's first frame then).
pub(super) fn skeleton(key: impl Into<SharedString>, body: gpui::Div) -> AnyElement {
    body.bg(color(tokens::SURF_CONTROL))
        .with_animation(
            key.into(),
            Animation::new(theme::ms(tokens::GLINT))
                .repeat()
                .with_easing(gpui::pulsating_between(metrics::SKELETON_DIM, 1.0)),
            |body, delta| body.opacity(delta),
        )
        .into_any_element()
}

// --- the hero ------------------------------------------------------------------------------------

/// The hero's secondary button (Details): the glass pill beside Play, at Play's height and
/// radius, built as the frame's own controls are (an id, a label, the ring).
fn hero_secondary(
    id: &'static str,
    label: String,
    content: impl IntoElement,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Div {
    // What the stage lies over: the button keeps its text over a light page too.
    let page = theme::page_appearance();
    let body = div()
        .flex()
        .items_center()
        .justify_center()
        .gap(len(tokens::S2))
        .min_h(len(metrics::PLAY_H))
        .px(len(tokens::S5))
        .rounded(len(metrics::PLAY_RADIUS))
        .text_size(text_len(tokens::T_LG))
        .font_weight(FontWeight::MEDIUM)
        .bg(color(crate::design::stage_secondary_fill(page)))
        .border_1()
        .border_color(color(tokens::D_GLASS_LINE))
        .text_color(color(tokens::TEXT))
        .hover_pointer(move |style| style.bg(color(crate::design::stage_secondary_hover(page))))
        .child(content);
    ringed(
        id,
        metrics::PLAY_RADIUS,
        ui,
        control(id, &label, body, false, true, ui, cx),
    )
}

/// A stage's title slot (§3.2, "Hero / stage"): the game's logo when it has one that has loaded
/// and is large enough to read (`design::stage_logo_box`), the logo carrying the name as its
/// accessible label; else the name in `t-display`, which is also what stands there while the
/// logo loads or if it cannot be had. The slot is as tall as the logo box either way, so nothing
/// moves when the logo arrives.
pub(super) fn stage_title(
    id: &'static str,
    name: &str,
    has_logo: bool,
    logo: Option<&TileArt>,
    cx: &mut App,
) -> AnyElement {
    use gpui_ui_kit::accessibility::apply_native_accessibility;
    use gpui_ui_kit::{AccessibilityExt as _, AccessibilityNode, AriaProps, AriaRole};
    let slot = || div().flex().items_center().min_h(len(tokens::STAGE_LOGO_H));
    if let (true, Some(TileArt::Image(image))) = (has_logo, logo) {
        let size = image.size(0);
        if let Some((width, height)) =
            crate::design::stage_logo_box(size.width.0 as f32, size.height.0 as f32)
        {
            let props = AriaProps::with_role(AriaRole::Img);
            cx.register_accessible(AccessibilityNode {
                element_id: id.into(),
                label: name.to_owned().into(),
                props: props.clone(),
            });
            let logo = img(ImageSource::Render(Arc::clone(image)))
                .w(len(width))
                .h(len(height))
                .object_fit(ObjectFit::Contain);
            let labelled = apply_native_accessibility(
                div().id(id).flex_none().child(logo),
                name.to_owned(),
                &props,
            );
            return slot().child(labelled).into_any_element();
        }
    }
    slot()
        .child(theme::display_title(name.to_owned()))
        .into_any_element()
}

/// A stage (§1.2, §3.2): wide art bled to the window's top and sides, under the strip, lit from
/// the left by the 118° scrim and faded into the canvas at the bottom, with its block (kicker,
/// title, facts, actions) at the bottom left. `height` from `design::stage_height`.
pub(super) fn stage(
    id: &'static str,
    height: f32,
    art: AnyElement,
    block: impl IntoElement,
    ui: &Ui,
) -> gpui::Stateful<gpui::Div> {
    let fill = || div().absolute().top_0().left_0().size_full();
    let scrim = fill().bg(linear_gradient(
        tokens::PHOTON_ANGLE,
        linear_color_stop(color(tokens::STAGE_SCRIM), 0.0),
        linear_color_stop(theme::clear(tokens::STAGE_SCRIM), tokens::STAGE_SCRIM_STOP),
    ));
    // Behind the text block: the scrim rises from the bottom as well, so no bright band of the
    // art crosses the copy when the window is narrow and the 118° scrim has run out.
    let under_block = div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(len(tokens::STAGE_BLOCK_SCRIM_H))
        .bg(linear_gradient(
            0.0,
            linear_color_stop(color(tokens::STAGE_SCRIM), 0.0),
            linear_color_stop(theme::clear(tokens::STAGE_SCRIM), 1.0),
        ));
    // Into the page's canvas, light in the light theme: the stage is drawn dark in every theme,
    // the page under it is not.
    let fade = div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(len(tokens::STAGE_FADE))
        .bg(linear_gradient(
            0.0,
            linear_color_stop(theme::page_color(tokens::SURF_CANVAS), 0.0),
            linear_color_stop(theme::page_clear(tokens::SURF_CANVAS), 1.0),
        ));
    // The strip sits on the stage's top edge, clear: a short fade from the top keeps its labels
    // on a scrimmed side too (§1.2: text only on the scrim).
    let top = div()
        .absolute()
        .left_0()
        .right_0()
        .top_0()
        .h(len(tokens::STAGE_TOP_FADE))
        .bg(linear_gradient(
            metrics::DOWN,
            linear_color_stop(color(tokens::STAGE_TOP_SCRIM), 0.0),
            linear_color_stop(theme::clear(tokens::STAGE_TOP_SCRIM), 1.0),
        ));
    let (left, _) = super::page_inset(ui);
    div()
        .id(id)
        .relative()
        .flex_none()
        .w_full()
        .h(len(height))
        .overflow_hidden()
        .bg(color(tokens::SURF_CANVAS))
        .child(art)
        .child(scrim)
        .child(under_block)
        .child(top)
        .child(fade)
        .child(
            div()
                .absolute()
                .left(left)
                .bottom(len(tokens::S8))
                .w(len(tokens::STAGE_BLOCK_W))
                .max_w_full()
                .flex()
                .flex_col()
                .gap(len(tokens::S3))
                .child(block),
        )
}

/// A stage's art layer: the wide art across it, its shimmer while it loads, else the app's
/// gradient at the one angle.
pub(super) fn stage_art(
    art: Option<&TileArt>,
    app_id: uuid::Uuid,
    key: &'static str,
) -> AnyElement {
    let (from, to) = cover_gradient(app_id);
    let fill = || div().absolute().top_0().left_0().size_full();
    match art {
        Some(TileArt::Image(image)) => img(ImageSource::Render(Arc::clone(image)))
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
        Some(TileArt::Loading) => skeleton(key, fill()),
        Some(TileArt::Placeholder) | None => fill()
            .bg(linear_gradient(
                COVER_GRADIENT_ANGLE,
                linear_color_stop(color(from), 0.0),
                linear_color_stop(color(to), 1.0),
            ))
            .into_any_element(),
    }
}

/// Home's stage for the featured title: its wide art, the kicker, the logo or name, the action
/// line, Play and Details.
fn featured_hero(
    featured: &Featured,
    can_launch: bool,
    height: f32,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    let art = stage_art(ui.art.hero.as_ref(), featured.app_id, "home.hero.skeleton");
    let play_word = if featured.resume {
        crate::model::lifecycle::CONTINUE_PLAYING
    } else {
        "Play"
    };
    let mut buttons = div().flex().items_center().gap(len(tokens::S3));
    if can_launch {
        buttons = buttons.child(play_view::play(
            elements::HOME_HERO_LAUNCH,
            &format!("{play_word} {}", featured.name),
            play_word,
            true,
            false,
            ui,
            cx,
        ));
    }
    buttons = buttons.child(hero_secondary(
        elements::HOME_HERO_OPEN,
        format!("Details for {}", featured.name),
        "Details",
        ui,
        cx,
    ));
    let figures = ui.form.monospace_family();
    let block = div()
        .flex()
        .flex_col()
        .gap(len(tokens::S3))
        .child(kicker(&featured.kicker))
        .child(stage_title(
            "home.hero.title",
            &featured.name,
            featured.logo.is_some(),
            ui.art.logo.as_ref(),
            cx,
        ))
        .child(
            div()
                .text_size(text_len(tokens::T_LG))
                .truncate()
                .child(theme::mixed(
                    featured.action.clone(),
                    figures,
                    tokens::TEXT_2,
                    FontWeight::NORMAL,
                )),
        )
        .child(div().pt(len(tokens::S2)).child(buttons));
    stage("home.hero", height, art, block, ui)
}

/// No highlight to feature: the web client's hero copy, "Game on", on a stage of brand light.
fn welcome_hero(height: f32, ui: &Ui) -> gpui::Stateful<gpui::Div> {
    let headline =
        |text: &'static str, tone: u32| theme::display_title(text).text_color(color(tone));
    let art = div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .bg(linear_gradient(
            tokens::PHOTON_ANGLE,
            linear_color_stop(color(tokens::HOME_SWEEP_2), 0.0),
            linear_color_stop(color(tokens::HOME_SWEEP_1), 1.0),
        ))
        .into_any_element();
    let block = div()
        .flex()
        .flex_col()
        .child(headline("Game", tokens::TEXT))
        .child(headline("on", tokens::ACCENT_TEXT))
        .child(
            div()
                .pt(len(tokens::S5))
                .text_size(text_len(tokens::T_LG))
                .text_color(color(tokens::TEXT_2))
                .child("Launch anything from your hosts."),
        );
    stage("home.hero", height, art, block, ui)
}

/// The stage while Home's highlights load: its shape, shimmering.
fn loading_hero(height: f32) -> AnyElement {
    skeleton(
        "home.hero.loading",
        div().flex_none().w_full().h(len(height)),
    )
}

// --- the rails -----------------------------------------------------------------------------------

/// The one short line a rail tile shows under its name on hover or focus: a highlight's reason,
/// Jump back in's when and how long; nothing on Favourites and More like this.
fn tile_meta(kind: RailKind, tile: &HomeTile) -> Option<String> {
    match kind {
        RailKind::Highlights => tile.kicker.as_ref().map(|k| k.text.clone()),
        RailKind::Recent => (!tile.lines.is_empty()).then(|| tile.lines.join(" · ")),
        RailKind::Favourites | RailKind::Related => None,
    }
}

/// A rail's hover group: a tile's chrome shows while the pointer is over it.
const RAIL_GROUP: &str = "home-tile";

/// One rail tile (§3.2 Tile, owner review 2026-11-25): the unframed 2:3 cover with its hairline;
/// on hover or focus Play in the centre and the name (with one short line) on a bottom scrim. The
/// tile is its rail's focus stop: Return (or a click anywhere but Play) opens the game's page,
/// `P` or ⌘Return plays.
fn rail_tile(
    kind: RailKind,
    tile: &HomeTile,
    can_launch: bool,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Div {
    let id = elements::home_tile(kind, tile.app_id);
    let lit = ui.ring.shows_on(&id);
    // On the TV layout the focused tile grows toward the viewer, as a library tile does.
    let growth = if lit {
        crate::design::focus_growth(theme::layout().tv, TILE_W, TILE_ART_H)
    } else {
        (0.0, 0.0)
    };
    let (tile_w, art_h) = (TILE_W + 2.0 * growth.0, TILE_ART_H + 2.0 * growth.1);
    let shown = ui.art.get(&tile.app_id);
    let [hairline, caption] = super::library_view::cover_caption(
        RAIL_GROUP,
        (tile_w, art_h),
        &tile.name,
        tile_meta(kind, tile),
        shown,
        lit,
        ui,
    );
    let launch = can_launch.then(|| elements::home_tile_launch(kind, tile.app_id));
    let body = div()
        .group(RAIL_GROUP)
        .relative()
        .w(len(tile_w))
        .h(len(art_h))
        .rounded(len(tokens::R_LG))
        .overflow_hidden()
        .child(cover(
            &id,
            tile.app_id,
            &tile.name,
            shown,
            tile_w,
            art_h,
            metrics::RAIL_COVER_GLYPH,
            tokens::R_PANEL,
        ))
        .child(hairline)
        .child(caption)
        .children(
            launch
                .clone()
                .filter(|_| lit || super::library_view::hover_capable(ui))
                .map(|launch| {
                    super::library_view::cover_play(
                        launch,
                        &tile.name,
                        RAIL_GROUP,
                        (tile_w, art_h),
                        lit,
                        ui,
                        cx,
                    )
                }),
        );
    let label = match &tile.kicker {
        Some(k) => format!("{}, {}. Show details", tile.name, k.text),
        None => tile.name.clone(),
    };
    let keys = super::library_view::tile_keys(ui, None, launch);
    super::library_view::lifted(
        growth,
        ringed(
            &id,
            tokens::R_LG,
            ui,
            control(&id, &label, body, false, true, ui, cx).on_key_down(keys),
        ),
    )
}

/// A loading tile: the cover's shape alone, as a loaded tile has no name under it.
fn skeleton_tile(kind: RailKind, n: usize) -> gpui::Div {
    let key = format!("home.{}.skeleton.{n}", kind.id_part());
    div().w(len(TILE_W)).h(len(kind.tile_h())).child(skeleton(
        key,
        div()
            .w(len(TILE_W))
            .h(len(TILE_ART_H))
            .rounded(len(tokens::R_LG)),
    ))
}

/// A rail's heading: its title, and its count as a pill when it has one.
fn rail_heading(rail: &Rail) -> gpui::Div {
    div()
        .h(len(RAIL_HEAD_H))
        .flex()
        .items_center()
        .gap(len(tokens::S3))
        .child(
            div()
                .text_size(text_len(tokens::T_H3))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(tokens::TEXT))
                .child(rail.title.clone()),
        )
        .children(rail.count.map(|count| {
            div()
                .px(len(tokens::S2))
                .py(px(1.0))
                .rounded(len(tokens::R_PILL))
                .bg(color(tokens::INK_3))
                .border_1()
                .border_color(color(tokens::LINE))
                .text_size(text_len(tokens::T_SM))
                .text_color(color(tokens::TEXT_3))
                .child(count.to_string())
        }))
}

/// A rail: its heading over a track that scrolls across, windowed to the tiles near its viewport.
pub(super) fn rail(rail: &Rail, can_launch: bool, ui: &Ui, cx: &mut App) -> gpui::Div {
    let scroll = &ui.focus.home_rails[rail_index(rail.kind)];
    let mut track = div().flex().flex_none().px(px(RAIL_PAD)).py(px(RAIL_PAD));
    if rail.loading {
        for n in 0..SKELETON_TILES {
            track = track.child(
                skeleton_tile(rail.kind, n)
                    .when(n + 1 < SKELETON_TILES, |tile| tile.mr(len(TILE_GAP))),
            );
        }
    } else {
        let count = rail.tiles.len();
        let (left, width) = rail_viewport(scroll);
        let near = tiles_near(count, left, width);
        let before = tile_left(near.start);
        let after = if near.end > 0 {
            (track_width(count) - (tile_left(near.end - 1) + TILE_W)).max(0.0)
        } else {
            0.0
        };
        track = track.child(div().flex_none().w(len(before)));
        for index in near.clone() {
            let gap = if index + 1 < count { TILE_GAP } else { 0.0 };
            track = track.child(div().flex_none().mr(len(gap)).child(rail_tile(
                rail.kind,
                &rail.tiles[index],
                can_launch,
                ui,
                cx,
            )));
        }
        track = track.child(div().flex_none().w(len(after)));
    }
    div()
        .flex_none()
        .w_full()
        .h(len(rail.kind.height()))
        .flex()
        .flex_col()
        .child(rail_heading(rail))
        .child(
            // On the TV layout, room round the track for a ring at its ends and its bloom
            // (`theme::with_ring_room`): the track's own padding is only the ring's thickness.
            theme::with_ring_room(
                div()
                    .id(SharedString::from(format!("home.{}", rail.kind.id_part())))
                    .track_scroll(scroll)
                    // Stretched across the rail rather than its full width, so the ring room's
                    // negative margins widen it by the room (a full width would not).
                    .when(theme::ring_room() == 0.0, |track| track.w_full())
                    .overflow_x_scroll()
                    .child(track),
            ),
        )
}

// --- the page ------------------------------------------------------------------------------------

/// Home: its notices, then (in one scroll container) the stage, bled under the strip, the rails
/// and "Browse the library"; or, over a catalogue that failed or is empty, what stands for them.
/// `lead` is the frame's own notices, shown with Home's above the scroll container.
pub fn home_page(home: &Home, lead: Vec<AnyElement>, ui: &Ui, cx: &mut App) -> AnyElement {
    let (left, right) = super::page_inset(ui);
    let mut notices = lead;
    notices.extend(home.cannot_play.clone().map(|message| {
        warning("cannot-play", CANNOT_PLAY_TITLE, message, None, ui, cx).into_any_element()
    }));
    notices.extend(
        home.notice
            .clone()
            .map(|message| problem("home-notice", message).into_any_element()),
    );
    let staged = home.status.is_none() && home.hero != HeroPanel::None;
    // Without a stage under the strip, the page starts below it.
    let top = if staged && notices.is_empty() {
        px(0.0)
    } else {
        super::strip_height(ui) + len(tokens::S4)
    };
    let page = div()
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
        });
    if let Some(status) = &home.status {
        let mut state = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(len(tokens::S4))
            .child(EmptyState::new(status.clone()));
        if home.retry {
            let activate = Rc::clone(&ui.actions.activate);
            state = state.child(ringed_button(
                elements::HOME_RETRY,
                "Retry",
                ButtonVariant::Primary,
                Rc::new(move |window, cx| activate(elements::HOME_RETRY, window, cx)),
                ui,
            ));
        }
        return page.child(state).into_any_element();
    }
    let height = home_stage_height(ui);
    let mut list = div()
        .id("home")
        .track_scroll(&ui.focus.home_scroll)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(len(SECTION_GAP))
        .pb(len(tokens::PAGE_PAD));
    // The stage is an art surface: dark in every theme (§1.2, delta 12).
    match &home.hero {
        HeroPanel::None => {}
        HeroPanel::Loading => list = list.child(theme::dark_surface(|| loading_hero(height))),
        HeroPanel::Welcome => list = list.child(theme::dark_surface(|| welcome_hero(height, ui))),
        HeroPanel::Featured(featured) => {
            list = list.child(theme::dark_surface(|| {
                featured_hero(featured, home.can_launch, height, ui, cx)
            }));
        }
    }
    let padded = |child: gpui::Div| div().flex_none().pl(left).pr(right).child(child);
    for each in &home.rails {
        list = list.child(padded(rail(each, home.can_launch, ui, cx)));
    }
    if home.has_foot() {
        let navigate = Rc::clone(&ui.actions.navigate);
        list = list.child(padded(
            div()
                .flex_none()
                .h(len(crate::model::home::FOOT_H))
                .flex()
                .items_center()
                .child(ringed_button(
                    elements::HOME_OPEN_LIBRARY,
                    "Browse the library",
                    ButtonVariant::Secondary,
                    Rc::new(move |window, cx| navigate(Route::Library, window, cx)),
                    ui,
                )),
        ));
    }
    page.child(list).into_any_element()
}

/// Whether Home leads with a stage under the strip: there is a hero and no notice above it.
pub fn staged(home: &Home) -> bool {
    home.status.is_none()
        && home.hero != HeroPanel::None
        && home.cannot_play.is_none()
        && home.notice.is_none()
}

/// Home's stage height now: its share of the scroll container's last laid-out height (the
/// window's, as the stage bleeds under the strip).
pub fn home_stage_height(ui: &Ui) -> f32 {
    crate::design::stage_height_on(
        crate::design::Stage::Home,
        theme::unscaled(ui.focus.home_scroll.bounds().size.height),
        theme::layout().tv,
    )
}
