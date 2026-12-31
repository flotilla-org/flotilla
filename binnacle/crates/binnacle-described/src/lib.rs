//! binnacle-described: a sans-IO Table Source for Described Tables, the
//! tables a server describes on the wire. A `table` message carries a
//! Frictionless-style schema, then rows come as maps from field name to
//! value, as newline-delimited JSON or a CBOR sequence.
//!
//! The host does all I/O: a [`DescribedSource`] asks it to open a watch
//! ([`HostRequest::OpenWatch`]), the host feeds back the bytes it reads
//! through a [`Decoder`] (or messages it decoded itself), and the source
//! answers the Grid as an In-Memory Table Source over the rows. Live
//! changes (`upsert`, `delete`), resyncs, schema changes and the stream's
//! end apply in place; only a message of a type this crate does not know
//! comes back [`Received::Unhandled`]. [`encode_json_line`] and
//! [`encode_cbor_item`] write messages, as a server (or a fake one) does.

mod about;
mod answer;
mod clause;
mod event;
mod facet;
mod heading;
mod keys;
mod layout;
mod listing;
mod message;
mod pace;
mod percent;
mod question;
mod scope;
mod source;
mod verbs;
mod wire;

pub use about::{About, Fill};
pub use answer::{VerbAnswer, not_done, std_random};
pub use clause::equal;
pub use event::{Event, Unserved};
pub use facet::{Endpoint, Facet, Relation};
pub use heading::heading;
pub use listing::{ListedKind, ListedTable, Listing};
pub use message::{
    Category, DEFAULT_MAX_ITEM, DecodeError, Decoder, Encoding, Field, FieldType, ForeignKey,
    Message, Row, RowsMessage, Schema, Subject, TableMessage, address_kind, decode_cbor_item,
    decode_json_line, encode_cbor_item, encode_json_line,
};
pub use pace::{Backoff, Follow, VERB_RETRIES, jitter};
pub use percent::{decoded, encoded};
pub use question::question;
pub use scope::{CommandRequest, HostRequest, ROW_CAP, Scope, VerbRequest, WatchRequest};
pub use source::{
    Column, DescribedSource, Opening, PresentationRoutes, Received, ReceivedAll, Reference,
    Related, RowFacet, Status, Unhandled, Values, VerbTarget, group_by_presentation, param_json,
    typed,
};
pub use verbs::Verbs;
pub use wire::{Wire, deterministic_cbor};
