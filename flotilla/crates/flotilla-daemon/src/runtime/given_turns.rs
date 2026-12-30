//! Which turns a feeder's thread was given already (#5561).
//!
//! A feeder's crew must be given each message once, though the answer to a turn may be lost or late,
//! and though the daemon that gave it may have ended. What a thread was given is its server's to say:
//! the thread shows every prompt its agent took up, and the server lists those it gave that the thread
//! has yet to show. A turn's id is made of its messages, so either names the messages it carried.
//!
//! An older server lists nothing, and gives an id offered again to the agent again.
//!
//! A thread may be long, and a turn retried many times: a turn is looked for by its id, newest events
//! first and each event once. Only what an earlier daemon may have given is looked for by its messages,
//! in the whole thread, once.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    future::Future,
};

use conversation_events::{Event, Page, Role, StateSnapshot, STATUS, STATUS_IDLE};
use flotilla_agent_connector::kept;
use flotilla_messaging::without_endings;
use serde::Deserialize;

use super::primitives::run_id;

#[derive(Clone, Debug, Deserialize)]
pub(super) struct Prompt {
    id: String,
    /// As its harness keeps it: a prompt read back from a session log may differ in its whitespace.
    #[serde(rename = "content")]
    text: String,
}

/// What `GET /threads/{id}/given` answers.
#[derive(Debug, Deserialize)]
pub(super) struct Unshown {
    /// The server gives a message offered again once.
    pub(super) repeats: bool,
    pub(super) messages: Vec<Prompt>,
}

/// A turn offered before, and offered again as the same one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Again {
    pub(super) id: String,
    /// The thread shows it: there is nothing to offer.
    pub(super) shown: bool,
}

/// How many choices of messages are tried for one prompt, past which it is taken for another's.
const TRIES: usize = 10_000;

impl Unshown {
    pub(super) fn lists(&self, id: &str) -> bool {
        self.messages.iter().any(|prompt| prompt.id == id)
    }
}

/// What the daemon knows of a feeder launch's thread, so each retry reads only what is new of it.
#[derive(Debug, Default)]
pub(super) struct Asked {
    /// The turns not answered for, by their messages: each may have been given.
    pub(super) unanswered: Vec<Vec<String>>,
    /// The thread shows none of those before this event.
    pub(super) searched: u64,
    /// The messages known not to have been given by an earlier daemon or to an earlier launch.
    pub(super) cleared: BTreeSet<String>,
}

/// Which of `prompts` carried some of the messages `due`, each a name and its text in the order they
/// were admitted, one that `waits` still among them: its id, and those it carried.
pub(super) fn turn(prompts: &[Prompt], due: &[(String, String)], waits: impl Fn(usize) -> bool) -> Option<(String, Vec<usize>)> {
    let some_wait = |carried: &Vec<usize>| carried.iter().any(|index| waits(*index));
    let names: Vec<String> = due.iter().map(|(name, _)| name.clone()).collect();
    let spelled = |spell: fn(&str) -> String| -> Vec<_> { due.iter().map(|(name, text)| (name.as_str(), kept(&spell(text)))).collect() };
    // Framed as they are now, or as an earlier daemon framed them.
    let spellings = [spelled(str::to_owned), spelled(without_endings)];
    let by_text = |prompt: &Prompt| Some((prompt.id.clone(), spellings.iter().find_map(|due| carried(prompt, due)).filter(some_wait)?));
    neighbours(prompts, &names, some_wait).or_else(|| prompts.iter().find_map(by_text))
}

/// The turn among `prompts` that carried neighbours of the messages `names`, as most do: a turn takes
/// all that is due. Found by id alone, since a message's header may be spelled anew since.
fn neighbours(prompts: &[Prompt], names: &[String], wanted: impl Fn(&Vec<usize>) -> bool) -> Option<(String, Vec<usize>)> {
    let ids: HashSet<&str> = prompts.iter().map(|prompt| prompt.id.as_str()).collect();
    if ids.is_empty() {
        return None;
    }
    let runs = (0..names.len()).flat_map(|start| (start..names.len()).map(move |end| start..=end));
    runs.take(TRIES).find_map(|run| {
        let id = run_id(&names[run.clone()]);
        let run: Vec<usize> = run.collect();
        (ids.contains(id.as_str()) && wanted(&run)).then_some((id, run))
    })
}

