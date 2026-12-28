//! The words a crew turn's header is written in (`[from <sender> (<relation>) · <facts> · until end]`).
//! The framer (`flotilla_messaging::frame_turn`) writes headers in them, and the crew brief's
//! header legend is generated from them, so the legend names what crews actually receive.
use crate::MessageRelation;

/// Opens a header, before its sender.
pub const OPEN: &str = "[from ";
/// Separates a header's facts from its sender and relation, and from each other.
pub const FACT_SEPARATOR: &str = " · ";
/// The sender of a turn flotilla's own rules wrote; its first fact names the rule.
pub const SYSTEM_SENDER: &str = "flotilla";
/// The sender of a turn from the implicit operator.
pub const OPERATOR_SENDER: &str = "the operator";
/// Prefixes a named operator's name.
pub const NAMED_OPERATOR_PREFIX: &str = "operator ";
/// Prefixes the fact naming a turn's subject.
pub const SUBJECT_PREFIX: &str = "re ";
/// The fact of a turn that expects a reply.
pub const REPLY_EXPECTED: &str = "reply expected";
/// The fact of a turn that expects an outcome.
pub const OUTCOME_EXPECTED: &str = "outcome expected";
/// Prefixes the last fact, naming the line that ends the message.
pub const ENDING_PREFIX: &str = "until ";
/// What the line that ends a message says, in brackets; a number follows where the message itself
/// has that line.
pub const END: &str = "end";

impl MessageRelation {
    /// Every relation, in the order a legend lists them.
    pub const ALL: [MessageRelation; 5] = [
        MessageRelation::Supervisor,
        MessageRelation::Peer,
        MessageRelation::Dependency,
        MessageRelation::Dependee,
        MessageRelation::System,
    ];

    /// The relation as a turn's header names it.
    pub fn header_word(self) -> &'static str {
        match self {
            MessageRelation::Supervisor => "supervisor",
            MessageRelation::Peer => "peer",
            MessageRelation::Dependency => "dependency",
            MessageRelation::Dependee => "dependee",
            MessageRelation::System => "system",
        }
    }
}
