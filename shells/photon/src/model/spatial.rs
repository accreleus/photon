//! Spatial navigation: which focusable element an arrow key or a controller's d-pad moves to.
//! Pure, so the rule is tested here and the view only follows it (it reads the element that has
//! GPUI focus, asks [`FocusMap::step`], and focuses the answer's handle).
//!
//! A screen is described logically, not in pixels: each focusable element is a [`Spot`] in one
//! of two regions, the frame's bar and the page's content, at a row and a column. Lists are one
//! column; a grid of tiles (U3, U4) uses several. The rules:
//!
//! - Left and Right stay on the row, to the nearest column on that side; at the row's end they
//!   stop (no wrap: a wrap hides where the edge is).
//! - Up and Down go to the nearest row on that side, to the column closest to where focus was.
//! - Up from the content's top row goes to the bar, to the lit nav item (the route on screen),
//!   which is where a person expects "back to the nav" to land; Down from the bar goes to the
//!   content's first row.
//! - With nothing focused, Down and Right start on the content's first element, Up and Left on
//!   the lit nav item.
//! - A side column (the library's A–Z index) is a region of its own, one column: Right from the
//!   end of a content row enters it at its entry spot, Left from it goes to the content spot it
//!   names for that spot (the first tile of the letter's section), and Up from its top goes to
//!   the bar.
//! - An open menu (the account menu under its avatar) is a region of its own, one column: Down
//!   from what opened it goes in, Up and Down walk it, Up from its top goes back, and nothing else
//!   leads out of it. With nothing focused a move starts in it.

/// An arrow, or a d-pad or stick direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

/// Where a spot sits: the frame's bar (nav items, identity), the page under it, a column at the
/// page's side (the A–Z index), or a menu that is open over both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Region {
    Bar,
    Content,
    Side,
    Menu,
}

/// One focusable element, by its stable element id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spot {
    pub id: String,
    pub region: Region,
    pub row: u16,
    pub col: u16,
}

impl Spot {
    pub fn bar(id: impl Into<String>, col: u16) -> Self {
        Spot {
            id: id.into(),
            region: Region::Bar,
            row: 0,
            col,
        }
    }

    pub fn content(id: impl Into<String>, row: u16, col: u16) -> Self {
        Spot {
            id: id.into(),
            region: Region::Content,
            row,
            col,
        }
    }

    /// The side column's spot at `row`.
    pub fn side(id: impl Into<String>, row: u16) -> Self {
        Spot {
            id: id.into(),
            region: Region::Side,
            row,
            col: 0,
        }
    }

    /// The open menu's spot at `row`.
    pub fn menu(id: impl Into<String>, row: u16) -> Self {
        Spot {
            id: id.into(),
            region: Region::Menu,
            row,
            col: 0,
        }
    }
}

/// Every focusable element of a screen, and where the bar is entered.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FocusMap {
    pub spots: Vec<Spot>,
    /// The bar spot Up from the content (and a first Up or Left) lands on: the lit nav item.
    pub bar_entry: Option<String>,
    /// The side spot Right from the end of a content row lands on.
    pub side_entry: Option<String>,
    /// Per side spot, the content spot Left from it lands on (else the content's first).
    pub side_exits: Vec<(String, String)>,
    /// The side column is at the content's leading edge (the Account page's section list): Left
    /// from the start of a content row enters it, Right from it leaves, and Down from the bar
    /// lands on its entry.
    pub side_leading: bool,
    /// The spot that opened the menu whose spots are here.
    pub menu_from: Option<String>,
}