/// Which of `due` the turn `prompt` carried: the text says which it may be, equal messages among
/// them, and the id which it is.
fn carried(prompt: &Prompt, due: &[(&str, String)]) -> Option<Vec<usize>> {
    let text = kept(&prompt.text);
    let mut open = vec![(0, Vec::new())];
    for _ in 0..TRIES {
        let (at, members): (usize, Vec<usize>) = open.pop()?;
        if at == text.len() {
            let names: Vec<String> = members.iter().map(|index| due[*index].0.to_owned()).collect();
            if !names.is_empty() && run_id(&names) == prompt.id {
                return Some(members);
            }
        }
        let next = members.last().map_or(0, |last| last + 1);
        for (index, (_, message)) in due.iter().enumerate().skip(next).rev() {
            if text[at..].starts_with(message.as_str()) {
                open.push((at + message.len(), members.iter().copied().chain([index]).collect()));
            }
        }
    }
    None
}

/// Reads a thread's pages newest first, each `page` before a sequence number, until `done` with one or
/// past event `from`: the sequence number after its newest event.
async fn back<F: Future<Output = Result<Page, String>>>(
    page: impl Fn(u64) -> F,
    from: u64,
    mut done: impl FnMut(Vec<Event>) -> bool,
) -> Result<u64, String> {
    let (mut before, mut next) = (u64::MAX, None);
    loop {
        let Page { events, oldest_seq, .. } = page(before).await?;
        let next = *next.get_or_insert(oldest_seq + events.len() as u64);
        let first = events.is_empty() || oldest_seq >= before || oldest_seq <= from;
        if done(events) || first {
            return Ok(next);
        }
        before = oldest_seq;
    }
}

/// The newest of the prompts `ids` that the thread shows since event `from`, and the event to look
/// from next.
pub(super) async fn newest<F: Future<Output = Result<Page, String>>>(
    page: impl Fn(u64) -> F,
    ids: &[String],
    from: u64,
) -> Result<(Option<String>, u64), String> {
    let mut found = None;
    let next = back(page, from, |events| {
        found = events.into_iter().rev().find_map(|event| match event {
            Event::TextMessageStart(start) if start.role == Role::User && ids.contains(&start.message_id) => Some(start.message_id),
            _ => None,
        });
        found.is_some()
    });
    let next = next.await?;
    Ok((found, next))
}

/// Whether the thread's agent is idle, as its newest status says.
pub(super) async fn idle<F: Future<Output = Result<Page, String>>>(page: impl Fn(u64) -> F) -> Result<bool, String> {
    let mut status = None;
    back(page, 0, |events| {
        status = events.into_iter().rev().find_map(|event| match event {
            Event::StateSnapshot(StateSnapshot { key: Some(key), snapshot, .. }) if key == STATUS => Some(snapshot),
            _ => None,
        });
        status.is_some()
    })
    .await?;
    Ok(status.is_some_and(|status| status.as_str() == Some(STATUS_IDLE)))
}

