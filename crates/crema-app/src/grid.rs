use std::ops::Range;

/// Space between cells and around the grid, in logical pixels.
pub const GAP: f32 = 8.0;
pub const PADDING: f32 = 10.0;
/// The file name line under each tile.
pub const LABEL: f32 = 20.0;
pub const MIN_THUMB: u32 = 96;
pub const MAX_THUMB: u32 = 448;
pub const THUMB_STEP: u32 = 32;

/// Where every cell of the grid sits, given the grid's width and the thumbnail size. Columns
/// stretch to fill the width. Tiles are 4:3 when a full row fits the window.
///
/// ```text
///   PADDING
///   | tile | GAP | tile | GAP | tile |   <- tile_h
///   | name |     | name |     | name |   <- LABEL
///                  GAP
///   | tile | ...                          row_h = tile_h + LABEL + GAP
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub columns: usize,
    pub cell_w: f32,
    pub tile_h: f32,
    pub row_h: f32,
}

impl Layout {
    pub fn new(width: f32, thumb: u32) -> Layout {
        let thumb = thumb as f32;
        let inner = (width - 2.0 * PADDING).max(1.0);
        let columns = (((inner + GAP) / (thumb + GAP)).floor() as usize).max(1);
        let cell_w = (inner - GAP * (columns - 1) as f32) / columns as f32;
        let tile_h = (cell_w * 0.75).round();
        Layout {
            columns,
            cell_w,
            tile_h,
            row_h: tile_h + LABEL + GAP,
        }
    }

    /// Keep the whole photo and its name in view when the user selects a row.
    pub fn within_height(mut self, height: f32) -> Self {
        self.tile_h = self.tile_h.min((height - LABEL - 2.0 * PADDING).max(1.0));
        self.row_h = self.tile_h + LABEL + GAP;
        self
    }

    pub fn rows(&self, count: usize) -> usize {
        count.div_ceil(self.columns)
    }

    pub fn content_height(&self, count: usize) -> f32 {
        self.rows(count) as f32 * self.row_h + 2.0 * PADDING - GAP
    }

    pub fn row_top(&self, row: usize) -> f32 {
        PADDING + row as f32 * self.row_h
    }

    /// Rows that intersect the viewport at `scroll_y`, clamped to the rows that exist.
    pub fn visible_rows(&self, scroll_y: f32, viewport_h: f32, count: usize) -> Range<usize> {
        let rows = self.rows(count);
        let first = ((scroll_y - PADDING).max(0.0) / self.row_h).floor() as usize;
        let last = ((scroll_y + viewport_h - PADDING).max(0.0) / self.row_h).ceil() as usize;
        first.min(rows)..last.clamp(first.min(rows), rows)
    }

    /// Indices of the assets in `rows`.
    pub fn indices(&self, rows: Range<usize>, count: usize) -> Range<usize> {
        (rows.start * self.columns).min(count)..(rows.end * self.columns).min(count)
    }

    /// Rows a screen of `viewport_h` holds, at least one.
    pub fn rows_per_screen(&self, viewport_h: f32) -> usize {
        ((viewport_h / self.row_h).floor() as usize).max(1)
    }

    /// The offset in `to` that keeps the items at the top of the view when the grid is laid
    /// out as `to` instead. Coming back gives the same offset again.
    pub fn carry(&self, scroll_y: f32, to: &Layout) -> f32 {
        let height_per_item = |layout: &Layout| layout.row_h / layout.columns as f32;
        scroll_y * height_per_item(to) / height_per_item(self)
    }

