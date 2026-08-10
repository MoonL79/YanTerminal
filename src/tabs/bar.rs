//! Tab-bar layout, cell geometry, and hit-testing (pure math).
//!
//! Task 15 draws a renderer-drawn tab bar along the dock edge. All the
//! geometry — where the bar sits, how the tab grid splits it into cells, and
//! where the mouse is pointing — is computed here as pure functions so it is
//! unit-testable without a window. The renderer consumes the resulting
//! [`TabBarCell`] rects; the wndproc consumes [`layout_rects`] / [`tab_index_at`]
//! / [`close_button_at`].
//!
//! The grid mirrors [`super::matrix::TabMatrix`]: row-major for Top/Bottom
//! docks (`fixed` = tabs per row), column-major for Left/Right docks (`fixed` =
//! tabs per column).

use crate::config::model::Dock;

/// Reference tab-bar text line height (DIPs) that the fixed bar dimensions
/// below are tuned for — the default 12pt terminal font measures ≈24px. The
/// actual bar thickness scales from the CONFIGURED tab font's line height, so
/// a larger tab font grows the bar instead of clipping the titles.
pub const REF_TAB_LINE_H: f32 = 24.0;
/// Tab-bar thickness per grid column for Left/Right docks at the reference
/// line height.
pub const TAB_BAR_COL_W: f32 = 120.0;
/// Close "×" hit box: a square in the top-right corner of a tab cell.
pub const CLOSE_BUTTON_SIZE: f32 = 14.0;

/// Scale the reference bar dimensions to the tab font's actual line height.
/// Never shrinks below the tuned value (a smaller tab font keeps the layout).
pub fn tab_scale(tab_line_h: f32) -> f32 {
    (tab_line_h / REF_TAB_LINE_H).max(1.0)
}

/// A tab as the renderer's tab bar draws it, in matrix order (id + title +
/// active flag). Rectangles are attached by [`tab_cells`], which needs the
/// client geometry the manager does not know about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabBarItem {
    /// The tab id (a `TabId(u32)` widened to usize for the pure layer).
    pub id: usize,
    /// The display title.
    pub title: String,
    /// Whether this is the active tab.
    pub active: bool,
}

/// One drawn tab: an absolute client rect plus the title/active state.
#[derive(Debug, Clone, PartialEq)]
pub struct TabBarCell {
    /// `(x, y, w, h)` in DIPs, absolute client coordinates.
    pub rect: (f32, f32, f32, f32),
    /// The display title.
    pub title: String,
    /// Whether this is the active tab.
    pub active: bool,
}

/// Split the client area into `(tab_rect, terminal_rect)` for the dock.
///
/// Top/Bottom bars are `dims.0` rows of `tab_line_h` (the tab font's measured
/// line height — [`REF_TAB_LINE_H`] at the reference); Left/Right bars are
/// `dims.1` columns of `TAB_BAR_COL_W × tab_scale(tab_line_h)`. The terminal
/// takes the remaining space (clamped to zero if the bar would exceed the
/// client).
pub fn layout_rects(
    dock: Dock,
    dims: (usize, usize),
    client_w: f32,
    client_h: f32,
    tab_line_h: f32,
) -> ((f32, f32, f32, f32), (f32, f32, f32, f32)) {
    let (rows, cols) = dims;
    let row_h = tab_line_h.max(1.0);
    match dock {
        Dock::Top => {
            let bar_h = rows as f32 * row_h;
            let tab = (0.0, 0.0, client_w, bar_h);
            let term = (0.0, bar_h, client_w, (client_h - bar_h).max(0.0));
            (tab, term)
        }
        Dock::Bottom => {
            let bar_h = rows as f32 * row_h;
            let y = (client_h - bar_h).max(0.0);
            let tab = (0.0, y, client_w, bar_h);
            let term = (0.0, 0.0, client_w, y);
            (tab, term)
        }
        Dock::Left => {
            let bar_w = cols as f32 * TAB_BAR_COL_W * tab_scale(tab_line_h);
            let tab = (0.0, 0.0, bar_w, client_h);
            let term = (bar_w, 0.0, (client_w - bar_w).max(0.0), client_h);
            (tab, term)
        }
        Dock::Right => {
            let bar_w = cols as f32 * TAB_BAR_COL_W * tab_scale(tab_line_h);
            let x = (client_w - bar_w).max(0.0);
            let tab = (x, 0.0, bar_w, client_h);
            let term = (0.0, 0.0, x, client_h);
            (tab, term)
        }
    }
}

