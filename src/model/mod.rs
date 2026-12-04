//! The parts that decide, as opposed to the parts that draw: what is on the desktop,
//! where it goes, how big it is, and what survives a restart. No widget type appears
//! anywhere in here, which is what makes it testable without a display (§D1).

pub mod entry;
pub mod grid;
pub mod item;
pub mod mime;
pub mod placement;
pub mod position;
pub mod size;
pub mod sort;
pub mod store;

pub use grid::Grid;
pub use item::{DesktopItem, ItemKind};
pub use placement::{News, Placements};
pub use position::PositionStore;
pub use size::IconSize;
