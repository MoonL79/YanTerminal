//! Tab matrix layout and navigation.
//!
//! Task 9 produces the pure data structure ([`matrix::TabMatrix`]) that
//! describes how tab ids are arranged in a grid and how to navigate/move within
//! it. Task 15's tab manager + UI consume it; there is no window/PTY
//! interaction here.
//!
//! Task 10 adds tab-title detection ([`title`]) by walking the process tree
//! and CWD reading ([`cwd`]) via the child's PEB.

pub mod matrix;
pub mod title;
pub mod cwd;