/// Every prompt the thread shows, oldest first.
pub(super) async fn shown<F: Future<Output = Result<Page, String>>>(page: impl Fn(u64) -> F) -> Result<Vec<Prompt>, String> {
    let mut newer = Vec::new();
    back(page, 0, |events| {
        let mut prompts: Vec<Prompt> = Vec::new();
        let mut open = BTreeMap::new();
        for event in events {
            match event {
                Event::TextMessageStart(start) if start.role == Role::User => {
                    open.insert(start.message_id.clone(), prompts.len());
                    prompts.push(Prompt { id: start.message_id, text: String::new() });
                }
                Event::TextMessageContent(content) => {
                    if let Some(index) = open.get(&content.message_id) {
                        prompts[*index].text.push_str(&content.delta);
                    }
                }
                _ => {}
            }
        }
        prompts.append(&mut newer);
        newer = prompts;
        false
    })
    .await?;
    Ok(newer)
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, future::ready};

    use hegel::generators;
    use serde_json::json;

    use super::*;

    // Behaviour (#5561): the messages a turn carried are found by its id among those due, whichever
    // came due since, whatever texts they share, however its harness kept its whitespace, and though an
    // earlier daemon framed them; a turn
    // of other messages is none of them, equal texts or not.
    // Covers turns of one to four of up to eight messages, whose texts are equal, begin one another
    // or differ, and a turn none of whose messages is due.
    #[hegel::test(test_cases = 1000)]
    fn a_turns_messages_are_found_among_those_due(tc: hegel::TestCase) {
        let texts = ["wake", "wake", "wake up", "done"];
        let framed = tc.draw(generators::booleans());
        let spelled = |text: &str| match framed {
            true => format!("[from the operator (supervisor) · until end]\n\n{text}\n\n[end]"),
            false => text.to_owned(),
        };
        let count = tc.draw(generators::integers::<usize>().min_value(1).max_value(8));
        let due: Vec<(String, String)> = (0..count)
            .map(|index| (format!("m{index}"), spelled(texts[tc.draw(generators::integers::<usize>().max_value(texts.len() - 1))])))
            .collect();
        let mut members: Vec<usize> =
            tc.draw(generators::vecs(generators::integers::<usize>().max_value(count - 1)).min_size(1).max_size(4));
        members.sort_unstable();
        members.dedup();
        let ours = tc.draw(generators::booleans());
        let names: Vec<String> = members.iter().map(|index| format!("{}{}", due[*index].0, if ours { "" } else { "-other" })).collect();
        let joint = if tc.draw(generators::booleans()) { "\n\n" } else { "\n" };
        let text = members.iter().map(|index| due[*index].1.as_str()).collect::<Vec<_>>().join(joint);
        let text = if tc.draw(generators::booleans()) { without_endings(&text) } else { text };
        let prompt = Prompt { id: run_id(&names), text };
        assert_eq!(turn(&[prompt], &due, |_| true), ours.then_some((run_id(&names), members)));
    }

    // Behaviour (#5561): a turn is known by its id though its messages' headers are spelled anew since,
    // among messages that came due before and after it.
    #[test]
    fn a_turn_is_found_though_its_messages_are_spelled_anew() {
        let names: Vec<String> = (0..4).map(|index| format!("m{index}")).collect();
        let due: Vec<_> = names.iter().map(|name| (name.clone(), "as spelled now".to_owned())).collect();
        let id = run_id(&names[1..3]);
        let shown = [Prompt { id: id.clone(), text: "as spelled then".into() }];
        assert_eq!(turn(&shown, &due, |index| index == 2), Some((id, vec![1, 2])));
        assert_eq!(turn(&shown, &due, |index| index == 0), None, "it holds none that waits");
    }

    // Behaviour (#5561): a retry reads a thread's newest pages, back to the turn it looks for or to
    // where the last retry left off; an agent's status is read no further back than it was last told.
    #[tokio::test]
    async fn a_retry_reads_no_more_of_a_thread_than_it_must() {
        // Ten pages of ten events, the first of each a prompt, and a status told in the ninth.
        let event = |seq: u64| match (seq % 10, seq / 10) {
            (0, page) => json!({ "type": "TextMessageStart", "messageId": format!("p{page}"), "role": "user" }),
            (5, 8) => json!({ "type": "StateSnapshot", "key": STATUS, "snapshot": "running" }),
            _ => json!({ "type": "RunStarted", "runId": "r" }),
        };
        let read = Cell::new(0);
        let page = |before: u64| {
            read.set(read.get() + 1);
            let end = before.min(100);
            let oldest_seq = end.saturating_sub(10);
            let events = (oldest_seq..end).map(|seq| serde_json::from_value(event(seq)).expect("an event")).collect();
            ready(Ok(Page { events, earlier_items: 0, oldest_seq }))
        };
        let reads = || read.replace(0);
        let look = async |id: &str, from| newest(page, &[id.to_owned()], from).await;

        assert_eq!((look("p7", 0).await, reads()), (Ok((Some("p7".into()), 100)), 3), "it stops at the turn");
        assert_eq!((look("absent", 0).await, reads()), (Ok((None, 100)), 10));
        assert_eq!((look("absent", 100).await, reads()), (Ok((None, 100)), 1), "nothing is new");
        assert_eq!((look("absent", 85).await, reads()), (Ok((None, 100)), 2), "what is new since is read");
        assert_eq!((idle(page).await, reads()), (Ok(false), 2));
        assert_eq!((shown(page).await.expect("prompts").len(), reads()), (10, 10));
    }
}
