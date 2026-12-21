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
//! The bytes come through a [`ByteSource`], so where the file lives is the source's business, not
//! the shipper's. [`Follow`] reads a home in a vessel through the vessel's agent.

mod chunk;
mod follow;
mod page;
mod read;
mod shipper;
mod source;
mod stream;

pub use flotilla_agent_connector::StreamKey;
pub use follow::{Follow, Followed, Listed, ListedKind, VesselFiles};
pub use page::{list, read_page, summary, Cursor, Page, Part, StreamSummary};
pub use read::{read, Generation, ReadError};
pub use shipper::{spawn, Progress, Settings, Shipping};
pub use source::{ByteSource, SourceFile};
pub use stream::{ShipError, Stream};