/// Whether the dock lays the grid out row-major (Top/Bottom).
fn row_major(dock: Dock) -> bool {
    matches!(dock, Dock::Top | Dock::Bottom)
}

/// The `(row, col)` grid cell for linear index `i`, mirroring
/// `TabMatrix::position_of` with the same `fixed`.
fn grid_pos(i: usize, dock: Dock, fixed: usize) -> (usize, usize) {
    if row_major(dock) {
        (i / fixed, i % fixed)
    } else {
        (i % fixed, i / fixed)
    }
}

/// The absolute rect for grid cell `(row, col)` inside `tab_rect`.
fn cell_rect(
    row: usize,
    col: usize,
    dims: (usize, usize),
    tab_rect: (f32, f32, f32, f32),
) -> (f32, f32, f32, f32) {
    let (rows, cols) = dims;
    let (x, y, w, h) = tab_rect;
    let cell_w = w / cols.max(1) as f32;
    let cell_h = h / rows.max(1) as f32;
    (x + col as f32 * cell_w, y + row as f32 * cell_h, cell_w, cell_h)
}

/// Map each item (in matrix order) to its absolute cell rect.
///
/// The `i`-th item occupies the `i`-th grid cell; the last row/column may be
/// partially populated, but the rects are still computed so the bar is fully
/// tiled (the inactive background shows through empty cells).
pub fn tab_cells(
    items: &[TabBarItem],
    dock: Dock,
    dims: (usize, usize),
    fixed: usize,
    tab_rect: (f32, f32, f32, f32),
) -> Vec<TabBarCell> {
    let fixed = fixed.max(1);
    items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let (row, col) = grid_pos(i, dock, fixed);
            TabBarCell { rect: cell_rect(row, col, dims, tab_rect), title: item.title.clone(), active: item.active }
        })
        .collect()
}

/// The grid index (position in `matrix.order`) under `px`, or `None` when the
/// pointer is outside the tab bar.
///
/// The returned index may point at an *empty* cell in a partially-populated
/// last row/column; the caller bounds-checks it against the tab count.
pub fn tab_index_at(
    px: (f32, f32),
    dock: Dock,
    dims: (usize, usize),
    fixed: usize,
    tab_rect: (f32, f32, f32, f32),
) -> Option<usize> {
    let (rows, cols) = dims;
    let (x, y, w, h) = tab_rect;
    if rows == 0 || cols == 0 || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let (px, py) = px;
    if px < x || px >= x + w || py < y || py >= y + h {
        return None;
    }
    let cell_w = w / cols as f32;
    let cell_h = h / rows as f32;
    let row = ((py - y) / cell_h) as usize;
    let col = ((px - x) / cell_w) as usize;
    if row >= rows || col >= cols {
        return None;
    }
    Some(if row_major(dock) { row * fixed.max(1) + col } else { col * fixed.max(1) + row })
}

