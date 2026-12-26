//! Card component for content containers
//!
//! A flexible card component with optional header, content, and footer sections.
//!
//! # Composition Patterns
//!
//! Cards support two composition patterns:
//!
//! ## Static content (simple)
//! ```ignore
//! Card::new()
//!     .header(div().child("Title"))
//!     .content(div().child("Body"))
//! ```
//!
//! ## Dynamic content with theme access
//! ```ignore
//! Card::new()
//!     .header_with(|theme| {
//!         div().text_color(theme.accent).child("Themed Title")
//!     })
//!     .content_with(|theme| {
//!         div().bg(theme.muted).child("Themed Body")
//!     })
//! ```

use crate::mobile::is_mobile;
use crate::theme::{Theme, ThemeExt};
use gpui::prelude::{
    InteractiveElement, IntoElement, ParentElement, RenderOnce, StatefulInteractiveElement, Styled,
};
use gpui::{AnyElement, App, Div, ElementId, Rgba, Window, div, px};
use gpui_design::DesignSystem;
use std::sync::Arc;

/// Factory function type for creating elements with theme access
pub type SlotFactory = Box<dyn FnOnce(&Theme) -> AnyElement>;

/// A card container with optional sections
#[derive(gpui::IntoElement)]
pub struct Card {
    id: ElementId,
    header: Option<AnyElement>,
    header_factory: Option<SlotFactory>,
    content: Option<AnyElement>,
    content_factory: Option<SlotFactory>,
    footer: Option<AnyElement>,
    footer_factory: Option<SlotFactory>,
    /// Custom background color (overrides theme)
    background: Option<Rgba>,
    /// Custom header background color (overrides theme)
    header_background: Option<Rgba>,
    /// Custom border color (overrides theme)
    border_color: Option<Rgba>,
    /// Additional styling
    extra_classes: Vec<Box<dyn FnOnce(Div) -> Div>>,
    /// Override mobile scroll behavior for card content.
    scrollable_on_mobile: Option<bool>,
    design: Option<Arc<DesignSystem>>,
}

impl Card {
    /// Create a new empty card
    ///
    /// Photon delta 12: the element id is the place in the code that calls this, the same in
    /// every frame, so what the toolkit keeps for the elements inside (a scroll position, a
    /// hover, a press) is kept from one frame to the next. Several made by one line of code
    /// (in a loop) share that id: give each its own with [`Self::id`].
    #[track_caller]
    pub fn new() -> Self {
        Self {
            id: ElementId::CodeLocation(*std::panic::Location::caller()),
            header: None,
            header_factory: None,
            content: None,
            content_factory: None,
            footer: None,
            footer_factory: None,
            background: None,
            header_background: None,
            border_color: None,
            extra_classes: Vec::new(),
            scrollable_on_mobile: None,
            design: None,
        }
    }

    /// Set the design system (falls back to the app-global design when unset)
    pub fn design(mut self, design: impl Into<Arc<DesignSystem>>) -> Self {
        self.design = Some(design.into());
        self
    }

    /// Set the card header with a static element
    pub fn header(mut self, element: impl IntoElement) -> Self {
        self.header = Some(element.into_any_element());
        self
    }

    /// Set the card header with a factory function that receives the theme
    ///
    /// This allows dynamic content creation with access to theme colors.
    ///
    /// # Example
    /// ```ignore
    /// Card::new().header_with(|theme| {
    ///     div()
    ///         .text_color(theme.accent)
    ///         .font_weight(FontWeight::BOLD)
    ///         .child("Themed Header")
    ///         .into_any_element()
    /// })
    /// ```
    pub fn header_with(mut self, factory: impl FnOnce(&Theme) -> AnyElement + 'static) -> Self {
        self.header_factory = Some(Box::new(factory));
        self
    }

    /// Set the card content with a static element
    pub fn content(mut self, element: impl IntoElement) -> Self {
        self.content = Some(element.into_any_element());
        self
    }

    /// Set the card content with a factory function that receives the theme
    ///
    /// # Example
    /// ```ignore
    /// Card::new().content_with(|theme| {
    ///     div()
    ///         .bg(theme.muted)
    ///         .p_4()
    ///         .child("Themed content with background")
    ///         .into_any_element()
    /// })
    /// ```
    pub fn content_with(mut self, factory: impl FnOnce(&Theme) -> AnyElement + 'static) -> Self {
        self.content_factory = Some(Box::new(factory));
        self
    }

    /// Set the card footer with a static element
    pub fn footer(mut self, element: impl IntoElement) -> Self {
        self.footer = Some(element.into_any_element());
        self
    }

    /// Set the card footer with a factory function that receives the theme
    ///
    /// # Example
    /// ```ignore
    /// Card::new().footer_with(|theme| {
    ///     div()
    ///         .text_color(theme.text_muted)
    ///         .text_sm()
    ///         .child("Footer with theme colors")
    ///         .into_any_element()
    /// })
    /// ```
    pub fn footer_with(mut self, factory: impl FnOnce(&Theme) -> AnyElement + 'static) -> Self {
        self.footer_factory = Some(Box::new(factory));
        self
    }

