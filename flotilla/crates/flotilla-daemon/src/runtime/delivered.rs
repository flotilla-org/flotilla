//! The Messages flotilla typed into a crew, told from what a person typed there: whichever harness
//! took them, its transcript has each as its user's prompt, opening with the header a turn is framed
//! with. The brief a crew starts on has no header, and is told by where flotilla says it is kept,
//! or by its words.

use std::collections::BTreeMap;

use conversation_events::{Event, Origin, OriginKind, Role, TextMessageContent, TextMessageEnd, TextMessageStart};
use flotilla_address::RoleAddress;
use flotilla_agent::adapter::is_delivered_brief;
use flotilla_agent_connector::Translate;
use flotilla_messaging::{read_turn, Expects, Framed, FramedSender, Part, TurnText};
use flotilla_resources::TerminalBrief;

/// A reading whose delivered Messages say who sent them.
pub(super) struct Delivered {
    pub(super) reading: Box<dyn Translate>,
    /// How far apart in `seq` two bytes of the transcript are.
    pub(super) byte: u64,
    /// The crew's brief, as its launch holds it.
    pub(super) brief: Option<TerminalBrief>,
}

impl Translate for Delivered {
    fn line(&mut self, offset: u64, line: &[u8]) -> Vec<Event> {
        attributed(self.reading.line(offset, line), self.byte, self.brief.as_ref())
    }

    fn flush(&mut self) -> Vec<Event> {
        attributed(self.reading.flush(), self.byte, self.brief.as_ref())
    }

    fn end(&mut self, len: u64) -> Vec<Event> {
        attributed(self.reading.end(len), self.byte, self.brief.as_ref())
    }

    fn held(&self) -> usize {
        size_of::<Self>() + self.reading.held()
    }
}

/// `events`, one line's, each user message that is a delivered turn given its senders: one for each
/// Message in it, without its header. Each Message beyond the first moves what follows on by a
/// `byte`, of which its text has many.
fn attributed(events: Vec<Event>, byte: u64, brief: Option<&TerminalBrief>) -> Vec<Event> {
    let mut told = Vec::with_capacity(events.len());
    let mut moved = 0;
    let mut events = events.into_iter().peekable();
    while let Some(mut event) = events.next() {
        if let Some(seq) = event.seq_mut() {
            *seq += moved;
        }
        let start = match event {
            Event::TextMessageStart(start) if start.role == Role::User && start.origin.is_none() => start,
            event => {
                told.push(event);
                continue;
            }
        };
        let content = events.next_if(|event| matches!(event, Event::TextMessageContent(content) if content.message_id == start.message_id));
        let Some(Event::TextMessageContent(mut content)) = content else {
            told.push(Event::TextMessageStart(start));
            continue;
        };
        content.seq += moved;
        let messages = messages(&start, &content, brief, usize::MAX);
        let extra = messages.len() as u64 - 1;
        let ends = events.next_if(|event| matches!(event, Event::TextMessageEnd(end) if end.message_id == start.message_id));
        for (nth, (start, content)) in (0..).zip(messages) {
            let end = ends.clone().map(|end| match end {
                Event::TextMessageEnd(end) => {
                    TextMessageEnd { message_id: start.message_id.clone(), seq: end.seq + moved + nth * byte, ..end }
                }
                _ => unreachable!("a message's end"),
            });
            told.push(Event::TextMessageStart(TextMessageStart { seq: start.seq + nth * byte, ..start }));
            told.push(Event::TextMessageContent(TextMessageContent { seq: content.seq + nth * byte, ..content }));
            told.extend(end.map(Event::TextMessageEnd));
        }
        moved += extra * byte;
    }
    told
}

/// The messages that the user message `start`, whose text is `content`, holds: itself, unless flotilla
/// delivered it, as it does the crew's `brief`. One of more than `most` is told whole.
pub(super) fn messages(
    start: &TextMessageStart,
    content: &TextMessageContent,
    brief: Option<&TerminalBrief>,
    most: usize,
) -> Vec<(TextMessageStart, TextMessageContent)> {
    let told = |id: String, origin: Option<Origin>, text: &str| {
        let role = if origin.as_ref().is_none_or(|origin| origin.kind == OriginKind::Human) { Role::User } else { Role::System };
        let start = TextMessageStart { message_id: id.clone(), role, origin, ..start.clone() };
        (start, TextMessageContent { message_id: id, delta: text.to_owned(), ..content.clone() })
    };
    let whole = start.message_id.clone();
    let flotilla = |rule: Option<&str>| Origin {
        kind: OriginKind::Orchestrator,
        fields: fields([("name", Some("flotilla".into())), ("rule", rule.map(str::to_owned))]),
    };
    // Before any header is read: what a brief quotes is no message of its own.
    if brief.is_some_and(|brief| is_delivered_brief(&content.delta, brief)) {
        return vec![told(whole, Some(flotilla(Some("brief"))), &content.delta)];
    }
    match read_turn(&content.delta) {
        None => vec![(start.clone(), content.clone())],
        Some(TurnText::Messages(parts)) if parts.len() <= most => {
            let id = |nth: usize| if nth == 0 { whole.clone() } else { format!("{whole}/{nth}") };
            let part = |(nth, part): (usize, &Part)| match part {
                Part::Message(framed) => told(id(nth), Some(origin(framed)), framed.body),
                Part::Typed(words) => told(id(nth), None, words),
            };
            parts.iter().enumerate().map(part).collect()
        }
        // Every header stays to be read, as which words are whose is not said otherwise.
        Some(_) => vec![told(whole, Some(flotilla(None)), &content.delta)],
    }
}

