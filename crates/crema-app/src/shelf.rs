//! Where the bursts sit on their page: each a header, then its frames in rows of tiles, one
//! under another.
//!
//! ```text
//!   PADDING
//!   | header: group, time, what it was judged by, button |   HEADER_H
//!   | tile | GAP | tile | GAP | tile |                       <- tile_h
//!   | name |     | name |     | name |                       <- LABEL
//!   | why  |     | why  |     | why  |                       <- CAPTION_H
//!                  GAP
//!   | tile | ...                                              row_h
//!                  BLOCK_GAP
//!   | header ...
//! ```

use std::ops::Range;

use crate::grid::{GAP, LABEL, Layout, PADDING};

/// The line above a burst's frames.
pub const HEADER_H: f32 = 40.0;
/// The line under a tile that says what is said of the frame.
pub const CAPTION_H: f32 = 18.0;
/// Space under a burst, before the next.
pub const BLOCK_GAP: f32 = 16.0;
/// How much larger than the grid's own tiles the frames of a burst are drawn.
pub const LARGER_BY: u32 = 48;

#[derive(Clone, Debug, PartialEq)]
pub struct Shelf {
    /// The tiles: their count a row, their size, and the height of a row of them.
    pub layout: Layout,
    /// Where each burst starts, and one more for where the last ends.
    tops: Vec<f32>,
    counts: Vec<usize>,
}

impl Shelf {
    /// The shelf for bursts of `counts` frames, on a page `width` wide, drawn `LARGER_BY`
    /// larger than a grid of tiles of `thumb`.
    pub fn new(
        width: f32,
        height: f32,
        thumb: u32,
        counts: impl IntoIterator<Item = usize>,
    ) -> Shelf {
        let tile = Layout::new(width, thumb.saturating_add(LARGER_BY))
            .within_height(height - HEADER_H - CAPTION_H);
        let layout = Layout {
            row_h: tile.tile_h + LABEL + CAPTION_H + GAP,
            ..tile
        };
        let counts: Vec<usize> = counts.into_iter().collect();
        let mut tops = Vec::with_capacity(counts.len() + 1);
        let mut at = PADDING;
        for &count in &counts {
            tops.push(at);
            at += HEADER_H + layout.rows(count) as f32 * layout.row_h - GAP + BLOCK_GAP;
        }
        tops.push(at);
        Shelf {
            layout,
            tops,
            counts,
        }
    }

    pub fn groups(&self) -> usize {
        self.counts.len()
    }

    /// The height of everything.
    pub fn height(&self) -> f32 {
        self.tops.last().copied().unwrap_or(PADDING) + PADDING - BLOCK_GAP
    }

    pub fn top(&self, group: usize) -> f32 {
        self.tops[group]
    }

    /// Where the tiles of a burst start, under its header.
    pub fn tiles_top(&self, group: usize) -> f32 {
        self.tops[group] + HEADER_H
    }

    /// The rows of tiles a burst has.
    pub fn rows(&self, group: usize) -> usize {
        self.layout.rows(self.counts[group])
    }

    /// The bursts that intersect the viewport at `scroll_y`.
    pub fn visible(&self, scroll_y: f32, viewport_h: f32) -> Range<usize> {
        let groups = self.groups();
        let first = self.tops[1..=groups].partition_point(|&end| end - BLOCK_GAP < scroll_y);
        let last = self.tops[..groups].partition_point(|&top| top < scroll_y + viewport_h);
        first..last.max(first)
    }

    /// Build tiles and request thumbnails for one extra burst on each side.
    pub fn buffered(&self, scroll_y: f32, viewport_h: f32) -> Range<usize> {
        let seen = self.visible(scroll_y, viewport_h);
        seen.start.saturating_sub(1)..(seen.end + 1).min(self.groups())
    }

