use hegel::generators as gs;
use hegel::TestCase;
use serde_json::{json, Value};

use super::*;

const BASE: u64 = 1_000_000;

/// An event the history is fed, as (event, starts a turn, is an item).
fn event(tc: &TestCase) -> (Value, bool, bool) {
    match tc.draw(gs::integers::<u8>().max_value(5)) {
        0 => (json!({"type": "RunStarted", "runId": "r"}), true, false),
        1 => (json!({"type": "TextMessageStart", "messageId": "m"}), false, true),
        2 => (
            json!({"type": "TextMessageContent", "messageId": "m", "delta": "x".repeat(tc.draw(gs::integers::<usize>().max_value(40)))}),
            false,
            false,
        ),
        3 => (json!({"type": "Custom", "name": "compaction"}), false, true),
        4 => {
            let key = ["status", "tasks"][tc.draw(gs::integers::<usize>().max_value(1))];
            (json!({"type": "StateSnapshot", "key": key, "snapshot": tc.draw(gs::integers::<u32>())}), false, false)
        }
        _ => (json!({"type": "RunFinished", "runId": "r"}), false, false),
    }
}

struct Fed {
    history: History,
    /// Every event fed, numbered, whether kept or not.
    all: Vec<Value>,
    turns: Vec<bool>,
    items: Vec<bool>,
}

fn feed(tc: &TestCase) -> Fed {
    let limit = tc.draw(gs::integers::<usize>().min_value(1).max_value(30));
    let mut fed = Fed { history: History::new(BASE, limit), all: vec![], turns: vec![], items: vec![] };
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(60)) {
        let (event, turn, item) = event(tc);
        fed.all.push(fed.history.push(event, turn).as_ref().clone());
        fed.turns.push(turn);
        fed.items.push(item);
    }
    fed
}

impl Fed {
    fn kept_from(&self) -> usize {
        self.all.len() - self.history.records.len()
    }

    fn items_before(&self, at: usize) -> u64 {
        self.items[..at].iter().filter(|&&item| item).count() as u64
    }

    /// Where a cut at `at` moves back to: a turn's start, or the oldest kept.
    fn cut(&self, mut at: usize) -> usize {
        while at > self.kept_from() && !self.turns.get(at).copied().unwrap_or(false) {
            at -= 1;
        }
        at
    }
}

fn seq(event: &Value) -> u64 {
    event["seq"].as_u64().unwrap()
}

// Events are numbered from BASE + 1 in the order fed. A watcher resuming
// after any kept seq, or the newest, gets exactly the events after it;
// one resuming from any other gets a snapshot that starts at a cut, after
// the newest of each document, if that came before it.
#[hegel::test(test_cases = 400)]
fn a_watch_resumes_while_it_can_and_otherwise_starts_from_a_snapshot(tc: TestCase) {
    let fed = feed(&tc);
    let numbered: Vec<u64> = fed.all.iter().map(seq).collect();
    assert_eq!(numbered, (BASE + 1..=BASE + fed.all.len() as u64).collect::<Vec<_>>());
    let after = tc.draw(gs::integers::<u64>().max_value(BASE + fed.all.len() as u64 + 3));
    let page_bytes = tc.draw(gs::integers::<usize>().max_value(2000));
    let start = fed.history.start(Some(after), page_bytes);
    let resumable = after >= BASE + fed.kept_from() as u64 && after <= BASE + fed.all.len() as u64;
    let events: Vec<Value> = start.events.iter().map(|e| e.as_ref().clone()).collect();
    if resumable {
        assert!(start.snapshot.is_none());
        assert_eq!(events, fed.all[(after - BASE) as usize..]);
        return;
    }
    let snapshot = start.snapshot.expect("a snapshot when the cursor isn't kept");
    let first = (snapshot.oldest_seq - BASE - 1) as usize;
    assert!(first >= fed.kept_from() && first <= fed.all.len());
    assert_eq!(fed.cut(first), first, "a snapshot starts at a cut");
    assert_eq!(snapshot.earlier_items, fed.items_before(first));
    let restated = events.len() - (fed.all.len() - first);
    assert_eq!(events[restated..], fed.all[first..]);
    let mut latest: Vec<&Value> = vec![];
    for event in &fed.all {
        if event["type"] == "StateSnapshot" {
            latest.retain(|kept| kept["key"] != event["key"]);
            latest.push(event);
        }
    }
    latest.retain(|event| ((seq(event) - BASE - 1) as usize) < first);
    assert_eq!(events[..restated].iter().collect::<Vec<_>>(), latest);
    let bytes: usize = fed.all[first..].iter().map(|e| serde_json::to_string(e).unwrap().len() + 1).sum();
    assert!(bytes >= page_bytes || first == fed.kept_from(), "at least a page of bytes, unless all that is kept");
}

// A page is the kept events just before `before`, from a cut, holding at
// least `limit` items unless it reaches the oldest kept event, and no more
// than one turn's worth past them.
#[hegel::test(test_cases = 400)]
fn a_page_is_whole_turns_of_at_least_its_limit_of_items(tc: TestCase) {
    let fed = feed(&tc);
    let before = tc.draw(gs::integers::<u64>().max_value(BASE + fed.all.len() as u64 + 3));
    let limit = tc.draw(gs::integers::<u32>().min_value(1).max_value(20));
    let page = fed.history.page(Some(before), limit);
    let end = (before.saturating_sub(BASE + 1) as usize).clamp(fed.kept_from(), fed.all.len());
    let first = (page.oldest_seq - BASE - 1) as usize;
    let events: Vec<Value> = page.events.iter().map(|e| e.as_ref().clone()).collect();
    assert_eq!(events, fed.all[first..end]);
    assert_eq!(page.earlier_items, fed.items_before(first));
    assert_eq!(fed.cut(first), first, "a page starts at a cut");
    let items = fed.items[first..end].iter().filter(|&&item| item).count() as u32;
    assert!(items >= limit || first == fed.kept_from(), "{items} items for a limit of {limit}");
    let inner = fed.items[first..end].iter().enumerate().filter(|(_, &item)| item).map(|(at, _)| first + at).rev().nth(limit as usize - 1);
    if let Some(enough) = inner {
        assert_eq!(fed.cut(enough), first, "no further back than the cut before the limit's last item");
    }
}

#[test]
fn a_document_evicted_long_ago_is_still_restated() {
    let mut history = History::new(BASE, 3);
    history.push(json!({"type": "StateSnapshot", "key": "checklist", "snapshot": [1]}), false);
    for _ in 0..5 {
        history.push(json!({"type": "RunStarted"}), true);
    }
    let start = history.start(None, 0);
    assert_eq!(start.events[0]["key"], "checklist");
    assert_eq!(start.snapshot.map(|s| s.oldest_seq), Some(BASE + 6));
}
