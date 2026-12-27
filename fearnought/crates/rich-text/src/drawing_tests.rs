use std::collections::HashMap;
use std::time::Duration;

use conversation_events::parse_line;
use hegel::TestCase;

use super::present::target;
use super::property_tests::Draws;
use super::*;
use crate::testkit::{self as generate, Choose};

fn drawable(doc: &Tree, view: &View, id: NodeId) -> String {
    format!("{:?} {:?} {:?} {:?} {}", doc.kind(id), doc.detail(id), doc.text(id), doc.spans(id), view.is_collapsed(doc.key(id)))
}

// A frontend that redraws only what is fresh and drops what isn't placed
// shows the Window's rows, nested as the Tree nests them, and keeps the ends
// of the selection. Covers appends cut anywhere, folding, scrolling and
// selections that start or end off the screen.
#[hegel::test(test_cases = 200)]
fn redrawing_only_what_is_fresh_shows_the_window(tc: TestCase) {
    let mut c = Draws(&tc);
    let items = 2 + c.below(10);
    let bytes = generate::conversation::jsonl(&generate::conversation::events(&mut c, items));
    let mut at = c.below(bytes.len());
    let mut rich = RichText::open_conversation(&bytes[..at]);
    let id = rich.subscribe();
    if c.chance(2) {
        let (doc, view) = rich.view_mut(id).unwrap();
        view.fold_as_they_come(doc);
    }
    let (mut drawing, mut placed) = (Drawing::default(), vec![]);
    let mut page: HashMap<Key, String> = HashMap::new();
    for _ in 0..12 {
        if c.chance(2) {
            let to = at + c.below(bytes.len() - at + 1);
            rich.append(&bytes[at..to]);
            at = to;
        }
        let (doc, view) = rich.view_mut(id).unwrap();
        view.set_viewport([0.0, 40.0, 400.0][c.below(3)]);
        let blocks: Vec<Key> = doc.entries().iter().filter(|e| e.part == Part::Block).map(|e| doc.key(e.node)).collect();
        let folds: Vec<Key> = doc.entries().iter().filter(|e| e.part == Part::Header).map(|e| doc.key(e.node)).collect();
        match c.below(4) {
            0 => view.scroll_by(doc, c.below(4000) as f64 - 2000.0),
            1 if !folds.is_empty() => {
                let key = folds[c.below(folds.len())];
                let _ = view.set_collapsed(doc, key, !view.is_collapsed(key));
            }
            2 if !blocks.is_empty() => {
                let [anchor, focus] = [0; 2].map(|_| Point { key: blocks[c.below(blocks.len())], byte: 0 });
                view.select(doc, anchor, focus).unwrap();
            }
            _ => view.clear_selection(),
        }
        let window = view.window(doc);
        drawing.place(doc, view, &window, &mut placed);

        let shown: Vec<Key> = placed.iter().map(|p| p.key).collect();
        page.retain(|key, _| shown.contains(key));
        for (i, p) in placed.iter().enumerate() {
            if p.fresh {
                page.insert(p.key, drawable(doc, view, p.id));
            }
            assert_eq!(page.get(&p.key), Some(&drawable(doc, view, p.id)));
            let parent = placed[..i].iter().rev().find(|q| q.depth < p.depth).map(|q| q.id);
            let outer = doc.parent(p.id).filter(|&o| doc.kind(o) != Kind::Root);
            assert_eq!(parent, outer);
        }
        assert_eq!(page.len(), placed.len(), "each element is placed once");

        let mut rows = vec![];
        let mut open: Vec<&Placed> = vec![];
        for p in &placed {
            while let Some(o) = open.pop_if(|o| o.depth >= p.depth) {
                rows.extend(o.foot.then_some((o.key, Part::Footer)));
            }
            rows.extend(p.head.then_some((p.key, Part::Header)));
            let block = doc.entry_of(p.key, Part::Block).is_some();
            rows.extend((block && !p.held).then_some((p.key, Part::Block)));
            open.push(p);
        }
        rows.extend(open.iter().rev().filter(|o| o.foot).map(|o| (o.key, Part::Footer)));
        assert_eq!(rows, window.entries.iter().map(|e| (e.key, e.part)).collect::<Vec<_>>());

        for end in view.selection().into_iter().flat_map(|s| [s.anchor.key, s.focus.key]) {
            let hidden = doc.entry_of(end, Part::Block).is_none_or(|e| view.heights().get(e).hidden());
            assert_eq!(shown.contains(&end), !hidden);
        }
    }
}

