use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use conversation_events::Snapshot;
use conversation_events::ITEM_STARTS;
use serde::Serialize;
use serde_json::{to_string, Map, Value};

#[derive(Debug, Clone)]
struct Record {
    event: Arc<Value>,
    bytes: usize,
    item: bool,
    /// Items before this record in the thread, evicted ones included.
    items_before: u64,
    /// Snapshots and pages start only here, so an open turn and its open
    /// items always come whole.
    turn: bool,
}

/// One thread's events, numbered by their place in its stream, the newest
/// `limit` of them kept. Numbers start at `base`, past any an earlier server
/// gave out, so a watcher resuming from one of those is sent a snapshot.
#[derive(Debug)]
pub struct History {
    base: u64,
    limit: usize,
    records: VecDeque<Record>,
    /// How many events were evicted from the front.
    offset: u64,
    items: u64,
    /// The newest of each state document, by key, as (index, event): a
    /// snapshot restates every one, however old.
    documents: BTreeMap<String, (u64, Arc<Value>)>,
}

/// What a watch starts with: whether it resumed, and the events to send
/// before the live ones.
pub struct Start {
    pub snapshot: Option<Snapshot>,
    pub events: Vec<Arc<Value>>,
}

/// `conversation_events::Page`, its events kept as the feeder wrote them.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub events: Vec<Arc<Value>>,
    pub earlier_items: u64,
    pub oldest_seq: u64,
}

/// The id of the prompt `event` shows, if it is a user message's start.
pub fn prompt_id(event: &Map<String, Value>) -> Option<&str> {
    let text = |key: &str| event.get(key).and_then(Value::as_str);
    (text("type")? == "TextMessageStart" && text("role")? == "user").then(|| text("messageId"))?
}

impl History {
    pub fn new(base: u64, limit: usize) -> History {
        History { base, limit: limit.max(1), records: VecDeque::new(), offset: 0, items: 0, documents: BTreeMap::new() }
    }

    /// Numbers `event` (a JSON object) and keeps it.
    pub fn push(&mut self, mut event: Value, turn: bool) -> Arc<Value> {
        let index = self.offset + self.records.len() as u64;
        event["seq"] = Value::from(self.base + index + 1);
        let kind = event["type"].as_str().unwrap_or_default();
        let item = ITEM_STARTS.contains(&kind);
        let document = (kind == "StateSnapshot").then(|| event["key"].as_str().map(str::to_owned)).flatten();
        let bytes = to_string(&event).map_or(0, |line| line.len() + 1);
        let event = Arc::new(event);
        if let Some(key) = document {
            self.documents.insert(key, (index, event.clone()));
        }
        self.records.push_back(Record { event: event.clone(), bytes, item, items_before: self.items, turn });
        self.items += u64::from(item);
        while self.records.len() > self.limit {
            // Where history redirects to stored logs: evicted events go
            // there, and pages before `offset` come back from it.
            self.records.pop_front();
            self.offset += 1;
        }
        event
    }

    /// Whether an event it keeps shows the prompt given as `id`.
    pub fn shows_prompt(&self, id: &str) -> bool {
        self.records.iter().rev().any(|record| record.event.as_object().and_then(prompt_id) == Some(id))
    }

    fn seq(&self, at: usize) -> u64 {
        self.base + self.offset + at as u64 + 1
    }

    fn items_before(&self, at: usize) -> u64 {
        self.records.get(at).map_or(self.items, |record| record.items_before)
    }

    fn turn_start(&self, mut at: usize) -> usize {
        while at > 0 && !self.records.get(at).is_some_and(|record| record.turn) {
            at -= 1;
        }
        at
    }

    /// Resumes after `after` if it is still kept, or else starts from a
    /// snapshot of at least `page_bytes` of whole turns, restating the
    /// documents published before it.
    pub fn start(&self, after: Option<u64>, page_bytes: usize) -> Start {
        let resumed = after.and_then(|seq| seq.checked_sub(self.base)).and_then(|index| index.checked_sub(self.offset));
        if let Some(at) = resumed.filter(|&at| at <= self.records.len() as u64) {
            return Start { snapshot: None, events: self.records.iter().skip(at as usize).map(|r| r.event.clone()).collect() };
        }
        let (mut start, mut bytes) = (self.records.len(), 0);
        while start > 0 && bytes < page_bytes {
            start -= 1;
            bytes += self.records[start].bytes;
        }
        let start = self.turn_start(start);
        let first = self.offset + start as u64;
        let mut documents: Vec<&(u64, Arc<Value>)> = self.documents.values().filter(|(index, _)| *index < first).collect();
        documents.sort_by_key(|(index, _)| *index);
        let events = documents.into_iter().map(|(_, event)| event.clone()).chain(self.records.iter().skip(start).map(|r| r.event.clone()));
        Start {
            snapshot: Some(Snapshot { earlier_items: self.items_before(start), oldest_seq: self.seq(start) }),
            events: events.collect(),
        }
    }

    /// Up to `limit` items before `before`, from the start of their turn.
    pub fn page(&self, before: Option<u64>, limit: u32) -> Page {
        let end = match before {
            Some(seq) => seq.saturating_sub(self.base + 1).saturating_sub(self.offset).min(self.records.len() as u64) as usize,
            None => self.records.len(),
        };
        let (mut start, mut items) = (end, 0);
        while start > 0 && items < limit {
            start -= 1;
            items += u32::from(self.records[start].item);
        }
        let start = self.turn_start(start);
        let events = self.records.range(start..end).map(|r| r.event.clone()).collect();
        Page { events, earlier_items: self.items_before(start), oldest_seq: self.seq(start) }
    }
}

#[cfg(test)]
mod tests;
