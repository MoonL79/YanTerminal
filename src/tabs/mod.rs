//! Tab matrix layout and navigation.
//!
//! Task 9 produces the pure data structure ([`matrix::TabMatrix`]) that
//! describes how tab ids are arranged in a grid and how to navigate/move within
//! it. Task 10 adds tab-title detection ([`title`]) by walking the process tree
//! and CWD reading ([`cwd`]) via the child's PEB.
//!
//! Task 15 adds the tab manager ([`manager`]), which owns every tab's pane +
//! PTY and routes PTY events by pid, and the tab-bar geometry ([`bar`]) the
//! renderer and wndproc consume.

pub mod matrix;
pub mod title;
pub mod cwd;
pub mod manager;
pub mod bar;
