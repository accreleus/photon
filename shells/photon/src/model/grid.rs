//! The library grid's geometry: how many 2:3 tiles fit across, and where every heading and row of
//! tiles sits, so the view draws only the rows on screen (and a screen's margin) and spacers for
//! the rest. Pure and GPUI-free: lengths are points, the scroll position is the viewport's top in
//! content coordinates.
//!
//! The web client's grid is `repeat(auto-fill, minmax(160px, 1fr))` with an `s4` gap. Photon's
//! tiles are Home's instead (owner review 2026-11-26: "card sizes are different to Home"): one
//! tile size, `tile-w` points wide at 2:3, at every width; only the column count follows the width
//! (as many as fit), so a resize never rescales a tile. A tile is its 2:3 art alone: the name
//! shows over the art on hover or focus, not in a strip under it (owner review 2026-11-25). The token values are written out here (the model takes no
//! GPUI-side module); `screens.rs`'s tests check they match `design/tokens.json`.

use std::ops::Range;

/// A tile's width: the one tile size Home's rails use too (`tile-w`).
pub const TILE_W: f32 = crate::design::tokens::TILE_W;
/// A tile's 2:3 art over [`TILE_W`] (`cover-ratio`).
pub const TILE_H: f32 = TILE_W * crate::design::tokens::COVER_RATIO;
/// The gap between tiles, across and down (`gap: var(--s4)`).
pub const GAP: f32 = 16.0;
/// A source heading's row: the `h3` and its margins (`.src-head`, `s7` above, `s4` below).
pub const SOURCE_HEAD: f32 = 56.0;
/// A letter heading's row (`.lib-letter-h`).
pub const LETTER_HEAD: f32 = 40.0;

/// How the grid's items are grouped, in drawn order: headings, then runs of tiles. A run's
/// `start` and `len` index the library's flat item list.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(tag = "kind", rename_all = "snake_case"))]
pub enum Block {
    /// A source group's heading (`.src-head`): its title, the line beside it, how many it holds.
    Source {
        id: String,
        title: String,
        sub: String,
        count: usize,
    },
    /// A letter section's heading inside A–Z (`.lib-letter-h`).
    Letter { letter: char, count: usize },
    /// A run of tiles, wrapped into rows.
    Tiles { start: usize, len: usize },
}

/// One laid-out row.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    /// The block at this index of the blocks (a heading).
    Heading(usize),
    /// These items, left to right.
    Tiles(Range<usize>),
}

/// How the columns are chosen: as many [`TILE_W`] tiles as fit (the desktop), the TV
/// form's six fixed columns with its 40 pt canvas gap (§3.1; Couch mode), or a phone's: at least
/// the phone profile's three columns, more where [`TILE_W`] tiles fit (held landscape), the tiles
/// stretched to fill the row with the profile's 12 pt gap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub enum Fit {
    #[default]
    Fill,
    Tv,
    Phone,
}

impl Fit {
    /// The gap between tiles, across and down, in token points.
    pub fn gap(self) -> f32 {
        match self {
            Fit::Fill => GAP,
            Fit::Tv => crate::design::tv_points(crate::design::tokens::FORM_TV.gap),
            // The phone is laid out at scale 1 (`theme::Layout::DESKTOP`): its profile's points.
            Fit::Phone => crate::design::tokens::FORM_PHONE.gap,
        }
    }
}

/// The grid for one width.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub columns: usize,
    /// The gap between tiles, across and down ([`Fit::gap`]).
    pub gap: f32,
    pub tile_width: f32,
    pub tile_height: f32,
    /// Every row with its top, in order; `height` is the total.
    pub rows: Vec<(f32, f32, Row)>,
    pub height: f32,
}

/// The room (token points) a heading row keeps under its words for the tiles below it: on the
/// TV form a focused tile grows toward the viewer (`design::focus_growth`) and its ring reaches
/// past that (`design::ring_reach`), so the first row's raised ring would touch the heading
/// without it; none elsewhere. Part of the heading row's height, so the grid's virtualization
/// and the drawn heading (`library_view`, which pads its foot by it) agree.
pub fn heading_room(fit: Fit, tile_height: f32) -> f32 {
    match fit {
        Fit::Tv => {
            let (_, grow) = crate::design::focus_growth(true, 0.0, tile_height);
            grow + crate::design::ring_reach(true, false)
        }
        Fit::Fill | Fit::Phone => 0.0,
    }
}

