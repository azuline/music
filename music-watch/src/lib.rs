//! The source directory watcher frontend: a process that updates the read cache as the source
//! directory changes.

pub mod watcher;

pub use watcher::{EventType, WatchdogEvent, start_watchdog};