impl FocusMap {
    /// Where `direction` moves focus from the element `from` (its id; `None` or an id not on this
    /// screen means nothing here is focused). `None` when focus stays where it is.
    pub fn step(&self, from: Option<&str>, direction: Direction) -> Option<&str> {
        let here = from.and_then(|id| self.spots.iter().find(|spot| spot.id == id));
        let Some(here) = here else {
            if let Some(menu) = self.menu() {
                return Some(menu);
            }
            return match direction {
                Direction::Down | Direction::Right => self.first_content().or_else(|| self.entry()),
                Direction::Up | Direction::Left => self.entry().or_else(|| self.first_content()),
            };
        };
        if direction == Direction::Down && self.menu_from.as_deref() == Some(here.id.as_str()) {
            if let Some(menu) = self.menu() {
                return Some(menu);
            }
        }
        let same_region = || self.spots.iter().filter(|spot| spot.region == here.region);
        let found = match direction {
            Direction::Left => same_region()
                .filter(|spot| spot.row == here.row && spot.col < here.col)
                .max_by_key(|spot| spot.col),
            Direction::Right => same_region()
                .filter(|spot| spot.row == here.row && spot.col > here.col)
                .min_by_key(|spot| spot.col),
            Direction::Up => {
                let row = same_region()
                    .filter(|spot| spot.row < here.row)
                    .map(|spot| spot.row)
                    .max();
                row.and_then(|row| closest(same_region().filter(|spot| spot.row == row), here.col))
            }
            Direction::Down => {
                let row = same_region()
                    .filter(|spot| spot.row > here.row)
                    .map(|spot| spot.row)
                    .min();
                row.and_then(|row| closest(same_region().filter(|spot| spot.row == row), here.col))
            }
        };
        if let Some(spot) = found {
            return Some(spot.id.as_str());
        }
        match (here.region, direction) {
            (Region::Content | Region::Side, Direction::Up) => self.entry(),
            (Region::Menu, Direction::Up) => self
                .menu_from
                .as_deref()
                .filter(|id| self.spots.iter().any(|spot| spot.id == *id)),
            (Region::Bar, Direction::Down) if self.side_leading => {
                self.side().or_else(|| self.first_content())
            }
            (Region::Bar, Direction::Down) => self.first_content(),
            (Region::Content, Direction::Right) if !self.side_leading => self.side(),
            (Region::Content, Direction::Left) if self.side_leading => self.side(),
            (Region::Side, Direction::Right) if self.side_leading => self
                .side_exits
                .iter()
                .find(|(side, _)| *side == here.id)
                .map(|(_, content)| content.as_str())
                .filter(|id| self.spots.iter().any(|spot| spot.id == *id)),
            (Region::Side, Direction::Left) if !self.side_leading => self
                .side_exits
                .iter()
                .find(|(side, _)| *side == here.id)
                .map(|(_, content)| content.as_str())
                .filter(|id| self.spots.iter().any(|spot| spot.id == *id))
                .or_else(|| self.first_content()),
            _ => None,
        }
    }

    /// The open menu's first spot.
    fn menu(&self) -> Option<&str> {
        self.spots
            .iter()
            .filter(|spot| spot.region == Region::Menu)
            .min_by_key(|spot| spot.row)
            .map(|spot| spot.id.as_str())
    }

    /// The side column's entry spot, when it is on this screen.
    fn side(&self) -> Option<&str> {
        self.side_entry
            .as_deref()
            .filter(|id| self.spots.iter().any(|spot| spot.id == *id))
    }

    /// The bar's entry spot, or its first spot when none is lit.
    fn entry(&self) -> Option<&str> {
        self.bar_entry
            .as_deref()
            .filter(|id| self.spots.iter().any(|spot| spot.id == *id))
            .or_else(|| {
                self.spots
                    .iter()
                    .filter(|spot| spot.region == Region::Bar)
                    .min_by_key(|spot| (spot.row, spot.col))
                    .map(|spot| spot.id.as_str())
            })
    }

    /// The content's first spot: top row, leftmost column.
    fn first_content(&self) -> Option<&str> {
        self.spots
            .iter()
            .filter(|spot| spot.region == Region::Content)
            .min_by_key(|spot| (spot.row, spot.col))
            .map(|spot| spot.id.as_str())
    }
}