/// How many columns fit in `width`, at least one.
pub fn columns_for(width: f32) -> usize {
    columns_in(width, Fit::Fill)
}

/// How many columns `fit` gives in `width`, at least one.
pub fn columns_in(width: f32, fit: Fit) -> usize {
    match fit {
        Fit::Fill => (((width + GAP) / (TILE_W + GAP)).floor() as usize).max(1),
        Fit::Tv => crate::design::tokens::FORM_TV.columns as usize,
        Fit::Phone => {
            let gap = fit.gap();
            (((width + gap) / (TILE_W + gap)).floor() as usize)
                .max(crate::design::tokens::FORM_PHONE.columns as usize)
        }
    }
}

impl Layout {
    /// Lay `blocks` out across `width` points.
    pub fn new(blocks: &[Block], width: f32) -> Layout {
        Layout::fit(blocks, width, Fit::Fill)
    }

    /// Lay `blocks` out across `width` points, the columns as `fit` chooses them.
    pub fn fit(blocks: &[Block], width: f32, fit: Fit) -> Layout {
        let columns = columns_in(width, fit);
        let gap = fit.gap();
        let (tile_width, tile_height) = match fit {
            // Home's tile, whatever the width: the row is left-aligned, the rest of it empty.
            Fit::Fill => (TILE_W, TILE_H),
            Fit::Tv | Fit::Phone => {
                let across = (width - gap * (columns as f32 - 1.0)) / columns as f32;
                let tile_width = across.max(1.0);
                (tile_width, (tile_width * 1.5).round())
            }
        };
        let room = heading_room(fit, tile_height);
        let mut rows = Vec::new();
        let mut y = 0.0;
        for (index, block) in blocks.iter().enumerate() {
            match block {
                Block::Source { .. } => {
                    rows.push((y, SOURCE_HEAD + room, Row::Heading(index)));
                    y += SOURCE_HEAD + room;
                }
                Block::Letter { .. } => {
                    rows.push((y, LETTER_HEAD + room, Row::Heading(index)));
                    y += LETTER_HEAD + room;
                }
                Block::Tiles { start, len } => {
                    let end = start + len;
                    let mut first = *start;
                    while first < end {
                        let last = (first + columns).min(end);
                        rows.push((y, tile_height, Row::Tiles(first..last)));
                        y += tile_height + gap;
                        first = last;
                    }
                }
            }
        }
        Layout {
            columns,
            gap,
            tile_width,
            tile_height,
            rows,
            height: y,
        }
    }

    /// The rows to draw for a viewport `top..top + height`: those on it plus one viewport's
    /// margin either way (as the art asks: `core::artwork::rows_wanted`). With no height yet,
    /// enough rows for a first screen.
    pub fn rows_near(&self, top: f32, height: f32) -> Range<usize> {
        let height = if height > 0.0 { height } else { 900.0 };
        let (from, to) = (top - height, top + 2.0 * height);
        let first = self
            .rows
            .iter()
            .position(|(y, h, _)| y + h >= from)
            .unwrap_or(self.rows.len());
        let last = self
            .rows
            .iter()
            .rposition(|(y, _, _)| *y <= to)
            .map_or(first, |last| last + 1);
        first..last.max(first)
    }

    /// The items in `rows`, in order.
    pub fn items_in(&self, rows: Range<usize>) -> Vec<usize> {
        self.rows[rows]
            .iter()
            .filter_map(|(_, _, row)| match row {
                Row::Tiles(items) => Some(items.clone()),
                Row::Heading(_) => None,
            })
            .flatten()
            .collect()
    }

    /// Each item's top and bottom, by item index (for `core::artwork::rows_wanted`).
    pub fn item_spans(&self, count: usize) -> Vec<(f32, f32)> {
        let mut spans = vec![(0.0, 0.0); count];
        for (y, h, row) in &self.rows {
            if let Row::Tiles(items) = row {
                for item in items.clone() {
                    if let Some(span) = spans.get_mut(item) {
                        *span = (*y, y + h);
                    }
                }
            }
        }
        spans
    }

