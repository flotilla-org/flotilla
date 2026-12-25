// Proving a task that holds the daemon `Send` can go deeper than the default limit of 128. The
// daemon's unit tests compile this file as a module, where the limit has no effect and is allowed.
#![allow(unused_attributes)]
#![recursion_limit = "256"]
pub mod daemon;
pub mod disk;
pub mod dummy_crew;
pub mod engine;
pub mod fearnought;
pub mod front_door;
mod process;
mod route;
pub mod server;
pub mod tender;
