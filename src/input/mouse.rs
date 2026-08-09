//! Mouse drag state and pixel → grid-cell hit-testing for selection.
//!
//! Task 14 wires this into the wndproc: a left-button press anchors the drag
//! ([`MouseState::origin`]), mouse-move updates [`MouseState::current`], and on
//! release the two are converted to a linear cell range via
//! [`MouseState::selection_range`]. That range is fed to the emulation pane's
//! selection API (`TerminalPane::set_selection_linear`), whose highlight the
//! renderer draws, and the selected text is copied to the clipboard.
//!
//! All functions here are pure (no Win32 calls), so the pixel→cell arithmetic
//! is unit-testable without a window.

use crate::terminal::font::TextMetrics;

/// Mouse drag state for text selection.
///
/// Positions are terminal-area-relative physical pixels as stored by the
/// wndproc (the mouse messages' client coordinates minus the terminal-rect
/// origin), so for Top/Left docks the origin is not the client origin.
/// `selecting` is `true` while the left button is held down.
#[derive(Debug, Clone, Copy)]
pub struct MouseState {
    /// Whether the left button is currently held down (drag in progress).
    pub selecting: bool,
    /// Anchor position at left-button press, in terminal-area-relative
    /// physical pixels.
    pub origin: (f32, f32),
    /// Latest pointer position during the drag, in terminal-area-relative
    /// physical pixels.
    pub current: (f32, f32),
    /// Cell geometry used to convert pixels to grid cells.
    ///
    /// Kept on the state so [`Self::selection_range`] (which takes only the
    /// column count, per the interface contract) can run `cell_at` on both
    /// anchor and current without an extra parameter.
    pub metrics: TextMetrics,
}

impl Default for MouseState {
    fn default() -> Self {
        MouseState {
            selecting: false,
            origin: (0.0, 0.0),
            current: (0.0, 0.0),
            metrics: TextMetrics { cell_width: 0.0, cell_height: 0.0, baseline: 0.0 },
        }
    }
}

impl MouseState {
    /// Convert a terminal-area-relative pixel position to a grid `(row, col)`.
    ///
    /// Both axes are floored, so any pixel inside a cell maps to that cell.
    /// Row-major, matching the terminal grid's `row * cols + col` linear index.
    pub fn cell_at(&self, px: (f32, f32), metrics: &TextMetrics) -> (usize, usize) {
        ((px.1 / metrics.cell_height) as usize, (px.0 / metrics.cell_width) as usize)
    }

    /// The linear cell range spanned by the drag, normalized ascending.
    ///
    /// Both [`Self::origin`] and [`Self::current`] are converted to cells via
    /// [`Self::cell_at`], then to row-major linear indices
    /// (`row * cols + col`). Returns `Some((start, end))` with equal indices
    /// allowed (a single-cell selection), and `None` only when `cols == 0` or
    /// the metrics are degenerate.
    pub fn selection_range(&self, cols: usize) -> Option<(usize, usize)> {
        if cols == 0 || self.metrics.cell_width <= 0.0 || self.metrics.cell_height <= 0.0 {
            return None;
        }
        let (orow, ocol) = self.cell_at(self.origin, &self.metrics);
        let (crow, ccol) = self.cell_at(self.current, &self.metrics);
        // Clamp the column to cols-1: when the client width is not an exact
        // multiple of cell_width, the strip right of the last cell maps to
        // col == cols, and `row*cols + cols` would alias into the next row's
        // col 0 (an extra cell selected/highlighted/copied).
        let ocol = ocol.min(cols - 1);
        let ccol = ccol.min(cols - 1);
        let start = orow * cols + ocol;
        let end = crow * cols + ccol;
        Some((start.min(end), start.max(end)))
    }