    /// The visible and prefetch item ranges for `viewport` (`(top, bottom)`), matching
    /// `quasar_client_core::artwork::rows_wanted(&self.item_spans(count), viewport, count, ahead)`
    /// directly over laid-out tile rows without allocating a count-sized spans `Vec` or `HashSet`.
    pub fn items_wanted(
        &self,
        viewport: (f32, f32),
        count: usize,
        ahead: usize,
    ) -> (Range<usize>, Range<usize>) {
        let (top, bottom) = viewport;
        let margin = (bottom - top).max(0.0);
        if count == 0 || margin <= 0.0 {
            let visible = 0..ahead.min(count);
            return (
                visible.clone(),
                visible.end..(visible.end + ahead).min(count),
            );
        }
        let from = top - margin;
        let to = bottom + margin;
        let mut first: Option<usize> = None;
        let mut last: Option<usize> = None;
        for (y, h, row) in &self.rows {
            if y + h >= from && *y <= to {
                if let Row::Tiles(items) = row {
                    let s = items.start;
                    let e = items.end.min(count);
                    if s < e {
                        first = Some(first.map_or(s, |f| f.min(s)));
                        last = Some(last.map_or(e - 1, |l| l.max(e - 1)));
                    }
                }
            }
        }
        let (Some(first), Some(last)) = (first, last) else {
            return (0..0, 0..ahead.min(count));
        };
        let end = (last + 1).min(count);
        (first.min(end)..end, end..(end + ahead).min(count))
    }

    /// The top of the row holding `item`.
    pub fn item_top(&self, item: usize) -> Option<(f32, f32)> {
        self.rows.iter().find_map(|(y, h, row)| match row {
            Row::Tiles(items) if items.contains(&item) => Some((*y, *h)),
            _ => None,
        })
    }

    /// The top of the first heading of letter `letter`.
    pub fn letter_top(&self, blocks: &[Block], letter: char) -> Option<f32> {
        self.rows.iter().find_map(|(y, _, row)| match row {
            Row::Heading(index) => match blocks.get(*index) {
                Some(Block::Letter { letter: l, .. }) if *l == letter => Some(*y),
                _ => None,
            },
            Row::Tiles(_) => None,
        })
    }

    /// The scroll top that brings the span `top..top + height` fully into a viewport at
    /// `viewport_top` of `viewport_height`, moving as little as possible; `None` if it is in view.
    pub fn reveal(top: f32, height: f32, viewport_top: f32, viewport_height: f32) -> Option<f32> {
        if viewport_height <= 0.0 {
            return None;
        }
        if top < viewport_top {
            Some(top)
        } else if top + height > viewport_top + viewport_height {
            Some(top + height - viewport_height)
        } else {
            None
        }
    }

