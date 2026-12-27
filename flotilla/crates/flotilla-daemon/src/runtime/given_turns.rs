//! Which turns a feeder's thread was given already (#5561).
//!
//! A feeder's crew must be given each message once, though the answer to a turn may be lost or late,
//! and though the daemon that gave it may have ended. What a thread was given is its server's to say:
//! the thread shows every prompt its agent took up, and the server lists those it gave that the thread
//! has yet to show. A turn's id is made of its messages, so either names the messages it carried.
//!
//! An older server lists nothing, and gives an id offered again to the agent again.

use std::{
    collections::{BTreeMap, HashSet},
    future::Future,
    path::Path,
};

use conversation_events::{Event, Page, Role, StateSnapshot, STATUS, STATUS_IDLE};
use serde::Deserialize;

use super::{fearnought, primitives::run_id};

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
    #[serde(default)]
    repeats: bool,
    #[serde(default)]
    messages: Vec<Prompt>,
}

pub(super) struct Given {
    shown: Vec<Prompt>,
    /// Those the thread has yet to show; none where its server does not say.
    unshown: Option<Vec<Prompt>>,
    /// Its agent has nothing under way or queued.
    pub(super) idle: bool,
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

impl Given {
    pub(super) async fn read(socket: &Path, thread: &str) -> Result<Self, String> {
        // First, so a prompt shown meanwhile is in one or both.
        let unshown = fearnought::unshown(socket, thread).await?.filter(|unshown| unshown.repeats).map(|unshown| unshown.messages);
        let (shown, idle) = shown(|before| fearnought::page(socket, thread, before)).await?;
        Ok(Self { shown, unshown, idle })
    }

    /// Whether the server gives a turn offered again once.
    pub(super) fn repeats(&self) -> bool {
        self.unshown.is_some()
    }

    pub(super) fn shows(&self, id: &str) -> bool {
        self.shown.iter().any(|prompt| prompt.id == id)
    }

    /// The turn given as `id`, if one was.
    pub(super) fn again(&self, id: &str) -> Option<Again> {
        let unshown = || self.unshown.iter().flatten().any(|prompt| prompt.id == id);
        let shown = self.shows(id);
        (shown || unshown()).then(|| Again { id: id.to_owned(), shown })
    }

    /// A turn given of the messages `due`, each a name and its text in the order they were admitted:
    /// which of them it carried.
    pub(super) fn turn(&self, due: &[(String, String)]) -> Option<(Again, Vec<usize>)> {
        let names: Vec<String> = due.iter().map(|(name, _)| name.clone()).collect();
        let due: Vec<_> = due.iter().map(|(name, text)| (name.as_str(), kept(text))).collect();
        [(true, self.shown.as_slice()), (false, self.unshown.as_deref().unwrap_or_default())].into_iter().find_map(|(shown, prompts)| {
            let (id, members) = neighbours(prompts, &names)
                .or_else(|| prompts.iter().find_map(|prompt| Some((prompt.id.clone(), carried(prompt, &due)?))))?;
            Some((Again { id, shown }, members))
        })
    }
}

/// The turn among `prompts` that carried neighbours of the messages `names`, as most do: a turn takes
/// all that is due. Found by id alone, since a message's header may be spelled anew since.
fn neighbours(prompts: &[Prompt], names: &[String]) -> Option<(String, Vec<usize>)> {
    let ids: HashSet<&str> = prompts.iter().map(|prompt| prompt.id.as_str()).collect();
    if ids.is_empty() {
        return None;
    }
    let runs = (0..names.len()).flat_map(|start| (start..names.len()).map(move |end| start..=end));
    runs.take(TRIES).find_map(|run| {
        let id = run_id(&names[run.clone()]);
        ids.contains(id.as_str()).then(|| (id, run.collect()))
    })
}

fn kept(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace() && !c.is_control()).collect()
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

/// The prompts a thread shows, oldest first, and whether its agent is idle; `page` reads the page of
/// its events before a sequence number.
async fn shown<F: Future<Output = Result<Page, String>>>(page: impl Fn(u64) -> F) -> Result<(Vec<Prompt>, bool), String> {
    let (mut newer, mut before, mut status) = (Vec::new(), u64::MAX, None);
    loop {
        let page = page(before).await?;
        let end = page.events.is_empty() || page.oldest_seq >= before;
        before = page.oldest_seq;
        let mut prompts: Vec<Prompt> = Vec::new();
        let mut open = BTreeMap::new();
        let mut last = None;
        for event in page.events {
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
                Event::StateSnapshot(StateSnapshot { key: Some(key), snapshot, .. }) if key == STATUS => last = Some(snapshot),
                _ => {}
            }
        }
        status = status.or(last);
        prompts.append(&mut newer);
        newer = prompts;
        if end {
            return Ok((newer, status.is_some_and(|status| status.as_str() == Some(STATUS_IDLE))));
        }
    }
}

#[cfg(test)]
mod tests {
    use hegel::generators;

    use super::*;

    // Behaviour (#5561): the messages a turn carried are found by its id among those due, whichever
    // came due since, whatever texts they share, and however its harness kept its whitespace; a turn
    // of other messages is none of them, equal texts or not.
    // Covers turns of one to four of up to eight messages, whose texts are equal, begin one another
    // or differ, and a turn none of whose messages is due.
    #[hegel::test(test_cases = 1000)]
    fn a_turns_messages_are_found_among_those_due(tc: hegel::TestCase) {
        let texts = ["wake", "wake", "wake up", "done"];
        let count = tc.draw(generators::integers::<usize>().min_value(1).max_value(8));
        let due: Vec<(String, String)> = (0..count)
            .map(|index| (format!("m{index}"), texts[tc.draw(generators::integers::<usize>().max_value(texts.len() - 1))].to_owned()))
            .collect();
        let mut members: Vec<usize> =
            tc.draw(generators::vecs(generators::integers::<usize>().max_value(count - 1)).min_size(1).max_size(4));
        members.sort_unstable();
        members.dedup();
        let ours = tc.draw(generators::booleans());
        let names: Vec<String> = members.iter().map(|index| format!("{}{}", due[*index].0, if ours { "" } else { "-other" })).collect();
        let joint = if tc.draw(generators::booleans()) { "\n\n" } else { "\n" };
        let text = members.iter().map(|index| due[*index].1.as_str()).collect::<Vec<_>>().join(joint);
        let prompt = Prompt { id: run_id(&names), text };
        let given = Given { shown: Vec::new(), unshown: Some(vec![prompt]), idle: true };
        let again = Again { id: run_id(&names), shown: false };
        assert_eq!(given.turn(&due), ours.then_some((again, members)));
    }

    // Behaviour (#5561): a turn is known by its id though its messages' headers are spelled anew since,
    // among messages that came due before and after it.
    #[test]
    fn a_turn_is_found_though_its_messages_are_spelled_anew() {
        let names: Vec<String> = (0..4).map(|index| format!("m{index}")).collect();
        let due: Vec<_> = names.iter().map(|name| (name.clone(), "as spelled now".to_owned())).collect();
        let id = run_id(&names[1..3]);
        let given = Given { shown: vec![Prompt { id: id.clone(), text: "as spelled then".into() }], unshown: None, idle: true };
        assert_eq!(given.turn(&due), Some((Again { id, shown: true }, vec![1, 2])));
    }
}
