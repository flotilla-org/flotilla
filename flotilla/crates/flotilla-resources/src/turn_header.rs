//! The words a crew turn's header is written in (`[from <sender> (<relation>) · <facts>]`).
//! The framer (`flotilla_messaging::frame_turn`) writes headers in them, and the crew brief's
//! header legend is generated from them, so the legend names what crews actually receive.
use serde::Serialize;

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

/// The vocabulary as one value, for a template that explains it.
#[derive(Debug, Clone, Serialize)]
pub struct Vocabulary {
    pub open: &'static str,
    pub fact_separator: &'static str,
    pub system_sender: &'static str,
    pub operator_sender: &'static str,
    pub named_operator_prefix: &'static str,
    pub subject_prefix: &'static str,
    pub reply_expected: &'static str,
    pub outcome_expected: &'static str,
    pub relations: Vec<&'static str>,
}

/// The header vocabulary the framer writes in.
pub fn vocabulary() -> Vocabulary {
    Vocabulary {
        open: OPEN,
        fact_separator: FACT_SEPARATOR,
        system_sender: SYSTEM_SENDER,
        operator_sender: OPERATOR_SENDER,
        named_operator_prefix: NAMED_OPERATOR_PREFIX,
        subject_prefix: SUBJECT_PREFIX,
        reply_expected: REPLY_EXPECTED,
        outcome_expected: OUTCOME_EXPECTED,
        relations: MessageRelation::ALL.iter().map(|relation| relation.header_word()).collect(),
    }
}
