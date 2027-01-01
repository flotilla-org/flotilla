//! An Agent View conversation in a terminal: [`Screen`] is a ratatui
//! component any program can hold, and [`run`] the program round it.
mod cells;
mod editor;
mod form;
mod page;
mod program;
mod report;
mod screen;
mod style;
mod talk;

pub use program::{run, Choice, Opened, Source};
pub use report::{Report, State};
pub use screen::{Next, Screen};
