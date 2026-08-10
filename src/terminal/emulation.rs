//! Terminal emulation wrapper around the `alacritty_terminal` 0.26 engine.
//!
//! This module owns a [`Term`] and a [`Processor`], and exposes the surface
//! that the rendering / tab / ConPTY layers drive: feed bytes, resize, scroll
//! the display, read back content and damage, and observe title / PTY-write
//! events emitted by the emulation engine.

use std::cell::RefCell;
use std::rc::Rc;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{Config, RenderableContent, Term, TermDamage};
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

/// Terminal dimensions in columns x screen lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub columns: usize,
    pub screen_lines: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.screen_lines
    }

    fn screen_lines(&self) -> usize {
        self.screen_lines
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

/// Event sink shared between the emulation engine and the [`TerminalPane`].
///
/// `EventListener::send_event` takes `&self` (not `&mut self`), so the state
/// lives behind `Rc<RefCell<_>>` handles. The pane clones the handles at
/// construction time (before the sink is moved into the `Term`) and reads /
/// mutates through them, so it never needs to reach into `Term` internals.
#[derive(Clone, Default)]
pub struct Sink {
    pub title: Rc<RefCell<Option<String>>>,
    pub pty_writes: Rc<RefCell<Vec<String>>>,
    pub needs_redraw: Rc<RefCell<bool>>,
}

impl EventListener for Sink {
    fn send_event(&self, event: Event) {
        match event {
            Event::Title(title) => *self.title.borrow_mut() = Some(title),
            Event::ResetTitle => *self.title.borrow_mut() = None,
            Event::PtyWrite(text) => self.pty_writes.borrow_mut().push(text),
            _ => {},
        }
    }
}

/// A self-contained terminal emulation pane.
///
/// Feed PTY output with [`Self::feed`], observe the results through
/// [`Self::content`] / [`Self::damage`], and collect requests the emulation
/// makes back to the PTY (e.g. OSC 52 clipboard paste) via
/// [`Self::take_pty_writes`].
pub struct TerminalPane {
    term: Term<Sink>,
    parser: Processor<StdSyncHandler>,
    title: Rc<RefCell<Option<String>>>,
    pty_writes: Rc<RefCell<Vec<String>>>,
    needs_redraw: Rc<RefCell<bool>>,
}

impl TerminalPane {
    /// Create a new pane with the given initial size and scrollback capacity.
    pub fn new(columns: usize, screen_lines: usize, scrollback: usize) -> Self {
        let sink = Sink::default();

        // Clone the shared handles before the sink is moved into the `Term`.
        let title = sink.title.clone();
        let pty_writes = sink.pty_writes.clone();
        let needs_redraw = sink.needs_redraw.clone();

        let mut config = Config::default();
        config.scrolling_history = scrollback;

        let term = Term::new(config, &Size { columns, screen_lines }, sink);
        Self { term, parser: Processor::<StdSyncHandler>::new(), title, pty_writes, needs_redraw }
    }

    /// Feed bytes (PTY output) into the emulation engine.
    pub fn feed(&mut self, bytes: &[u8]) {
        // New output always means new content; flag a redraw for the UI thread.
        *self.needs_redraw.borrow_mut() = true;
        self.parser.advance(&mut self.term, bytes);
    }

    /// Resize the terminal to the given columns and screen lines.
    pub fn resize(&mut self, columns: usize, screen_lines: usize) {
        self.term.resize(Size { columns, screen_lines });
        // A resize rewrites the whole grid; the engine marks full damage, but
        // also flag a redraw so the UI thread wakes up.
        *self.needs_redraw.borrow_mut() = true;
    }

    /// Scroll the display; positive scrolls toward history (up), negative down.
    pub fn scroll_display(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
        // `Term::scroll_display` marks the term fully damaged when the display
        // offset changes, so flag a redraw for the UI thread as well.
        *self.needs_redraw.borrow_mut() = true;
    }

    /// Purge the scrollback history.
    ///
    /// `alacritty_terminal` 0.26 exposes `Grid::clear_history`, which also
    /// resets the display offset. The engine has no public "mark fully
    /// damaged" API, so we flag our own redraw to guarantee the UI repaints.
    pub fn clear_history(&mut self) {
        self.term.grid_mut().clear_history();
        *self.needs_redraw.borrow_mut() = true;
    }

    /// The most recent OSC 0/2 window title, if one was set.
    pub fn title(&self) -> Option<String> {
        self.title.borrow().clone()
    }

    /// Drain requests the emulation made to write text back to the PTY.
    pub fn take_pty_writes(&mut self) -> Vec<String> {
        std::mem::take(&mut *self.pty_writes.borrow_mut())
    }

    /// Drain the redraw flag; `true` means new content arrived since the last
    /// poll and the UI thread has not processed it yet.
    pub fn take_redraw(&mut self) -> bool {
        std::mem::replace(&mut *self.needs_redraw.borrow_mut(), false)
    }

    /// Terminal content required for rendering.
    pub fn content(&self) -> RenderableContent<'_> {
        self.term.renderable_content()
    }

    /// Damage collected since the last [`Self::reset_damage`].
    pub fn damage(&mut self) -> TermDamage<'_> {
        self.term.damage()
    }

    /// Reset the internal damage state.
    pub fn reset_damage(&mut self) {
        self.term.reset_damage();
    }

    /// Select the linear cell range `[start_idx, end_idx]` (inclusive) in the
    /// VISIBLE viewport.
    ///
    /// View rows are converted to grid lines using the term's display offset
    /// (the renderer maps grid line `L` to view row `L + offset`, so this is the
    /// inverse: `row - offset`), then the term's smart (non-rectangular)
    /// selection is set to span exactly those cells. `start_idx > end_idx` is
    /// tolerated and normalized.
    pub fn set_selection_linear(&mut self, start_idx: usize, end_idx: usize, cols: usize) {
        if cols == 0 {
            return;
        }
        let (start_idx, end_idx) = if start_idx <= end_idx {
            (start_idx, end_idx)
        } else {
            (end_idx, start_idx)
        };
        let display_offset = self.term.grid().display_offset();
        let start = Point::new(
            Line(start_idx as i32 / cols as i32 - display_offset as i32),
            Column(start_idx % cols),
        );
        let end = Point::new(
            Line(end_idx as i32 / cols as i32 - display_offset as i32),
            Column(end_idx % cols),
        );

        // A simple selection anchored at `start` (side Left) and dragged to
        // `end` (side Right) covers exactly the inclusive range [start, end] —
        // the same construction alacritty uses for a mouse drag.
        let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
        selection.update(end, Side::Right);
        self.term.selection = Some(selection);
        *self.needs_redraw.borrow_mut() = true;
    }

    /// Clear the active selection.
    pub fn clear_selection(&mut self) {
        self.term.selection = None;
        *self.needs_redraw.borrow_mut() = true;
    }

    /// The selected text, if a selection is active.
    pub fn selection_to_string(&self) -> Option<String> {
        self.term.selection_to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane() -> TerminalPane {
        TerminalPane::new(10, 3, 100)
    }

    #[test]
    fn feeds_text_and_title_event() {
        let mut p = pane();
        p.feed(b"hello");
        p.feed(b"\x1b]0;app\x07");
        assert_eq!(p.title(), Some("app".to_string()));
        let c = p.content();
        let first_line: String =
            c.display_iter.filter(|i| i.point.line.0 == 0).map(|i| i.cell.c).collect();
        assert!(first_line.starts_with("hello"));
    }

    #[test]
    fn cjk_advances_cursor_by_two_cells() {
        // A CJK char is 2 cells wide; the emulated cursor must advance 2
        // columns per char, or every wide char echoed by the shell would leave
        // the cursor drifting leftward by one column (accumulating).
        let mut p = TerminalPane::new(40, 5, 100);
        p.feed("你好".as_bytes());
        assert_eq!(p.content().cursor.point.column.0, 4, "two CJK chars = 4 cells");
        // The wide glyphs land in cells 0 and 2; cells 1 and 3 are the
        // WIDE_CHAR_SPACER placeholders. The cursor sits after the last spacer.
        let cells: Vec<char> = p.content().display_iter
            .filter(|i| i.point.line.0 == 0)
            .map(|i| i.cell.c)
            .take(4)
            .collect();
        assert_eq!(cells[0], '你');
        assert_eq!(cells[2], '好');
    }

    #[test]
    fn marks_damage_and_resets() {
        let mut p = pane();
        p.feed(b"x");
        assert!(p.take_redraw());
        // 损伤已由 feed 置位;reset 后不再 redraw
        p.reset_damage();
        assert!(!p.take_redraw());
    }

    #[test]
    fn resize_changes_columns() {
        let mut p = pane();
        p.resize(20, 5);
        assert_eq!(p.content().display_iter.count(), 20 * 5);
    }

    /// The visible rows as full-width text lines, top to bottom.
    fn visible_text(p: &TerminalPane) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        let mut last_line: Option<i32> = None;
        for item in p.content().display_iter {
            let line = item.point.line.0;
            if last_line != Some(line) {
                lines.push(String::new());
                last_line = Some(line);
            }
            lines.last_mut().unwrap().push(item.cell.c);
        }
        lines
    }

    #[test]
    fn resize_cycle_preserves_visible_content() {
        // Task 54: collapsing the drop-down slides the window down to a
        // 1-row sliver and reopening slides it back. The pane's grid keeps
        // following the window (only the ConPTY is held during the slide —
        // see `TabManager::set_cells`), so alacritty's content-preserving
        // resize must survive the 25 → 1 → 25 round trip losslessly.
        let mut p = TerminalPane::new(40, 25, 10000);
        // 120 lines of output fill the 25-row screen and scroll into history.
        for i in 0..120 {
            p.feed(format!("line-{i:03}\r\n").as_bytes());
        }
        let before = visible_text(&p);
        assert!(before.iter().any(|l| l.contains("line-119")), "last output line on screen");

        p.resize(40, 1);
        p.resize(40, 25);

        let after = visible_text(&p);
        assert_eq!(after, before, "pane-only resize cycle lost visible content");

        // The scrollback survives the round trip too: scrolling up reaches the
        // first output line again.
        p.scroll_display(10000);
        let scrolled = visible_text(&p);
        assert!(
            scrolled.iter().any(|l| l.contains("line-000")),
            "pane-only resize cycle lost scrollback history"
        );
    }

    #[test]
    fn selection_linear_to_string() {
        // 20 columns keeps "hello world" on one line: indices 0..=4 = "hello".
        let mut p = TerminalPane::new(20, 3, 100);
        p.feed(b"hello world");
        p.set_selection_linear(0, 4, 20);
        assert_eq!(p.selection_to_string(), Some("hello".to_string()));

        // Clearing the selection removes the selected text.
        p.clear_selection();
        assert_eq!(p.selection_to_string(), None);
    }

    #[test]
    fn selection_linear_multi_line() {
        let mut p = TerminalPane::new(10, 3, 100);
        // "hello world" wraps across two 10-col rows: row0 = "hello worl",
        // row1 = "d".
        p.feed(b"hello world");
        // Select linear indices 6..=10: row0 cols 6..=9 ("worl") + row1 col 0
        // ("d") = "world".
        p.set_selection_linear(6, 10, 10);
        assert_eq!(p.selection_to_string(), Some("world".to_string()));
    }
}
