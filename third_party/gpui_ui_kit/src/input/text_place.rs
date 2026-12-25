//! Where a single-line field's text was drawn (Photon delta 11, issue #326).
//!
//! A click, a tap or a drag puts the caret at the character boundary that was drawn nearest
//! to it. The field does not work that out from a letter's assumed width: when it is
//! painted it records where every boundary of its text is on screen, from the same text
//! layout that draws the letters, and the pointer is compared with that record. So the
//! answer follows the font, the text size, the display's scale, and wherever the field is
//! in the window when it is painted.
//!
//! This module is plain `std`: the record and the two questions asked of it. `input.rs`
//! fills it at paint and asks it.

/// Where the boundaries of a text were painted. A boundary is a place the caret can be:
/// before the first character, between two characters, or behind the last one. Only whole
/// characters (grapheme clusters) have boundaries, so a combining mark or the second half of
/// an emoji has none of its own.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TextPlace {
    /// Each boundary's index in the text, in `char`s, and its x in the window, in the text's
    /// own order. Never empty: an empty text has the one boundary where it would begin.
    boundaries: Vec<(usize, f32)>,
    /// What the painted text was (`fingerprint`), so that a record of another text is not
    /// used: after typing, or when the app or an assistive app has set the value, the field
    /// has to be painted again first.
    text: u64,
}

impl TextPlace {
    /// A record for the text with this fingerprint. `boundaries`: see the field. Returns
    /// `None` when there is no boundary at all, which is no text place.
    pub(crate) fn new(boundaries: Vec<(usize, f32)>, text: u64) -> Option<Self> {
        (!boundaries.is_empty()).then_some(Self { boundaries, text })
    }

    /// Whether this is the record of the text with fingerprint `text`.
    pub(crate) fn is_of(&self, text: u64) -> bool {
        self.text == text
    }

    /// The boundary that was painted nearest to `x`, as an index in `char`s: where the caret
    /// goes for a pointer at `x`. Left of the text that is its start and right of it its end.
    /// Of two boundaries equally near, the first in the text's order.
    pub(crate) fn boundary_at(&self, x: f32) -> usize {
        let mut nearest = self.boundaries[0];
        for &(index, at) in &self.boundaries[1..] {
            if (at - x).abs() < (nearest.1 - x).abs() {
                nearest = (index, at);
            }
        }
        nearest.0
    }

    /// The boundary as far from the text's end as the pointer has `moved` since it was pressed
    /// (negative: towards the start). For a field whose press puts the caret at the end
    /// wherever it lands (a password field): its drag selects from the end by the distance
    /// the pointer travels, at the width the letters are painted with.
    pub(crate) fn boundary_from_end(&self, moved: f32) -> usize {
        let end = self.boundaries[self.boundaries.len() - 1].1;
        self.boundary_at(end + moved)
    }

    /// The x at which the boundary `index` (in `char`s) was painted. An index inside a
    /// character answers with that character's start, and one behind the text with its end.
    pub(crate) fn x_of(&self, index: usize) -> f32 {
        let mut x = self.boundaries[0].1;
        for &(boundary, at) in &self.boundaries {
            if boundary > index {
                break;
            }
            x = at;
        }
        x
    }
}

