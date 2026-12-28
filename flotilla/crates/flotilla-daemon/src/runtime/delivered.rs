//! The Messages flotilla typed into a crew, told from what a person typed there: whichever harness
//! took them, its transcript has each as its user's prompt, opening with the header a turn is framed
//! with.

use std::collections::BTreeMap;

use conversation_events::{Event, Origin, OriginKind, Role};
use flotilla_agent_connector::Translate;
use flotilla_messaging::{read_turn, Expects, Framed, FramedSender, TurnText};

/// A reading whose delivered Messages say who sent them.
pub(super) struct Delivered(pub(super) Box<dyn Translate>);

impl Translate for Delivered {
    fn line(&mut self, offset: u64, line: &[u8]) -> Vec<Event> {
        attributed(self.0.line(offset, line))
    }

    fn flush(&mut self) -> Vec<Event> {
        attributed(self.0.flush())
    }

    fn end(&mut self, len: u64) -> Vec<Event> {
        attributed(self.0.end(len))
    }
}

/// `events`, each user message that is a delivered turn given its sender, and its text without the
/// header. A message's text follows its start.
fn attributed(mut events: Vec<Event>) -> Vec<Event> {
    for at in 1..events.len() {
        let (before, rest) = events.split_at_mut(at);
        let (Some(Event::TextMessageStart(start)), Some(Event::TextMessageContent(content))) = (before.last_mut(), rest.first_mut()) else {
            continue;
        };
        if start.role != Role::User || start.origin.is_some() || start.message_id != content.message_id {
            continue;
        }
        let Some(turn) = read_turn(&content.delta) else { continue };
        let (origin, body) = match turn {
            TurnText::One(framed) => (origin(&framed), Some(framed.body.to_owned())),
            // Which words are whose is not known, so every header stays to be read.
            TurnText::Several => (Origin { kind: OriginKind::Orchestrator, fields: fields([("name", Some("flotilla".into()))]) }, None),
        };
        if origin.kind != OriginKind::Human {
            start.role = Role::System;
        }
        start.origin = Some(origin);
        if let Some(body) = body {
            content.delta = body;
        }
    }
    events
}

fn origin(framed: &Framed) -> Origin {
    use flotilla_resources::MessageRelation::{Supervisor, System};
    let (kind, name, rule) = match &framed.sender {
        FramedSender::Operator(name) => (OriginKind::Human, name.clone(), None),
        FramedSender::Flotilla { rule } => (OriginKind::Orchestrator, Some("flotilla".to_owned()), Some(rule.clone())),
        FramedSender::Session(address) => {
            let kind = if matches!(framed.relation, Supervisor | System) { OriginKind::Orchestrator } else { OriginKind::Peer };
            (kind, Some(address.clone()), None)
        }
    };
    let expects = match framed.expects {
        Expects::Nothing => None,
        Expects::Reply => Some("reply".to_owned()),
        Expects::Outcome => Some("outcome".to_owned()),
    };
    let relation = Some(framed.relation.header_word().to_owned());
    let subject = framed.subject.clone();
    Origin { kind, fields: fields([("name", name), ("relation", relation), ("rule", rule), ("subject", subject), ("expects", expects)]) }
}

fn fields<const N: usize>(fields: [(&str, Option<String>); N]) -> BTreeMap<String, serde_json::Value> {
    fields.into_iter().filter_map(|(key, value)| Some((key.to_owned(), value?.into()))).collect()
}

#[cfg(test)]
mod tests {
    use conversation_events::{TextMessageContent, TextMessageStart};
    use serde_json::json;

    use super::*;

    fn read(text: &str) -> (Role, serde_json::Value, String) {
        let id = || "m".to_owned();
        let events = attributed(vec![
            Event::TextMessageStart(TextMessageStart { message_id: id(), role: Role::User, ..Default::default() }),
            Event::TextMessageContent(TextMessageContent { message_id: id(), delta: text.to_owned(), ..Default::default() }),
        ]);
        let [Event::TextMessageStart(start), Event::TextMessageContent(content)] = &events[..] else { panic!("{events:?}") };
        (start.role, serde_json::to_value(&start.origin).expect("an origin"), content.delta.clone())
    }

    #[test]
    fn a_delivered_turn_names_its_sender_and_leaves_its_text_clean() {
        let clean = "Done.".to_owned();
        for (header, role, origin) in [
            ("the operator (supervisor)", Role::User, json!({"kind": "human", "relation": "supervisor"})),
            ("operator alice (peer)", Role::User, json!({"kind": "human", "name": "alice", "relation": "peer"})),
            (
                "aide/aide (peer) · re PR #5 · reply expected",
                Role::System,
                json!({"kind": "peer", "name": "aide/aide", "relation": "peer", "subject": "PR #5", "expects": "reply"}),
            ),
            ("aide/aide (dependency)", Role::System, json!({"kind": "peer", "name": "aide/aide", "relation": "dependency"})),
            (
                "work/governor (supervisor)",
                Role::System,
                json!({"kind": "orchestrator", "name": "work/governor", "relation": "supervisor"}),
            ),
            (
                "flotilla (system) · turn rules",
                Role::System,
                json!({"kind": "orchestrator", "name": "flotilla", "relation": "system", "rule": "turn rules"}),
            ),
        ] {
            assert_eq!(read(&format!("[from {header}]\n\nDone.")), (role, origin, clean.clone()), "{header}");
        }
        let several = "[from a/a (peer)]\n\nDone.\n\n[from the operator (supervisor)]\n\nGo on.";
        assert_eq!(read(several), (Role::System, json!({"kind": "orchestrator", "name": "flotilla"}), several.to_owned()));
        for text in ["Go on.", "[from me] Go on."] {
            assert_eq!(read(text), (Role::User, json!(null), text.to_owned()));
        }
    }
}