/// Whether `px` is inside the close "×" hit box of a tab cell (a
/// [`CLOSE_BUTTON_SIZE`] square at the cell's top-right corner).
pub fn close_button_at(px: (f32, f32), cell_rect: (f32, f32, f32, f32)) -> bool {
    let (x, y, w, _h) = cell_rect;
    let s = CLOSE_BUTTON_SIZE;
    let (px, py) = px;
    px >= x + w - s && px < x + w && py >= y && py < y + s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: usize, active: bool) -> TabBarItem {
        TabBarItem { id, title: format!("tab{id}"), active }
    }

    #[test]
    fn layout_rects_top_single_row() {
        let (tab, term) = layout_rects(Dock::Top, (1, 3), 800.0, 600.0, 24.0);
        assert_eq!(tab, (0.0, 0.0, 800.0, 24.0));
        assert_eq!(term, (0.0, 24.0, 800.0, 576.0));
    }

    #[test]
    fn layout_rects_bottom_single_row() {
        let (tab, term) = layout_rects(Dock::Bottom, (1, 3), 800.0, 600.0, 24.0);
        assert_eq!(tab, (0.0, 576.0, 800.0, 24.0));
        assert_eq!(term, (0.0, 0.0, 800.0, 576.0));
    }

    #[test]
    fn layout_rects_left_single_column() {
        let (tab, term) = layout_rects(Dock::Left, (3, 1), 800.0, 600.0, 24.0);
        assert_eq!(tab, (0.0, 0.0, 120.0, 600.0));
        assert_eq!(term, (120.0, 0.0, 680.0, 600.0));
    }

    #[test]
    fn layout_rects_right_single_column() {
        let (tab, term) = layout_rects(Dock::Right, (3, 1), 800.0, 600.0, 24.0);
        assert_eq!(tab, (680.0, 0.0, 120.0, 600.0));
        assert_eq!(term, (0.0, 0.0, 680.0, 600.0));
    }

    #[test]
    fn layout_rects_top_multi_row() {
        // 2 rows × 4 cols → a 48px-tall bar across the top.
        let (tab, term) = layout_rects(Dock::Top, (2, 4), 800.0, 600.0, 24.0);
        assert_eq!(tab, (0.0, 0.0, 800.0, 48.0));
        assert_eq!(term, (0.0, 48.0, 800.0, 552.0));
    }

    #[test]
    fn layout_rects_left_multi_column() {
        // 3 rows × 2 cols → a 240px-wide bar on the left.
        let (tab, term) = layout_rects(Dock::Left, (3, 2), 800.0, 600.0, 24.0);
        assert_eq!(tab, (0.0, 0.0, 240.0, 600.0));
        assert_eq!(term, (240.0, 0.0, 560.0, 600.0));
    }

    #[test]
    fn layout_rects_bar_thicker_than_client_clamps_terminal() {
        let (tab, term) = layout_rects(Dock::Top, (5, 4), 100.0, 50.0, 24.0);
        assert_eq!(tab.3, 120.0); // 5 rows × 24
        assert_eq!(term.3, 0.0); // terminal height clamped to zero
    }

    #[test]
    fn tab_line_height_scales_bar_thickness() {
        // The reference line height reproduces the legacy constants exactly.
        let (tab, _) = layout_rects(Dock::Left, (3, 1), 800.0, 600.0, 24.0);
        assert_eq!(tab, (0.0, 0.0, 120.0, 600.0));
        // A bigger tab font thickens Top bars (rows of the tab line height)…
        let (tab, term) = layout_rects(Dock::Top, (1, 4), 800.0, 600.0, 36.0);
        assert_eq!(tab, (0.0, 0.0, 800.0, 36.0));
        assert_eq!(term, (0.0, 36.0, 800.0, 564.0));
        // …and widens Left/Right bars proportionally (120 × 36/24 = 180).
        let (tab, term) = layout_rects(Dock::Left, (3, 1), 800.0, 600.0, 36.0);
        assert_eq!(tab, (0.0, 0.0, 180.0, 600.0));
        assert_eq!(term, (180.0, 0.0, 620.0, 600.0));
        // A smaller tab font keeps the tuned minimum (scale never < 1.0).
        let (tab, _) = layout_rects(Dock::Left, (3, 1), 800.0, 600.0, 16.0);
        assert_eq!(tab, (0.0, 0.0, 120.0, 600.0));
        // Bottom rows grow upward from the reference line height.
        let (tab, _) = layout_rects(Dock::Bottom, (1, 4), 800.0, 600.0, 30.0);
        assert_eq!(tab, (0.0, 570.0, 800.0, 30.0));
    }

    #[test]
    fn tab_cells_row_major_split_the_bar() {
        // 2 rows × 4 cols, 6 tabs; each cell is 200x24.
        let items = vec![item(0, true), item(1, false), item(2, false), item(3, false), item(4, false), item(5, false)];
        let cells = tab_cells(&items, Dock::Bottom, (2, 4), 4, (0.0, 0.0, 800.0, 48.0));
        assert_eq!(cells.len(), 6);
        assert_eq!(cells[0].rect, (0.0, 0.0, 200.0, 24.0));
        assert_eq!(cells[1].rect, (200.0, 0.0, 200.0, 24.0));
        assert_eq!(cells[4].rect, (0.0, 24.0, 200.0, 24.0)); // second row
        assert_eq!(cells[5].rect, (200.0, 24.0, 200.0, 24.0));
        assert!(cells[0].active);
        assert!(!cells[1].active);
    }

    #[test]
    fn tab_cells_column_major_split_the_bar() {
        // 3 rows × 2 cols, 5 tabs; each cell is 120x300.
        let items = vec![item(0, true), item(1, false), item(2, false), item(3, false), item(4, false)];
        let cells = tab_cells(&items, Dock::Right, (3, 2), 3, (0.0, 0.0, 240.0, 900.0));
        assert_eq!(cells[0].rect, (0.0, 0.0, 120.0, 300.0));
        assert_eq!(cells[2].rect, (0.0, 600.0, 120.0, 300.0)); // third in column 0
        assert_eq!(cells[3].rect, (120.0, 0.0, 120.0, 300.0)); // first in column 1
    }

    #[test]
    fn tab_index_at_hits_and_misses() {
        let rect = (0.0, 0.0, 800.0, 24.0);
        // Hit: top-left of the bar.
        assert_eq!(tab_index_at((0.0, 0.0), Dock::Top, (1, 4), 4, rect), Some(0));
        // Hit: second cell.
        assert_eq!(tab_index_at((201.0, 5.0), Dock::Top, (1, 4), 4, rect), Some(1));
        // Miss: below the bar (inside the terminal).
        assert_eq!(tab_index_at((400.0, 30.0), Dock::Top, (1, 4), 4, rect), None);
        // Miss: left of the bar.
        assert_eq!(tab_index_at((-5.0, 5.0), Dock::Top, (1, 4), 4, rect), None);
        // Miss: right of the bar.
        assert_eq!(tab_index_at((850.0, 5.0), Dock::Top, (1, 4), 4, rect), None);
    }

    #[test]
    fn tab_index_at_column_major_and_partial_cell() {
        // Column-major Left dock, 3 rows × 2 cols, 240x900 bar.
        let rect = (0.0, 0.0, 240.0, 900.0);
        assert_eq!(tab_index_at((10.0, 10.0), Dock::Left, (3, 2), 3, rect), Some(0));
        assert_eq!(tab_index_at((130.0, 10.0), Dock::Left, (3, 2), 3, rect), Some(3));
        // An empty grid cell still yields its index (caller bounds-checks it).
        let partial = tab_index_at((10.0, 610.0), Dock::Left, (3, 2), 3, rect);
        assert_eq!(partial, Some(2)); // within the grid
        // The top-right close corner of the first cell.
        assert!(close_button_at((120.0 - 2.0, 2.0), (0.0, 0.0, 120.0, 300.0)));
        assert!(!close_button_at((100.0, 2.0), (0.0, 0.0, 120.0, 300.0))); // left of the button
        assert!(!close_button_at((118.0, 15.0), (0.0, 0.0, 120.0, 300.0))); // below the button
    }

    #[test]
    fn close_button_at_only_top_right_corner() {
        let rect = (50.0, 100.0, 200.0, 24.0);
        assert!(close_button_at((240.0, 105.0), rect)); // inside the corner box
        assert!(close_button_at((249.0, 100.0), rect)); // far edge
        assert!(!close_button_at((230.0, 105.0), rect)); // left of the 14px box
        assert!(!close_button_at((245.0, 115.0), rect)); // below the 14px box
        assert!(!close_button_at((50.0, 100.0), rect)); // far corner, not close
    }
}
