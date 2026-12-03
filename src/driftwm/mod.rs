//! The app ↔ compositor link: the vendored wire types, a one-shot request client, and
//! the subscription that tells us where every icon is (§8).

pub mod client;
pub mod protocol;
pub mod subscriber;

pub use client::{Client, CALL_TIMEOUT};
pub use protocol::{Request, Response, StateInfo, WindowInfo, WindowSelector};
pub use subscriber::{LatestSnapshot, Subscriber};
