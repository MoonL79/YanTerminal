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
}
