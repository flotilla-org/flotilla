//! Ships a harness thread's session log to an object store as it grows (#3796).
//!
//! A thread's transcript is one stream under its [`StreamKey`]:
//! `sessions/<harness>/<thread>/<generation>/<seq>`. Each object is written once, with
//! `If-None-Match: *` ([`object_store::PutMode::Create`]), and holds a one-line JSON
//! [`Header`] followed by raw transcript bytes: no redaction, truncation or normalising. A chunk
//! is cut only at a line end, so an unfinished last line is held back until it is finished.
//!
//! - **Generations.** A launch (one AgentSession) writes its part of the thread in a generation
//!   of its own. It starts where the last generation ended when the file is the one shipped
//!   from and at least as long, or at 0 when the file was replaced or truncated. A generation
//!   that stops early ends with a close marker.
//! - **Hash chain.** Each header carries `chain = sha256(previous chain ‖ body)` within its
//!   generation, so a reader can tell a generation that was rewritten from one that only grew.
//!   A generation's `start` says where in the file it takes over from the one before.
//! - **Progress** is what the store holds. A [`Stream`] opens from one listing of the stream and
//!   the last chunk's header, and advances only once the store has confirmed a write; after a
//!   restart it carries on without a duplicate or a gap. A racing writer's chunk is kept.
//!
//! Streams are also read where their generations are stored in the append-only log format
//! ([`flotilla_append_log`]), as the stream `sessions/<harness>/<thread>`, each file saying its `launch`
//! and its `file`. Every reader here joins generations of either kind in order; nothing writes that format
//! yet.
//!
//! The bytes come through a [`ByteSource`], so where the file lives is the source's business, not
//! the shipper's. [`VesselTranscript`] reads a home in a vessel through the vessel's agent.
//!
//! A harness's memory files ship beside the streams, as whole-file versions under the
//! conversation's [`MemoryKey`] ([`Memory`]). A launch in a new home takes both back:
//! [`restore_set`] rebuilds the files a thread's resume needs, and [`newest_memory`] reads the
//! newest version of each memory file.

mod ahead;
mod chunk;
mod chunks;
mod follow;
mod log;
mod memory;
mod page;
mod read;
mod rebuild;
mod shipped;
mod shipper;
mod source;
mod stream;

pub use flotilla_agent_connector::{MemoryKey, StreamKey};
pub use follow::{transcripts, Followed, Listed, ListedKind, VesselFiles, VesselTranscript};
pub use memory::{newest_memory, Memory, MemoryFile};
pub use page::{list, read_page, summary, Cursor, Page, Part, Place, StreamSummary};
pub use read::{read, Generation, ReadError};
pub use rebuild::{restore_set, NotRestored, Restored};
pub use shipped::Shipped;
pub use shipper::{spawn, Failure, Progress, Settings, Shipping};
pub use source::{ByteSource, SourceFile};
pub use stream::{FailedAt, ShipError, Stream};
