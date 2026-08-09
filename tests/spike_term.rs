//! Spike test proving we can drive `alacritty_terminal` 0.26's `Term`
//! emulation engine directly, and that both title events and grid content are
//! observable from a plain Rust binary (no renderer, no PTY, no window).
//!
//! This is the driving pattern that later tasks will copy (Task 2 and beyond).

use std::cell::RefCell;
use std::rc::Rc;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

/// Event sink that records the most recent window-title event.
///
/// `EventListener::send_event` takes `&self` (not `&mut self`), so the title
/// is observed through a shared `Rc<RefCell<_>>` handle cloned out of the
/// sink before the sink is moved into the `Term`.
#[derive(Clone, Default)]
struct Sink {
    title: Rc<RefCell<Option<String>>>,
}

impl EventListener for Sink {
    fn send_event(&self, event: Event) {
        if let Event::Title(t) = event {
            *self.title.borrow_mut() = Some(t);
        }
    }
}

/// Terminal size passed to `Term::new` (must implement `Dimensions`).
struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

#[test]
fn term_drives_and_reports_title() {
    let sink = Sink::default();
    let title = sink.title.clone();

    let mut term = Term::new(Config::default(), &Size { cols: 10, rows: 3 }, sink);
    let mut parser = Processor::<StdSyncHandler>::new();

    parser.advance(&mut term, b"hi\r\n");
    parser.advance(&mut term, b"\x1b]0;mytitle\x07next");

    // `renderable_content()` is accessible and reports the current mode.
    let content = term.renderable_content();
    assert_eq!(content.mode, term.mode().clone());

    // The grid's first row must contain "hi" (left-aligned).
    let grid = term.grid();
    let line0: String = grid
        .display_iter()
        .filter(|i| i.point.line.0 == 0)
        .map(|i| i.cell.c)
        .collect();
    assert_eq!(line0.trim_end(), "hi");

    // The OSC title sequence must have produced a title event on the sink.
    assert_eq!(title.borrow().as_deref(), Some("mytitle"));
}
