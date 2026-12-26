//! Draws a single-line field's text on its one line, moved so that the caret shows and cut at
//! the field's edges (Photon delta 15, issue #429). The rule is `line_scroll.rs`'s; this is the
//! element that measures, moves and cuts, and the field's part in a finger's or a wheel's
//! movement ([`slides`]).

use super::line_scroll::{LineScroll, Measured, Movement, Phase, Slide};
use super::text_place::TextPlace;
use super::{DrawnPiece, InputEntity};
use gpui::{
    AnyElement, App, Bounds, ContentMask, DispatchPhase, Element, ElementId, GlobalElementId,
    HitboxBehavior, InspectorElementId, IntoElement, LayoutId, MouseDownEvent, Pixels, ScrollDelta,
    ScrollWheelEvent, Style, TouchPhase, WeakEntity, Window, point, px,
};
use std::cell::RefCell;
use std::rc::Rc;
// std's clock panics in a browser (`line_scroll.rs`).
use web_time::Instant;

/// What a field keeps of its line from frame to frame.
#[derive(Default)]
pub(super) struct LineState {
    pub(super) scroll: LineScroll,
    slide: Slide,
    /// The text's room in the window when it was last drawn.
    view: Option<Bounds<Pixels>>,
    /// What the platform's text input has heard of; `None` without the focus.
    told: Option<Told>,
}

/// What decides where an input method's window belongs. When any of it changes, the platform is
/// told to ask again (`Line::settled`, Photon delta 16, issue #449).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Told {
    text: u64,
    caret: usize,
    /// The text being composed: its start is what the platform asks for then, and the caret else.
    /// Taking it as it stands changes neither the text nor the caret.
    marked: Option<(usize, usize)>,
    /// Where the caret is in the window, seen or not: the line may have moved.
    caret_x: Pixels,
    view: Bounds<Pixels>,
}

impl LineState {
    /// `x` where it is in the text's room, and the nearer edge where it is beside it: what lies
    /// there cannot be seen.
    pub(super) fn in_view(&self, x: f32) -> f32 {
        self.view
            .map_or(x, |view| x.min(view.right().into()).max(view.left().into()))
    }

    /// The line's top and height in the window.
    pub(super) fn row(&self) -> Option<(Pixels, Pixels)> {
        self.view.map(|view| (view.top(), view.size.height))
    }

    /// Which boundary a drag that selects goes to with the pointer at `x`. In the text's room it
    /// is the one drawn nearest to it. Beside it, it is the first one that is out of sight on
    /// that side: the next frame shows it, so the line follows by one letter for each movement
    /// of the pointer. A pointer that stands still has to be told apart before this is asked
    /// (`InputEntity::handle_mouse_move`).
    pub(super) fn dragged_to(&self, place: &TextPlace, x: f32) -> usize {
        let sides =
            |view: Bounds<Pixels>| -> (f32, f32) { (view.left().into(), view.right().into()) };
        match self.view.map(sides) {
            Some((left, _)) if x < left => place.last_before(left),
            Some((_, right)) if x > right => place.first_behind(right),
            _ => place.boundary_at(x),
        }
    }
}

/// Where the caret is among a line's pieces.
#[derive(Clone, Copy)]
pub(super) enum CaretAt {
    /// This piece is the caret.
    Piece(usize),
    /// A selection is this piece, and the caret, which is not drawn then, is at its start.
    StartOf(usize),
    /// The same, at its end.
    EndOf(usize),
}

/// The element. Its pieces stand side by side, as wide as they are.
pub(super) struct Line {
    pub(super) pieces: Vec<AnyElement>,
    /// The caret's place and its index in the text; `None` without the focus.
    pub(super) caret: Option<(CaretAt, usize)>,
    /// The text being composed, as indices.
    pub(super) marked: Option<(usize, usize)>,
    pub(super) state: Rc<RefCell<LineState>>,
    /// What the record of the letters' places is made from, and where it goes.
    pub(super) drawn: Vec<DrawnPiece>,
    pub(super) text: u64,
    pub(super) secure: bool,
    pub(super) place: Rc<RefCell<Option<TextPlace>>>,
}

impl Line {
    /// The offset for this frame, from the pieces as they were laid out, and where the caret is in
    /// the window with it.
    fn offset(
        &self,
        bounds: Bounds<Pixels>,
        ids: &[LayoutId],
        window: &mut Window,
    ) -> (Pixels, Pixels) {
        let pieces: Vec<(f32, f32)> = ids
            .iter()
            .map(|id| {
                let piece = window.layout_bounds(*id);
                (
                    f32::from(piece.left() - bounds.left()),
                    f32::from(piece.right() - bounds.left()),
                )
            })
            .collect();
        let piece = |index: usize| pieces.get(index).copied().unwrap_or_default();
        let caret_at = match self.caret {
            Some((CaretAt::Piece(index), _)) => piece(index),
            Some((CaretAt::StartOf(index), _)) => (piece(index).0, piece(index).0),
            Some((CaretAt::EndOf(index), _)) => (piece(index).1, piece(index).1),
            None => (0.0, 0.0),
        };
        let offset = self.state.borrow_mut().scroll.place(&Measured {
            text: self.text,
            caret: self.caret.map(|(_, index)| index),
            caret_at,
            width: pieces.last().map_or(0.0, |last| last.1),
            room: bounds.size.width.into(),
            letters: window
                .text_style()
                .font_size
                .to_pixels(window.rem_size())
                .into(),
        });
        let offset = window.pixel_snap(px(offset));
        (offset, bounds.left() + px(caret_at.0) - offset)
    }

