//! A Fearnought crew's own conversation, passed on as its vessel's server tells it, but for the
//! Messages flotilla delivered: each is its sender's, as in a [transcript](super::delivered).
//!
//! The server numbers a thread's events one after another, which leaves no number for a second
//! Message in one prompt. So the numbers are spread out here, and a prompt's Messages take the places
//! after its start. Nothing is kept for that: a place says which event it was made from.

use std::path::Path;

use conversation_events::{Event, Hello, Page, Snapshot, TextMessageContent, TextMessageEnd, TextMessageStart};
use futures::{stream, Stream, StreamExt};
use rigging_http_wire::Items;
use serde_json::Value;
use tracing::info;

use flotilla_resources::TerminalBrief;

use super::{delivered::messages, fearnought};

/// The places each event has. JSON keeps whole numbers to 2^53, which places reach in 2033.
const PLACES: u64 = 32;
/// Events are spread out from here: 2026-12-01, as a server starting then would number its first.
const SPREAD_FROM: u64 = 1_796_083_200_000 * 1024;
/// The Messages that have places in one prompt: three events for each, among those of its start and
/// its text. One that holds more is told whole, as flotilla's.
const MOST: usize = 20;

fn place(seq: u64) -> u64 {
    seq.checked_sub(SPREAD_FROM).map_or(seq, |past| SPREAD_FROM + past * PLACES)
}

/// The event `place` was made from, and how many places after its own.
fn event_at(place: u64) -> (u64, u64) {
    place.checked_sub(SPREAD_FROM).map_or((place, 0), |past| (SPREAD_FROM + past / PLACES, past % PLACES))
}

/// Whether `seq` is one of a running crew's, rather than of a transcript.
pub(super) fn is_place(seq: u64) -> bool {
    seq >= SPREAD_FROM
}

/// The conversation as it is passed on, the prompt being read held until it is whole.
struct Passing {
    /// The crew's brief, as its launch holds it.
    brief: TerminalBrief,
    prompt: Option<(TextMessageStart, TextMessageContent)>,
}

impl Passing {
    fn new(brief: &TerminalBrief) -> Passing {
        Passing { brief: brief.clone(), prompt: None }
    }

    fn take(&mut self, mut event: Event) -> Vec<Event> {
        match (&mut self.prompt, &event) {
            (Some((start, text)), Event::TextMessageContent(content)) if content.message_id == start.message_id => {
                text.delta.push_str(&content.delta);
                return Vec::new();
            }
            (Some((start, _)), Event::TextMessageEnd(end)) if end.message_id == start.message_id => return self.release(Some(end)),
            _ => {}
        }
        let mut told = self.release(None);
        match event {
            Event::TextMessageStart(start) if start.role == conversation_events::Role::User && start.origin.is_none() => {
                let (thread_id, message_id) = (start.thread_id.clone(), start.message_id.clone());
                let text = TextMessageContent { thread_id, message_id, seq: start.seq + 1, ..Default::default() };
                self.prompt = Some((start, text));
            }
            Event::Unknown => {}
            _ => {
                if let Some(seq) = event.seq_mut() {
                    *seq = place(*seq);
                }
                told.push(event);
            }
        }
        told
    }

    /// The prompt held, as its Messages; one that has not ended is told as one.
    fn release(&mut self, end: Option<&TextMessageEnd>) -> Vec<Event> {
        let Some((start, text)) = self.prompt.take() else { return Vec::new() };
        let spread = is_place(start.seq);
        let most = if spread && end.is_some() { MOST } else { 1 };
        let mut events = Vec::new();
        for (start, content) in messages(&start, &text, Some(&self.brief), most) {
            let ends = end.map(|end| TextMessageEnd { message_id: start.message_id.clone(), ..end.clone() });
            events.extend([Event::TextMessageStart(start), Event::TextMessageContent(content)]);
            events.extend(ends.map(Event::TextMessageEnd));
        }
        // Never an event's own place, so a reader that has one of these is known to be within a prompt.
        let places = (0..).filter(|nth| nth % PLACES != 0).map(|nth| place(start.seq) + nth);
        if spread {
            for (event, place) in events.iter_mut().zip(places) {
                if let Some(seq) = event.seq_mut() {
                    *seq = place;
                }
            }
        }
        events
    }
}

