//! Append-only logs in object storage.
//!
//! A log is written as small files while it grows, and those are rolled up later into few large
//! ones. This crate writes, lists, reads and rolls up such files on any [`object_store`]. It holds
//! bytes and knows nothing of what they mean: where one record ends and the next begins is its
//! caller's to say.
//!
//! What follows is the format's definition.
//!
//! # Words
//!
//! - **Stream:** a name and its bytes, such as `sessions/claude-code/<thread>`.
//! - **Generation:** one writer's turn at a stream, numbered from 0. Offsets count bytes in the
//!   source, so a generation may start above 0. One that starts before the end of the generation
//!   before it takes over from there: its writer found other bytes stored at that place than its own.
//! - **Record:** the smallest thing never split, such as a line.
//! - **Block:** whole records, compressed together, about 1 MB before compression. A longer record
//!   gets a block to itself.
//! - **File:** one stored object: blocks, then an index. Written once, never changed.
//!
//! # A file
//!
//! ```text
//! block 0        one zstd frame
//! block 1        one zstd frame
//! ...
//! index wrapper  zstd "skippable frame" header: 0x184D2A5E, then length (u32)
//!   index        CBOR, below
//!   tail         16 bytes:
//!                  index length   u32
//!                  index CRC-32C  u32
//!                  version        u16   1
//!                  zero           u16
//!                  magic          "APLG"
//! ```
//!
//! Numbers are little-endian. A reader fetches the last 256 KB, which holds the tail, the index and
//! usually the newest blocks, so opening a log at its end is one request. There is no header at the
//! front of a file or a block: objects are stored whole or not at all, so a second copy of the index
//! would protect nothing.
//!
//! Blocks are ordinary zstd frames and the index is a frame zstd skips, so `zstd -dc FILE` gives back
//! the log's bytes with no tool of ours.
//!
//! # The index
//!
//! ```text
//! { needs: [],                         ; features a reader must know; left out when empty
//!   runs: [
//!     { stream:     "sessions/claude-code/0f3c…",
//!       generation: 0,
//!       start:      1072634,           ; bytes [start, end) of the generation
//!       end:        1156810,
//!       closed:     true,              ; nothing follows in this generation; left out when false
//!       about:      { launch: "…", file: "projects/…" },   ; text from the writer, never read here
//!       blocks: [
//!         { at: 0, stored: 21544, length: 84176, codec: "zstd", sha256: h'…' } ] } ] }
//! ```
//!
//! - `at` and `stored` say where the block is in the file, and `length` its size uncompressed. Blocks
//!   follow each other from `start`, so a block's offset is the sum of the lengths before it.
//! - `sha256` is of the uncompressed bytes, so it stays the same when a block is compressed again some
//!   other way.
//! - A file has one run per stream. Files written today hold one run. A file of many streams from one
//!   window of time will hold many, and nothing else changes.
//!
//! # Changing it
//!
//! - `codec` names exact bytes and is never given a second meaning. `zstd` is one RFC 8878 frame, its
//!   length stated, its window at most 8 MB, no dictionary. A dictionary would be a new name, and a new
//!   field holding the dictionary's hash.
//! - A codec the reader does not know, a name in `needs` it does not know, or a higher `version` is
//!   refused, and the error says which.
//! - Any other field it does not know is ignored, so times or line counts can be added this way.
//! - Readers go out everywhere before any writer uses something new.
//!
//! # Names in the store
//!
//! ```text
//! streams/<stream>/live/<generation>/<start>            small files as written
//! streams/<stream>/rolled/<generation>/<start>-<end>    after roll-up
//! ```
//!
//! Generations and offsets are padded with zeros to 20 digits, so a listing is in order.
//!
//! - A live file is named by where it starts, not by a count. Two writers at the same place collide on
//!   one name, and the store lets only the first in.
//! - A generation is closed by an empty run with `closed`, at its end offset. A late writer finds the
//!   name taken.
//!
//! # Writing
//!
//! Each write succeeds only if its name is free. If it is taken, the [`Writer`] reads that file: if its
//! bytes match, it goes on from that file's end, and if not, it starts a new generation.
//!
//! # Rolling up
//!
//! A generation is rolled up when it has 8 MB or 500 live files not yet rolled, or when it closes.
//! [`roll_up`] does it:
//!
//! 1. Read the live files from the end of the last rolled one, in order, and check each block's hash.
//! 2. Write one rolled file, its blocks compressed harder.
//! 3. Read it back from the store, decompress it, and compare it with the live files.
//! 4. After an hour, delete the live files it covers ([`RolledUp::delete_live`]).
//!
//! Stopping anywhere loses nothing: live files go only once a checked rolled file covers them, and
//! doing it twice is harmless. It needs no database while each file holds one stream, because the
//! listing says what exists. Rolled files are never merged again.
//!
//! # Reading
//!
//! List the stream ([`Listing`]). Take rolled files in order, then live files from where they end, and
//! ignore live files already covered. Two that rolled up at once may leave rolled files that overlap:
//! at each place, the one that reaches furthest is taken. A gap is an error. If a live file has gone
//! since the listing, list again.
//!
//! # Deleting a stream
//!
//! Delete everything under `streams/<stream>/`.

mod error;
mod file;
mod listing;
mod roll_up;
mod writer;

pub use error::Error;
pub use file::About;
pub use listing::{list, Latest, Listing, Part, Rest};
pub use roll_up::{roll_up, RolledUp};
pub use writer::Writer;
