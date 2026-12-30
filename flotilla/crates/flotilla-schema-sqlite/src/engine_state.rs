//! The two backends of the engine's state (#5081): [`MemoryState`], which daemons run on, and
//! [`SqliteState`], today's kind tables in a file of their own. Both read and write snapshot parts
//! through one codec, so a part either writes the other reads.

mod codec;
mod flat;
mod memory;
mod names;
mod reading;
mod seek;
mod sqlite;

pub(crate) use codec::{part_refused, row_documents, Codec, Held, RecordExtras};
pub use flat::FlatRow;
pub(crate) use flat::{kind_code, CodeColumns, Flat, PackedCell};
pub use memory::MemoryState;
pub(crate) use memory::{Found, OrdMap, Placed};
pub use reading::{Earlier, MemoryHeld, MemoryReading};
pub use sqlite::{SqliteHeld, SqliteReading, SqliteState, STATE_HOME};
