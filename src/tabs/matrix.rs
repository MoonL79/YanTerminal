//! Tab matrix layout + navigation (pure data structure).
//!
//! A [`TabMatrix`] owns the linear tab ordering and derives a grid of `(row,
//! col)` positions from it. The layout is either row-major (Top/Bottom dock —
//! `fixed` = tabs per row) or column-major (Left/Right dock — `fixed` = tabs
//! per column). Navigation and move-tab operations are defined purely in terms
//! of the order vec and the position math, so the module is unit-testable
//! without any window/PTY interaction.

use crate::config::model::Dock;
use crate::input::MoveDir;

/// A tab id → grid-position mapping with navigation and move operations.
///
/// The linear [`order`](TabMatrix::order) vec is the canonical tab ordering;
/// positions are derived from it.
pub struct TabMatrix {
    /// Tab ids in linear order.
    pub order: Vec<usize>,
    /// Dock location; determines row-major vs column-major layout.
    pub dock: Dock,
    /// Row-major: tabs per row (cols). Column-major: tabs per column (rows).
    pub fixed: usize,
}

impl TabMatrix {
    /// Create an empty matrix.
    ///
    /// `fixed` is clamped to at least 1 so the position math never divides by
    /// zero.
    pub fn new(dock: Dock, fixed: usize) -> Self {
        TabMatrix {
            order: Vec::new(),
            dock,
            fixed: fixed.max(1),
        }
    }

    /// Append a tab id. No-op when the id is already present.
    pub fn add(&mut self, id: usize) {
        if !self.order.contains(&id) {
            self.order.push(id);
        }
    }

    /// Remove a tab id. No-op when absent; removes every occurrence.
    pub fn remove(&mut self, id: usize) {
        self.order.retain(|x| *x != id);
    }

    /// True when the dock places the grid row-major (Top/Bottom).
    fn row_major(&self) -> bool {
        matches!(self.dock, Dock::Top | Dock::Bottom)
    }

    /// `(row, col)` of `id` in the grid, or `None` when absent.
    ///
    /// Row-major: `pos(i) = (i / fixed, i % fixed)`.
    /// Column-major: `pos(i) = (i % fixed, i / fixed)`.
    pub fn position_of(&self, id: usize) -> Option<(usize, usize)> {
        let i = self.order.iter().position(|x| *x == id)?;
        Some(if self.row_major() {
            (i / self.fixed, i % self.fixed)
        } else {
            (i % self.fixed, i / self.fixed)
        })
    }

    /// The tab id occupying `(row, col)`, or `None` when that cell is outside
    /// the populated grid.
    pub fn id_at(&self, row: usize, col: usize) -> Option<usize> {
        // Strict bounds check against the grid before index math: an
        // out-of-grid cell must never alias to a valid index. Without it,
        // column-major `row == fixed` wraps into the next column's top
        // (e.g. n=7/fixed=3, id_at(3,0) → idx 3, id 3 at (0,1)).
        let (rows, cols) = self.dims();
        if row >= rows || col >= cols {
            return None;
        }
        let idx = if self.row_major() {
            row * self.fixed + col
        } else {
            col * self.fixed + row
        };
        self.order.get(idx).copied()
    }

    /// Navigate one step from `from` toward `dir`.
    ///
    /// Left/Right move along the linear `order` with wrap-around (both dock
    /// types). Up/Down move one grid row within the same column, returning
    /// `None` when the destination row would fall outside the grid.
    pub fn navigate(&self, from: usize, dir: MoveDir) -> Option<usize> {
        match dir {
            MoveDir::Left | MoveDir::Right => {
                let i = self.order.iter().position(|x| *x == from)?;
                let n = self.order.len();
                let j = match dir {
                    MoveDir::Left => (i + n - 1) % n,
                    _ => (i + 1) % n,
                };
                Some(self.order[j])
            }
            MoveDir::Up | MoveDir::Down => {
                let (row, col) = self.position_of(from)?;
                let (tr, tc) = match dir {
                    MoveDir::Up => {
                        if row == 0 {
                            return None;
                        }
                        (row - 1, col)
                    }
                    _ => (row + 1, col),
                };
                self.id_at(tr, tc)
            }
        }
    }

    /// Move tab `id` one step toward `dir`, swapping it with the neighbor.
    ///
    /// Left/Right swap with `order[index ± 1]` (wrapped). Up/Down swap with the
    /// tab occupying the target row in the same column; no-op when that cell is
    /// empty or outside the grid.
    pub fn move_tab(&mut self, id: usize, dir: MoveDir) {
        let Some(i) = self.order.iter().position(|x| *x == id) else {
            return;
        };
        let n = self.order.len();
        let j = match dir {
            MoveDir::Left => (i + n - 1) % n,
            MoveDir::Right => (i + 1) % n,
            MoveDir::Up | MoveDir::Down => {
                let (row, col) = self.position_of(id).expect("id was just located");
                let target = match dir {
                    MoveDir::Up => {
                        if row == 0 {
                            return;
                        }
                        self.id_at(row - 1, col)
                    }
                    _ => self.id_at(row + 1, col),
                };
                match target {
                    Some(tid) => {
                        self.order.iter().position(|x| *x == tid).expect("cell holds a present id")
                    }
                    None => return,
                }
            }
        };
        self.order.swap(i, j);
    }