// Runs cover a Block's text once, in order, and each says exactly the marks
// of the spans over it.
#[hegel::test(test_cases = 200)]
fn runs_cover_the_text_with_the_marks_over_it(tc: TestCase) {
    let mut c = Draws(&tc);
    let count = 1 + c.below(8);
    let markdown = generate::render(&generate::document(&mut c, count));
    let rich = RichText::open(&markdown);
    let doc = rich.doc();
    for entry in doc.entries().iter().filter(|e| e.part == Part::Block) {
        let text = doc.text(entry.node);
        let runs = doc.runs(entry.node, 0, text.len());
        assert_eq!(runs.iter().map(|r| r.text).collect::<String>(), text);
        for run in runs {
            let over = |attr: fn(&Attr) -> bool| {
                doc.spans(entry.node).iter().any(|s| s.start as usize <= run.start && s.end() as usize > run.start && attr(&s.attr))
            };
            assert_eq!(run.marks.strong, over(|a| matches!(a, Attr::Strong)));
            assert_eq!(run.marks.emphasis, over(|a| matches!(a, Attr::Emphasis)));
            assert_eq!(run.marks.code, over(|a| matches!(a, Attr::Code)));
            assert_eq!(run.marks.strikethrough, over(|a| matches!(a, Attr::Strikethrough)));
        }
    }
}

// Only http, https and mailto are followed; a relative link or file URL is a
// file for the host; anything else, however it is disguised, leads nowhere.
#[test]
fn a_link_leads_only_where_it_is_safe_to_go() {
    for url in ["https://example.com/a", "HTTP://example.com", "mailto:a@example.com"] {
        assert_eq!(target(url), Some(Target::Url(url)));
    }
    for path in ["src/lib.rs", "/etc/hosts", "file:///tmp/a", "a/b:c"] {
        assert_eq!(target(path), Some(Target::Path(path)));
    }
    for url in ["javascript:alert(1)", " java\nscript:alert(1)", "\u{1}JavaScript:x", "data:text/html,x", "vbscript:x", "#there", "", " "] {
        assert_eq!(target(url), None, "{url:?}");
    }
}

const TOOL: &[u8] = br#"{"type":"Hello","contract":2}
{"type":"ToolCallStart","threadId":"t","seq":1,"toolCallId":"a","toolCallName":"Read","title":"a.rs","kind":"read"}
{"type":"ToolCallResult","threadId":"t","seq":2,"toolCallId":"a","messageId":"m","content":"one"}
{"type":"ToolCallStart","threadId":"t","seq":3,"toolCallId":"b","toolCallName":"Bash","title":"make","kind":"shell"}
"#;
const ASKS: &[u8] = br#"{"type":"RunFinished","threadId":"t","seq":4,"runId":"r","outcome":{"type":"interrupt","interrupts":[{"id":"i","reason":"approval","toolCallId":"b","responseSchema":{"type":"object","required":["d"],"properties":{"d":{"oneOf":[{"const":"y","title":"Yes"}]}}}}]}}
"#;

// Tool calls come folded; one that asks for an answer opens with the run it
// is in, and once the reader folds it again it stays folded.
#[test]
fn a_folded_call_opens_once_when_it_asks() {
    let mut rich = RichText::open_conversation(TOOL);
    let id = rich.subscribe();
    let (doc, view) = rich.view_mut(id).unwrap();
    view.set_viewport(1000.0);
    view.fold_as_they_come(doc);
    let sections = |rich: &RichText| {
        let shown = |e: &Entry| e.part == Part::Header && matches!(rich.doc().detail(e.node), Detail::ToolRun(_) | Detail::Section { .. });
        let keys = rich.doc().entries().iter().filter(|e| shown(e)).map(|e| rich.doc().key(e.node));
        keys.map(|k| rich.view(id).unwrap().is_collapsed(k)).collect::<Vec<_>>()
    };
    assert_eq!(sections(&rich), [true, true, true], "the run and both its calls");

    rich.append(ASKS);
    assert_eq!(sections(&rich), [false, true, false]);
    let shows_form = |rich: &RichText| {
        let window = rich.view(id).unwrap().window(rich.doc());
        window.entries.iter().any(|e| matches!(rich.doc().detail(rich.doc().get(e.key).unwrap()), Detail::Embed { surface: Some(_), .. }))
    };
    assert!(shows_form(&rich));
    let first = rich.conversation_tool_call("a").unwrap();
    let window = rich.view(id).unwrap().window(rich.doc());
    assert!(window.entries.iter().any(|e| e.key == first), "the run's other calls show again");

    let call = rich.conversation_tool_call("b").unwrap();
    let (doc, view) = rich.view_mut(id).unwrap();
    view.set_collapsed(doc, call, true).unwrap();
    rich.append(
        br#"{"type":"ToolCallStart","threadId":"t","seq":5,"toolCallId":"b","toolCallName":"Bash","title":"make all","kind":"shell"}
{"type":"ToolCallStart","threadId":"t","seq":6,"toolCallId":"c","toolCallName":"Read","title":"c.rs","kind":"read"}
"#,
    );
    assert_eq!(sections(&rich), [false, true, true, true]);
    assert!(!shows_form(&rich));
}