    /// Add custom styling to the card container
    pub fn style(mut self, f: impl FnOnce(Div) -> Div + 'static) -> Self {
        self.extra_classes.push(Box::new(f));
        self
    }

    /// Set custom background color (overrides theme)
    pub fn background(mut self, color: Rgba) -> Self {
        self.background = Some(color);
        self
    }

    /// Set custom header background color (overrides theme)
    pub fn header_background(mut self, color: Rgba) -> Self {
        self.header_background = Some(color);
        self
    }

    /// Set custom border color (overrides theme)
    pub fn border(mut self, color: Rgba) -> Self {
        self.border_color = Some(color);
        self
    }

    /// Set an explicit element ID.
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    /// Override whether the card content becomes scrollable on mobile.
    /// When `None` (the default), content scrolls on mobile.
    pub fn scrollable_on_mobile(mut self, scrollable: bool) -> Self {
        self.scrollable_on_mobile = Some(scrollable);
        self
    }

    /// Build the card into an element with theme (uses the neutral design for geometry)
    pub fn build_with_theme(self, theme: &Theme) -> Div {
        let design = self
            .design
            .clone()
            .unwrap_or_else(crate::design::neutral_design);
        self.build_with_theme_design_and_scroll(theme, &design, false)
    }

    /// Build the card into an element with explicit theme and design
    pub fn build_with_theme_and_design(self, theme: &Theme, design: &DesignSystem) -> Div {
        self.build_with_theme_design_and_scroll(theme, design, false)
    }

    fn build_with_theme_design_and_scroll(
        self,
        theme: &Theme,
        design: &DesignSystem,
        scroll_content: bool,
    ) -> Div {
        let id = self.id.clone();
        let bg_color = self.background.unwrap_or(theme.surface);
        let border_color = self.border_color.unwrap_or(theme.border);
        let header_bg = self.header_background.unwrap_or(theme.muted);

        let mut card = div()
            .flex()
            .flex_col()
            .bg(bg_color)
            .text_color(theme.text_primary)
            .border_1()
            .border_color(border_color)
            .rounded(px(design.corners.md))
            .shadow_md()
            .overflow_hidden();

        // Apply extra classes
        for class_fn in self.extra_classes {
            card = class_fn(card);
        }

        // Header section - factory takes precedence over static element
        let header_element = self.header_factory.map(|f| f(theme)).or(self.header);
        if let Some(header) = header_element {
            card = card.child(
                div()
                    .px(px(design.spacing.section_gap))
                    .py(px(design.spacing.control_padding_x))
                    .bg(header_bg)
                    .text_color(theme.text_primary)
                    .border_b_1()
                    .border_color(border_color)
                    .child(header),
            );
        }

        // Content section - factory takes precedence over static element
        let content_element = self.content_factory.map(|f| f(theme)).or(self.content);
        if let Some(content) = content_element {
            let content_container: AnyElement = if scroll_content {
                div()
                    .flex_1()
                    .min_h_0()
                    .px(px(design.spacing.section_gap))
                    .py(px(design.spacing.section_gap))
                    .text_color(theme.text_secondary)
                    .id((id, "content"))
                    .overflow_y_scroll()
                    .child(content)
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .px(px(design.spacing.section_gap))
                    .py(px(design.spacing.section_gap))
                    .text_color(theme.text_secondary)
                    .child(content)
                    .into_any_element()
            };
            card = card.child(content_container);
        }

        // Footer section - factory takes precedence over static element
        let footer_element = self.footer_factory.map(|f| f(theme)).or(self.footer);
        if let Some(footer) = footer_element {
            card = card.child(
                div()
                    .px(px(design.spacing.section_gap))
                    .py(px(design.spacing.control_padding_x))
                    .bg(header_bg)
                    .text_color(theme.text_muted)
                    .border_t_1()
                    .border_color(border_color)
                    .child(footer),
            );
        }

        card
    }
}

impl Default for Card {
    #[track_caller]
    fn default() -> Self {
        Self::new()
    }
}

impl RenderOnce for Card {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scroll_content = self.scrollable_on_mobile.unwrap_or(true) && is_mobile(window, cx);
        let design = crate::design::resolve_design(self.design.clone(), cx);
        let theme = cx.theme();
        self.build_with_theme_design_and_scroll(&theme, &design, scroll_content)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_has_the_same_id_each_time_its_line_makes_one() {
        let made = |_| Card::new();
        let (first, second) = (made(()), made(()));
        assert_eq!(first.id, second.id, "one line of code, one id");
        let elsewhere = Card::new();
        assert_ne!(first.id, elsewhere.id, "another line, another id");
        assert_eq!(Card::new().id("own").id, ElementId::from("own"));
        let default = |_| Card::default();
        assert_eq!(default(()).id, default(()).id);
    }