    /// Which item row (counting tile rows only, from 0) and column `item` is in: the focus map's
    /// place for the tile.
    pub fn place(blocks: &[Block], columns: usize) -> Vec<(usize, usize)> {
        let columns = columns.max(1);
        let mut out = Vec::new();
        let mut row = 0;
        for block in blocks {
            if let Block::Tiles { len, .. } = block {
                for index in 0..*len {
                    out.push((row + index / columns, index % columns));
                }
                row += len.div_ceil(columns);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiles(start: usize, len: usize) -> Block {
        Block::Tiles { start, len }
    }

    /// On the TV form a heading row keeps room under its words for the first row's focused tile
    /// (its growth and its ring), and the rows below move down by it; the desktop's and the
    /// phone's headings keep their own height.
    #[test]
    fn a_tv_heading_keeps_room_for_the_raised_ring_below_it() {
        let source = Block::Source {
            id: "s".into(),
            title: "Steam".into(),
            sub: String::new(),
            count: 6,
        };
        let blocks = [source, tiles(0, 6)];
        let layout = Layout::fit(&blocks, 1000.0, Fit::Tv);
        let room = heading_room(Fit::Tv, layout.tile_height);
        let (_, grow) = crate::design::focus_growth(true, layout.tile_width, layout.tile_height);
        assert!(room >= grow + crate::design::ring_reach(true, false) - 1e-3);
        assert_eq!(layout.rows[0].1, SOURCE_HEAD + room);
        assert_eq!(layout.rows[1].0, SOURCE_HEAD + room);
        for fit in [Fit::Fill, Fit::Phone] {
            let layout = Layout::fit(&blocks, 1000.0, fit);
            assert_eq!(heading_room(fit, layout.tile_height), 0.0);
            assert_eq!(layout.rows[0].1, SOURCE_HEAD);
        }
    }

    /// The TV form (Couch mode): six fixed columns at any width, its 40 pt canvas gap in token
    /// points between them, the tiles sharing the rest.
    #[test]
    fn the_tv_form_has_six_fixed_columns() {
        for width in [600.0, 1000.0, 1800.0] {
            let layout = Layout::fit(&[tiles(0, 14)], width, Fit::Tv);
            assert_eq!(layout.columns, 6);
            assert_eq!(columns_in(width, Fit::Tv), 6);
            let gap = 40.0 / 1.93;
            assert!((layout.gap - gap).abs() < 1e-3, "{}", layout.gap);
            let across = layout.tile_width * 6.0 + layout.gap * 5.0;
            assert!((across - width).abs() < 1e-2, "{across} for {width}");
            // 14 tiles: three rows.
            assert_eq!(layout.rows.len(), 3);
        }
        // The desktop's fill is unchanged.
        assert_eq!(
            Layout::new(&[], 1024.0),
            Layout::fit(&[], 1024.0, Fit::Fill)
        );
        assert_eq!(Layout::new(&[], 1024.0).gap, GAP);
    }

    /// Home's tile at every width (owner review 2026-11-26): only the column count follows it.
    #[test]
    fn the_tile_is_homes_at_every_width_and_only_the_columns_change() {
        assert_eq!(TILE_W, crate::model::home::TILE_W);
        assert_eq!(TILE_H, crate::model::home::TILE_ART_H);
        assert_eq!(columns_for(100.0), 1);
        assert_eq!(columns_for(128.0), 1);
        assert_eq!(columns_for(272.0), 2);
        assert_eq!(columns_for(1000.0), 7);
        for width in [300.0, 744.0, 1000.0, 1056.0, 1600.0, 2400.0] {
            let layout = Layout::new(&[tiles(0, 40)], width);
            assert_eq!((layout.tile_width, layout.tile_height), (128.0, 192.0));
            let used = layout.columns as f32 * (TILE_W + GAP) - GAP;
            assert!(used <= width && width - used < TILE_W + GAP, "{width}");
        }
    }

    #[test]
    fn headings_and_runs_wrap_into_rows() {
        let blocks = vec![
            Block::Source {
                id: "src-provider-steam".into(),
                title: "Steam".into(),
                sub: "via Steam".into(),
                count: 7,
            },
            tiles(0, 7),
            Block::Source {
                id: "src-manual".into(),
                title: "Manual".into(),
                sub: String::new(),
                count: 2,
            },
            tiles(7, 2),
        ];
        let layout = Layout::new(&blocks, 520.0); // three columns
        let kinds: Vec<_> = layout.rows.iter().map(|(_, _, row)| row.clone()).collect();
        assert_eq!(
            kinds,
            vec![
                Row::Heading(0),
                Row::Tiles(0..3),
                Row::Tiles(3..6),
                Row::Tiles(6..7),
                Row::Heading(2),
                Row::Tiles(7..9),
            ]
        );
        let spans = layout.item_spans(9);
        assert_eq!(spans[0].0, SOURCE_HEAD);
        assert_eq!(spans[3].0, SOURCE_HEAD + layout.tile_height + GAP);
        assert_eq!(
            Layout::place(&blocks, 3),
            vec![
                (0, 0),
                (0, 1),
                (0, 2),
                (1, 0),
                (1, 1),
                (1, 2),
                (2, 0),
                (3, 0),
                (3, 1)
            ]
        );
    }

    #[test]
    fn only_rows_near_the_viewport_are_drawn() {
        let layout = Layout::new(&[tiles(0, 600)], 712.0); // 120 rows of 5
        assert_eq!(layout.columns, 5);
        assert_eq!(layout.rows.len(), 120);
        let row = layout.tile_height + GAP;
        let near = layout.rows_near(50.0 * row, 3.0 * row);
        // One viewport above and one below: rows 47..56 or so, never the whole list.
        assert!(near.start >= 46 && near.start <= 47, "{near:?}");
        assert!(near.end >= 55 && near.end <= 57, "{near:?}");
        assert_eq!(layout.items_in(near.clone()).len(), near.len() * 5);
        // Before the first layout, a first screen.
        assert!(layout.rows_near(0.0, 0.0).len() < 10);
    }

    #[test]
    fn reveal_moves_as_little_as_it_can() {
        assert_eq!(Layout::reveal(100.0, 50.0, 0.0, 400.0), None);
        assert_eq!(Layout::reveal(100.0, 50.0, 120.0, 400.0), Some(100.0));
        assert_eq!(Layout::reveal(500.0, 50.0, 0.0, 400.0), Some(150.0));
    }

    #[test]
    fn a_letter_jump_lands_on_its_heading() {
        let blocks = vec![
            Block::Letter {
                letter: 'A',
                count: 2,
            },
            tiles(0, 2),
            Block::Letter {
                letter: 'B',
                count: 1,
            },
            tiles(2, 1),
        ];
        let layout = Layout::new(&blocks, 400.0);
        assert_eq!(layout.letter_top(&blocks, 'A'), Some(0.0));
        assert_eq!(
            layout.letter_top(&blocks, 'B'),
            Some(LETTER_HEAD + layout.tile_height + GAP)
        );
        assert_eq!(layout.letter_top(&blocks, 'Z'), None);
    }

    /// A phone's grid: at least its profile's three columns, stretched to fill the row with its
    /// 12 pt gap, more columns where desktop tiles would fit (held landscape).
    #[test]
    fn a_phone_fills_at_least_three_stretched_columns() {
        let blocks = [Block::Tiles { start: 0, len: 7 }];
        let gap = crate::design::tokens::FORM_PHONE.gap;
        for width in [338.0_f32, 370.0, 434.0] {
            let layout = Layout::fit(&blocks, width, Fit::Phone);
            assert_eq!(layout.columns, 3, "{width}");
            let used = layout.columns as f32 * (layout.tile_width + gap) - gap;
            assert!((used - width).abs() < 0.5, "{width}: {used}");
            assert!(layout.tile_height > layout.tile_width);
        }
        let wide = Layout::fit(&blocks, 750.0, Fit::Phone);
        assert_eq!(wide.columns, columns_in(750.0, Fit::Fill).max(3));
        assert!(wide.columns > 3 && wide.tile_width >= TILE_W);
    }

    #[test]
    fn item_spans_and_rows_wanted_pin_multi_block_visibility() {
        let blocks = vec![
            Block::Source {
                id: "src-provider-steam".into(),
                title: "Steam".into(),
                sub: "via Steam".into(),
                count: 25,
            },
            Block::Letter {
                letter: 'A',
                count: 12,
            },
            tiles(0, 12),
            Block::Letter {
                letter: 'B',
                count: 13,
            },
            tiles(12, 13),
            Block::Source {
                id: "src-manual".into(),
                title: "Manual".into(),
                sub: String::new(),
                count: 15,
            },
            tiles(25, 15),
        ];
        let count = 40;
        let layout = Layout::new(&blocks, 712.0); // 5 columns
        let spans = layout.item_spans(count);
        let ahead = 2 * layout.columns;
        // Zero-height viewport falls back to first `ahead` visible + next `ahead` prefetched.
        assert_eq!(
            quasar_client_core::artwork::rows_wanted(&[], (0.0, 0.0), count, ahead),
            (0..10, 10..20)
        );
        // Top of grid, middle, and bottom viewports.
        let (vis_top, pre_top) =
            quasar_client_core::artwork::rows_wanted(&spans, (0.0, 300.0), count, ahead);
        assert_eq!(vis_top.start, 0);
        assert_eq!(pre_top.start, vis_top.end);
        let (vis_mid, pre_mid) = quasar_client_core::artwork::rows_wanted(
            &spans,
            (layout.height * 0.4, layout.height * 0.4 + 300.0),
            count,
            ahead,
        );
        assert!(vis_mid.start > 0 && vis_mid.end <= count);
        assert_eq!(pre_mid, vis_mid.end..(vis_mid.end + ahead).min(count));

        // `items_wanted` agrees byte-for-byte with `rows_wanted(&item_spans)` across viewports.
        for vp in [
            (0.0, 0.0),
            (0.0, 300.0),
            (0.0, 900.0),
            (layout.height * 0.4, layout.height * 0.4 + 300.0),
            (layout.height - 200.0, layout.height + 100.0),
            (layout.height + 5000.0, layout.height + 5300.0),
        ] {
            let expected = if vp.1 - vp.0 > 0.0 {
                quasar_client_core::artwork::rows_wanted(&spans, vp, count, ahead)
            } else {
                quasar_client_core::artwork::rows_wanted(&[], vp, count, ahead)
            };
            assert_eq!(layout.items_wanted(vp, count, ahead), expected, "{vp:?}");
        }
    }
}