fn call(seq: u64, id: &str) -> Event {
    let line = format!(
        r#"{{"type":"ToolCallStart","threadId":"t","seq":{seq},"toolCallId":"{id}","toolCallName":"Bash","title":"{id}","kind":"shell"}}"#
    );
    serde_json::from_str(&line).unwrap()
}

/// A watched conversation with `calls` loaded, folded as they come.
fn watching(calls: Vec<Event>) -> (RichText, SubscriptionId) {
    let mut rich = RichText::watch_conversation(None);
    rich.receive(calls);
    let id = rich.subscribe();
    let (doc, view) = rich.view_mut(id).unwrap();
    view.set_viewport(1000.0);
    view.fold_as_they_come(doc);
    (rich, id)
}

fn earlier(rich: &mut RichText, call: Event) {
    let oldest_seq = call.seq();
    rich.receive_page(Page { events: vec![call], earlier_items: 0, oldest_seq });
}

fn run_collapsed(rich: &RichText, id: SubscriptionId) -> bool {
    let doc = rich.doc();
    let run = doc.entries().iter().find(|e| matches!(doc.detail(e.node), Detail::ToolRun(_))).expect("a run");
    rich.view(id).unwrap().is_collapsed(doc.key(run.node))
}

// An older page can start a run anew, with a call before its first: the
// reader finds the run as they left it, page after page.
#[test]
fn a_run_stays_as_the_reader_left_it_when_older_calls_join_it() {
    let (mut rich, id) = watching(vec![call(4, "d"), call(5, "e")]);
    earlier(&mut rich, call(3, "c"));
    assert!(run_collapsed(&rich, id));
    for (older, open) in [(call(2, "b"), true), (call(1, "a"), false)] {
        let doc = rich.doc();
        let run = doc.entries().iter().find(|e| matches!(doc.detail(e.node), Detail::ToolRun(_))).map(|e| doc.key(e.node)).unwrap();
        let (doc, view) = rich.view_mut(id).unwrap();
        view.set_collapsed(doc, run, !open).unwrap();
        earlier(&mut rich, older);
        assert_eq!(run_collapsed(&rich, id), !open);
    }
}

// A call that waits for an answer stays in view when an older call joins it,
// whether it was in a run before or alone.
#[test]
fn an_older_call_never_folds_a_question_away() {
    let asks = || parse_line(ASKS.trim_ascii_end()).unwrap().unwrap();
    for calls in [vec![call(3, "b")], vec![call(2, "x"), call(3, "b")]] {
        let (mut rich, id) = watching(calls);
        rich.receive(vec![asks()]);
        earlier(&mut rich, call(1, "a"));
        assert!(!run_collapsed(&rich, id));
        let (doc, view) = rich.view_mut(id).unwrap();
        let shown = view.window(doc).entries;
        assert!(shown.iter().any(|e| matches!(doc.detail(doc.get(e.key).unwrap()), Detail::Embed { surface: Some(_), .. })));
    }
}