/// The spot in `row` whose column is closest to `col`; a tie goes left.
fn closest<'a>(row: impl Iterator<Item = &'a Spot>, col: u16) -> Option<&'a Spot> {
    row.min_by_key(|spot| (spot.col.abs_diff(col), spot.col))
}

#[cfg(test)]
mod tests {
    use super::Direction::*;
    use super::*;

    /// A bar of five and a page with an alert's close button above a two-column grid of four.
    fn map() -> FocusMap {
        FocusMap {
            spots: vec![
                Spot::bar("back", 0),
                Spot::bar("home", 1),
                Spot::bar("library", 2),
                Spot::bar("search", 3),
                Spot::bar("sign-out", 4),
                Spot::content("dismiss", 0, 1),
                Spot::content("a", 1, 0),
                Spot::content("b", 1, 1),
                Spot::content("c", 2, 0),
                Spot::content("d", 2, 1),
            ],
            bar_entry: Some("library".into()),
            ..FocusMap::default()
        }
    }

    #[test]
    fn left_and_right_stay_on_the_row_and_stop_at_its_ends() {
        let map = map();
        assert_eq!(map.step(Some("home"), Right), Some("library"));
        assert_eq!(map.step(Some("home"), Left), Some("back"));
        assert_eq!(map.step(Some("back"), Left), None);
        assert_eq!(map.step(Some("sign-out"), Right), None);
        assert_eq!(map.step(Some("a"), Right), Some("b"));
        assert_eq!(map.step(Some("b"), Right), None);
        assert_eq!(map.step(Some("dismiss"), Left), None);
    }

    #[test]
    fn up_and_down_keep_the_column() {
        let map = map();
        assert_eq!(map.step(Some("b"), Down), Some("d"));
        assert_eq!(map.step(Some("c"), Up), Some("a"));
        assert_eq!(
            map.step(Some("a"), Up),
            Some("dismiss"),
            "the closest column"
        );
        assert_eq!(map.step(Some("dismiss"), Down), Some("b"));
        assert_eq!(map.step(Some("d"), Down), None, "the last row");
    }

    #[test]
    fn the_bar_and_the_content_hand_over() {
        let map = map();
        assert_eq!(
            map.step(Some("dismiss"), Up),
            Some("library"),
            "to the lit item"
        );
        assert_eq!(map.step(Some("search"), Down), Some("dismiss"));
        assert_eq!(map.step(Some("library"), Up), None);
    }

    #[test]
    fn nothing_focused_starts_somewhere_sensible() {
        let map = map();
        assert_eq!(map.step(None, Down), Some("dismiss"));
        assert_eq!(map.step(None, Right), Some("dismiss"));
        assert_eq!(map.step(None, Up), Some("library"));
        assert_eq!(map.step(Some("not-on-this-screen"), Left), Some("library"));

        let bar_only = FocusMap {
            spots: vec![Spot::bar("home", 0), Spot::bar("library", 1)],
            bar_entry: None,
            ..FocusMap::default()
        };
        assert_eq!(bar_only.step(None, Down), Some("home"));
        assert_eq!(bar_only.step(Some("home"), Down), None);
        assert_eq!(FocusMap::default().step(None, Up), None);
    }

    #[test]
    fn a_stale_bar_entry_falls_back_to_the_first_bar_spot() {
        let map = FocusMap {
            spots: vec![Spot::bar("home", 0), Spot::content("a", 0, 0)],
            bar_entry: Some("gone".into()),
            ..FocusMap::default()
        };
        assert_eq!(map.step(Some("a"), Up), Some("home"));
    }

