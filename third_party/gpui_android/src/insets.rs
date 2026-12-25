//! What covers the window's edges: the system's bars, a display cutout, the gesture area
//! at the foot of the screen and the software keyboard.
//!
//! The activity draws from edge to edge and reports what Android's `WindowInsets` say
//! (`GpuiActivity.reportInsets`); the safe area is worked out here, on any host, tested.
//! Everything is in the window's physical pixels.

/// How far something reaches in from each edge of the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sides {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Sides {
    fn from_slice(sides: &[i32]) -> Option<Self> {
        let &[left, top, right, bottom] = sides else {
            return None;
        };
        Some(Sides {
            left,
            top,
            right,
            bottom,
        })
    }

    /// The further of the two, edge by edge.
    fn or_further(self, other: Sides) -> Sides {
        Sides {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }
}

/// One report of the window's insets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowInsets {
    /// The status and navigation bars, while they show.
    pub bars: Sides,
    /// What the display's cutout leaves out.
    pub cutout: Sides,
    /// The strip at the foot that is the system's own for its Home gesture, bars or not.
    pub home_gesture: i32,
    /// The software keyboard, from the window's foot. A floating one covers nothing.
    pub keyboard: i32,
}

impl WindowInsets {
    /// How many numbers a report has.
    pub const REPORT: usize = 11;

    /// The report the activity makes: bars and cutout, each left, top, right and bottom; the
    /// home gesture's strip; the keyboard; and the navigation bar's height whether it shows or
    /// not.
    ///
    /// Before Android 11 (`by_type` false) the system has one inset for the bars and the
    /// keyboard together. What is over the navigation bar's own height is the keyboard then,
    /// which is reported as 0.
    pub fn from_report(report: &[i32; Self::REPORT], by_type: bool) -> Self {
        let sides = |from: usize| Sides::from_slice(&report[from..from + 4]).unwrap_or_default();
        let mut insets = WindowInsets {
            bars: sides(0),
            cutout: sides(4),
            home_gesture: report[8],
            keyboard: report[9],
        };
        let navigation_bar = report[10];
        if !by_type && insets.bars.bottom > navigation_bar {
            insets.keyboard = insets.bars.bottom;
            insets.bars.bottom = navigation_bar;
        }
        insets
    }

    /// What nothing that has to be seen or touched may go under: on each edge, whatever
    /// reaches furthest in. The keyboard covers the navigation bar and does not stand on it,
    /// so they are not added up.
    ///
    /// The gesture areas at the sides are not in it. The system takes a swipe that begins
    /// there, and a tap goes to the app.
    pub fn safe_area(&self) -> Sides {
        let foot = Sides {
            bottom: self.home_gesture.max(self.keyboard),
            ..Sides::default()
        };
        let safe = self.bars.or_further(self.cutout).or_further(foot);
        Sides {
            left: safe.left.max(0),
            top: safe.top.max(0),
            right: safe.right.max(0),
            bottom: safe.bottom.max(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sides(left: i32, top: i32, right: i32, bottom: i32) -> Sides {
        Sides {
            left,
            top,
            right,
            bottom,
        }
    }

    /// A phone upright, 420 dpi: a 63 px navigation bar inside an 84 px gesture strip, and a
    /// camera hole a little taller than the status bar.
    const UPRIGHT: [i32; WindowInsets::REPORT] = [0, 128, 0, 63, 0, 136, 0, 0, 84, 0, 63];

    #[test]
    fn each_edge_keeps_clear_of_what_reaches_furthest_in() {
        let insets = WindowInsets::from_report(&UPRIGHT, true);
        assert_eq!(insets.safe_area(), sides(0, 136, 0, 84));
    }

    #[test]
    fn on_its_side_the_cutout_and_the_buttons_take_the_sides() {
        let insets = WindowInsets::from_report(&[0, 74, 126, 0, 136, 0, 0, 0, 0, 0, 0], true);
        assert_eq!(insets.safe_area(), sides(136, 74, 126, 0));
    }

    #[test]
    fn the_keyboard_covers_the_navigation_bar_and_is_not_added_to_it() {
        let mut report = UPRIGHT;
        report[9] = 900;
        let insets = WindowInsets::from_report(&report, true);
        assert_eq!(insets.safe_area(), sides(0, 136, 0, 900));
    }

    /// In a session the bars are hidden: what is left is the cutout, and the strip the Home
    /// gesture keeps.
    #[test]
    fn hidden_bars_take_no_room() {
        let mut report = UPRIGHT;
        report[..4].fill(0);
        for by_type in [true, false] {
            let insets = WindowInsets::from_report(&report, by_type);
            assert_eq!(insets.safe_area(), sides(0, 136, 0, 84), "{by_type}");
        }
        report[4..9].fill(0);
        let whole = WindowInsets::from_report(&report, true).safe_area();
        assert_eq!(whole, Sides::default(), "the whole display");
    }

    /// Android 9 and 10: 900 at the foot is the keyboard, with the bar under it.
    #[test]
    fn before_android_11_the_keyboard_is_told_from_the_bar_by_its_height() {
        let up = [0, 63, 0, 900, 0, 0, 0, 0, 0, 0, 126];
        let insets = WindowInsets::from_report(&up, false);
        assert_eq!((insets.keyboard, insets.bars.bottom), (900, 126));
        assert_eq!(insets.safe_area(), sides(0, 63, 0, 900));

        let down = [0, 63, 0, 126, 0, 0, 0, 0, 0, 0, 126];
        let insets = WindowInsets::from_report(&down, false);
        assert_eq!((insets.keyboard, insets.bars.bottom), (0, 126));
    }

    /// From Android 11 the bars' inset is never the keyboard's, whatever its height.
    #[test]
    fn from_android_11_the_bars_are_taken_as_reported() {
        let report = [0, 63, 0, 200, 0, 0, 0, 0, 0, 0, 126];
        let insets = WindowInsets::from_report(&report, true);
        assert_eq!((insets.keyboard, insets.bars.bottom), (0, 200));
    }
}
