//! The two backends of the engine's state (#5081): [`MemoryState`], which daemons run on, and
//! [`SqliteState`], today's kind tables in a file of their own. Both read and write snapshot parts
//! through one codec, so a part either writes the other reads.

mod codec;
mod memory;
mod sqlite;

pub use memory::MemoryState;
pub use sqlite::{SqliteState, STATE_HOME};