    #[test]
    fn the_side_column_is_entered_from_a_rows_end_and_left_to_its_section() {
        let map = FocusMap {
            spots: vec![
                Spot::bar("library", 0),
                Spot::content("a", 0, 0),
                Spot::content("b", 0, 1),
                Spot::content("m", 1, 0),
                Spot::side("index.A", 0),
                Spot::side("index.M", 1),
            ],
            bar_entry: Some("library".into()),
            side_entry: Some("index.A".into()),
            side_exits: vec![
                ("index.A".into(), "a".into()),
                ("index.M".into(), "m".into()),
            ],
            side_leading: false,
            ..FocusMap::default()
        };
        assert_eq!(map.step(Some("b"), Right), Some("index.A"));
        assert_eq!(map.step(Some("m"), Right), Some("index.A"));
        assert_eq!(map.step(Some("index.A"), Down), Some("index.M"));
        assert_eq!(map.step(Some("index.M"), Left), Some("m"));
        assert_eq!(map.step(Some("index.A"), Up), Some("library"));
        assert_eq!(map.step(Some("index.M"), Right), None);
    }

    /// The account menu, open under its avatar: the arrows stay in it, and Up from its first item is
    /// the way back to the avatar. Closed, the avatar is a spot of the bar as any other.
    #[test]
    fn an_open_menu_keeps_the_arrows() {
        let mut open = map();
        open.spots.push(Spot::menu("settings", 0));
        open.spots.push(Spot::menu("server", 1));
        open.spots.push(Spot::menu("leave", 2));
        open.menu_from = Some("sign-out".into());
        assert_eq!(open.step(Some("sign-out"), Down), Some("settings"));
        assert_eq!(open.step(Some("settings"), Down), Some("server"));
        assert_eq!(open.step(Some("server"), Down), Some("leave"));
        assert_eq!(open.step(Some("leave"), Down), None, "not to the page");
        assert_eq!(open.step(Some("leave"), Up), Some("server"));
        assert_eq!(open.step(Some("settings"), Up), Some("sign-out"));
        for id in ["settings", "server", "leave"] {
            for direction in [Left, Right] {
                assert_eq!(open.step(Some(id), direction), None, "{id} {direction:?}");
            }
        }
        for direction in [Up, Down, Left, Right] {
            assert_eq!(
                open.step(None, direction),
                Some("settings"),
                "{direction:?}"
            );
        }
        assert_eq!(open.step(Some("sign-out"), Left), Some("search"));
        assert_eq!(
            map().step(Some("sign-out"), Down),
            Some("dismiss"),
            "closed"
        );
    }

    /// The Account page: the section list leads the card. Left from a row's start enters it at
    /// the selected section, Right leaves it to the card's first control, Down from the bar lands
    /// on it, and Up and Down walk it.
    #[test]
    fn a_leading_side_column_is_entered_from_a_rows_start() {
        let map = FocusMap {
            spots: vec![
                Spot::bar("account", 0),
                Spot::side("section.profile", 0),
                Spot::side("section.devices", 1),
                Spot::content("rename", 0, 0),
                Spot::content("revoke", 0, 1),
                Spot::content("trusted", 1, 0),
            ],
            bar_entry: Some("account".into()),
            side_entry: Some("section.devices".into()),
            side_exits: vec![
                ("section.profile".into(), "rename".into()),
                ("section.devices".into(), "rename".into()),
            ],
            side_leading: true,
            ..FocusMap::default()
        };
        assert_eq!(map.step(Some("rename"), Left), Some("section.devices"));
        assert_eq!(map.step(Some("trusted"), Left), Some("section.devices"));
        assert_eq!(map.step(Some("revoke"), Left), Some("rename"));
        assert_eq!(map.step(Some("section.profile"), Right), Some("rename"));
        assert_eq!(
            map.step(Some("section.devices"), Up),
            Some("section.profile")
        );
        assert_eq!(map.step(Some("section.profile"), Up), Some("account"));
        assert_eq!(map.step(Some("account"), Down), Some("section.devices"));
        assert_eq!(map.step(Some("section.devices"), Left), None);
        assert_eq!(map.step(Some("revoke"), Right), None);
    }
}
