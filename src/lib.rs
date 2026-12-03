//! driftwm-desktop: spatial desktop icons for DriftWM.
//!
//! Icons are `widget = "movable"` windows on the compositor's canvas. The compositor
//! moves them; this program decides what is on the desktop, what its menus hold, and
//! where everything should be after a restart. `PLAN.md` is the map; the module
//! boundaries below are the contract (§D1: `ui/` touches widgets, everything that
//! decides lives elsewhere and is testable without a display).

pub mod app;
pub mod cli;
pub mod config;
pub mod doctor;
pub mod driftwm;
pub mod error;
pub mod fs;
pub mod ipc;
pub mod menu;
pub mod model;
pub mod probe;
pub mod ui;

pub use error::{Error, Result};