    /// `(rows, cols)` of the grid.
    ///
    /// Row-major: `(ceil(n / fixed), fixed)`. Column-major:
    /// `(fixed, ceil(n / fixed))`.
    pub fn dims(&self) -> (usize, usize) {
        let n = self.order.len();
        let rows_or_cols = (n + self.fixed - 1) / self.fixed;
        if self.row_major() {
            (rows_or_cols, self.fixed)
        } else {
            (self.fixed, rows_or_cols)
        }
    }

    /// Number of tabs.
    pub fn len(&self) -> usize {
        self.order.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_major_positions() {
        let mut m = TabMatrix::new(Dock::Bottom, 3);
        for id in 0..7 {
            m.add(id);
        }
        assert_eq!(m.dims(), (3, 3)); // rows=ceil(7/3)=3, cols=3
        assert_eq!(m.position_of(0), Some((0, 0)));
        assert_eq!(m.position_of(3), Some((1, 0)));
        assert_eq!(m.position_of(6), Some((2, 0)));
        assert_eq!(m.id_at(2, 0), Some(6)); // index 2*3+0=6
        assert_eq!(m.id_at(2, 2), None); // index 8 ≥ 7,越界
    }

    #[test]
    fn column_major_positions() {
        let mut m = TabMatrix::new(Dock::Right, 3);
        for id in 0..7 {
            m.add(id);
        }
        assert_eq!(m.dims(), (3, 3)); // rows=3(fixed), cols=ceil(7/3)=3
        assert_eq!(m.position_of(0), Some((0, 0)));
        assert_eq!(m.position_of(3), Some((0, 1))); // col=3/3=1, row=3%3=0
        assert_eq!(m.position_of(6), Some((0, 2))); // col=6/3=2, row=0
        assert_eq!(m.id_at(2, 0), Some(2)); // row2 col0 → index 0*3+2=2
    }

    #[test]
    fn column_major_down_at_column_bottom_returns_none() {
        // Dock::Left, fixed=3, ids 0..6 → grid 3 rows × 3 cols; column 0
        // holds ids 0,1,2 at rows 0,1,2. id 2 is the bottom of column 0, so
        // Down must return None (no wrap into the next column's top).
        let mut m = TabMatrix::new(Dock::Left, 3);
        for id in 0..7 {
            m.add(id);
        }
        assert_eq!(m.position_of(2), Some((2, 0)));
        assert_eq!(m.navigate(2, MoveDir::Down), None); // bottom of column 0
        assert_eq!(m.navigate(2, MoveDir::Up), Some(1)); // top of column 0
        assert_eq!(m.navigate(1, MoveDir::Down), Some(2)); // mid-column Down still works
        assert_eq!(m.navigate(5, MoveDir::Down), None); // bottom of column 1
        assert_eq!(m.navigate(6, MoveDir::Down), None); // final partial column
    }

    #[test]
    fn column_major_move_tab_down_at_column_bottom_is_noop() {
        let mut m = TabMatrix::new(Dock::Left, 3);
        for id in 0..7 {
            m.add(id);
        }
        m.move_tab(2, MoveDir::Down); // bottom of column 0 → no-op
        assert_eq!(m.order, vec![0, 1, 2, 3, 4, 5, 6]);
        m.move_tab(1, MoveDir::Down); // mid-column Down still swaps
        assert_eq!(m.order, vec![0, 2, 1, 3, 4, 5, 6]);
    }

    #[test]
    fn navigation_wraps_horizontally() {
        let mut m = TabMatrix::new(Dock::Bottom, 3);
        for id in 0..5 {
            m.add(id);
        } // 5 个: pos(0)=(0,0)..pos(4)=(1,1)
        assert_eq!(m.navigate(0, MoveDir::Left), Some(4)); // 线性循环 0→4
        assert_eq!(m.navigate(4, MoveDir::Right), Some(0));
        assert_eq!(m.navigate(0, MoveDir::Up), None); // 第一行上不去
        assert_eq!(m.navigate(4, MoveDir::Down), None); // pos(4)=(1,1),下一行越界
        assert_eq!(m.navigate(1, MoveDir::Down), Some(4)); // pos(1)=(0,1),下一行 pos(4)
    }

    #[test]
    fn move_tab_swaps_horizontally() {
        // Row-major (Dock::Bottom, fixed=3), 5 tabs: order [0,1,2,3,4].
        let mut m = TabMatrix::new(Dock::Bottom, 3);
        for id in 0..5 {
            m.add(id);
        }
        m.move_tab(0, MoveDir::Right);
        assert_eq!(m.order, vec![1, 0, 2, 3, 4]);
    }

    #[test]
    fn move_tab_boundary_noop() {
        // pos(0) = (0,0) — Up would leave the grid, so nothing moves.
        let mut m = TabMatrix::new(Dock::Bottom, 3);
        for id in 0..5 {
            m.add(id);
        }
        m.move_tab(0, MoveDir::Up);
        assert_eq!(m.order, vec![0, 1, 2, 3, 4]);
    }
}
