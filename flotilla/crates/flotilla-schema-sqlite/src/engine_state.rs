//! The two backends of the engine's state (#5081): [`MemoryState`], which daemons run on, and
//! [`SqliteState`], today's kind tables in a file of their own. Both read and write snapshot parts
//! through one codec, so a part either writes the other reads.

mod codec;
mod flat;
mod memory;
mod names;
mod sqlite;

pub(crate) use codec::{row_documents, Codec, Held, RecordExtras};
pub(crate) use flat::{kind_code, Cell, Flat, FlatRow, Named};
pub use memory::MemoryState;
pub(crate) use memory::{Found, Placed};
pub use sqlite::{SqliteState, STATE_HOME};
