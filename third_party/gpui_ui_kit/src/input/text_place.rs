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
    /// For each boundary, what the painted text was before it (`fingerprint`), so that a
    /// text that has changed behind a boundary can still be told where that boundary is
    /// (`x_of_unmoved`). Empty in a record made without them, which answers no such question.
    before: Vec<u64>,
    /// What the painted text was (`fingerprint`), so that a record of another text is not
    /// used: after typing, or when the app or an assistive app has set the value, the field
    /// has to be painted again first.
    text: u64,
    /// Whether the field was painted as a secure text field (a mask). A record made in one
    /// state answers nothing in the other.
    secure: bool,
}

impl TextPlace {
    /// A record for the text with this fingerprint. `boundaries`: see the field. Returns
    /// `None` when there is no boundary at all, which is no text place.
    #[cfg(test)]
    pub(crate) fn new(boundaries: Vec<(usize, f32)>, text: u64) -> Option<Self> {
        Self::painted(boundaries, Vec::new(), text, false)
    }

    /// A record as the field makes it at paint. `before`: for each boundary, the fingerprint
    /// of the painted text before it. `secure`: the field is painted as a secure text field.
    pub(crate) fn painted(
        boundaries: Vec<(usize, f32)>,
        before: Vec<u64>,
        text: u64,
        secure: bool,
    ) -> Option<Self> {
        (!boundaries.is_empty()).then_some(Self {
            boundaries,
            before,
            text,
            secure,
        })
    }

    /// Whether this is the record of the text with fingerprint `text`, painted in the state
    /// `secure`.
    pub(crate) fn is_of(&self, text: u64, secure: bool) -> bool {
        self.text == text && self.secure == secure
    }

    /// The boundary that was painted nearest to `x`, as an index in `char`s: where the caret
    /// goes for a pointer at `x`. Left of the text that is its start and right of it its end.
    /// Of two boundaries equally near, the last in the text's order: a font that draws two
    /// letters as one glyph ("fi") gives the boundary between them the place of the one
    /// behind them, and a pointer there means behind both.
    pub(crate) fn boundary_at(&self, x: f32) -> usize {
        let mut nearest = self.boundaries[0];
        for &(index, at) in &self.boundaries[1..] {
            if (at - x).abs() <= (nearest.1 - x).abs() {
                nearest = (index, at);
            }
        }
        nearest.0
    }

    /// The first boundary painted right of `edge`, and the text's last one when none is. One
    /// within half a pixel of the edge is at it.
    pub(crate) fn first_behind(&self, edge: f32) -> usize {
        self.boundaries
            .iter()
            .find(|(_, at)| *at > edge + 0.5)
            .unwrap_or(&self.boundaries[self.boundaries.len() - 1])
            .0
    }

    /// The last boundary painted left of `edge`, and the text's first one when none is. A piece
    /// of text ends at a whole pixel and its last boundary up to a pixel before that. So a
    /// boundary less than a pixel left of the edge is the one the line was moved to: at the edge,
    /// not out of sight.
    pub(crate) fn last_before(&self, edge: f32) -> usize {
        self.boundaries
            .iter()
            .rev()
            .find(|(_, at)| *at <= edge - 1.0)
            .unwrap_or(&self.boundaries[0])
            .0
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

    /// The x at which the boundary `index` (in `char`s) was painted, asked for a text that is
    /// no longer the painted one. `before`: the fingerprint of the present text before that
    /// boundary; `secure`: the state the field is in now. Answers only when the painted text
    /// was the same up to that boundary, in the same state: what stands before a change has
    /// not moved. A platform that marks text and asks where it is before the next frame is
    /// drawn asks this.
    pub(crate) fn x_of_unmoved(&self, index: usize, before: u64, secure: bool) -> Option<f32> {
        if self.secure != secure {
            return None;
        }
        let nth = self
            .boundaries
            .iter()
            .position(|&(boundary, _)| boundary == index)?;
        (self.before.get(nth) == Some(&before)).then_some(self.boundaries[nth].1)
    }
}

/// The longest text, in `char`s, a record is made of. Finding where each boundary is takes
/// time that grows with the square of the text's length, on every paint, so a longer text
/// has no record: a click on it goes to its end, as with nothing painted yet.
pub(crate) const LONGEST_RECORDED: usize = 2_000;

/// What tells one text from another without keeping it: a hash. A secure text field passes
/// its mask, which says its length and nothing else.
pub(crate) fn fingerprint(text: &str) -> u64 {
    let mut so_far = Fingerprints::default();
    so_far.push(text);
    so_far.so_far()
}

/// The fingerprints of a text as it grows, each in the time its own part takes: `push` what
/// comes next, and `so_far` is the fingerprint of all that was pushed (`fingerprint` of the
/// same text).
#[derive(Default)]
pub(crate) struct Fingerprints(std::collections::hash_map::DefaultHasher);

impl Fingerprints {
    pub(crate) fn push(&mut self, part: &str) {
        std::hash::Hasher::write(&mut self.0, part.as_bytes());
    }