/// Thread `thread` followed: after the event at place `after` where its server can go on from it, else
/// from a snapshot. Its crew's brief is `brief`. With the number the server's events go on from, and each event's own.
pub(super) async fn watch(
    socket: &Path,
    thread: &str,
    brief: &TerminalBrief,
    after: Option<u64>,
) -> Result<(Hello, u64, impl Stream<Item = Result<(u64, Vec<Event>), String>> + Send + use<>), String> {
    // A reader partway through a prompt is given it from its start, less what it has.
    let asked = after.map(event_at).map(|(event, within)| if within == 0 { event } else { event.saturating_sub(2) });
    let (body, encoding) = fearnought::watch(socket, thread, asked).await?;
    let mut events = Box::pin(stream::unfold((body, Items::new(encoding)), |(mut body, mut items)| async move {
        loop {
            match items.take::<Value>() {
                Ok(Some(value)) => return Some((Ok(value), (body, items))),
                Ok(None) => {}
                Err(error) => return Some((Err(error), (body, items))),
            }
            match body.chunk().await {
                Ok(Some(bytes)) => items.push(&bytes),
                Ok(None) if items.is_empty() => return None,
                Ok(None) => return Some((Err("the stream ended within an event".to_owned()), (body, items))),
                Err(error) => return Some((Err(error), (body, items))),
            }
        }
    }));
    let first = events.next().await.ok_or("the stream ended before its Hello")??;
    let mut hello = match serde_json::from_value(first) {
        Ok(Event::Hello(hello)) => hello,
        first => return Err(format!("no Hello this build reads: {first:?}")),
    };
    // Only what works through here.
    hello.capabilities = Some(Default::default());
    hello.snapshot = hello.snapshot.map(|snapshot| Snapshot { oldest_seq: place(snapshot.oldest_seq), ..snapshot });
    let had = after.filter(|_| hello.snapshot.is_none()).unwrap_or(0);
    let mut passing = Passing::new(brief);
    let events = events.map(move |event| {
        let event = event?;
        let seq = number(&event);
        let event = match serde_json::from_value::<Event>(event) {
            Ok(event) => event,
            // As Fearnought's own readers pass over one they cannot read.
            Err(error) => {
                info!(%error, "an event of a Fearnought conversation could not be read");
                return Ok((seq, Vec::new()));
            }
        };
        let mut told = passing.take(event);
        told.retain(|event| event.seq() == 0 || event.seq() > had);
        Ok((seq, told))
    });
    let from = asked.filter(|_| hello.snapshot.is_none()).unwrap_or(0);
    Ok((hello, from, events))
}

/// Up to `limit` items before the event at place `before`.
pub(super) async fn page(socket: &Path, thread: &str, brief: &TerminalBrief, before: u64, limit: u32) -> Result<Page, String> {
    let (event, within) = event_at(before);
    // One within a prompt is given what of the prompt comes before it.
    let asked = if within == 0 { event } else { event.saturating_add(3) };
    let page: Page = fearnought::page_of(socket, thread, asked, limit).await?;
    let mut passing = Passing::new(brief);
    let mut events: Vec<Event> = page.events.into_iter().flat_map(|event| passing.take(event)).collect();
    events.extend(passing.release(None));
    events.retain(|event| event.seq() < before);
    Ok(Page { events, oldest_seq: place(page.oldest_seq).min(before), ..page })
}

/// The number the server gave `event`, whether or not this build reads the rest of it.
fn number(event: &Value) -> u64 {
    event["seq"].as_u64().unwrap_or(0)
}

/// The server's number of the thread's newest event.
pub(super) async fn newest(socket: &Path, thread: &str) -> Result<u64, String> {
    let page: Value = fearnought::page_of(socket, thread, u64::MAX, 1).await?;
    Ok(page["events"].as_array().and_then(|events| events.last()).map_or(0, number))
}

#[cfg(test)]
mod tests {
    use hegel::generators as gs;
    use serde_json::json;

    use super::*;

    fn event(seq: u64, fields: Value) -> Event {
        let mut event = fields;
        event["seq"] = seq.into();
        serde_json::from_value(event).expect("an event")
    }

    // Whatever prompts a thread holds, its places grow, say which event each was made from, and a
    // reader that comes back after any of them is told the rest, each once.
    #[hegel::test]
    fn a_conversation_goes_on_from_any_event(tc: hegel::TestCase) {
        let sent = "[from a/b (peer) · until end]\n\nHi.\n\n[end]";
        let prompts: Vec<usize> = tc.draw(gs::vecs(gs::integers::<usize>().max_value(MOST + 1)).min_size(1).max_size(5));
        let first = SPREAD_FROM + tc.draw(gs::integers::<u64>().max_value(1 << 40));
        let mut thread = vec![
            event(first, json!({"type": "RunStarted", "runId": "r"})),
            event(first + 1, json!({"type": "StateSnapshot", "key": "status", "snapshot": "running"})),
        ];
        let mut messages = 0;
        for (nth, count) in prompts.iter().enumerate() {
            let text = if *count == 0 { "Mine.".to_owned() } else { vec![sent; *count].join("\n\n") };
            messages += if *count > MOST { 1 } else { (*count).max(1) };
            for (role, text) in [("user", text), ("assistant", "Done.".to_owned())] {
                let id = format!("{role}-{nth}");
                for fields in [
                    json!({"type": "TextMessageStart", "messageId": id, "role": role}),
                    json!({"type": "TextMessageContent", "messageId": id, "delta": text}),
                    json!({"type": "TextMessageEnd", "messageId": id}),
                ] {
                    thread.push(event(first + thread.len() as u64, fields));
                }
            }
        }
        let brief = TerminalBrief { path: "brief.md".into(), content: String::new(), artifact_digest: None, copies: Vec::new() };
        let read = |from: usize| {
            let mut passing = Passing::new(&brief);
            thread[from..].iter().cloned().flat_map(|event| passing.take(event)).collect::<Vec<_>>()
        };
        let whole = read(0);
        assert!(whole.is_sorted_by(|a, b| a.seq() < b.seq()), "{whole:?}");
        assert_eq!(whole.iter().filter(|event| matches!(event, Event::TextMessageStart(_))).count(), messages + prompts.len());
        for (at, had) in whole.iter().enumerate() {
            let (number, within) = event_at(had.seq());
            let asked = if within == 0 { number } else { number - 2 };
            let mut rest = read((asked + 1 - first) as usize);
            rest.retain(|event| event.seq() > had.seq());
            assert_eq!(rest, whole[at + 1..], "after {had:?}");
        }
    }
}
