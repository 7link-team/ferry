//! Distributed scheduler: one node holding the `scheduler-leader` lease
//! decides when each background task runs and on which node; every node
//! executes what it is given. See
//! docs/superpowers/specs/2026-12-04-distributed-scheduler-design.md.
pub mod handle;
pub mod nodes;
pub mod registry;
pub mod routing;
pub use handle::{Dispatch, Handle};