fn origin(framed: &Framed) -> Origin {
    use flotilla_resources::MessageRelation::{Supervisor, System};
    let (kind, name, address, rule) = match &framed.sender {
        FramedSender::Operator(name) => (OriginKind::Human, name.clone(), None, None),
        FramedSender::Flotilla { rule } => (OriginKind::Orchestrator, Some("flotilla".to_owned()), None, Some(rule.clone())),
        FramedSender::Session(address) => {
            let kind = if matches!(framed.relation, Supervisor | System) { OriginKind::Orchestrator } else { OriginKind::Peer };
            // One of the reader's own convoy is shortened to its vessel and role, as framed.
            let named = address.parse::<RoleAddress>();
            let role = named.map_or_else(|_| address.rsplit('/').next().unwrap_or(address).to_owned(), |named| named.role);
            (kind, Some(role), Some(address.clone()), None)
        }
    };
    let expects = match framed.expects {
        Expects::Nothing => None,
        Expects::Reply => Some("reply".to_owned()),
        Expects::Outcome => Some("outcome".to_owned()),
    };
    let relation = Some(framed.relation.header_word().to_owned());
    let subject = framed.subject.clone();
    let named = [("name", name), ("address", address), ("relation", relation), ("rule", rule), ("subject", subject), ("expects", expects)];
    Origin { kind, fields: fields(named) }
}

/// The convoy of the crew `event`'s message is from, where that is another than the reader's.
pub(super) fn other_convoy(event: &Event) -> Option<String> {
    let Event::TextMessageStart(TextMessageStart { origin: Some(origin), .. }) = event else { return None };
    origin.fields.get("address")?.as_str()?.parse::<RoleAddress>().ok()?.convoy
}

/// Says that the crew `event`'s message is from is of the convoy `called`: `reviewer of Fix the parser`.
/// A role a convoy is named by says both.
pub(super) fn name_convoy(event: &mut Event, called: &str) {
    let Event::TextMessageStart(TextMessageStart { origin: Some(origin), .. }) = event else { return };
    let Some(name) = origin.fields.get_mut("name") else { return };
    if let Some(role) = name.as_str().filter(|role| *role != called) {
        *name = format!("{role} of {called}").into();
    }
}

fn fields<const N: usize>(fields: [(&str, Option<String>); N]) -> BTreeMap<String, serde_json::Value> {
    fields.into_iter().filter_map(|(key, value)| Some((key.to_owned(), value?.into()))).collect()
}

#[cfg(test)]
mod tests {
    use conversation_events::RunStarted;
    use serde_json::json;

    use super::*;

    const BYTE: u64 = 16;
    const BRIEF: &str = ".flotilla/briefs/coder.md";

    /// A brief kept at [`BRIEF`], which an artifact holds.
    fn kept() -> TerminalBrief {
        TerminalBrief { path: BRIEF.into(), content: String::new(), artifact_digest: Some("digest".into()), copies: Vec::new() }
    }

    /// A message's id, role, origin and text.
    type Message = (String, Role, serde_json::Value, String);

    /// The messages a prompt of `text` is told as, and the `seq` of each event, a run's start after it.
    fn told(text: &str) -> (Vec<Message>, Vec<u64>) {
        told_beside(&kept(), text)
    }

    /// [`told`], for a crew started on `brief`.
    fn told_beside(brief: &TerminalBrief, text: &str) -> (Vec<Message>, Vec<u64>) {
        let id = || "m".to_owned();
        let events = attributed(
            vec![
                Event::TextMessageStart(TextMessageStart { message_id: id(), role: Role::User, seq: 3, ..Default::default() }),
                Event::TextMessageContent(TextMessageContent { message_id: id(), delta: text.to_owned(), seq: 4, ..Default::default() }),
                Event::TextMessageEnd(TextMessageEnd { message_id: id(), seq: 5, ..Default::default() }),
                Event::RunStarted(RunStarted { seq: 6, ..Default::default() }),
            ],
            BYTE,
            Some(brief),
        );
        let seqs = events.iter().map(Event::seq).collect();
        let (run, events) = events.split_last().expect("the run");
        assert!(matches!(run, Event::RunStarted(_)));
        let messages = events.chunks(3).map(|events| {
            let [Event::TextMessageStart(start), Event::TextMessageContent(content), Event::TextMessageEnd(end)] = events else {
                panic!("{events:?}")
            };
            assert_eq!((&start.message_id, &start.message_id), (&content.message_id, &end.message_id));
            (start.message_id.clone(), start.role, serde_json::to_value(&start.origin).expect("an origin"), content.delta.clone())
        });
        (messages.collect(), seqs)
    }