    /// The scroll offset that brings the row of `index` into view, or `None` when it already
    /// is fully visible.
    pub fn reveal(&self, index: usize, scroll_y: f32, viewport_h: f32) -> Option<f32> {
        let top = self.row_top(index / self.columns);
        let bottom = top + self.row_h - GAP;
        if top < scroll_y {
            Some((top - PADDING).max(0.0))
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

    #[test]
    fn columns_fill_the_width() {
        let layout = Layout::new(1000.0, 192);
        assert_eq!(layout.columns, 4);
        let used = layout.columns as f32 * layout.cell_w + GAP * 3.0 + 2.0 * PADDING;
        assert!((used - 1000.0).abs() < 0.01, "{used}");
        assert!(layout.cell_w >= 192.0);
        assert_eq!(layout.tile_h, (layout.cell_w * 0.75).round());
    }

    #[test]
    fn a_narrow_grid_still_has_one_column() {
        assert_eq!(Layout::new(50.0, 192).columns, 1);
        assert_eq!(Layout::new(0.0, 192).columns, 1);
    }

    #[test]
    fn the_largest_thumbnails_fit_the_shortest_window_with_the_sidebar_open() {
        let (width, height) = (439.0, 268.0);
        let layout = Layout::new(width, MAX_THUMB).within_height(height);
        assert!(layout.cell_w + 2.0 * PADDING <= width);
        assert!(layout.content_height(1) <= height);
        assert_eq!(layout.reveal(0, 0.0, height), None);
        for cell in 1..10 {
            let scroll = layout.reveal(cell, 0.0, height).unwrap();
            assert_eq!(layout.reveal(cell, scroll, height), None);
        }
    }

    #[test]
    fn rows_round_up() {
        let layout = Layout::new(1000.0, 192);
        assert_eq!(layout.rows(0), 0);
        assert_eq!(layout.rows(1), 1);
        assert_eq!(layout.rows(4), 1);
        assert_eq!(layout.rows(5), 2);
        assert_eq!(layout.rows(3456), 864);
    }

    fn fixed() -> Layout {
        Layout {
            columns: 5,
            cell_w: 100.0,
            tile_h: 72.0,
            row_h: 100.0,
        }
    }

    #[test]
    fn visible_rows_from_scroll_offset() {
        let layout = fixed();
        assert_eq!(layout.visible_rows(0.0, 450.0, 3456), 0..5);
        assert_eq!(layout.visible_rows(PADDING + 250.0, 450.0, 3456), 2..7);
        assert_eq!(layout.visible_rows(PADDING + 200.0, 400.0, 3456), 2..6);
        assert_eq!(layout.visible_rows(PADDING + 199.0, 400.0, 3456), 1..6);
        assert_eq!(
            layout.visible_rows(1_000_000.0, 400.0, 3456),
            692..692,
            "past the end is empty"
        );
        assert_eq!(layout.visible_rows(0.0, 400.0, 12), 0..3, "clamped to rows");
        assert_eq!(layout.visible_rows(0.0, 400.0, 0), 0..0);
    }

    #[test]
    fn indices_of_rows_clamp_to_count() {
        let layout = fixed();
        assert_eq!(layout.indices(2..4, 3456), 10..20);
        assert_eq!(layout.indices(2..4, 13), 10..13);
        assert_eq!(layout.indices(3..5, 13), 13..13);
    }

    #[test]
    fn reveal_scrolls_only_when_the_row_is_cut_off() {
        let layout = fixed();
        assert_eq!(layout.reveal(0, 0.0, 450.0), None);
        assert_eq!(layout.reveal(17, 0.0, 450.0), None, "row 3 ends at 402");
        assert!(layout.reveal(22, 0.0, 450.0).is_some(), "row 4 ends at 502");
        assert_eq!(
            layout.reveal(27, 0.0, 450.0),
            Some(PADDING + 600.0 - GAP + PADDING - 450.0),
            "row 5 is scrolled to the bottom edge"
        );
        assert_eq!(
            layout.reveal(3, 300.0, 450.0),
            Some(0.0),
            "row 0 back to the top"
        );
        assert_eq!(layout.reveal(17, 600.0, 450.0), Some(300.0));
    }

    #[test]
    fn content_height_covers_every_row() {
        let layout = fixed();
        let height = layout.content_height(3456);
        let last = layout.row_top(layout.rows(3456) - 1) + layout.row_h - GAP;
        assert_eq!(height, last + PADDING);
    }

    #[test]
    fn carrying_an_offset_keeps_the_top_items_and_comes_back() {
        let (five, four) = (Layout::new(1100.0, 192), Layout::new(900.0, 192));
        assert_eq!((five.columns, four.columns), (5, 4));
        let y = five.row_top(80);
        let carried = five.carry(y, &four);
        assert_eq!(four.visible_rows(carried, 600.0, 3456).start, 100);
        assert!((four.carry(carried, &five) - y).abs() < 0.01);
        assert_eq!(five.carry(0.0, &four), 0.0);
    }
}
