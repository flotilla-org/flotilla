//! The contract a harness connector implements (#2951 ruling 2, ADR 0060).
//!
//! A harness connector (one crate per harness, such as Codex or Claude Code)
//! implements [`Connector`]: the segments a choice of it carries, the session
//! shapes it supports and how each is launched ([`Launcher`]), how its hooks parse, a stream of state readings marked native or
//! inferred, per [`Operation`] and running harness version, which agent
//! transports it offers and which state signals it trusts, and per harness
//! version its session log ([`SessionLogs`]).
//!
//! A host registers [`AgentTransport`]s, the live ways input reaches a
//! session, and a [`TransportRouter`] picks one per delivery from the
//! connector's declarations plus configuration (ADR 0059 §4). A message is
//! delivered by one transport, never two where that can be avoided, and at
//! least one must deliver it; the router reports which transport it used so
//! the receipt can name it.
//!
//! This crate holds traits and value types only. It has no resource types and
//! no store; `ci/boundaries/check.py` refuses any edge to them.

mod choice;
mod connector;
mod conversation;
mod declaration;
mod memory;
mod router;
mod session_log;
mod state;
mod transport;

pub use choice::{valid_model, valid_token, ChosenSegments, SegmentDeclaration, SegmentKind, SegmentValues, Segments};
pub use connector::{Connector, HookReading, LaunchPlan, LaunchRequest, Launcher, Lifecycle, LiveSession, SessionShape, ShapeId};
pub use conversation::{shorten, Conversation, Start, Translate, OUTPUT_CAP};
pub use declaration::{
    HarnessRef, KeystrokeDeclarations, Operation, OperationDeclaration, RouteDeclarations, TransportId, TransportOffer, KEYSTROKE,
    TUI_SHAPE,
};
pub use memory::{MemoryKey, MemoryTree};
pub use router::{Failover, OperationPolicy, Routed, RouterConfig, TransportRouter};
pub use session_log::{
    identify, kept, log_set, push_turn, Fork, FormatTraits, HomeFiles, LogFilePattern, LogRole, PromptFate, PromptRecord, Replacement,
    SessionLog, SessionLogs, Speaker, StreamKey, ThreadId, Turn,
};
pub use state::{arbitrate, AgentState, Confidence, StateReading, StateSignal, StateStream, DEFAULT_STATE_ORDER};
pub use transport::{AgentTransport, Delivery, DeliveryTarget, SubmissionRef, TransportObservation, TransportOutcome};
