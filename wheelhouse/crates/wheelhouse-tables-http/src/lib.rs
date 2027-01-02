//! `wheelhouse-tables` read over HTTP from this machine: each table and
//! provider with a thread that serves what it asks for, over a Unix socket, a
//! named pipe or TCP, and wakes the host when something comes.

pub mod joining;
mod link;
mod provider;
mod route;
mod table;
mod tender;
mod watcher;

pub use link::{title, ServedLink};
pub use provider::ServedProvider;
pub use route::{route, Binding, Route, NO_HOME, NO_LOCAL, OVER_SSH};
pub use table::ServedTable;
pub use tender::Tender;

/// Called from another thread whenever something is waiting.
pub type Wake = Box<dyn Fn() + Send + Sync>;