    /// Whether the left-button press+release was a real drag rather than a
    /// plain click.
    ///
    /// A plain click — pointer never moved (`origin == current`) and the range
    /// collapses to a single cell — must NOT copy to the clipboard. A drag is
    /// any physical pointer movement while pressed (`origin != current`), even
    /// if both pixels fall in the same cell, or a range spanning more than one
    /// cell. This matches the plan's Step-4 smoke ("拖选文本 → 松开自动复制")
    /// and Yakuake's click-does-not-copy behavior.
    pub fn is_drag(&self, cols: usize) -> bool {
        if self.origin != self.current {
            return true;
        }
        match self.selection_range(cols) {
            Some((start, end)) => start != end,
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics() -> TextMetrics {
        TextMetrics { cell_width: 8.0, cell_height: 16.0, baseline: 12.0 }
    }

    #[test]
    fn pixel_to_cell() {
        let m = metrics();
        let s = MouseState { selecting: false, origin: (0.0, 0.0), current: (0.0, 0.0), metrics: m };
        // The task plan's brief asserts `(2, 1)`, but that is an arithmetic
        // typo: 19.0/8.0 = 2.375 → col 2 and 33.0/16.0 = 2.0625 → row 2, so the
        // correct cell is `(2, 2)`.
        assert_eq!(s.cell_at((19.0, 33.0), &m), (2, 2));
    }

    #[test]
    fn selection_range_normalizes() {
        let m = metrics();
        // origin (100, 100) → (row 6, col 12) = 6*20 + 12 = 132;
        // current (5, 5) → (row 0, col 0) = 0. Ascending → (0, 132).
        let s = MouseState {
            selecting: false,
            origin: (100.0, 100.0),
            current: (5.0, 5.0),
            metrics: m,
        };
        assert_eq!(s.selection_range(20), Some((0, 132)));
    }

    #[test]
    fn selection_range_single_cell_allows_equal_indices() {
        let m = metrics();
        let s = MouseState {
            selecting: false,
            origin: (19.0, 33.0),
            current: (19.0, 33.0),
            metrics: m,
        };
        assert_eq!(s.selection_range(20), Some((42, 42)));
    }

    #[test]
    fn selection_range_clamps_column_to_cols_minus_1() {
        let m = metrics();
        // cols = 3; origin (0,0) → cell (0,0); current (31,0) → raw cell (0,3).
        // Col 3 aliases into row 1's col 0 (0*3+3 == 1*3+0), so the right-hand
        // strip (client width not an exact multiple of cell_width) must clamp
        // the column to cols-1. Without the clamp this is Some((0, 3)).
        let s = MouseState {
            selecting: false,
            origin: (0.0, 0.0),
            current: (31.0, 0.0),
            metrics: m,
        };
        assert_eq!(s.selection_range(3), Some((0, 2)));
    }

    #[test]
    fn is_drag_click_vs_drag() {
        let m = metrics();
        // Plain click: pixel-identical origin/current, single cell → NOT a drag.
        let click = MouseState {
            selecting: false,
            origin: (5.0, 5.0),
            current: (5.0, 5.0),
            metrics: m,
        };
        assert!(!click.is_drag(20));
        // Pointer moved while pressed, still within the same cell → a drag.
        // The contract copies on any physical movement (origin != current).
        let micro = MouseState {
            selecting: false,
            origin: (5.0, 5.0),
            current: (6.0, 5.0),
            metrics: m,
        };
        assert!(micro.is_drag(20));
        // Pointer moved across cells → a drag.
        let drag = MouseState {
            selecting: false,
            origin: (0.0, 0.0),
            current: (100.0, 100.0),
            metrics: m,
        };
        assert!(drag.is_drag(20));
        // Degenerate metrics with no movement → not a drag.
        let bad = MouseState {
            selecting: false,
            origin: (0.0, 0.0),
            current: (0.0, 0.0),
            metrics: TextMetrics { cell_width: 0.0, cell_height: 16.0, baseline: 12.0 },
        };
        assert!(!bad.is_drag(20));
    }

    #[test]
    fn selection_range_degenerate_metrics_is_none() {
        let m = TextMetrics { cell_width: 0.0, cell_height: 16.0, baseline: 12.0 };
        let s = MouseState { selecting: false, origin: (0.0, 0.0), current: (5.0, 5.0), metrics: m };
        assert_eq!(s.selection_range(20), None);
        assert_eq!(s.selection_range(0), None);
    }
}