    /// The line is drawn and stands where it stays until the next frame: what is asked about
    /// places from now on is answered from what is noted here. When the caret's place may be
    /// another one than before, the platform is told to ask. It does so before the next frame,
    /// for which the call makes the window wake up once; nothing is drawn for it.
    fn settled(&self, bounds: Bounds<Pixels>, caret_x: Pixels, window: &Window) {
        // A caret before the first letter is where the text begins, not the letter behind it.
        let start = self
            .caret
            .filter(|(_, index)| *index == 0)
            .map(|_| caret_x.into());
        *self.place.borrow_mut() =
            InputEntity::painted_place(start, &self.drawn, self.text, self.secure);
        let told = self.caret.map(|(_, caret)| Told {
            text: self.text,
            caret,
            marked: self.marked,
            caret_x,
            view: bounds,
        });
        let mut state = self.state.borrow_mut();
        state.view = Some(bounds);
        let before = std::mem::replace(&mut state.told, told);
        if told.is_some() && told != before {
            window.invalidate_character_coordinates();
        }
    }
}

impl Element for Line {
    type RequestLayoutState = Vec<LayoutId>;
    /// Where the caret is in the window.
    type PrepaintState = Pixels;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let ids: Vec<LayoutId> = self
            .pieces
            .iter_mut()
            .map(|piece| piece.request_layout(window, cx))
            .collect();
        // As wide as the field, however long the text is.
        let style = Style {
            display: gpui::Display::Flex,
            align_items: Some(gpui::AlignItems::Center),
            flex_grow: 1.0,
            flex_shrink: 1.0,
            min_size: gpui::size(px(0.0).into(), gpui::Length::Auto),
            overflow: point(gpui::Overflow::Hidden, gpui::Overflow::Visible),
            ..Style::default()
        };
        (window.request_layout(style, ids.iter().copied(), cx), ids)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        ids: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Pixels {
        let (offset, caret_x) = self.offset(bounds, ids, window);
        window.with_element_offset(point(-offset, px(0.0)), |window| {
            for piece in &mut self.pieces {
                piece.prepaint(window, cx);
            }
        });
        caret_x
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _ids: &mut Self::RequestLayoutState,
        caret_x: &mut Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Cut at the two sides only, and only a text that is too long: what fits is drawn as if
        // there were no edge, with whatever a font draws beside or above its letters.
        let cut = self.state.borrow().scroll.is_long().then(|| {
            let tall = window.viewport_size().height;
            ContentMask {
                bounds: Bounds::from_corners(
                    point(bounds.left(), bounds.top() - tall),
                    point(bounds.right(), bounds.bottom() + tall),
                ),
            }
        });
        window.with_content_mask(cut, |window| {
            for piece in &mut self.pieces {
                piece.paint(window, cx);
            }
        });
        self.settled(bounds, *caret_x, window);
    }
}

impl IntoElement for Line {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

/// Lies over a field's whole frame, draws nothing and takes no click. A finger, a trackpad or a
/// wheel that goes sideways over a text longer than its field moves the text (`Slide`). It is
/// asked first, before the page around the field: what the field takes the page does not get.
pub(super) fn slides(entity: WeakEntity<InputEntity>, state: Rc<RefCell<LineState>>) -> AnyElement {
    use gpui::Styled as _;
    gpui::canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            let line_height = window.line_height();
            let pressed = Rc::clone(&state);
            window.on_mouse_event(move |_: &MouseDownEvent, phase, _, _| {
                if phase == DispatchPhase::Capture {
                    pressed.borrow_mut().slide.stop();
                }
            });
            window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let delta = event.delta.pixel_delta(line_height);
                let mut line = state.borrow_mut();
                let movement = Movement {
                    x: delta.x.into(),
                    y: delta.y.into(),
                    phase: match event.touch_phase {
                        TouchPhase::Started => Phase::Started,
                        TouchPhase::Moved => Phase::Moved,
                        TouchPhase::Ended | TouchPhase::Cancelled => Phase::Ended,
                    },
                    smooth: matches!(event.delta, ScrollDelta::Pixels(_)),
                    over: line.scroll.is_long() && hitbox.should_handle_scroll(window),
                };
                if !line.slide.takes(&movement, Instant::now()) {
                    return;
                }
                let moved = line.scroll.drag(-movement.x);
                drop(line);
                cx.stop_propagation();
                if moved {
                    entity.update(cx, |_, cx| cx.notify()).ok();
                }
            });
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}
