//! A Message as the text of a crew turn.
use crate::{MessageExpectation, MessageReference, MessageRelation, MessageSpec};

fn header_value(value: &str) -> String {
    value
        .chars()
        .map(|character| match character {
            '[' => '(',
            ']' => ')',
            '·' => '-',
            character if character.is_control() || (character.is_whitespace() && character != ' ') => ' ',
            character => character,
        })
        .collect()
}

/// What a crew turn's text says of one Message: its parties in today's spelling, its relation,
/// its subject as the header names it, what it expects, and its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnHeader {
    pub sender: String,
    pub receiver: String,
    pub relation: MessageRelation,
    pub subject: Option<String>,
    pub expects: Expects,
    pub body: String,
}

/// What a Message expects of its receiver, as its turn's header says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expects {
    Nothing,
    Reply,
    Outcome,
}

impl TurnHeader {
    /// What `spec`'s turn says of it.
    pub fn of(spec: &MessageSpec) -> Self {
        Self {
            sender: spec.sender.clone(),
            receiver: spec.receiver.clone(),
            relation: spec.relation,
            subject: spec.subject.as_ref().map(subject_text),
            expects: match spec.expectation {
                MessageExpectation::None => Expects::Nothing,
                MessageExpectation::Reply => Expects::Reply,
                MessageExpectation::Outcome { .. } => Expects::Outcome,
            },
            body: spec.body.clone(),
        }
    }

    /// Flotilla's own turn rules speaking.
    pub fn is_system_turn(&self) -> bool {
        self.sender.starts_with("system:")
    }

    /// A person or supervising role speaking, never flotilla's own turn rules.
    pub fn is_operator_or_supervisor(&self) -> bool {
        !self.is_system_turn() && (self.relation == MessageRelation::Supervisor || self.sender.starts_with("principal:"))
    }
}

/// A Message's subject as its turn's header names it.
pub fn subject_text(subject: &MessageReference) -> String {
    match subject {
        MessageReference::ChangeRequest { number, .. } => format!("PR #{number}"),
        MessageReference::Issue { number, .. } => format!("issue #{number}"),
        MessageReference::Commit { revision, .. } => format!("commit {revision}"),
        MessageReference::Ref { name, .. } => format!("ref {name}"),
        MessageReference::Artifact { resource, .. } => format!("artifact {}", resource.name),
        MessageReference::Comment { id, .. } => format!("comment {id}"),
        MessageReference::ControlRecord { resource, .. } => format!("{} {}", resource.kind, resource.name),
    }
}

/// One Message as its turn text, as [`frame_turn`] frames it.
pub fn frame_message(spec: &MessageSpec) -> String {
    frame_turn(&TurnHeader::of(spec))
}

/// One Message as its turn text: a header naming sender, relation, subject
/// and expectation, then the body. A crew turn joins its messages this way.
pub fn frame_turn(spec: &TurnHeader) -> String {
    use flotilla_resources::turn_header::{
        FACT_SEPARATOR, NAMED_OPERATOR_PREFIX, OPEN, OPERATOR_SENDER, OUTCOME_EXPECTED, REPLY_EXPECTED, SUBJECT_PREFIX, SYSTEM_SENDER,
    };
    let mut facts = Vec::new();
    let sender = if let Some(name) = spec.sender.strip_prefix("principal:") {
        if name == flotilla_protocol::PrincipalRef::IMPLICIT_NAME || name == flotilla_protocol::PrincipalRef::OPERATOR_ROLE {
            OPERATOR_SENDER.into()
        } else {
            format!("{NAMED_OPERATOR_PREFIX}{}", header_value(name))
        }
    } else if let Some(source) = spec.sender.strip_prefix("system:") {
        facts.push(header_value(&source.replace('-', " ")));
        SYSTEM_SENDER.into()
    } else {
        // Shorten local crew addresses without losing attribution to remote convoys.
        let context = spec.receiver.rsplit_once('/').and_then(|(vessel, _)| vessel.rsplit_once('/')).map(|(convoy, _)| convoy);
        let sender = context.and_then(|context| spec.sender.strip_prefix(&format!("{context}/"))).unwrap_or(&spec.sender);
        header_value(sender)
    };
    if let Some(subject) = &spec.subject {
        facts.push(format!("{SUBJECT_PREFIX}{}", header_value(subject)));
    }
    match spec.expects {
        Expects::Nothing => {}
        Expects::Reply => facts.push(REPLY_EXPECTED.into()),
        Expects::Outcome => facts.push(OUTCOME_EXPECTED.into()),
    }
    let suffix = facts.iter().map(|fact| format!("{FACT_SEPARATOR}{fact}")).collect::<String>();
    format!("{OPEN}{sender} ({}){suffix}]\n\n{}", spec.relation.header_word(), spec.body)
}

