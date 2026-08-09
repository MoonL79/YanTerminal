//! Tab matrix layout and navigation.
//!
//! Task 9 produces the pure data structure ([`matrix::TabMatrix`]) that
//! describes how tab ids are arranged in a grid and how to navigate/move within
//! it. Task 15's tab manager + UI consume it; there is no window/PTY
//! interaction here.

pub mod matrix;
