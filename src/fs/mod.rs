//! File and clipboard operations, and the watching that keeps the grid honest.
//!
//! These are the only parts of the program that touch files outside the model: everything
//! here is a command with a visible effect, so the whole module reads as a set of
//! operations rather than a cache.

pub mod actions;
pub mod clip;
pub mod paste;
pub mod watcher;