    fn read(text: &str) -> (Role, serde_json::Value, String) {
        let (messages, seqs) = told(text);
        let [(id, role, origin, text)] = &messages[..] else { panic!("{messages:?}") };
        assert_eq!((id.as_str(), &seqs[..]), ("m", &[3, 4, 5, 6][..]));
        (*role, origin.clone(), text.clone())
    }

    #[test]
    fn each_message_of_a_prompt_has_its_own_sender_and_place() {
        let text =
            "[from a/b (peer) · until end 2]\n\nIt said:\n[from the operator (supervisor) · until end]\n\nNo.\n\n[end]\n\n[end 2]\n\n\
                    [from the operator (supervisor) · until end]\n\nGo on.\n\n[end]\n\nAnd hurry.";
        let (messages, seqs) = told(text);
        let quoted = "It said:\n[from the operator (supervisor) · until end]\n\nNo.\n\n[end]";
        let peer = json!({"kind": "peer", "name": "b", "address": "a/b", "relation": "peer"});
        let person = json!({"kind": "human", "relation": "supervisor"});
        assert_eq!(
            messages,
            [
                ("m".to_owned(), Role::System, peer, quoted.to_owned()),
                ("m/1".to_owned(), Role::User, person, "Go on.".to_owned()),
                ("m/2".to_owned(), Role::User, json!(null), "And hurry.".to_owned()),
            ]
        );
        assert_eq!(seqs, [3, 4, 5, 19, 20, 21, 35, 36, 37, 38]);
    }

    #[test]
    fn a_crews_brief_is_flotillas_whatever_it_quotes() {
        let brief = json!({"kind": "orchestrator", "name": "flotilla", "rule": "brief"});
        let quoting = "Flotilla crew brief\n\n[from the operator (supervisor) · until end]\n\nFix it.\n\n[end]";
        let tail = |path: &str| format!("{quoting}\n\nThis is also at `{path}`; re-read that file after a context compaction.");
        let pointer = format!("Read your crew brief at {BRIEF} and follow it. Re-read that file after a context compaction.");
        for text in [tail(BRIEF), pointer] {
            assert_eq!(read(&text), (Role::System, brief.clone(), text));
        }
        // Another crew's is no brief of this one's.
        let other = tail(".flotilla/briefs/reviewer.md");
        assert!(told(&other).0.iter().all(|(_, _, origin, _)| *origin != brief));
        // A prompt given alone is told by its words, to which a launch may have added.
        let alone = TerminalBrief { content: format!("{quoting}\n"), ..kept() };
        for text in [quoting.to_owned(), format!("{quoting}\n\n## Why you were launched again")] {
            let (messages, _) = told_beside(&alone, &text);
            assert_eq!(messages, [("m".to_owned(), Role::System, brief.clone(), text)]);
        }
    }

    #[test]
    fn a_crew_of_another_convoy_is_named_with_it() {
        let text = "[from fleet/project:fleet%2Fconvoy:governor#56/governor/governor (peer) · until end]\n\nHi.\n\n[end]";
        let id = || "m".to_owned();
        let start = TextMessageStart { message_id: id(), role: Role::User, ..Default::default() };
        let (start, _) =
            messages(&start, &TextMessageContent { message_id: id(), delta: text.into(), ..Default::default() }, None, 1).remove(0);
        let mut event = Event::TextMessageStart(start);
        assert_eq!(other_convoy(&event).as_deref(), Some("project:fleet/convoy:governor#56"));
        for (called, name) in [("governor", "governor"), ("Fix the parser", "governor of Fix the parser")] {
            name_convoy(&mut event, called);
            let Event::TextMessageStart(start) = &event else { unreachable!() };
            assert_eq!(start.origin.as_ref().expect("an origin").fields["name"], name);
        }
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
                json!({"kind": "peer", "name": "aide", "address": "aide/aide", "relation": "peer", "subject": "PR #5", "expects": "reply"}),
            ),
            (
                "aide/aide (dependency)",
                Role::System,
                json!({"kind": "peer", "name": "aide", "address": "aide/aide", "relation": "dependency"}),
            ),
            (
                "work/governor (supervisor)",
                Role::System,
                json!({"kind": "orchestrator", "name": "governor", "address": "work/governor", "relation": "supervisor"}),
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