    /// A card 200 px high whose content is 900 px high, in a window narrow enough to be
    /// "mobile": the card's content scrolls.
    struct Tall;

    impl gpui::Render for Tall {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            Card::new().style(|card| card.h(px(200.0))).content(
                div().h(px(900.0)).w_full().child(
                    div()
                        .debug_selector(|| "card-test-top".into())
                        .h(px(10.0))
                        .w(px(10.0)),
                ),
            )
        }
    }

    #[gpui::test]
    fn a_cards_scroll_keeps_its_place_from_one_frame_to_the_next(cx: &mut gpui::TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Tall);
        cx.simulate_resize(gpui::size(px(390.0), px(600.0)));
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        };
        draw(cx);
        let top = |cx: &mut gpui::VisualTestContext| {
            cx.debug_bounds("card-test-top")
                .expect("the content is drawn")
                .top()
        };
        let at_rest = top(cx);

        // The wheel turns over the card's content, and the content moves up.
        let over = gpui::point(px(100.0), px(100.0));
        cx.simulate_mouse_move(over, None::<gpui::MouseButton>, gpui::Modifiers::default());
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: over,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-60.0))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        draw(cx);
        let scrolled = top(cx);
        assert!(
            (scrolled - (at_rest - px(60.0))).abs() < px(0.5),
            "the content moved up by what the wheel turned: from {at_rest:?} to {scrolled:?}"
        );
        // Frames drawn after that leave it where it is.
        for frame in 1..=3 {
            draw(cx);
            let now = top(cx);
            assert!(
                (now - scrolled).abs() < px(0.5),
                "frame {frame} after the scroll: the content is at {now:?}, not at {scrolled:?}"
            );
        }
    }

    /// Two cards made by one line, each 200 px high with content 900 px high, in a "mobile"
    /// window. `own_ids`: each is given an id of its own.
    struct Pair {
        own_ids: bool,
    }

    impl gpui::Render for Pair {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div().flex().flex_col().children((0..2usize).map(|nth| {
                let card = Card::new().style(|card| card.h(px(200.0))).content(
                    div().h(px(900.0)).w_full().child(
                        div()
                            .debug_selector(move || format!("card-pair-top-{nth}"))
                            .h(px(10.0))
                            .w(px(10.0)),
                    ),
                );
                if self.own_ids {
                    card.id(("card-pair", nth))
                } else {
                    card
                }
            }))
        }
    }

    /// The tops of the two cards' contents after the wheel turned 60 px over the first card.
    fn pair_scrolled(cx: &mut gpui::TestAppContext, own_ids: bool) -> [gpui::Pixels; 4] {
        let (_, cx) = cx.add_window_view(|_, _| Pair { own_ids });
        cx.simulate_resize(gpui::size(px(390.0), px(600.0)));
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
        };
        let tops = |cx: &mut gpui::VisualTestContext| {
            ["card-pair-top-0", "card-pair-top-1"]
                .map(|top| cx.debug_bounds(top).expect("the content is drawn").top())
        };
        draw(cx);
        let [first, second] = tops(cx);
        let over = gpui::point(px(100.0), px(100.0));
        cx.simulate_mouse_move(over, None::<gpui::MouseButton>, gpui::Modifiers::default());
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: over,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-60.0))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        draw(cx);
        draw(cx);
        let [first_now, second_now] = tops(cx);
        [first, first_now, second, second_now]
    }

    #[gpui::test]
    fn cards_made_by_one_line_scroll_apart_when_each_has_its_own_id(cx: &mut gpui::TestAppContext) {
        let [first, first_now, second, second_now] = pair_scrolled(cx, true);
        assert!(
            (first_now - (first - px(60.0))).abs() < px(0.5),
            "the first card's content moved up: from {first:?} to {first_now:?}"
        );
        assert!(
            (second_now - second).abs() < px(0.5),
            "the second card's content stayed: from {second:?} to {second_now:?}"
        );
    }

    #[gpui::test]
    fn cards_made_by_one_line_share_their_scroll_without_ids_of_their_own(
        cx: &mut gpui::TestAppContext,
    ) {
        // What `Card::new` says of such cards, shown: both take the id of the one line, and
        // the toolkit keeps one scroll position for the two.
        let [first, first_now, second, second_now] = pair_scrolled(cx, false);
        assert!(
            (first_now - (first - px(60.0))).abs() < px(0.5),
            "the first card's content moved up: from {first:?} to {first_now:?}"
        );
        assert!(
            (second_now - (second - px(60.0))).abs() < px(0.5),
            "the second card's content moved with it: from {second:?} to {second_now:?}"
        );
    }

    #[test]
    fn scrollable_on_mobile_defaults_to_none() {
        let card = Card::new();
        assert!(card.scrollable_on_mobile.is_none());
    }

    #[test]
    fn scrollable_on_mobile_builder_sets_flag() {
        let card = Card::new().scrollable_on_mobile(false);
        assert_eq!(card.scrollable_on_mobile, Some(false));
    }
}