/// What tells one text from another without keeping it: its length and a hash. A secure
/// text field passes its mask, which says its length and nothing else.
pub(crate) fn fingerprint(text: &str) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::{TextPlace, fingerprint};

    /// "Wide il" as a proportional font draws it, 100 px from the window's edge: W is 14 px
    /// wide, i and l are 3 px each.
    fn wide_il() -> TextPlace {
        let widths = [14.0, 3.0, 6.0, 7.0, 4.0, 3.0, 3.0];
        let mut x = 100.0;
        let mut boundaries = vec![(0, x)];
        for (index, width) in widths.iter().enumerate() {
            x += width;
            boundaries.push((index + 1, x));
        }
        TextPlace::new(boundaries, fingerprint("Wide il")).expect("boundaries")
    }

    #[test]
    fn the_caret_goes_to_the_boundary_nearest_to_the_pointer() {
        let place = wide_il();
        // On the left half of the W: before it. On its right half: behind it.
        assert_eq!(place.boundary_at(104.0), 0);
        assert_eq!(place.boundary_at(110.0), 1);
        // The narrow letters at the end: "i" is from 134 to 137, "l" from 137 to 140.
        assert_eq!(place.boundary_at(134.4), 5);
        assert_eq!(place.boundary_at(136.0), 6);
        assert_eq!(place.boundary_at(138.4), 6);
        assert_eq!(place.boundary_at(139.0), 7);
    }

    #[test]
    fn a_pointer_beside_the_text_goes_to_its_start_or_its_end() {
        let place = wide_il();
        assert_eq!(place.boundary_at(0.0), 0);
        assert_eq!(place.boundary_at(99.0), 0);
        assert_eq!(place.boundary_at(141.0), 7);
        assert_eq!(place.boundary_at(4000.0), 7);
    }

    #[test]
    fn the_answer_does_not_depend_on_eight_pixels_a_letter() {
        // Seven letters, 40 px wide in all: at 8 px a letter the pointer at 136 would be
        // "letter 17", far behind the text, or letter 4 counted from the text's edge.
        assert_eq!(wide_il().boundary_at(136.0), 6);
    }

    #[test]
    fn a_drag_from_the_end_selects_by_the_distance_the_pointer_travels() {
        // The last two letters are 3 px wide each, the one before them 4 px.
        let place = wide_il();
        assert_eq!(place.boundary_from_end(0.0), 7);
        assert_eq!(place.boundary_from_end(-1.0), 7);
        assert_eq!(place.boundary_from_end(-2.0), 6);
        assert_eq!(place.boundary_from_end(-6.0), 5);
        assert_eq!(place.boundary_from_end(-9.0), 4);
        // Further than the text is long, and away from it.
        assert_eq!(place.boundary_from_end(-500.0), 0);
        assert_eq!(place.boundary_from_end(30.0), 7);
    }

    #[test]
    fn an_empty_text_has_the_one_boundary_where_it_would_begin() {
        let place = TextPlace::new(vec![(0, 250.0)], fingerprint("")).expect("a boundary");
        assert_eq!(place.boundary_at(0.0), 0);
        assert_eq!(place.boundary_at(900.0), 0);
        assert_eq!(place.x_of(0), 250.0);
        assert!(TextPlace::new(Vec::new(), fingerprint("")).is_none());
    }

    #[test]
    fn only_whole_characters_have_boundaries() {
        // "e", a combining acute accent, "x": three `char`s, two characters. The accent has
        // no boundary of its own, so no pointer puts the caret between the "e" and it.
        let place = TextPlace::new(
            vec![(0, 10.0), (2, 18.0), (3, 25.0)],
            fingerprint("e\u{301}x"),
        )
        .expect("boundaries");
        for x in [0.0, 10.0, 13.0, 15.0, 18.0, 21.0, 30.0] {
            assert_ne!(place.boundary_at(x), 1, "at {x}");
        }
        assert_eq!(place.boundary_at(13.0), 0);
        assert_eq!(place.boundary_at(15.0), 2);
        // An index inside the character answers with the character's start.
        assert_eq!(place.x_of(1), 10.0);
        assert_eq!(place.x_of(2), 18.0);
        assert_eq!(place.x_of(99), 25.0);
    }

    #[test]
    fn text_drawn_from_right_to_left_takes_the_boundary_drawn_nearest() {
        // Three letters drawn from x = 60 leftwards: boundary 0 is at the right.
        let place = TextPlace::new(
            vec![(0, 60.0), (1, 50.0), (2, 42.0), (3, 30.0)],
            fingerprint("אבג"),
        )
        .expect("boundaries");
        assert_eq!(place.boundary_at(58.0), 0);
        assert_eq!(place.boundary_at(49.0), 1);
        assert_eq!(place.boundary_at(31.0), 3);
        assert_eq!(place.boundary_at(0.0), 3);
        assert_eq!(place.boundary_at(100.0), 0);
    }

    #[test]
    fn a_record_is_of_one_text_only() {
        let place = wide_il();
        assert!(place.is_of(fingerprint("Wide il")));
        assert!(!place.is_of(fingerprint("Wide ill")));
        assert!(!place.is_of(fingerprint("wide il")));
        assert!(!place.is_of(fingerprint("")));
    }
}
