//! Resource-backed message admission, delivery and receiver routing.
// Deliberate private imports preserve the moved modules' `crate::` paths during
// this mechanical split. Only messaging-owned items are publicly re-exported;
// resources and store helpers keep their existing ownership.
use flotilla_resources::*;
use flotilla_store::*;
mod engine_messages;
pub use engine_messages::{
    latest_admitted, AdmittedMessage, AskedSession, EngineMessages, InboxChange, MessageResolution, OutsideSession, QuestionStanding,
    SeatMessage, SentMessage, SessionQuestion, StallOf, UncoveredWork,
};
mod intent;
pub use intent::{Admitted, Intent, IntentExpectation, IntentReference, IntentRequest};
mod framing;
pub use framing::{
    frame_message, frame_turn, read_turn, subject_text, without_endings, Expects, Framed, FramedSender, Part, TurnHeader, TurnText,
};
mod message_inbox;
pub use message_inbox::*;
mod role_routing;
pub use role_routing::*;
mod convoy_titles;
pub use convoy_titles::{listed_convoys, resolve_title, TitleCaller, TitleLevel, TitledContacts, TitledConvoy};