// What a frontend can't draw can't be an end of its selection.
#[test]
fn select_all_starts_and_ends_with_what_is_shown() {
    let said = |id: &str, seq: u64| {
        let line =
            |kind: &str, seq, more: &str| format!(r#"{{"type":"TextMessage{kind}","threadId":"t","seq":{seq},"messageId":"{id}"{more}}}"#);
        [line("Start", seq, r#","role":"assistant""#), line("Content", seq + 1, &format!(r#","delta":"{id}""#))]
            .map(|line| serde_json::from_str::<Event>(&line).unwrap())
    };
    let folded = |id: &str, seq: u64| {
        let result = format!(
            r#"{{"type":"ToolCallResult","threadId":"t","seq":{},"toolCallId":"{id}","messageId":"r{id}","content":"out"}}"#,
            seq + 1
        );
        [call(seq, id), serde_json::from_str(&result).unwrap()]
    };
    let (mut rich, id) = watching([folded("a", 1), said("one", 3), said("two", 5), folded("b", 7)].concat());
    let (doc, view) = rich.view_mut(id).unwrap();
    view.select_all(doc);
    let Selection { anchor, focus } = view.selection().unwrap();
    let text = |key| doc.text(doc.get(key).unwrap());
    assert_eq!((text(anchor.key), anchor.byte, text(focus.key), focus.byte), ("one", 0, "two", 3));

    let (mut rich, id) = watching(folded("a", 1).to_vec());
    let (doc, view) = rich.view_mut(id).unwrap();
    view.select_all(doc);
    assert_eq!(view.selection(), None);
}

// A find run while a conversation streams in and backfills ends with what a
// find over the whole of it does, and stays on the match it was on for as
// long as that match is there. Covers edits before, in and after what is
// scanned, and scans cut anywhere.
#[hegel::test(test_cases = 300)]
fn a_find_keeps_up_with_a_conversation_and_stays_on_its_match(tc: TestCase) {
    let mut c = Draws(&tc);
    let items = 1 + c.below(10);
    let bytes = generate::conversation::jsonl(&generate::conversation::events(&mut c, items));
    let mut at = c.below(bytes.len());
    let tuning = conversation::Tuning { tail_items: c.below(4), tail_bytes: usize::MAX, step: Some(1 + c.below(2000)) };
    let mut rich = RichText::tuned_conversation(&bytes[..at], RING_CAPACITY, tuning);
    let id = rich.subscribe();
    rich.view_mut(id).unwrap().1.find("e", FindOptions::default()).unwrap();
    let mut left = usize::MAX;
    while at < bytes.len() || left > 0 {
        let (doc, view) = rich.view_mut(id).unwrap();
        let steps = c.below(4);
        for _ in 0..steps {
            view.find_step(doc, 1 + c.below(60));
        }
        if c.chance(3) {
            view.find_next(doc, c.chance(2));
        }
        let find = view.find_state().unwrap();
        let current = find.status().current.map(|i| find.matches()[i]);
        if at < bytes.len() && c.chance(2) {
            let to = at + 1 + c.below(bytes.len() - at);
            rich.append(&bytes[at..to]);
            at = to;
        }
        left = rich.backfill(Duration::ZERO, || Duration::ZERO);

        let Some(current) = current else { continue };
        let (doc, view) = rich.view_mut(id).unwrap();
        while !view.find_step(doc, 60).unwrap().done {}
        let find = view.find_state().unwrap();
        let there = find.matches().iter().position(|m| *m == current);
        assert_eq!(find.status().current, there);
    }
    let (doc, view) = rich.view_mut(id).unwrap();
    while !view.find_step(doc, 60).unwrap().done {}
    let found = view.find_state().unwrap().matches().to_vec();
    view.find("e", FindOptions::default()).unwrap();
    view.find_step(doc, usize::MAX);
    assert_eq!(found, view.find_state().unwrap().matches());
}

// Each match is found again under its own Block, counted from the start.
#[test]
fn a_blocks_matches_are_its_own() {
    let mut rich = RichText::open("no hit\n\nan ox, an ox\n\n- ox\n\nend");
    let id = rich.subscribe();
    let (doc, view) = rich.view_mut(id).unwrap();
    view.find("ox", FindOptions::default()).unwrap();
    while !view.find_step(doc, FIND_BUDGET).unwrap().done {}
    let find = view.find_state().unwrap();
    let blocks = doc.entries().iter().filter(|e| e.part == Part::Block);
    let found: Vec<(usize, usize)> = blocks.map(|e| find.matches_in(doc, doc.key(e.node))).map(|(from, m)| (from, m.len())).collect();
    assert_eq!(found, [(0, 0), (0, 2), (2, 1), (3, 0)]);
}

// A conversation's selection copies as the elements it is shown in, though
// it has no Markdown source; an unsafe link is its text alone.
#[test]
fn a_conversations_selection_copies_as_a_document() {
    let delta = "3. a **b**\\n4. c\\n\\n   > d & e\\n\\n| x | y |\\n|---|---|\\n| [1](https://a.example/?b&c) | [2](javascript:x) |";
    let log = format!(
        r#"{{"type":"TextMessageStart","threadId":"t","seq":1,"messageId":"m","role":"assistant"}}
{{"type":"TextMessageContent","threadId":"t","seq":2,"messageId":"m","delta":"{delta}"}}
"#
    );
    let mut rich = RichText::open_conversation(log.as_bytes());
    let id = rich.subscribe();
    let (doc, view) = rich.view_mut(id).unwrap();
    view.select_all(doc);
    assert_eq!(
        view.copy_html(doc).unwrap(),
        "<ol><li value=\"3\"><p>a <strong>b</strong></p></li><li value=\"4\"><p>c</p><blockquote><p>d &amp; e</p></blockquote></li></ol>\
         <table><tr><th>x</th><th>y</th></tr>\
         <tr><td><a href=\"https://a.example/?b&amp;c\">1</a></td><td>2</td></tr></table>"
    );
}