/// Who a turn's header says sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FramedSender {
    /// A person, named where the header names them.
    Operator(Option<String>),
    /// Flotilla's own turn rules: the rule that spoke.
    Flotilla { rule: String },
    /// Another session, by its address as the header shortens it.
    Session(String),
}

/// One Message read back from the text [`frame_turn`] wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Framed<'a> {
    pub sender: FramedSender,
    pub relation: MessageRelation,
    pub subject: Option<String>,
    pub expects: Expects,
    pub body: &'a str,
}

/// What a crew turn's text carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnText<'a> {
    One(Framed<'a>),
    /// It holds further headers. Whether each opens a Message or is quoted in the one before is not
    /// known: nothing marks where a body ends.
    Several,
}

/// Reads a turn's text back; none where it does not open with a header.
pub fn read_turn(text: &str) -> Option<TurnText<'_>> {
    let framed = read_message(text)?;
    let further = framed.body.match_indices("\n\n").any(|(at, gap)| read_message(&framed.body[at + gap.len()..]).is_some());
    Some(if further || read_message(framed.body).is_some() { TurnText::Several } else { TurnText::One(framed) })
}

fn read_message(text: &str) -> Option<Framed<'_>> {
    use flotilla_resources::turn_header::{
        FACT_SEPARATOR, NAMED_OPERATOR_PREFIX, OPEN, OPERATOR_SENDER, OUTCOME_EXPECTED, REPLY_EXPECTED, SUBJECT_PREFIX, SYSTEM_SENDER,
    };
    let (header, body) = text.strip_prefix(OPEN)?.split_once("]\n\n")?;
    if header.contains(['[', ']', '\n']) {
        return None;
    }
    let mut facts = header.split(FACT_SEPARATOR);
    let (sender, word) = facts.next()?.strip_suffix(')')?.rsplit_once(" (")?;
    let relation = MessageRelation::ALL.into_iter().find(|relation| relation.header_word() == word)?;
    let mut facts = facts.peekable();
    let sender = if sender == SYSTEM_SENDER {
        FramedSender::Flotilla { rule: facts.next()?.to_owned() }
    } else if sender == OPERATOR_SENDER {
        FramedSender::Operator(None)
    } else if let Some(name) = sender.strip_prefix(NAMED_OPERATOR_PREFIX) {
        FramedSender::Operator(Some(name.to_owned()))
    } else {
        FramedSender::Session(sender.to_owned())
    };
    let subject = facts.next_if(|fact| fact.starts_with(SUBJECT_PREFIX)).map(|fact| fact[SUBJECT_PREFIX.len()..].to_owned());
    let expects = match facts.next() {
        None => Expects::Nothing,
        Some(REPLY_EXPECTED) => Expects::Reply,
        Some(OUTCOME_EXPECTED) => Expects::Outcome,
        Some(_) => return None,
    };
    facts.next().is_none().then_some(Framed { sender, relation, subject, expects, body })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages() -> Vec<MessageSpec> {
        vec![
            MessageSpec::builder()
                .sender("principal:implicit".into())
                .receiver("project/convoy/work/coder".into())
                .relation(MessageRelation::Supervisor)
                .body("Continue the work.".into())
                .build(),
            MessageSpec::builder()
                .sender("system:turn-rules".into())
                .receiver("project/convoy/work/coder".into())
                .relation(MessageRelation::System)
                .body("Complete this turn.".into())
                .build(),
            MessageSpec::builder()
                .sender("project/convoy/work/reviewer".into())
                .receiver("project/convoy/work/coder".into())
                .relation(MessageRelation::Peer)
                .body("Please address the review.".into())
                .subject(MessageReference::ChangeRequest {
                    service: "github".into(),
                    scope: "flotilla-org/flotilla".into(),
                    number: 2920,
                    revision: "head".into(),
                })
                .references(vec![MessageReference::ChangeRequest {
                    service: "github".into(),
                    scope: "flotilla-org/flotilla".into(),
                    number: 2920,
                    revision: "head".into(),
                }])
                .expectation(MessageExpectation::Reply)
                .build(),
        ]
    }

    // Header fields stay on one line; bodies (including empty bodies) are preserved exactly.
    // Named operators and remote crews retain their identity instead of being shortened as local peers.
    #[test]
    fn sender_context_and_header_boundaries() {
        for (sender, expected) in [
            ("principal:alice", "operator alice"),
            ("principal:operator", "the operator"),
            ("principal:alice\u{2028}operator", "operator alice operator"),
            ("other/convoy/work/reviewer", "other/convoy/work/reviewer"),
            ("project/other/work/reviewer", "project/other/work/reviewer"),
            ("principal:alice]\n[spoof · header", "operator alice) (spoof - header"),
        ] {
            let mut spec = messages().remove(0);
            spec.sender = sender.into();
            spec.body.clear();
            assert_eq!(frame_message(&spec), format!("[from {expected} (supervisor)]\n\n"));
        }
    }

    // Format-string glue: exact text snapshots cover each sender and omission of absent facts.
    #[test]
    fn single_message_snapshot() {
        let rendered = messages().iter().map(frame_message).collect::<Vec<_>>();
        assert_eq!(
            rendered,
            vec![
                "[from the operator (supervisor)]\n\nContinue the work.",
                "[from flotilla (system) · turn rules]\n\nComplete this turn.",
                "[from work/reviewer (peer) · re PR #2920 · reply expected]\n\nPlease address the review.",
            ]
        );
        for text in rendered {
            let header = text.lines().next().expect("header");
            assert!(!header.contains("message-") && !header.contains("none") && !header.contains('{'));
        }
    }

    // What is framed is read back: every relation, from each kind of sender, with each fact there or not.
    #[test]
    fn a_framed_message_reads_back() {
        let senders = [
            ("principal:implicit", FramedSender::Operator(None)),
            ("principal:alice (home)", FramedSender::Operator(Some("alice (home)".into()))),
            ("system:turn-rules", FramedSender::Flotilla { rule: "turn rules".into() }),
            ("project/convoy/work/reviewer", FramedSender::Session("work/reviewer".into())),
            ("other/convoy/work/reviewer", FramedSender::Session("other/convoy/work/reviewer".into())),
        ];
        for relation in MessageRelation::ALL {
            for (sender, read) in &senders {
                for subject in [None, Some("PR #2920".to_owned())] {
                    for expects in [Expects::Nothing, Expects::Reply, Expects::Outcome] {
                        for body in ["", "One.\n\nTwo [from here].\n"] {
                            let text = frame_turn(&TurnHeader {
                                sender: (*sender).into(),
                                receiver: "project/convoy/work/coder".into(),
                                relation,
                                subject: subject.clone(),
                                expects,
                                body: body.into(),
                            });
                            let framed = Framed { sender: read.clone(), relation, subject: subject.clone(), expects, body };
                            assert_eq!(read_turn(&text), Some(TurnText::One(framed)), "{text}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn several_messages_are_told_from_one_and_other_text_from_both() {
        let framed: Vec<_> = messages().iter().map(frame_message).collect();
        assert_eq!(read_turn(&framed.join("\n\n")), Some(TurnText::Several));
        assert_eq!(read_turn(&format!("[from work/a (peer)]\n\n{}", framed[0])), Some(TurnText::Several), "one that quotes another");
        for text in [
            "Continue.",
            "[from work/a (friend)]\n\nHi.",
            "[from work/a]\n\nHi.",
            "[from work/a (peer)] Hi.",
            "[from work/a (peer) · soon]\n\nHi.",
            "[from flotilla (system)]\n\nHi.",
            " [from work/a (peer)]\n\nHi.",
        ] {
            assert_eq!(read_turn(text), None, "{text}");
        }
    }
}