    /// The scroll offset that brings the tile of `frame` in `group` into view, or `None`
    /// when it already is fully visible. Where the burst's header fits too, it shows too.
    pub fn reveal(
        &self,
        group: usize,
        frame: usize,
        scroll_y: f32,
        viewport_h: f32,
    ) -> Option<f32> {
        let top = self.tiles_top(group) + (frame / self.layout.columns) as f32 * self.layout.row_h;
        let bottom = top + self.layout.row_h - GAP;
        let header = self.tops[group];
        if top < scroll_y {
            let from = if bottom - header <= viewport_h {
                header
            } else {
                top
            };
            Some((from - PADDING).max(0.0))
        } else if bottom > scroll_y + viewport_h {
            Some((bottom + PADDING - viewport_h).max(0.0))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shelf(counts: &[usize]) -> Shelf {
        Shelf::new(1000.0, 700.0, 192, counts.iter().copied())
    }

    #[test]
    fn frames_are_drawn_larger_than_the_grids_tiles() {
        let grid = Layout::new(1000.0, 192);
        let shelf = shelf(&[5]);
        assert!(shelf.layout.cell_w > grid.cell_w);
        assert!(shelf.layout.tile_h > grid.tile_h);
    }

    #[test]
    fn a_burst_takes_a_header_and_as_many_rows_as_its_frames_need() {
        let shelf = shelf(&[3, 9]);
        let columns = shelf.layout.columns;
        assert_eq!(shelf.rows(0), 3_usize.div_ceil(columns));
        assert_eq!(shelf.rows(1), 9_usize.div_ceil(columns));
        let row = shelf.layout.row_h;
        let first = HEADER_H + shelf.rows(0) as f32 * row - GAP + BLOCK_GAP;
        assert_eq!(shelf.top(0), PADDING);
        assert!((shelf.top(1) - (PADDING + first)).abs() < 0.01);
        assert!(shelf.height() > shelf.top(1));
    }

    #[test]
    fn nothing_on_the_shelf_has_no_height_to_scroll() {
        let shelf = shelf(&[]);
        assert_eq!(shelf.groups(), 0);
        assert_eq!(shelf.visible(0.0, 800.0), 0..0);
        assert!(shelf.height() <= PADDING * 2.0);
    }

    #[test]
    fn only_the_bursts_in_view_are_visible() {
        let shelf = shelf(&[5; 100]);
        let (second, third) = (shelf.top(1), shelf.top(2));
        let viewport = third - second + 10.0;
        let seen = shelf.visible(second, viewport);
        assert_eq!(seen.start, 1);
        assert!(seen.end >= 3 && seen.end <= 4, "{seen:?}");
        assert_eq!(shelf.visible(0.0, 100.0), 0..1);
        assert_eq!(
            shelf.visible(0.0, 1.0),
            0..0,
            "the first burst starts below that"
        );
        let end = shelf.height();
        let last = shelf.visible(end - 100.0, 100.0);
        assert_eq!(last.end, 100);
        assert_eq!(last.start, 99);
        assert_eq!(shelf.visible(end + 5000.0, 100.0).len(), 0);
    }

    #[test]
    fn a_tile_out_of_view_is_scrolled_to_and_one_in_view_is_left() {
        let shelf = shelf(&[5; 20]);
        let viewport = 700.0;
        assert_eq!(shelf.reveal(0, 0, 0.0, viewport), None);
        let down = shelf.reveal(10, 0, 0.0, viewport).expect("far below");
        assert!(down > 0.0);
        assert_eq!(shelf.reveal(10, 0, down, viewport), None);
        let up = shelf.reveal(0, 0, shelf.top(10), viewport).expect("above");
        assert_eq!(up, 0.0);
    }

    #[test]
    fn a_tile_just_below_the_bottom_edge_is_brought_up_to_it() {
        let shelf = shelf(&[5; 20]);
        let viewport = 300.0;
        let at = shelf
            .reveal(3, 0, shelf.top(3) - 100.0, viewport)
            .expect("hangs below");
        assert!(at > shelf.top(3) - 100.0);
    }
}