    pub(crate) fn so_far(&self) -> u64 {
        std::hash::Hasher::finish(&self.0.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::{Fingerprints, TextPlace, fingerprint};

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
    fn the_next_letter_out_of_sight_is_not_the_one_at_the_edge() {
        // Boundaries at 100, 114, 117, 123, 130, 134, 137 and 140.
        let place = wide_il();
        assert_eq!(place.first_behind(123.0), 4);
        assert_eq!(place.first_behind(122.8), 4);
        assert_eq!(place.first_behind(122.0), 3);
        assert_eq!(place.first_behind(150.0), 7, "none: the text's end");
        // A piece that ends at 123 was given room to 123.9 at the most.
        assert_eq!(place.last_before(123.0), 2);
        assert_eq!(place.last_before(123.4), 2);
        assert_eq!(place.last_before(123.9), 2);
        assert_eq!(place.last_before(124.1), 3);
        assert_eq!(place.last_before(90.0), 0, "none: the text's start");
    }

    /// `text` as a field paints it from `left`, each character `widths` wide, with what the
    /// field records of the text before each boundary.
    fn painted(text: &str, left: f32, widths: &[f32], secure: bool) -> TextPlace {
        let mut x = left;
        let mut boundaries = vec![(0, x)];
        let mut before = vec![fingerprint("")];
        for (index, (at, character)) in text.char_indices().enumerate() {
            x += widths[index];
            boundaries.push((index + 1, x));
            before.push(fingerprint(&text[..at + character.len_utf8()]));
        }
        TextPlace::painted(boundaries, before, fingerprint(text), secure).expect("boundaries")
    }

    #[test]
    fn a_pointer_behind_two_letters_drawn_as_one_goes_behind_both() {
        // "wifi" in a font that draws "fi" as one glyph, 10 px wide: the boundary between
        // the "f" and the "i" is reported where the glyph ends, as the text's end is.
        let wifi = painted("wifi", 100.0, &[11.0, 3.0, 10.0, 0.0], false);
        assert_eq!(wifi.boundary_at(124.0), 4, "at the text's end");
        assert_eq!(wifi.boundary_at(130.0), 4, "behind the text");
        assert_eq!(wifi.boundary_at(122.0), 4, "on the glyph's right half");
        assert_eq!(wifi.boundary_at(116.0), 2, "on the glyph's left half");
        assert_eq!(wifi.boundary_at(112.0), 1);
        // "Starfield": the same glyph inside a word. Behind it comes the "e".
        let starfield = painted(
            "Starfield",
            0.0,
            &[8.0, 5.0, 7.0, 5.0, 10.0, 0.0, 7.0, 3.0, 8.0],
            false,
        );
        assert_eq!(
            starfield.boundary_at(34.0),
            6,
            "behind the glyph, before the e"
        );
        assert_eq!(starfield.boundary_at(36.0), 6, "on the left part of the e");
        assert_eq!(starfield.boundary_at(40.0), 7, "on the right part of the e");
        assert_eq!(starfield.boundary_at(27.0), 4, "on the glyph's left half");
    }

    #[test]
    fn a_boundary_before_a_change_is_where_it_was_painted() {
        // "hello wor" was painted; a platform has put "に" behind it and asks where that is
        // before the field is painted again.
        let widths = [8.0; 9];
        let place = painted("hello wor", 50.0, &widths, false);
        let now = "hello worに";
        assert!(!place.is_of(fingerprint(now), false));
        assert_eq!(
            place.x_of_unmoved(9, fingerprint("hello wor"), false),
            Some(122.0)
        );
        // Marked in the middle: what stands before it has not moved.
        assert_eq!(
            place.x_of_unmoved(5, fingerprint("hello"), false),
            Some(90.0)
        );
        // The text before the place is another one now: no answer.
        assert_eq!(place.x_of_unmoved(5, fingerprint("jello"), false), None);
        assert_eq!(place.x_of_unmoved(9, fingerprint("hello war"), false), None);
        // Behind what was painted there is no boundary to answer with.
        assert_eq!(
            place.x_of_unmoved(10, fingerprint("hello worに"), false),
            None
        );
        // A record made without the texts before its boundaries answers nothing.
        assert_eq!(wide_il().x_of_unmoved(0, fingerprint(""), false), None);
    }

    #[test]
    fn a_text_fingerprinted_part_by_part_is_the_same_as_at_once() {
        let mut so_far = Fingerprints::default();
        assert_eq!(so_far.so_far(), fingerprint(""));
        for (pushed, part) in [("Wi", "Wi"), ("Wide", "de"), ("Wide \u{e9}l", " \u{e9}l")] {
            so_far.push(part);
            assert_eq!(so_far.so_far(), fingerprint(pushed), "{pushed}");
        }
        assert_ne!(fingerprint("ab"), fingerprint("ba"));
        assert_ne!(fingerprint("a"), fingerprint("aa"));
    }

    #[test]
    fn a_record_of_the_other_state_answers_nothing() {
        // Three characters painted as a mask, and the same three painted as they are.
        let mask = painted("•••", 10.0, &[6.0; 3], true);
        assert!(mask.is_of(fingerprint("•••"), true));
        assert!(!mask.is_of(fingerprint("•••"), false));
        assert_eq!(mask.x_of_unmoved(2, fingerprint("••"), true), Some(22.0));
        assert_eq!(mask.x_of_unmoved(2, fingerprint("••"), false), None);
        let plain = painted("•••", 10.0, &[6.0; 3], false);
        assert_eq!(plain.x_of_unmoved(2, fingerprint("••"), true), None);
        assert_eq!(plain.x_of_unmoved(0, fingerprint(""), true), None);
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
    fn the_nearest_boundary_wins_whatever_the_order_they_are_drawn_in() {
        // The rule alone, with boundaries that fall as the text goes on. No layout gives the
        // field such a record today; a click on text drawn from right to left is not
        // supported.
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
        assert!(place.is_of(fingerprint("Wide il"), false));
        assert!(!place.is_of(fingerprint("Wide ill"), false));
        assert!(!place.is_of(fingerprint("wide il"), false));
        assert!(!place.is_of(fingerprint(""), false));
    }
}
