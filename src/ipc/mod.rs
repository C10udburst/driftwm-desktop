//! Cross-process surface: the command contract and the bus service that carries it.

pub mod command;
pub mod service;

pub use command::{Command, MenuRoot};
pub use service::{instance_up, Service, StatusHandle};
